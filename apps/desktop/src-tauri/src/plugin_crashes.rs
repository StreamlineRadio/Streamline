//! Says in a message that a plugin stopped, with a button that loads it again. Only when nothing else
//! on the screen says so: a window of a plugin does, unless it is hidden.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use streamline_core::toasts::{Toast, ToastId, ToastOutcome, Toasts};
use streamline_plugin_host::ModuleLifecycle;

use crate::plugin_installs::name_of;

/// Shows at most one message for each time that a plugin stops, and one at a time for each plugin. It
/// goes once it isn't true any more, or a window says the same. Never ends.
pub async fn tell(lifecycle: Arc<ModuleLifecycle>, toasts: Arc<Toasts>) {
    let mut changes = lifecycle.changes();
    let mut told: HashSet<u32> = HashSet::new();
    let mut messages: HashMap<String, ToastId> = HashMap::new();
    loop {
        let stopped = lifecycle.stopped_runs();
        messages.retain(|module_id, toast_id| {
            let is_true = stopped
                .iter()
                .any(|it| it.is_unseen && it.module_id == *module_id);
            if !is_true {
                toasts.close(*toast_id, false);
            }
            is_true
        });
        told.retain(|run| stopped.iter().any(|it| it.run == *run));
        for stopped in stopped {
            // One that a window showed counts as told too.
            let is_new = told.insert(stopped.run);
            let message = messages.get(&stopped.module_id);
            let has_message = message.is_some_and(|toast_id| toasts.is_open(*toast_id));
            if is_new && stopped.is_unseen && !has_message {
                let toast_id = tell_of(&lifecycle, &toasts, stopped.module_id.clone());
                messages.insert(stopped.module_id, toast_id);
            }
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
    use streamline_plugin_host::{MODULES_INTERFACE, ModuleWindow};

    use super::*;
    use crate::plugin_installs::tests::{EMPTY_LOGIC, JINGLES, Rig, write_background_package};

    const LOGGER: &str = "com.alice.logger";
    /// Of the same maker, so the Logger can't start while this one is loaded.
    const RECORDER: &str = "com.alice.recorder";

    fn app_with_a_logger() -> Rig {
        let rig = Rig::new();
        let file = rig.folder.path().join("logger.slplugin");
        write_background_package(&file, LOGGER, EMPTY_LOGIC);
        rig.install_file("logger.slplugin");
        tauri::async_runtime::spawn(tell(Arc::clone(&rig.lifecycle), Arc::clone(&rig.toasts)));
        rig
    }

    /// With the Jingles in these windows.
    fn app_with_jingles(window_ids: &[&str]) -> Rig {
        let rig = Rig::new();
        rig.install("1.0.0");
        let windows = window_ids.iter().map(|id| ModuleWindow {
            id: (*id).to_owned(),
            module_id: JINGLES.to_owned(),
            title: String::new(),
            settings_json: "{}".to_owned(),
        });
        rig.lifecycle.follow(|| windows.collect());
        until_listed(&rig, "running");
        tauri::async_runtime::spawn(tell(Arc::clone(&rig.lifecycle), Arc::clone(&rig.toasts)));
        rig
    }

    /// Waits until the list of plugins has this about the Jingles.
    fn until_listed(rig: &Rig, status: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let jingles = listed(rig, JINGLES);
            if jingles["status"] == status {
                return;
            }
            assert!(Instant::now() < deadline, "{jingles} is not {status}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn listed(rig: &Rig, module_id: &str) -> Value {
        rig.state(MODULES_INTERFACE)["modules"][module_id].clone()
    }

    /// There is no new message, also not after a while.
    fn assert_no_message(rig: &Rig) {
        thread::sleep(Duration::from_millis(200));
        assert_eq!(rig.messages(), [""; 0]);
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
    fn a_crash_at_the_start_before_the_first_look_has_a_message() {
        let rig = Rig::new();
        let traps_at_start = wat::parse_str(
            "(component
                (core module $module (func $start unreachable) (start $start))
                (core instance (instantiate $module)))",
        );
        let file = rig.folder.path().join("logger.slplugin");
        write_background_package(&file, LOGGER, &traps_at_start.unwrap());
        assert_eq!(rig.install_and_start("logger.slplugin"), "crashed");

        tauri::async_runtime::spawn(tell(Arc::clone(&rig.lifecycle), Arc::clone(&rig.toasts)));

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
        rig.lifecycle.set_enabled(LOGGER, true).unwrap();
        assert_no_message(&rig);
    }

    #[test]
    fn the_message_stays_while_another_plugin_of_the_same_maker_is_loaded() {
        let rig = app_with_a_logger();
        rig.lifecycle.crash(LOGGER);
        let before = until(&rig, 1);
        let file = rig.folder.path().join("recorder.slplugin");
        write_background_package(&file, RECORDER, EMPTY_LOGIC);

        rig.install_file("recorder.slplugin");
        rig.until_it_runs(RECORDER);

        thread::sleep(Duration::from_millis(200));
        assert_eq!(until(&rig, 1), before);
    }

    #[test]
    fn a_crash_while_another_plugin_of_the_same_maker_is_loaded_has_a_message() {
        let rig = app_with_a_logger();
        let file = rig.folder.path().join("recorder.slplugin");
        write_background_package(&file, RECORDER, EMPTY_LOGIC);

        thread::scope(|scope| {
            scope.spawn(|| rig.install_file("recorder.slplugin"));
            while listed(&rig, RECORDER) == Value::Null {
                thread::yield_now();
            }
            rig.lifecycle.crash(LOGGER);
        });
        rig.until_it_runs(RECORDER);

        until(&rig, 1);
    }

    #[test]
    fn a_crash_in_a_hidden_window_has_a_message_until_the_window_is_back() {
        let rig = app_with_jingles(&["a"]);
        rig.lifecycle.set_hidden(JINGLES, true).unwrap();

        rig.lifecycle.crash("a");

        let [message] = &until(&rig, 1)[..] else {
            unreachable!();
        };
        assert_eq!(message["messageKey"], "plugin_stopped");
        rig.lifecycle.set_hidden(JINGLES, false).unwrap();
        until(&rig, 0);
        rig.lifecycle.set_hidden(JINGLES, true).unwrap();
        assert_no_message(&rig);
    }

    #[test]
    fn a_crash_that_a_window_showed_has_no_message_once_the_window_is_hidden() {
        let rig = app_with_jingles(&["a"]);
        rig.lifecycle.crash("a");
        until_listed(&rig, "stopped");
        assert_no_message(&rig);

        rig.lifecycle.set_hidden(JINGLES, true).unwrap();

        assert_no_message(&rig);
    }

    #[test]
    fn a_plugin_that_stops_in_several_hidden_windows_has_one_message_for_all_of_them() {
        let rig = app_with_jingles(&["a", "b", "c"]);
        rig.lifecycle.set_hidden(JINGLES, true).unwrap();
        for window_id in ["a", "b", "c"] {
            rig.lifecycle.crash(window_id);
        }
        while rig.lifecycle.stopped_runs().len() < 3 {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(200));

        let [message] = &until(&rig, 1)[..] else {
            unreachable!();
        };
        assert!(rig.toasts.close(id_of(message), true));

        until_listed(&rig, "running");
        assert_eq!(rig.lifecycle.stopped_runs(), []);
        rig.lifecycle.crash("b");
        until(&rig, 1);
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
        assert!(rig.lifecycle.stopped_runs()[0].is_unseen);
    }
}
