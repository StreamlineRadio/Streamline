//! The delay of what an output device plays, to line up speakers in one room.

use std::sync::Arc;
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;

use crate::delay::{Line, frames_in};
use crate::graph::Node;
use crate::live_key::LiveKey;
use crate::{Block, SAMPLE_RATE, SILENCE};

pub const LONGEST_DELAY: Duration = Duration::from_millis(500);

const LONGEST_FRAMES: usize = (LONGEST_DELAY.as_millis() * SAMPLE_RATE as u128 / 1000) as usize;

/// The control side. Setting it never locks. It outlives the graphs, and has all the memory that the
/// longest delay takes. Put its node in one graph after the other, without a graph in between that
/// doesn't have it.
///
/// A change fades over in 10 ms, and one that comes during that fade waits for its end. A longer
/// delay also waits until that much sound went in. Until then the delay before it goes on.
pub struct OutputDelayHandle {
    shared: Arc<Shared>,
}

struct Shared {
    asked: AtomicCell<Asked>,
    /// What the last block ended on, when that was no fade.
    reached: LiveKey<Asked>,
    /// The node takes it for the length of a block, and the one in the next graph goes on with it.
    line: AtomicCell<Option<Box<Line>>>,
}

/// A delay with its own number, so that the same one again is another one.
#[derive(Clone, Copy, PartialEq)]
#[repr(align(8))]
struct Asked {
    number: u32,
    frames: u32,
}

impl OutputDelayHandle {
    /// Starts with this delay, and with silence for as long.
    pub fn new(delay: Duration) -> Self {
        let frames = frames_in(delay.min(LONGEST_DELAY));
        Self {
            shared: Arc::new(Shared {
                asked: AtomicCell::new(Asked {
                    number: 1,
                    frames: frames as u32,
                }),
                reached: LiveKey::new(Asked {
                    number: 0,
                    frames: 0,
                }),
                line: AtomicCell::new(Some(Box::new(Line::new(LONGEST_FRAMES, frames)))),
            }),
        }
    }

    /// Anything over `LONGEST_DELAY` is that.
    pub fn set(&self, delay: Duration) {
        let frames = frames_in(delay.min(LONGEST_DELAY)) as u32;
        let asked = self.shared.asked.load();
        if asked.frames != frames {
            self.shared.asked.store(Asked {
                number: asked.number.wrapping_add(1),
                frames,
            });
        }
    }

    /// Whether the node passes on every block as it is, so that the next graph can go without it.
    pub fn is_over(&self) -> bool {
        let asked = self.shared.asked.load();
        asked.frames == 0 && self.shared.reached.get() == asked
    }

    pub fn node(&self) -> OutputDelay {
        OutputDelay {
            shared: Arc::clone(&self.shared),
        }
    }
}

/// The render side of an output delay.
pub struct OutputDelay {
    shared: Arc<Shared>,
}

