//! PipeWire's default sink, read from its `default` metadata. cpal only offers the
//! `output_default` alias that follows the default sink, and SPK-02 binds to the node itself.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use pipewire::context::ContextRc;
use pipewire::core::PW_ID_CORE;
use pipewire::main_loop::MainLoopRc;
use pipewire::metadata::{Metadata, MetadataListener};
use pipewire::types::ObjectType;

const METADATA_NAME: &str = "metadata.name";
const DEFAULT_METADATA: &str = "default";
const DEFAULT_SINK: &str = "default.audio.sink";
/// The same bound as `OPEN_TIMEOUT`: a daemon that doesn't answer doesn't hold up the open.
const READ_TIMEOUT: Duration = Duration::from_secs(2);

/// The value of `default.audio.sink`, JSON such as `{"name":"<node name>"}`. `None` without a
/// default sink, or when PipeWire doesn't answer within the timeout. Call it while a cpal PipeWire
/// host is alive: cpal deinitialises PipeWire once its last host is gone.
pub(crate) fn default_sink() -> Option<String> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None).ok()?;
    let context = ContextRc::new(&main_loop, None).ok()?;
    let core = context.connect_rc(None).ok()?;
    let registry = core.get_registry_rc().ok()?;

    let sink = Rc::new(RefCell::new(None));
    // The bound metadata only sends its properties while the proxy and its listener live.
    let bound: Rc<RefCell<Option<(Metadata, MetadataListener)>>> = Rc::default();
    // Every sync answers in order, so the last one sent is done once the answers to the earlier
    // requests are in: first the list of globals, then the properties of the bound metadata.
    let last_sync = Rc::new(Cell::new(core.sync(0).ok()?));

    let _core_listener = core
        .add_listener_local()
        .done({
            let main_loop = main_loop.clone();
            let last_sync = Rc::clone(&last_sync);
            move |id, seq| {
                if id == PW_ID_CORE && seq == last_sync.get() {
                    main_loop.quit();
                }
            }
        })
        .register();
    let _registry_listener = registry
        .add_listener_local()
        .global({
            let core = core.clone();
            let registry = registry.clone();
            let sink = Rc::clone(&sink);
            let bound = Rc::clone(&bound);
            let last_sync = Rc::clone(&last_sync);
            move |global| {
                let is_default = global.type_ == ObjectType::Metadata
                    && global
                        .props
                        .is_some_and(|props| props.get(METADATA_NAME) == Some(DEFAULT_METADATA));
                if !is_default {
                    return;
                }
                let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
                    return;
                };
                let sink = Rc::clone(&sink);
                let listener = metadata
                    .add_listener_local()
                    .property(move |_subject, key, _type, value| {
                        if key == Some(DEFAULT_SINK) {
                            *sink.borrow_mut() = value.map(str::to_owned);
                        }
                        0
                    })
                    .register();
                *bound.borrow_mut() = Some((metadata, listener));
                if let Ok(seq) = core.sync(0) {
                    last_sync.set(seq);
                }
            }
        })
        .register();

    let timeout = main_loop.loop_().add_timer({
        let main_loop = main_loop.clone();
        move |_expirations| main_loop.quit()
    });
    timeout
        .update_timer(Some(READ_TIMEOUT), None)
        .into_result()
        .ok()?;
    main_loop.run();

    sink.take()
}
