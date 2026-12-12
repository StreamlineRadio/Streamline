//! The main thread may stall (a slow window event, an open quit dialog, a long shutdown hook).
//! Nothing the audio, encode or network threads call on the lifecycle or the dialogs may wait
//! for it. The end-to-end version with a live encoder is the QA-02 integration test.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use streamline_core::dialogs::Dialogs;
use streamline_core::lifecycle::{Lifecycle, Phase, ShutdownStage};

const BLOCKED: Duration = Duration::from_secs(5);

#[test]
fn stalled_main_thread_blocks_nothing() {
    let lifecycle = Arc::new(Lifecycle::with_timeouts(|_| BLOCKED * 2));
    let dialogs = Arc::new(Dialogs::default());
    lifecycle.mark_ready();

    let (quit_dialog_id, quit_answer) = dialogs.open();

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
            let (other_dialog_id, _other_answer) = dialogs.open();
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
