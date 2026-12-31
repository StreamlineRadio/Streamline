//! With the real logger installed, the render thread is marked as real-time: it survives its own
//! startup log, and a log call inside the render loop panics it. Debug builds only. This is the
//! only test in its binary: the logger and the panic hook are global.

#![cfg(debug_assertions)]

mod common;

use std::panic;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use common::wait_until;
use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{Block, SILENCE};
use streamline_core::logging;

struct LogsOnRequest(Arc<AtomicBool>);

impl Node for LogsOnRequest {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        if self.0.load(Ordering::Relaxed) {
            tracing::error!("from inside the render loop");
        }
        *output = SILENCE;
    }
}

#[test]
fn logging_inside_the_render_loop_panics_the_render_thread() {
    let log_dir = tempfile::tempdir().unwrap();
    let _log_guard = logging::init(log_dir.path()).unwrap();
    let (panics, panicked) = mpsc::channel();
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let message = info.to_string();
        if message.contains("a real-time thread logged") {
            let thread = std::thread::current().name().unwrap_or_default().to_owned();
            let _ = panics.send((thread, message));
        } else {
            previous_hook(info);
        }
    }));

    let log_now = Arc::new(AtomicBool::new(false));
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(LogsOnRequest(log_now.clone()));
    let (output, _encoder_side) = block_ring(8);
    let (levels, _meters_side) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(ClockState::new()),
        output,
        levels,
    )
    .unwrap();

    wait_until("the render thread rendered nothing", || {
        engine.stats().blocks > 0
    });
    if let Ok((thread, message)) = panicked.try_recv() {
        panic!("{thread} panicked before it was asked to log: {message}");
    }

    log_now.store(true, Ordering::Relaxed);
    let (thread, message) = panicked
        .recv_timeout(Duration::from_secs(5))
        .expect("logging in the render loop did not panic the render thread");
    assert_eq!(thread, "streamline-render", "{message}");
}
