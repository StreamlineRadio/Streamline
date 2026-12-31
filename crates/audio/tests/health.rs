//! A node that renders too slowly on the null backend shows in the next health frame: as late
//! blocks and a warning when it falls behind, and as render load when it only takes its time.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS};
use streamline_core::health::Health;
use streamline_core::store::Store;

const SECOND: Duration = Duration::from_secs(1);

/// Takes `render_time` for every block it renders.
struct Slow {
    render_time: Duration,
}

impl Node for Slow {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        thread::sleep(self.render_time);
        *output = [[0.5; BLOCK_FRAMES]; CHANNELS];
    }
}

fn health_of_engine_with(render_time: Duration) -> (Engine, Health) {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Slow { render_time });
    let (output, _encoder_side) = block_ring(8);
    let (levels, _meters_side) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(ClockState::new()),
        output,
        levels,
    )
    .unwrap();
    let health = Health::new(Arc::new(Store::new(1)));
    let stats = engine.stats_handle();
    health.set_engine(move || stats.snapshot().into());
    (engine, health)
}

fn wait_until(engine: &Engine, reached: impl Fn(&Engine) -> bool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !reached(engine) {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_induced_xrun_shows_in_the_next_health_frame() {
    // Five blocks of audio time for each block, so the render thread comes back late every time.
    let (engine, health) = health_of_engine_with(Duration::from_millis(27));
    wait_until(
        &engine,
        |engine| engine.stats().late_blocks > 0,
        "no late block was counted",
    );

    let frame = health.sample(SECOND);

    assert!(frame.late_blocks > 0);
    assert!(frame.warning);
}

#[test]
fn a_node_that_takes_its_time_shows_as_render_load() {
    // Two of the 5.3 ms in a block: about 37% where nothing else takes time.
    let (engine, health) = health_of_engine_with(Duration::from_millis(2));
    wait_until(
        &engine,
        |engine| engine.stats().blocks >= 50,
        "the engine stalled",
    );

    let frame = health.sample(SECOND);

    assert!(
        frame.render_load_percent > 15.0,
        "{}%",
        frame.render_load_percent
    );
}
