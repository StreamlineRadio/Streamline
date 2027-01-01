//! The connections that the app makes for the ports of plugins: they follow the plugins that are
//! known, and on air the user hears of one that moved.

use std::iter;
use std::mem;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use streamline_broadcast::local_output::DeviceOfWindow;
use streamline_core::autoconnect::{self, AutomaticPort};
use streamline_core::layouts::{
    DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, Layout, Layouts, MICROPHONE_MODULE_ID, ModuleInstance,
};
use streamline_core::onair::OnAir;
use streamline_core::routing::{Endpoint, NodeId, SELF_MONITOR};
use streamline_core::toasts::{Toast, Toasts};
use streamline_plugin_api::HostNode;
use streamline_plugin_host::ModuleLifecycle;
use tokio::runtime::Handle;
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};

use crate::decks::Decks;
use crate::ui_messages;

/// How long a message waits for the device of a window that just opened. The title bar waits as long.
const DEVICE_LIMIT: Duration = Duration::from_secs(1);
const DEVICE_PACE: Duration = Duration::from_millis(20);

/// Connects by the plugins that are known now, and from then on by every one that comes, goes or gets
/// other ports.
pub fn follow_plugins(
    runtime: &Handle,
    lifecycle: &ModuleLifecycle,
    layouts: Layouts,
    decks: Option<Arc<Decks>>,
) {
    let mut plugins = lifecycle.known_plugins();
    let known = Arc::clone(&plugins.borrow_and_update());
    layouts.set_plugins(known);
    runtime.spawn(async move {
        while plugins.changed().await.is_ok() {
            let known = Arc::clone(&plugins.borrow_and_update());
            let (layouts, decks) = (layouts.clone(), decks.clone());
            let following = spawn_blocking(move || {
                if layouts.set_plugins(known)
                    && let Some(decks) = decks
                {
                    decks.follow();
                }
            });
            following.await.expect("connecting does not panic");
        }
    });
}

pub struct ConnectionMessages {
    on_air: Arc<OnAir>,
    toasts: Arc<Toasts>,
    names: Arc<Names>,
    runtime: Handle,
    last: Arc<Mutex<Last>>,
}

#[derive(Default)]
struct Last {
    /// The layout that was the active one the last time, by its id, with its ports.
    active: Option<(String, Vec<AutomaticPort>)>,
    /// How many changes there were to tell.
    changes: u64,
}

/// Tells something of what has this id.
type AskAbout<T> = Box<dyn Fn(&str) -> T + Send + Sync>;

/// What the nodes are called, as their windows have it.
struct Names {
    language: &'static str,
    /// Known from when the plugin was first read.
    plugin_name: AskAbout<Option<String>>,
    /// Of a Local Output or a Microphone window.
    device_of: AskAbout<DeviceOfWindow>,
}

impl ConnectionMessages {
    pub fn new(
        on_air: Arc<OnAir>,
        toasts: Arc<Toasts>,
        language: &'static str,
        plugin_name: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
        device_of: impl Fn(&str) -> DeviceOfWindow + Send + Sync + 'static,
        runtime: Handle,
    ) -> Self {
        ConnectionMessages {
            on_air,
            toasts,
            names: Arc::new(Names {
                language,
                plugin_name: Box::new(plugin_name),
                device_of: Box::new(device_of),
            }),
            runtime,
            last: Arc::default(),
        }
    }

    /// Takes the active layout with the ports that the app connects in it. On air it tells which of
    /// them moved since the last time, unless it was another layout then: the user chose that.
    ///
    /// In which Local Output the DJ hears his microphone is no news: nobody else hears it, and the
    /// window of the microphone says it.
    pub fn follow(&self, active: Option<&(Layout, Vec<AutomaticPort>)>) {
        let active = active.map(|(layout, ports)| {
            let mut ports = ports.clone();
            ports.retain(|port| !is_self_monitor(layout, &port.port));
            (layout, ports)
        });
        let now = active
            .as_ref()
            .map(|(layout, ports)| (layout.id.clone(), ports.clone()));
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let before = mem::replace(&mut last.active, now);
        let (Some((layout, ports)), Some((layout_id, before))) = (&active, before) else {
            return;
        };
        if layout.id != layout_id || !self.on_air.is_on_air() {
            return;
        }
        let moved = autoconnect::moved(&before, ports);
        last.changes += u64::from(!moved.is_empty());
        match moved.as_slice() {
            [] => {}
            [port] => self.tell(layout, port, last.changes),
            moved => {
                let toast = Toast::info("connections_moved").param("count", moved.len());
                self.toasts.raise(toast);
            }
        }
    }

