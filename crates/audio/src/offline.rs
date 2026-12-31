//! Offline render: renders a graph to a buffer or a file with no clock, no device and no render
//! thread, as fast as the CPU allows. It calls the same `Timeline::render` the render thread does,
//! so every node runs the code it runs live.
//!
//! The output is the same bits on every run, as long as nothing outside the graph feeds it. A
//! graph with a player node is only repeatable while the deck's read-ahead keeps up with the
//! render: `PlayerHandle::underruns` counts the blocks where it did not.
//!
//! The render thread's floating-point mode is the process default. If flush-to-zero or
//! denormals-are-zero is ever set on the render thread, offline render has to set the same mode,
//! or the two stop giving the same bits.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::Duration;

use assert_no_alloc::assert_no_alloc;

use crate::graph::Graph;
use crate::scheduler::{Timeline, timeline};
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE};

/// Changes to make while a graph renders, each at a time counted from the start of the render.
/// A change runs on the calling thread between two blocks, as a control thread setting a
/// parameter while the engine runs: the graph picks it up at the first block that starts at or
/// after its time. Changes in the same block run in the order they were added.
#[derive(Default)]
pub struct Script<'a> {
    changes: Vec<(Duration, Box<dyn FnOnce() + 'a>)>,
}

impl<'a> Script<'a> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn at(mut self, time: Duration, change: impl FnOnce() + 'a) -> Self {
        self.changes.push((time, Box::new(change)));
        self
    }
}

/// A change that no block would pick up: its time is after the start of the last block.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("a change at {time:?} falls after the start of the last block of a render of {duration:?}")]
pub struct ChangeAfterEnd {
    pub time: Duration,
    pub duration: Duration,
}

/// The bytes of a RIFF chunk that come before the samples: the `WAVE` tag and the headers of the
/// `fmt `, `fact` and `data` chunks, with the 18 bytes of `fmt ` and the 4 of `fact`.
const RIFF_BYTES_BEFORE_DATA: usize = 50;
const BYTES_PER_FRAME: usize = CHANNELS * size_of::<f32>();

/// What a render produced: planar stereo at the engine's sample rate.
pub struct Rendered {
    channels: [Vec<f32>; CHANNELS],
}

impl Rendered {
    pub fn frames(&self) -> usize {
        self.channels[0].len()
    }

    pub fn channel(&self, channel: usize) -> &[f32] {
        &self.channels[channel]
    }

