//! What an encoder gets when it listens to something else than the master.
//!
//! Only the master and the monitor have a limiter, so this has one of its own for the rest. That is as
//! late as the one of the master. An encoder that goes from the master to its own input, or back,
//! hears both at the same time during the crossfade of 10 ms, and so what is on both stays as loud.

use std::slice;
use std::sync::Arc;

use crossbeam_utils::atomic::AtomicCell;

use crate::graph::Node;
use crate::limiter::Limiter;
use crate::parameter::Ramp;
use crate::{Block, SILENCE};

/// The input for the output of the master.
pub const MASTER: usize = 0;
/// The input for what the encoder listens to in place of that.
pub const OWN: usize = 1;

const ONLY_MASTER: f32 = 0.0;
const ONLY_OWN: f32 = 1.0;

/// The control side. It outlives the graphs: a graph built later takes its own node from it, which goes
/// on where the one before it stopped. An encoder that only hears the master needs none.
pub struct EncoderInputHandle(SharedSound);

/// The node takes it for the length of a block and puts it back, as with the limiter of the master.
type SharedSound = Arc<AtomicCell<Option<Box<Sound>>>>;

impl EncoderInputHandle {
    /// For an encoder that hears the master now. It fades over in the first graph.
    pub fn from_master() -> Self {
        Self::new(ONLY_MASTER)
    }

    /// For an encoder that starts with its own input.
    pub fn from_start() -> Self {
        Self::new(ONLY_OWN)
    }

    fn new(own_part: f32) -> Self {
        Self(Arc::new(AtomicCell::new(Some(Box::new(Sound {
            limiter: Limiter::new(),
            limited: SILENCE,
            has_limited: own_part == ONLY_OWN,
            own_part: Ramp::at(own_part),
        })))))
    }

    /// A node that goes to the own input of the encoder, or stays there. Put it in one graph at a time,
    /// once.
    pub fn to_own(&self) -> EncoderInput {
        self.to(ONLY_OWN)
    }

    /// A node that goes back to the master.
    pub fn to_master(&self) -> EncoderInput {
        self.to(ONLY_MASTER)
    }

    fn to(&self, own_part: f32) -> EncoderInput {
        EncoderInput {
            sound: Arc::clone(&self.0),
            own_part,
        }
    }
}

struct Sound {
    limiter: Limiter,
    limited: Block,
    /// The limiter gives nothing yet at the start of its first block, so the crossfade starts after it.
    has_limited: bool,
    own_part: Ramp,
}

/// It has the inputs `MASTER` and `OWN`.
pub struct EncoderInput {
    sound: SharedSound,
    own_part: f32,
}

impl Node for EncoderInput {
    fn input_count(&self) -> usize {
        2
    }

    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        *output = inputs[MASTER];
        let Some(mut sound) = self.sound.take() else {
            return;
        };
        sound.add_own(&inputs[OWN], self.own_part, output);
        self.sound.store(Some(sound));
    }
}