    /// Tells it once the devices in the message are known. A Local Output that the user just added only
    /// opens its device after the decks have followed the layout. By then it can be closed again, or
    /// there is something newer to tell.
    fn tell(&self, layout: &Layout, port: &AutomaticPort, change: u64) {
        if !self.names.waits_for_a_device(layout, port) {
            self.toasts.raise(self.names.message(layout, port));
            return;
        }
        let (names, toasts) = (Arc::clone(&self.names), Arc::clone(&self.toasts));
        let last = Arc::clone(&self.last);
        let (layout, port) = (layout.clone(), port.clone());
        self.runtime.spawn(async move {
            let known = async {
                while names.waits_for_a_device(&layout, &port) {
                    sleep(DEVICE_PACE).await;
                }
            };
            // Without the device when it takes too long.
            let _ = timeout(DEVICE_LIMIT, known).await;
            let last = last.lock().unwrap_or_else(PoisonError::into_inner);
            if last.changes == change && last.has(&layout, &port) {
                toasts.raise(names.message(&layout, &port));
            }
        });
    }
}

impl Last {
    /// Whether the port is still connected to the same ones in this layout.
    fn has(&self, layout: &Layout, port: &AutomaticPort) -> bool {
        let Some((layout_id, ports)) = &self.active else {
            return false;
        };
        let is_same =
            |now: &AutomaticPort| now.port == port.port && now.connected_to == port.connected_to;
        *layout_id == layout.id && ports.iter().any(is_same)
    }
}

impl Names {
    fn waits_for_a_device(&self, layout: &Layout, port: &AutomaticPort) -> bool {
        let mut ends = iter::once(&port.port).chain(&port.connected_to);
        ends.any(|end| {
            let window = window_of(layout, &end.node);
            window.is_some_and(|window| self.device_of(window) == Some(DeviceOfWindow::Opens))
        })
    }

    /// The device of a Local Output or a microphone without a name of its own.
    fn device_of(&self, window: &ModuleInstance) -> Option<DeviceOfWindow> {
        let has_a_device = matches!(
            window.module_id.as_str(),
            LOCAL_OUTPUT_MODULE_ID | MICROPHONE_MODULE_ID
        );
        (has_a_device && window.title.is_empty()).then(|| (self.device_of)(&window.id))
    }

    fn message(&self, layout: &Layout, port: &AutomaticPort) -> Toast {
        let name = self.name(layout, &port.port);
        let others = port.connected_to.iter();
        let others: Vec<String> = others.map(|end| self.name(layout, end)).collect();
        if others.is_empty() {
            return Toast::warning("connection_lost").param("name", name);
        }
        let mut edges = layout.routing.edges.iter();
        let toast = if edges.any(|edge| edge.from == port.port) {
            Toast::info("connection_moved_output")
        } else {
            Toast::info("connection_moved_input")
        };
        toast.param("name", name).param("others", others.join(", "))
    }

    /// The name of the node of a port, as its window has it.
    fn name(&self, layout: &Layout, port: &Endpoint) -> String {
        let text = |key| ui_messages::text(self.language, key);
        let id = match &port.node {
            NodeId::Host(HostNode::Master) => return text("routing_master"),
            NodeId::Host(HostNode::Monitor) => return text("routing_monitor"),
            NodeId::Host(HostNode::Bus(bus)) => return bus.to_string(),
            NodeId::Utility(id) => return id.clone(),
            NodeId::Module(id) => id,
        };
        let window = window_of(layout, &port.node);
        let module_id = window.map_or(id, |window| &window.module_id);
        let name = match module_id.as_str() {
            DECK_MODULE_ID => text("module_deck"),
            LOCAL_OUTPUT_MODULE_ID => text("module_local_output"),
            MICROPHONE_MODULE_ID => text("module_microphone"),
            plugin => (self.plugin_name)(plugin).unwrap_or_else(|| plugin.to_owned()),
        };
        let title = match window.and_then(|window| self.device_of(window)) {
            Some(DeviceOfWindow::Named(device)) => device,
            _ => window.map_or(String::new(), |window| window.title.clone()),
        };
        ui_messages::window_title(self.language, &name, &title)
    }
}

