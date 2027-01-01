//! What happens when background work of a second copy ends, and what the copies share.

use std::time::{Duration, Instant};

use cpu_time::ProcessTime;

use crate::copy::AT_MOST;
use crate::engine_of;
use crate::points::{Setup, Way, after, end_of, said};
use crate::runtime::{Pace, Plugin};
use crate::stats::Times;

const SOON: Duration = Duration::from_secs(2);

pub async fn ends(way: Way, file: &str) -> wasmtime::Result<()> {
    let component = engine_of(way, file)?;

    println!("## the work ends by itself, or with an error");
    let mut setup = Setup::new(way, &component).await?;
    let plugin = setup.plugin(Pace::HalfACore);
    for work in ["return", "fail", "something else"] {
        println!(
            "start {work}: {}",
            said(plugin.start(work, setup.server).await)
        );
        setup.marked.when("the copy is gone", SOON).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
        println!("the plugin heard: {}", said(plugin.heard().await));
    }

    println!("\n## the work crashes");
    let mut plugin = plugin;
    println!("start: {}", said(plugin.start("panic", setup.server).await));
    println!("the plugin: {}", end_of(&mut plugin.task).await);

    println!("\n## one more than fits");
    let plugin = setup.plugin(Pace::HalfACore);
    start_all(&plugin, &setup).await;
    println!(
        "number {}: {}",
        AT_MOST + 1,
        said(plugin.start("sleep", setup.server).await)
    );
    let replaced = plugin.replace("sleep", setup.server).await;
    println!(
        "drop all and start one in the same call: {}",
        said(replaced)
    );
    drop(plugin);

    println!("\n## the memory is shared");
    // With 126 there is no room for the copy itself.
    for (own, works) in [(0, 1), (0, 2), (100, 1), (126, 1)] {
        let mut plugin = setup.plugin(Pace::HalfACore);
        println!(
            "the plugin keeps {own} MiB: {}",
            said(plugin.keep(own).await)
        );
        for _ in 0..works {
            let started = plugin.start("keep 64 MiB", setup.server).await;
            let keeps = setup
                .marked
                .when("the work keeps 67108864 bytes", SOON)
                .await;
            println!(
                "work that keeps 64 MiB: {}, it has them: {}",
                said(started),
                keeps.is_some()
            );
        }
        println!("the plugin: {}", end_of(&mut plugin.task).await);
    }

    println!("\n## the plugin is turned off while {AT_MOST} pieces of work wait for a server");
    let plugin = setup.plugin(Pace::HalfACore);
    start_reading(&plugin, &mut setup).await;
    let asked = Instant::now();
    drop(plugin);
    println!(
        "the last connection is closed after: {}",
        last_closed(asked, &mut setup).await
    );

    println!("\n## the app quits while {AT_MOST} pieces of work wait for a server");
    let _plugin = setup.plugin(Pace::HalfACore);
    start_reading(&_plugin, &mut setup).await;
    let asked = Instant::now();
    setup.runtime.shutdown();
    println!(
        "the thread of the plugins is gone after: {:.1?}",
        asked.elapsed()
    );
    println!(
        "the last connection is closed after: {}",
        last_closed(asked, &mut setup).await
    );

    println!("\n## what another plugin notices");
    for (works, pace, name) in [
        (0, Pace::HalfACore, "no work"),
        (1, Pace::HalfACore, "1 that computes, at most half a core"),
        (
            AT_MOST,
            Pace::HalfACore,
            "8 that compute, at most half a core each",
        ),
        (1, Pace::Full, "1 that computes without a limit"),
        (AT_MOST, Pace::Full, "8 that compute without a limit"),
    ] {
        let setup = Setup::new(way, &component).await?;
        let busy = setup.plugin(pace);
        let other = setup.plugin(Pace::Command);
        other.ping().await;
        for _ in 0..works {
            busy.start("compute", setup.server).await.unwrap();
        }
        let mut times = Times::default();
        let (began, computed) = (Instant::now(), ProcessTime::now());
        for _ in 0..200 {
            let asked = Instant::now();
            other.ping().await.unwrap();
            times.add(asked.elapsed());
            tokio::time::sleep(Duration::from_millis(7)).await;
        }
        let cores = computed.elapsed().as_secs_f64() / began.elapsed().as_secs_f64();
        println!("{name}: {times}, all together use {cores:.2} core");
    }
    Ok(())
}

async fn start_all(plugin: &Plugin, setup: &Setup) {
    for number in 1..=AT_MOST {
        let started = plugin.start("sleep", setup.server).await;
        assert!(started.is_ok(), "number {number}: {started:?}");
    }
    println!("{AT_MOST} run");
}

async fn start_reading(plugin: &Plugin, setup: &mut Setup) {
    setup.marked.all();
    for _ in 0..AT_MOST {
        plugin.start("read", setup.server).await.unwrap();
        let connected = setup.marked.when("the server has a connection", SOON).await;
        assert!(connected.is_some());
    }
}

async fn last_closed(asked: Instant, setup: &mut Setup) -> String {
    let mut last = None;
    for _ in 0..AT_MOST {
        last = setup.marked.when("the connection is closed", SOON).await;
    }
    after(asked, last)
}
