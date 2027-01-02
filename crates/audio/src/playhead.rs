//! The playhead: where the song is as it is heard, and the publisher that puts it in the store.
//!
//! The player reads frames from the deck a block ahead of the device. What is heard now is the
//! frames read, less what is still on its way to the speakers: the frames the output sink has
//! queued in the device's ring, the limiter's lookahead at the end of the master bus, the delay
//! that the user gave the output, and the device's own latency, which is where the host's buffer is
//! (ADR 0003). The queue, the delay and the latency are zero on the timer clock, where nothing is
//! played.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Map, json};
use streamline_core::store::Store;

use crate::SAMPLE_RATE;
use crate::clock::ClockState;
use crate::levels::LevelEntry;
use crate::limiter::LOOKAHEAD_FRAMES;
use crate::player::PlayerState;

/// The interface the position and the level of a deck are published on. The caller registers it.
pub use streamline_plugin_api::interfaces::DECK as DECK_INTERFACE;

/// Reads where a player is in its song. Any thread may hold one: it only loads atomics.
#[derive(Clone)]
pub struct Playhead {
    state: Arc<PlayerState>,
    clock: Arc<ClockState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlayheadReading {
    /// Whether the player played its last block.
    pub playing: bool,
    /// Frames into the song. While playing, the frame being heard, but never before where the
    /// current run of audio started: after a resume or a seek the position holds there until
    /// the new audio is heard. Otherwise where the player rests: the frames it has read, which
    /// is where it goes on from.
    pub frames: u64,
}

impl Playhead {
    pub(crate) fn new(state: Arc<PlayerState>, clock: Arc<ClockState>) -> Self {
        Self { state, clock }
    }

    /// Reads the player's last block and what has queued since. A block that is being rendered
    /// right now can make the position off by a block, and so can the device taking one before
    /// the next is pushed: the queue is as of the last block.
    pub fn reading(&self) -> PlayheadReading {
        let playing = self.state.playing.load(Ordering::Acquire);
        let consumed = self.state.consumed_frames.load(Ordering::Relaxed);
        let frames = if playing {
            let run_start = self.state.run_start_frames.load(Ordering::Relaxed);
            consumed
                .saturating_sub(self.frames_before_the_speakers())
                .max(run_start)
        } else {
            consumed
        };
        PlayheadReading { playing, frames }
    }

    /// Whether the player rests at the start: its song ended or faded out, or it was stopped and is
    /// on its way there. Read after `reading`, which says whether it plays.
    fn at_start(&self) -> bool {
        self.state.song_over.load(Ordering::Relaxed)
            || self.state.going_back.load(Ordering::Relaxed)
    }

