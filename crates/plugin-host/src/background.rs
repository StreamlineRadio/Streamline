//! Background work of an instance, `streamline:host/background` (ADR 0011). It runs in a second copy of the
//! module: another store with the same compiled code, in a task of its own.
//!
//! The instance has its work in what the host keeps for it, so the work stops when the instance does,
//! whatever ends that. What the work sends and its end go to the instance through one queue, and the work
//! waits when it is full. A crash doesn't go through there, because the instance can be busy for long.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinHandle;
use wasmtime::component::{Linker, Resource, ResourceType};

use crate::host_api::streamline::host::background::Work;
use crate::logic::{InstanceState, Logic};
use crate::payload::MAX_PAYLOAD_BYTES;
use crate::runtime::{Crash, run_background_work};

const BACKGROUND: &str = "streamline:host/background@1.0.0";
pub(crate) const BACKGROUND_WORK: &str = "streamline:host/background-work@1.0.0";
pub(crate) const BACKGROUND_LISTENER: &str = "streamline:host/background-listener@1.0.0";

/// How much of it an instance has at once.
const AT_ONCE: usize = 8;
/// How many values of it an instance can keep, with those of work that ended. Then nothing starts.
const KEPT: usize = 4_096;
/// How much can wait for the instance to hear that it ended, also when it didn't start. One that starts
/// more in one call ends, because the host has all of it in its memory.
const UNHEARD: usize = 65_536;

/// What waits for an instance, of all its work together.
const QUEUE_CAPACITY: usize = 64;
const QUEUE_BYTES: usize = MAX_PAYLOAD_BYTES;

/// A copy of a module has this much more than it starts with, to be able to do anything.
const ROOM_TO_START: usize = 128 << 10;

/// What a copy has to do: the arguments of `run`.
pub(crate) type Job = (u32, u32, Vec<u8>);

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    let mut background = linker.instance(BACKGROUND)?;
    background.resource_async(
        "work",
        ResourceType::host::<Work>(),
        |mut store, work_id| {
            let dropped = match &mut store.data_mut().role {
                Role::Instance(works) => {
                    works.values -= 1;
                    works.unheard.remove(&work_id)
                }
                Role::BackgroundWork(_) => None,
            };
            Box::new(async move {
                if let Some(mut work) = dropped {
                    work.task.abort();
                    // Whatever the work does, this takes no time. Then the memory of its copy is free, and
                    // the instance knows which files it still has to wait for.
                    let _ = (&mut work.task).await;
                }
                Ok(())
            })
        },
    )?;
    background.func_wrap("[method]work.id", |_, (work,): (Resource<Work>,)| {
        Ok((work.rep(),))
    })?;
    background.func_wrap("start", |mut store, job: Job| {
        Ok((start(store.data_mut(), job)?,))
    })?;
    background.func_wrap_async("send", |store, (value,): (Vec<u8>,)| {
        let outbox = match &store.data().role {
            Role::BackgroundWork(outbox) => Ok(outbox.clone()),
            Role::Instance(_) => Err(wasmtime::Error::msg(
                "only background work can send something to its module",
            )),
        };
        Box::new(async move { Ok((outbox?.send(value).await,)) })
    })
}

/// What a copy of a module is there for.
pub(crate) enum Role {
    Instance(Works),
    BackgroundWork(Outbox),
}

/// The background work of an instance.
pub(crate) struct Works {
    logic: Logic,
    /// How many the instance didn't drop yet.
    values: usize,
    /// The ones of those that it didn't hear the end of yet.
    unheard: HashMap<u32, Unheard>,
    last_id: u32,
    /// Has a permit for each that can still start.
    places: Arc<Semaphore>,
    queue: mpsc::Sender<Heard>,
    room: Arc<Semaphore>,
    crashed: mpsc::Sender<Crash>,
    /// For the next number of a copy.
    next_number: Arc<AtomicU64>,
}

/// Dropping it stops the work.
struct Unheard {
    task: JoinHandle<()>,
    /// Work that didn't start has none.
    _place: Option<OwnedSemaphorePermit>,
}

impl Drop for Unheard {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// What the task of an instance gets of its background work.
pub(crate) struct Inbox {
    pub(crate) queue: mpsc::Receiver<Heard>,
    pub(crate) crashed: mpsc::Receiver<Crash>,
}

pub(crate) struct Heard {
    pub(crate) work_id: u32,
    pub(crate) what: What,
    /// For as long as it is there.
    _room: OwnedSemaphorePermit,
}

pub(crate) enum What {
    Sent(Vec<u8>),
    Ended(Result<(), String>),
}

impl Works {
    pub(crate) fn new(logic: Logic, next_number: Arc<AtomicU64>) -> (Self, Inbox) {
        let (queue, from_queue) = mpsc::channel(QUEUE_CAPACITY);
        let (crashed, has_crashed) = mpsc::channel(1);
        let works = Works {
            logic,
            values: 0,
            unheard: HashMap::new(),
            last_id: 0,
            places: Arc::new(Semaphore::new(AT_ONCE)),
            queue,
            room: Arc::new(Semaphore::new(QUEUE_BYTES)),
            crashed,
            next_number,
        };
        let inbox = Inbox {
            queue: from_queue,
            crashed: has_crashed,
        };
        (works, inbox)
    }

