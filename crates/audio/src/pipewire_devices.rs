//! What PipeWire says of its devices that cpal leaves out: which nodes are the default ones, which
//! ones record, and that something changed. cpal only offers aliases that follow the default, and
//! SPK-02 binds to the node itself. It also lists what other programs record as if they were
//! inputs, and its list never changes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use pipewire::context::ContextRc;
use pipewire::core::{CoreRc, Listener as CoreListener, PW_ID_CORE};
use pipewire::keys;
use pipewire::loop_::Timeout;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::registry::{Listener as RegistryListener, RegistryRc};
use pipewire::types::ObjectType;

use crate::device::OPEN_TIMEOUT;
use crate::device_list::Serials;

const METADATA_NAME: &str = "metadata.name";
const DEFAULT_METADATA: &str = "default";
const DEFAULT_SINK: &str = "default.audio.sink";
const DEFAULT_SOURCE: &str = "default.audio.source";

/// A connection to PipeWire that hears about every device. Keep it on the thread that made it.
pub(crate) struct PipewireDevices {
    heard: Rc<Heard>,
    // The listeners go before what they listen to.
    _registry_listener: RegistryListener,
    _core_listener: CoreListener,
    _registry: RegistryRc,
    _core: CoreRc,
    main_loop: MainLoopRc,
}

#[derive(Default)]
struct Heard {
    /// The values of the defaults, JSON such as `{"name":"<node name>"}`.
    default_sink: RefCell<Option<String>>,
    default_source: RefCell<Option<String>>,
    /// By the id of the node, which goes away with it.
    devices: RefCell<HashMap<u32, DeviceNode>>,
    has_changed: Cell<bool>,
    /// The bound metadata only sends its properties while the proxy and its listener live.
    metadata: RefCell<Option<(MetadataListener, Metadata)>>,
}

struct DeviceNode {
    name: String,
    /// Another one for every node, while PipeWire uses the ids of nodes again.
    serial: Option<u64>,
    records: bool,
}

impl Heard {
    fn property(&self, key: Option<&str>, value: Option<&str>) {
        let default = match key {
            Some(DEFAULT_SINK) => &self.default_sink,
            Some(DEFAULT_SOURCE) => &self.default_source,
            _ => return,
        };
        default.replace(value.map(str::to_owned));
        self.has_changed.set(true);
    }

    fn node(&self, id: u32, serial: Option<&str>, name: &str, media_class: &str) {
        // The rest are the streams of programs.
        if !media_class.starts_with("Audio/") {
            return;
        }
        let device = DeviceNode {
            name: name.to_owned(),
            serial: serial.and_then(|serial| serial.parse().ok()),
            records: records(media_class),
        };
        self.devices.borrow_mut().insert(id, device);
        self.has_changed.set(true);
    }

    /// Of nodes with the same name the oldest, which is the one that cpal opens.
    fn serials(&self) -> HashMap<String, u64> {
        let mut serials = HashMap::new();
        for device in self.devices.borrow().values() {
            let Some(serial) = device.serial else {
                continue;
            };
            serials
                .entry(device.name.clone())
                .and_modify(|oldest: &mut u64| *oldest = serial.min(*oldest))
                .or_insert(serial);
        }
        serials
    }

    fn removed(&self, id: u32) {
        if self.devices.borrow_mut().remove(&id).is_some() {
            self.has_changed.set(true);
        }
    }
}

fn records(media_class: &str) -> bool {
    matches!(
        media_class,
        "Audio/Source" | "Audio/Source/Virtual" | "Audio/Duplex"
    )
}

impl PipewireDevices {
    /// Connects, and waits until PipeWire has told what it has. `None` when it isn't there, or
    /// doesn't answer within `OPEN_TIMEOUT`.
    pub(crate) fn connect() -> Option<Self> {
        pipewire::init();
        let main_loop = MainLoopRc::new(None).ok()?;
        let context = ContextRc::new(&main_loop, None).ok()?;
        let core = context.connect_rc(None).ok()?;
        let registry = core.get_registry_rc().ok()?;

        let heard = Rc::new(Heard::default());
        // Every sync answers in order, so the last one sent is done once the answers to the
        // earlier requests are in: first the list of globals, then the properties of the bound
        // metadata.
        let last_sync = Rc::new(Cell::new(core.sync(0).ok()?));
        let has_answered = Rc::new(Cell::new(false));

        let core_listener = core
            .add_listener_local()
            .done({
                let main_loop = main_loop.clone();
                let last_sync = Rc::clone(&last_sync);
                let has_answered = Rc::clone(&has_answered);
                move |id, seq| {
                    if id == PW_ID_CORE && seq == last_sync.get() {
                        has_answered.set(true);
                        main_loop.quit();
                    }
                }
            })
            .error({
                let main_loop = main_loop.clone();
                let heard = Rc::clone(&heard);
                move |id, _seq, _code, _message| {
                    // The connection is gone, so nothing is heard from here on.
                    if id == PW_ID_CORE {
                        heard.has_changed.set(true);
                        main_loop.quit();
                    }
                }
            })
            .register();
        let registry_listener = registry
            .add_listener_local()
            .global({
                let core = core.clone();
                let registry = registry.clone();
                let heard = Rc::clone(&heard);
                move |global| {
                    let Some(props) = global.props else {
                        return;
                    };
                    if global.type_ == ObjectType::Node {
                        if let (Some(name), Some(media_class)) =
                            (props.get(*keys::NODE_NAME), props.get(*keys::MEDIA_CLASS))
                        {
                            let serial = props.get(*keys::OBJECT_SERIAL);
                            heard.node(global.id, serial, name, media_class);
                        }
                        return;
                    }
                    let is_default = global.type_ == ObjectType::Metadata
                        && props.get(METADATA_NAME) == Some(DEFAULT_METADATA);
                    if !is_default {
                        return;
                    }
                    let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
                        return;
                    };
                    let listener = metadata
                        .add_listener_local()
                        .property({
                            // The listener is in `heard` itself.
                            let heard = Rc::downgrade(&heard);
                            move |_subject, key, _type, value| {
                                if let Some(heard) = heard.upgrade() {
                                    heard.property(key, value);
                                }
                                0
                            }
                        })
                        .register();
                    heard.metadata.replace(Some((listener, metadata)));
                    if let Ok(seq) = core.sync(0) {
                        last_sync.set(seq);
                    }
                }
            })
            .global_remove({
                let heard = Rc::clone(&heard);
                move |id| heard.removed(id)
            })
            .register();

