//! Every real-time path runs inside `assert_no_alloc` here, on the test thread, so the
//! allocation count can be read back.

use std::thread;
use std::time::Duration;

use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};
use rtrb::RingBuffer;

use crate::clock::{ClockState, EngineClock, TimerClock};
use crate::engine::{Clock, Engine};
use crate::graph::{GraphBuilder, swap_channel};
use crate::test_nodes::{Gain, Sine, constant_graph};
use crate::{BLOCK_FRAMES, Block};

fn allocations_in(work: impl FnOnce()) -> u32 {
    reset_violation_count();
    assert_no_alloc(work);
    violation_count()
}

#[test]
fn the_guard_catches_an_allocation() {
    assert_eq!(allocations_in(|| drop(Box::new(1))), 2);
}

#[test]
fn rendering_a_graph_does_not_allocate() {
    let mut builder = GraphBuilder::new();
    let source = builder.add(Sine {
        frequency: 440.0,
        frame: 0,
    });
    let output_node = builder.add(Gain(0.5));
    builder.connect(source, output_node);
    let mut graph = builder.compile(output_node).unwrap();

    assert_eq!(allocations_in(|| graph.render()), 0);
}

#[test]
fn swapping_in_a_graph_does_not_allocate() {
    let mut current = Box::new(constant_graph(0.5));
    let (mut sender, mut receiver) = swap_channel();
    assert!(sender.send(constant_graph(0.25)).is_ok());

    assert_eq!(allocations_in(|| receiver.swap_in(&mut current)), 0);
}

#[test]
fn the_clocks_do_not_allocate() {
    let mut timer = TimerClock::new();
    let state = ClockState::new();
    let mut engine_clock = EngineClock::new(state.clone());

    assert_eq!(
        allocations_in(|| {
            timer.wait();
            timer.wait();
            engine_clock.wait();
        }),
        0
    );

    state.attach();
    assert_eq!(
        allocations_in(|| {
            state.advance(BLOCK_FRAMES as u32);
            engine_clock.wait();
            state.advance(BLOCK_FRAMES as u32);
            engine_clock.wait();
            state.lose();
            engine_clock.wait();
        }),
        0
    );
}

struct FreeRunning;

impl Clock for FreeRunning {
    fn wait(&mut self) -> u32 {
        thread::sleep(Duration::from_millis(1));
        1
    }
}

#[test]
fn a_stalled_control_side_never_stalls_rendering() {
    let (producer, _consumer) = RingBuffer::<Block>::new(4);
    let mut engine = Engine::start(constant_graph(0.5), FreeRunning, producer).unwrap();
    // The thread asks for RT priority before its first block, which can take a while.
    while engine.stats().blocks == 0 {
        thread::sleep(Duration::from_millis(1));
    }

    // The control side fills the queue, then stops: nothing collects the swapped-out graphs.
    while engine.send_graph(constant_graph(0.25)).is_ok() {}
    let blocks = engine.stats().blocks;
    thread::sleep(Duration::from_millis(50));

    assert!(engine.stats().blocks > blocks + 10);
}
