//! The player node: plays a deck's decoded audio into the graph, and tells the playhead how far
//! it has read.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;
use streamline_media::DeckOutput;

use crate::clock::ClockState;
use crate::graph::Node;
use crate::parameter::{Parameter, ParameterHandle};
use crate::playhead::Playhead;
use crate::scheduler::{Action, DueEvent, TargetId, events_for, frames_in};
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// The most gain a deck takes: +3 dB. A deck volume above 1.0 boosts the song, and nothing limits
/// it before the master bus.
pub const MAX_VOLUME: f64 = 1.412_537_544_622_754_4;

/// A player that pauses, stops or closes ramps to silence over 5 ms. That fits in one block, so a
/// graph change can't cut it.
pub(crate) const RAMP_DOWN_FRAMES: usize = 240;

/// The lowest bit of `PlayerState::play`, and one change in the bits above it.
const PLAYS: u64 = 1;
const CHANGE: u64 = 2;

/// What the control side, the nodes and the playhead share. Nothing here locks.
pub(crate) struct PlayerState {
    /// A deck can't get a new output, so it stays here. The node takes it for the length of a
    /// block and puts it back, which hands it from one graph's node to the next on a swap: the
    /// render thread never runs two graphs at once.
    deck: AtomicCell<Option<Box<DeckOutput>>>,
    target: TargetId,
    /// `PLAYS` is asked for by the control side or by a planned start, and cleared by the node when
    /// the song has no more to play. The bits above it count what was asked for, so that the node
    /// doesn't miss it when `PLAYS` is the same before and after.
    play: AtomicU64,
    /// How many times something took back the planned starts that wait for their song: a pause, a stop
    /// or a planned stop. Counted before `play` changes.
    starts_taken_back: AtomicU64,
    /// The load whose song a planned start last ran for, also when that one played already. Stored
    /// before `PLAYS`.
    planned_song: AtomicU64,
    /// How many times a planned start has set `PLAYS`. Counted before it does.
    planned_starts: AtomicU64,
    /// Whether a song will come that the deck doesn't know of yet, which a planned start waits for.
    song_expected: AtomicBool,
    /// Whether the last block played. Stored after `consumed_frames`, so a reader that sees it
    /// sees at least that many frames.
    pub(crate) playing: AtomicBool,
    /// The frames the deck has handed out of the song, as of the last block.
    pub(crate) consumed_frames: AtomicU64,
    /// Where the current run of audio started: the position when play started, or where a seek
    /// or load switch landed while playing. The playhead never reads below it, so a resume or a
    /// seek doesn't step it back while the audio from before is still on its way out.
    pub(crate) run_start_frames: AtomicU64,
    /// The engine frame that the song is over at when it plays on, or 0 when that isn't known.
    ends_at: AtomicU64,
    ended: AtomicU64,
    /// The deck's `switches` when the player last found the end of its audio. The same audio
    /// doesn't end twice.
    switches_at_end: AtomicU64,
    /// The load whose song ended or faded out, until the player plays again, and 0 otherwise. Stored
    /// before `playing`, so a reader that sees the stop sees this too.
    pub(crate) song_over: AtomicU64,
    /// The same, but it stays until another song ends or fades out. Stored before `PLAYS` is cleared.
    last_song_over: AtomicU64,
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
    /// The load whose song it is a fade-out of. The next one can come in before it is over.
    fade_song: AtomicU64,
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

impl PlayerState {
    /// Takes back what asked to play. `Release`, so a block that finds it finds the stop too.
    fn clear_play(&self) {
        self.starts_taken_back.fetch_add(1, Ordering::Relaxed);
        self.play
            .update(Ordering::Release, Ordering::Relaxed, |play| {
                (play & !PLAYS) + CHANGE
            });
    }

    /// From the node: a planned start plays `song`. `None` when a pause or a stop came in since the node
    /// read `taken_back`, and what `play` is from now on otherwise.
    fn start_planned(&self, song: u64, taken_back: u64) -> Option<u64> {
        self.planned_song.store(song, Ordering::Relaxed);
        let wanted = |play| (play | PLAYS) + CHANGE;
        self.play
            .try_update(Ordering::Release, Ordering::Acquire, |play| {
                let is_wanted = self.starts_taken_back.load(Ordering::Relaxed) == taken_back;
                is_wanted.then(|| wanted(play))
            })
            .ok()
            .map(wanted)
    }

    /// From the node, which read `seen` before: nothing plays from here on, unless the control side
    /// asked for something else since. Returns what `play` is otherwise.
    fn end_play(&self, seen: u64) -> u64 {
        let wanted = seen & !PLAYS;
        // `Release`: an end is counted before `PLAYS` is cleared, so whoever finds it cleared finds
        // the end.
        let _ = self
            .play
            .compare_exchange(seen, wanted, Ordering::Release, Ordering::Relaxed);
        wanted
    }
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
                target: TargetId::unique(),
                play: AtomicU64::new(0),
                starts_taken_back: AtomicU64::new(0),
                planned_song: AtomicU64::new(0),
                planned_starts: AtomicU64::new(0),
                song_expected: AtomicBool::new(false),
                playing: AtomicBool::new(false),
                consumed_frames: AtomicU64::new(0),
                run_start_frames: AtomicU64::new(0),
                ends_at: AtomicU64::new(0),
                ended: AtomicU64::new(0),
                switches_at_end: AtomicU64::new(0),
                song_over: AtomicU64::new(0),
                last_song_over: AtomicU64::new(0),
                going_back: AtomicBool::new(false),
                underruns: AtomicU64::new(0),
                fade_request: AtomicU32::new(0),
                fade_length: AtomicU32::new(0),
                fade_left: AtomicU32::new(0),
                fade_song: AtomicU64::new(0),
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

    pub(crate) fn target(&self) -> TargetId {
        self.state.target
    }

    /// Plays the song from where it is. In the middle of a song it comes in over 5 ms, so it doesn't
    /// click. The first sound of a song stays as sharp as it is in the file.
    pub fn play(&self) {
        self.state
            .play
            .update(Ordering::Relaxed, Ordering::Relaxed, |play| {
                (play | PLAYS) + CHANGE
            });
    }

    /// Ramps what plays to silence over 5 ms in the next block, also during a fade-out, which this
    /// drops. A play after it goes on with the frame after the ramp. A pause in the last 5 ms of a
    /// song leaves it at its end, and only the play after it counts as `ended`.
    pub fn pause(&self) {
        self.state.clear_play();
        self.cancel_fade();
    }

