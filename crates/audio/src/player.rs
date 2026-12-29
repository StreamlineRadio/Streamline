//! The player node: plays a deck's decoded audio into the graph, and tells the playhead how far
//! it has read.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;
use streamline_media::DeckOutput;

use crate::clock::ClockState;
use crate::graph::Node;
use crate::parameter::{Parameter, ParameterHandle};
use crate::playhead::Playhead;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// The most gain a deck takes: +3 dB. A deck volume above 1.0 boosts the song, and nothing limits
/// it before the master bus.
pub const MAX_VOLUME: f64 = 1.412_537_544_622_754_4;

/// A player that stops or closes ramps to silence over 5 ms. That fits in one block, so a graph
/// change can't cut it.
const RAMP_DOWN_FRAMES: usize = 240;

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
    /// The deck's `switches` when the player last found the end of its audio. The same audio
    /// doesn't end twice.
    switches_at_end: AtomicU64,
    /// Whether the player stopped because the song ended or faded out, until it plays again. Stored
    /// before `playing`, so a reader that sees the stop sees this too.
    pub(crate) song_over: AtomicBool,
    /// Whether `stop` was called, until the audio switches to the start or to where a later seek
    /// goes. Stored before `playing` too.
    pub(crate) going_back: AtomicBool,
    underruns: AtomicU64,
    /// The frames of a fade-out the control side asked for. The node takes it once it plays.
    fade_request: AtomicU32,
    /// The fade-out that runs: its length and the frames left of it, 0 when none runs. Only the
    /// node writes them, and they are here so a fade goes on in the next graph.
    fade_length: AtomicU32,
    fade_left: AtomicU32,
    faded: AtomicU64,
    /// How many times the control side paused, and how many of them the node has looked at: a
    /// pause and a play inside one block leave `play` set, so the count is what shows the pause.
    pauses: AtomicU64,
    pauses_seen: AtomicU64,
    /// The same for `stop`.
    stops: AtomicU64,
    stops_seen: AtomicU64,
    /// Asked for by the control side, for good: the next block is the last one that plays.
    closing: AtomicBool,
    /// Whether that block has rendered. The node is silent from then on and leaves the deck alone.
    closed: AtomicBool,
}