    /// Whether the instance still wants to hear this. After its end, work makes room for other work.
    pub(crate) fn wants(&mut self, heard: &Heard) -> bool {
        match heard.what {
            What::Sent(_) => self.unheard.contains_key(&heard.work_id),
            What::Ended(_) => self.unheard.remove(&heard.work_id).is_some(),
        }
    }
}

/// The way from background work to its instance.
#[derive(Clone)]
pub(crate) struct Outbox {
    work_id: u32,
    queue: mpsc::Sender<Heard>,
    room: Arc<Semaphore>,
}

impl Outbox {
    async fn send(&self, value: Vec<u8>) -> Result<(), ()> {
        if value.len() > MAX_PAYLOAD_BYTES {
            return Err(());
        }
        self.put(value.len(), What::Sent(value)).await;
        Ok(())
    }

    pub(crate) async fn end(&self, mut outcome: Result<(), String>) {
        if let Err(reason) = &mut outcome {
            reason.truncate(reason.floor_char_boundary(MAX_PAYLOAD_BYTES));
        }
        let bytes = outcome.as_ref().err().map_or(0, String::len);
        self.put(bytes, What::Ended(outcome)).await;
    }

    async fn put(&self, bytes: usize, what: What) {
        let bytes = u32::try_from(bytes).expect("it is at most MAX_PAYLOAD_BYTES");
        let room = Arc::clone(&self.room).acquire_many_owned(bytes).await;
        let heard = Heard {
            work_id: self.work_id,
            what,
            _room: room.expect("nobody closes it"),
        };
        // When the instance is gone, so is this work in a moment.
        let _ = self.queue.send(heard).await;
    }
}

fn start(caller: &mut InstanceState, job: Job) -> wasmtime::Result<Resource<Work>> {
    let works = caller.works()?;
    if works.unheard.len() >= UNHEARD {
        let problem =
            format!("the module starts over {UNHEARD} pieces of background work in one go");
        return Err(wasmtime::Error::msg(problem));
    }
    let keeps_too_many = works.values >= KEPT;
    works.values += 1;
    works.last_id += 1;
    let work_id = works.last_id;
    let number = works.next_number.fetch_add(1, Ordering::Relaxed);
    let outbox = Outbox {
        work_id,
        queue: works.queue.clone(),
        room: Arc::clone(&works.room),
    };
    let (logic, crashed) = (works.logic.clone(), works.crashed.clone());
    let place = Arc::clone(&works.places).try_acquire_owned().ok();
    let memory = if keeps_too_many {
        Err(
            "the module keeps 4096 values of background work, and has to drop those of work that ended",
        )
    } else if place.is_none() {
        Err("an instance can have 8 pieces of background work at once")
    } else {
        let memory = caller.memory.for_a_copy(job.2.len() + ROOM_TO_START);
        memory.ok_or("the instance has too little memory left for background work")
    };
    let place = place.filter(|_| memory.is_ok());
    let task = match memory {
        Ok(memory) => {
            let role = Role::BackgroundWork(outbox.clone());
            let state = caller.for_background_work(memory, role, number);
            tokio::spawn(async move {
                match run_background_work(&logic, state, job).await {
                    Ok(outcome) => outbox.end(outcome).await,
                    // The first one ends the instance already.
                    Err(crash) => drop(crashed.try_send(crash)),
                }
            })
        }
        Err(reason) => tokio::spawn(async move { outbox.end(Err(reason.to_owned())).await }),
    };
    let unheard = Unheard {
        task,
        _place: place,
    };
    caller.works()?.unheard.insert(work_id, unheard);
    Ok(Resource::new_own(work_id))
}

impl InstanceState {
    fn works(&mut self) -> wasmtime::Result<&mut Works> {
        match &mut self.role {
            Role::Instance(works) => Ok(works),
            Role::BackgroundWork(_) => Err(wasmtime::Error::msg(
                "background work can't start other background work",
            )),
        }
    }

    /// Ends background work that does what only its instance can.
    pub(crate) fn must_be_the_instance(&self, problem: &'static str) -> wasmtime::Result<()> {
        match self.role {
            Role::Instance(_) => Ok(()),
            Role::BackgroundWork(_) => Err(wasmtime::Error::msg(problem)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_reason_that_is_too_long_loses_its_end() {
        let (queue, mut inbox) = mpsc::channel(1);
        let outbox = Outbox {
            work_id: 1,
            queue,
            room: Arc::new(Semaphore::new(QUEUE_BYTES)),
        };

        outbox.end(Err("€".repeat(QUEUE_BYTES))).await;

        let What::Ended(Err(reason)) = inbox.recv().await.unwrap().what else {
            panic!("it ended with a reason");
        };
        assert_eq!(reason.len(), QUEUE_BYTES / 3 * 3);
    }
}
