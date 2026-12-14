//! The main thread may stall (a slow window event, an open quit dialog, a long shutdown hook).
//! Nothing the audio, encode or network threads call on the lifecycle or the dialogs may wait
//! for it. The end-to-end version with a live encoder is the QA-02 integration test.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::dialogs::{Dialog, Dialogs};
use streamline_core::lifecycle::{Lifecycle, Phase, ShutdownStage};
use streamline_core::onair::OnAir;
use streamline_core::quit::{QuitConfirmation, QuitRequest, SHOWN_WITHIN};
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};

const BLOCKED: Duration = Duration::from_secs(5);

/// How long the quit dialog stays open. The acceptance test holds it for 60 s against a live
/// encoder (QA-02); this one only needs the producer to run for a while.
const DIALOG_OPEN: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(5);
/// A tick that takes this long would be an audible gap.
const LATE: Duration = Duration::from_millis(100);

fn quit_dialog() -> Dialog {
    Dialog::new("quit_title", "quit_message", "cancel")
        .button("quit", "quit_button")
        .button("cancel", "cancel_button")
}

#[test]
fn stalled_main_thread_blocks_nothing() {
    let lifecycle = Arc::new(Lifecycle::with_timeouts(|_| BLOCKED * 2));
    let dialogs = Arc::new(Dialogs::new(Arc::new(Store::new(1))));
    lifecycle.mark_ready();

    let (quit_dialog_id, quit_answer, _) = dialogs.open(quit_dialog());

    let (stalled_sender, stalled) = mpsc::channel();
    let (release, release_receiver) = mpsc::channel::<()>();
    lifecycle.on_shutdown(ShutdownStage::Jobs, "stalled job", move || {
        stalled_sender.send(()).unwrap();
        release_receiver.recv().unwrap();
    });

    let main_thread = thread::spawn({
        let lifecycle = Arc::clone(&lifecycle);
        move || lifecycle.shutdown()
    });
    stalled
        .recv_timeout(BLOCKED)
        .expect("main thread reached the stall");

    let (done_sender, done) = mpsc::channel();
    let pipeline_thread = thread::spawn({
        let lifecycle = Arc::clone(&lifecycle);
        let dialogs = Arc::clone(&dialogs);
        move || {
            assert_eq!(lifecycle.phase(), Phase::Quitting);
            let (late_hook_sender, late_hook_ran) = mpsc::channel();
            lifecycle.on_shutdown(ShutdownStage::Encoders, "late encoder", move || {
                late_hook_sender.send(()).unwrap();
            });
            late_hook_ran.try_recv().expect("late hook ran at once");
            let (other_dialog_id, _other_answer, _) = dialogs.open(quit_dialog());
            assert!(dialogs.answer(other_dialog_id, "cancel".into()));
            done_sender.send(()).unwrap();
        }
    });

    done.recv_timeout(BLOCKED)
        .expect("pipeline thread finished while the main thread was stalled");
    assert!(dialogs.answer(quit_dialog_id, "quit".into()));
    assert_eq!(quit_answer.blocking_recv().unwrap(), "quit");

    release.send(()).unwrap();
    main_thread.join().unwrap();
    pipeline_thread.join().unwrap();
    assert_eq!(lifecycle.phase(), Phase::Stopped);
}

/// Stands in for the encode and network threads: it keeps its own pace, and reads what they read
/// from the on-air state and the lifecycle.
struct Producer {
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<Report>,
}

struct Report {
    ticks: u32,
    late_ticks: u32,
    went_off_air: bool,
}

impl Producer {
    /// On air from the start, as an encoder that is streaming already.
    fn start(on_air: Arc<OnAir>, lifecycle: Arc<Lifecycle>) -> Self {
        on_air.set("main", true);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = thread::spawn({
            let stop = Arc::clone(&stop);
            move || {
                let mut report = Report {
                    ticks: 0,
                    late_ticks: 0,
                    went_off_air: false,
                };
                while !stop.load(Ordering::Acquire) {
                    let tick_started = Instant::now();
                    report.went_off_air |=
                        !on_air.is_on_air() || lifecycle.phase() != Phase::Running;
                    thread::sleep(TICK);
                    report.ticks += 1;
                    if tick_started.elapsed() > LATE {
                        report.late_ticks += 1;
                    }
                }
                report
            }
        });
        Self { stop, thread }
    }

    fn stop(self) -> Report {
        self.stop.store(true, Ordering::Release);
        self.thread.join().unwrap()
    }
}

fn open_dialog_ids(store: &Store) -> Vec<u32> {
    let subscription = store.subscribe(QUEUE_CAPACITY);
    let messages = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(subscription.messages());
    let StoreMessage::Snapshot { entries, .. } = &messages[0] else {
        panic!("a subscription starts with a snapshot");
    };
    entries
        .iter()
        .flat_map(|entry| entry.state["open"].as_array().unwrap())
        .map(|dialog| dialog["id"].as_u64().unwrap() as u32)
        .collect()
}

#[test]
fn an_open_quit_dialog_does_not_disturb_the_stream() {
    let store = Arc::new(Store::new(1));
    let on_air = Arc::new(OnAir::default());
    let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
    let lifecycle = Arc::new(Lifecycle::new());
    lifecycle.mark_ready();
    let quit = QuitConfirmation::new(Arc::clone(&on_air), Arc::clone(&dialogs));
    let producer = Producer::start(Arc::clone(&on_air), Arc::clone(&lifecycle));

    let QuitRequest::Ask(question) = quit.request() else {
        panic!("quitting on air asks");
    };
    thread::sleep(DIALOG_OPEN);
    let report = producer.stop();

    assert!(matches!(quit.request(), QuitRequest::Ignore));
    let [dialog_id] = open_dialog_ids(&store)[..] else {
        panic!("one dialog is still open");
    };
    assert_eq!(report.late_ticks, 0, "no tick was late");
    let fewest_ticks = DIALOG_OPEN.as_millis() / LATE.as_millis();
    assert!(
        u128::from(report.ticks) >= fewest_ticks,
        "the producer ran: {} ticks, at least {fewest_ticks} when none is late",
        report.ticks
    );
    assert!(!report.went_off_air, "the stream stayed on air and running");
    assert!(dialogs.shown(dialog_id));
    assert!(dialogs.answer(dialog_id, "quit".into()));
    assert!(
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(
                question.confirmed(SHOWN_WITHIN, || { panic!("the webview shows the dialog") })
            )
    );
}