/// The control side of a player. It outlives the graphs: every node it makes plays the same deck,
/// so a graph swap keeps the song, its position and any load in flight.
pub struct PlayerHandle {
    state: Arc<PlayerState>,
    volume: ParameterHandle,
    fade_return: ParameterHandle,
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
                switches_at_end: AtomicU64::new(0),
                song_over: AtomicBool::new(false),
                going_back: AtomicBool::new(false),
                underruns: AtomicU64::new(0),
                fade_request: AtomicU32::new(0),
                fade_length: AtomicU32::new(0),
                fade_left: AtomicU32::new(0),
                faded: AtomicU64::new(0),
                pauses: AtomicU64::new(0),
                pauses_seen: AtomicU64::new(0),
                stops: AtomicU64::new(0),
                stops_seen: AtomicU64::new(0),
                closing: AtomicBool::new(false),
                closed: AtomicBool::new(false),
            }),
            volume: ParameterHandle::new(1.0),
            fade_return: ParameterHandle::new(1.0),
        }
    }

    /// A node for the graph being built. Put it in one graph at a time.
    pub fn node(&self) -> Player {
        Player {
            state: Arc::clone(&self.state),
            volume: self.volume.attach(),
            fade_return: self.fade_return.attach(),
            scratch: [0.0; CHANNELS * BLOCK_FRAMES],
        }
    }

    pub fn play(&self) {
        self.state.play.store(true, Ordering::Relaxed);
    }

    pub fn pause(&self) {
        self.state.play.store(false, Ordering::Relaxed);
        self.cancel_fade();
    }

    /// Ramps what plays to silence over 5 ms in the next block, also during a fade-out, which this
    /// drops. The playhead then rests at the start, so call it before the deck rewinds or unloads
    /// the song. Neither `ended` nor `faded` counts it.
    pub fn stop(&self) {
        // First, so a block that finds `play` cleared finds the stop too, and ramps.
        self.state.stops.fetch_add(1, Ordering::Relaxed);
        self.state.play.store(false, Ordering::Release);
        self.state.fade_request.store(0, Ordering::Relaxed);
    }

    /// Drops a fade-out that runs or is asked for, and the song plays on. Its gain ramps back to
    /// full over 10 ms.
    pub fn cancel_fade(&self) {
        self.state.fade_request.store(0, Ordering::Relaxed);
        self.state.pauses.fetch_add(1, Ordering::Relaxed);
    }

    /// Whether the player is set to play: false after `pause`, `stop` or `close`, and once the song
    /// has ended.
    pub fn is_playing(&self) -> bool {
        self.state.play.load(Ordering::Acquire) && !self.state.closing.load(Ordering::Relaxed)
    }

    /// Ramps what plays to silence over 5 ms in the next block, also during a fade-out. The player
    /// then stays silent for good, whatever comes after: call it before the player leaves the
    /// graph. Neither `ended` nor `faded` counts it.
    pub fn close(&self) {
        self.state.closing.store(true, Ordering::Relaxed);
    }

    /// Whether the ramp of `close` is over, so the graph can go on without the player. It never is
    /// while the engine renders no blocks.
    pub fn is_closed(&self) -> bool {
        self.state.closed.load(Ordering::Relaxed)
    }

    /// Linear gain from 0.0 to `MAX_VOLUME`, ramped over 10 ms. Anything outside that range is
    /// clamped.
    pub fn set_volume(&self, volume: f32) {
        self.volume.set(volume.clamp(0.0, MAX_VOLUME as f32));
    }

    /// Fades the song out over `length`, then pauses. The gain falls with the square of the
    /// time left, so most of the drop comes early. Does nothing while fading, and a paused
    /// player fades once it plays. A pause drops a fade that runs or is asked for, even when the
    /// play that follows comes in the same block: the song then plays on like after `cancel_fade`.
    /// After a stop and a play it starts once the song is back at its start and plays.
    pub fn fade_out(&self, length: Duration) {
        let frames = (length.as_secs_f64() * f64::from(SAMPLE_RATE)).round();
        self.state.fade_request.store(
            frames.clamp(1.0, f64::from(u32::MAX)) as u32,
            Ordering::Relaxed,
        );
    }

    /// Starts a paused player with a `fade_out`: the first block that plays already fades. A song
    /// that ended or faded out plays again, so don't call it for one.
    pub fn play_fading_out(&self, length: Duration) {
        self.fade_out(length);
        // `Release`, so a block that finds the play finds the fade too.
        self.state.play.store(true, Ordering::Release);
    }

    /// How many fade-outs have ended in a pause. Only goes up.
    pub fn faded(&self) -> u64 {
        self.state.faded.load(Ordering::Relaxed)
    }

    /// How many songs the player has read to their end. Only goes up.
    pub fn ended(&self) -> u64 {
        self.state.ended.load(Ordering::Relaxed)
    }

    /// Blocks that came up short because the deck's read-ahead was behind. Only goes up.
    pub fn underruns(&self) -> u64 {
        self.state.underruns.load(Ordering::Relaxed)
    }

    /// How far into the song the player has read. It is heard a little later, which `playhead`
    /// counts in.
    pub fn position(&self) -> Duration {
        let frames = self.state.consumed_frames.load(Ordering::Relaxed);
        Duration::from_secs_f64(frames as f64 / f64::from(SAMPLE_RATE))
    }

    /// Reads where the song is as it is heard. `clock` is the state of the clock device that
    /// plays it: the frames queued for the device, and the latency it reports.
    pub fn playhead(&self, clock: Arc<ClockState>) -> Playhead {
        Playhead::new(Arc::clone(&self.state), clock)
    }
}

/// The render side of a player: the deck's audio, as a source in the graph.
pub struct Player {
    state: Arc<PlayerState>,
    volume: Parameter,
    /// The gain on its way back to full after a fade-out that was dropped while the song plays on.
    fade_return: Parameter,
    scratch: [f32; CHANNELS * BLOCK_FRAMES],
}

