//! What modules planned on the decks: a song that starts or stops on an exact frame of the engine. A
//! plan is of the module that made it. It goes when that module ends and when the deck goes. A stop is
//! for one song and goes with that song too, and a start goes when something else starts the song.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use streamline_audio::SAMPLE_RATE;
use streamline_audio::player::PlayerHandle;
use streamline_audio::scheduler::{EventId, ScheduleError, Scheduler};
use streamline_broadcast::audio::EngineScheduler;
use streamline_plugin_host::Sender;

/// The most plans of a module that wait, so that one module doesn't take every place in the scheduler
/// of the engine.
pub const MAX_PLANS: usize = 16;

/// How far ahead a plan can be: 24 hours.
pub const MAX_FRAMES_AHEAD: u64 = 24 * 60 * 60 * SAMPLE_RATE as u64;

#[derive(Debug, PartialEq)]
pub enum PlanError {
    /// The engine has stopped or the deck is gone.
    Unavailable,
    /// The deck is empty, and no song is on its way.
    NoSong,
    TooFarAhead,
    /// The module has all its plans, or the scheduler is full.
    Busy,
}

struct Plan {
    event: EventId,
    player: Arc<PlayerHandle>,
    /// The `loadId` of the song that a stop is for. `None` for a start, which is for the deck.
    stops: Option<u64>,
    sender: Sender,
}

/// The song that a stop is for.
pub struct SongToStop {
    /// Its `loadId`.
    pub request_id: u64,
    /// The id that the deck gave its load. `None` while the song is looked up.
    pub load_id: Option<u64>,
}

impl Plan {
    fn is_on(&self, player: &Arc<PlayerHandle>) -> bool {
        Arc::ptr_eq(&self.player, player)
    }
}

pub struct Plans {
    scheduler: EngineScheduler,
    /// Those that wait for their frame or then for their song, and those that are over since the last
    /// `drop_ended`.
    plans: Mutex<Vec<Plan>>,
}

impl Plans {
    pub fn new(scheduler: EngineScheduler) -> Self {
        Self {
            scheduler,
            plans: Mutex::default(),
        }
    }

    /// Gives the number of the plan.
    pub fn play_at(
        &self,
        player: &Arc<PlayerHandle>,
        frame: u64,
        sender: Sender,
    ) -> Result<u64, PlanError> {
        self.plan(player, frame, sender, None, |scheduler| {
            scheduler.play_at(player, frame)
        })
    }

    /// Like `play_at`. `song` fades out over `fade` from `frame` on.
    pub fn stop_at(
        &self,
        player: &Arc<PlayerHandle>,
        song: SongToStop,
        frame: u64,
        fade: Duration,
        sender: Sender,
    ) -> Result<u64, PlanError> {
        self.plan(player, frame, sender, Some(song.request_id), |scheduler| {
            scheduler.stop_at(player, song.load_id, frame, fade)
        })
    }

    fn plan(
        &self,
        player: &Arc<PlayerHandle>,
        frame: u64,
        sender: Sender,
        stops: Option<u64>,
        schedule: impl FnOnce(&mut Scheduler) -> Result<EventId, ScheduleError>,
    ) -> Result<u64, PlanError> {
        let mut plans = self.lock();
        self.drop_ended_in(&mut plans);
        let own_plans = plans
            .iter()
            .filter(|plan| plan.sender.module_id() == sender.module_id());
        if own_plans.count() >= MAX_PLANS {
            return Err(PlanError::Busy);
        }
        let scheduled = self.scheduler.with(|scheduler| {
            if frame > scheduler.next_frame() + MAX_FRAMES_AHEAD {
                return Err(PlanError::TooFarAhead);
            }
            schedule(scheduler).map_err(|_| PlanError::Busy)
        });
        let event = scheduled.ok_or(PlanError::Unavailable)??;
        plans.push(Plan {
            event,
            player: Arc::clone(player),
            stops,
            sender,
        });
        Ok(event.number())
    }

    /// Takes back a plan of the module of `sender`. False when it is over, or when there is no such plan
    /// on this player.
    pub fn cancel(&self, player: &Arc<PlayerHandle>, number: u64, sender: &Sender) -> bool {
        let mut plans = self.lock();
        let found = plans.iter().position(|plan| {
            plan.event.number() == number
                && plan.is_on(player)
                && plan.sender.module_id() == sender.module_id()
        });
        found.is_some_and(|index| self.cancel_event(plans.swap_remove(index).event))
    }

    /// Takes back the starts of every module, for a song that somebody starts before them.
    pub fn cancel_starts(&self, player: &Arc<PlayerHandle>) {
        self.cancel_those(|plan| plan.is_on(player) && plan.stops.is_none());
    }

    /// Takes back the stops of songs that are no longer in the deck and not on their way into it.
    /// `is_there` gets a `loadId`.
    pub fn cancel_stops_of_gone_songs(
        &self,
        player: &Arc<PlayerHandle>,
        is_there: impl Fn(u64) -> bool,
    ) {
        self.cancel_those(|plan| plan.is_on(player) && plan.stops.is_some_and(|id| !is_there(id)));
    }

