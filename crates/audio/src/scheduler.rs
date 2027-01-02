//! The transition scheduler: starts and stops players and ramps crossfaders on an exact frame of
//! the engine's timeline.
//!
//! The timeline counts engine frames: the frames that the render thread has rendered. It stands
//! still in a block that the render thread was too late for, because the songs stand still in it
//! too, and it goes on over a new graph and another clock or device. It never goes back.
//!
//! An event runs at the start of its frame. Events on the same frame run in the order they were
//! scheduled in, whatever they are for. One whose frame has passed runs at the start of the next
//! block, after the ones with an earlier frame, and still takes its full duration.
//! `XrunCounters::late_events` counts it, and also an event that finds its song on its way, no song
//! at all, or its player or crossfader gone. A start whose song is on its way is tried again in each
//! block until it runs, and it is counted once.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::crossfader::CrossfaderHandle;
use crate::graph::Graph;
use crate::player::PlayerHandle;
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// How many events can wait at a time, also for their song. A transition takes three.
pub const QUEUE_CAPACITY: usize = 64;

/// What a place holds when no event has it, and when its event was cancelled and the render thread
/// has not let go of it yet. No `EventId` is one of these.
const FREE: u64 = 0;
const CANCELLED: u64 = 1;

/// A scheduled event, for `Scheduler::cancel`. No other event ever gets the same one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct EventId(u64);

impl EventId {
    /// A later event has a higher id, also when it gets a lower place.
    fn new(event_number: u64, place: usize) -> Self {
        Self(event_number * QUEUE_CAPACITY as u64 + place as u64)
    }

    fn place(self) -> usize {
        (self.0 % QUEUE_CAPACITY as u64) as usize
    }

    /// The id as a number, for what is outside of the engine.
    pub fn number(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    /// Nothing was scheduled, and the events that wait are as they were. Counted in
    /// `XrunCounters::refused_events`.
    #[error("{QUEUE_CAPACITY} events wait already")]
    QueueFull,
    #[error("the position is not a number")]
    NotANumber,
}

/// Names a player or a crossfader to the timeline, in every graph it is in. One that is gone never
/// shares it with a newer one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TargetId(u64);

impl TargetId {
    pub(crate) fn unique() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Action {
    /// Only for a player.
    Play,
    /// Only for a player. Without frames it cuts the song off.
    Stop { fade_frames: u32 },
    /// Only for a crossfader. The position is from -1.0 to 1.0.
    Ramp { position: f32, frames: u32 },
}

struct Event {
    id: EventId,
    frame: u64,
    target: TargetId,
    action: Action,
    /// What its node gave to `DueEvent::wait`, once its frame has come and its song had not.
    waits_since: Option<u64>,
}

/// An event that a node has to run in the block that it renders. It can still be cancelled until the
/// node takes it.
pub struct DueEvent {
    event: Event,
    /// The frame of the block that it runs at.
    pub(crate) offset: usize,
    shared: Arc<Shared>,
    is_taken: Cell<bool>,
    /// For the next block.
    waits_since: Cell<Option<u64>>,
}

impl DueEvent {
    pub(crate) fn action(&self) -> Action {
        self.event.action
    }

    /// The node that the event is for takes it right before it runs it. False when it was cancelled.
    pub(crate) fn take(&self) -> bool {
        let is_taken = self.shared.places[self.event.id.place()]
            .compare_exchange(self.event.id.0, FREE, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok();
        self.is_taken.set(is_taken);
        is_taken
    }

    /// Has the event come again in the next block, which gets `since` from `waits_since` then.
    pub(crate) fn wait(&self, since: u64) {
        self.waits_since.set(Some(since));
    }

    /// What the node gave to `wait` in the block before, and `None` in the first one.
    pub(crate) fn waits_since(&self) -> Option<u64> {
        self.event.waits_since
    }

    /// The load whose song a `Stop` is for, or 0 while the deck doesn't know of it.
    pub(crate) fn song(&self) -> u64 {
        self.shared.songs[self.event.id.place()].load(Ordering::Acquire)
    }
}

/// Those of `events` that are for `target`, in the order they run in.
pub(crate) fn events_for(events: &[DueEvent], target: TargetId) -> impl Iterator<Item = &DueEvent> {
    events.iter().filter(move |due| due.event.target == target)
}

/// What both sides of the timeline share. Nothing here locks.
struct Shared {
    next_frame: AtomicU64,
    /// The `EventId` that has each place, from when it is scheduled until the render thread lets go
    /// of it. Whoever takes the id out decides: the render thread runs the event, or it is cancelled.
    places: [AtomicU64; QUEUE_CAPACITY],
    /// For a `Stop`, the load whose song it is for. 0 while the deck doesn't know of that load.
    songs: [AtomicU64; QUEUE_CAPACITY],
}

/// Both sides of a timeline that starts at frame 0. The engine makes its own, so this is for a
/// render without one.
pub fn timeline(xruns: &XrunCounters) -> (Scheduler, Timeline) {
    let (sender, queue) = RingBuffer::new(QUEUE_CAPACITY);
    let shared = Arc::new(Shared {
        next_frame: AtomicU64::new(0),
        places: [const { AtomicU64::new(FREE) }; QUEUE_CAPACITY],
        songs: [const { AtomicU64::new(0) }; QUEUE_CAPACITY],
    });
    (
        Scheduler {
            shared: Arc::clone(&shared),
            queue: sender,
            events_scheduled: 0,
            xruns: xruns.clone(),
        },
        Timeline {
            shared,
            queue,
            next_frame: 0,
            waiting: Vec::with_capacity(QUEUE_CAPACITY),
            due: Vec::with_capacity(QUEUE_CAPACITY),
            xruns: xruns.clone(),
        },
    )
}

/// The control side: schedules events. Nothing here waits for the render thread.
///
/// A button of the user does its work at once and leaves the events that wait alone, so whoever
/// planned them cancels them when they no longer apply.
pub struct Scheduler {
    shared: Arc<Shared>,
    queue: Producer<Event>,
    events_scheduled: u64,
    xruns: XrunCounters,
}

impl Scheduler {
    /// The engine frame that the next block starts at: the first one that an event can still run
    /// on. A block is 256 frames, so plan at least a few blocks ahead of it.
    pub fn next_frame(&self) -> u64 {
        self.shared.next_frame.load(Ordering::Acquire)
    }

    /// Plays the song in `player` from where it is, with its first sample in `frame`. It does what
    /// `PlayerHandle::play` does, so a song that plays by then goes on, and one that fades out by
    /// then comes back. In the middle of the song the start is as soft as that of `play` too. With a
    /// `PlayerHandle::fade_out` that waits for a paused player, the song fades from `frame` on.
    ///
    /// When a load, a seek or a rewind is on its way by then, the song starts at the first block in
    /// which it is ready, and when the load fails, the one that was there does. Until then `cancel`, a
    /// `pause`, a `stop` and a `stop_at` whose frame comes take the start back. Without a song nothing
    /// plays, also right after an unload, and neither does a song that is over: one that has ended, or
    /// that faded out or was stopped by `stop_at`, and that nobody has played again since. All of these
    /// count as late. A seek that is asked for right before `frame`, and that the deck has not taken up
    /// yet, is not on its way: the song then plays from where it was until the seek is over, like after
    /// `PlayerHandle::play`.
    pub fn play_at(&mut self, player: &PlayerHandle, frame: u64) -> Result<EventId, ScheduleError> {
        self.schedule(frame, player.target(), Action::Play, 0)
    }

    /// Fades the song of the load `song` in `player` out over `fade`, from `frame` on, and then ends it
    /// like `PlayerHandle::fade_out` does. Without a fade, the frame before `frame` is the last one that
    /// is heard, at full volume. Of two fades, the one that is over first counts. Does nothing when that
    /// song doesn't play by then, such as when another one has taken its place.
    ///
    /// `song` is what `Deck::load` gave. It is `None` for a song that the deck doesn't load yet: say which
    /// one it is with `set_song` once it does.
    pub fn stop_at(
        &mut self,
        player: &PlayerHandle,
        song: Option<u64>,
        frame: u64,
        fade: Duration,
    ) -> Result<EventId, ScheduleError> {
        let fade_frames = frames_in(fade);
        let action = Action::Stop { fade_frames };
        self.schedule(frame, player.target(), action, song.unwrap_or(0))
    }

    /// Says which song a `stop_at` without one is for.
    pub fn set_song(&mut self, stop: EventId, song: u64) {
        if self.is_waiting(stop) {
            self.shared.songs[stop.place()].store(song, Ordering::Release);
        }
    }

    /// Moves `crossfader` to `position` over `duration`, from where the position is by then. The
    /// first step is in `frame`. Without a duration it is a jump, for two songs that join without a
    /// gap. The position is clamped to -1.0 to 1.0.
    ///
    /// `CrossfaderHandle::set_position` takes over from a ramp that runs, and leaves one that waits.
    pub fn ramp_at(
        &mut self,
        crossfader: &CrossfaderHandle,
        frame: u64,
        position: f32,
        duration: Duration,
    ) -> Result<EventId, ScheduleError> {
        if position.is_nan() {
            return Err(ScheduleError::NotANumber);
        }
        let action = Action::Ramp {
            position: position.clamp(-1.0, 1.0),
            frames: frames_in(duration),
        };
        self.schedule(frame, crossfader.target(), action, 0)
    }