fn is_self_monitor(layout: &Layout, port: &Endpoint) -> bool {
    let window = window_of(layout, &port.node);
    window.is_some_and(|window| window.module_id == MICROPHONE_MODULE_ID)
        && port.port == SELF_MONITOR
}

fn window_of<'a>(layout: &'a Layout, node: &NodeId) -> Option<&'a ModuleInstance> {
    let mut windows = layout.instances.iter();
    windows.find(|window| matches!(node, NodeId::Module(id) if *id == window.id))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_core::autoconnect::{PluginPort, PluginPorts, Plugins};
    use streamline_core::layouts::{DECK_MODULE_ID, LIBRARY_MODULE_ID};
    use streamline_core::routing;
    use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};
    use streamline_core::toasts;
    use streamline_plugin_api::{Connect, PortKind};
    use streamline_plugin_host::InstalledPackage;
    use tokio::runtime::Runtime;

    use super::*;
    use crate::decks::tests::{Rig, layout};
    use crate::module_switches::tests::lifecycle;

    const EFFECT: &str = "com.alice.effect";
    const JINGLES: &str = "com.alice.jingles";
    const MIXER: &str = "com.alice.mixer";
    const PHONES: &str = "phones";
    const HANGS: &str = "hangs";

    fn port(name: &str, kind: PortKind, connect: &[&str]) -> PluginPort {
        let targets = connect.iter().map(|target| target.parse().unwrap());
        let targets: Vec<_> = targets.collect();
        PluginPort {
            name: name.to_owned(),
            kind,
            connect: Some(targets).filter(|it| !it.is_empty()).map(Connect::All),
        }
    }

    fn plugin(has_window: bool, ports: Vec<PluginPort>) -> PluginPorts {
        PluginPorts {
            has_window,
            implements: Vec::new(),
            ports,
        }
    }

    /// Jingles that ask for an effect without a window and for a mixer, which goes to the master and
    /// listens to the jingles.
    fn plugins(installed: &[&str]) -> Plugins {
        let jingles = vec![port("out", PortKind::Output, &[MIXER])];
        let mixer = vec![
            port("in", PortKind::Input, &[]),
            port("out", PortKind::Output, &["host:master"]),
        ];
        let effect = vec![port("sc", PortKind::Sidechain, &[JINGLES])];
        Plugins {
            read: [
                (JINGLES, plugin(true, jingles)),
                (MIXER, plugin(true, mixer)),
                (EFFECT, plugin(false, effect)),
            ]
            .map(|(id, plugin)| (id.to_owned(), plugin))
            .into(),
            installed: installed.iter().map(|id| (*id).to_owned()).collect(),
        }
    }

    /// The decks with their letters, and then windows as ids, modules and titles.
    fn active(windows: &[(&str, &str, &str)]) -> (Layout, Vec<AutomaticPort>) {
        with_plugins(windows, &plugins(&[JINGLES, MIXER, EFFECT]))
    }

    fn with_plugins(
        windows: &[(&str, &str, &str)],
        plugins: &Plugins,
    ) -> (Layout, Vec<AutomaticPort>) {
        let mut layout = layout("main", &[]);
        let window = layout.instances.remove(0);
        for (id, module_id, title) in windows {
            let mut window = window.clone();
            window.id = (*id).to_owned();
            window.module_id = (*module_id).to_owned();
            window.title = (*title).to_owned();
            layout.instances.push(window);
        }
        let ports = layout.routing.settle(&layout.instances, plugins, &[]);
        (layout, ports)
    }

    struct Told {
        store: Arc<Store>,
        on_air: Arc<OnAir>,
        messages: ConnectionMessages,
    }

    impl Told {
        fn in_language(language: &'static str) -> Self {
            Self::on(language, tauri::async_runtime::handle().inner().clone())
        }

        fn on(language: &'static str, runtime: Handle) -> Self {
            let store = Arc::new(Store::new(1));
            let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
            on_air.set("encoder", true);
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let names = |module_id: &str| (module_id == JINGLES).then(|| "Jingles".to_owned());
            let devices = |window_id: &str| match window_id {
                PHONES => DeviceOfWindow::Named("Headphones".to_owned()),
                HANGS => DeviceOfWindow::Opens,
                _ => DeviceOfWindow::NoDevice,
            };
            let messages = ConnectionMessages::new(
                Arc::clone(&on_air),
                toasts,
                language,
                names,
                devices,
                runtime,
            );
            Told {
                store,
                on_air,
                messages,
            }
        }

        /// The toasts that this layout gives, in the language, with their kind.
        fn follow(&self, active: &(Layout, Vec<AutomaticPort>)) -> Vec<(Value, String)> {
            let before = open_toasts(&self.store).len();
            self.messages.follow(Some(active));
            let raised = open_toasts(&self.store).split_off(before);
            let texts = raised.into_iter().map(|toast| {
                let key = toast["messageKey"].as_str().unwrap();
                let mut text = ui_messages::text(self.messages.names.language, key);
                for (name, value) in toast["params"].as_object().unwrap() {
                    let value = value.as_str().map_or(value.to_string(), str::to_owned);
                    text = text.replace(&format!("{{{name}}}"), &value);
                }
                assert!(!text.contains('{'), "{text}");
                (toast["kind"].clone(), text)
            });
            texts.collect()
        }
    }

    fn open_toasts(store: &Store) -> Vec<Value> {
        let state = state_of(store, toasts::INSTANCE, toasts::INTERFACE);
        state["open"].as_array().cloned().unwrap_or_default()
    }

    fn state_of(store: &Store, instance: &str, interface: &str) -> Value {
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let messages = tauri::async_runtime::block_on(subscription.messages());
        let Some(StoreMessage::Snapshot { entries, .. }) = messages.into_iter().next() else {
            panic!("the store starts with a snapshot");
        };
        let mut entries = entries.into_iter();
        let entry = entries.find(|it| it.instance == instance && it.interface == interface);
        entry.map_or(json!({}), |entry| Value::Object(entry.state))
    }

    const MOVED: &str = "info";

    #[test]
    fn on_air_a_connection_that_moves_is_told_in_the_language_of_the_app() {
        for (language, mixer, monitor, count) in [
            (
                "en",
                "The sound of Jingles: Top hour now goes to com.alice.mixer: Main.",
                "The sound of Jingles: Top hour now goes to Monitor.",
                "The app changed 2 connections between modules.",
            ),
            (
                "nl",
                "Het geluid van Jingles: Top hour gaat nu naar com.alice.mixer: Main.",
                "Het geluid van Jingles: Top hour gaat nu naar Monitor.",
                "De app heeft 2 verbindingen tussen modules veranderd.",
            ),
        ] {
            let told = Told::in_language(language);
            let jingles = ("j", JINGLES, "Top hour");
            let alone = active(&[jingles]);
            let mixed = active(&[jingles, ("m", MIXER, "Main")]);
            let two = active(&[jingles, ("k", JINGLES, "")]);
            let two_mixed = active(&[jingles, ("k", JINGLES, ""), ("m", MIXER, "")]);

            assert_eq!(told.follow(&alone), []);
            assert_eq!(told.follow(&mixed), [(json!(MOVED), mixer.to_owned())]);
            assert_eq!(told.follow(&mixed), []);
            assert_eq!(told.follow(&alone), [(json!(MOVED), monitor.to_owned())]);
            assert_eq!(told.follow(&two), []);
            assert_eq!(told.follow(&two_mixed), [(json!(MOVED), count.to_owned())]);
        }
    }

    #[test]
    fn an_input_that_moves_is_told_too_and_a_warning_says_when_nothing_is_left() {
        let told = Told::in_language("en");
        let nobody = active(&[]);
        let jingles = active(&[("j", JINGLES, "")]);

        assert_eq!(told.follow(&nobody), []);
        let gets = "com.alice.effect now gets the sound of Jingles.";
        assert_eq!(told.follow(&jingles), [(json!(MOVED), gets.to_owned())]);
        let lost = "com.alice.effect isn't connected to anything any more.";
        assert_eq!(told.follow(&nobody), [(json!("warning"), lost.to_owned())]);
    }

    #[test]
    fn nobody_is_told_in_which_local_output_a_dj_hears_his_microphone() {
        let told = Told::in_language("en");
        let microphone = ("mic", MICROPHONE_MODULE_ID, "");
        let [booth, phones] = ["booth", PHONES].map(|id| (id, LOCAL_OUTPUT_MODULE_ID, ""));
        let heard_in = |active: &(Layout, Vec<AutomaticPort>)| {
            let mut ports = active.1.iter();
            let port = ports.find(|port| port.port.port == SELF_MONITOR).unwrap();
            port.connected_to.len()
        };
        let all = active(&[microphone, booth, phones]);
        let one = active(&[microphone, phones]);
        let none = active(&[microphone]);
        assert_eq!([&all, &one, &none].map(heard_in), [1, 1, 0]);

        for layout in [&none, &all, &one, &none] {
            assert_eq!(told.follow(layout), []);
        }
    }

    /// Jingles that go to a Local Output.
    fn to_an_output() -> Plugins {
        let to_output = vec![port("out", PortKind::Output, &[LOCAL_OUTPUT_MODULE_ID])];
        let mut plugins = plugins(&[JINGLES]);
        let jingles = plugin(true, to_output);
        plugins.read.insert(JINGLES.to_owned(), jingles);
        plugins
    }

    fn runtime() -> Runtime {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        runtime.enable_time().build().unwrap()
    }

    #[test]
    fn a_message_goes_without_the_device_when_that_takes_too_long_to_open() {
        let runtime = runtime();
        let told = Told::on("en", runtime.handle().clone());
        let jingles = ("j", JINGLES, "");
        let output = (HANGS, LOCAL_OUTPUT_MODULE_ID, "");
        let connected = with_plugins(&[jingles, output], &to_an_output());
        told.follow(&with_plugins(&[jingles], &to_an_output()));

        assert_eq!(told.follow(&connected), []);
        // As when the user moves a window.
        assert_eq!(told.follow(&connected), []);
        while open_toasts(&told.store).is_empty() {
            runtime.block_on(async { sleep(DEVICE_PACE).await });
        }

        let toasts = open_toasts(&told.store);
        assert_eq!(toasts[0]["params"]["others"], "Local Output");
    }

    #[test]
    fn a_message_that_waits_is_dropped_when_its_connection_goes_or_a_newer_one_is_told() {
        let jingles = ("j", JINGLES, "");
        let output = (HANGS, LOCAL_OUTPUT_MODULE_ID, "");
        let mut plugins = to_an_output();
        let effect = vec![port("sc", PortKind::Sidechain, &[MIXER])];
        plugins
            .read
            .insert(EFFECT.to_owned(), plugin(false, effect));
        plugins.installed.extend([EFFECT, MIXER].map(str::to_owned));
        for (windows, newer) in [
            (
                &[jingles][..],
                Some("The sound of Jingles now goes to Monitor."),
            ),
            (&[output], None),
            (
                &[jingles, output, ("m", MIXER, "")],
                Some("com.alice.effect now gets the sound of com.alice.mixer."),
            ),
        ] {
            let runtime = runtime();
            let told = Told::on("en", runtime.handle().clone());
            told.follow(&with_plugins(&[jingles], &plugins));
            assert_eq!(told.follow(&with_plugins(&[jingles, output], &plugins)), []);

            let texts = told.follow(&with_plugins(windows, &plugins)).into_iter();
            assert_eq!(texts.map(|(_, text)| text).next().as_deref(), newer);
            runtime.block_on(async { sleep(DEVICE_LIMIT + 10 * DEVICE_PACE).await });

            let toasts = open_toasts(&told.store).len();
            assert_eq!(toasts, newer.iter().count(), "after {newer:?}");
        }
    }

    #[test]
    fn a_local_output_is_called_after_its_device_unless_it_has_a_name_of_its_own() {
        let plugins = to_an_output();
        let jingles = ("j", JINGLES, "");
        for (output, name) in [
            (
                (PHONES, LOCAL_OUTPUT_MODULE_ID, ""),
                "Local Output: Headphones",
            ),
            ((PHONES, LOCAL_OUTPUT_MODULE_ID, "DJ"), "Local Output: DJ"),
            (("unpicked", LOCAL_OUTPUT_MODULE_ID, ""), "Local Output"),
        ] {
            let told = Told::in_language("en");
            assert_eq!(told.follow(&with_plugins(&[jingles], &plugins)), []);
            let moved = told.follow(&with_plugins(&[jingles, output], &plugins));

            let text = format!("The sound of Jingles now goes to {name}.");
            assert_eq!(moved, [(json!(MOVED), text)]);
        }
    }

    #[test]
    fn nothing_is_told_off_air_or_for_another_layout() {
        let told = Told::in_language("en");
        let alone = active(&[("j", JINGLES, "")]);
        let mixed = active(&[("j", JINGLES, ""), ("m", MIXER, "")]);
        let mut other = mixed.clone();
        other.0.id = "other".to_owned();

        told.follow(&alone);
        assert_eq!(told.follow(&other), []);
        assert_eq!(told.follow(&alone), []);
        told.messages.follow(None);
        assert_eq!(told.follow(&mixed), []);

        told.on_air.set("encoder", false);
        assert_eq!(told.follow(&alone), []);
        // What moved off air isn't told later.
        told.on_air.set("encoder", true);
        assert_eq!(told.follow(&alone), []);
    }

    #[test]
    fn the_windows_of_the_app_come_and_go_without_a_message() {
        let told = Told::in_language("en");
        let modules = [
            DECK_MODULE_ID,
            LOCAL_OUTPUT_MODULE_ID,
            MICROPHONE_MODULE_ID,
            LIBRARY_MODULE_ID,
        ];
        let windows = modules.map(|module_id| (module_id, module_id, ""));
        for count in [0, 1, 2, 3, 4, 2, 0, 4] {
            assert_eq!(told.follow(&active(&windows[..count])), []);
            assert_eq!(
                told.follow(&with_plugins(&windows[..count], &Plugins::default())),
                []
            );
        }
        let two = [("a", DECK_MODULE_ID, "A"), ("b", DECK_MODULE_ID, "B")];
        assert_eq!(told.follow(&active(&two)), []);
        assert_eq!(told.follow(&active(&two[1..])), []);
    }

    #[test]
    fn a_plugin_that_comes_later_is_connected_and_until_then_the_store_says_who_waits() {
        let rig = Rig::new();
        let folder = tempfile::tempdir().unwrap();
        let conn = streamline_db::open(&folder.path().join("modules.db")).unwrap();
        let mut known = plugins(&[]).read;
        known.insert(
            JINGLES.to_owned(),
            plugin(true, vec![port("out", PortKind::Output, &[EFFECT])]),
        );
        let effect = vec![port("in", PortKind::Input, &[])];
        known.insert(EFFECT.to_owned(), plugin(false, effect));
        for (module_id, ports) in &known {
            let key = format!("modulePorts.{module_id}");
            let stored = serde_json::to_string(ports).unwrap();
            streamline_db::settings::set(&conn, &key, &stored).unwrap();
        }
        let lifecycle = lifecycle(&rig.store, folder.path());
        let mut layout = layout("main", &[("a", "A")]);
        layout.instances[1].module_id = JINGLES.to_owned();
        rig.layouts.save(layout).unwrap();
        let routing_in_store = || state_of(&rig.store, routing::INSTANCE, routing::INTERFACE);

        follow_plugins(
            &tauri::async_runtime::handle().inner().clone(),
            &lifecycle,
            rig.layouts.clone(),
            Some(Arc::clone(&rig.decks)),
        );
        rig.decks.follow();
        let waiting = routing_in_store();
        assert_eq!(
            waiting["waiting"],
            json!([{
                "port": {"node": "main-library", "port": "out"},
                "targets": [{"target": EFFECT, "reason": "missing"}],
            }])
        );
        assert_eq!(waiting["edges"][2]["to"]["node"], "host:monitor");

        rig.on_air.set("encoder", true);
        lifecycle.installed([InstalledPackage {
            id: EFFECT.parse().unwrap(),
            path: folder.path().join("gone.slplugin"),
            sha256: String::new(),
        }]);
        let deadline = Instant::now() + Duration::from_secs(10);
        while routing_in_store()["waiting"] != json!([]) {
            assert!(Instant::now() < deadline, "the plugin is not connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(routing_in_store()["edges"][2]["to"]["node"], EFFECT);
        let toasts = open_toasts(&rig.store);
        assert_eq!(toasts.len(), 1);
        assert_eq!(
            toasts[0]["params"],
            json!({"name": JINGLES, "others": EFFECT})
        );
    }
}
