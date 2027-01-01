//! The three points, and what happens at the end of a plugin.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use wasmtime::component::{Component, InstancePre};

use crate::runtime::{Marked, Marks, Pace, Plugin, Runtime, State, marks, silent_server};
use crate::stats::Times;
#[cfg(feature = "threads")]
use crate::threads::{self, Loop};
use crate::{copy, engine_of};

const NEVER: Duration = Duration::from_secs(2);
const PINGS: usize = 200;

/// One way to run background work.
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    Copy,
    /// A thread, in the app as it is.
    #[cfg(feature = "threads")]
    ThreadsNow,
    /// A thread, in an app that runs the event loop of the store all the time.
    #[cfg(feature = "threads")]
    Threads,
}

pub struct Setup {
    way: Way,
    pub pre: InstancePre<State>,
    pub runtime: Runtime,
    pub marks: Marks,
    pub marked: Marked,
    pub server: SocketAddr,
}

impl Setup {
    pub async fn new(way: Way, component: &Component) -> wasmtime::Result<Self> {
        let pre = match way {
            Way::Copy => copy::link(component)?,
            #[cfg(feature = "threads")]
            _ => threads::link(component)?,
        };
        let (marks, marked) = marks();
        let server = silent_server(marks.clone()).await;
        let runtime = Runtime::start(component.engine().clone());
        Ok(Setup {
            way,
            pre,
            runtime,
            marks,
            marked,
            server,
        })
    }

    pub fn plugin(&self, pace: Pace) -> Plugin {
        let (pre, marks, tasks) = (self.pre.clone(), self.marks.clone(), &self.runtime.tasks);
        match self.way {
            Way::Copy => copy::plugin(pre, marks, tasks, pace),
            #[cfg(feature = "threads")]
            Way::ThreadsNow => threads::plugin(pre, marks, tasks, pace, Loop::Now),
            #[cfg(feature = "threads")]
            Way::Threads => threads::plugin(pre, marks, tasks, pace, Loop::Concurrent),
        }
    }
}

/// Whether the plugin can start a thread at all.
pub async fn spawn(way: Way, file: &str) -> wasmtime::Result<()> {
    let setup = Setup::new(way, &engine_of(way, file)?).await?;
    let plugin = setup.plugin(Pace::Full);
    println!("{}", said(plugin.start("return", setup.server).await));
    Ok(())
}

/// Starts work, sends commands while it runs, and stops it.
pub async fn points(way: Way, file: &str) -> wasmtime::Result<()> {
    let component = engine_of(way, file)?;
    let mut works = vec![
        ("sleep", Pace::Full),
        ("read", Pace::Full),
        ("wait for the app", Pace::Full),
        ("play", Pace::HalfACore),
        ("compute", Pace::HalfACore),
        ("compute", Pace::Full),
    ];
    if way != Way::Copy {
        works.insert(3, ("wait for the app, as async", Pace::Full));
    }
    for (work, pace) in works {
        let mut setup = Setup::new(way, &component).await?;
        let mut plugin = setup.plugin(pace);
        println!(
            "\n## {work}{}",
            if pace == Pace::Full {
                ""
            } else {
                ", at most half a core"
            }
        );
        let started = tokio::time::timeout(NEVER, plugin.start(work, setup.server)).await;
        println!("start: {}", said(started.ok()));
        let began = setup.marked.when("the work began", NEVER).await;
        println!("it began: {}", began.is_some());
        if work == "read" {
            let connected = setup
                .marked
                .when("the server has a connection", NEVER)
                .await;
            println!("it is connected: {}", connected.is_some());
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let rounds = setup
            .marked
            .all()
            .iter()
            .filter(|mark| *mark == "a round")
            .count();
        if work == "play" {
            println!("rounds of 100 ms in the first second, without commands: {rounds}");
        }

        let mut times = Times::default();
        let mut unanswered = 0;
        for _ in 0..PINGS {
            let asked = Instant::now();
            match tokio::time::timeout(NEVER, plugin.ping()).await {
                Ok(Some(_)) => times.add(asked.elapsed()),
                Ok(None) => {
                    println!("the plugin is gone: {:?}", end_of(&mut plugin.task).await);
                    break;
                }
                Err(_) => {
                    unanswered += 1;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        println!(
            "commands meanwhile: {times}{}",
            if unanswered > 0 {
                ", and then none in 2 s"
            } else {
                ""
            }
        );

        setup.marked.all();
        let asked = Instant::now();
        let stopped = tokio::time::timeout(NEVER, plugin.stop()).await;
        println!("stop: {}", said(stopped.ok().flatten().ok_or("no answer")));
        let gone = match way {
            Way::Copy => "the copy is gone",
            #[cfg(feature = "threads")]
            _ => "the work ended",
        };
        let gone = setup.marked.when(gone, NEVER).await;
        println!("the work is gone after: {}", after(asked, gone));
        if work == "read" {
            let closed = setup.marked.when("the connection is closed", NEVER).await;
            println!("the connection is closed after: {}", after(asked, closed));
        }
        let after_it = tokio::time::timeout(NEVER, plugin.ping()).await;
        println!(
            "a command after it: {}",
            said(after_it.ok().flatten().ok_or("no answer"))
        );
        let mut others = setup.marked.all();
        others.retain(|mark| mark != "a round");
        println!("what else happened: {others:?}");
        drop(plugin);
        setup.runtime.shutdown();
    }
    Ok(())
}

pub fn said<T: std::fmt::Debug>(answer: T) -> String {
    format!("{answer:?}")
}

pub fn after(asked: Instant, when: Option<Instant>) -> String {
    match when {
        Some(when) => format!("{:.2?}", when.saturating_duration_since(asked)),
        None => "still there after 2 s".to_owned(),
    }
}

pub async fn end_of(task: &mut tokio::task::JoinHandle<Result<(), String>>) -> String {
    match tokio::time::timeout(NEVER, task).await {
        Ok(Ok(end)) => format!("{end:?}"),
        Ok(Err(err)) => format!("{err}"),
        Err(_) => "it still runs".to_owned(),
    }
}