    /// Takes back an event that waits for its frame, or then for its song. True means that it never runs.
    /// False means that it was cancelled before, or that it has run or found nothing to do.
    pub fn cancel(&self, event: EventId) -> bool {
        self.shared.places[event.place()]
            .compare_exchange(event.0, CANCELLED, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    }

    /// Whether `cancel` can still take the event back.
    pub fn is_waiting(&self, event: EventId) -> bool {
        self.shared.places[event.place()].load(Ordering::Acquire) == event.0
    }

    fn schedule(
        &mut self,
        frame: u64,
        target: TargetId,
        action: Action,
        song: u64,
    ) -> Result<EventId, ScheduleError> {
        let places = &self.shared.places;
        let free_place = places
            .iter()
            .position(|place| place.load(Ordering::Acquire) == FREE);
        let Some(place) = free_place else {
            self.xruns.record_refused_event();
            return Err(ScheduleError::QueueFull);
        };
        self.events_scheduled += 1;
        let id = EventId::new(self.events_scheduled, place);
        self.shared.songs[place].store(song, Ordering::Release);
        places[place].store(id.0, Ordering::Release);
        // Can't fail: every event in the queue has a place, and there are as many of both.
        let _ = self.queue.push(Event {
            id,
            frame,
            target,
            action,
            waits_since: None,
        });
        Ok(id)
    }
}

/// The render side: counts the engine frames, and hands the events that are due to the nodes. It
/// never locks or allocates.
pub struct Timeline {
    shared: Arc<Shared>,
    queue: Consumer<Event>,
    next_frame: u64,
    /// In no order. Has room for as many as there are places.
    waiting: Vec<Event>,
    /// Those of the block that renders, in the order they run in.
    due: Vec<DueEvent>,
    xruns: XrunCounters,
}

impl Timeline {
    /// Renders the next block of `graph`, with the events that are due in it.
    pub fn render(&mut self, graph: &mut Graph) {
        let first_frame = self.next_frame;
        self.next_frame += BLOCK_FRAMES as u64;
        // Before the look at the queue: an event for the frame that `Scheduler::next_frame` gives
        // is then in time for its block.
        self.shared
            .next_frame
            .store(self.next_frame, Ordering::Release);
        self.take_due_events(first_frame);
        graph.render_with(first_frame, &self.due);
        self.let_go_of_due_events(first_frame);
    }

    /// Fills `due` with the events of the block that starts at `first_frame`, and lets go of the
    /// ones that were cancelled.
    fn take_due_events(&mut self, first_frame: u64) {
        let Self {
            shared,
            queue,
            next_frame,
            waiting,
            due,
            ..
        } = self;
        while let Ok(event) = queue.pop() {
            waiting.push(event);
        }
        if waiting.iter().any(|event| event.frame < *next_frame) {
            // By id is in the order they were scheduled. An unstable sort doesn't allocate.
            waiting.sort_unstable_by_key(|event| (event.frame, event.id));
        }
        let is_cancelled =
            |event: &Event| shared.places[event.id.place()].load(Ordering::Acquire) == CANCELLED;
        for event in
            waiting.extract_if(.., |event| event.frame < *next_frame || is_cancelled(event))
        {
            if is_cancelled(&event) {
                shared.places[event.id.place()].store(FREE, Ordering::Release);
                continue;
            }
            due.push(DueEvent {
                offset: event.frame.saturating_sub(first_frame) as usize,
                event,
                shared: Arc::clone(shared),
                is_taken: Cell::new(false),
                waits_since: Cell::new(None),
            });
        }
    }

    /// Frees the places of the events that the nodes are done with, and keeps those that wait.
    fn let_go_of_due_events(&mut self, first_frame: u64) {
        let mut late_events = 0;
        for due in self.due.drain(..) {
            let counts = due.event.waits_since.is_none();
            let is_late = if due.is_taken.get() {
                due.event.frame < first_frame
            } else if let Some(since) = due.waits_since.get() {
                self.waiting.push(Event {
                    waits_since: Some(since),
                    ..due.event
                });
                true
            } else {
                let place = &self.shared.places[due.event.id.place()];
                place.swap(FREE, Ordering::AcqRel) != CANCELLED
            };
            late_events += u64::from(counts && is_late);
        }
        if late_events > 0 {
            self.xruns.record_late_events(late_events);
        }
    }
}

/// The frames nearest to `duration`, or the most there are.
pub(crate) fn frames_in(duration: Duration) -> u32 {
    (duration.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u32
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::thread;
    use std::time::Instant;

    use streamline_media::{Deck, DeckEvent, DeckFeed, SeekMode};

    use super::*;
    use crate::Block;
    use crate::collector::uncollected;
    use crate::crossfader::{Curve, INPUT_A, INPUT_B};
    use crate::graph::{GraphBuilder, Node, NodeId, swap_channel};
    use crate::offline::{Script, render_on_timeline};
    use crate::test_decks::{
        new_deck, ramp_sample, ramp_samples, ramp_song, render_until_event, render_until_loaded,
        soft_start_gain, write_song,
    };
    use crate::test_nodes::constant_graph;
    use crate::utility::Bus;

    const BLOCK: u64 = BLOCK_FRAMES as u64;

    /// The length of `frames` frames.
    fn length_of(frames: u64) -> Duration {
        Duration::from_nanos((frames * 1_000_000_000).div_ceil(u64::from(SAMPLE_RATE)))
    }

    /// Notes the `Stop`s it gets, by their `fade_frames`, and at which engine frame they ran.
    struct Recorder {
        target: TargetId,
        ran: Arc<Mutex<Vec<(u64, u32)>>>,
    }

    impl Node for Recorder {
        fn process(&mut self, _inputs: &[Block], _output: &mut Block) {}

        fn process_events(
            &mut self,
            first_frame: u64,
            events: &[DueEvent],
            _inputs: &[Block],
            _output: &mut Block,
        ) {
            for event in events_for(events, self.target) {
                let Action::Stop { fade_frames } = event.action() else {
                    unreachable!("the tests only schedule stops for it");
                };
                let frame = first_frame + event.offset as u64;
                if event.take() {
                    self.ran.lock().unwrap().push((frame, fade_frames));
                }
            }
        }
    }

    /// A timeline and a graph with only a `Recorder`.
    struct Recording {
        target: TargetId,
        ran: Arc<Mutex<Vec<(u64, u32)>>>,
        graph: Graph,
        scheduler: Scheduler,
        timeline: Timeline,
        xruns: XrunCounters,
    }

    impl Recording {
        fn new() -> Self {
            let target = TargetId::unique();
            let ran = Arc::default();
            let mut builder = GraphBuilder::new();
            let node = builder.add(Recorder {
                target,
                ran: Arc::clone(&ran),
            });
            let xruns = XrunCounters::default();
            let (scheduler, timeline) = timeline(&xruns);
            Self {
                target,
                ran,
                graph: builder.compile(node).unwrap(),
                scheduler,
                timeline,
                xruns,
            }
        }

        /// Schedules an event that `ran` shows as `(frame, name)`.
        fn schedule(&mut self, frame: u64, name: u32) -> Result<EventId, ScheduleError> {
            let action = Action::Stop { fade_frames: name };
            self.scheduler.schedule(frame, self.target, action, 0)
        }

        fn render(&mut self, blocks: usize) {
            for _ in 0..blocks {
                self.timeline.render(&mut self.graph);
            }
        }

        fn ran(&self) -> Vec<(u64, u32)> {
            self.ran.lock().unwrap().clone()
        }
    }

    #[test]
    fn every_event_runs_once_at_its_own_frame_whatever_order_they_come_in() {
        let mut recording = Recording::new();
        let frames = [700, 0, 255, 256, 511, 512, 3 * BLOCK + 1];
        for (name, frame) in (0..).zip(frames) {
            recording.schedule(frame, name).unwrap();
        }

        recording.render(6);

        let mut expected: Vec<_> = frames.into_iter().zip(0..).collect();
        expected.sort_unstable();
        assert_eq!(recording.ran(), expected);
        assert_eq!(recording.xruns.late_events(), 0);
    }

    #[test]
    fn events_on_one_frame_run_in_the_order_they_were_scheduled_in_also_in_places_that_came_free() {
        let mut recording = Recording::new();
        let first = recording.schedule(300, 1).unwrap();
        recording.schedule(300, 2).unwrap();
        recording.scheduler.cancel(first);
        recording.render(1);

        let third = recording.schedule(300, 3).unwrap();
        recording.schedule(300, 4).unwrap();
        assert_eq!(third.place(), first.place());
        recording.render(1);

        assert_eq!(recording.ran(), [(300, 2), (300, 3), (300, 4)]);
    }

    #[test]
    fn a_full_queue_of_events_on_a_few_frames_runs_in_the_order_they_were_scheduled_in() {
        let mut recording = Recording::new();
        let mut expected: Vec<(u64, u32)> = (0..QUEUE_CAPACITY as u32)
            .map(|name| (300 + u64::from(name * 7 % 3), name))
            .collect();
        for (frame, name) in &expected {
            recording.schedule(*frame, *name).unwrap();
        }

        recording.render(2);

        expected.sort_unstable();
        assert_eq!(recording.ran(), expected);
    }

    #[test]
    fn late_events_run_at_the_start_of_the_next_block_by_their_frame_and_are_counted() {
        let mut recording = Recording::new();
        recording.render(3);

        recording.schedule(3 * BLOCK, 1).unwrap();
        recording.schedule(3 * BLOCK - 1, 2).unwrap();
        recording.schedule(5, 3).unwrap();
        recording.schedule(3 * BLOCK + 9, 4).unwrap();
        recording.render(2);

        let next_block = 3 * BLOCK;
        assert_eq!(
            recording.ran(),
            [
                (next_block, 3),
                (next_block, 2),
                (next_block, 1),
                (next_block + 9, 4)
            ]
        );
        assert_eq!(recording.xruns.late_events(), 2);
    }

    #[test]
    fn an_event_for_the_next_frame_is_in_time() {
        let mut recording = Recording::new();
        for block in 0..4 {
            let next_frame = recording.scheduler.next_frame();
            assert_eq!(next_frame, u64::from(block) * BLOCK);
            recording.schedule(next_frame, block).unwrap();
            recording.render(1);
        }

        assert_eq!(recording.xruns.late_events(), 0);
        assert_eq!(recording.ran().len(), 4);
    }

    #[test]
    fn a_cancelled_event_never_runs_and_the_others_do() {
        for blocks_before in [0, 1] {
            let mut recording = Recording::new();
            let ids = [600, 600, 601].map(|frame| recording.schedule(frame, frame as u32).unwrap());
            recording.render(blocks_before);
            assert_eq!(ids.map(|id| recording.scheduler.is_waiting(id)), [true; 3]);

            assert!(recording.scheduler.cancel(ids[1]));
            assert!(!recording.scheduler.cancel(ids[1]), "it is cancelled");
            let waiting = ids.map(|id| recording.scheduler.is_waiting(id));
            assert_eq!(waiting, [true, false, true]);
            recording.render(4);

            assert_eq!(ids.map(|id| recording.scheduler.is_waiting(id)), [false; 3]);
            assert_eq!(recording.ran(), [(600, 600), (601, 601)]);
            assert!(!recording.scheduler.cancel(ids[0]), "it has run");
            assert!(!recording.scheduler.cancel(ids[1]));
            assert_eq!(recording.xruns.late_events(), 0);
        }
    }

    #[test]
    fn an_old_id_does_not_cancel_the_event_that_has_its_place_now() {
        let mut recording = Recording::new();
        let old = recording.schedule(0, 1).unwrap();
        recording.render(1);
        let new = recording.schedule(300, 2).unwrap();
        assert_eq!(new.place(), old.place());

        assert!(!recording.scheduler.cancel(old));
        recording.render(1);

        assert_eq!(recording.ran(), [(0, 1), (300, 2)]);
    }

    #[test]
    fn a_full_queue_refuses_an_event_and_keeps_the_ones_that_wait() {
        let mut recording = Recording::new();
        let far_away = 10 * BLOCK;
        let ids: Vec<EventId> = (0..QUEUE_CAPACITY as u32)
            .map(|name| recording.schedule(far_away, name).unwrap())
            .collect();
        for _ in 0..2 {
            let refused = recording.schedule(0, 1_000);
            assert_eq!(refused, Err(ScheduleError::QueueFull));
            recording.render(1);
        }

        // A cancelled event leaves its place at the next block.
        assert!(recording.scheduler.cancel(ids[7]));
        assert_eq!(
            recording.schedule(far_away, 1_000),
            Err(ScheduleError::QueueFull)
        );
        assert_eq!(recording.xruns.refused_events(), 3);
        recording.render(1);
        recording.schedule(far_away, 1_000).unwrap();
        assert_eq!(recording.xruns.refused_events(), 3);
        recording.render(10);

        let names: Vec<u32> = recording.ran().iter().map(|(_, name)| *name).collect();
        let expected: Vec<u32> = (0..QUEUE_CAPACITY as u32)
            .filter(|name| *name != 7)
            .chain([1_000])
            .collect();
        assert_eq!(names, expected);
        for name in 0..QUEUE_CAPACITY as u32 {
            recording.schedule(far_away, name).unwrap();
        }
    }

    #[test]
    fn events_scheduled_and_cancelled_while_blocks_render_run_once_or_never() {
        let mut recording = Recording::new();
        let target = recording.target;
        let (mut scheduler, mut timeline) = timeline(&recording.xruns);
        let render_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !timeline.queue.is_abandoned() || !timeline.waiting.is_empty() {
                timeline.render(&mut recording.graph);
                assert!(Instant::now() < deadline, "events keep waiting");
            }
            // The queue can still have events, up to 600 frames ahead.
            for _ in 0..4 {
                timeline.render(&mut recording.graph);
            }
            recording.ran.lock().unwrap().clone()
        });

        let mut expected = Vec::new();
        let mut waiting = Vec::new();
        for name in 0..20_000 {
            let frame = scheduler.next_frame() + u64::from(name % 7) * 100;
            let action = Action::Stop { fade_frames: name };
            let id = loop {
                match scheduler.schedule(frame, target, action, 0) {
                    Ok(id) => break id,
                    Err(_) => thread::yield_now(),
                }
            };
            waiting.push((id, name));
            if name % 3 == 0 {
                let (id, name) = waiting.swap_remove(name as usize % waiting.len());
                if !scheduler.cancel(id) {
                    expected.push(name);
                }
            }
        }
        expected.extend(waiting.iter().map(|(_, name)| *name));
        drop(scheduler);

        let ran = render_thread.join().unwrap();
        let mut names: Vec<u32> = ran.iter().map(|(_, name)| *name).collect();
        names.sort_unstable();
        expected.sort_unstable();
        assert_eq!(names, expected);
    }