    /// The deck has given `load_id` to the load of the song `request_id`, which was looked up until now.
    pub fn song_found(&self, player: &Arc<PlayerHandle>, request_id: u64, load_id: u64) {
        for plan in self.lock().iter() {
            if plan.is_on(player) && plan.stops == Some(request_id) {
                self.scheduler
                    .with(|scheduler| scheduler.set_song(plan.event, load_id));
            }
        }
    }

    /// Takes back every plan, for a player that goes.
    pub fn cancel_all(&self, player: &Arc<PlayerHandle>) {
        self.cancel_those(|plan| plan.is_on(player));
    }

    /// Drops the plans that are over, and takes back those of a module that ended.
    pub fn drop_ended(&self) {
        self.drop_ended_in(&mut self.lock());
    }

    fn drop_ended_in(&self, plans: &mut Vec<Plan>) {
        plans.retain(|plan| {
            if !plan.sender.runs() {
                self.cancel_event(plan.event);
                return false;
            }
            self.scheduler
                .with(|scheduler| scheduler.is_waiting(plan.event))
                .unwrap_or(false)
        });
    }

    fn cancel_those(&self, is_over: impl Fn(&Plan) -> bool) {
        for plan in self.lock().extract_if(.., |plan| is_over(plan)) {
            self.cancel_event(plan.event);
        }
    }

