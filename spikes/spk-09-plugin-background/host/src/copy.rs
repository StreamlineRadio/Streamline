//! Background work as a second copy of the plugin: another store, made from the same code, in a task of
//! its own.

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};

use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::AbortHandle;
use wasmtime::component::{Component, Instance, InstancePre, Linker, Resource, ResourceType};
use wasmtime::component::{ComponentNamedList, Lift, Lower, TypedFunc};
use wasmtime::{Store, StoreContextMut};

use crate::runtime::{Call, Marks, Pace, Plugin, QUEUE, State, link_probe, store};

pub const AT_MOST: usize = 8;

const COMMANDS: &str = "spike:background/commands";
const WORK: &str = "spike:background/background-work";
const LISTENER: &str = "spike:background/background-listener";

/// What the plugin itself needs to start copies.
pub struct Copies {
    pub pre: InstancePre<State>,
    pub plugin: mpsc::Sender<Call>,
    pub used: Arc<AtomicUsize>,
    pub marks: Marks,
    pub tasks: Handle,
    places: Arc<Semaphore>,
    pub pace: Pace,
}

/// One piece of work, which the plugin has. It is in the table of the plugin's store. So it stops when the
/// plugin drops it, and also when the store goes: after a crash, when the plugin is turned off or updated,
/// and when the app quits.
struct Work {
    task: AbortHandle,
    place: Arc<Place>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.task.abort();
        self.place.leave();
    }
}

/// One of the places for background work. It is free as soon as the work ended or the plugin dropped it,
/// so that a plugin can drop one and start the next in the same call. The copy itself goes a moment later.
struct Place(Mutex<Option<OwnedSemaphorePermit>>);

impl Place {
    fn leave(&self) {
        self.0.lock().unwrap().take();
    }
}

pub fn link(component: &Component) -> wasmtime::Result<InstancePre<State>> {
    let mut linker = Linker::new(component.engine());
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
    link_probe(&mut linker)?;
    linker
        .instance("spike:background/probe")?
        .func_wrap_async("wait", |_, (): ()| {
            Box::new(async { std::future::pending::<wasmtime::Result<()>>().await })
        })?;
    let mut background = linker.instance("spike:background/background")?;
    background.resource("work", ResourceType::host::<Work>(), |mut state, work| {
        state
            .data_mut()
            .table
            .delete(Resource::<Work>::new_own(work))?;
        Ok(())
    })?;
    background.func_wrap(
        "start",
        |mut state: StoreContextMut<'_, State>, job: (u32, u32, Vec<u8>)| {
            Ok((start(state.data_mut(), job),))
        },
    )?;
    background.func_wrap_async(
        "send",
        |state: StoreContextMut<'_, State>, (value,): (Vec<u8>,)| {
            let plugin = state.data().plugin.clone();
            Box::new(async move {
                if let Some(plugin) = plugin {
                    let _ = plugin.send(Call::Sent(value)).await;
                }
                Ok(())
            })
        },
    )?;
    linker.instantiate_pre(component)
}

fn start(state: &mut State, job: (u32, u32, Vec<u8>)) -> Result<Resource<Work>, String> {
    let copies = state
        .copies
        .as_ref()
        .ok_or("background work can't start other background work")?;
    let place = Arc::clone(&copies.places)
        .try_acquire_owned()
        .map_err(|_| format!("{AT_MOST} pieces of background work run already"))?;
    let place = Arc::new(Place(Mutex::new(Some(place))));
    let pre = copies.pre.clone();
    let plugin = copies.plugin.clone();
    let mut state_of_the_copy = State::new(
        copies.marks.clone(),
        Arc::clone(&copies.used),
        "the copy is gone",
    );
    state_of_the_copy.plugin = Some(plugin.clone());
    let pace = copies.pace;
    let place_of_the_task = Arc::clone(&place);
    let task = copies.tasks.spawn(async move {
        let end = match run(&pre, state_of_the_copy, pace, job).await {
            Ok(result) => Call::Ended(result.err()),
            Err(crash) => Call::Crashed(format!("{:#}", crash.root_cause())),
        };
        place_of_the_task.leave();
        let _ = plugin.send(end).await;
    });
    state
        .table
        .push(Work {
            task: task.abort_handle(),
            place,
        })
        .map_err(|err| err.to_string())
}

async fn run(
    pre: &InstancePre<State>,
    state: State,
    pace: Pace,
    job: (u32, u32, Vec<u8>),
) -> wasmtime::Result<Result<(), String>> {
    let mut guest = Guest::start(pre, state, pace).await?;
    let run = guest.function(WORK, "run")?;
    guest.call(run, job).await.map(|(result,)| result)
}