    #[test]
    fn an_event_for_what_no_graph_has_is_counted() {
        let xruns = XrunCounters::default();
        let (mut scheduler, mut timeline) = timeline(&xruns);
        let crossfader = CrossfaderHandle::default();
        let id = scheduler
            .ramp_at(&crossfader, 0, 1.0, Duration::ZERO)
            .unwrap();

        timeline.render(&mut constant_graph(0.0));

        assert_eq!(xruns.late_events(), 1);
        assert!(!scheduler.cancel(id));
    }

    /// Players into a graph on a timeline. Without a crossfader their sum is the output.
    struct Show {
        players: Vec<PlayerHandle>,
        decks: Vec<Deck>,
        crossfader: Option<CrossfaderHandle>,
        graph: Box<Graph>,
        scheduler: Scheduler,
        timeline: Timeline,
        xruns: XrunCounters,
    }

    fn graph_of(players: &[PlayerHandle], crossfader: Option<&CrossfaderHandle>) -> Graph {
        let mut builder = GraphBuilder::new();
        let output_node = match crossfader {
            Some(crossfader) => builder.add(crossfader.node()),
            None => builder.add(Bus),
        };
        let nodes: Vec<NodeId> = players
            .iter()
            .map(|player| builder.add(player.node()))
            .collect();
        for (index, node) in nodes.into_iter().enumerate() {
            let input = match crossfader {
                Some(_) => [INPUT_A, INPUT_B][index],
                None => 0,
            };
            builder.connect_to_input(node, output_node, input);
        }
        builder.compile(output_node).unwrap()
    }

    impl Show {
        /// A player for each of `songs`, loaded and paused at its start, at engine frame 0.
        fn new(songs: &[&Path], crossfader: Option<CrossfaderHandle>) -> Self {
            let mut show = Self::with_empty_decks(songs.len(), crossfader);
            for (deck, song) in show.decks.iter().zip(songs) {
                deck.load(song);
                render_until_loaded(deck, &mut show.graph);
            }
            show
        }

        fn with_empty_decks(count: usize, crossfader: Option<CrossfaderHandle>) -> Self {
            let (decks, players): (Vec<Deck>, Vec<PlayerHandle>) = (0..count)
                .map(|_| {
                    let (deck, output) = new_deck();
                    (deck, PlayerHandle::new(output))
                })
                .unzip();
            let xruns = XrunCounters::default();
            let (scheduler, timeline) = timeline(&xruns);
            Self {
                graph: Box::new(graph_of(&players, crossfader.as_ref())),
                players,
                decks,
                crossfader,
                scheduler,
                timeline,
                xruns,
            }
        }

        /// One player, whose deck has what the test gives it.
        fn fed_by_hand() -> (DeckFeed, Self) {
            let (feed, output) = DeckFeed::new();
            let mut show = Self::with_empty_decks(0, None);
            show.players = vec![PlayerHandle::new(output)];
            show.graph = Box::new(graph_of(&show.players, None));
            (feed, show)
        }

        fn play_at(&mut self, player: usize, frame: u64) -> EventId {
            self.scheduler
                .play_at(&self.players[player], frame)
                .unwrap()
        }

        /// For the first song of the deck.
        fn stop_at(&mut self, player: usize, frame: u64, fade_frames: u64) -> EventId {
            self.stop_song_at(player, Some(1), frame, fade_frames)
        }

        fn stop_song_at(
            &mut self,
            player: usize,
            song: Option<u64>,
            frame: u64,
            fade_frames: u64,
        ) -> EventId {
            let fade = length_of(fade_frames);
            self.scheduler
                .stop_at(&self.players[player], song, frame, fade)
                .unwrap()
        }

        /// The next `blocks` blocks of the output, both channels.
        fn render(&mut self, blocks: u64) -> [Vec<f32>; 2] {
            let rendered = render_on_timeline(
                &mut self.graph,
                &mut self.timeline,
                length_of(blocks * BLOCK),
                Script::new(),
            )
            .unwrap();
            [0, 1].map(|channel| rendered.channel(channel).to_vec())
        }

        /// Renders until the deck of the first player sends an event.
        fn render_until_event(&mut self) -> DeckEvent {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                self.render(1);
                if let Ok(event) = self.decks[0].events().try_recv() {
                    return event;
                }
                assert!(Instant::now() < deadline, "no deck event within 10 s");
                thread::sleep(Duration::from_millis(1));
            }
        }

        fn late_events(&self) -> u64 {
            self.xruns.late_events()
        }
    }

    /// In frames of the song.
    fn position_of(player: &PlayerHandle) -> u64 {
        (player.position().as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u64
    }

    fn silence_then_ramp(first_frame: usize) -> impl Fn(usize) -> f32 {
        move |frame| {
            frame
                .checked_sub(first_frame)
                .map_or(0.0, |song_frame| ramp_sample(song_frame as u64))
        }
    }

    /// A ramp song that rested at `song_frame` and goes on from there in `first_frame`.
    fn silence_then_goes_on(first_frame: usize, song_frame: u64) -> impl Fn(usize) -> f32 {
        move |frame| {
            frame.checked_sub(first_frame).map_or(0.0, |index| {
                ramp_sample(song_frame + index as u64) * soft_start_gain(index)
            })
        }
    }

    /// The frames that a song still plays on its way down to a pause.
    const PAUSE_FRAMES: usize = 239;

    fn ramp_down_gain(index: usize) -> f32 {
        239_usize.saturating_sub(index) as f32 / 240.0
    }

    fn assert_samples(actual: &[f32], expected: impl Fn(usize) -> f32) {
        for (frame, sample) in actual.iter().enumerate() {
            assert_eq!(*sample, expected(frame), "frame {frame}");
        }
    }

    fn assert_close(actual: &[f32], expected: impl Fn(usize) -> f32) {
        for (frame, sample) in actual.iter().enumerate() {
            let expected = expected(frame);
            assert!(
                (sample - expected).abs() < 1e-6,
                "frame {frame}: {sample} is not {expected}"
            );
        }
    }

    #[test]
    fn a_song_starts_with_its_first_sample_in_exactly_the_planned_frame() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        for first_frame in [0, 1, 255, 256, 257, 511, 1_000] {
            let mut show = Show::new(&[&song], None);

            show.play_at(0, first_frame);
            let [left, right] = show.render(8);

            assert_samples(&left, silence_then_ramp(first_frame as usize));
            assert_samples(&right, |frame| -left[frame]);
            let player = &show.players[0];
            assert!(player.is_playing());
            assert_eq!(position_of(player), 8 * BLOCK - first_frame);
            assert_eq!((player.underruns(), show.late_events()), (0, 0));
        }
    }

    #[test]
    fn a_start_that_is_late_plays_the_whole_song_from_the_next_block_on() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.render(2);