    /// For `song`, by its load, which has just come in the place of another one, and that nobody has
    /// played: what plays, or a fade-out, was for the one before it, so this is a `pause` then. It leaves
    /// a planned start of `song` alone, and one that waits for its song.
    pub fn pause_unless_planned(&self, song: u64) {
        let paused = self
            .state
            .play
            .try_update(Ordering::Release, Ordering::Acquire, |play| {
                let is_planned = self.state.planned_song.load(Ordering::Relaxed) == song;
                (play & PLAYS != 0 && !is_planned).then(|| (play & !PLAYS) + CHANGE)
            });
        if paused.is_ok() {
            self.cancel_fade();
        }
    }

    /// Takes back a fade-out that no block has taken, for a song that ended just before it was asked for.
    pub fn forget_fade_out(&self) {
        self.state.fade_request.store(0, Ordering::Relaxed);
    }

    /// Says whether a song will come that the deck doesn't know of yet, such as one that is looked up. A
    /// planned start waits for it, like for one that the deck loads. Say that it is no longer so after
    /// `Deck::load`.
    pub fn expect_song(&self, expected: bool) {
        self.state.song_expected.store(expected, Ordering::Release);
    }

    /// Ramps what plays to silence over 5 ms in the next block, also during a fade-out, which this
    /// drops. The playhead then rests at the start, so call it before the deck rewinds or unloads
    /// the song. Neither `ended` nor `faded` counts it.
    pub fn stop(&self) {
        // First, so a block that finds `play` cleared finds the stop too, and ramps.
        self.state.stops.fetch_add(1, Ordering::Relaxed);
        self.state.clear_play();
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
        self.state.play.load(Ordering::Acquire) & PLAYS != 0
            && !self.state.closing.load(Ordering::Relaxed)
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
        self.state
            .fade_request
            .store(frames_in(length).max(1), Ordering::Relaxed);
    }

    /// Starts a paused player with a `fade_out`: the first block that plays already fades, and comes
    /// in as softly as after `play`. A song that ended or faded out plays again, so don't call it
    /// for one.
    pub fn play_fading_out(&self, length: Duration) {
        self.fade_out(length);
        // `Release`, so a block that finds the play finds the fade too.
        self.state.play.fetch_or(PLAYS, Ordering::Release);
    }

    /// How many planned starts have started the song. Only goes up. Read it after an `is_playing` that
    /// says yes, and the start that did it is in it.
    pub fn planned_starts(&self) -> u64 {
        self.state.planned_starts.load(Ordering::Relaxed)
    }

    /// The engine frame that the song is over at when it plays on as it does now: the first one without
    /// it, at its own end or that of its fade-out, whichever comes first. It is exact, and known from
    /// about 10 s before. `None` otherwise, and while it doesn't play.
    pub fn ends_at(&self) -> Option<u64> {
        let ends_at = self.state.ends_at.load(Ordering::Relaxed);
        (ends_at > 0).then_some(ends_at)
    }

    /// The load whose song last ended or faded out, as `Deck::load` gave it, or 0. That can be the song
    /// from before the one in the deck. Read it after an `is_playing` that says no, and the end that did
    /// it is in it.
    pub fn last_song_over(&self) -> u64 {
        self.state.last_song_over.load(Ordering::Relaxed)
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
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        self.process_events(0, &[], inputs, output);
    }