impl Node for Player {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        if self.state.closed.load(Ordering::Relaxed) {
            *output = SILENCE;
            return;
        }
        let gains = self.volume.next_block();
        let Some(mut deck) = self.state.deck.take() else {
            *output = SILENCE;
            return;
        };

        let before = self.state.consumed_frames.load(Ordering::Relaxed);
        let was_playing = self.state.playing.load(Ordering::Relaxed);
        let closing = self.state.closing.load(Ordering::Relaxed);
        let asked_to_play = self.state.play.load(Ordering::Acquire);
        let stops = self.state.stops.load(Ordering::Relaxed);
        let stopped = self.state.stops_seen.swap(stops, Ordering::Relaxed) != stops;
        // Both only ramp down what the last block played. A play that comes with a close starts
        // nothing, and one that comes with a stop starts in the next block.
        let ramps_down = closing || stopped;
        let waits = ramps_down || deck.is_rewinding();
        let mut playing = if ramps_down {
            was_playing
        } else {
            asked_to_play && !waits
        };
        // Only a block that plays the song takes it: the play of `play_fading_out` may be on its
        // way, and one that comes with a play that waits is for what plays after it.
        let fade_request = if playing && !ramps_down {
            self.state.fade_request.swap(0, Ordering::Relaxed)
        } else {
            0
        };
        let switches = deck.switches();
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
        let (fade, fade_ended) = self.fade_gains(fade_request, playing, ramps_down);
        let [left, right] = output;
        let samples = self.scratch.as_chunks::<2>().0;
        for (index, (gain, fade_gain)) in gains.iter().zip(fade).enumerate() {
            let [left_sample, right_sample] = if index < frames {
                samples[index]
            } else {
                [0.0; 2]
            };
            let ramp_gain = if ramps_down {
                ramp_down_gain(index)
            } else {
                1.0
            };
            left[index] = left_sample * gain * fade_gain * ramp_gain;
            right[index] = right_sample * gain * fade_gain * ramp_gain;
        }
        if ramps_down {
            playing = false;
        }
        if playing || deck.switches() != switches {
            self.state.going_back.store(false, Ordering::Relaxed);
        } else if stopped {
            self.state.going_back.store(true, Ordering::Relaxed);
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
        let mut song_over = false;
        // An end is counted before `play` is cleared, so whoever finds it cleared finds the end.
        if playing && deck.is_finished() {
            // Playing an empty deck, or a song that already ended, stops without an end. Playing a
            // song that a seek or a load put at its end ends it, like playing to its end does.
            let switches = deck.switches();
            if self.state.switches_at_end.swap(switches, Ordering::Relaxed) != switches {
                self.state.ended.fetch_add(1, Ordering::Relaxed);
                song_over = true;
            }
            self.state.play.store(false, Ordering::Release);
            playing = false;
        }
        if playing && fade_ended {
            self.state.faded.fetch_add(1, Ordering::Relaxed);
            self.state.play.store(false, Ordering::Release);
            song_over = true;
            playing = false;
        }
        if song_over || playing {
            self.state.song_over.store(song_over, Ordering::Relaxed);
        }
        self.state
            .consumed_frames
            .store(position, Ordering::Relaxed);
        self.state.playing.store(playing, Ordering::Release);
        self.state.deck.store(Some(deck));
        if closing {
            self.state.closed.store(true, Ordering::Relaxed);
        }
    }
}

