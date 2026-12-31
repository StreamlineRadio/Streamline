//! The connections that the app makes for the ports of plugins: they follow the plugins that are
//! known, and on air the user hears of one that moved.

use std::mem;
use std::sync::{Arc, Mutex, PoisonError};

use streamline_core::autoconnect::{self, AutomaticPort};
use streamline_core::layouts::{
    DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID, Layout, Layouts, MICROPHONE_MODULE_ID,
};
use streamline_core::onair::OnAir;
use streamline_core::routing::{Endpoint, NodeId};
use streamline_core::toasts::{Toast, Toasts};
use streamline_plugin_api::HostNode;
use streamline_plugin_host::ModuleLifecycle;
use tokio::runtime::Handle;
use tokio::task::spawn_blocking;

use crate::decks::Decks;
use crate::ui_messages;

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

/// Gives the name of what has this id, when that is known.
type NameOf = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct ConnectionMessages {
    on_air: Arc<OnAir>,
    toasts: Arc<Toasts>,
    language: &'static str,
    /// Known from when the plugin was first read.
    plugin_name: NameOf,
    /// Of the device that a Local Output window plays on.
    device_name: NameOf,
    /// The layout that was the active one the last time, by its id, with its ports.
    last: Mutex<Option<(String, Vec<AutomaticPort>)>>,
}

impl ConnectionMessages {
    pub fn new(
        on_air: Arc<OnAir>,
        toasts: Arc<Toasts>,
        language: &'static str,
        plugin_name: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
        device_name: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        ConnectionMessages {
            on_air,
            toasts,
            language,
            plugin_name: Box::new(plugin_name),
            device_name: Box::new(device_name),
            last: Mutex::new(None),
        }
    }

    /// Takes the active layout with the ports that the app connects in it. On air it tells which of
    /// them moved since the last time, unless it was another layout then: the user chose that.
    pub fn follow(&self, active: Option<&(Layout, Vec<AutomaticPort>)>) {
        let now = active.map(|(layout, ports)| (layout.id.clone(), ports.clone()));
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let before = mem::replace(&mut *last, now);
        let (Some((layout, ports)), Some((layout_id, before))) = (active, before) else {
            return;
        };
        if layout.id != layout_id || !self.on_air.is_on_air() {
            return;
        }
        let toast = match autoconnect::moved(&before, ports).as_slice() {
            [] => return,
            [port] => self.message(layout, port),
            moved => Toast::info("connections_moved").param("count", moved.len()),
        };
        self.toasts.raise(toast);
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
        let window = layout.instances.iter().find(|window| window.id == *id);
        let module_id = window.map_or(id, |window| &window.module_id);
        let name = match module_id.as_str() {
            DECK_MODULE_ID => text("module_deck"),
            LOCAL_OUTPUT_MODULE_ID => text("module_local_output"),
            MICROPHONE_MODULE_ID => text("module_microphone"),
            plugin => (self.plugin_name)(plugin).unwrap_or_else(|| plugin.to_owned()),
        };
        let own_title = window.map(|window| window.title.clone());
        let title = own_title
            .filter(|title| !title.is_empty())
            .or_else(|| (self.device_name)(id));
        match title {
            Some(title) => text("window_title")
                .replace("{name}", &name)
                .replace("{title}", &title),
            None => name,
        }
    }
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

    use super::*;
    use crate::decks::tests::{Rig, layout};
    use crate::module_switches::tests::lifecycle;

    const EFFECT: &str = "com.alice.effect";
    const JINGLES: &str = "com.alice.jingles";
    const MIXER: &str = "com.alice.mixer";
    const PHONES: &str = "phones";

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
            let store = Arc::new(Store::new(1));
            let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
            on_air.set("encoder", true);
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let names = |module_id: &str| (module_id == JINGLES).then(|| "Jingles".to_owned());
            let devices = |window_id: &str| (window_id == PHONES).then(|| "Headphones".to_owned());
            let messages =
                ConnectionMessages::new(Arc::clone(&on_air), toasts, language, names, devices);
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
                let mut text = ui_messages::text(self.messages.language, key);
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
    fn a_local_output_is_called_after_its_device_unless_it_has_a_name_of_its_own() {
        let to_output = vec![port("out", PortKind::Output, &[LOCAL_OUTPUT_MODULE_ID])];
        let mut plugins = plugins(&[JINGLES]);
        plugins
            .read
            .insert(JINGLES.to_owned(), plugin(true, to_output));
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