    fn frames_before_the_speakers(&self) -> u64 {
        let queued = self.clock.queued_frames() + LOOKAHEAD_FRAMES as u64;
        let latency = self.clock.output_latency() + self.clock.output_delay();
        queued + (latency.as_nanos() * u128::from(SAMPLE_RATE) / 1_000_000_000) as u64
    }
}

/// A consumer for `FanOut::start`, which runs it at 30 Hz. It asks for the playhead every time, since
/// the device that the song is heard on can be another one by then. Publishes the player's position in
/// seconds as the live field `position` of `instance`, on `DECK_INTERFACE`, while the player
/// plays. When it stops for a pause, it publishes the position it rests at once more. When the
/// song ended or faded out, the deck is empty, and it publishes 0 once more, and so it does for a
/// stop, which goes back to the start. A seek or a load while stopped doesn't publish: the deck
/// reports those.
pub fn playhead_publisher(
    store: Arc<Store>,
    instance: impl Into<String>,
    playhead: impl Fn() -> Playhead + Send + 'static,
) -> impl FnMut(&[LevelEntry]) + Send + 'static {
    let instance = instance.into();
    let mut was_playing = false;
    let mut rejected = false;
    move |_| {
        let playhead = playhead();
        let PlayheadReading { playing, frames } = playhead.reading();
        let publish = playing || was_playing;
        was_playing = playing;
        if !publish {
            return;
        }
        let frames = if !playing && playhead.at_start() {
            0
        } else {
            frames
        };
        let mut changes = Map::new();
        changes.insert(
            "position".into(),
            json!(frames as f64 / f64::from(SAMPLE_RATE)),
        );
        match store.publish(&instance, DECK_INTERFACE, changes) {
            Ok(()) => rejected = false,
            // Logged once, not at every tick, until a publish goes through again.
            Err(err) if !rejected => {
                rejected = true;
                tracing::error!(?err, instance, "a position was not published");
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::{ClockSource, EngineClock};
    use crate::engine::Clock;
    use crate::graph::{Graph, GraphBuilder};
    use crate::limiter::LOOKAHEAD_FRAMES;
    use crate::master::{MasterHandle, add_master_bus};
    use crate::player::PlayerHandle;
    use crate::sink::{SinkControl, SinkFeed, feed_with_ring};
    use crate::test_decks::{
        new_deck, ramp_frame, ramp_song, render_until_event, render_until_loaded,
    };
    use crate::{BLOCK_FRAMES, Block, CHANNELS, SILENCE};
    use rtrb::Consumer;
    use std::path::Path;
    use std::time::{Duration, Instant};
    use streamline_core::store::{
        FieldType, InterfaceSchema, LIVE_INTERVAL, LiveValue, QUEUE_CAPACITY, Subscription,
    };
    use streamline_media::{Deck, DeckEvent, SeekMode};

    /// A deck with a song loaded, played through the master bus into the output sink. The device
    /// is the clock, and the test empties its ring by hand, like the device does.
    struct Rig {
        deck: Deck,
        player: PlayerHandle,
        graph: Graph,
        feed: SinkFeed,
        ring: Consumer<f32>,
        clock: Arc<ClockState>,
        engine_clock: EngineClock,
        playhead: Playhead,
        _control: SinkControl,
    }

    impl Rig {
        fn new(song: &Path) -> Self {
            let (deck, output) = new_deck();
            let player = PlayerHandle::new(output);
            let mut builder = GraphBuilder::new();
            let bus = add_master_bus(&mut builder, &MasterHandle::default());
            let node = builder.add(player.node());
            builder.connect(node, bus.input);
            let mut graph = builder.compile(bus.output).unwrap();
            let clock = ClockState::new();
            let mut engine_clock = EngineClock::new(Arc::clone(&clock));
            clock.attach();
            clock.advance(BLOCK_FRAMES as u32);
            engine_clock.wait();
            assert_eq!(clock.source(), ClockSource::Device);
            let (control, feed, ring) = feed_with_ring(&clock);
            let playhead = player.playhead(Arc::clone(&clock));
            deck.load(song);
            render_until_loaded(&deck, &mut graph);
            Self {
                deck,
                player,
                graph,
                feed,
                ring,
                clock,
                engine_clock,
                playhead,
                _control: control,
            }
        }

        fn publisher(&self, store: Arc<Store>) -> impl FnMut(&[LevelEntry]) + Send + 'static {
            let playhead = self.playhead.clone();
            playhead_publisher(store, "deck-a", move || playhead.clone())
        }

        /// What the engine does: renders blocks and plays them on the device.
        fn render(&mut self, blocks: usize) {
            for _ in 0..blocks {
                self.graph.render();
                self.feed.play(self.graph.output());
            }
        }

        /// Renders blocks, playing them, until the deck says a seek is done.
        fn render_until_seeked(&mut self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                self.render(1);
                if let Ok(event) = self.deck.events().try_recv() {
                    assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the seek never landed"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// What the device does: takes blocks off its ring, and the engine, which follows the
        /// device block for block, renders a block for each. Returns the last one taken.
        fn device_plays(&mut self, blocks: usize) -> Block {
            let mut last = SILENCE;
            for _ in 0..blocks {
                let chunk = self
                    .ring
                    .read_chunk(BLOCK_FRAMES * CHANNELS)
                    .expect("the ring ran dry");
                let samples: Vec<f32> = chunk.into_iter().collect();
                for (frame, pair) in samples.as_chunks::<CHANNELS>().0.iter().enumerate() {
                    last[0][frame] = pair[0];
                    last[1][frame] = pair[1];
                }
                self.render(1);
            }
            last
        }

        /// The device reports that what it takes is heard `latency` later.
        fn set_latency(&self, latency: Duration) {
            self.clock.set_output_latency(latency);
        }

        /// The device is lost, and the timer is the clock.
        fn lose_the_device(&mut self) {
            self.clock.lose();
            self.engine_clock.wait();
            assert_eq!(self.clock.source(), ClockSource::Timer);
        }
    }

    /// The song frames the device has played, from the last sample it took.
    fn played_frames(last_block: &Block) -> u64 {
        ramp_frame(last_block[0][BLOCK_FRAMES - 1]) + 1
    }

    #[test]
    fn the_position_is_the_frames_the_device_played_less_the_limiters_lookahead() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.player.play();
        rig.render(8);

        let last = rig.device_plays(10);

        let played = played_frames(&last);
        assert_eq!(played, (10 * BLOCK_FRAMES - LOOKAHEAD_FRAMES) as u64);
        assert_eq!(
            rig.playhead.reading(),
            PlayheadReading {
                playing: true,
                frames: played
            }
        );
    }

    #[test]
    fn the_position_follows_the_frames_played_while_the_device_keeps_taking_blocks() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.player.play();
        rig.render(2);

        for _ in 0..16 {
            let last = rig.device_plays(1);

            let reading = rig.playhead.reading();
            assert_eq!(reading.frames, played_frames(&last), "{reading:?}");
        }
    }

    #[test]
    fn the_position_is_the_frames_rendered_less_the_lookahead_while_the_timer_is_the_clock() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.lose_the_device();
        rig.player.play();

        rig.render(5);

        // Nothing is played on the timer, so nothing is queued or late.
        assert_eq!(
            rig.playhead.reading(),
            PlayheadReading {
                playing: true,
                frames: (5 * BLOCK_FRAMES - LOOKAHEAD_FRAMES) as u64
            }
        );
    }

    #[test]
    fn the_device_latency_is_taken_off_the_position() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.set_latency(Duration::from_millis(30));
        rig.player.play();
        rig.render(8);

        let last = rig.device_plays(10);

        // 30 ms is 1440 frames at 48 kHz.
        assert_eq!(rig.playhead.reading().frames, played_frames(&last) - 1_440);
    }

