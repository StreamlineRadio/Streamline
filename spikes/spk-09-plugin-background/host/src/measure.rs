//! How long it takes to load a plugin and to start background work, and the memory of it. Every run is a
//! process of its own.

use std::fs;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use wasmtime::component::Component;

use crate::copy::AT_MOST;
use crate::engine_of;
use crate::points::{Setup, Way};
use crate::runtime::{Pace, Plugin, engine, store};
use crate::stats::Times;

const SOON: Duration = Duration::from_secs(10);
const CALLS: u32 = 200_000;

/// What the process that compiles does in the app, without its limits.
pub fn compile(way: Way, file: &str, cached: &str) -> wasmtime::Result<()> {
    fs::write(cached, engine_of(way, file)?.serialize()?)?;
    Ok(())
}

/// Prints a line for each number: its name, the number and the unit.
pub async fn once(
    way: Way,
    way_name: &str,
    file: &str,
    cached: &str,
    cold: bool,
) -> wasmtime::Result<()> {
    let began = Instant::now();
    if cold {
        let status = Command::new(std::env::current_exe()?)
            .args(["compile", way_name, file, cached])
            .env("RAYON_NUM_THREADS", "4")
            .status()?;
        assert!(status.success());
    }
    let engine = engine(way != Way::Copy);
    let code = fs::read(cached)?;
    // SAFETY: the same program made the file.
    let component = unsafe { Component::deserialize(&engine, &code) }?;
    drop(code);
    print("load", began.elapsed());

    let mut setup = Setup::new(way, &component).await?;
    let began = Instant::now();
    let plugin = setup.plugin(Pace::Command);
    let runs = setup.marked.when("the plugin runs", SOON).await.unwrap();
    print("start of the plugin", runs - began);
    plugin.ping().await.unwrap();

    let without = Memory::now(&plugin);
    print("first start of work", start(&plugin, &mut setup, "").await);
    settled(&mut setup).await;
    let with_one = Memory::now(&plugin);
    let mut times = Times::default();
    for _ in 1..AT_MOST {
        times.add(start(&plugin, &mut setup, "").await);
        settled(&mut setup).await;
    }
    print("later start of work", times.median());
    let with_all = Memory::now(&plugin);
    plugin.stop().await.unwrap();

    println!("plugin, memory of the app\t{}\tKiB", without.of_the_app);
    println!("plugin, counted\t{}\tKiB", without.counted);
    let more = |memory: &Memory| {
        (
            memory.of_the_app - without.of_the_app,
            memory.counted - without.counted,
        )
    };
    let (of_the_app, counted) = more(&with_one);
    println!("1 piece of work, memory of the app\t{of_the_app}\tKiB");
    println!("1 piece of work, counted\t{counted}\tKiB");
    let (of_the_app, counted) = more(&with_all);
    println!("8 pieces of work, memory of the app\t{of_the_app}\tKiB");
    println!("8 pieces of work, counted\t{counted}\tKiB");

    if way == Way::Copy {
        let extra = "a".repeat(1 << 20);
        let time = start(&plugin, &mut setup, &extra).await;
        print("start of work with a value of 1 MiB", time);
    }
    drop(plugin);
    setup.runtime.shutdown();
    Ok(())
}

/// From the command until the function runs.
async fn start(plugin: &Plugin, setup: &mut Setup, extra: &str) -> Duration {
    let asked = Instant::now();
    plugin
        .start_with("settle", setup.server, extra)
        .await
        .unwrap();
    let began = setup.marked.when("the work began", SOON).await.unwrap();
    began - asked
}

async fn settled(setup: &mut Setup) {
    setup
        .marked
        .when("the work has settled", SOON)
        .await
        .unwrap();
    // Until its thread or copy waits.
    tokio::time::sleep(Duration::from_millis(5)).await;
}

fn print(name: &str, time: Duration) {
    println!("{name}\t{:.1}\tus", time.as_secs_f64() * 1e6);
}

struct Memory {
    /// What only this process has in memory, in KiB.
    of_the_app: i64,
    /// What the limit of 128 MiB counts.
    counted: i64,
}

impl Memory {
    fn now(plugin: &Plugin) -> Self {
        let rollup = fs::read_to_string("/proc/self/smaps_rollup").unwrap();
        let of_the_app = rollup
            .lines()
            .filter(|line| line.starts_with("Private_Clean") || line.starts_with("Private_Dirty"))
            .map(|line| {
                line.split_whitespace()
                    .nth(1)
                    .unwrap()
                    .parse::<i64>()
                    .unwrap()
            })
            .sum();
        Memory {
            of_the_app,
            counted: plugin.used.load(Ordering::Relaxed) as i64 / 1024,
        }
    }
}

/// What a command costs without the mailbox. An engine that can do threads makes every call of every
/// plugin dearer.
pub async fn calls(way: Way, file: &str) -> wasmtime::Result<()> {
    let component = engine_of(way, file)?;
    let setup = Setup::new(way, &component).await?;
    let mut times = Times::default();
    for _ in 0..25 {
        let state = crate::runtime::State::new(setup.marks.clone(), Default::default(), "");
        let mut store = store(component.engine(), state, Pace::Command);
        let instance = setup.pre.instantiate_async(&mut store).await?;
        let commands = instance.get_export_index(&mut store, None, "spike:background/commands");
        let ping = instance
            .get_export_index(&mut store, commands.as_ref(), "ping")
            .unwrap();
        let ping = instance.get_typed_func::<(), (u32,)>(&mut store, ping)?;
        let began = Instant::now();
        for _ in 0..CALLS {
            store.set_epoch_deadline(1 << 40);
            ping.call_async(&mut store, ()).await?;
        }
        times.add(began.elapsed() / CALLS);
    }
    println!("a command: {times}");
    Ok(())
}