    fn process_events(
        &mut self,
        first_frame: u64,
        events: &[DueEvent],
        _inputs: &[Block],
        output: &mut Block,
    ) {
        *output = SILENCE;
        if self.state.closed.load(Ordering::Relaxed) {
            return;
        }
        let volumes = self.volume.next_block();
        let Some(mut deck) = self.state.deck.take() else {
            return;
        };

        let was_playing = self.state.playing.load(Ordering::Relaxed);
        let closing = self.state.closing.load(Ordering::Relaxed);
        let asked = self.state.play.load(Ordering::Acquire);
        let asked_to_play = asked & PLAYS != 0;
        let stops = self.state.stops.load(Ordering::Relaxed);
        let stopped = self.state.stops_seen.swap(stops, Ordering::Relaxed) != stops;
        let paused = was_playing && !asked_to_play;
        // All three only ramp down what the last block played. A play that comes with a close starts
        // nothing, and one that comes with a stop starts in the next block. A pause with a play
        // right after it doesn't show here: the song plays on.
        let ramps_down = closing || stopped || paused;
        let waits = ramps_down || deck.is_rewinding();
        let playing = if ramps_down {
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
        let fade = self.next_fade(fade_request, deck.song(), playing, ramps_down);
        let fade_returns = self.fade_return.next_block();

        let mut run = Run {
            state: &self.state,
            deck: &mut deck,
            scratch: &mut self.scratch,
            output,
            volumes,
            fade_returns,
            ramps_down,
            asked,
            playing,
            starts: !was_playing,
            has_played: false,
            song_over: self.state.song_over.load(Ordering::Relaxed),
            fade,
            held_gain: 1.0,
        };
        let mut frame = 0;
        for event in events_for(events, self.state.target) {
            run.render(frame..event.offset);
            run.take_event(event);
            frame = event.offset;
        }
        run.render(frame..BLOCK_FRAMES);
        if ramps_down {
            run.deck.sync();
        }
        let Run {
            playing,
            has_played,
            song_over,
            fade,
            held_gain,
            ..
        } = run;

        let playing = playing && !ramps_down;
        if playing && held_gain < 1.0 {
            self.fade_return
                .ramp_from(held_gain * fade_returns[BLOCK_FRAMES - 1]);
        }
        let fade = if ramps_down { Fade::NONE } else { fade };
        self.state.fade_length.store(fade.length, Ordering::Relaxed);
        self.state.fade_left.store(fade.left, Ordering::Relaxed);
        self.state.fade_song.store(fade.song, Ordering::Relaxed);
        if has_played || deck.switches() != switches {
            self.state.going_back.store(false, Ordering::Relaxed);
        } else if stopped {
            self.state.going_back.store(true, Ordering::Relaxed);
        }
        let song_over = if playing { 0 } else { song_over };
        self.state.song_over.store(song_over, Ordering::Relaxed);
        let song_left = deck.frames_left();
        // The song can end before the fade does, and that isn't known before it is read.
        let fade_left = fade.runs().then_some(u64::from(fade.left)).filter(|left| {
            song_left.is_some() || deck.frames_ready().is_some_and(|ready| ready >= *left)
        });
        let frames_left = song_left.into_iter().chain(fade_left).min();
        let ends_at = frames_left
            .filter(|_| playing)
            .map_or(0, |left| first_frame + BLOCK_FRAMES as u64 + left);
        self.state.ends_at.store(ends_at, Ordering::Relaxed);
        self.state
            .consumed_frames
            .store(deck.position(), Ordering::Relaxed);
        self.state.playing.store(playing, Ordering::Release);
        self.state.deck.store(Some(deck));
        if closing {
            self.state.closed.store(true, Ordering::Relaxed);
        }
    }
}

impl Player {
    /// The fade-out that the next block, which starts with `song`, starts with. A fade asked for while the player is already
    /// fading is dropped, and so is one that runs when a pause came in since the last block. In a
    /// block that ramps down it goes on to the end of the block, because the gain mustn't go up on
    /// the way to silence.
    fn next_fade(&mut self, request: u32, song: u64, playing: bool, ramps_down: bool) -> Fade {
        let pauses = self.state.pauses.load(Ordering::Relaxed);
        let paused =
            self.state.pauses_seen.swap(pauses, Ordering::Relaxed) != pauses && !ramps_down;
        let mut fade = Fade {
            length: self.state.fade_length.load(Ordering::Relaxed),
            left: self.state.fade_left.load(Ordering::Relaxed),
            song: self.state.fade_song.load(Ordering::Relaxed),
        };
        if !playing || paused {
            if playing && fade.runs() {
                self.fade_return.ramp_from(fade.gain());
            }
            fade = Fade::NONE;
        }
        if playing && !fade.runs() && request > 0 {
            fade = Fade::over(request, song);
        }
        fade
    }
}

/// A block of a player while it renders, in runs of frames from one planned event to the next.
struct Run<'a> {
    state: &'a PlayerState,
    deck: &'a mut DeckOutput,
    scratch: &'a mut [f32; CHANNELS * BLOCK_FRAMES],
    /// Silent where nothing has been played.
    output: &'a mut Block,
    volumes: [f32; BLOCK_FRAMES],
    fade_returns: [f32; BLOCK_FRAMES],
    ramps_down: bool,
    /// What `state.play` was when the block started, and what the node has made of it since.
    asked: u64,
    playing: bool,
    /// The next frame that plays is the first one after a rest.
    starts: bool,
    has_played: bool,
    /// What `state.song_over` was when the block started, and the song that was over in it since.
    song_over: u64,
    fade: Fade,
    /// The gain that a planned start stopped a fade-out at. The way back starts in the next block.
    held_gain: f32,
}

impl Run<'_> {
    /// Plays `frames` of the block, or nothing when the player rests.
    fn render(&mut self, mut frames: Range<usize>) {
        if self.ramps_down {
            // The ramp is silent from there on, and a song that goes on after a pause mustn't miss
            // what it would read.
            frames.end = frames.end.min(RAMP_DOWN_FRAMES - 1);
        }
        if frames.is_empty() {
            return;
        }
        if !self.playing {
            self.deck.sync();
            self.starts = true;
            return;
        }
        let before = self.deck.position();
        // The middle of a song would click, and its first sound stays as it is in the file. That
        // also ends a fade-in left over from a switch right before the rest.
        if self.starts {
            self.deck.set_fade_in(before > 0);
        }
        let samples = &mut self.scratch[..CHANNELS * frames.len()];
        let read = if self.ramps_down {
            self.deck.read_out(samples)
        } else {
            self.deck.look_ahead(frames.len());
            self.deck.read(samples)
        };
        if self.deck.is_starved() {
            self.state.underruns.fetch_add(1, Ordering::Relaxed);
        }
        self.mix(frames, read);
        if self.ramps_down {
            return;
        }

        self.has_played = true;
        // A position that isn't where the frames read lead to is a seek or a load switch.
        let position = self.deck.position();
        let run_start = if position != before + read as u64 {
            Some(position)
        } else {
            self.starts.then_some(before)
        };
        if let Some(run_start) = run_start {
            self.state
                .run_start_frames
                .store(run_start, Ordering::Relaxed);
        }
        if self.deck.is_finished() {
            // Playing an empty deck, or a song that already ended, stops without an end. Playing a
            // song that a seek or a load put at its end ends it, like playing to its end does.
            let switches = self.deck.switches();
            if self.state.switches_at_end.swap(switches, Ordering::Relaxed) != switches {
                self.song_is_over(self.deck.song());
                self.state.ended.fetch_add(1, Ordering::Relaxed);
            }
            self.rest();
        } else if self.fade.runs() && self.fade.left == 0 {
            self.end_fade(self.fade.song);
        }
        self.starts = !self.playing;
    }

    /// Puts the `read` first frames of the scratch buffer into `frames` of the block. The gains move
    /// on over all of them.
    fn mix(&mut self, frames: Range<usize>, read: usize) {
        let [left, right] = &mut *self.output;
        let samples = self.scratch.as_chunks::<CHANNELS>().0;
        for (index, frame) in frames.enumerate() {
            let fade_gain = self.fade_returns[frame] * self.held_gain * self.fade.next_gain();
            if index >= read {
                continue;
            }
            let ramp_gain = if self.ramps_down {
                ramp_down_gain(frame)
            } else {
                1.0
            };
            let [left_sample, right_sample] = samples[index];
            left[frame] = left_sample * self.volumes[frame] * fade_gain * ramp_gain;
            right[frame] = right_sample * self.volumes[frame] * fade_gain * ramp_gain;
        }
    }

    /// Runs a planned event in the next frame, or has it wait for its song.
    fn take_event(&mut self, event: &DueEvent) {
        match event.action() {
            Action::Play => self.start(event),
            Action::Stop { fade_frames } => self.stop(event, fade_frames),
            Action::Ramp { .. } => unreachable!("the scheduler gives a player no ramps"),
        }
    }