    #[test]
    fn the_position_is_what_is_heard_from_an_output_with_a_delay() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.clock.set_output_delay(Duration::from_millis(20));
        rig.player.play();
        rig.render(8);

        let last = rig.device_plays(10);

        assert_eq!(rig.playhead.reading().frames, played_frames(&last) - 960);
        rig.lose_the_device();
        assert_eq!(rig.clock.output_delay(), Duration::ZERO);
    }

    #[test]
    fn the_position_stays_at_zero_until_the_device_has_played_the_start() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.set_latency(Duration::from_millis(30));
        rig.player.play();

        rig.render(3);
        assert_eq!(rig.playhead.reading().frames, 0);

        rig.device_plays(3);
        assert_eq!(rig.playhead.reading().frames, 0);
    }

    #[test]
    fn a_paused_playhead_rests_at_the_frames_read() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        rig.player.play();
        rig.render(8);
        rig.device_plays(10);

        rig.player.pause();
        rig.render(2);

        assert_eq!(
            rig.playhead.reading(),
            PlayheadReading {
                playing: false,
                // The 239 frames of the ramp too.
                frames: 18 * BLOCK_FRAMES as u64 + 239
            }
        );
    }

    #[test]
    fn after_a_resume_the_position_holds_at_the_resting_frame_until_the_new_audio_is_heard() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 12_000));
        rig.player.play();
        rig.render(8);
        rig.device_plays(10);
        rig.player.pause();
        rig.render(2);
        let resting = rig.playhead.reading().frames;

        rig.player.play();
        rig.render(1);

        // 11 blocks are queued: the 8 from before the pause, the 2 of silence from the pause, and
        // the one that played again. The engine renders a block for each the device takes.
        let mut previous = resting;
        for _ in 0..11 {
            assert!(rig.playhead.reading().playing);
            rig.device_plays(1);
            let frames = rig.playhead.reading().frames;
            assert!(frames >= previous, "{frames} after {previous}");
            previous = frames;
        }
        assert_eq!(
            previous,
            resting + BLOCK_FRAMES as u64 - LOOKAHEAD_FRAMES as u64
        );
    }

    #[test]
    fn a_seek_while_playing_holds_the_position_at_the_new_frame_until_it_is_heard() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 2 * 48_000));
        rig.deck.seek(Duration::from_secs(1), SeekMode::Exact);
        render_until_event(&rig.deck, &mut rig.graph);
        rig.player.play();
        rig.render(1);
        rig.device_plays(6);
        assert_eq!(rig.playhead.reading().frames, 48_000 + 6 * 256 - 96);

        rig.deck.seek(Duration::from_millis(250), SeekMode::Exact);
        rig.render_until_seeked();

        // The old audio is still on its way to the speakers, so the new position can't be read
        // from the pipeline yet. It is the frame the seek landed on, give or take the block.
        let frames = rig.playhead.reading().frames;
        assert!((12_000..12_000 + 4 * 256).contains(&frames), "{frames}");
    }

    #[test]
    fn a_seek_while_paused_moves_the_resting_position() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 2 * 48_000));

        rig.deck.seek(Duration::from_secs(1), SeekMode::Exact);
        let event = render_until_event(&rig.deck, &mut rig.graph);

        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
        assert_eq!(
            rig.playhead.reading(),
            PlayheadReading {
                playing: false,
                frames: 48_000
            }
        );
    }

    #[test]
    fn at_the_end_of_the_song_the_playhead_rests_on_its_last_frame() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 3_000));
        rig.player.play();

        rig.render(12);

        assert_eq!(
            rig.playhead.reading(),
            PlayheadReading {
                playing: false,
                frames: 3_000
            }
        );
    }

    fn store_with_position() -> Arc<Store> {
        let store = Arc::new(Store::new(1));
        store.register_interface(
            DECK_INTERFACE,
            InterfaceSchema::new().live_field("position", FieldType::Number),
        );
        store
    }

    fn live_values(subscription: &Subscription) -> Option<Vec<LiveValue>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                let live_from = Instant::now() + LIVE_INTERVAL;
                let next = async {
                    loop {
                        let live = subscription.next(live_from).await.live;
                        if !live.is_empty() {
                            return live;
                        }
                    }
                };
                tokio::time::timeout(Duration::from_millis(300), next)
                    .await
                    .ok()
            })
    }

    /// The position on the `deck-a` instance, if the live values hold one.
    fn published_position(subscription: &Subscription) -> Option<f64> {
        let values = live_values(subscription)?;
        let live = values
            .iter()
            .find(|live| live.instance == "deck-a" && live.field == "position")?;
        assert_eq!(live.interface, DECK_INTERFACE);
        live.value.as_f64()
    }

    #[test]
    fn the_publisher_sends_the_position_in_seconds_while_the_deck_plays() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(8);
        rig.device_plays(10);

        publish(&[]);

        let position = published_position(&subscription).unwrap();
        assert!((position - 2_464.0 / 48_000.0).abs() < 1e-9, "{position}");
    }

    #[test]
    fn nothing_is_published_while_the_deck_is_stopped_but_the_position_it_stopped_at() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);

        publish(&[]);
        assert_eq!(published_position(&subscription), None);

        rig.player.play();
        rig.render(8);
        rig.device_plays(10);
        publish(&[]);
        assert!(published_position(&subscription).is_some());

        rig.player.pause();
        rig.render(2);
        publish(&[]);
        let resting = published_position(&subscription).unwrap();
        assert!((resting - 4_847.0 / 48_000.0).abs() < 1e-9, "{resting}");

        publish(&[]);
        publish(&[]);
        assert_eq!(published_position(&subscription), None);
    }

    #[test]
    fn the_position_of_a_deck_that_the_song_ended_in_is_zero() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 3_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(6);
        publish(&[]);
        assert!(published_position(&subscription).is_some());

        rig.render(6);
        publish(&[]);

        assert_eq!(published_position(&subscription), Some(0.0));
        publish(&[]);
        assert_eq!(published_position(&subscription), None);
    }

    #[test]
    fn the_position_of_a_deck_that_a_fade_out_emptied_is_zero() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(2);
        publish(&[]);
        assert!(published_position(&subscription).is_some());

        rig.player.fade_out(Duration::from_millis(1));
        rig.render(2);
        publish(&[]);

        assert_eq!(published_position(&subscription), Some(0.0));
    }

    #[test]
    fn a_stopped_deck_is_at_its_start_until_a_seek_lands() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 12_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(6);
        publish(&[]);
        assert!(published_position(&subscription).is_some());

        rig.player.stop();
        rig.render(1);
        publish(&[]);
        assert_eq!(published_position(&subscription), Some(0.0));

        rig.player.play();
        rig.render(6);
        publish(&[]);
        assert!(published_position(&subscription).is_some());
        rig.player.stop();
        rig.render(1);
        rig.deck.seek(Duration::from_millis(100), SeekMode::Exact);
        rig.render_until_seeked();
        publish(&[]);
        assert_eq!(published_position(&subscription), Some(0.1));
    }

    #[test]
    fn a_seek_that_lands_in_the_block_of_a_stop_moves_the_resting_position() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 12_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(2);
        publish(&[]);
        assert!(published_position(&subscription).is_some());

        rig.deck.seek(Duration::from_millis(100), SeekMode::Exact);
        // The seek waits for the next block to switch to its audio.
        std::thread::sleep(Duration::from_millis(100));
        rig.player.stop();
        rig.render_until_seeked();
        publish(&[]);

        assert_eq!(published_position(&subscription), Some(0.1));
    }

    /// The deck is empty by then, and nothing says so again.
    #[test]
    fn a_seek_that_lands_after_the_end_leaves_the_position_at_zero() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 3_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(6);
        publish(&[]);
        assert!(published_position(&subscription).is_some());

        rig.render(8);
        rig.deck.seek(Duration::from_millis(10), SeekMode::Exact);
        rig.render_until_seeked();
        publish(&[]);

        assert_eq!(published_position(&subscription), Some(0.0));
    }

    #[test]
    fn a_pause_after_an_end_rests_at_the_frames_read_again() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 3_000));
        let store = store_with_position();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = rig.publisher(store);
        rig.player.play();
        rig.render(6);
        publish(&[]);
        rig.render(6);
        publish(&[]);
        assert_eq!(published_position(&subscription), Some(0.0));

        rig.deck.seek(Duration::from_millis(10), SeekMode::Exact);
        render_until_event(&rig.deck, &mut rig.graph);
        rig.player.play();
        rig.render(2);
        publish(&[]);
        assert!(published_position(&subscription).is_some_and(|position| position > 0.0));
        rig.player.pause();
        rig.render(1);
        publish(&[]);

        assert!(published_position(&subscription).is_some_and(|position| position > 0.0));
    }

    #[test]
    fn a_rejected_publish_does_not_end_the_thread() {
        let directory = tempfile::tempdir().unwrap();
        let mut rig = Rig::new(&ramp_song(directory.path(), 6_000));
        let unregistered = Arc::new(Store::new(1));
        let mut publish = rig.publisher(unregistered);
        rig.player.play();
        rig.render(4);

        publish(&[]);
        publish(&[]);
    }
}
