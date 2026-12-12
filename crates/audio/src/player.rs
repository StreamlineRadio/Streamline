//! The player node: plays a deck's decoded audio into the graph, and tells the playhead how far
//! it has read.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_utils::atomic::AtomicCell;
use streamline_media::DeckOutput;

use crate::block_ring::QueueDepth;
use crate::clock::ClockState;
use crate::graph::Node;
use crate::parameter::{Parameter, ParameterHandle};
use crate::playhead::Playhead;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SILENCE};

/// What the control side, the nodes and the playhead share. Nothing here locks.
pub(crate) struct PlayerState {
    /// A deck can't get a new output, so it stays here. The node takes it for the length of a
    /// block and puts it back, which hands it from one graph's node to the next on a swap: the
    /// render thread never runs two graphs at once.
    deck: AtomicCell<Option<Box<DeckOutput>>>,
    /// Asked for by the control side, and cleared by the node when the song has no more to play.
    play: AtomicBool,
    /// Whether the last block played. Stored after `consumed_frames`, so a reader that sees it
    /// sees at least that many frames.
    pub(crate) playing: AtomicBool,
    /// The frames the deck has handed out of the song, as of the last block.
    pub(crate) consumed_frames: AtomicU64,
    /// Where the current run of audio started: the position when play started, or where a seek
    /// or load switch landed while playing. The playhead never reads below it, so a resume or a
    /// seek doesn't step it back while the audio from before is still on its way out.
    pub(crate) run_start_frames: AtomicU64,
    ended: AtomicU64,
    underruns: AtomicU64,
}

/// The control side of a player. It outlives the graphs: every node it makes plays the same deck,
/// so a graph swap keeps the song, its position and any load in flight.
pub struct PlayerHandle {
    state: Arc<PlayerState>,
    volume: ParameterHandle,
}

impl PlayerHandle {
    pub fn new(deck: DeckOutput) -> Self {
        Self {
            state: Arc::new(PlayerState {
                deck: AtomicCell::new(Some(Box::new(deck))),
                play: AtomicBool::new(false),
                playing: AtomicBool::new(false),
                consumed_frames: AtomicU64::new(0),
                run_start_frames: AtomicU64::new(0),
                ended: AtomicU64::new(0),
                underruns: AtomicU64::new(0),
            }),
            volume: ParameterHandle::new(1.0),
        }
    }

    /// A node for the graph being built. Put it in one graph at a time.
    pub fn node(&self) -> Player {
        Player {
            state: Arc::clone(&self.state),
            volume: self.volume.attach(),
            scratch: [0.0; CHANNELS * BLOCK_FRAMES],
        }
    }

    pub fn play(&self) {
        self.state.play.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.state.play.store(false, Ordering::Relaxed);
    }

    /// Whether the player is set to play: false after `pause`, and once the song has ended.
    pub fn is_playing(&self) -> bool {
        self.state.play.load(Ordering::Relaxed)
    }

    /// Linear gain from 0.0 to 1.0, ramped over 10 ms. Anything outside that range is clamped.
    pub fn set_volume(&self, volume: f32) {
        self.volume.set(volume.clamp(0.0, 1.0));
    }

    /// How many songs the player has read to their end. Only goes up.
    pub fn ended(&self) -> u64 {
        self.state.ended.load(Ordering::Relaxed)
    }

    /// Blocks that came up short because the decode thread was behind. Only goes up.
    pub fn underruns(&self) -> u64 {
        self.state.underruns.load(Ordering::Relaxed)
    }

    /// Reads where the song is as it is heard. `queue` is the ring the graph's output goes into,
    /// and `clock` the state of the clock device that plays it.
    pub fn playhead(&self, queue: QueueDepth, clock: Arc<ClockState>) -> Playhead {
        Playhead::new(Arc::clone(&self.state), queue, clock)
    }
}

/// The render side of a player: the deck's audio, as a source in the graph.
pub struct Player {
    state: Arc<PlayerState>,
    volume: Parameter,
    scratch: [f32; CHANNELS * BLOCK_FRAMES],
}