impl Player {
    /// The fade-out's gain for each frame of the block, and whether the fade ended in it. A fade
    /// asked for while the player is already fading is dropped, and so is one that runs when a
    /// pause came in since the last block. In a block that ramps down it goes on to the end of
    /// the block, because the gain mustn't go up on the way to silence.
    fn fade_gains(
        &mut self,
        request: u32,
        playing: bool,
        ramps_down: bool,
    ) -> ([f32; BLOCK_FRAMES], bool) {
        let pauses = self.state.pauses.load(Ordering::Relaxed);
        let paused =
            self.state.pauses_seen.swap(pauses, Ordering::Relaxed) != pauses && !ramps_down;
        let mut length = self.state.fade_length.load(Ordering::Relaxed);
        let mut left = self.state.fade_left.load(Ordering::Relaxed);
        if !playing || paused {
            if playing && length > 0 {
                self.fade_return.ramp_from(fade_gain(left, length));
            }
            length = 0;
        }
        if playing && length == 0 && request > 0 {
            length = request;
            left = request;
        }
        let mut gains = self.fade_return.next_block();
        let mut ended = false;
        if length > 0 {
            for gain in &mut gains {
                left = left.saturating_sub(1);
                *gain *= fade_gain(left, length);
            }
            if left == 0 {
                ended = true;
                length = 0;
            }
        }
        if ramps_down {
            length = 0;
        }
        self.state.fade_length.store(length, Ordering::Relaxed);
        self.state.fade_left.store(left, Ordering::Relaxed);
        (gains, ended)
    }
}

/// The gain of a fade-out of `length` frames with `left` of them to go.
fn fade_gain(left: u32, length: u32) -> f32 {
    let share_left = left as f32 / length as f32;
    share_left * share_left
}