    fn cancel_event(&self, event: EventId) -> bool {
        self.scheduler
            .with(|scheduler| scheduler.cancel(event))
            .unwrap_or(false)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Plan>> {
        self.plans.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use serde_json::{Map, Value, json};
    use streamline_audio::BLOCK_FRAMES;
    use streamline_audio::graph::{Graph, GraphBuilder};
    use streamline_audio::limiter::LOOKAHEAD_FRAMES;
    use streamline_audio::master::{MasterHandle, add_master_bus};
    use streamline_audio::offline::{Script, render_on_timeline};
    use streamline_audio::playhead::DECK_INTERFACE;
    use streamline_audio::scheduler::{QUEUE_CAPACITY, Timeline, timeline};
    use streamline_audio::xruns::XrunCounters;
    use streamline_core::store::{Store, StoreMessage};
    use streamline_core::toasts::Toasts;
    use streamline_media::{Deck, ReadGate};
    use streamline_plugin_host::{CommandError, Limits, ModuleRuntime, Modules, test_hooks};

    use super::*;
    use crate::deck::tests::{add_song, write_song};
    use crate::deck::{DeckControl, DeckError, DeckShared};
    use crate::deck_interface::{
        self,
        tests::{REMOTE, modules_with_a_remote, start_remote},
    };

    const WAIT: Duration = Duration::from_secs(10);
    const DECKS: [&str; 2] = ["deck-a", "deck-b"];
    /// The instance of the plugin that plans.
    const PLUGIN: &str = "remote-1";

    /// Two decks into the master bus as in the app, in an engine that renders only when the test says
    /// so, and a plugin that plans on them.
    struct Show {
        directory: tempfile::TempDir,
        store: Arc<Store>,
        decks: [Arc<DeckControl>; 2],
        graph: Graph,
        timeline: Timeline,
        xruns: XrunCounters,
        modules: Arc<Modules>,
        module_runtime: ModuleRuntime,
        runtime: tokio::runtime::Runtime,
    }

    impl Show {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let store = Arc::new(Store::new(1));
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_time()
                .build()
                .unwrap();
            let xruns = XrunCounters::default();
            let (scheduler, timeline) = timeline(&xruns);
            let scheduler = EngineScheduler::new(scheduler);
            let database = directory.path().join("streamline.db");
            let shared = Arc::new(DeckShared {
                store: Arc::clone(&store),
                toasts: Arc::new(Toasts::new(Arc::clone(&store))),
                library: Mutex::new(streamline_db::open(&database).unwrap()),
                cache_dir: directory.path().join("cache"),
                plans: Plans::new(scheduler.clone()),
            });
            let decks = DECKS.map(|deck_id| {
                let media_deck = Deck::new(Arc::new(ReadGate::new())).unwrap();
                Arc::new(DeckControl::new(
                    Arc::clone(&shared),
                    deck_id,
                    deck_id,
                    media_deck,
                ))
            });
            let mut builder = GraphBuilder::new();
            let bus = add_master_bus(&mut builder, &MasterHandle::default());
            for deck in &decks {
                let player = builder.add(deck.player().node());
                builder.connect(player, bus.input);
                deck.start(runtime.handle(), deck_id_of_meter());
            }
            let graph = builder.compile(bus.output).unwrap();

            let modules = modules_with_a_remote(&store);
            modules.set_engine_clock(move || scheduler.next_frame());
            let by_id = decks.clone();
            deck_interface::provide(&modules, move |deck_id| {
                let index = DECKS.iter().position(|id| *id == deck_id);
                index
                    .map(|index| Arc::clone(&by_id[index]))
                    .ok_or(DeckError::NoDeck)
            });
            let show = Self {
                directory,
                store,
                decks,
                graph,
                timeline,
                xruns,
                modules,
                module_runtime: ModuleRuntime::start(
                    Limits::default(),
                    test_hooks::compile_program(),
                    None,
                ),
                runtime,
            };
            show.start_plugin("com.example.remote", PLUGIN);
            show
        }

        fn start_plugin(&self, module_id: &str, instance_id: &str) {
            let started = start_remote(&self.modules, &self.module_runtime, module_id, instance_id);
            self.runtime.block_on(started);
        }

        /// Has the logic of a plugin do a command.
        fn ask(
            &self,
            plugin: &str,
            command: &str,
            arguments: Value,
        ) -> Result<Value, CommandError> {
            let answer = self
                .modules
                .send(plugin, plugin, REMOTE, command, &arguments);
            self.runtime.block_on(answer)
        }

        fn on(
            &self,
            deck: usize,
            command: &str,
            mut arguments: Value,
        ) -> Result<Value, CommandError> {
            arguments["deck"] = json!(DECKS[deck]);
            self.ask(PLUGIN, command, arguments)
        }

        /// What the plugin gets from `engine.now()`.
        fn now(&self) -> u64 {
            let now = self.ask(PLUGIN, "now", Value::Null).unwrap();
            now.as_u64().unwrap()
        }

        fn play_at(&self, deck: usize, frame: u64) -> u64 {
            let plan = self.on(deck, "playAt", json!({"frame": frame})).unwrap();
            plan.as_u64().unwrap()
        }

        fn stop_at(&self, deck: usize, frame: u64, fade_ms: u64) -> u64 {
            let stop = json!({"frame": frame, "fadeMs": fade_ms});
            self.on(deck, "stopAt", stop).unwrap().as_u64().unwrap()
        }

        fn cancel(&self, deck: usize, plan: u64) -> bool {
            let cancelled = self.on(deck, "cancelPlan", json!({"plan": plan})).unwrap();
            cancelled.as_bool().unwrap()
        }

        /// A song with these samples, in the library.
        fn song(&self, name: &str, samples: &[i16]) -> String {
            let path: PathBuf = write_song(self.directory.path(), name, SAMPLE_RATE, samples, 1);
            self.library_song(&path, name)
        }

        fn library_song(&self, path: &Path, name: &str) -> String {
            add_song(&self.directory.path().join("streamline.db"), path, name)
        }

        /// The plugin loads the song, and the engine renders until it is in the deck.
        fn load(&mut self, deck: usize, song: &str) {
            let load_id = self.on(deck, "load", json!({"song": song})).unwrap();
            self.render_until(deck, "song", |deck| {
                deck["loadId"] == load_id && deck["isReady"] == true
            });
        }

        /// What `blocks` blocks sound like on the left. Both sides have the same in every song here.
        fn render(&mut self, blocks: u64) -> Vec<f32> {
            let frames = blocks * BLOCK_FRAMES as u64;
            let length = Duration::from_secs_f64(frames as f64 / f64::from(SAMPLE_RATE));
            let rendered =
                render_on_timeline(&mut self.graph, &mut self.timeline, length, Script::new())
                    .unwrap();
            assert_eq!(rendered.channel(0), rendered.channel(1));
            assert_eq!(rendered.frames() as u64, frames);
            rendered.channel(0).to_vec()
        }

        fn state(&self, deck: usize) -> Map<String, Value> {
            let subscription = self.store.subscribe(1);
            let message = self.runtime.block_on(subscription.messages()).remove(0);
            let StoreMessage::Snapshot { entries, .. } = message else {
                panic!("no snapshot, but {message:?}");
            };
            let entry = entries
                .into_iter()
                .find(|entry| entry.instance == DECKS[deck] && entry.interface == DECK_INTERFACE);
            entry.map(|entry| entry.state).unwrap_or_default()
        }

        /// Waits for what the deck shows, without a block.
        fn wait_until(
            &self,
            deck: usize,
            what: &str,
            condition: impl Fn(&Map<String, Value>) -> bool,
        ) -> Map<String, Value> {
            let deadline = Instant::now() + WAIT;
            loop {
                let state = self.state(deck);
                if condition(&state) {
                    return state;
                }
                assert!(Instant::now() < deadline, "no {what}: {state:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Waits until the plugin has got `event`, which comes later than the store has it.
        fn wait_for_event(&self, event: &str) {
            let deadline = Instant::now() + WAIT;
            loop {
                let events = self.ask(PLUGIN, "events", Value::Null).unwrap();
                let events: Vec<String> = serde_json::from_value(events).unwrap();
                if events.iter().any(|it| it == event) {
                    return;
                }
                assert!(Instant::now() < deadline, "no {event}: {events:?}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Renders until the deck shows this, and returns what was heard by then.
        fn render_until(
            &mut self,
            deck: usize,
            what: &str,
            condition: impl Fn(&Map<String, Value>) -> bool,
        ) -> Vec<f32> {
            let deadline = Instant::now() + WAIT;
            let mut samples = Vec::new();
            while !condition(&self.state(deck)) {
                assert!(
                    Instant::now() < deadline,
                    "no {what}: {:?}",
                    self.state(deck)
                );
                samples.extend(self.render(1));
                // As long as a block takes, so that the song isn't over before the deck looks.
                std::thread::sleep(Duration::from_millis(5));
            }
            samples
        }

        /// The frame that the song that plays is over at. When the deck hadn't read all of it in the last
        /// block, this renders more of them, and adds those to `samples`.
        fn ends_at(&mut self, deck: usize, samples: &mut Vec<f32>) -> u64 {
            let deadline = Instant::now() + WAIT;
            loop {
                for _ in 0..20 {
                    if let Some(ends_at) = self.state(deck)["endsAt"].as_u64() {
                        return ends_at;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(Instant::now() < deadline, "the song has no end");
                samples.extend(self.render(1));
            }
        }

        /// Renders enough blocks for the pumps of the decks to see them one by one.
        fn let_the_decks_look(&mut self) {
            for _ in 0..3 {
                assert!(self.render(1).iter().all(|sample| *sample == 0.0));
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }

    fn deck_id_of_meter() -> String {
        "node-1".to_owned()
    }

    fn failed(reason: &str) -> Result<Value, CommandError> {
        Err(CommandError::Failed {
            reason: reason.to_owned(),
        })
    }

    /// Samples that count: each says which one it is.
    fn counting(samples: std::ops::RangeInclusive<i16>) -> Vec<i16> {
        samples.collect()
    }

    /// What is heard of a counting song `index` frames after its first one.
    fn count(index: u64) -> f32 {
        (index + 1) as f32 / 32_768.0
    }

    /// Compares what was rendered from `first_frame` of the engine on with what each frame should be. The
    /// limiter of the master bus holds everything for `LOOKAHEAD_FRAMES`.
    fn assert_heard(samples: &[f32], first_frame: u64, expected: impl Fn(u64) -> f32) {
        for (sample, frame) in samples.iter().zip(first_frame..) {
            let expected = frame
                .checked_sub(LOOKAHEAD_FRAMES as u64)
                .map_or(0.0, &expected);
            assert!(
                (sample - expected).abs() < 1e-6,
                "frame {frame}: {sample} is not {expected}"
            );
        }
    }

    /// What is heard of a counting song of `length` frames that starts in `start`.
    fn counting_from(start: u64, length: u64) -> impl Fn(u64) -> f32 {
        move |frame| match frame.checked_sub(start) {
            Some(index) if index < length => count(index),
            _ => 0.0,
        }
    }

    #[test]
    fn a_song_starts_in_exactly_the_frame_that_a_plugin_planned() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        show.load(0, &song);

        let now = show.now();
        show.play_at(0, now + 1_001);
        let samples = show.render(25);

        assert_heard(&samples, now, counting_from(now + 1_001, 5_000));
        assert_eq!(show.xruns.late_events(), 0);
        show.wait_until(0, "end", |deck| deck["currentSong"].is_null());
    }

    #[test]
    fn a_deck_shows_a_planned_start_and_where_the_song_is_over() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        show.load(0, &song);
        let before = show.state(0);
        assert_eq!(
            (&before["isPlaying"], &before["endsAt"]),
            (&json!(false), &Value::Null)
        );
        assert_eq!(before["lastStartedAt"], Value::Null);

        let now = show.now();
        show.play_at(0, now + 300);
        show.render(2);

        let playing = show.wait_until(0, "start", |deck| deck["isPlaying"] == true);
        assert_eq!(show.ends_at(0, &mut Vec::new()), now + 300 + 5_000);
        assert!(playing["lastStartedAt"].is_u64());
        assert_eq!(playing["currentSong"]["title"], "counting");
        show.on(0, "pause", json!({})).unwrap();
        show.render(1);
        let paused = show.wait_until(0, "pause", |deck| deck["isPlaying"] == false);
        show.wait_until(0, "no end", |deck| deck["endsAt"].is_null());
        assert_eq!(paused["lastStartedAt"], playing["lastStartedAt"]);
    }

    /// The song of before was started by the user, so the plugin needs `endsAt` to follow it.
    #[test]
    fn a_plugin_has_one_song_follow_another_without_a_gap() {
        let mut show = Show::new();
        let first = show.song("first", &counting(1..=5_000));
        let second = show.song("second", &counting(5_001..=12_000));
        show.load(0, &first);
        show.load(1, &second);
        let start = show.now();
        show.decks[0].play();
        let mut samples = show.render(3);

        let ends_at = show.ends_at(0, &mut samples);
        show.play_at(1, ends_at);
        samples.extend(show.render(60));

        assert_eq!(ends_at, start + 5_000);
        assert_heard(&samples, start, counting_from(start, 12_000));
        assert_eq!(show.xruns.late_events(), 0);
    }

    #[test]
    fn a_plugin_has_two_songs_overlap_by_exactly_as_many_frames_as_it_planned() {
        let mut show = Show::new();
        let first = show.song("first", &counting(1..=6_000));
        let second = show.song("second", &counting(1..=6_000));
        show.load(0, &first);
        show.load(1, &second);
        let start = show.now() + 700;
        show.play_at(0, start);
        let now = show.now();
        let mut samples = show.render(5);

        let second_start = show.ends_at(0, &mut samples) - 1_234;
        show.play_at(1, second_start);
        samples.extend(show.render(60));

        assert_eq!(second_start, start + 6_000 - 1_234);
        let (first, second) = (
            counting_from(start, 6_000),
            counting_from(second_start, 6_000),
        );
        assert_heard(&samples, now, |frame| first(frame) + second(frame));
        assert_eq!(show.xruns.late_events(), 0);
    }

    #[test]
    fn a_planned_stop_fades_or_cuts_from_its_frame_on_and_leaves_an_empty_deck() {
        for fade_frames in [0, 480] {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=9_000));
            show.ask(PLUGIN, "follow", json!({"interfaces": [DECK_INTERFACE]}))
                .unwrap();
            show.load(0, &song);
            let start = show.now();
            show.play_at(0, start);

            show.stop_at(0, start + 2_001, fade_frames / 48);
            let samples = show.render(15);

            assert_heard(&samples, start, |frame| {
                let gain = match frame.checked_sub(start + 2_001) {
                    None => 1.0,
                    Some(index) if index < fade_frames => {
                        let left = (fade_frames - index - 1) as f32 / fade_frames as f32;
                        left * left
                    }
                    Some(_) => 0.0,
                };
                counting_from(start, 9_000)(frame) * gain
            });
            let after = show.wait_until(0, "empty deck", |deck| deck["currentSong"].is_null());
            assert_eq!(after["isPlaying"], false);
            show.wait_for_event(r#"deck-a ended {"loadId":1}"#);
        }
    }

    #[test]
    fn a_start_in_a_frame_that_is_over_plays_from_the_next_block_on_and_counts_as_late() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        show.load(0, &song);
        show.render(4);

        let now = show.now();
        show.play_at(0, now - 1);
        let samples = show.render(8);

        assert_heard(&samples, now, counting_from(now, 5_000));
        assert_eq!(show.xruns.late_events(), 1);
    }

    /// The song is looked up, which the deck of the engine doesn't know of yet, and then it loads.
    #[test]
    fn a_start_whose_song_is_still_on_its_way_plays_it_once_it_is_ready_and_counts_as_late() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        let request = show.decks[0].ask(false).unwrap();

        let now = show.now();
        show.play_at(0, now + 300);
        let mut samples = show.render(4);
        assert_eq!(show.state(0)["isPlaying"], false);
        request.load_song(&song).unwrap();
        samples.extend(show.render_until(0, "start", |deck| deck["isPlaying"] == true));
        samples.extend(show.render(8));

        let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
        let start = now + (first_heard - LOOKAHEAD_FRAMES) as u64;
        assert_eq!(start % BLOCK_FRAMES as u64, 0);
        assert_heard(&samples, now, counting_from(start, 5_000));
        assert_eq!(show.state(0)["isPlaying"], true);
        assert_eq!(show.xruns.late_events(), 1);
    }

    #[test]
    fn a_plan_is_refused_on_an_empty_deck_and_too_far_ahead() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        let start = |show: &Show, frame: u64| show.on(0, "playAt", json!({"frame": frame}));
        let stop =
            |show: &Show, frame: u64| show.on(0, "stopAt", json!({"frame": frame, "fadeMs": 0}));
        assert_eq!(start(&show, 1_000), failed("noSong"));
        assert_eq!(stop(&show, 1_000), failed("noSong"));

        show.load(0, &song);

        let last = show.now() + MAX_FRAMES_AHEAD;
        assert_eq!(start(&show, last + 1), failed("tooFarAhead"));
        assert_eq!(stop(&show, last + 1), failed("tooFarAhead"));
        assert_eq!(start(&show, u64::MAX), failed("tooFarAhead"));
        assert!(start(&show, last).is_ok());
        assert!(stop(&show, last).is_ok());
        show.decks[0].play();
        show.render(30);
        show.wait_until(0, "empty deck", |deck| deck["currentSong"].is_null());
        assert_eq!(start(&show, last), failed("noSong"));
    }

    #[test]
    fn a_plugin_has_16_plans_and_the_others_have_theirs() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        for deck in [0, 1] {
            show.load(deck, &song);
        }
        let others = ["a", "b", "c", "d"];
        for other in others {
            show.start_plugin(&format!("com.example.{other}"), other);
        }
        let far_away = show.now() + 48_000;
        let plan = |show: &Show, plugin: &str, deck: usize| {
            let arguments = json!({"deck": DECKS[deck], "frame": far_away});
            show.ask(plugin, "playAt", arguments)
        };

        let plans: Vec<_> = (0..MAX_PLANS)
            .map(|index| plan(&show, PLUGIN, index % 2).unwrap())
            .collect();
        for deck in [0, 1] {
            assert_eq!(plan(&show, PLUGIN, deck), Err(CommandError::Busy));
        }
        for other in &others[..3] {
            for _ in 0..MAX_PLANS {
                plan(&show, other, 0).unwrap();
            }
        }
        assert_eq!(QUEUE_CAPACITY, 4 * MAX_PLANS);
        assert_eq!(show.xruns.refused_events(), 0);
        assert_eq!(plan(&show, "d", 0), Err(CommandError::Busy));
        assert_eq!(show.xruns.refused_events(), 1);

        assert!(show.cancel(0, plans[0].as_u64().unwrap()));
        show.render(1);
        plan(&show, PLUGIN, 0).unwrap();
        assert_eq!(plan(&show, PLUGIN, 0), Err(CommandError::Busy));
    }

    #[test]
    fn who_plays_the_song_before_its_planned_start_takes_the_plan_back() {
        let plays: [fn(&Show); 3] = [
            |show| show.decks[0].play(),
            |show| {
                show.on(0, "play", json!({})).unwrap();
            },
            |show| show.decks[0].fade_out(Duration::from_millis(10)),
        ];
        for play in plays {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=1_500));
            show.load(0, &song);
            let plan = show.play_at(0, show.now() + 8_000);

            play(&show);
            let samples = show.render(10);

            assert!(samples[LOOKAHEAD_FRAMES] > 0.0);
            assert!(!show.cancel(0, plan));
            show.wait_until(0, "empty deck", |deck| deck["currentSong"].is_null());
            show.load(0, &song);
            assert!(show.render(40).iter().all(|sample| *sample == 0.0));
            assert_eq!(show.state(0)["isPlaying"], false);
            assert_eq!(show.xruns.late_events(), 0);
        }
    }

    #[test]
    fn a_planned_start_stays_over_a_pause_a_stop_and_an_eject() {
        let between: [fn(&mut Show, &str); 3] = [
            |show, _| show.decks[0].pause(),
            |show, _| show.decks[0].stop_song(),
            |show, song| {
                show.decks[0].eject();
                show.load(0, song);
            },
        ];
        for between in between {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=5_000));
            show.load(0, &song);
            let start = show.now() + 48_001;
            show.play_at(0, start);

            between(&mut show, &song);
            let now = show.now();
            let samples = show.render((start - now) / BLOCK_FRAMES as u64 + 8);

            assert_heard(&samples, now, counting_from(start, 5_000));
            assert_eq!(show.xruns.late_events(), 0);
        }
    }