/// The code of the plugin with its memory.
struct Guest {
    store: Store<State>,
    instance: Instance,
}

impl Guest {
    async fn start(pre: &InstancePre<State>, state: State, pace: Pace) -> wasmtime::Result<Self> {
        let mut store = store(pre.component().engine(), state, pace);
        let time = Arc::clone(&store.data().time);
        let instance = time.measure(pre.instantiate_async(&mut store)).await?;
        Ok(Guest { store, instance })
    }

    fn function<Arguments, Results>(
        &mut self,
        interface: &str,
        name: &str,
    ) -> wasmtime::Result<TypedFunc<Arguments, Results>>
    where
        Arguments: ComponentNamedList + Lower,
        Results: ComponentNamedList + Lift,
    {
        let (instance, store) = (&self.instance, &mut self.store);
        let interface = instance.get_export_index(&mut *store, None, interface);
        let function = instance
            .get_export_index(&mut *store, interface.as_ref(), name)
            .ok_or_else(|| wasmtime::Error::msg(format!("it has no {name}")))?;
        instance.get_typed_func(store, function)
    }

    async fn call<Arguments, Results>(
        &mut self,
        function: TypedFunc<Arguments, Results>,
        arguments: Arguments,
    ) -> wasmtime::Result<Results>
    where
        Arguments: ComponentNamedList + Lower + Send + Sync + 'static,
        Results: ComponentNamedList + Lift + Send + Sync + 'static,
    {
        self.store.set_epoch_deadline(1);
        let time = Arc::clone(&self.store.data().time);
        time.measure(function.call_async(&mut self.store, arguments))
            .await
    }

    async fn ask<Arguments, T>(
        &mut self,
        interface: &str,
        name: &str,
        arguments: Arguments,
    ) -> wasmtime::Result<T>
    where
        Arguments: ComponentNamedList + Lower + Send + Sync + 'static,
        T: Lift + Send + Sync + 'static,
        (T,): ComponentNamedList + Lift,
    {
        let function = self.function(interface, name)?;
        self.call(function, arguments)
            .await
            .map(|(answer,): (T,)| answer)
    }
}

pub fn plugin(pre: InstancePre<State>, marks: Marks, tasks: &Handle, pace: Pace) -> Plugin {
    let (calls, mut queue) = mpsc::channel(QUEUE);
    let used = Arc::new(AtomicUsize::new(0));
    let mut state = State::new(marks.clone(), Arc::clone(&used), "the plugin is gone");
    state.copies = Some(Copies {
        pre: pre.clone(),
        plugin: calls.clone(),
        used: Arc::clone(&used),
        marks: marks.clone(),
        tasks: tasks.clone(),
        places: Arc::new(Semaphore::new(AT_MOST)),
        pace,
    });
    let task = tasks.spawn(async move {
        let mut guest = Guest::start(&pre, state, Pace::Command)
            .await
            .map_err(|crash| format!("{crash:#}"))?;
        marks.add("the plugin runs");
        while let Some(call) = queue.recv().await {
            if let Call::Crashed(crash) = call {
                return Err(format!("its background work crashed: {crash}"));
            }
            handle(&mut guest, call)
                .await
                .map_err(|crash| format!("{:#}", crash.root_cause()))?;
        }
        Ok(())
    });
    Plugin { used, calls, task }
}

async fn handle(guest: &mut Guest, call: Call) -> wasmtime::Result<()> {
    match call {
        Call::Start(job, reply) => {
            let _ = reply.send(guest.ask(COMMANDS, "start", (job,)).await?);
        }
        Call::Stop(reply) => {
            let stop = guest.function(COMMANDS, "stop")?;
            let _ = reply.send(guest.call(stop, ()).await?);
        }
        Call::Replace(job, reply) => {
            let _ = reply.send(guest.ask(COMMANDS, "replace", (job,)).await?);
        }
        Call::Ping(reply) => {
            let _ = reply.send(guest.ask(COMMANDS, "ping", ()).await?);
        }
        Call::Keep(mebibytes, reply) => {
            let _ = reply.send(guest.ask(COMMANDS, "keep", (mebibytes,)).await?);
        }
        Call::Heard(reply) => {
            let _ = reply.send(guest.ask(COMMANDS, "heard", ()).await?);
        }
        Call::Sent(value) => {
            let sent = guest.function(LISTENER, "sent")?;
            guest.call::<_, ()>(sent, (value,)).await?;
        }
        Call::Ended(error) => {
            let ended = guest.function(LISTENER, "ended")?;
            guest.call::<_, ()>(ended, (error,)).await?;
        }
        Call::Crashed(_) => {}
    }
    Ok(())
}