/// The gain of the frame `index` frames into the block in which a player stops or closes.
fn ramp_down_gain(index: usize) -> f32 {
    (RAMP_DOWN_FRAMES - 1).saturating_sub(index) as f32 / RAMP_DOWN_FRAMES as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::uncollected;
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
        // Nothing refills the ring once the deck is gone.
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

        let (mut sender, mut receiver) = swap_channel(uncollected());
        sender.send(player_graph(&player));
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

        let (mut sender, mut receiver) = swap_channel(uncollected());
        sender.send(player_graph(&player));
        receiver.swap_in(&mut graph);

        graph.render();
        assert_eq!(*graph.output(), ramp_block(3 * BLOCK_FRAMES as u64));
        deck.load(ramp_song(directory.path(), 5_000));
        render_until_loaded(&deck, &mut graph);
        assert!(deck.is_ready());
    }

    #[test]
    fn the_volume_ramps_to_what_was_set_and_stays_between_zero_and_the_most_a_deck_takes() {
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

        player.set_volume(1.2);
        render(&mut graph, 3);
        let frame = 6 * BLOCK_FRAMES as u64 - 1;
        assert_eq!(
            graph.output()[0][BLOCK_FRAMES - 1],
            ramp_sample(frame) * 1.2
        );

        player.set_volume(7.0);
        render(&mut graph, 3);
        let frame = 9 * BLOCK_FRAMES as u64 - 1;
        assert_eq!(
            graph.output()[0][BLOCK_FRAMES - 1],
            ramp_sample(frame) * MAX_VOLUME as f32
        );

        player.set_volume(-1.0);
        render(&mut graph, 3);
        assert_eq!(*graph.output(), SILENCE);
    }

    /// The fade-out gain of the frame `index` frames into a fade of `length` frames.
    fn expected_fade_gain(index: usize, length: usize) -> f32 {
        let left = (length - index - 1) as f32 / length as f32;
        left * left
    }

    #[test]
    fn a_fade_out_lowers_the_song_to_silence_over_its_length_then_pauses_and_counts_one_fade() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        graph.render();

        player.fade_out(Duration::from_secs_f64(
            4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        let mut faded = Vec::new();
        for _ in 0..4 {
            graph.render();
            faded.extend_from_slice(&graph.output()[0]);
        }

        for (index, sample) in faded.iter().enumerate() {
            let expected =
                ramp_sample((BLOCK_FRAMES + index) as u64) * expected_fade_gain(index, 1_024);
            assert!((sample - expected).abs() < 1e-6, "frame {index}: {sample}");
        }
        assert_eq!(*faded.last().unwrap(), 0.0);
        assert!(!player.is_playing());
        assert_eq!(player.faded(), 1);
        assert_eq!(player.ended(), 0);
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
    }

    #[test]
    fn after_a_fade_the_song_plays_on_at_full_volume() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_millis(1));
        render(&mut graph, 2);
        assert!(!player.is_playing());

        player.play();
        graph.render();

        assert_eq!(*graph.output(), ramp_block(BLOCK_FRAMES as u64));
    }

    #[test]
    fn a_fade_goes_on_where_it_was_in_a_new_graph() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, old_graph) = loaded(&ramp_song(directory.path(), 6_000));
        let mut graph = Box::new(old_graph);
        player.play();
        player.fade_out(Duration::from_secs_f64(
            4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        graph.render();

        let (mut sender, mut receiver) = swap_channel(uncollected());
        sender.send(player_graph(&player));
        receiver.swap_in(&mut graph);
        graph.render();

        let expected = ramp_sample(BLOCK_FRAMES as u64) * expected_fade_gain(BLOCK_FRAMES, 1_024);
        assert!((graph.output()[0][0] - expected).abs() < 1e-6);
    }

    #[test]
    fn pausing_drops_a_fade_and_the_song_plays_on_at_full_volume() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_secs(1));
        graph.render();

        player.pause();
        graph.render();
        player.play();
        graph.render();

        assert_eq!(*graph.output(), ramp_block(BLOCK_FRAMES as u64));
        assert_eq!(player.faded(), 0);
    }

    /// Fades for half a fade of 4 blocks, which leaves a quarter of the gain, then calls `cancel`
    /// and checks that the gain ramps back to full over 10 ms.
    fn assert_the_gain_ramps_back(cancel: impl FnOnce(&PlayerHandle)) {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_secs_f64(
            4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        render(&mut graph, 2);

        cancel(&player);
        let mut samples = Vec::new();
        for _ in 0..3 {
            graph.render();
            samples.extend_from_slice(&graph.output()[0]);
        }

        for (index, sample) in samples.iter().enumerate() {
            let gain = (0.25 + 0.75 * (index + 1) as f32 / 480.0).min(1.0);
            let expected = ramp_sample((2 * BLOCK_FRAMES + index) as u64) * gain;
            assert!((sample - expected).abs() < 1e-5, "frame {index}: {sample}");
        }
        assert!(player.is_playing());
        assert_eq!(player.faded(), 0);
    }

    #[test]
    fn cancelling_a_fade_ramps_the_song_back_to_full_volume_without_a_pause() {
        assert_the_gain_ramps_back(PlayerHandle::cancel_fade);
    }

    #[test]
    fn the_way_back_from_a_cancelled_fade_goes_on_where_it_was_in_a_new_graph() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, old_graph) = loaded(&ramp_song(directory.path(), 6_000));
        let mut graph = Box::new(old_graph);
        player.play();
        player.fade_out(Duration::from_secs_f64(
            4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        render(&mut graph, 2);
        player.cancel_fade();
        graph.render();

        let (mut sender, mut receiver) = swap_channel(uncollected());
        sender.send(player_graph(&player));
        receiver.swap_in(&mut graph);
        graph.render();

        let gain = 0.25 + 0.75 * (BLOCK_FRAMES + 1) as f32 / 480.0;
        let expected = ramp_sample(3 * BLOCK_FRAMES as u64) * gain;
        assert!((graph.output()[0][0] - expected).abs() < 1e-5);
    }

    #[test]
    fn a_pause_and_a_play_inside_one_block_drop_the_fade_that_runs() {
        assert_the_gain_ramps_back(|player| {
            player.pause();
            player.play();
        });
    }

    #[test]
    fn a_pause_and_a_play_inside_one_block_drop_a_fade_asked_for_before_them() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        graph.render();

        player.fade_out(Duration::from_secs(1));
        player.pause();
        player.play();
        graph.render();

        assert_eq!(*graph.output(), ramp_block(BLOCK_FRAMES as u64));
    }

    /// Renders a fade of 4 blocks and checks that it starts at `frame` of the song, at `volume`.
    fn assert_fades_from(graph: &mut Graph, frame: u64, volume: f32) {
        for block in 0..4 {
            graph.render();
            for (index, sample) in graph.output()[0].iter().enumerate() {
                let faded = block * BLOCK_FRAMES + index;
                let expected = ramp_sample(frame + faded as u64)
                    * volume
                    * expected_fade_gain(faded, 4 * BLOCK_FRAMES);
                assert!((sample - expected).abs() < 1e-6, "frame {faded}: {sample}");
            }
        }
    }

    fn four_blocks() -> Duration {
        Duration::from_secs_f64(4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE))
    }

    #[test]
    fn a_fade_out_starts_a_paused_player_where_it_is_at_its_volume_and_pauses_it_again() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        render(&mut graph, 2);
        player.pause();
        player.set_volume(0.5);
        render(&mut graph, 3);
        assert_eq!(*graph.output(), SILENCE);

        player.play_fading_out(four_blocks());

        assert!(player.is_playing());
        assert_fades_from(&mut graph, 2 * BLOCK_FRAMES as u64, 0.5);
        assert!(!player.is_playing());
        assert_eq!((player.faded(), player.ended()), (1, 0));
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
    }

    #[test]
    fn a_fade_out_right_after_a_pause_goes_on_from_there_without_a_gap() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        render(&mut graph, 2);

        player.pause();
        player.play_fading_out(four_blocks());

        assert_fades_from(&mut graph, 2 * BLOCK_FRAMES as u64, 1.0);
        assert_eq!(player.faded(), 1);
    }

    #[test]
    fn a_fade_out_after_a_seek_of_a_paused_player_fades_from_there() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 2 * 48_000));
        deck.seek(Duration::from_secs(1), SeekMode::Exact);
        let event = render_until_event(&deck, &mut graph);
        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");

        player.play_fading_out(four_blocks());

        assert_fades_from(&mut graph, 48_000, 1.0);
    }

    /// The node can run between the two stores of `play_fading_out`.
    #[test]
    fn a_block_between_the_fade_and_the_play_keeps_the_fade_for_the_play() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));

        player.fade_out(four_blocks());
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        player.play();

        assert_fades_from(&mut graph, 0, 1.0);
    }

    #[test]
    fn a_second_fade_out_does_not_restart_the_first() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_secs_f64(
            2.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        graph.render();

        player.fade_out(Duration::from_secs(1));
        graph.render();

        assert!(!player.is_playing());
        assert_eq!(player.faded(), 1);
    }

    /// The gain of the frame `index` frames into the ramp of a player that stops or closes.
    fn expected_ramp_down_gain(index: usize) -> f32 {
        239_usize.saturating_sub(index) as f32 / 240.0
    }

    #[test]
    fn closing_a_playing_player_ramps_to_silence_within_one_block_and_counts_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        graph.render();
        assert_eq!(*graph.output(), ramp_block(0));

        player.close();
        assert!(!player.is_closed());
        graph.render();

        for index in 0..BLOCK_FRAMES {
            let expected =
                ramp_sample((BLOCK_FRAMES + index) as u64) * expected_ramp_down_gain(index);
            let [left, right] = graph.output();
            assert!((left[index] - expected).abs() < 1e-6, "frame {index}");
            assert!((right[index] + expected).abs() < 1e-6, "frame {index}");
        }
        assert!(player.is_closed());
        assert!(!player.is_playing());
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        assert_eq!((player.ended(), player.faded()), (0, 0));
        assert_eq!(player.underruns(), 0);
    }

    #[test]
    fn closing_a_player_ramps_a_fade_out_that_runs_to_silence_at_once() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_secs_f64(
            4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        graph.render();

        player.close();
        graph.render();

        for (index, sample) in graph.output()[0].iter().enumerate() {
            let frame = BLOCK_FRAMES + index;
            let expected = ramp_sample(frame as u64)
                * expected_fade_gain(frame, 1_024)
                * expected_ramp_down_gain(index);
            assert!((sample - expected).abs() < 1e-6, "frame {index}: {sample}");
        }
        assert!(player.is_closed());
        render(&mut graph, 4);
        assert_eq!(*graph.output(), SILENCE);
        assert_eq!(player.faded(), 0);
    }

    #[test]
    fn closing_a_player_in_the_block_its_song_or_fade_ends_in_counts_no_end() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, ending, mut graph) =
            loaded(&ramp_song(directory.path(), 2 * BLOCK_FRAMES as u32));
        ending.play();
        graph.render();
        ending.close();
        render(&mut graph, 2);
        assert!(ending.is_closed());
        assert_eq!(ending.ended(), 0);

        let (_deck, fading, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        fading.play();
        fading.fade_out(Duration::from_secs_f64(
            2.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        graph.render();
        fading.close();
        render(&mut graph, 2);
        assert!(fading.is_closed());
        assert_eq!(fading.faded(), 0);
    }

    #[test]
    fn a_closed_player_stays_silent_when_it_is_played_again() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        graph.render();
        player.close();
        graph.render();

        player.play();
        for _ in 0..3 {
            graph.render();
            assert_eq!(*graph.output(), SILENCE);
        }

        assert!(!player.is_playing());
        assert!(!player.state.playing.load(Ordering::Relaxed));
    }

    #[test]
    fn closing_a_paused_player_is_silent_also_when_a_play_comes_in_the_same_block() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        graph.render();

        player.close();
        player.play();
        for _ in 0..3 {
            graph.render();
            assert_eq!(*graph.output(), SILENCE);
        }

        assert!(player.is_closed());
        assert!(!player.is_playing());
    }

    #[test]
    fn a_player_closed_right_after_a_graph_change_ramps_in_the_new_graph() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, old_graph) = loaded(&ramp_song(directory.path(), 6_000));
        let mut graph = Box::new(old_graph);
        player.play();
        graph.render();

        let (mut sender, mut receiver) = swap_channel(uncollected());
        sender.send(player_graph(&player));
        player.close();
        receiver.swap_in(&mut graph);
        graph.render();

        let first = graph.output()[0][0];
        let expected = ramp_sample(BLOCK_FRAMES as u64) * expected_ramp_down_gain(0);
        assert!((first - expected).abs() < 1e-6, "{first}");
        assert_eq!(graph.output()[0][239..], [0.0; BLOCK_FRAMES - 239]);
        assert!(player.is_closed());
    }

    #[test]
    fn stopping_a_playing_player_ramps_to_silence_within_one_block_and_counts_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        graph.render();

        player.stop();
        deck.rewind_song(1);
        assert!(!player.is_playing());
        graph.render();

        let [left, right] = graph.output();
        for index in 0..BLOCK_FRAMES {
            let sample = left[index].abs();
            assert_eq!(right[index], -left[index]);
            // The rewind can be ready in this block, and then the deck fades the song out too.
            let most = ramp_sample((BLOCK_FRAMES + index) as u64) * expected_ramp_down_gain(index);
            assert!(sample <= most + 1e-6, "frame {index}: {sample}");
        }
        assert!(left[0] > 0.0);
        let event = render_until_event(&deck, &mut graph);
        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
        for _ in 0..3 {
            graph.render();
            assert_eq!(*graph.output(), SILENCE);
        }
        assert_eq!((player.ended(), player.faded()), (0, 0));
        assert_eq!(player.underruns(), 0);
    }

    #[test]
    fn stopping_a_player_drops_a_fade_out_and_never_gets_louder_on_the_way() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_secs_f64(
            4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        graph.render();

        player.stop();
        // What a play right after it does.
        player.cancel_fade();
        player.play();
        graph.render();

        for (index, sample) in graph.output()[0].iter().enumerate() {
            let frame = BLOCK_FRAMES + index;
            let expected = ramp_sample(frame as u64)
                * expected_fade_gain(frame, 1_024)
                * expected_ramp_down_gain(index);
            assert!((sample - expected).abs() < 1e-6, "frame {index}: {sample}");
        }
        graph.render();
        assert_eq!(*graph.output(), ramp_block(2 * BLOCK_FRAMES as u64));
        assert_eq!(player.faded(), 0);
    }

    fn render_until_sound(graph: &mut Graph) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            graph.render();
            if *graph.output() != SILENCE {
                return;
            }
            assert!(Instant::now() < deadline, "the song did not start again");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The rewind can be ready in the block of the stop. Then the deck fades in what comes next.
    fn assert_plays_from_the_start(graph: &Graph, gain: impl Fn(usize) -> f32) {
        for (index, sample) in graph.output()[0].iter().enumerate() {
            let expected = ramp_sample(index as u64) * gain(index);
            let fades_in = index < RAMP_DOWN_FRAMES && *sample > 0.0 && *sample < expected;
            assert!(
                fades_in || (sample - expected).abs() < 1e-6,
                "frame {index}: {sample}"
            );
        }
    }

    #[test]
    fn a_play_right_after_a_stop_and_a_rewind_only_plays_from_the_start() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        render(&mut graph, 4);

        player.stop();
        deck.rewind_song(1);
        player.play();
        graph.render();

        render_until_sound(&mut graph);
        assert_plays_from_the_start(&graph, |_| 1.0);
        assert!(player.is_playing());
        assert_eq!(player.underruns(), 0);
    }

    #[test]
    fn a_fade_out_right_after_a_stop_and_a_play_waits_until_the_song_plays_again() {
        let directory = tempfile::tempdir().unwrap();
        for asked_before_the_ramp in [true, false] {
            let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
            let play_and_fade_out = || {
                player.play();
                player.fade_out(Duration::from_secs_f64(
                    4.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
                ));
            };
            player.play();
            render(&mut graph, 4);

            player.stop();
            deck.rewind_song(1);
            if asked_before_the_ramp {
                play_and_fade_out();
                graph.render();
            } else {
                graph.render();
                play_and_fade_out();
            }

            render_until_sound(&mut graph);
            assert_plays_from_the_start(&graph, |index| expected_fade_gain(index, 1_024));
            render(&mut graph, 3);
            assert_eq!(player.faded(), 1);
            assert!(!player.is_playing());
        }
    }

    #[test]
    fn a_play_after_a_stop_of_a_paused_song_that_fades_out_is_at_full_volume() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play_fading_out(Duration::from_secs(1));
        graph.render();

        player.stop();
        deck.rewind_song(1);
        graph.render();
        player.play();

        render_until_sound(&mut graph);
        assert_plays_from_the_start(&graph, |_| 1.0);
        assert_eq!(player.faded(), 0);
    }

    #[test]
    fn stopping_a_paused_player_is_silent_and_it_plays_again() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        graph.render();

        player.stop();
        graph.render();
        assert_eq!(*graph.output(), SILENCE);

        player.play();
        graph.render();
        assert_eq!(*graph.output(), ramp_block(0));
    }

    #[test]
    fn stopping_a_player_in_the_block_its_song_or_fade_ends_in_counts_no_end() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, ending, mut graph) =
            loaded(&ramp_song(directory.path(), 2 * BLOCK_FRAMES as u32));
        ending.play();
        graph.render();
        ending.stop();
        render(&mut graph, 2);
        assert_eq!(ending.ended(), 0);

        let (_deck, fading, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        fading.play();
        fading.fade_out(Duration::from_secs_f64(
            2.0 * BLOCK_FRAMES as f64 / f64::from(crate::SAMPLE_RATE),
        ));
        graph.render();
        fading.stop();
        render(&mut graph, 2);
        assert_eq!(fading.faded(), 0);
    }

    #[test]
    fn a_player_tells_how_far_into_the_song_it_is() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 48_000));
        assert_eq!(player.position(), Duration::ZERO);

        player.play();
        render(&mut graph, 3);

        assert_eq!(player.position(), Duration::from_millis(16));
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

    #[test]
    fn play_after_a_paused_seek_to_the_end_ends_the_song_once() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 3_000));
        deck.seek(
            Duration::from_secs_f64(3_000.0 / f64::from(SAMPLE_RATE)),
            SeekMode::Exact,
        );
        let event = render_until_event(&deck, &mut graph);
        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");

        player.play();
        graph.render();

        assert_eq!(*graph.output(), SILENCE);
        assert!(!player.is_playing());
        assert_eq!(player.ended(), 1);
        player.play();
        render(&mut graph, 2);
        assert_eq!(player.ended(), 1);
    }
}