        let timeout = main_loop.loop_().add_timer({
            let main_loop = main_loop.clone();
            move |_expirations| main_loop.quit()
        });
        timeout
            .update_timer(Some(OPEN_TIMEOUT), None)
            .into_result()
            .ok()?;
        main_loop.run();
        drop(timeout);

        heard.has_changed.set(false);
        has_answered.get().then_some(Self {
            heard,
            _registry_listener: registry_listener,
            _core_listener: core_listener,
            _registry: registry,
            _core: core,
            main_loop,
        })
    }

    /// Whether a device came or went, or the default changed, since `connect`. Also when PipeWire
    /// itself went away. It reads what PipeWire sent meanwhile, and waits for nothing.
    pub(crate) fn has_changed(&self) -> bool {
        self.main_loop
            .loop_()
            .iterate(Timeout::Finite(Duration::ZERO));
        self.heard.has_changed.get()
    }

    pub(crate) fn default_sink(&self) -> Option<String> {
        self.heard.default_sink.borrow().clone()
    }

    pub(crate) fn default_source(&self) -> Option<String> {
        self.heard.default_source.borrow().clone()
    }

    /// The serials of the nodes. cpal goes by their name alone, for an output and for an input.
    pub(crate) fn serials(&self) -> Serials {
        let serials = self.heard.serials();
        Serials {
            outputs: serials.clone(),
            inputs: serials,
        }
    }

    /// Whether the node records, as a microphone does.
    pub(crate) fn is_input(&self, node_name: &str) -> bool {
        self.heard
            .devices
            .borrow()
            .values()
            .any(|device| device.records && device.name == node_name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphones_and_duplex_devices_record_and_sinks_do_not() {
        for media_class in ["Audio/Source", "Audio/Duplex", "Audio/Source/Virtual"] {
            assert!(records(media_class), "{media_class}");
        }
        for media_class in ["Audio/Sink", "Audio/Sink/Internal", "Audio/Source/Internal"] {
            assert!(!records(media_class), "{media_class}");
        }
    }

    #[test]
    fn a_device_that_comes_or_goes_is_a_change() {
        let heard = Heard::default();

        heard.node(40, None, "microphone", "Audio/Source");
        assert!(heard.has_changed.take());

        heard.removed(40);
        assert!(heard.has_changed.take());
        assert!(heard.devices.borrow().is_empty());
    }

    #[test]
    fn a_device_that_is_plugged_in_again_has_another_serial() {
        let heard = Heard::default();
        let serial = |heard: &Heard| heard.serials().get("microphone").copied();

        heard.node(40, Some("70"), "microphone", "Audio/Source");
        assert_eq!(serial(&heard), Some(70));

        heard.removed(40);
        assert_eq!(serial(&heard), None);
        heard.node(40, Some("77"), "microphone", "Audio/Source");
        assert_eq!(serial(&heard), Some(77));

        // cpal opens the first of two with the same name.
        heard.node(39, Some("82"), "microphone", "Audio/Source");
        assert_eq!(serial(&heard), Some(77));
    }

    #[test]
    fn a_program_that_plays_or_records_is_no_change() {
        let heard = Heard::default();

        heard.node(41, None, "browser", "Stream/Output/Audio");
        heard.node(42, None, "recorder", "Stream/Input/Audio");
        heard.removed(41);

        assert!(!heard.has_changed.get());
        assert!(heard.devices.borrow().is_empty());
    }

    #[test]
    fn a_new_default_is_a_change_and_other_metadata_is_not() {
        let heard = Heard::default();

        heard.property(Some("default.configured.audio.sink"), Some("{}"));
        assert!(!heard.has_changed.get());

        heard.property(Some(DEFAULT_SINK), Some(r#"{"name":"speakers"}"#));
        assert!(heard.has_changed.take());
        assert_eq!(
            heard.default_sink.borrow().as_deref(),
            Some(r#"{"name":"speakers"}"#)
        );

        heard.property(Some(DEFAULT_SOURCE), Some(r#"{"name":"microphone"}"#));
        assert!(heard.has_changed.take());
        heard.property(Some(DEFAULT_SOURCE), None);
        assert!(heard.has_changed.take());
        assert_eq!(heard.default_source.borrow().as_deref(), None);
    }
}