    /// Plays the song from the next frame on, unless it plays already. Waits for a song on its way,
    /// until a pause or a stop takes the start back.
    fn start(&mut self, event: &DueEvent) {
        let taken_back = self.state.starts_taken_back.load(Ordering::Relaxed);
        if event.waits_since().is_some_and(|since| since != taken_back) {
            return;
        }
        let song = self.deck.song();
        // What fades out can also be the song before this one.
        let fades_out = self.fade.runs();
        let plays = self.playing && !self.ramps_down && !(fades_out && self.fade.song != song);
        // `is_loading` after `song_expected`, which is false only once the deck knows of the song. A song
        // that fades out goes on when it seeks, but not when the next one waits for its end.
        let next_song_comes = (!plays || fades_out)
            && (self.state.song_expected.load(Ordering::Acquire) || self.deck.is_loading());
        // After `is_loading`, so that a song that has just come in counts.
        let can_play = plays || self.deck.has_song() && song != self.song_over;
        let is_moving = can_play && !self.playing && self.deck.is_on_its_way();
        if self.ramps_down || next_song_comes || is_moving {
            event.wait(taken_back);
            return;
        }
        if !can_play || !event.take() {
            return;
        }
        if !plays {
            self.state.planned_starts.fetch_add(1, Ordering::Relaxed);
        }
        let Some(asked) = self.state.start_planned(song, taken_back) else {
            return;
        };
        self.asked = asked;
        if fades_out {
            self.held_gain *= self.fade.gain();
            self.fade = Fade::NONE;
        } else if !plays {
            let fade_request = self.state.fade_request.swap(0, Ordering::Relaxed);
            if fade_request > 0 {
                self.fade = Fade::over(fade_request, song);
            }
        }
        self.playing = true;
    }

    /// Ends the song that the event is for with a fade-out that starts in the next frame, or right
    /// before that frame. A fade-out that is over sooner goes on.
    fn stop(&mut self, event: &DueEvent, fade_frames: u32) {
        let song = event.song();
        if !event.take() {
            return;
        }
        // The starts that wait are for the newest song, which the deck may not know of yet.
        let newest_song = if self.state.song_expected.load(Ordering::Acquire) {
            0
        } else {
            self.deck.next_song().unwrap_or(self.deck.song())
        };
        if song == newest_song {
            self.state.starts_taken_back.fetch_add(1, Ordering::Relaxed);
        }
        if !self.playing || self.ramps_down || song != self.deck.song() {
            return;
        }
        if fade_frames == 0 {
            self.end_fade(song);
        } else if !self.fade.runs() {
            self.fade = Fade::over(fade_frames, song);
        } else if fade_frames < self.fade.left {
            self.fade = self.fade.shortened_to(fade_frames);
        }
    }

    fn end_fade(&mut self, song: u64) {
        self.song_is_over(song);
        self.state.faded.fetch_add(1, Ordering::Relaxed);
        self.rest();
    }

    fn song_is_over(&mut self, song: u64) {
        self.song_over = song;
        self.state.last_song_over.store(song, Ordering::Relaxed);
    }

    fn rest(&mut self) {
        self.asked = self.state.end_play(self.asked);
        self.playing = false;
        self.fade = Fade::NONE;
    }
}

/// A fade-out: its length and the frames left of it.
#[derive(Clone, Copy)]
struct Fade {
    length: u32,
    left: u32,
    /// The load whose song it is for.
    song: u64,
}

impl Fade {
    const NONE: Self = Self {
        length: 0,
        left: 0,
        song: 0,
    };

    fn over(frames: u32, song: u64) -> Self {
        Self {
            length: frames,
            left: frames,
            song,
        }
    }

    fn runs(self) -> bool {
        self.length > 0
    }

    /// The last part of a longer fade, which goes on from the same gain and ends in `frames`, less
    /// than there are left.
    fn shortened_to(self, frames: u32) -> Self {
        let length = u64::from(self.length) * u64::from(frames);
        Self {
            length: length.div_ceil(u64::from(self.left)) as u32,
            left: frames,
            song: self.song,
        }
    }

    /// The gain falls with the square of the time left.
    fn gain(self) -> f32 {
        let share_left = self.left as f32 / self.length as f32;
        share_left * share_left
    }

    /// The gain of the next frame, 1.0 when none runs.
    fn next_gain(&mut self) -> f32 {
        if !self.runs() {
            return 1.0;
        }
        self.left = self.left.saturating_sub(1);
        self.gain()
    }
}