impl Node for OutputDelay {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let Some(mut line) = self.shared.line.take() else {
            *output = SILENCE;
            return;
        };
        let asked = self.shared.asked.load();
        let frames = asked.frames as usize;
        if line.reaches(frames) {
            line.go_to(frames);
        }
        let [left, right] = &inputs[0];
        let [output_left, output_right] = output;
        let outputs = output_left.iter_mut().zip(output_right);
        for ((left, right), (output_left, output_right)) in left.iter().zip(right).zip(outputs) {
            [*output_left, *output_right] = line.next_frame([*left, *right], 0.0);
        }
        if line.is_at(frames) {
            self.shared.reached.set(asked);
        }
        self.shared.line.store(Some(line));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, GraphBuilder};
    use crate::scheduler::{Timeline, timeline};
    use crate::test_nodes::{Noise, Signal, render_frames, sine_sample};
    use crate::xruns::XrunCounters;
    use crate::{BLOCK_FRAMES, CHANNELS};

    type Frame = [f32; CHANNELS];

    fn new_timeline() -> Timeline {
        timeline(&XrunCounters::default()).1
    }

    fn ms(delay: u64) -> Duration {
        Duration::from_millis(delay)
    }

    fn graph_from(
        delay: &OutputDelayHandle,
        first_frame: usize,
        samples: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Signal {
            samples,
            frame: first_frame,
        });
        let output_node = builder.add(delay.node());
        builder.connect(source, output_node);
        builder.compile(output_node).unwrap()
    }

    fn noise(blocks: usize) -> Arc<[Frame]> {
        let mut noise = Noise(1);
        (0..blocks * BLOCK_FRAMES)
            .map(|_| [noise.next(), noise.next()])
            .collect()
    }

    fn bits(frames: &[Frame]) -> Vec<u32> {
        let samples = frames.as_flattened().iter();
        samples.map(|sample| sample.to_bits()).collect()
    }

    const TONE: f64 = 97.0;

    fn tone(frame: usize) -> Frame {
        [sine_sample(TONE, frame as u64); 2]
    }

    /// The slope of the tone, and that of a fade of 10 ms between its two ends.
    const STEEPEST: f32 = (std::f64::consts::TAU * TONE / 48_000.0 + 2.0 / 480.0) as f32 * 1.01;

    #[track_caller]
    fn assert_no_step(frames: &[Frame], what: &str) {
        for (frame, pair) in frames.windows(2).enumerate() {
            let step = (pair[1][0] - pair[0][0]).abs();
            assert!(step <= STEEPEST, "{what}, frame {frame}: {step}");
        }
    }

    #[test]
    fn the_sound_comes_out_to_the_bit_and_exactly_the_delay_later() {
        for (delay, late) in [(0, 0), (1, 48), (9, 432), (333, 15_984), (500, 24_000)] {
            let samples = noise(200);
            let source = Arc::clone(&samples);
            let handle = OutputDelayHandle::new(ms(delay));

            let mut graph = graph_from(&handle, 0, move |frame| source[frame]);
            let frames = render_frames(&mut graph, &mut new_timeline(), 200);

            assert!(frames[..late] == vec![[0.0; 2]; late], "{delay} ms");
            let heard = bits(&samples[..samples.len() - late]);
            assert!(bits(&frames[late..]) == heard, "{delay} ms");
        }
    }

    #[test]
    fn another_delay_makes_no_step_and_is_exact_after_the_fade() {
        for (from, to) in [(0, 9), (9, 0), (0, 500), (500, 0), (20, 21), (300, 120)] {
            let what = format!("{from} to {to} ms");
            let delay = OutputDelayHandle::new(ms(from));
            let mut graph = graph_from(&delay, 0, tone);
            let mut timeline = new_timeline();
            let mut frames = render_frames(&mut graph, &mut timeline, 200);
            let changed_at = frames.len();

            delay.set(ms(to));
            frames.extend(render_frames(&mut graph, &mut timeline, 10));

            assert_no_step(&frames[from as usize * 48 + 1..], &what);
            for (frame, heard) in frames.iter().enumerate().skip(changed_at + 480) {
                assert_eq!(*heard, tone(frame - to as usize * 48), "{what}, {frame}");
            }
        }
    }

    #[test]
    fn a_longer_delay_waits_until_there_is_enough_sound_for_it_and_leaves_no_gap() {
        let delay = OutputDelayHandle::new(Duration::ZERO);
        delay.set(ms(200));

        let mut graph = graph_from(&delay, 0, tone);
        let frames = render_frames(&mut graph, &mut new_timeline(), 60);

        // The first block that starts with 200 ms of sound behind it.
        let goes_over_at = 9_600_usize.next_multiple_of(BLOCK_FRAMES);
        for (frame, heard) in frames.iter().enumerate() {
            if frame < goes_over_at {
                assert_eq!(*heard, tone(frame), "{frame}");
            } else if frame >= goes_over_at + 480 {
                assert_eq!(*heard, tone(frame - 9_600), "{frame}");
            }
        }
        assert_no_step(&frames, "0 to 200 ms");
    }

    #[test]
    fn a_slider_that_moves_in_every_block_makes_no_step_and_ends_on_its_last_place() {
        let delay = OutputDelayHandle::new(Duration::ZERO);
        let mut graph = graph_from(&delay, 0, tone);
        let mut timeline = new_timeline();
        let mut frames = Vec::new();
        for step in 0..500 {
            // Up and down again, and it ends at 37 ms.
            delay.set(ms(if step < 250 { step } else { 536 - step }));
            frames.extend(render_frames(&mut graph, &mut timeline, 1));
        }
        frames.extend(render_frames(&mut graph, &mut timeline, 5));

        assert_no_step(&frames, "a slider");
        let last_frame = frames.len() - 1;
        assert_eq!(frames[last_frame], tone(last_frame - 37 * 48));
    }

    #[test]
    fn a_new_graph_changes_no_bit_also_in_the_middle_of_a_change() {
        let render = |replaced_at: Option<usize>| {
            let samples = noise(60);
            let delay = OutputDelayHandle::new(ms(20));
            let graph_at = |block: usize| {
                let samples = Arc::clone(&samples);
                graph_from(&delay, block * BLOCK_FRAMES, move |frame| samples[frame])
            };
            let mut graph = graph_at(0);
            let mut timeline = new_timeline();
            let mut frames = Vec::new();
            for block in 0..60 {
                if block == 30 {
                    delay.set(ms(90));
                }
                if replaced_at == Some(block) {
                    graph = graph_at(block);
                }
                frames.extend(render_frames(&mut graph, &mut timeline, 1));
            }
            bits(&frames)
        };

        let expected = render(None);
        for replaced_at in 1..60 {
            assert!(render(Some(replaced_at)) == expected, "block {replaced_at}");
        }
    }

    #[test]
    fn it_is_over_once_it_passes_on_every_block_as_it_is() {
        let delay = OutputDelayHandle::new(ms(5));
        let mut graph = graph_from(&delay, 0, tone);
        let mut timeline = new_timeline();
        let mut play = |blocks| {
            render_frames(&mut graph, &mut timeline, blocks);
        };
        play(5);
        assert!(!delay.is_over());

        delay.set(Duration::ZERO);
        assert!(!delay.is_over());
        play(1);
        assert!(!delay.is_over(), "it still fades");
        play(1);
        assert!(delay.is_over());

        // Nothing has played yet of the one that was asked for in between.
        delay.set(ms(5));
        delay.set(Duration::ZERO);
        assert!(!delay.is_over());
        play(1);
        assert!(delay.is_over());
    }

    #[test]
    fn a_delay_over_the_longest_one_is_that() {
        let delay = OutputDelayHandle::new(Duration::MAX);
        assert_eq!(delay.shared.asked.load().frames, 24_000);

        delay.set(Duration::ZERO);
        delay.set(ms(501));
        assert_eq!(delay.shared.asked.load().frames, 24_000);
    }
}