        show.play_at(0, BLOCK + 3);
        let [left, _] = show.render(4);

        assert_samples(&left, silence_then_ramp(0));
        assert_eq!(show.late_events(), 1);
    }

    #[test]
    fn a_player_that_plays_already_goes_on_and_one_that_was_paused_goes_on_from_there() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].play();

        show.play_at(0, 300);
        assert_samples(&show.render(3)[0], silence_then_ramp(0));

        show.players[0].pause();
        show.play_at(0, 3 * BLOCK + 300);
        let [left, _] = show.render(3);
        assert_close(&left[..PAUSE_FRAMES], |frame| {
            ramp_sample(3 * BLOCK + frame as u64) * ramp_down_gain(frame)
        });
        assert_samples(
            &left[PAUSE_FRAMES..],
            silence_then_goes_on(300 - PAUSE_FRAMES, 3 * BLOCK + PAUSE_FRAMES as u64),
        );
        assert_eq!(show.late_events(), 0);
    }

    #[test]
    fn a_start_in_the_block_of_a_pause_waits_for_the_end_of_the_ramp() {
        let directory = tempfile::tempdir().unwrap();
        for first_frame in [0, 100, 250] {
            let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
            show.players[0].play();
            show.render(1);

            show.players[0].pause();
            show.play_at(0, BLOCK + first_frame);
            let [left, _] = show.render(3);

            assert_close(&left[..BLOCK_FRAMES], |frame| {
                ramp_sample(BLOCK + frame as u64) * ramp_down_gain(frame)
            });
            assert_samples(
                &left[BLOCK_FRAMES..],
                silence_then_goes_on(0, BLOCK + PAUSE_FRAMES as u64),
            );
            assert!(show.players[0].is_playing());
            assert_eq!(show.late_events(), 1);
        }
    }

    #[test]
    fn the_soft_start_of_a_song_that_goes_on_does_not_show_the_blocks_or_what_comes_in_meanwhile() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let changes: [fn(&mut Show); 4] = [
            |_| {},
            |show| show.players[0].play(),
            |show| {
                show.players[0].pause();
                show.players[0].play();
            },
            |show| *show.graph = graph_of(&show.players, None),
        ];
        // From the first milliseconds of the song too.
        for (rests_at, goes_on_at) in [(1, 1), (1, 255), (200, 256), (200, 455), (300, 500)] {
            for change in changes {
                let mut show = show_at_rest(&song, rests_at);
                show.play_at(0, show.scheduler.next_frame() + goes_on_at);

                // The block of the start, and then the rest.
                let blocks = goes_on_at / BLOCK + 1;
                let mut left = show.render(blocks)[0].clone();
                change(&mut show);
                left.extend_from_slice(&show.render(3)[0]);

                assert_samples(&left, silence_then_goes_on(goes_on_at as usize, rests_at));
                assert_eq!((show.players[0].underruns(), show.late_events()), (0, 0));
            }
        }
    }

    #[test]
    fn a_song_that_is_paused_during_its_soft_start_comes_in_softly_again() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = show_at_rest(&ramp_song(directory.path(), 4_000), 10);
        show.play_at(0, show.scheduler.next_frame() + 200);
        show.render(1);

        show.players[0].pause();
        // It played 56 frames after the start.
        assert_close(&show.render(1)[0], |frame| {
            ramp_sample(66 + frame as u64) * soft_start_gain(56 + frame) * ramp_down_gain(frame)
        });
        show.players[0].play();

        let resting = 66 + PAUSE_FRAMES as u64;
        assert_samples(&show.render(2)[0], silence_then_goes_on(0, resting));
    }

    #[test]
    fn a_read_that_stalls_during_the_soft_start_goes_down_from_there() {
        let (mut feed, mut show) = Show::fed_by_hand();
        let rests_at = BLOCK + PAUSE_FRAMES as u64;
        let read_first = rests_at as usize + 390;
        feed.push(&ramp_samples(0..read_first));
        show.players[0].play();
        show.render(1);
        show.players[0].pause();
        show.render(1);
        show.play_at(0, 2 * BLOCK + 200);
        assert_samples(&show.render(1)[0][200..], silence_then_goes_on(0, rests_at));

        // It played 56 frames after the start.
        let stalls_at = rests_at + 56;
        assert_close(&show.render(1)[0], |frame| {
            ramp_sample(stalls_at + frame as u64)
                * soft_start_gain(56 + frame)
                * ramp_down_gain(frame)
        });
        feed.push(&ramp_samples(read_first..2_500));

        let silent_at = stalls_at + PAUSE_FRAMES as u64;
        assert_samples(&show.render(2)[0], silence_then_goes_on(0, silent_at));
    }

    #[test]
    fn a_planned_start_waits_in_silence_while_the_deck_has_too_little_to_ramp_down_again() {
        let (mut feed, mut show) = Show::fed_by_hand();
        // 6 frames to play in the block of the start, and a frame too few for a ramp after them.
        feed.push(&ramp_samples(0..6 + 239));
        show.play_at(0, 250);
        assert_samples(&show.render(2)[0], |_| 0.0);
        assert!(show.players[0].is_playing());

        feed.push(&ramp_samples(245..2_000));
        assert_samples(&show.render(2)[0], silence_then_ramp(0));
    }

    #[test]
    fn an_event_inside_the_block_of_a_stalled_read_does_not_cut_the_ramp_short() {
        let (mut feed, mut show) = Show::fed_by_hand();
        feed.push(&ramp_samples(0..256 + 400));
        show.players[0].play();
        show.play_at(0, BLOCK + 100);
        show.render(1);

        // The 400 frames are enough up to the event and not after it, so the ramp starts there and
        // goes on in the next block, here in another graph.
        let mut left = show.render(1)[0].clone();
        *show.graph = graph_of(&show.players, None);
        left.extend_from_slice(&show.render(1)[0]);
        assert_close(&left, |frame| {
            let gain = frame.checked_sub(100).map_or(1.0, ramp_down_gain);
            ramp_sample(BLOCK + frame as u64) * gain
        });
        assert_eq!(position_of(&show.players[0]), 256 + 100 + 239);
    }

    #[test]
    fn a_song_that_is_over_is_not_started_by_a_plan() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 1_000);
        for (planned_fade, fade_out, is_over_at) in [
            (None, None, 1_000),
            (None, Some(300), 300),
            (Some(0), None, 100),
            (Some(50), None, 150),
            (Some(100), None, 200),
        ] {
            let mut show = Show::new(&[&song], None);
            show.players[0].play();
            if let Some(frames) = fade_out {
                show.players[0].fade_out(length_of(frames));
            }
            if let Some(frames) = planned_fade {
                show.stop_at(0, 100, frames);
            }
            // In the block that it ends in, and in a later one.
            show.play_at(0, is_over_at);
            show.play_at(0, 6 * BLOCK + 9);

            let [left, _] = show.render(8);

            assert_samples(&left[is_over_at as usize..], |_| 0.0);
            assert!(!show.players[0].is_playing());
            assert_eq!(show.players[0].planned_starts(), 0);
            assert_eq!(show.late_events(), 2);

            show.decks[0].load(ramp_song(directory.path(), 4_000));
            render_until_loaded(&show.decks[0], &mut show.graph);
            show.play_at(0, 8 * BLOCK + 9);
            assert_samples(&show.render(4)[0], silence_then_ramp(9));
        }
    }

    #[test]
    fn a_song_that_faded_out_and_that_somebody_played_again_can_be_started_by_a_plan() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].play();
        show.stop_at(0, 100, 0);
        show.render(1);
        show.players[0].play();
        show.render(1);
        show.players[0].pause();
        show.render(1);

        show.play_at(0, 3 * BLOCK);

        let rests_at = 100 + BLOCK + PAUSE_FRAMES as u64;
        assert_samples(&show.render(3)[0], silence_then_goes_on(0, rests_at));
    }

    fn fade_gain(index: usize, length: usize) -> f32 {
        let left = (length - index - 1) as f32 / length as f32;
        left * left
    }

    #[test]
    fn a_planned_stop_fades_from_exactly_its_frame_and_ends_the_song() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        for (first_frame, fade_frames) in [
            (0, 700),
            (300, 1),
            (300, 100),
            (300, 212),
            (511, 1_000),
            (512, 256),
        ] {
            let mut show = Show::new(&[&song], None);
            show.players[0].play();

            show.stop_at(0, first_frame as u64, fade_frames as u64);
            let [left, right] = show.render(8);

            assert_close(&left, |frame| {
                let gain = match frame.checked_sub(first_frame) {
                    None => 1.0,
                    Some(index) if index < fade_frames => fade_gain(index, fade_frames),
                    Some(_) => 0.0,
                };
                ramp_sample(frame as u64) * gain
            });
            assert_samples(&right, |frame| -left[frame]);
            assert_samples(&left[..first_frame], silence_then_ramp(0));
            let player = &show.players[0];
            assert!(!player.is_playing());
            assert_eq!((player.faded(), player.ended()), (1, 0));
            assert_eq!(show.late_events(), 0);
        }
    }

    /// What is heard of a ramp song that starts in `first_frame` and fades out over `fade_frames`.
    fn silence_then_fades(first_frame: usize, fade_frames: usize) -> impl Fn(usize) -> f32 {
        move |frame| match frame.checked_sub(first_frame) {
            Some(index) if index < fade_frames => {
                ramp_sample(index as u64) * fade_gain(index, fade_frames)
            }
            _ => 0.0,
        }
    }

    #[test]
    fn a_planned_start_with_a_fade_out_waiting_fades_from_its_first_frame() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        for (first_frame, fade_frames) in [(0, 700), (1, 700), (300, 700), (300, 100), (511, 256)] {
            let mut show = Show::new(&[&song], None);
            show.players[0].fade_out(length_of(fade_frames as u64));

            show.play_at(0, first_frame as u64);
            let [left, _] = show.render(8);

            assert_close(&left, silence_then_fades(first_frame, fade_frames));
            let player = &show.players[0];
            assert!(!player.is_playing());
            assert_eq!((player.faded(), show.late_events()), (1, 0));
        }
    }

    #[test]
    fn a_start_that_waited_for_its_song_fades_from_its_first_frame_too() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = show_that_waits_for_its_song(&ramp_song(directory.path(), 4_000));
        show.players[0].fade_out(length_of(700));

        let samples = render_once_it_is_loaded(&mut show);

        let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
        assert_close(&samples, silence_then_fades(first_heard, 700));
        assert_eq!(show.players[0].faded(), 1);
    }

    #[test]
    fn a_planned_stop_without_a_fade_cuts_the_song_off_right_before_its_frame() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        for first_frame in [0, 1, 255, 256, 1_000] {
            let mut show = Show::new(&[&song], None);
            show.play_at(0, 0);

            show.stop_at(0, first_frame, 0);
            let [left, _] = show.render(5);

            assert_samples(&left, |frame| {
                if (frame as u64) < first_frame {
                    ramp_sample(frame as u64)
                } else {
                    0.0
                }
            });
            let player = &show.players[0];
            assert!(!player.is_playing());
            assert_eq!(position_of(player), first_frame);
            assert_eq!(player.faded(), 1);
        }
    }

    #[test]
    fn a_song_that_starts_and_stops_on_one_frame_is_silent() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.play_at(0, 300);
        show.stop_at(0, 300, 0);

        assert_samples(&show.render(4)[0], |_| 0.0);
        assert!(!show.players[0].is_playing());
        assert_eq!((show.players[0].faded(), show.late_events()), (1, 0));
    }

    #[test]
    fn a_stop_of_a_player_that_rests_does_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);

        show.stop_at(0, 10, 0);
        show.stop_at(0, 20, 1_000);
        show.render(1);
        show.players[0].play();

        assert_samples(&show.render(4)[0], silence_then_ramp(0));
        assert_eq!((show.players[0].faded(), show.late_events()), (0, 0));
    }

    #[test]
    fn of_two_fades_the_one_that_is_over_first_counts_and_the_gain_makes_no_step() {
        let directory = tempfile::tempdir().unwrap();
        let level = directory.path().join("level.wav");
        write_song(&level, 0..4_000, |_| [16_384, 16_384]);
        // The fades, as their first frame and length, and where the song ends.
        for (first, second, end) in [
            ((0, 2_000), (1_000, 300), 1_300),
            ((0, 1_000), (500, 501), 1_000),
            ((0, 1_000), (500, 500), 1_000),
            ((0, 1_000), (500, 2_000), 1_000),
        ] {
            let mut show = Show::new(&[&level], None);
            show.players[0].play();
            show.stop_at(0, first.0, first.1);
            show.stop_at(0, second.0, second.1);

            let [left, _] = show.render(12);

            let last_heard = left.iter().rposition(|sample| *sample > 0.0).unwrap();
            assert!(end - last_heard <= 3, "{last_heard} for {end}");
            assert!(left[end - 1..].iter().all(|sample| *sample == 0.0));
            for (frame, pair) in left.windows(2).enumerate() {
                let step = pair[0] - pair[1];
                assert!((0.0..0.5 * 0.005).contains(&step), "{step} at {frame}");
            }
            assert_eq!(show.players[0].faded(), 1);
        }
    }

    #[test]
    fn a_planned_stop_without_a_fade_cuts_a_fade_off() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].play();
        show.players[0].fade_out(length_of(2_000));

        show.stop_at(0, 700, 0);
        let [left, _] = show.render(6);

        assert!(left[699] > 0.0);
        assert!(left[700..].iter().all(|sample| *sample == 0.0));
        assert_eq!(show.players[0].faded(), 1);
    }

    #[test]
    fn a_planned_start_brings_a_song_that_fades_out_back() {
        let directory = tempfile::tempdir().unwrap();
        let level = directory.path().join("level.wav");
        write_song(&level, 0..4_500, |_| [16_384, 16_384]);
        // With another graph right after the block of the start, and without one.
        for new_graph in [false, true] {
            let mut show = Show::new(&[&level], None);
            show.players[0].play();
            show.players[0].fade_out(length_of(1_024));

            show.play_at(0, 700);
            let mut left = show.render(3)[0].clone();
            if new_graph {
                *show.graph = graph_of(&show.players, None);
            }
            left.extend_from_slice(&show.render(6)[0]);

            let held = fade_gain(699, 1_024);
            assert_close(&left, |frame| {
                let gain = match frame {
                    0..700 => fade_gain(frame, 1_024),
                    700..768 => held,
                    _ => (held + (1.0 - held) * (frame - 767) as f32 / 480.0).min(1.0),
                };
                0.5 * gain
            });
            assert!(show.players[0].is_playing());
            assert_eq!((show.players[0].faded(), show.late_events()), (0, 0));
        }
    }

    #[test]
    fn a_pause_leaves_a_planned_start_alone_and_drops_a_planned_fade_that_runs() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);

        show.play_at(0, 300);
        show.players[0].pause();
        show.players[0].stop();
        let [left, _] = show.render(2);
        assert_samples(&left, silence_then_ramp(300));

        show.stop_at(0, 2 * BLOCK, 2_000);
        show.render(1);
        show.players[0].pause();
        let paused_at = 3 * BLOCK - 300;
        assert_close(&show.render(1)[0], |frame| {
            let fade_gain = fade_gain(BLOCK_FRAMES + frame, 2_000);
            ramp_sample(paused_at + frame as u64) * fade_gain * ramp_down_gain(frame)
        });
        show.players[0].play();
        let resting = paused_at + PAUSE_FRAMES as u64;
        assert_samples(&show.render(2)[0], silence_then_goes_on(0, resting));
        assert_eq!(show.players[0].faded(), 0);
    }

    /// A cancelled start is silent, and a cancelled stop lets the song play on.
    #[test]
    fn a_cancelled_event_changes_nothing_of_what_plays() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);

        let start = show.play_at(0, 100);
        assert!(show.scheduler.cancel(start));
        assert_samples(&show.render(2)[0], |_| 0.0);

        show.play_at(0, 2 * BLOCK);
        let stop = show.stop_at(0, 5 * BLOCK, 0);
        show.render(1);
        assert!(show.scheduler.cancel(stop));
        let [left, _] = show.render(5);
        assert_samples(&left, |frame| ramp_sample(BLOCK + frame as u64));
        assert_eq!(show.late_events(), 0);
    }

    #[test]
    fn a_start_without_a_song_is_counted_and_does_not_wait_for_one() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 1_000);
        let mut show = Show::with_empty_decks(1, None);
        show.play_at(0, 10);
        show.render(1);
        assert_eq!(show.late_events(), 1);

        show.decks[0].load(&song);
        assert!(matches!(
            show.render_until_event(),
            DeckEvent::Loaded { .. }
        ));
        assert_samples(&show.render(4)[0], |_| 0.0);
        assert!(!show.players[0].is_playing());

        // One that has ended has nothing left to play.
        show.players[0].play();
        show.render(5);
        assert_eq!(show.players[0].ended(), 1);
        let next_frame = show.scheduler.next_frame();
        show.play_at(0, next_frame);
        show.render(2);
        assert_eq!((show.players[0].ended(), show.late_events()), (1, 2));
    }

    #[test]
    fn a_start_right_after_an_unload_does_not_wait_for_the_next_song() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let mut show = Show::new(&[&song], None);
        show.decks[0].unload();
        // The deck is at it by then, and waits for a block to let go of the audio.
        thread::sleep(Duration::from_millis(50));
        show.play_at(0, 0);
        show.render(1);

        show.decks[0].load(&song);
        render_until_loaded(&show.decks[0], &mut show.graph);

        assert_samples(&show.render(4)[0], |_| 0.0);
        assert!(!show.players[0].is_playing());
        assert_eq!(show.late_events(), 1);
    }

    #[test]
    fn a_start_after_the_song_was_unloaded_plays_and_ends_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].play();
        show.render(2);
        show.players[0].stop();
        show.decks[0].unload();
        let deadline = Instant::now() + Duration::from_secs(10);
        while show.players[0].position() != Duration::ZERO {
            show.render(1);
            assert!(Instant::now() < deadline, "the song stays in the deck");
        }

        let next_frame = show.scheduler.next_frame();
        show.play_at(0, next_frame + 10);
        // Long enough for the deck to be done with the unload.
        for _ in 0..30 {
            assert_samples(&show.render(1)[0], |_| 0.0);
            thread::sleep(Duration::from_millis(1));
        }

        let player = &show.players[0];
        assert!(!player.is_playing());
        assert_eq!((player.ended(), show.late_events()), (0, 1));
    }

    #[test]
    fn a_start_right_after_an_unload_plays_and_ends_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        // The deck takes a moment to take the unload up, so the start comes before that.
        for _ in 0..20 {
            let mut show = Show::new(&[&song], None);

            show.decks[0].unload();
            show.play_at(0, 10);
            for _ in 0..10 {
                assert_samples(&show.render(1)[0], |_| 0.0);
                thread::sleep(Duration::from_millis(1));
            }

            let player = &show.players[0];
            assert!(!player.is_playing());
            assert_eq!((player.ended(), show.late_events()), (0, 1));
        }
    }

    #[test]
    fn a_start_right_after_a_load_over_another_song_plays_only_the_new_one() {
        let directory = tempfile::tempdir().unwrap();
        let old_song = directory.path().join("level.wav");
        write_song(&old_song, 0..4_000, |_| [-16_384, -16_384]);
        let new_song = ramp_song(directory.path(), 4_000);
        for _ in 0..20 {
            let mut show = Show::new(&[&old_song], None);

            show.decks[0].load(&new_song);
            show.play_at(0, 10);
            let samples = render_once_it_is_loaded(&mut show);

            let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
            assert_samples(&samples, silence_then_ramp(first_heard));
            assert_eq!(show.late_events(), 1);
        }
    }

    #[test]
    fn a_start_while_a_load_fails_plays_the_song_that_was_there() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        for _ in 0..20 {
            let mut show = Show::new(&[&song], None);

            show.decks[0].load(directory.path().join("missing.wav"));
            show.play_at(0, 0);
            let samples = render_once_it_is_loaded(&mut show);

            let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
            assert_samples(&samples, silence_then_ramp(first_heard));
        }
    }

    /// A show whose song has come to rest at the frame `position`.
    fn show_at_rest(song: &Path, position: u64) -> Show {
        let mut show = Show::new(&[song], None);
        show.decks[0].seek(length_of(position), SeekMode::Exact);
        let event = render_until_event(&show.decks[0], &mut show.graph);
        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
        assert_eq!(position_of(&show.players[0]), position);
        show
    }

    /// A show whose song is on its way until `Deck::hold_loads` lets it go, and whose start has
    /// come.
    fn show_that_waits_for_its_song(song: &Path) -> Show {
        let mut show = Show::with_empty_decks(1, None);
        show.decks[0].hold_loads(true);
        show.decks[0].load(song);
        show.play_at(0, 300);
        assert_samples(&show.render(20)[0], |_| 0.0);
        assert_eq!(show.late_events(), 1);
        assert!(!show.players[0].is_playing());
        show
    }

    /// The blocks up to the one in which the deck of a show has answered the load, and four after it.
    fn render_once_it_is_loaded(show: &mut Show) -> Vec<f32> {
        show.decks[0].hold_loads(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut samples = Vec::new();
        while show.decks[0].events().try_recv().is_err() {
            samples.extend_from_slice(&show.render(1)[0]);
            assert!(Instant::now() < deadline, "the song did not load");
        }
        samples.extend_from_slice(&show.render(4)[0]);
        samples
    }

    #[test]
    fn a_start_whose_song_is_on_its_way_waits_for_it_and_counts_once() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = show_that_waits_for_its_song(&ramp_song(directory.path(), 48_000));

        let samples = render_once_it_is_loaded(&mut show);

        let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
        assert_eq!(first_heard % BLOCK_FRAMES, 0);
        assert!(samples.len() - first_heard >= 3 * BLOCK_FRAMES);
        assert_samples(&samples, silence_then_ramp(first_heard));
        assert!(show.players[0].is_playing());
        assert_eq!(show.late_events(), 1);
    }

    #[test]
    fn a_start_that_waits_for_its_song_is_taken_back_by_a_pause_a_stop_and_a_planned_stop() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let take_back: [fn(&mut Show); 3] = [
            |show| show.players[0].pause(),
            |show| show.players[0].stop(),
            |show| {
                let next_frame = show.scheduler.next_frame();
                show.stop_at(0, next_frame + 9, 0);
            },
        ];
        for take_back in take_back {
            let mut show = show_that_waits_for_its_song(&song);

            take_back(&mut show);
            let samples = render_once_it_is_loaded(&mut show);

            assert_samples(&samples, |_| 0.0);
            assert!(!show.players[0].is_playing());
            show.players[0].play();
            assert_samples(&show.render(4)[0], silence_then_ramp(0));
        }
    }

    #[test]
    fn a_start_that_waits_for_its_song_can_be_cancelled_until_it_runs() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let mut show = Show::with_empty_decks(1, None);
        show.decks[0].hold_loads(true);
        show.decks[0].load(&song);
        let start = show.play_at(0, 300);
        show.render(20);

        assert!(show.scheduler.is_waiting(start));
        assert!(show.scheduler.cancel(start));
        assert!(!show.scheduler.is_waiting(start));
        assert_samples(&render_once_it_is_loaded(&mut show), |_| 0.0);

        show.decks[0].hold_loads(true);
        show.decks[0].load(&song);
        let start = show.play_at(0, 0);
        show.render(20);
        render_once_it_is_loaded(&mut show);
        assert!(show.players[0].is_playing());
        assert!(!show.scheduler.cancel(start));
        assert_eq!(show.late_events(), 2);
    }

    #[test]
    fn a_planned_stop_is_for_its_own_song() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);

        // For the song that left the deck.
        let mut show = Show::new(&[&song], None);
        show.stop_at(0, 300, 0);
        let second = show.decks[0].load(&song);
        render_until_loaded(&show.decks[0], &mut show.graph);
        show.players[0].play();
        assert_samples(&show.render(4)[0], silence_then_ramp(0));
        assert_eq!(show.players[0].faded(), 0);
        show.stop_song_at(0, Some(second), 4 * BLOCK + 9, 0);
        assert_samples(&show.render(1)[0][9..], |_| 0.0);

        // For the one on its way: the one before it plays on, and a start that waits goes.
        let mut show = Show::new(&[&song], None);
        show.decks[0].hold_loads(true);
        let second = show.decks[0].load(&song);
        show.play_at(0, 0);
        show.render(1);
        show.players[0].play();
        show.stop_song_at(0, Some(second), 300, 0);
        assert_samples(&show.render(2)[0], silence_then_ramp(0));
        show.players[0].pause();
        assert_samples(&render_once_it_is_loaded(&mut show)[BLOCK_FRAMES..], |_| {
            0.0
        });

        // For the one that is there: a start that waits for the next one stays.
        let mut show = Show::new(&[&song], None);
        show.decks[0].hold_loads(true);
        show.decks[0].load(&song);
        show.play_at(0, 0);
        show.stop_at(0, 300, 0);
        show.render(2);
        let samples = render_once_it_is_loaded(&mut show);
        let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
        assert_samples(&samples, silence_then_ramp(first_heard));
    }

    #[test]
    fn a_planned_stop_gets_its_song_once_the_deck_knows_of_it() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let mut show = Show::new(&[&song], None);
        show.players[0].expect_song(true);
        let stop = show.stop_song_at(0, None, 300, 0);
        show.players[0].play();
        // It isn't for the song that is there.
        assert_samples(&show.render(2)[0], silence_then_ramp(0));
        assert!(!show.scheduler.is_waiting(stop));

        let stop = show.stop_song_at(0, None, 6 * BLOCK, 0);
        let second = show.decks[0].load(&song);
        show.scheduler.set_song(stop, second);
        show.players[0].expect_song(false);
        render_until_loaded(&show.decks[0], &mut show.graph);
        let played = show.render(5)[0].clone();
        assert_samples(&played[4 * BLOCK_FRAMES..], |_| 0.0);
        assert!(played[4 * BLOCK_FRAMES - 1] != 0.0);
    }

    #[test]
    fn a_start_while_the_song_before_fades_out_waits_for_the_next_one() {
        let directory = tempfile::tempdir().unwrap();
        let level = directory.path().join("level.wav");
        write_song(&level, 0..4_500, |_| [-16_384, -16_384]);
        let starts: [fn(&mut Show); 2] = [
            |show| show.players[0].play(),
            |show| {
                show.play_at(0, 0);
                show.render(1);
            },
        ];
        for start in starts {
            let mut show = Show::new(&[&level], None);
            start(&mut show);
            let first_frame = show.scheduler.next_frame();
            show.players[0].fade_out(length_of(1_024));
            show.decks[0].hold_loads(true);
            show.decks[0].load(ramp_song(directory.path(), 4_000));

            show.play_at(0, first_frame + 500);
            let [left, _] = show.render(6);

            assert_close(&left, |frame| {
                -0.5 * if frame < 1_024 {
                    fade_gain(frame, 1_024)
                } else {
                    0.0
                }
            });
            assert_eq!((show.players[0].faded(), show.late_events()), (1, 1));
            let samples = render_once_it_is_loaded(&mut show);
            let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
            assert_samples(&samples, silence_then_ramp(first_heard));
            assert_eq!(show.late_events(), 1);
        }
    }

    #[test]
    fn a_start_whose_load_fails_does_not_wait_for_the_next_song() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::with_empty_decks(1, None);
        show.decks[0].load(directory.path().join("missing.wav"));
        show.play_at(0, 0);
        let event = show.render_until_event();
        assert!(matches!(event, DeckEvent::LoadFailed { .. }), "{event:?}");
        show.render(1);

        show.decks[0].load(ramp_song(directory.path(), 4_000));
        let event = show.render_until_event();
        assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");

        assert_samples(&show.render(4)[0], |_| 0.0);
        assert_eq!(show.late_events(), 1);
    }

    #[test]
    fn a_start_waits_for_a_song_that_the_deck_does_not_know_of_yet_and_counts_once() {
        let directory = tempfile::tempdir().unwrap();
        let level = directory.path().join("level.wav");
        write_song(&level, 0..4_500, |_| [-16_384, -16_384]);
        for songs_before in [&[][..], &[level.as_path()]] {
            let mut show = Show::with_empty_decks(1, None);
            for song in songs_before {
                show.decks[0].load(song);
                render_until_loaded(&show.decks[0], &mut show.graph);
            }
            show.players[0].expect_song(true);
            show.play_at(0, 300);
            assert_samples(&show.render(6)[0], |_| 0.0);

            show.decks[0].load(ramp_song(directory.path(), 48_000));
            show.players[0].expect_song(false);
            let samples = render_once_it_is_loaded(&mut show);

            let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
            assert_samples(&samples, silence_then_ramp(first_heard));
            assert_eq!(show.late_events(), 1);
            assert_eq!(show.players[0].planned_starts(), 1);
        }
    }

    #[test]
    fn a_start_goes_to_the_song_that_was_there_when_the_expected_one_does_not_come() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].expect_song(true);
        show.play_at(0, 300);
        show.render(4);

        show.players[0].expect_song(false);
        assert_samples(&show.render(4)[0], silence_then_ramp(0));

        let mut show = Show::with_empty_decks(1, None);
        show.players[0].expect_song(true);
        show.play_at(0, 300);
        show.render(4);
        show.players[0].expect_song(false);
        show.render(1);
        show.decks[0].load(ramp_song(directory.path(), 4_000));
        render_until_loaded(&show.decks[0], &mut show.graph);
        assert_samples(&show.render(4)[0], |_| 0.0);
    }

    #[test]
    fn only_a_planned_start_that_starts_the_song_counts_as_one() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].play();
        show.play_at(0, 300);
        show.render(2);
        assert_eq!(show.players[0].planned_starts(), 0);

        show.players[0].pause();
        show.play_at(0, 3 * BLOCK);
        show.render(4);

        assert_eq!(show.players[0].planned_starts(), 1);
        assert_eq!(show.late_events(), 0);
    }

    #[test]
    fn a_song_that_came_in_rests_unless_a_planned_start_has_started_it_or_waits_for_it() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);

        let mut show = Show::new(&[&song], None);
        show.players[0].play_fading_out(length_of(1_024));
        show.players[0].pause_unless_planned(1);
        assert_samples(&show.render(4)[0], |_| 0.0);
        show.players[0].play();
        assert_samples(&show.render(4)[0], silence_then_ramp(0));

        let mut show = Show::new(&[&song], None);
        show.play_at(0, 300);
        show.render(2);
        show.players[0].pause_unless_planned(1);
        assert_samples(&show.render(4)[0], |frame| ramp_sample(frame as u64 + 212));

        // The song before it can still play by then, such as in a fade-out.
        for plays in [false, true] {
            let mut show = show_that_waits_for_its_song(&song);
            if plays {
                show.players[0].play();
            }
            show.players[0].pause_unless_planned(1);
            let samples = render_once_it_is_loaded(&mut show);
            let first_heard = samples.iter().position(|sample| *sample != 0.0).unwrap();
            assert_samples(&samples, silence_then_ramp(first_heard));
        }
    }

    #[test]
    fn a_song_that_comes_in_after_one_that_a_plan_started_rests() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let mut show = Show::new(&[&song], None);
        show.play_at(0, 0);
        show.render(1);

        let second = show.decks[0].load(&song);
        render_until_loaded(&show.decks[0], &mut show.graph);
        show.players[0].pause_unless_planned(second);

        show.render(1);
        assert!(!show.players[0].is_playing());
        assert_samples(&show.render(2)[0], |_| 0.0);
    }

    #[test]
    fn a_fade_out_that_is_forgotten_does_not_come_with_the_next_song() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].fade_out(length_of(700));

        show.players[0].forget_fade_out();
        show.play_at(0, 300);

        assert_samples(&show.render(6)[0], silence_then_ramp(300));
    }

    #[test]
    fn a_song_says_the_frame_that_it_is_over_at_and_the_next_one_joins_it_there() {
        let directory = tempfile::tempdir().unwrap();
        let level = directory.path().join("level.wav");
        write_song(&level, 0..2_000, |_| [-16_384, 16_384]);
        let mut show = Show::new(&[&level, &ramp_song(directory.path(), 4_000)], None);
        assert_eq!(show.players[0].ends_at(), None);

        show.play_at(0, 300);
        let mut samples = show.render(2)[0].clone();
        let ends_at = show.players[0].ends_at().unwrap();
        show.play_at(1, ends_at);
        while show.players[0].ends_at().is_some() {
            assert_eq!(show.players[0].ends_at(), Some(ends_at));
            samples.extend_from_slice(&show.render(1)[0]);
        }
        samples.extend_from_slice(&show.render(2)[0]);

        assert_eq!(ends_at, 2_300);
        assert_samples(&samples, |frame| match frame {
            0..300 => 0.0,
            300..2_300 => -0.5,
            _ => ramp_sample(frame as u64 - 2_300),
        });
        assert_eq!(show.late_events(), 0);
    }

    #[test]
    fn a_song_is_over_at_another_frame_after_a_pause_and_during_a_fade_out() {
        let directory = tempfile::tempdir().unwrap();
        let mut show = Show::new(&[&ramp_song(directory.path(), 4_000)], None);
        show.players[0].play();
        show.render(1);
        assert_eq!(show.players[0].ends_at(), Some(4_000));

        show.players[0].pause();
        show.render(3);
        assert_eq!(show.players[0].ends_at(), None);
        show.players[0].play();
        show.render(1);
        // It played on for the ramp down.
        let played = (BLOCK + PAUSE_FRAMES as u64) as i64;
        let ends_at = (4 * BLOCK as i64 + 4_000 - played) as u64;
        assert_eq!(show.players[0].ends_at(), Some(ends_at));

        show.stop_at(0, 6 * BLOCK, 700);
        show.render(1);
        assert_eq!(show.players[0].ends_at(), Some(ends_at));
        show.render(1);
        assert_eq!(show.players[0].ends_at(), Some(6 * BLOCK + 700));
        show.render(3);
        assert_eq!(show.players[0].ends_at(), None);
    }

    #[test]
    fn a_fade_out_that_can_be_longer_than_the_rest_of_the_song_says_no_end_yet() {
        let (mut feed, mut show) = Show::fed_by_hand();
        feed.push(&ramp_samples(0..1_000));
        show.players[0].play();
        show.players[0].fade_out(length_of(4_000));
        show.render(1);
        assert_eq!(show.players[0].ends_at(), None);

        // The song ends before the fade does.
        feed.push(&ramp_samples(1_000..2_000));
        feed.end();
        show.render(1);
        assert_eq!(show.players[0].ends_at(), Some(2_000));

        let (mut feed, mut show) = Show::fed_by_hand();
        feed.push(&ramp_samples(0..1_000));
        show.players[0].play();
        show.players[0].fade_out(length_of(1_100));
        show.render(1);
        assert_eq!(show.players[0].ends_at(), None);
        // The song goes on for longer than the fade does.
        feed.push(&ramp_samples(1_000..1_200));
        show.render(1);
        assert_eq!(show.players[0].ends_at(), Some(1_100));
    }

    /// Renders silent blocks up to the one that a song starts in, and returns that one.
    fn render_until_heard(show: &mut Show) -> Vec<f32> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let [left, _] = show.render(1);
            if left.iter().any(|sample| *sample != 0.0) {
                return left;
            }
            assert!(Instant::now() < deadline, "the song did not start");
        }
    }

    #[test]
    fn a_start_right_after_a_stop_and_a_rewind_plays_from_the_start_of_the_song() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        for (is_planned, waits_for_the_rewind) in
            [(true, false), (true, true), (false, false), (false, true)]
        {
            let mut show = Show::new(&[&song], None);
            show.players[0].play();
            show.render(4);

            show.players[0].stop();
            show.decks[0].rewind_song(1);
            if waits_for_the_rewind {
                // Long enough for the deck to have the start of the song at hand, and to wait for
                // the next block to switch to it.
                thread::sleep(Duration::from_millis(20));
            }
            if is_planned {
                show.play_at(0, 4 * BLOCK + 100);
            }
            let [ramp_down, _] = show.render(1);
            assert_close(&ramp_down, |frame| {
                ramp_sample(4 * BLOCK + frame as u64) * ramp_down_gain(frame)
            });
            if !is_planned {
                show.players[0].play();
            }
            let heard = render_until_heard(&mut show);

            assert_samples(&heard, silence_then_ramp(0));
            assert!(show.players[0].is_playing());
            assert_eq!(show.players[0].underruns(), 0);
            assert_eq!(show.late_events(), u64::from(is_planned));
        }
    }

    /// Renders the song that plays until the deck switches to other audio: the old one fades out in
    /// the last of these blocks, and the deck queues the new one a moment later. `before_each_block`
    /// gets the player.
    fn render_until_switched(show: &mut Show, before_each_block: impl Fn(&PlayerHandle)) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            before_each_block(&show.players[0]);
            let before = position_of(&show.players[0]);
            show.render(1);
            if !(before..=before + BLOCK).contains(&position_of(&show.players[0])) {
                return;
            }
            assert!(Instant::now() < deadline, "the deck did not switch");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_start_after_a_song_was_cut_off_during_a_switch_is_soft_only_in_the_middle_of_a_song() {
        let directory = tempfile::tempdir().unwrap();
        // Longer than the read-ahead, so the seek has to read the file.
        let song = ramp_song(directory.path(), 30 * SAMPLE_RATE);
        let next_song = ramp_song(directory.path(), 4_000);
        let switches: [fn(&Show, &Path); 2] = [
            |show, _| show.decks[0].seek(Duration::from_secs(20), SeekMode::Exact),
            |show, next_song| {
                show.decks[0].load(next_song);
            },
        ];
        let cut_off: fn(&mut Show) = |show| {
            let next_frame = show.scheduler.next_frame();
            for song in [1, 2] {
                show.stop_song_at(0, Some(song), next_frame, 0);
            }
        };
        let stop: fn(&mut Show) = |show| show.players[0].stop();
        for switch in switches {
            for (cut, is_planned) in [(cut_off, false), (stop, false), (stop, true)] {
                let mut show = Show::new(&[&song], None);
                show.players[0].play();
                show.render(4);
                switch(&show, &next_song);
                render_until_switched(&mut show, |_| {});

                cut(&mut show);
                show.render(1);
                // The new audio is all there by now.
                let event = show.decks[0]
                    .events()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
                let position = position_of(&show.players[0]);
                let underruns = show.players[0].underruns();
                if is_planned {
                    let next_frame = show.scheduler.next_frame();
                    show.play_at(0, next_frame);
                } else {
                    show.players[0].play();
                }

                let [left, _] = show.render(1);
                if position == 0 {
                    assert_samples(&left, silence_then_ramp(0));
                } else {
                    assert_samples(&left, silence_then_goes_on(0, position));
                }
                assert_eq!(show.players[0].underruns(), underruns, "{event:?}");
                assert_eq!(show.late_events(), 0);
            }
        }
    }

    fn go_back_to_the_start(deck: &Deck, _next_song: &Path) {
        deck.seek(Duration::ZERO, SeekMode::Exact);
    }

    fn load_the_next_song(deck: &Deck, next_song: &Path) {
        deck.load(next_song);
    }

    /// A fade-out ends in the block in which the deck switches to the start of a song, and `start`
    /// comes before a block without the player.
    fn assert_starts_sharp_after_a_fade_that_ends_in_a_switch(
        switches: &[fn(&Deck, &Path)],
        start: impl Fn(&mut Show),
    ) {
        let directory = tempfile::tempdir().unwrap();
        // Longer than the blocks that render until the switch.
        let song = ramp_song(directory.path(), 30 * SAMPLE_RATE);
        let next_song = ramp_song(directory.path(), 4_000);
        for switch in switches {
            let mut show = Show::new(&[&song], None);
            show.players[0].play();
            show.render(4);
            switch(&show.decks[0], &next_song);
            render_until_switched(&mut show, |player| {
                player.play_fading_out(length_of(BLOCK));
            });
            assert!(!show.players[0].is_playing());
            // The new audio is all there by now.
            show.decks[0]
                .events()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
            let position = position_of(&show.players[0]);

            start(&mut show);
            let [left, _] = show.render(2);

            // The deck can have had the new audio in the block of the switch already.
            if position == 0 {
                assert_samples(&left, silence_then_ramp(0));
            } else {
                assert_samples(&left, silence_then_goes_on(0, position));
            }
            assert_eq!(show.late_events(), 0);
        }
    }

    #[test]
    fn a_planned_start_of_a_song_that_came_in_as_the_one_before_faded_out_has_a_sharp_first_sound()
    {
        // After the seek it is the song that faded out, which a plan doesn't start.
        assert_starts_sharp_after_a_fade_that_ends_in_a_switch(&[load_the_next_song], |show| {
            let next_frame = show.scheduler.next_frame();
            show.play_at(0, next_frame);
        });
    }

    #[test]
    fn the_last_song_that_is_over_is_the_one_that_faded_out_and_not_the_one_that_came_in() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 30 * SAMPLE_RATE);
        let mut show = Show::new(&[&song], None);
        assert_eq!(show.players[0].last_song_over(), 0);
        show.players[0].play();
        show.render(1);
        let second = show.decks[0].load(&song);
        // Longer than the load takes.
        let fade = Duration::from_secs(1);
        render_until_switched(&mut show, |player| player.fade_out(fade));
        assert_eq!(show.players[0].faded(), 0);

        show.render(200);
        assert_eq!(show.players[0].faded(), 1);
        assert_eq!(show.players[0].last_song_over(), 1);
        show.players[0].play();
        show.render(1);
        assert_eq!(show.players[0].last_song_over(), 1);

        let next_frame = show.scheduler.next_frame();
        show.stop_song_at(0, Some(second), next_frame, 0);
        show.render(1);
        assert_eq!(show.players[0].last_song_over(), second);
    }

    #[test]
    fn a_play_right_after_a_fade_that_ended_in_a_switch_has_a_sharp_first_sound() {
        assert_starts_sharp_after_a_fade_that_ends_in_a_switch(
            &[go_back_to_the_start, load_the_next_song],
            |show| show.players[0].play(),
        );
    }

    #[test]
    fn a_song_that_loads_after_an_eject_starts_with_its_first_sample() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 4_000);
        let mut show = Show::new(&[&song], None);
        show.players[0].play();
        show.render(1);

        show.players[0].stop();
        show.decks[0].unload();
        // Long enough for the deck to take the unload up, and to wait for the next block.
        thread::sleep(Duration::from_millis(20));
        show.render(1);
        show.decks[0].load(ramp_song(directory.path(), 4_500));
        let event = show.render_until_event();
        assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
        let next_frame = show.scheduler.next_frame();
        show.play_at(0, next_frame + 30);

        assert_samples(&show.render(2)[0], silence_then_ramp(30));
        assert_eq!((show.players[0].underruns(), show.late_events()), (0, 0));
    }

    #[test]
    fn a_start_while_a_seek_is_on_its_way_plays_from_where_it_lands() {
        let directory = tempfile::tempdir().unwrap();
        // Longer than the read-ahead, so the seek has to read the file.
        let song = ramp_song(directory.path(), 30 * SAMPLE_RATE);
        let mut show = Show::new(&[&song], None);
        let target = 20 * u64::from(SAMPLE_RATE);

        show.decks[0].seek(Duration::from_secs(20), SeekMode::Exact);
        show.play_at(0, 0);

        // Until the deck has taken the seek up. It can't be over without a block.
        let deadline = Instant::now() + Duration::from_secs(10);
        while show.decks[0].is_ready() {
            assert!(Instant::now() < deadline, "the deck does not seek");
            thread::yield_now();
        }
        let heard = loop {
            let [left, _] = show.render(1);
            if left.iter().any(|sample| *sample != 0.0) {
                break left;
            }
            assert!(Instant::now() < deadline, "the song did not start");
        };
        assert_samples(&heard, silence_then_goes_on(0, target));
        let player = &show.players[0];
        assert_eq!((player.underruns(), show.late_events()), (0, 1));
    }

    const SINE_FRAMES: u32 = 4_000;

    fn sine_value(frame: u32) -> i16 {
        let phase = std::f64::consts::TAU * 997.0 * f64::from(frame) / f64::from(SAMPLE_RATE);
        (phase.sin() * 20_000.0).round() as i16
    }

    fn sine_pair(frame: u32) -> [i16; 2] {
        [sine_value(frame), sine_value(frame + 1_000)]
    }

    /// A song with these frames of one long sine.
    fn part_of_a_sine(directory: &Path, frames: std::ops::Range<u32>) -> PathBuf {
        let path = directory.join(format!("sine-{}-{}.wav", frames.start, frames.end));
        write_song(&path, frames, sine_pair);
        path
    }

    fn assert_is_the_whole_sine(channels: &[Vec<f32>; 2], first_frame: usize) {
        for (channel, samples) in channels.iter().enumerate() {
            assert_samples(samples, |frame| {
                let sine_frame = frame.checked_sub(first_frame);
                match sine_frame {
                    Some(sine_frame) if sine_frame < SINE_FRAMES as usize => {
                        f32::from(sine_pair(sine_frame as u32)[channel]) / 32_768.0
                    }
                    _ => 0.0,
                }
            });
        }
    }

    #[test]
    fn a_sine_cut_in_two_songs_joins_without_a_changed_sample() {
        let directory = tempfile::tempdir().unwrap();
        let first_frame = 100;
        for cut in [1, 156, 1_000, 1_024, 3_999] {
            // The first song ends by itself, or goes on and is cut off.
            for first_song_end in [cut, SINE_FRAMES] {
                let songs = [
                    part_of_a_sine(directory.path(), 0..first_song_end),
                    part_of_a_sine(directory.path(), cut..SINE_FRAMES),
                ];
                let mut show = Show::new(&[&songs[0], &songs[1]], None);
                let join = first_frame + u64::from(cut);

                show.play_at(0, first_frame);
                show.play_at(1, join);
                if first_song_end > cut {
                    show.stop_at(0, join, 0);
                }
                let channels = show.render(20);

                assert_is_the_whole_sine(&channels, first_frame as usize);
                assert_eq!(show.late_events(), 0);
            }
        }
    }

    #[test]
    fn a_jump_of_the_crossfader_joins_two_songs_without_a_changed_sample() {
        let directory = tempfile::tempdir().unwrap();
        let songs = [
            part_of_a_sine(directory.path(), 0..SINE_FRAMES),
            part_of_a_sine(directory.path(), 1_000..SINE_FRAMES),
        ];
        let crossfader = CrossfaderHandle::default();
        crossfader.set_position(-1.0);
        let mut show = Show::new(&[&songs[0], &songs[1]], Some(crossfader));

        show.play_at(0, 0);
        show.play_at(1, 1_000);
        let crossfader = show.crossfader.as_ref().unwrap();
        show.scheduler
            .ramp_at(crossfader, 1_000, 1.0, Duration::ZERO)
            .unwrap();

        assert_is_the_whole_sine(&show.render(20), 0);
    }

    /// The left channel is the first song and the right one the second, both at their own gain.
    fn songs_on_their_own_channel(directory: &Path) -> [PathBuf; 2] {
        [0, 1].map(|channel| {
            let path = directory.join(format!("channel-{channel}.wav"));
            write_song(&path, 0..4_500, |frame| {
                let mut pair = [0; 2];
                pair[channel] = frame as i16 + 1;
                pair
            });
            path
        })
    }

    const OVERLAP_START: u64 = 1_001;
    const OVERLAP_FRAMES: u64 = 2_000;

    fn show_with_an_overlap(songs: &[PathBuf; 2], curve: Curve) -> Show {
        let crossfader = CrossfaderHandle::default();
        crossfader.set_curve(curve);
        crossfader.set_position(-1.0);
        let mut show = Show::new(&[&songs[0], &songs[1]], Some(crossfader));
        show.play_at(0, 0);
        show.play_at(1, OVERLAP_START);
        let crossfader = show.crossfader.as_ref().unwrap();
        show.scheduler
            .ramp_at(crossfader, OVERLAP_START, 1.0, length_of(OVERLAP_FRAMES))
            .unwrap();
        show.stop_at(0, OVERLAP_START + OVERLAP_FRAMES, 0);
        show
    }

    #[test]
    fn two_songs_overlap_along_the_curve_from_the_first_sample_of_the_second() {
        let directory = tempfile::tempdir().unwrap();
        let songs = songs_on_their_own_channel(directory.path());
        for curve in [Curve::Linear, Curve::EqualPower] {
            let mut show = show_with_an_overlap(&songs, curve);

            let [left, right] = show.render(16);

            let start = OVERLAP_START as usize;
            let end = start + OVERLAP_FRAMES as usize;
            let share_of_b = |frame: usize| {
                let steps = (frame + 1).saturating_sub(start) as f64;
                (steps / OVERLAP_FRAMES as f64).min(1.0)
            };
            let gain = |share: f64| match curve {
                Curve::Linear => share as f32,
                _ => (share * std::f64::consts::FRAC_PI_2).sin() as f32,
            };
            assert_close(&left, |frame| {
                ramp_sample(frame as u64) * gain(1.0 - share_of_b(frame))
            });
            assert_close(&right, |frame| {
                silence_then_ramp(start)(frame) * gain(share_of_b(frame))
            });
            // Outside of the overlap no sample is changed.
            assert_samples(&left[..start], silence_then_ramp(0));
            assert!(left[end - 1..].iter().all(|sample| *sample == 0.0));
            assert_samples(&right[end..], |frame| silence_then_ramp(start)(end + frame));
            assert!(right[start] > 0.0);
            assert_eq!(position_of(&show.players[0]), end as u64);
            assert_eq!(show.late_events(), 0);
        }
    }

    #[test]
    fn a_new_graph_at_any_block_changes_no_sample_of_a_planned_transition() {
        let directory = tempfile::tempdir().unwrap();
        let songs = songs_on_their_own_channel(directory.path());
        let transition = |replaced_at: Option<u64>| {
            let mut show = show_with_an_overlap(&songs, Curve::EqualPower);
            show.stop_at(1, 3_200, 600);
            let (mut sender, mut receiver) = swap_channel(uncollected());
            let mut channels = [Vec::new(), Vec::new()];
            for block in 0..16 {
                if replaced_at == Some(block) {
                    sender.send(graph_of(&show.players, show.crossfader.as_ref()));
                }
                receiver.swap_in(&mut show.graph);
                for (channel, samples) in channels.iter_mut().zip(show.render(1)) {
                    channel.extend(samples);
                }
            }
            assert_eq!(show.scheduler.next_frame(), 16 * BLOCK);
            assert_eq!((show.players[1].faded(), show.late_events()), (1, 0));
            channels
        };

        let expected = transition(None);
        for replaced_at in 0..16 {
            assert!(
                transition(Some(replaced_at)) == expected,
                "replaced at block {replaced_at}"
            );
        }
    }
}