impl Sound {
    /// Turns the block of the master into what the encoder gets.
    fn add_own(&mut self, own: &Block, own_part: f32, block: &mut Block) {
        self.limiter
            .process(slice::from_ref(own), &mut self.limited);
        if !self.has_limited {
            self.has_limited = true;
            return;
        }
        self.own_part.turn_to(own_part);
        if self.own_part.is_over() {
            if own_part == ONLY_OWN {
                *block = self.limited;
            }
            return;
        }
        let own_parts = self.own_part.next_block();
        for (channel, limited) in block.iter_mut().zip(&self.limited) {
            for ((sample, limited), own_part) in channel.iter_mut().zip(limited).zip(&own_parts) {
                *sample = *sample * (1.0 - own_part) + limited * own_part;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BLOCK_FRAMES;
    use crate::graph::{Graph, GraphBuilder};
    use crate::limiter::LOOKAHEAD_FRAMES;
    use crate::master::{MasterHandle, add_master_bus};
    use crate::parameter::RAMP_FRAMES;
    use crate::tap::{TapHandle, TapReader, tap_ring};
    use crate::test_nodes::{CEILING_WITH_ROUNDING, Constant, Gain, Sine, peak, sine_sample};

    const RAMP: usize = RAMP_FRAMES as usize;
    const FREQUENCY: f64 = 997.0;

    /// An encoder on a tap. The master and its own input each play a sine, at these gains.
    struct Studio {
        master: MasterHandle,
        gains: [f32; 2],
        tap: TapHandle,
        reader: TapReader,
        block: usize,
    }

    impl Studio {
        fn new(gains: [f32; 2]) -> Self {
            let (tap, reader) = tap_ring(64);
            Self {
                master: MasterHandle::default(),
                gains,
                tap,
                reader,
                block: 0,
            }
        }

        /// The left channel of what the encoder gets of `blocks` blocks in a graph of its own.
        fn hear(&mut self, input: EncoderInput, blocks: usize) -> Vec<f32> {
            let mut graph = self.graph(input);
            for _ in 0..blocks {
                graph.render();
            }
            self.block += blocks;
            let heard = std::iter::from_fn(|| self.reader.pop());
            heard
                .flat_map(|[left, right]| {
                    assert_eq!(left, right);
                    left
                })
                .collect()
        }

        fn graph(&self, input: EncoderInput) -> Graph {
            let mut builder = GraphBuilder::new();
            let bus = add_master_bus(&mut builder, &self.master);
            let sine = builder.add(Sine {
                frequency: FREQUENCY,
                frame: (self.block * BLOCK_FRAMES) as u64,
            });
            let input = builder.add(input);
            builder.connect_to_input(bus.output, input, MASTER);
            for (target, gain) in [(bus.input, self.gains[0]), (input, self.gains[1])] {
                let gain = builder.add(Gain(gain));
                builder.connect(sine, gain);
                let port = if target == input { OWN } else { 0 };
                builder.connect_to_input(gain, target, port);
            }
            builder.tap(input, &self.tap);
            builder.compile(bus.output).unwrap()
        }
    }

    /// The sine as it comes out of a limiter that it isn't too loud for.
    fn sine(frame: usize) -> f32 {
        let frame = frame.checked_sub(LOOKAHEAD_FRAMES);
        frame.map_or(0.0, |frame| sine_sample(FREQUENCY, frame as u64))
    }

    #[test]
    fn an_encoder_goes_to_its_own_input_and_back_in_a_straight_line_without_a_gap() {
        let [on_master, own] = [0.25, 0.75];
        let mut studio = Studio::new([on_master, own]);
        let input = EncoderInputHandle::from_master();

        let mut heard = studio.hear(input.to_own(), 1);
        // The fade goes on in the next graph.
        heard.extend(studio.hear(input.to_own(), 1));
        heard.extend(studio.hear(input.to_own(), 3));
        heard.extend(studio.hear(input.to_master(), 1));
        heard.extend(studio.hear(input.to_master(), 3));

        for (frame, sample) in heard.into_iter().enumerate() {
            let there = (frame + 1).saturating_sub(BLOCK_FRAMES) as f32 / RAMP as f32;
            let back = (frame + 1).saturating_sub(5 * BLOCK_FRAMES) as f32 / RAMP as f32;
            let own_part = there.min(1.0) - back.min(1.0);
            let expected = sine(frame) * (on_master + (own - on_master) * own_part);
            assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
        }
    }

    #[test]
    fn an_encoder_that_turns_around_in_the_middle_of_a_fade_makes_no_step() {
        let mut studio = Studio::new([0.0, 0.75]);
        let input = EncoderInputHandle::from_master();
        studio.hear(input.to_own(), 1);

        let mut heard = studio.hear(input.to_own(), 1);
        heard.extend(studio.hear(input.to_master(), 3));

        for (index, sample) in heard.into_iter().enumerate() {
            let frame = index + BLOCK_FRAMES;
            let turned_at = BLOCK_FRAMES as f32 / RAMP as f32;
            let own_part = match index {
                0..BLOCK_FRAMES => (index + 1) as f32 / RAMP as f32,
                _ => {
                    let progress = (index + 1 - BLOCK_FRAMES) as f32 / RAMP as f32;
                    turned_at * (1.0 - progress.min(1.0))
                }
            };
            let expected = sine(frame) * 0.75 * own_part;
            assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
        }
    }

    #[test]
    fn what_is_on_both_stays_as_loud_all_the_time() {
        let mut studio = Studio::new([0.5, 0.5]);
        let input = EncoderInputHandle::from_master();

        let mut heard = studio.hear(input.to_own(), 5);
        heard.extend(studio.hear(input.to_master(), 5));

        for (frame, sample) in heard.into_iter().enumerate() {
            let expected = 0.5 * sine(frame);
            assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
        }
    }

    #[test]
    fn an_encoder_can_start_with_its_own_input() {
        let mut studio = Studio::new([0.25, 0.75]);

        let heard = studio.hear(EncoderInputHandle::from_start().to_own(), 4);

        for (frame, sample) in heard.into_iter().enumerate() {
            assert_eq!(sample, 0.75 * sine(frame), "frame {frame}");
        }
    }

    #[test]
    fn an_own_input_that_is_too_loud_is_held_below_the_ceiling_also_during_a_fade() {
        let mut studio = Studio::new([3.0, 4.0]);
        let input = EncoderInputHandle::from_master();

        let mut heard = studio.hear(input.to_own(), 20);
        heard.extend(studio.hear(input.to_master(), 20));

        let loudest = heard.into_iter().map(f32::abs).fold(0.0, f32::max);
        assert!(loudest <= CEILING_WITH_ROUNDING * 1.000_001, "{loudest}");
        assert!(loudest > 0.8, "{loudest}");
    }

    #[test]
    fn a_node_that_finds_its_sound_taken_plays_the_master() {
        let input = EncoderInputHandle::from_start();
        let mut node = input.to_own();
        let taken = input.0.take();
        assert!(taken.is_some());
        let mut output = SILENCE;
        let mut master = SILENCE;
        Constant(0.5).process(&[], &mut master);

        node.process(&[master, SILENCE], &mut output);

        assert_eq!(peak(&output), 0.5);
    }
}
