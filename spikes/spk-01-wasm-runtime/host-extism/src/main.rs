use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use extism::{
    CompiledPlugin, Error, Manifest, PTR, Plugin, PluginBuilder, UserData, Wasm, host_fn,
};

const MEMORY_LIMIT_PAGES: u32 = 256;
const WATCHDOG_ROUNDS: usize = 20;
const FIB_RUNS: usize = 5;

host_fn!(tick(counter: u64;) -> u64 {
    let counter = counter.get()?;
    let mut counter = counter.lock().unwrap();
    *counter += 1;
    Ok(*counter)
});

host_fn!(log(message: String) {
    eprintln!("guest: {message}");
    Ok(())
});

fn report(name: &str, value: f64, unit: &str) {
    println!("{name}\t{value:.2}\t{unit}");
}

fn report_text(name: &str, value: &str) {
    println!("{name}\t{value}");
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1e3
}

fn new_builder(manifest: Manifest) -> PluginBuilder<'static> {
    PluginBuilder::new(manifest)
        .with_wasi(false)
        .with_cache_disabled()
        .with_function("tick", [], [PTR], UserData::new(0u64), tick)
        .with_function("log", [PTR], [], UserData::default(), log)
}

fn bench(
    name: &str,
    iterations: u32,
    mut call: impl FnMut() -> Result<(), Error>,
) -> Result<(), Error> {
    for _ in 0..iterations / 10 {
        call()?;
    }
    let started = Instant::now();
    for _ in 0..iterations {
        call()?;
    }
    report(
        name,
        started.elapsed().as_nanos() as f64 / f64::from(iterations),
        "ns/call",
    );
    Ok(())
}

fn call_bytes(plugin: &mut Plugin, function: &str, input: &[u8]) -> Result<Vec<u8>, Error> {
    plugin
        .call::<&[u8], &[u8]>(function, input)
        .map(<[u8]>::to_vec)
}

fn fib30_median_ms(plugin: &mut Plugin) -> Result<f64, Error> {
    call_bytes(plugin, "fib", &20u32.to_le_bytes())?;
    let mut runs_ms = Vec::with_capacity(FIB_RUNS);
    for _ in 0..FIB_RUNS {
        let started = Instant::now();
        call_bytes(plugin, "fib", &30u32.to_le_bytes())?;
        runs_ms.push(elapsed_ms(started));
    }
    runs_ms.sort_by(f64::total_cmp);
    Ok(runs_ms[FIB_RUNS / 2])
}

