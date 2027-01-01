//! A plugin that does one thing in the background. Its commands are the same with real threads and with
//! a second copy; only `background` differs.

use std::cell::RefCell;
use std::error::Error;
use std::io::Read;
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[cfg_attr(feature = "threads", path = "threads.rs")]
#[cfg_attr(not(feature = "threads"), path = "copy.rs")]
mod background;
#[cfg(feature = "large")]
mod large;

#[cfg(feature = "threads")]
wit_bindgen::generate!({ path: "../wit", world: "with-threads", sync: true });
#[cfg(not(feature = "threads"))]
wit_bindgen::generate!({ path: "../wit", world: "with-copy" });

use exports::spike::background::commands;
use spike::background::probe;

thread_local! {
    static PLUGIN: RefCell<Plugin> = RefCell::default();
}

#[derive(Default)]
struct Plugin {
    working: Vec<background::Background>,
    pings: u32,
    kept: Vec<u8>,
}

/// What goes to the background work, like the address of a stream in a real plugin.
#[derive(Serialize, Deserialize)]
struct Job {
    work: String,
    server: String,
    /// Only to make the value larger.
    #[serde(default)]
    extra: String,
}

struct Guest;

impl commands::Guest for Guest {
    fn start(job: String) -> Result<(), String> {
        let job: Job = serde_json::from_str(&job).map_err(|err| err.to_string())?;
        let working = background::start(work_in_the_background, job)?;
        PLUGIN.with_borrow_mut(|plugin| plugin.working.push(working));
        Ok(())
    }

    fn stop() {
        PLUGIN.with_borrow_mut(|plugin| plugin.working.clear());
    }

    fn replace(job: String) -> Result<(), String> {
        Self::stop();
        Self::start(job)
    }

    fn ping() -> u32 {
        PLUGIN.with_borrow_mut(|plugin| {
            plugin.pings += 1;
            plugin.pings
        })
    }

    fn keep(mebibytes: u32) -> bool {
        PLUGIN.with_borrow_mut(|plugin| {
            let has_room = plugin
                .kept
                .try_reserve_exact((mebibytes as usize) << 20)
                .is_ok();
            if has_room {
                plugin.kept.resize((mebibytes as usize) << 20, 1);
            }
            has_room
        })
    }

    fn heard() -> Vec<String> {
        background::heard()
    }
}

/// Says when the work is over in the plugin itself, and not only for the host.
struct Ending;

impl Drop for Ending {
    fn drop(&mut self) {
        probe::mark("the work ended");
    }
}

fn work_in_the_background(job: Job) -> Result<(), Box<dyn Error>> {
    let _ending = Ending;
    probe::mark("the work began");
    if !job.extra.is_empty() {
        probe::mark(&format!("the work has {} bytes", job.extra.len()));
    }
    match job.work.as_str() {
        "return" => {}
        "sleep" => thread::sleep(Duration::from_secs(3600)),
        // What a plugin of this size would do first, so that it has the memory of it.
        "settle" => {
            #[cfg(feature = "large")]
            large::use_everything("1 + 1");
            probe::mark("the work has settled");
            thread::sleep(Duration::from_secs(3600));
        }
        "read" => {
            let mut server = TcpStream::connect(job.server)?;
            probe::mark("the work is connected");
            server.read_exact(&mut [0])?;
        }
        "wait for the app" => probe::wait(),
        #[cfg(feature = "threads")]
        "wait for the app, as async" => spike::background::probe_for_threads::wait(),
        "compute" => loop {
            std::hint::spin_loop();
        },
        // As a decoder that is well ahead: 5 ms of work, and then it waits for room.
        "play" => loop {
            let until = Instant::now() + Duration::from_millis(5);
            while Instant::now() < until {}
            probe::mark("a round");
            thread::sleep(Duration::from_millis(95));
        },
        "fail" => return Err("the server said no".into()),
        "panic" => panic!("a mistake in the work"),
        "keep 64 MiB" => {
            let kept = vec![1_u8; 64 << 20];
            probe::mark(&format!("the work keeps {} bytes", kept.len()));
            thread::sleep(Duration::from_secs(3600));
        }
        other => return Err(format!("there is no work {other}").into()),
    }
    Ok(())
}

export!(Guest);