/// The gain of the frame `index` frames into the block in which a player pauses, stops or closes.
pub(crate) fn ramp_down_gain(index: usize) -> f32 {
    (RAMP_DOWN_FRAMES - 1).saturating_sub(index) as f32 / RAMP_DOWN_FRAMES as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphBuilder, swap_channel};
    use crate::scheduler::timeline;
    use crate::test_decks::{
        new_deck, ramp_block, ramp_sample, ramp_samples, ramp_song, render_until_event,
        render_until_loaded, soft_start_gain, write_song,
    };
    use crate::xruns::XrunCounters;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use streamline_media::{Deck, DeckEvent, DeckFeed, ReadGate, SeekMode};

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

    /// The frames that a song still plays on its way down to a pause. It goes on after them.
    const PAUSE_FRAMES: usize = 239;

    #[test]
    fn a_pause_ramps_the_song_to_silence_and_a_play_goes_on_with_the_frame_after_the_ramp() {
        let directory = tempfile::tempdir().unwrap();
        for blocks_paused in [1, 3] {
            let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 4_000));
            player.play();
            render(&mut graph, 2);

            player.pause();
            assert!(!player.is_playing());
            graph.render();
            assert_ramps_down(&graph, |index| ramp_sample((512 + index) as u64));
            for _ in 1..blocks_paused {
                graph.render();
                assert_eq!(*graph.output(), SILENCE);
            }
            assert_eq!(position_of(&player), 512 + PAUSE_FRAMES);

            player.play();
            graph.render();
            assert_eq!(*graph.output(), soft_block(512 + PAUSE_FRAMES));
            graph.render();
            assert_eq!(*graph.output(), ramp_block(768 + PAUSE_FRAMES as u64));
            assert_eq!((player.ended(), player.faded()), (0, 0));
            assert_eq!(player.underruns(), 0);
        }
    }

    #[test]
    fn a_second_pause_changes_nothing_of_the_first() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 4_000));
        player.play();
        render(&mut graph, 2);

        player.pause();
        player.pause();
        graph.render();
        assert_ramps_down(&graph, |index| ramp_sample((512 + index) as u64));
        player.pause();
        graph.render();
        assert_eq!(*graph.output(), SILENCE);

        player.play();
        graph.render();
        assert_eq!(*graph.output(), soft_block(512 + PAUSE_FRAMES));
    }

    #[test]
    fn a_pause_in_the_last_5_ms_of_a_song_does_not_end_it_and_the_play_after_it_does() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 612));
        player.play();
        render(&mut graph, 2);

        player.pause();
        graph.render();
        assert_ramps_down(&graph, |index| {
            if index < 100 {
                ramp_sample((512 + index) as u64)
            } else {
                0.0
            }
        });
        render(&mut graph, 3);
        assert_eq!(position_of(&player), 612);
        assert_eq!(player.state.song_over.load(Ordering::Relaxed), 0);
        assert_eq!((player.ended(), player.underruns()), (0, 0));

        player.play();
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        assert!(!player.is_playing());
        assert_eq!(player.ended(), 1);
    }

    /// In frames of the song.
    fn position_of(player: &PlayerHandle) -> usize {
        player.state.consumed_frames.load(Ordering::Relaxed) as usize
    }

    /// Checks that the last block is what `left` gives, on its way to silence.
    fn assert_ramps_down(graph: &Graph, left: impl Fn(usize) -> f32) {
        let [left_samples, right_samples] = graph.output();
        assert_close(left_samples, |index| {
            left(index) * expected_ramp_down_gain(index)
        });
        assert_close(right_samples, |index| {
            -left(index) * expected_ramp_down_gain(index)
        });
    }

    /// Half scale, with a peak in every 256th frame.
    fn tone_song(directory: &Path) -> PathBuf {
        let path = directory.join("tone.wav");
        write_song(&path, 0..6_000, |frame| {
            let phase = f64::from(frame) / 256.0 * std::f64::consts::TAU;
            let sample = (16_384.0 * phase.cos()).round() as i16;
            [sample, -sample]
        });
        path
    }

    /// The left channel of the next `blocks` blocks.
    fn left_of(graph: &mut Graph, blocks: usize) -> Vec<f32> {
        let mut samples = Vec::new();
        for _ in 0..blocks {
            graph.render();
            let [left, right] = graph.output();
            assert!(left.iter().zip(right).all(|(left, right)| *left == -right));
            samples.extend_from_slice(left);
        }
        samples
    }

    /// The block at `first_frame` of a ramp song that goes on there after a rest.
    fn soft_block(first_frame: usize) -> Block {
        let mut block = ramp_block(first_frame as u64);
        for channel in &mut block {
            for (index, sample) in channel.iter_mut().enumerate() {
                *sample *= soft_start_gain(index);
            }
        }
        block
    }

    fn assert_close(actual: &[f32], expected: impl Fn(usize) -> f32) {
        for (index, sample) in actual.iter().enumerate() {
            let expected = expected(index);
            assert!(
                (sample - expected).abs() < 1e-6,
                "frame {index}: {sample} is not {expected}"
            );
        }
    }

    #[test]
    fn a_tone_that_is_paused_at_its_peak_goes_and_comes_back_over_5_ms_without_a_step() {
        let directory = tempfile::tempdir().unwrap();
        let song = tone_song(directory.path());
        let (_deck, unpaused, mut graph) = loaded(&song);
        unpaused.play();
        let tone = left_of(&mut graph, 6);
        let largest_step = |samples: &[f32]| {
            let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
            steps.fold(0.0, f32::max)
        };

        let (_deck, player, mut graph) = loaded(&song);
        player.play();
        let mut samples = left_of(&mut graph, 2);
        let paused_at = samples.len();
        assert_eq!(samples, tone[..paused_at]);
        assert_eq!(tone[paused_at], 0.5);
        player.pause();
        samples.extend(left_of(&mut graph, 2));
        player.play();
        samples.extend(left_of(&mut graph, 2));

        let step = largest_step(&samples);
        assert!(step < 1.1 * largest_step(&tone), "a step of {step}");
        let (paused, after_play) = samples[paused_at..].split_at(2 * BLOCK_FRAMES);
        assert_close(&paused[..PAUSE_FRAMES], |index| {
            tone[paused_at + index] * expected_ramp_down_gain(index)
        });
        assert!(paused[PAUSE_FRAMES..].iter().all(|sample| *sample == 0.0));
        let goes_on_at = paused_at + PAUSE_FRAMES;
        assert_close(after_play, |index| {
            tone[goes_on_at + index] * soft_start_gain(index)
        });
        assert_eq!(after_play[240..], tone[goes_on_at + 240..][..272]);
        assert_eq!(player.underruns(), 0);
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

    /// A ramp song on a deck that reads nothing more, like one whose disk hangs, up to the first
    /// blocks without sound. The deck reads on once the flag is cleared.
    fn buffering(directory: &Path) -> (Deck, PlayerHandle, Graph, Arc<AtomicBool>) {
        let stalled = Arc::new(AtomicBool::new(false));
        let stalls = Arc::clone(&stalled);
        let (at_the_stall, reached_the_stall) = mpsc::channel();
        let clock = move || {
            if stalls.load(Ordering::Relaxed) {
                let _ = at_the_stall.send(());
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while stalls.load(Ordering::Relaxed) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            Instant::now()
        };
        let (deck, output) = Deck::with_clock(Arc::new(ReadGate::new()), Arc::new(clock)).unwrap();
        let player = PlayerHandle::new(output);
        let mut graph = player_graph(&player);
        // Longer than the 10 s read-ahead, so the song is never all in the ring.
        deck.load(ramp_song(directory, 30 * 48_000));
        render_until_loaded(&deck, &mut graph);

        // A deck looks at its clock before it does anything for a load. Until then it can still
        // queue the read that it was at.
        stalled.store(true, Ordering::Relaxed);
        deck.load(directory.join("missing.wav"));
        reached_the_stall
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        player.play();
        let mut blocks = 0;
        while player.underruns() < 2 {
            graph.render();
            blocks += 1;
            assert!(
                blocks <= 480_000 / BLOCK_FRAMES + 2,
                "the ring never ran dry"
            );
        }
        assert_eq!(*graph.output(), SILENCE);
        assert!(deck.is_buffering());
        (deck, player, graph, stalled)
    }

    #[test]
    fn a_song_that_comes_back_after_a_read_that_was_too_late_comes_in_over_5_ms() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph, stalled) = buffering(directory.path());
        let went_silent_at = position_of(&player);

        stalled.store(false, Ordering::Relaxed);
        render_until_sound(&mut graph);

        assert_eq!(*graph.output(), soft_block(went_silent_at));
        graph.render();
        assert_eq!(
            *graph.output(),
            ramp_block((went_silent_at + BLOCK_FRAMES) as u64)
        );
        assert!(player.is_playing());
    }

    #[test]
    fn a_song_that_is_paused_while_it_buffers_goes_on_softly_from_where_it_went_silent() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph, stalled) = buffering(directory.path());
        let went_silent_at = position_of(&player);

        player.pause();
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        assert!(!deck.is_buffering());
        player.play();
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        stalled.store(false, Ordering::Relaxed);
        render_until_sound(&mut graph);

        assert_eq!(*graph.output(), soft_block(went_silent_at));
    }

    /// A player that plays, and a graph with it. The deck has what the test gives it.
    fn fed_by_hand() -> (DeckFeed, PlayerHandle, Graph) {
        let (feed, output) = DeckFeed::new();
        let player = PlayerHandle::new(output);
        let graph = player_graph(&player);
        player.play();
        (feed, player, graph)
    }

    /// The frames that a song needs to play a block, with a whole ramp left after it.
    const ENOUGH: usize = BLOCK_FRAMES + 240;

    #[test]
    fn a_read_that_stalls_ramps_the_song_to_silence_and_it_goes_on_softly_with_the_next_frame() {
        // What the ramp starts with in the third block, from the least to the most there can be.
        for queued in [240, 241, 256, 400, ENOUGH - 1] {
            let read = 512 + queued;
            let (mut feed, player, mut graph) = fed_by_hand();
            feed.push(&ramp_samples(0..read));

            graph.render();
            assert_eq!(*graph.output(), ramp_block(0));
            graph.render();
            assert_eq!(*graph.output(), ramp_block(256));
            assert_eq!(player.underruns(), 0);
            graph.render();
            assert_ramps_down(&graph, |index| ramp_sample((512 + index) as u64));
            assert_eq!(player.underruns(), 1);
            let silent_at = 512 + PAUSE_FRAMES;
            assert_eq!(position_of(&player), silent_at);

            // Too little for a block and a ramp after it.
            feed.push(&ramp_samples(read..silent_at + ENOUGH - 1));
            for _ in 0..3 {
                graph.render();
                assert_eq!(*graph.output(), SILENCE);
            }
            assert_eq!(position_of(&player), silent_at);
            assert_eq!(player.underruns(), 4);
            assert!(player.is_playing());

            feed.push(&ramp_samples(silent_at + ENOUGH - 1..4_000));
            graph.render();
            assert_eq!(*graph.output(), soft_block(silent_at));
            graph.render();
            assert_eq!(*graph.output(), ramp_block((silent_at + 256) as u64));
            assert_eq!((player.ended(), player.underruns()), (0, 4));
        }
    }

    #[test]
    fn a_read_that_stalls_again_right_after_the_soft_start_ramps_down_again_and_skips_nothing() {
        let (mut feed, player, mut graph) = fed_by_hand();
        feed.push(&ramp_samples(0..ENOUGH));
        graph.render();
        assert_eq!(*graph.output(), ramp_block(0));
        let mut read = ENOUGH;
        let mut played = BLOCK_FRAMES;

        for _ in 0..4 {
            graph.render();
            assert_ramps_down(&graph, |index| ramp_sample((played + index) as u64));
            played += PAUSE_FRAMES;

            // Just enough for the soft start and the ramp after it.
            feed.push(&ramp_samples(read..played + ENOUGH));
            read = played + ENOUGH;
            graph.render();
            assert_eq!(*graph.output(), soft_block(played));
            played += BLOCK_FRAMES;
            assert_eq!(position_of(&player), played);
        }
    }

    #[test]
    fn a_tone_has_no_step_wherever_its_reads_stall() {
        let tone = |frames: Range<usize>| -> Vec<f32> {
            frames
                .flat_map(|frame| {
                    let sample = 0.5 * (frame as f32 / 256.0 * std::f32::consts::TAU).cos();
                    [sample, -sample]
                })
                .collect()
        };
        let largest_step_of_the_tone = 0.5 * std::f32::consts::TAU / 256.0;
        for late_frames in (1..=768).step_by(13) {
            let (mut feed, _player, mut graph) = fed_by_hand();
            feed.push(&tone(0..ENOUGH));
            let mut samples = left_of(&mut graph, 1);
            let mut read = ENOUGH;
            for _ in 0..12 {
                feed.push(&tone(read..read + late_frames));
                read += late_frames;
                samples.extend(left_of(&mut graph, 1));
            }

            for (index, pair) in samples.windows(2).enumerate() {
                let step = (pair[1] - pair[0]).abs();
                assert!(
                    step < 1.2 * largest_step_of_the_tone,
                    "a step of {step} at {index}, with {late_frames} frames for each block"
                );
            }
        }
    }

    #[test]
    fn a_read_that_stalls_in_the_last_5_ms_of_a_song_leaves_the_end_for_when_it_answers() {
        for rest in [1, 61, 240, ENOUGH - 1] {
            let length = 256 + PAUSE_FRAMES + rest;
            let (mut feed, player, mut graph) = fed_by_hand();
            feed.push(&ramp_samples(0..length.min(256 + ENOUGH - 1)));
            graph.render();
            // The deck doesn't know yet that nothing comes after it.
            graph.render();
            assert_ramps_down(&graph, |index| ramp_sample((256 + index) as u64));
            graph.render();
            assert_eq!(*graph.output(), SILENCE);
            assert_eq!(player.ended(), 0);

            feed.push(&ramp_samples(length.min(256 + ENOUGH - 1)..length));
            feed.end();
            let end = left_of(&mut graph, 2);

            let goes_on_at = 256 + PAUSE_FRAMES;
            assert_close(&end, |index| {
                if index < rest {
                    ramp_sample((goes_on_at + index) as u64) * soft_start_gain(index)
                } else {
                    0.0
                }
            });
            assert_eq!(position_of(&player), length);
            assert_eq!(player.ended(), 1);
            assert!(!player.is_playing());
        }
    }

    #[test]
    fn a_song_plays_to_its_real_end_without_a_ramp() {
        for length in [1, 239, 240, 256, 300, ENOUGH - 1, ENOUGH, 700, 1_000] {
            let (mut feed, player, mut graph) = fed_by_hand();
            feed.push(&ramp_samples(0..length));
            feed.end();

            let samples = left_of(&mut graph, 5);

            for (frame, sample) in samples.iter().enumerate() {
                let expected = if frame < length {
                    ramp_sample(frame as u64)
                } else {
                    0.0
                };
                assert_eq!(*sample, expected, "frame {frame} of {length}");
            }
            assert_eq!((player.ended(), player.underruns()), (1, 0));
            assert_eq!(position_of(&player), length);
        }
    }

    #[test]
    fn a_pause_while_the_read_stalls_ramps_once_and_the_play_after_it_waits_for_enough() {
        let (mut feed, player, mut graph) = fed_by_hand();
        feed.push(&ramp_samples(0..256 + ENOUGH - 1));
        graph.render();

        player.pause();
        graph.render();
        assert_ramps_down(&graph, |index| ramp_sample((256 + index) as u64));
        assert_eq!(player.underruns(), 0);
        let rests_at = 256 + PAUSE_FRAMES;
        assert_eq!(position_of(&player), rests_at);

        player.play();
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        assert_eq!(player.underruns(), 1);
        // A pause while the song is silent has nothing to ramp down.
        player.pause();
        feed.push(&ramp_samples(256 + ENOUGH - 1..2_000));
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        assert_eq!(position_of(&player), rests_at);

        player.play();
        graph.render();
        assert_eq!(*graph.output(), soft_block(rests_at));
    }

    #[test]
    fn a_song_whose_very_first_read_is_too_late_starts_as_it_is_in_the_file() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 6_000);
        // The deck queues the song up to 1 ms after the block that lets go of the old audio, so most
        // of these play before there is any.
        for _ in 0..20 {
            let (deck, output) = new_deck();
            let player = PlayerHandle::new(output);
            let mut graph = player_graph(&player);
            deck.load(&song);
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                graph.render();
                if switches_of(&player) > 0 {
                    break;
                }
                assert!(Instant::now() < deadline, "the song did not load");
            }

            player.play();
            render_until_sound(&mut graph);

            assert_eq!(*graph.output(), ramp_block(0));
        }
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
    fn after_a_fade_the_song_plays_on_softly_at_full_volume() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        player.fade_out(Duration::from_millis(1));
        render(&mut graph, 2);
        assert!(!player.is_playing());

        player.play();
        graph.render();

        assert_eq!(*graph.output(), soft_block(BLOCK_FRAMES));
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
        // The second fade would be over in the block of the pause.
        for fade_blocks in [4, 2] {
            let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
            player.play();
            player.fade_out(blocks(fade_blocks));
            graph.render();

            player.pause();
            graph.render();
            assert_ramps_down(&graph, |index| {
                let frame = BLOCK_FRAMES + index;
                let fade_gain = expected_fade_gain(frame, fade_blocks * BLOCK_FRAMES);
                ramp_sample(frame as u64) * fade_gain
            });
            player.play();
            graph.render();

            assert_eq!(*graph.output(), soft_block(BLOCK_FRAMES + PAUSE_FRAMES));
            assert_eq!(player.faded(), 0);
        }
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

    /// Renders a fade of 4 blocks and checks that it starts at `frame` of the song, times `gain`.
    fn assert_fades_from(graph: &mut Graph, frame: u64, gain: impl Fn(usize) -> f32) {
        for block in 0..4 {
            graph.render();
            for (index, sample) in graph.output()[0].iter().enumerate() {
                let faded = block * BLOCK_FRAMES + index;
                let expected = ramp_sample(frame + faded as u64)
                    * gain(faded)
                    * expected_fade_gain(faded, 4 * BLOCK_FRAMES);
                assert!((sample - expected).abs() < 1e-6, "frame {faded}: {sample}");
            }
        }
    }

    fn blocks(count: usize) -> Duration {
        Duration::from_secs_f64((count * BLOCK_FRAMES) as f64 / f64::from(crate::SAMPLE_RATE))
    }

    #[test]
    fn a_fade_out_starts_a_paused_player_softly_where_it_is_and_pauses_it_again() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
        player.play();
        render(&mut graph, 2);
        player.pause();
        player.set_volume(0.5);
        render(&mut graph, 3);
        assert_eq!(*graph.output(), SILENCE);

        player.play_fading_out(blocks(4));

        assert!(player.is_playing());
        let resting = (2 * BLOCK_FRAMES + PAUSE_FRAMES) as u64;
        assert_fades_from(&mut graph, resting, |index| 0.5 * soft_start_gain(index));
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
        player.play_fading_out(blocks(4));

        assert_fades_from(&mut graph, 2 * BLOCK_FRAMES as u64, |_| 1.0);
        assert_eq!(player.faded(), 1);
    }

    #[test]
    fn a_fade_out_after_a_seek_of_a_paused_player_fades_from_there() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 2 * 48_000));
        deck.seek(Duration::from_secs(1), SeekMode::Exact);
        let event = render_until_event(&deck, &mut graph);
        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");

        player.play_fading_out(blocks(4));

        assert_fades_from(&mut graph, 48_000, soft_start_gain);
    }

    /// The node can run between the two stores of `play_fading_out`.
    #[test]
    fn a_block_between_the_fade_and_the_play_keeps_the_fade_for_the_play() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));

        player.fade_out(blocks(4));
        graph.render();
        assert_eq!(*graph.output(), SILENCE);
        player.play();

        assert_fades_from(&mut graph, 0, |_| 1.0);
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
        assert_eq!(*graph.output(), soft_block(BLOCK_FRAMES + PAUSE_FRAMES));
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
    fn a_planned_start_in_the_middle_of_a_block_is_a_new_run_of_the_song() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&ramp_song(directory.path(), 4_000));
        let (mut scheduler, mut timeline) = timeline(&XrunCounters::default());
        player.play();
        timeline.render(&mut graph);
        player.pause();
        timeline.render(&mut graph);
        let rests_at = (BLOCK_FRAMES + PAUSE_FRAMES) as u64;
        scheduler
            .play_at(&player, 2 * BLOCK_FRAMES as u64 + 100)
            .unwrap();

        timeline.render(&mut graph);

        assert!(player.is_playing());
        let run_start = player.state.run_start_frames.load(Ordering::Relaxed);
        let consumed = player.state.consumed_frames.load(Ordering::Relaxed);
        assert_eq!((run_start, consumed), (rests_at, rests_at + 156));
    }

    /// The node sets whether to play in a block in which it starts a planned song, and the button can
    /// come in between.
    #[test]
    fn a_pause_that_comes_in_while_the_node_starts_a_song_goes_first() {
        let (_deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        for button in [PlayerHandle::pause, PlayerHandle::stop] {
            let taken_back = player.state.starts_taken_back.load(Ordering::Relaxed);
            button(&player);
            assert_eq!(player.state.start_planned(1, taken_back), None);
            assert!(!player.is_playing());

            let taken_back = player.state.starts_taken_back.load(Ordering::Relaxed);
            player.play();
            assert!(player.state.start_planned(1, taken_back).is_some());
            assert!(player.is_playing());
        }
    }

    /// Such as the song of a load to play now, which comes in as the one before it fades out.
    #[test]
    fn a_play_that_comes_in_while_the_node_ends_a_fade_out_goes_first() {
        let (_deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        player.play();
        let seen = player.state.play.load(Ordering::Relaxed);
        player.play();

        player.state.end_play(seen);
        assert!(player.is_playing());

        let seen = player.state.play.load(Ordering::Relaxed);
        player.state.end_play(seen);
        assert!(!player.is_playing());
    }

    #[test]
    fn the_deck_slot_is_lock_free() {
        assert!(AtomicCell::<Option<Box<DeckOutput>>>::is_lock_free());
    }

    #[test]
    fn a_seek_while_paused_lands_and_the_song_comes_in_softly_from_there() {
        let directory = tempfile::tempdir().unwrap();
        let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 2 * 48_000));

        deck.seek(Duration::from_secs(1), SeekMode::Exact);
        let event = render_until_event(&deck, &mut graph);

        assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
        player.play();
        graph.render();
        assert_eq!(*graph.output(), soft_block(48_000));
        assert_eq!(
            player.position(),
            Duration::from_secs_f64(48_256.0 / 48_000.0)
        );
    }

    #[test]
    fn a_song_that_was_moved_back_to_its_very_start_while_paused_starts_as_it_is_in_the_file() {
        let directory = tempfile::tempdir().unwrap();
        for fades_out in [false, true] {
            let (deck, player, mut graph) = loaded(&ramp_song(directory.path(), 6_000));
            player.play();
            render(&mut graph, 2);
            player.pause();
            deck.seek(Duration::ZERO, SeekMode::Exact);
            let event = render_until_event(&deck, &mut graph);
            assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");

            if fades_out {
                player.play_fading_out(blocks(4));
                assert_fades_from(&mut graph, 0, |_| 1.0);
            } else {
                player.play();
                graph.render();
                assert_eq!(*graph.output(), ramp_block(0));
            }
        }
    }

    /// Half scale in every frame, so each step in what plays is one of the gain.
    fn level_song(directory: &Path) -> PathBuf {
        let path = directory.join("level.wav");
        write_song(&path, 0..2 * SAMPLE_RATE, |_| [16_384, -16_384]);
        path
    }

    #[test]
    fn a_play_right_after_a_seek_of_a_paused_song_makes_no_step_whenever_the_audio_is_ready() {
        let directory = tempfile::tempdir().unwrap();
        let song = level_song(directory.path());
        for blocks_before_play in 0..4 {
            let (deck, player, mut graph) = loaded(&song);
            player.play();
            let mut samples = left_of(&mut graph, 2);
            player.pause();
            samples.extend(left_of(&mut graph, 1));

            deck.seek(Duration::from_secs(1), SeekMode::Exact);
            samples.extend(left_of(&mut graph, blocks_before_play));
            player.play();
            let deadline = Instant::now() + Duration::from_secs(10);
            // Well into the audio at the new position.
            while player.position() < Duration::from_millis(1_020) {
                samples.extend(left_of(&mut graph, 1));
                assert!(Instant::now() < deadline, "the seek was never taken");
                std::thread::sleep(Duration::from_millis(1));
            }

            assert_eq!(*samples.last().unwrap(), 0.5);
            assert_no_step(&samples);
        }
    }

    /// Of a level song.
    fn assert_no_step(samples: &[f32]) {
        for (index, pair) in samples.windows(2).enumerate() {
            let step = (pair[1] - pair[0]).abs();
            assert!(step < 0.5 * 1.1 / 240.0, "a step of {step} at {index}");
        }
    }

    #[test]
    fn what_comes_right_after_a_pause_makes_no_step_and_leaves_nothing_of_the_old_audio() {
        let directory = tempfile::tempdir().unwrap();
        let song = level_song(directory.path());
        // What moves the audio, and the first sample of a play after it.
        type Move = fn(&Deck, &PlayerHandle, &Path);
        let moves: [(Move, Option<f32>); 4] = [
            (
                |deck, _, _| deck.seek(Duration::from_secs(1), SeekMode::Exact),
                Some(0.5 / 240.0),
            ),
            (
                |deck, player, _| {
                    player.stop();
                    deck.rewind_song(1);
                },
                Some(0.5),
            ),
            (
                |deck, _, song| {
                    deck.load(song);
                },
                Some(0.5),
            ),
            (
                |deck, player, _| {
                    player.stop();
                    deck.unload();
                },
                None,
            ),
        ];
        for (moves_audio, first_sample) in moves {
            // In the block of the pause or after it, and with the new audio ready by then or not.
            for (is_after_the_ramp, is_ready) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let (deck, player, mut graph) = loaded(&song);
                player.play();
                let mut samples = left_of(&mut graph, 2);
                let switches = switches_of(&player);

                player.pause();
                if is_after_the_ramp {
                    samples.extend(left_of(&mut graph, 1));
                }
                moves_audio(&deck, &player, &song);
                if is_ready {
                    // Long enough for the deck to wait for the next block to switch.
                    std::thread::sleep(Duration::from_millis(20));
                }
                let deadline = Instant::now() + Duration::from_secs(10);
                while switches_of(&player) == switches {
                    samples.extend(left_of(&mut graph, 1));
                    assert!(Instant::now() < deadline, "the audio did not move");
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_no_step(&samples);
                assert_eq!(samples[2 * BLOCK_FRAMES + PAUSE_FRAMES], 0.0);
                assert_eq!(*samples.last().unwrap(), 0.0);

                if let Some(first_sample) = first_sample {
                    player.play();
                    render_until_sound(&mut graph);
                    assert_eq!(graph.output()[0][0], first_sample);
                }
                assert_eq!((player.ended(), player.underruns()), (0, 0));
            }
        }
    }

    fn switches_of(player: &PlayerHandle) -> u64 {
        let output = player.state.deck.take().unwrap();
        let switches = output.switches();
        player.state.deck.store(Some(output));
        switches
    }

    #[test]
    fn the_soft_start_leaves_a_fader_that_moves_alone() {
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player, mut graph) = loaded(&level_song(directory.path()));
        player.play();
        graph.render();
        player.pause();
        graph.render();

        player.play();
        player.set_volume(0.5);
        let samples = left_of(&mut graph, 3);

        assert_close(&samples, |index| {
            let volume = (1.0 - 0.5 * (index + 1) as f32 / 480.0).max(0.5);
            0.5 * volume * soft_start_gain(index)
        });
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
