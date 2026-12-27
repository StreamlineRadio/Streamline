//! Says in a message that a plugin without a window stopped, with a button that loads it again. Any
//! other plugin says that in its window.

use std::collections::HashMap;
use std::sync::Arc;

use streamline_core::toasts::{Toast, ToastId, ToastOutcome, Toasts};
use streamline_plugin_host::ModuleLifecycle;

use crate::plugin_installs::name_of;

/// Shows one message for each time that a plugin stops, and takes it away once it isn't true any
/// more. Never ends.
pub async fn tell(lifecycle: Arc<ModuleLifecycle>, toasts: Arc<Toasts>) {
    let mut changes = lifecycle.changes();
    let mut told: HashMap<String, (u32, ToastId)> = HashMap::new();
    loop {
        let stopped = lifecycle.stopped_in_background();
        told.retain(|module_id, (run, toast_id)| {
            let is_true = stopped.get(module_id) == Some(run);
            if !is_true {
                toasts.close(*toast_id, false);
            }
            is_true
        });
        for (module_id, run) in stopped {
            told.entry(module_id.clone())
                .or_insert_with(|| (run, tell_of(&lifecycle, &toasts, module_id)));
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

fn tell_of(lifecycle: &Arc<ModuleLifecycle>, toasts: &Toasts, module_id: String) -> ToastId {
    let message = Toast::warning("plugin_stopped").param("name", name_of(lifecycle, &module_id));
    let (toast_id, answer) = toasts.raise_with_action(message, "module_load_again");
    let lifecycle = Arc::clone(lifecycle);
    tauri::async_runtime::spawn(async move {
        if answer.await == Ok(ToastOutcome::Clicked) {
            lifecycle.load_again(&module_id);
        }
    });
    toast_id
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use streamline_core::toasts;

    use super::*;
    use crate::plugin_installs::tests::{Rig, write_background_package};

    const LOGGER: &str = "com.alice.logger";

    fn app_with_a_logger() -> Rig {
        let rig = Rig::new();
        let file = rig.folder.path().join("logger.slplugin");
        write_background_package(&file, LOGGER);
        rig.install_file("logger.slplugin");
        tauri::async_runtime::spawn(tell(Arc::clone(&rig.lifecycle), Arc::clone(&rig.toasts)));
        rig
    }

    /// The messages, once there are this many.
    fn until(rig: &Rig, count: usize) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let open = rig.field(toasts::INTERFACE).as_array().unwrap().clone();
            if open.len() == count {
                return open;
            }
            assert!(Instant::now() < deadline, "{open:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn id_of(toast: &Value) -> ToastId {
        toast["id"].as_u64().unwrap() as ToastId
    }

    #[test]
    fn a_plugin_that_stops_has_a_message_whose_button_loads_it_again() {
        let rig = app_with_a_logger();
        assert_eq!(rig.messages(), [""; 0]);

        rig.lifecycle.crash(LOGGER);

        let [message] = &until(&rig, 1)[..] else {
            unreachable!();
        };
        assert_eq!(message["messageKey"], "plugin_stopped");
        assert_eq!(message["params"]["name"], "\u{2068}Logger\u{2069}");
        assert_eq!(message["actionKey"], "module_load_again");
        assert_eq!(message["countdownMs"], Value::Null, "it stays");
        assert!(rig.toasts.close(id_of(message), true));
        until(&rig, 0);
        rig.until_it_runs(LOGGER);

        rig.lifecycle.crash(LOGGER);
        until(&rig, 1);
    }

    #[test]
    fn the_message_goes_when_it_is_not_true_any_more() {
        let rig = app_with_a_logger();
        rig.lifecycle.crash(LOGGER);
        until(&rig, 1);

        rig.lifecycle.load_again(LOGGER);
        until(&rig, 0);
        rig.until_it_runs(LOGGER);

        rig.lifecycle.crash(LOGGER);
        until(&rig, 1);
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        until(&rig, 0);
    }

    #[test]
    fn a_message_that_the_user_closed_does_not_come_back_for_the_same_crash() {
        let rig = app_with_a_logger();
        rig.lifecycle.crash(LOGGER);
        let [message] = &until(&rig, 1)[..] else {
            unreachable!();
        };
        assert!(rig.toasts.close(id_of(message), false));

        // Something else changes.
        rig.lifecycle.set_hidden("streamline.deck", true).unwrap();
        thread::sleep(Duration::from_millis(200));

        assert_eq!(rig.messages(), [""; 0]);
        assert!(rig.lifecycle.stopped_in_background().contains_key(LOGGER));
    }
}