    /// Writes a 32-bit float WAV file, which holds the samples as they are.
    pub fn write_wav(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let data_bytes = self.frames() * BYTES_PER_FRAME;
        let riff_bytes = u32::try_from(RIFF_BYTES_BEFORE_DATA + data_bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too long for a WAV file"))?;
        let mut file = BufWriter::new(File::create(path)?);
        file.write_all(b"RIFF")?;
        file.write_all(&riff_bytes.to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        file.write_all(&18_u32.to_le_bytes())?;
        file.write_all(&3_u16.to_le_bytes())?;
        file.write_all(&(CHANNELS as u16).to_le_bytes())?;
        file.write_all(&SAMPLE_RATE.to_le_bytes())?;
        file.write_all(&(SAMPLE_RATE * BYTES_PER_FRAME as u32).to_le_bytes())?;
        file.write_all(&(BYTES_PER_FRAME as u16).to_le_bytes())?;
        file.write_all(&32_u16.to_le_bytes())?;
        file.write_all(&0_u16.to_le_bytes())?;
        file.write_all(b"fact")?;
        file.write_all(&4_u32.to_le_bytes())?;
        file.write_all(&(self.frames() as u32).to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&(data_bytes as u32).to_le_bytes())?;
        for frame in 0..self.frames() {
            for channel in &self.channels {
                file.write_all(&channel[frame].to_le_bytes())?;
            }
        }
        file.flush()
    }
}

/// Renders `duration` of `graph` on the calling thread, making the changes of `script` on the
/// way. Every block is rendered in full, and the last one is cut where the duration ends. The
/// graph keeps its state, so a second render starts at the next block boundary: what was cut off
/// the last block is not in either render. Its script counts from there. A change after the
/// start of the last block fails the call before anything renders.
pub fn render(
    graph: &mut Graph,
    duration: Duration,
    script: Script<'_>,
) -> Result<Rendered, ChangeAfterEnd> {
    let (_scheduler, mut timeline) = timeline(&XrunCounters::default());
    render_on_timeline(graph, &mut timeline, duration, script)
}

/// Like `render`, with the events that the scheduler of `timeline` has for the graph. The timeline
/// goes on where it is, and a later render goes on where this one leaves it.
pub fn render_on_timeline(
    graph: &mut Graph,
    timeline: &mut Timeline,
    duration: Duration,
    script: Script<'_>,
) -> Result<Rendered, ChangeAfterEnd> {
    let frames = frame_at(duration);
    let blocks = frames.div_ceil(BLOCK_FRAMES);
    let mut changes = Vec::with_capacity(script.changes.len());
    for (time, change) in script.changes {
        let block = frame_at(time).div_ceil(BLOCK_FRAMES);
        if block >= blocks {
            return Err(ChangeAfterEnd { time, duration });
        }
        changes.push((block, change));
    }
    changes.sort_by_key(|(block, _)| *block);
    let mut changes = changes.into_iter().peekable();

    let mut rendered = Rendered {
        channels: std::array::from_fn(|_| Vec::with_capacity(blocks * BLOCK_FRAMES)),
    };
    for block in 0..blocks {
        while let Some((_, change)) = changes.next_if(|(at_block, _)| *at_block <= block) {
            change();
        }
        assert_no_alloc(|| timeline.render(graph));
        for (channel, samples) in rendered.channels.iter_mut().zip(graph.output()) {
            channel.extend_from_slice(samples);
        }
    }
    for channel in &mut rendered.channels {
        channel.truncate(frames);
    }
    Ok(rendered)
}

/// The frame nearest to `time`.
fn frame_at(time: Duration) -> usize {
    ((time.as_nanos() * u128::from(SAMPLE_RATE) + 500_000_000) / 1_000_000_000) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{GraphBuilder, Node};
    use crate::parameter::parameter;
    use crate::player::PlayerHandle;
    use crate::test_decks::{new_deck, render_until_loaded};
    use crate::test_nodes::{Constant, Gain, RampedGain, Sine};
    use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE};
    use std::cell::{Cell, RefCell};

    /// The time of `frame`, which `render` turns back into the same frame.
    fn at_frame(frame: usize) -> Duration {
        Duration::from_nanos((frame as u64 * 1_000_000_000).div_ceil(u64::from(SAMPLE_RATE)))
    }

    /// Right is the opposite of left, so a swapped or mixed up channel shows.
    struct Opposite;

    impl Node for Opposite {
        fn process(&mut self, inputs: &[Block], output: &mut Block) {
            let left = inputs[0][0];
            output[0] = left;
            output[1] = left.map(|sample| -sample);
        }
    }

    fn sine_graph() -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Sine {
            frequency: 997.0,
            frame: 0,
        });
        let half = builder.add(Gain(0.5));
        let output_node = builder.add(Opposite);
        builder.connect(source, half);
        builder.connect(half, output_node);
        builder.compile(output_node).unwrap()
    }

    /// A full-scale constant through a gain that starts at `initial`.
    fn gain_graph(initial: f32) -> (crate::parameter::ParameterHandle, Graph) {
        let (handle, gain) = parameter(initial);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(1.0));
        let output_node = builder.add(RampedGain(gain));
        builder.connect(source, output_node);
        (handle, builder.compile(output_node).unwrap())
    }

    /// What `blocks` blocks of `graph` give when rendered one by one with `Graph::render`.
    fn by_hand(graph: &mut Graph, blocks: usize) -> [Vec<f32>; CHANNELS] {
        let mut channels = [Vec::new(), Vec::new()];
        for _ in 0..blocks {
            graph.render();
            for (channel, samples) in channels.iter_mut().zip(graph.output()) {
                channel.extend_from_slice(samples);
            }
        }
        channels
    }

    fn bits(samples: &[f32]) -> Vec<u32> {
        samples.iter().map(|sample| sample.to_bits()).collect()
    }

    #[test]
    fn a_graph_renders_into_the_buffer_as_it_does_block_by_block() {
        let expected = by_hand(&mut sine_graph(), 4);

        let rendered =
            render(&mut sine_graph(), at_frame(4 * BLOCK_FRAMES), Script::new()).unwrap();

        assert_eq!(rendered.frames(), 4 * BLOCK_FRAMES);
        for (channel, samples) in expected.iter().enumerate() {
            assert_eq!(bits(rendered.channel(channel)), bits(samples));
        }
        assert_ne!(rendered.channel(0), rendered.channel(1));
    }

    #[test]
    fn the_buffer_ends_at_the_duration_even_inside_a_block() {
        let expected = by_hand(&mut sine_graph(), 2);

        let rendered = render(&mut sine_graph(), at_frame(480), Script::new()).unwrap();

        assert_eq!(rendered.frames(), 480);
        assert_eq!(rendered.channel(0), &expected[0][..480]);
        assert_eq!(rendered.channel(1), &expected[1][..480]);
    }

    #[test]
    fn a_duration_renders_to_the_nearest_frame() {
        let rendered = render(
            &mut sine_graph(),
            at_frame(480) - Duration::from_nanos(5_000),
            Script::new(),
        )
        .unwrap();

        assert_eq!(rendered.frames(), 480);
    }

    #[test]
    fn a_zero_duration_renders_nothing() {
        let mut graph = sine_graph();

        let rendered = render(&mut graph, Duration::ZERO, Script::new()).unwrap();

        assert_eq!(rendered.frames(), 0);
        assert_eq!(by_hand(&mut graph, 1), by_hand(&mut sine_graph(), 1));
    }

    #[test]
    fn a_graph_goes_on_from_where_the_last_render_left_it() {
        let mut graph = sine_graph();

        let first = render(&mut graph, at_frame(2 * BLOCK_FRAMES), Script::new()).unwrap();
        let second = render(&mut graph, at_frame(2 * BLOCK_FRAMES), Script::new()).unwrap();

        let expected = by_hand(&mut sine_graph(), 4);
        assert_eq!([first.channel(0), second.channel(0)].concat(), expected[0]);
    }

    #[test]
    fn a_second_render_starts_at_the_next_block_boundary_and_not_where_the_first_ended() {
        let mut graph = sine_graph();

        let first = render(&mut graph, at_frame(480), Script::new()).unwrap();
        let second = render(&mut graph, at_frame(480), Script::new()).unwrap();

        let expected = by_hand(&mut sine_graph(), 4);
        assert_eq!(first.channel(0), &expected[0][..480]);
        assert_eq!(second.channel(0), &expected[0][512..992]);
    }

    #[test]
    fn a_change_takes_effect_at_the_first_block_that_starts_at_or_after_its_time() {
        for (change_frame, first_frame_heard) in [
            (0, 0),
            (1, BLOCK_FRAMES),
            (BLOCK_FRAMES - 1, BLOCK_FRAMES),
            (BLOCK_FRAMES, BLOCK_FRAMES),
            (BLOCK_FRAMES + 1, 2 * BLOCK_FRAMES),
            (2 * BLOCK_FRAMES, 2 * BLOCK_FRAMES),
        ] {
            let (handle, mut graph) = gain_graph(0.0);

            let rendered = render(
                &mut graph,
                at_frame(4 * BLOCK_FRAMES),
                Script::new().at(at_frame(change_frame), || handle.set(1.0)),
            )
            .unwrap();

            assert_eq!(
                rendered.channel(0).iter().position(|&sample| sample > 0.0),
                Some(first_frame_heard),
                "change at frame {change_frame}"
            );
        }
    }

    #[test]
    fn changes_run_in_time_order_and_in_the_order_given_within_a_block() {
        let log = RefCell::new(Vec::new());
        let script = Script::new()
            .at(at_frame(2 * BLOCK_FRAMES), || {
                log.borrow_mut().push("third")
            })
            .at(at_frame(BLOCK_FRAMES), || log.borrow_mut().push("first"))
            .at(at_frame(BLOCK_FRAMES + 1), || {
                log.borrow_mut().push("fourth")
            })
            .at(at_frame(2 * BLOCK_FRAMES), || {
                log.borrow_mut().push("fifth")
            });

        render(&mut sine_graph(), at_frame(4 * BLOCK_FRAMES), script).unwrap();

        assert_eq!(*log.borrow(), ["first", "third", "fourth", "fifth"]);
    }

    #[test]
    fn a_change_after_the_last_block_is_an_error_and_nothing_renders() {
        for (duration, time) in [
            (2 * BLOCK_FRAMES, 2 * BLOCK_FRAMES),
            (2 * BLOCK_FRAMES, 3 * BLOCK_FRAMES),
            (480, 300),
            (0, 0),
        ] {
            let mut graph = sine_graph();
            let ran = Cell::new(false);

            let result = render(
                &mut graph,
                at_frame(duration),
                Script::new()
                    .at(at_frame(0), || ran.set(true))
                    .at(at_frame(time), || ran.set(true)),
            );

            assert_eq!(
                result.err(),
                Some(ChangeAfterEnd {
                    time: at_frame(time),
                    duration: at_frame(duration)
                })
            );
            assert!(!ran.get());
            assert_eq!(by_hand(&mut graph, 1), by_hand(&mut sine_graph(), 1));
        }
    }

    #[test]
    fn the_error_names_the_change_and_the_duration() {
        let error = ChangeAfterEnd {
            time: Duration::from_millis(1_500),
            duration: Duration::from_secs(1),
        };

        assert_eq!(
            error.to_string(),
            "a change at 1.5s falls after the start of the last block of a render of 1s"
        );
    }

    fn wav_bytes(rendered: &Rendered) -> Vec<u8> {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rendered.wav");
        rendered.write_wav(&path).unwrap();
        std::fs::read(path).unwrap()
    }

    fn u16_at(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
    }

    fn u32_at(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn a_wav_file_has_a_float_header_that_matches_its_size() {
        let rendered = render(&mut sine_graph(), at_frame(1_000), Script::new()).unwrap();

        let bytes = wav_bytes(&rendered);

        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32_at(&bytes, 4) as usize, bytes.len() - 8);
        assert_eq!(&bytes[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(&bytes, 16), 18);
        assert_eq!(u16_at(&bytes, 20), 3, "IEEE float");
        assert_eq!(u16_at(&bytes, 22), 2, "channels");
        assert_eq!(u32_at(&bytes, 24), SAMPLE_RATE);
        assert_eq!(u32_at(&bytes, 28), SAMPLE_RATE * 8, "bytes per second");
        assert_eq!(u16_at(&bytes, 32), 8, "bytes per frame");
        assert_eq!(u16_at(&bytes, 34), 32, "bits per sample");
        assert_eq!(u16_at(&bytes, 36), 0, "no extension");
        assert_eq!(&bytes[38..42], b"fact");
        assert_eq!(u32_at(&bytes, 42), 4);
        assert_eq!(u32_at(&bytes, 46), 1_000);
        assert_eq!(&bytes[50..54], b"data");
        assert_eq!(u32_at(&bytes, 54), 8_000);
        assert_eq!(bytes.len(), 58 + 8_000);
    }

    #[test]
    fn a_wav_file_holds_the_samples_interleaved() {
        let rendered = render(&mut sine_graph(), at_frame(1_000), Script::new()).unwrap();

        let bytes = wav_bytes(&rendered);

        for frame in [0, 1, 500, 999] {
            let offset = 58 + 8 * frame;
            assert_eq!(u32_at(&bytes, offset), rendered.channel(0)[frame].to_bits());
            assert_eq!(
                u32_at(&bytes, offset + 4),
                rendered.channel(1)[frame].to_bits()
            );
        }
    }

    #[test]
    fn a_wav_file_decodes_to_the_samples_that_were_rendered() {
        let rendered = render(&mut sine_graph(), at_frame(2_400), Script::new()).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rendered.wav");
        rendered.write_wav(&path).unwrap();
        let (deck, output) = new_deck();
        let player = PlayerHandle::new(output);
        let mut builder = GraphBuilder::new();
        let node = builder.add(player.node());
        let mut graph = builder.compile(node).unwrap();
        deck.load(&path);
        render_until_loaded(&deck, &mut graph);
        player.play();

        let decoded = render(&mut graph, at_frame(2_400), Script::new()).unwrap();

        assert_eq!(player.underruns(), 0);
        for channel in 0..CHANNELS {
            assert_eq!(
                bits(decoded.channel(channel)),
                bits(rendered.channel(channel))
            );
        }
    }

    #[test]
    fn a_wav_file_that_cannot_be_created_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let rendered = render(&mut sine_graph(), at_frame(480), Script::new()).unwrap();

        let result = rendered.write_wav(directory.path().join("missing").join("rendered.wav"));

        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
