//! Background work as a real thread in the plugin. The threads only run while the host runs the event
//! loop of the store, so the mailbox is read inside `run_concurrent`.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use tokio::runtime::Handle;
use tokio::sync::mpsc;
use wasmtime::component::{
    Accessor, Component, ComponentNamedList, Instance, InstancePre, Lift, Linker, Lower, TypedFunc,
};
use wasmtime::{Store, StoreContextMut};

use crate::runtime::{Call, Marks, Pace, Plugin, QUEUE, State, link_probe, store};

const COMMANDS: &str = "spike:background/commands";

/// How the host runs the plugin.
#[derive(Clone, Copy, PartialEq)]
pub enum Loop {
    /// As the app does now: a call at a time, and nothing in between.
    Now,
    /// The event loop of the store runs all the time.
    Concurrent,
}

pub fn link(component: &Component) -> wasmtime::Result<InstancePre<State>> {
    let mut linker = Linker::new(component.engine());
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
    wasmtime_wasi::p3::add_to_linker(&mut linker)?;
    link_probe(&mut linker)?;
    // As all host functions of the app are now.
    linker
        .instance("spike:background/probe")?
        .func_wrap_async("wait", |_, (): ()| {
            Box::new(async { std::future::pending::<wasmtime::Result<()>>().await })
        })?;
    linker
        .instance("spike:background/probe-for-threads")?
        .func_wrap_concurrent("wait", |_, (): ()| {
            Box::pin(async { std::future::pending::<wasmtime::Result<()>>().await })
        })?;
    linker.instantiate_pre(component)
}

struct Commands {
    start: TypedFunc<(String,), (Result<(), String>,)>,
    stop: TypedFunc<(), ()>,
    ping: TypedFunc<(), (u32,)>,
    keep: TypedFunc<(u32,), (bool,)>,
    heard: TypedFunc<(), (Vec<String>,)>,
}

impl Commands {
    fn new(instance: &Instance, store: &mut Store<State>) -> wasmtime::Result<Self> {
        Ok(Commands {
            start: function(instance, store, "start")?,
            stop: function(instance, store, "stop")?,
            ping: function(instance, store, "ping")?,
            keep: function(instance, store, "keep")?,
            heard: function(instance, store, "heard")?,
        })
    }
}

fn function<Arguments, Results>(
    instance: &Instance,
    store: &mut Store<State>,
    name: &str,
) -> wasmtime::Result<TypedFunc<Arguments, Results>>
where
    Arguments: ComponentNamedList + Lower,
    Results: ComponentNamedList + Lift,
{
    let interface = instance.get_export_index(&mut *store, None, COMMANDS);
    let function = instance
        .get_export_index(&mut *store, interface.as_ref(), name)
        .ok_or_else(|| wasmtime::Error::msg(format!("it has no {name}")))?;
    instance.get_typed_func(store, function)
}

pub fn plugin(
    pre: InstancePre<State>,
    marks: Marks,
    tasks: &Handle,
    pace: Pace,
    event_loop: Loop,
) -> Plugin {
    let (calls, mut queue) = mpsc::channel(QUEUE);
    let used = Arc::new(AtomicUsize::new(0));
    let state = State::new(marks.clone(), Arc::clone(&used), "the plugin is gone");
    let task = tasks.spawn(async move {
        let run = async {
            let mut store = store(pre.component().engine(), state, pace);
            let time = Arc::clone(&store.data().time);
            let instance = time.measure(pre.instantiate_async(&mut store)).await?;
            let commands = Commands::new(&instance, &mut store)?;
            marks.add("the plugin runs");
            match event_loop {
                Loop::Now => {
                    while let Some(call) = queue.recv().await {
                        store.set_epoch_deadline(1);
                        time.measure(handle(&mut store, &commands, call)).await?;
                    }
                    Ok(())
                }
                Loop::Concurrent => {
                    let all = async |accessor: &Accessor<State>| {
                        while let Some(call) = queue.recv().await {
                            handle_concurrently(accessor, &commands, call).await?;
                        }
                        Ok(())
                    };
                    time.measure(store.run_concurrent(all)).await?
                }
            }
        };
        run.await
            .map_err(|crash: wasmtime::Error| format!("{:#}", crash.root_cause()))
    });
    Plugin { used, calls, task }
}

async fn handle(store: &mut Store<State>, commands: &Commands, call: Call) -> wasmtime::Result<()> {
    match call {
        Call::Start(job, reply) => {
            let _ = reply.send(commands.start.call_async(store, (job,)).await?.0);
        }
        Call::Stop(reply) => {
            let _ = reply.send(commands.stop.call_async(store, ()).await?);
        }
        Call::Ping(reply) => {
            let _ = reply.send(commands.ping.call_async(store, ()).await?.0);
        }
        Call::Keep(mebibytes, reply) => {
            let _ = reply.send(commands.keep.call_async(store, (mebibytes,)).await?.0);
        }
        Call::Heard(reply) => {
            let _ = reply.send(commands.heard.call_async(store, ()).await?.0);
        }
        Call::Replace(..) | Call::Sent(_) | Call::Ended(_) | Call::Crashed(_) => {}
    }
    Ok(())
}

async fn handle_concurrently(
    accessor: &Accessor<State>,
    commands: &Commands,
    call: Call,
) -> wasmtime::Result<()> {
    accessor.with(|mut access| {
        use wasmtime::AsContextMut;
        let mut store: StoreContextMut<'_, State> = access.as_context_mut();
        store.set_epoch_deadline(1);
    });
    match call {
        Call::Start(job, reply) => {
            let _ = reply.send(commands.start.call_concurrent(accessor, (job,)).await?.0);
        }
        Call::Stop(reply) => {
            let _ = reply.send(commands.stop.call_concurrent(accessor, ()).await?);
        }
        Call::Ping(reply) => {
            let _ = reply.send(commands.ping.call_concurrent(accessor, ()).await?.0);
        }
        Call::Keep(mebibytes, reply) => {
            let _ = reply.send(
                commands
                    .keep
                    .call_concurrent(accessor, (mebibytes,))
                    .await?
                    .0,
            );
        }
        Call::Heard(reply) => {
            let _ = reply.send(commands.heard.call_concurrent(accessor, ()).await?.0);
        }
        Call::Replace(..) | Call::Sent(_) | Call::Ended(_) | Call::Crashed(_) => {}
    }
    Ok(())
}