impl Node for Player {
    fn process(&mut self, _input: &Block, output: &mut Block) {
        let gains = self.volume.next_block();
        let Some(mut deck) = self.state.deck.take() else {
            *output = SILENCE;
            return;
        };

        let before = self.state.consumed_frames.load(Ordering::Relaxed);
        let was_playing = self.state.playing.load(Ordering::Relaxed);
        let mut playing = self.state.play.load(Ordering::Relaxed);
        let frames = if playing {
            let frames = deck.read(&mut self.scratch);
            if deck.is_starved() {
                self.state.underruns.fetch_add(1, Ordering::Relaxed);
            }
            frames
        } else {
            deck.sync();
            0
        };
        let [left, right] = output;
        let samples = self.scratch.as_chunks::<2>().0;
        for (index, gain) in gains.iter().enumerate() {
            let [left_sample, right_sample] = if index < frames {
                samples[index]
            } else {
                [0.0; 2]
            };
            left[index] = left_sample * gain;
            right[index] = right_sample * gain;
        }

        let position = deck.position();
        if playing {
            // A position that isn't where the frames read lead to is a seek or a load switch.
            if position != before + frames as u64 {
                self.state
                    .run_start_frames
                    .store(position, Ordering::Relaxed);
            } else if !was_playing {
                self.state.run_start_frames.store(before, Ordering::Relaxed);
            }
        }
        if playing && deck.is_finished() {
            self.state.play.store(false, Ordering::Relaxed);
            // Playing an empty deck, or a song that already ended, stops without an end.
            if frames > 0 || was_playing {
                self.state.ended.fetch_add(1, Ordering::Relaxed);
            }
            playing = false;
        }
        self.state
            .consumed_frames
            .store(position, Ordering::Relaxed);
        self.state.playing.store(playing, Ordering::Release);
        self.state.deck.store(Some(deck));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, GraphBuilder, swap_channel};
    use crate::test_decks::{
        new_deck, ramp_block, ramp_sample, ramp_song, render_until_event, render_until_loaded,
    };
    use std::path::Path;
    use std::time::{Duration, Instant};
    use streamline_media::{Deck, DeckEvent, SeekMode};

    fn player_graph(player: &PlayerHandle) -> Graph {
        let mut builder = GraphBuilder::new();
        let node = builder.add(player.node());
        builder.compile(node).unwrap()
    }

