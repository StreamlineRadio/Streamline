//! Everything the host runs with the null backend quits through the lifecycle in the shutdown
//! order, and no thread outlives it. This is the only test in its binary, so the threads it
//! counts are its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::{Block, SILENCE};
use streamline_core::health::Health;
use streamline_core::layouts::{Layouts, SAVE_DEBOUNCE};
use streamline_core::lifecycle::{Lifecycle, Phase, ShutdownStage};
use streamline_core::pool::{self, BackgroundPool, Lane};
use streamline_core::store::Store;
use streamline_db::Writer;
use streamline_encode::{BitrateMode, Encoder, INPUT_SAMPLE_RATE, Mp3Codec, PcmFormat};

const WAIT: Duration = Duration::from_secs(10);

struct Silent;

impl Node for Silent {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = SILENCE;
    }
}

/// Only Linux can list its threads without unsafe code. The other systems still run the quit.
#[cfg(target_os = "linux")]
fn thread_names() -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
        .map(|name| name.trim_end().to_owned())
        .collect();
    names.sort();
    Some(names)
}

#[cfg(not(target_os = "linux"))]
fn thread_names() -> Option<Vec<String>> {
    None
}

/// Registers what stops `name`, and logs the stage it stopped in.
fn stop_on_shutdown(
    lifecycle: &Lifecycle,
    stopped: &Arc<Mutex<Vec<(ShutdownStage, &'static str)>>>,
    stage: ShutdownStage,
    name: &'static str,
    stop: impl FnOnce() + Send + 'static,
) {
    let stopped = Arc::clone(stopped);
    lifecycle.on_shutdown(stage, name, move || {
        stop();
        stopped
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((stage, name));
    });
}

#[test]
fn the_null_backend_host_quits_in_order_and_leaks_no_threads() {
    let threads_before = thread_names();
    let data_dir = tempfile::tempdir().unwrap();
    let db_path = data_dir.path().join("streamline.db");
    // A stage that hangs would stall this test, so the timeouts only matter on the real app.
    let lifecycle = Lifecycle::with_timeouts(|_| WAIT * 6);
    let stopped = Arc::new(Mutex::new(Vec::new()));

    let runtime = pool::tokio_runtime().unwrap();
    let background_pool = BackgroundPool::new();
    let job_cancelled = Arc::new(AtomicBool::new(false));
    let job_saw_cancel = Arc::clone(&job_cancelled);
    let (job_started_sender, job_started) = mpsc::channel();
    let _job = background_pool
        .submit(Lane::Bulk, "scan", move |token| {
            job_started_sender.send(()).unwrap();
            while !token.is_cancelled() {
                thread::yield_now();
            }
            job_saw_cancel.store(true, Ordering::SeqCst);
        })
        .unwrap();
    job_started.recv_timeout(WAIT).expect("the job started");
    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::Jobs,
        "background pool",
        move || background_pool.shutdown(),
    );

    let db_writer = Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap()));
    let layouts = Layouts::open(
        Arc::clone(&db_writer),
        streamline_db::open(&db_path).unwrap(),
        runtime.handle().clone(),
        SAVE_DEBOUNCE,
    )
    .unwrap();
    let health = Arc::new(Health::new(Arc::new(Store::new(1))));
    let health_task = health.spawn(runtime.handle());
    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::BackgroundWork,
        "health sampler",
        move || health_task.abort(),
    );

    let format = PcmFormat {
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
    };
    let codec = Mp3Codec::new(128, BitrateMode::Constant, format).unwrap();
    let (encoder, mut pcm, _bytes) = Encoder::start(Box::new(codec), |_| {}).unwrap();
    pcm.push(&vec![0.25_f32; INPUT_SAMPLE_RATE as usize * 2]);
    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::Encoders,
        "encoder",
        move || drop(encoder),
    );

    let (fan_out, levels) = FanOut::start(|_| {}).unwrap();
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Silent);
    let (output, _encoder_side) = block_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(ClockState::new()),
        output,
        levels,
    )
    .unwrap();
    let engine_stats = engine.stats_handle();
    health.set_engine(move || engine_stats.snapshot().into());
    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::EngineAndDevices,
        "engine",
        move || drop(engine),
    );
    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::EngineAndDevices,
        "fan-out",
        move || drop(fan_out),
    );

    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::Modules,
        "layouts",
        move || layouts.flush(),
    );
    stop_on_shutdown(
        &lifecycle,
        &stopped,
        ShutdownStage::Db,
        "database writer",
        move || {
            let committed = db_writer.write(|_| Ok(())).unwrap();
            let _ = committed.blocking_recv();
        },
    );
    lifecycle.mark_ready();

    lifecycle.shutdown();

    assert_eq!(lifecycle.phase(), Phase::Stopped);
    assert!(job_cancelled.load(Ordering::SeqCst));
    let stopped = stopped.lock().unwrap();
    assert!(
        stopped.is_sorted_by_key(|(stage, _)| *stage),
        "stopped out of order: {stopped:?}"
    );
    let mut names: Vec<_> = stopped.iter().map(|(_, name)| *name).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "background pool",
            "database writer",
            "encoder",
            "engine",
            "fan-out",
            "health sampler",
            "layouts"
        ]
    );

    drop(runtime);
    if let Some(threads_before) = threads_before {
        let deadline = Instant::now() + WAIT;
        let mut threads_after = thread_names().unwrap();
        while threads_after != threads_before && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
            threads_after = thread_names().unwrap();
        }
        assert_eq!(
            threads_after, threads_before,
            "threads were left running after the quit"
        );
    }
}