fn main() -> Result<(), Error> {
    let guest_path = std::env::args()
        .nth(1)
        .expect("usage: host-extism <guest.wasm>");
    let guest_bytes = std::fs::read(&guest_path)?;
    report_text(
        "runtime",
        "extism 1.42 (wasmtime 50 core modules), Cranelift",
    );
    report_text(
        "platform",
        &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    );
    report("guest_size", guest_bytes.len() as f64 / 1024.0, "KiB");

    let manifest = Manifest::new([Wasm::data(guest_bytes.clone())]);

    let started = Instant::now();
    let compiled = CompiledPlugin::new(new_builder(manifest.clone()))?;
    report("compile", elapsed_ms(started), "ms");

    let instances = 1000;
    let started = Instant::now();
    for _ in 0..instances {
        let mut plugin = Plugin::new_from_compiled(&compiled)?;
        call_bytes(&mut plugin, "noop", &[])?;
    }
    report(
        "instantiate_plus_first_call",
        started.elapsed().as_secs_f64() * 1e6 / f64::from(instances),
        "us",
    );

    let iterations = 200_000;
    let mut plugin = Plugin::new_from_compiled(&compiled)?;
    bench("call_noop", iterations, || {
        call_bytes(&mut plugin, "noop", &[]).map(drop)
    })?;
    let add_input = [1u32.to_le_bytes(), 2u32.to_le_bytes()].concat();
    bench("call_add", iterations, || {
        call_bytes(&mut plugin, "add", &add_input).map(drop)
    })?;
    bench("call_one_host_call", iterations, || {
        call_bytes(&mut plugin, "call_host", &1u32.to_le_bytes()).map(drop)
    })?;
    let host_calls_per_call = 1000u32;
    let rounds = 200u32;
    let started = Instant::now();
    for _ in 0..rounds {
        call_bytes(&mut plugin, "call_host", &host_calls_per_call.to_le_bytes())?;
    }
    report(
        "host_call_from_guest",
        started.elapsed().as_nanos() as f64 / f64::from(rounds * host_calls_per_call),
        "ns/call",
    );
    for payload_size in [0usize, 64, 1024, 65536] {
        let payload = vec![7u8; payload_size];
        let echo_iterations = if payload_size >= 65536 {
            iterations / 100
        } else {
            iterations / 10
        };
        bench(
            &format!("call_echo_{payload_size}b"),
            echo_iterations,
            || call_bytes(&mut plugin, "echo", &payload).map(drop),
        )?;
    }

    report("fib30_epoch_median", fib30_median_ms(&mut plugin)?, "ms");

    let fuel_compiled =
        CompiledPlugin::new(new_builder(manifest.clone()).with_fuel_limit(u64::MAX / 2))?;
    let mut fuel_plugin = Plugin::new_from_compiled(&fuel_compiled)?;
    report(
        "fib30_fuel_median",
        fib30_median_ms(&mut fuel_plugin)?,
        "ms",
    );

    let timeout_manifest = manifest.clone().with_timeout(Duration::from_millis(10));
    let mut timeout_plugin =
        Plugin::new_from_compiled(&CompiledPlugin::new(new_builder(timeout_manifest))?)?;
    let started = Instant::now();
    let spin_result = call_bytes(&mut timeout_plugin, "spin", &[]);
    report("timeout_10ms", elapsed_ms(started), "ms");
    report_text(
        "timeout_error",
        &match &spin_result {
            Err(error) => error.to_string(),
            Ok(_) => "returned".to_string(),
        },
    );
    report_text(
        "reuse_after_timeout",
        &match call_bytes(&mut timeout_plugin, "add", &add_input) {
            Ok(output) => format!("ok, add returned {:?}", output),
            Err(error) => format!("refused: {error}"),
        },
    );

    let mut latencies_us = Vec::with_capacity(WATCHDOG_ROUNDS);
    for _ in 0..WATCHDOG_ROUNDS {
        let mut plugin = Plugin::new_from_compiled(&compiled)?;
        let cancel_handle = plugin.cancel_handle();
        let fired_at = Arc::new(Mutex::new(None));
        let watchdog = {
            let fired_at = fired_at.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                *fired_at.lock().unwrap() = Some(Instant::now());
                cancel_handle.cancel().unwrap();
            })
        };
        let spin_result = call_bytes(&mut plugin, "spin", &[]);
        let returned_at = Instant::now();
        watchdog.join().unwrap();
        assert!(spin_result.is_err());
        let fired_at = fired_at.lock().unwrap().unwrap();
        latencies_us.push(returned_at.duration_since(fired_at).as_secs_f64() * 1e6);
    }
    latencies_us.sort_by(f64::total_cmp);
    report(
        "cancel_latency_median",
        latencies_us[WATCHDOG_ROUNDS / 2],
        "us",
    );
    report(
        "cancel_latency_max",
        latencies_us[WATCHDOG_ROUNDS - 1],
        "us",
    );

    let fuel_spin_compiled =
        CompiledPlugin::new(new_builder(manifest.clone()).with_fuel_limit(10_000_000))?;
    let mut fuel_spin_plugin = Plugin::new_from_compiled(&fuel_spin_compiled)?;
    let started = Instant::now();
    let spin_result = call_bytes(&mut fuel_spin_plugin, "spin", &[]);
    report("fuel_10m_spin", elapsed_ms(started), "ms");
    report_text(
        "fuel_error",
        &match &spin_result {
            Err(error) => error.to_string(),
            Ok(_) => "returned".to_string(),
        },
    );

    let limited_manifest = manifest.with_memory_max(MEMORY_LIMIT_PAGES);
    let mut limited_plugin =
        Plugin::new_from_compiled(&CompiledPlugin::new(new_builder(limited_manifest))?)?;
    report_text(
        "grow_1mib_under_16mib_limit",
        &format!(
            "{:?}",
            call_bytes(&mut limited_plugin, "grow", &16u32.to_le_bytes())
        ),
    );
    report_text(
        "grow_64mib_over_16mib_limit",
        &format!(
            "{:?}",
            call_bytes(&mut limited_plugin, "grow", &1024u32.to_le_bytes())
        ),
    );
    report_text(
        "call_after_denied_grow",
        &format!("{:?}", call_bytes(&mut limited_plugin, "add", &add_input)),
    );
    Ok(())
}