    /// A deck with `song` loaded, and a graph that plays it.
    fn loaded(song: &Path) -> (Deck, PlayerHandle, Graph) {
        let (deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        let mut graph = player_graph(&player);
        deck.load(song);
        render_until_loaded(&deck, &mut graph);
        (deck, player, graph)
    }

    fn render(graph: &mut Graph, blocks: usize) {
        for _ in 0..blocks {
            graph.render();
        }
    }

    #[test]
    fn a_paused_player_is_silent_and_a_playing_one_plays_the_song_from_the_start() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 4_000));

        graph.render();
        assert_eq!(*graph.output(), SILENCE);

        player.play();
        graph.render();
        assert_eq!(*graph.output(), ramp_block(0));
        graph.render();
        assert_eq!(*graph.output(), ramp_block(256));
    }

    #[test]
    fn pausing_stops_the_song_where_it_is_and_playing_goes_on_from_there() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 4_000));
        player.play();
        render(&mut graph, 2);

        player.pause();
        render(&mut graph, 3);
        assert_eq!(*graph.output(), SILENCE);
        assert!(!player.is_playing());

        player.play();
        graph.render();
        assert_eq!(*graph.output(), ramp_block(512));
    }

    #[test]
    fn a_load_becomes_ready_while_the_player_is_paused() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, _player, mut graph) = loaded(&ramp_song(directory.path(), 4_000));
        assert!(deck.is_ready());

        deck.load(ramp_song(directory.path(), 5_000));
        render_until_loaded(&deck, &mut graph);

        assert!(deck.is_ready());
    }

    #[test]
    fn a_late_block_plays_what_there_is_then_silence_and_counts_an_underrun() {
        let directory = tempfile::tempdir().unwrap();
        // Longer than the 10 s read-ahead, so the song is never all in the ring.
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 30 * 48_000));
        // Nothing refills the ring once the decode thread is gone.
        drop(deck);
        player.play();

        let mut blocks = 0;
        while player.underruns() == 0 {
            graph.render();
            blocks += 1;
            assert!(
                blocks <= 480_000 / BLOCK_FRAMES + 1,
                "the ring never ran dry"
            );
        }
        let late = graph.output()[0];
        let audible = late.iter().take_while(|sample| **sample != 0.0).count();
        assert!(audible < BLOCK_FRAMES);
        assert!(late[audible..].iter().all(|sample| *sample == 0.0));

        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        assert_eq!(player.underruns(), 2);
        assert!(player.is_playing());
    }

    #[test]
    fn the_end_of_the_song_stops_the_player_and_counts_one_end() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 3_000));
        player.play();

        render(&mut graph, 11);
        assert!(player.is_playing());
        assert_eq!(player.ended(), 0);
        graph.render();

        // 3000 frames: 11 whole blocks, and 184 frames of the twelfth.
        let last = graph.output();
        assert_eq!(last[0][..184], ramp_block(2_816)[0][..184]);
        assert!(last[0][184..].iter().all(|sample| *sample == 0.0));
        assert!(!player.is_playing());
        assert_eq!(player.ended(), 1);
        assert_eq!(player.underruns(), 0);

        player.play();
        render(&mut graph, 2);
        assert_eq!(*graph.output(), SILENCE);
        assert!(!player.is_playing());
        assert_eq!(player.ended(), 1);
    }

    #[test]
    fn a_song_that_ends_on_a_block_boundary_ends_in_that_block() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) =
            loaded(&ramp_song(directory.path(), 4 * BLOCK_FRAMES as u32));
        player.play();

        render(&mut graph, 4);

        assert_eq!(*graph.output(), ramp_block(3 * BLOCK_FRAMES as u64));
        assert!(!player.is_playing());
        assert_eq!(player.ended(), 1);
    }

    #[test]
    fn an_end_found_in_the_first_block_after_a_graph_swap_is_counted() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, old_graph) = loaded(&ramp_song(directory.path(), 2 * 48_000));
        let mut graph = Box::new(old_graph);
        player.play();
        render(&mut graph, 3);
        // A seek past the end ends the song once the deck has nothing left to hand out. The old
        // graph renders only until it has taken the seek, so the end is still to be found.
        deck.seek(Duration::from_secs(10), SeekMode::Exact);
        let deadline = Instant::now() + Duration::from_secs(10);
        while player.state.consumed_frames.load(Ordering::Relaxed) < 10 * 48_000 {
            graph.render();
            assert!(Instant::now() < deadline, "the seek was never taken");
            std::thread::sleep(Duration::from_millis(1));
        }
        let event = deck.events().recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
        assert_eq!(player.ended(), 0);

        let (mut sender, mut receiver) = swap_channel();
        assert!(sender.send(player_graph(&player)).is_ok());
        receiver.swap_in(&mut graph);
        graph.render();

        assert!(!player.is_playing());
        assert_eq!(player.ended(), 1);
    }

    #[test]
    fn playing_an_empty_deck_does_nothing() {
        let (_deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        let mut graph = player_graph(&player);

        player.play();
        graph.render();

        assert_eq!(*graph.output(), SILENCE);
        assert!(!player.is_playing());
        assert_eq!(player.ended(), 0);
    }

    #[test]
    fn a_new_graph_takes_the_deck_over_where_the_old_one_left_it() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, old_graph) = loaded(&ramp_song(directory.path(), 6_000));
        let mut graph = Box::new(old_graph);
        player.play();
        render(&mut graph, 3);

        let (mut sender, mut receiver) = swap_channel();
        assert!(sender.send(player_graph(&player)).is_ok());
        receiver.swap_in(&mut graph);
        sender.collect();

        graph.render();
        assert_eq!(*graph.output(), ramp_block(3 * BLOCK_FRAMES as u64));
        deck.load(ramp_song(directory.path(), 5_000));
        render_until_loaded(&deck, &mut graph);
        assert!(deck.is_ready());
    }

    #[test]
    fn the_volume_ramps_to_what_was_set_and_stays_between_zero_and_one() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();

        player.set_volume(0.5);
        render(&mut graph, 3);
        let frame = 3 * BLOCK_FRAMES as u64 - 1;
        assert_eq!(
            graph.output()[0][BLOCK_FRAMES - 1],
            ramp_sample(frame) * 0.5
        );
        assert_eq!(
            graph.output()[1][BLOCK_FRAMES - 1],
            -ramp_sample(frame) * 0.5
        );

        player.set_volume(7.0);
        render(&mut graph, 3);
        assert_eq!(*graph.output(), ramp_block(5 * BLOCK_FRAMES as u64));

        player.set_volume(-1.0);
        render(&mut graph, 3);
        assert_eq!(*graph.output(), SILENCE);
    }

    #[test]
    fn the_deck_slot_is_lock_free() {
        assert!(AtomicCell::<Option<Box<DeckOutput>>>::is_lock_free());
    }

    #[test]
    fn a_seek_while_paused_still_lands() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 2 * 48_000));

        deck.seek(Duration::from_secs(1), SeekMode::Exact);
        let event = render_until_event(&deck, &mut graph);

        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
        player.play();
        graph.render();
        assert_eq!(*graph.output(), ramp_block(48_000));
    }
}