    #[test]
    fn only_the_plugin_that_made_a_plan_takes_it_back_and_only_on_its_deck() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        for deck in [0, 1] {
            show.load(deck, &song);
        }
        show.start_plugin("org.other.remote", "other-1");
        show.start_plugin("com.example.remote", "remote-2");
        let start = show.now() + 1_000;
        let plan = show.play_at(0, start);
        let arguments = json!({"deck": DECKS[0], "plan": plan});

        assert_eq!(
            show.ask("other-1", "cancelPlan", arguments.clone()),
            Ok(json!(false))
        );
        assert!(!show.cancel(1, plan));
        assert!(!show.cancel(0, plan + 1));
        assert_eq!(
            show.ask("remote-2", "cancelPlan", arguments),
            Ok(json!(true))
        );
        assert!(!show.cancel(0, plan));

        assert!(show.render(10).iter().all(|sample| *sample == 0.0));
        let plan = show.play_at(0, show.now());
        show.render(1);
        assert!(!show.cancel(0, plan), "it has run");
        assert_eq!(show.xruns.late_events(), 0);
    }

    #[test]
    fn a_plugin_that_stops_or_crashes_takes_its_plans_along_and_leaves_those_of_others() {
        let ends: [fn(&Show); 2] = [
            |show| show.modules.stop("other-1"),
            |show| {
                let crash = show.ask("other-1", "crash", Value::Null);
                assert_eq!(crash, Err(CommandError::Unavailable));
            },
        ];
        for end in ends {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=5_000));
            for deck in [0, 1] {
                show.load(deck, &song);
            }
            show.start_plugin("org.other.remote", "other-1");
            let start = show.now() + 2_000;
            let of_the_other = json!({"deck": DECKS[0], "frame": start});
            show.ask("other-1", "playAt", of_the_other).unwrap();
            show.play_at(1, start + 500);

            end(&show);
            show.let_the_decks_look();
            let now = show.now();
            let samples = show.render(15);

            assert_heard(&samples, now, counting_from(start + 500, 5_000));
            assert_eq!(show.xruns.late_events(), 0);
        }
    }

    #[test]
    fn a_deck_that_goes_takes_its_plans_along() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        show.load(0, &song);
        let far_away = show.now() + 48_000;
        for _ in 0..MAX_PLANS {
            show.play_at(0, far_away);
        }

        show.decks[0].remove();

        let play_at = json!({"frame": far_away});
        assert_eq!(
            show.on(0, "playAt", play_at),
            Err(CommandError::Unavailable)
        );
        show.load(1, &song);
        for _ in 0..MAX_PLANS {
            show.play_at(1, far_away);
        }
    }

    #[test]
    fn a_fade_out_moves_the_end_of_the_song_to_its_own() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        show.load(0, &song);
        let start = show.now();
        show.play_at(0, start);
        show.render(2);
        assert_eq!(show.ends_at(0, &mut Vec::new()), start + 5_000);

        let end = json!(show.now() + 960);
        show.on(0, "fadeOut", json!({"durationMs": 20})).unwrap();
        show.render(1);

        show.wait_until(0, "end of the fade", |deck| deck["endsAt"] == end);
    }

    /// The song may end before the fade-out does, which nobody knows before the deck has read it that far.
    #[test]
    fn the_end_of_a_long_fade_out_is_not_known_before_it_is_certain() {
        let mut show = Show::new();
        // The deck reads 10 s ahead.
        let seconds = 11;
        let seconds_of_silence = SAMPLE_RATE as usize * seconds;
        let path = write_song(
            show.directory.path(),
            "long",
            SAMPLE_RATE,
            &[0],
            seconds_of_silence,
        );
        let song = show.library_song(&path, "long");
        show.load(0, &song);
        let start = show.now();
        show.decks[0].play();
        show.render(3);

        show.on(0, "fadeOut", json!({"durationMs": 60_000}))
            .unwrap();
        show.render(3);
        show.wait_until(0, "play", |deck| deck["isPlaying"] == true);
        show.let_the_decks_look();
        assert_eq!(show.state(0)["endsAt"], Value::Null);

        show.render_until(0, "end", |deck| deck["endsAt"].is_u64());
        let end = start + u64::from(SAMPLE_RATE) * seconds as u64;
        assert_eq!(show.state(0)["endsAt"], end);
    }

    #[test]
    fn a_song_that_faded_out_does_not_come_back_by_a_plan() {
        // The plan is from before the fade-out, and from after it while a song that fails is on its way.
        for is_planned_first in [true, false] {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=30_000));
            let missing = show.library_song(Path::new("/missing/song.wav"), "missing");
            show.load(0, &song);
            show.decks[0].play();
            show.render(3);
            let start = show.now() + 8_000;
            if is_planned_first {
                show.play_at(0, start);
            }

            show.decks[0].fade_out(Duration::from_millis(10));
            show.render(10);
            show.wait_until(0, "empty deck", |deck| deck["currentSong"].is_null());
            if !is_planned_first {
                let request = show.decks[0].ask(false).unwrap();
                show.play_at(0, start);
                request.load_song(&missing).unwrap();
                show.wait_until(0, "failure", |_| show.decks[0].is_empty());
            }

            assert!(show.render(50).iter().all(|sample| *sample == 0.0));
            assert_eq!(show.state(0)["isPlaying"], false);
            assert_eq!(show.xruns.late_events(), 1);
        }
    }

    #[test]
    fn a_planned_stop_goes_when_its_song_leaves_the_deck() {
        let leaves: [fn(&mut Show, &str); 4] = [
            |show, _| show.decks[0].eject(),
            |show, second| show.load(0, second),
            |show, _| {
                show.decks[0].play();
                show.render_until(0, "end", |deck| deck["currentSong"].is_null());
            },
            |show, _| {
                show.decks[0].play();
                show.render(2);
                show.decks[0].fade_out(Duration::from_millis(10));
                show.render_until(0, "end", |deck| deck["currentSong"].is_null());
            },
        ];
        for leave in leaves {
            let mut show = Show::new();
            let first = show.song("first", &counting(1..=5_000));
            let second = show.song("second", &counting(1..=32_000));
            show.load(0, &first);
            let stop = show.now() + 96_001;
            let plan = show.stop_at(0, stop, 0);

            leave(&mut show, &second);
            assert!(!show.cancel(0, plan));
            show.load(0, &second);
            show.render((stop - show.now()) / BLOCK_FRAMES as u64 - 20);
            let start = show.now();
            show.decks[0].play();
            let samples = show.render(40);

            assert_heard(&samples, start, counting_from(start, 32_000));
            assert_eq!(show.state(0)["currentSong"]["title"], "second");
        }
    }

    #[test]
    fn a_planned_stop_stays_over_a_pause_and_a_stop_of_its_song() {
        let between: [fn(&Show); 2] = [
            |show| show.decks[0].pause(),
            |show| show.decks[0].stop_song(),
        ];
        for between in between {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=5_000));
            show.load(0, &song);
            let stop = show.now() + 3_001;
            show.stop_at(0, stop, 0);

            between(&show);
            show.let_the_decks_look();
            let start = show.now();
            show.decks[0].play();
            let samples = show.render(15);

            assert_heard(&samples, start, counting_from(start, stop - start));
        }
    }

    /// The song is looked up when the stop is planned, which the deck of the engine doesn't know of yet.
    #[test]
    fn a_planned_stop_is_for_the_song_that_plays_or_else_for_the_one_on_its_way() {
        for first_plays in [false, true] {
            let mut show = Show::new();
            let first = show.song("first", &counting(1..=30_000));
            let second = show.song("second", &counting(1..=32_000));
            show.load(0, &first);
            if first_plays {
                show.decks[0].play();
                show.render(2);
            }
            let request = show.decks[0].ask(first_plays).unwrap();
            let stop = show.now() + 19_001;
            let plan = show.stop_at(0, stop, 0);

            request.load_song(&second).unwrap();
            show.render_until(0, "second song", |deck| {
                deck["currentSong"]["title"] == "second"
            });
            if first_plays {
                assert!(!show.cancel(0, plan));
                show.render((stop - show.now()) / BLOCK_FRAMES as u64 + 8);
                let state = show.state(0);
                assert_eq!(state["currentSong"]["title"], "second");
                assert_eq!(state["isPlaying"], true);
            } else {
                let start = show.now();
                show.decks[0].play();
                let samples = show.render((stop - start) / BLOCK_FRAMES as u64 + 8);
                assert_heard(&samples, start, counting_from(start, stop - start));
            }
        }
    }

    #[test]
    fn a_planned_fade_out_does_not_cut_off_the_song_that_plays_in_the_place_of_its_own() {
        let mut show = Show::new();
        let first = show.song("first", &counting(1..=30_000));
        let second = show.song("second", &counting(1..=32_000));
        show.load(0, &first);
        show.decks[0].play();
        let fade_ms = 200;
        let fade_end = show.now() + 1_000 + 48 * fade_ms;
        show.stop_at(0, show.now() + 1_000, fade_ms);
        show.render(5);

        show.decks[0].ask(true).unwrap().load_song(&second).unwrap();
        show.render_until(0, "second song", |deck| {
            deck["currentSong"]["title"] == "second"
        });
        let blocks = fade_end.saturating_sub(show.now()) / BLOCK_FRAMES as u64 + 2;
        show.render(blocks);

        let now = show.now();
        let samples = show.render(8);
        assert!(samples.iter().all(|sample| *sample > 0.0));
        let played = (samples[0] * 32_768.0).round() as u64;
        assert_heard(&samples, now, |frame| {
            count(frame + played - 1 - (now - LOOKAHEAD_FRAMES as u64))
        });
        assert_eq!(show.state(0)["isPlaying"], true);
    }

    /// The song of a start whose frame has come, which was looked up or held all that time.
    #[test]
    fn a_start_that_waits_for_its_song_is_taken_back_by_its_plugin_and_goes_with_it() {
        for is_cancelled in [true, false] {
            let mut show = Show::new();
            let song = show.song("counting", &counting(1..=5_000));
            let request = show.decks[0].ask(false).unwrap();
            let plan = show.play_at(0, show.now() + 300);
            show.render(4);

            if is_cancelled {
                assert!(show.cancel(0, plan));
                assert!(!show.cancel(0, plan));
            } else {
                show.modules.stop(PLUGIN);
            }
            show.let_the_decks_look();
            request.load_song(&song).unwrap();
            let samples = show.render_until(0, "song", |deck| deck["isReady"] == true);

            assert!(samples.iter().all(|sample| *sample == 0.0));
            assert!(show.render(10).iter().all(|sample| *sample == 0.0));
            assert_eq!(show.state(0)["isPlaying"], false);
        }
    }

    #[test]
    fn a_start_does_not_wait_for_a_song_that_was_ejected_while_it_was_looked_up() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        let _request = show.decks[0].ask(false).unwrap();
        show.play_at(0, show.now() + 300);

        show.decks[0].eject();
        show.render(4);
        show.load(0, &song);

        assert!(show.render(10).iter().all(|sample| *sample == 0.0));
        assert_eq!(show.state(0)["isPlaying"], false);
    }

    /// The engine still plays what the deck has read while the app quits.
    #[test]
    fn a_deck_that_stops_takes_back_its_plans() {
        let mut show = Show::new();
        let song = show.song("counting", &counting(1..=5_000));
        show.load(0, &song);
        show.play_at(0, show.now() + 1_000);

        show.decks[0].stop();

        assert!(show.render(10).iter().all(|sample| *sample == 0.0));
    }
}
