//! There is no WASI for modules (ADR 0002), but the standard library of most languages is written for
//! it. So a module gets the few functions without which ordinary code ends it: printing, which a panic
//! does too, the seed of a hash map, and the time. It reads an environment without variables.
//!
//! A module that has any other function of WASI loads, and crashes when it calls one.

use std::hash::{BuildHasher, RandomState};
use std::time::{SystemTime, UNIX_EPOCH};

use wasmtime::component::types::ComponentItem;
use wasmtime::component::{
    Component, ComponentType, Linker, LinkerInstance, Lower, Resource, ResourceType,
};

use crate::logic::InstanceState;

/// How many bytes a module may print in one call, because nothing interrupts the host while it takes
/// them. In WASI a call with more than the host allows ends the module, and this is the number that the
/// functions which wait always have.
const MAX_WRITE: usize = 4_096;

/// Where a module prints. It is the only resource of WASI that a module can get, and there is nothing
/// behind it, so it doesn't matter how many it holds.
enum Output {}

#[derive(ComponentType, Lower)]
#[component(variant)]
enum StreamError {
    #[component(name = "last-operation-failed")]
    #[expect(dead_code, reason = "printing doesn't fail")]
    LastOperationFailed(Resource<Output>),
    #[component(name = "closed")]
    #[expect(dead_code, reason = "printing doesn't fail")]
    Closed,
}

#[derive(ComponentType, Lower)]
#[component(record)]
struct DateTime {
    seconds: u64,
    nanoseconds: u32,
}

pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    component: &Component,
) -> wasmtime::Result<()> {
    let engine = linker.engine().clone();
    for (import, item) in component.component_type().imports(&engine) {
        let ComponentItem::ComponentInstance(instance) = item.ty else {
            continue;
        };
        let Some(interface) = import.strip_prefix("wasi:") else {
            continue;
        };
        let interface = interface.split('@').next().unwrap_or(interface);
        let mut host = linker.instance(import)?;
        for (name, export) in instance.exports(&engine) {
            match export.ty {
                ComponentItem::ComponentFunc(_) => {
                    if !give(&mut host, interface, name)? {
                        refuse(&mut host, import, name)?;
                    }
                }
                ComponentItem::Resource(_) => {
                    host.resource(name, ResourceType::host::<Output>(), |_, _| Ok(()))?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// False when a module doesn't get the function.
fn give(
    host: &mut LinkerInstance<'_, InstanceState>,
    interface: &str,
    function: &str,
) -> wasmtime::Result<bool> {
    match (interface, function) {
        ("cli/environment", "get-environment") => {
            host.func_wrap(function, |_, ()| Ok((Vec::<(String, String)>::new(),)))?;
        }
        ("cli/environment", "get-arguments") => {
            host.func_wrap(function, |_, ()| Ok((Vec::<String>::new(),)))?;
        }
        ("cli/stdout", "get-stdout") | ("cli/stderr", "get-stderr") => {
            host.func_wrap(function, |_, ()| Ok((Resource::<Output>::new_own(0),)))?;
        }
        // Whoever prints asks whether it is a terminal, to choose when to write the lines.
        ("cli/terminal-stdout", "get-terminal-stdout")
        | ("cli/terminal-stderr", "get-terminal-stderr") => {
            host.func_wrap(function, |_, ()| Ok((None::<Resource<Output>>,)))?;
        }
        ("io/streams", "[method]output-stream.check-write") => {
            host.func_wrap(function, |_, (_,): (Resource<Output>,)| {
                Ok((Ok::<_, StreamError>(MAX_WRITE as u64),))
            })?;
        }
        (
            "io/streams",
            "[method]output-stream.write" | "[method]output-stream.blocking-write-and-flush",
        ) => host.func_wrap(
            function,
            |mut store, (_, bytes): (Resource<Output>, Vec<u8>)| {
                if bytes.len() > MAX_WRITE {
                    let problem = format!("the module prints over {MAX_WRITE} bytes in one call");
                    return Err(wasmtime::Error::msg(problem));
                }
                store.data_mut().log.print(&bytes);
                Ok((Ok::<_, StreamError>(()),))
            },
        )?,
        ("io/streams", "[method]output-stream.flush" | "[method]output-stream.blocking-flush") => {
            host.func_wrap(function, |_, (_,): (Resource<Output>,)| {
                Ok((Ok::<_, StreamError>(()),))
            })?
        }
        ("random/insecure-seed", "insecure-seed") => {
            host.func_wrap(function, |_, ()| Ok(((random(), random()),)))?;
        }
        ("clocks/wall-clock", "now") => host.func_wrap(function, |_, ()| {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            let now = now.unwrap_or_default();
            Ok((DateTime {
                seconds: now.as_secs(),
                nanoseconds: now.subsec_nanos(),
            },))
        })?,
        // From the start of the instance, because from anywhere else it would tell something more.
        ("clocks/monotonic-clock", "now") => host.func_wrap(function, |store, ()| {
            let elapsed = store.data().created.elapsed().as_nanos();
            Ok((u64::try_from(elapsed).unwrap_or(u64::MAX),))
        })?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn refuse(
    host: &mut LinkerInstance<'_, InstanceState>,
    import: &str,
    function: &str,
) -> wasmtime::Result<()> {
    let refused = format!("the module calls {import}#{function}, which a module doesn't get");
    host.func_new(function, move |_, _, _, _| {
        Err(wasmtime::Error::msg(refused.clone()))
    })
}

/// The keys of a new `RandomState` come from the system.
fn random() -> u64 {
    RandomState::new().hash_one(())
}
