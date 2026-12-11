use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wasmtime::component::{Component, HasSelf, Linker};
use wasmtime::{
    Caller, Config, Engine, Linker as CoreLinker, Module as CoreModule, Store, StoreLimits,
    StoreLimitsBuilder, Trap,
};

wasmtime::component::bindgen!({ path: "../wit", world: "module" });

const MEMORY_LIMIT_BYTES: usize = 16 << 20;
const CORE_MODULE_WAT: &str = r#"
(module
	(import "host" "tick" (func $tick (result i64)))
	(func (export "noop"))
	(func (export "call_host") (param $times i32) (result i64)
		(local $sum i64)
		(block $done
			(loop $next
				(br_if $done (i32.eqz (local.get $times)))
				(local.set $sum (i64.add (local.get $sum) (call $tick)))
				(local.set $times (i32.sub (local.get $times) (i32.const 1)))
				(br $next)))
		(local.get $sum)))
"#;
const WATCHDOG_ROUNDS: usize = 20;
const FIB_RUNS: usize = 5;

struct HostState {
    ticks: u64,
    limits: StoreLimits,
}

impl streamline::spike::host::Host for HostState {
    fn tick(&mut self) -> u64 {
        self.ticks += 1;
        self.ticks
    }

    fn log(&mut self, message: String) {
        eprintln!("guest: {message}");
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Interruption {
    None,
    Epoch,
    Fuel,
}

fn report(name: &str, value: f64, unit: &str) {
    println!("{name}\t{value:.2}\t{unit}");
}

fn report_text(name: &str, value: &str) {
    println!("{name}\t{value}");
}

fn elapsed_ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1e3
}

fn new_engine(pulley: bool, interruption: Interruption) -> wasmtime::Result<Engine> {
    let mut engine_config = Config::new();
    if pulley {
        engine_config.target("pulley64")?;
    }
    engine_config.epoch_interruption(interruption == Interruption::Epoch);
    engine_config.consume_fuel(interruption == Interruption::Fuel);
    Engine::new(&engine_config)
}

fn new_store(engine: &Engine, interruption: Interruption) -> wasmtime::Result<Store<HostState>> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY_LIMIT_BYTES)
        .build();
    let mut store = Store::new(engine, HostState { ticks: 0, limits });
    store.limiter(|state| &mut state.limits);
    match interruption {
        Interruption::None => {}
        Interruption::Epoch => store.set_epoch_deadline(u64::MAX / 2),
        Interruption::Fuel => store.set_fuel(u64::MAX / 2)?,
    }
    Ok(store)
}

fn new_pre(engine: &Engine, guest_bytes: &[u8]) -> wasmtime::Result<ModulePre<HostState>> {
    let component = Component::new(engine, guest_bytes)?;
    let mut linker = Linker::new(engine);
    Module::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
    ModulePre::new(linker.instantiate_pre(&component)?)
}

fn bench<R>(
    name: &str,
    iterations: u32,
    mut call: impl FnMut() -> wasmtime::Result<R>,
) -> wasmtime::Result<()> {
    for _ in 0..iterations / 10 {
        std::hint::black_box(call()?);
    }
    let started = Instant::now();
    for _ in 0..iterations {
        std::hint::black_box(call()?);
    }
    report(
        name,
        started.elapsed().as_nanos() as f64 / f64::from(iterations),
        "ns/call",
    );
    Ok(())
}

fn is_trap(error: &wasmtime::Error, expected: Trap) -> bool {
    error.downcast_ref::<Trap>() == Some(&expected)
}

fn main() -> wasmtime::Result<()> {
    let mut args = std::env::args().skip(1);
    let guest_path = args
        .next()
        .expect("usage: host-wit <guest.wasm> [cranelift|pulley]");
    let pulley = args.next().as_deref() == Some("pulley");
    let guest_bytes = std::fs::read(&guest_path)?;
    report_text(
        "runtime",
        if pulley {
            "wasmtime 51 component model, Pulley interpreter"
        } else {
            "wasmtime 51 component model, Cranelift"
        },
    );
    report_text(
        "platform",
        &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    );
    report("guest_size", guest_bytes.len() as f64 / 1024.0, "KiB");

    let engine = new_engine(pulley, Interruption::Epoch)?;

    let started = Instant::now();
    let component = Component::new(&engine, &guest_bytes)?;
    report("compile", elapsed_ms(started), "ms");
    let precompiled = component.serialize()?;
    report("precompiled_size", precompiled.len() as f64 / 1024.0, "KiB");
    let started = Instant::now();
    // SAFETY: the bytes come from `serialize` on the same engine a moment ago.
    let component = unsafe { Component::deserialize(&engine, &precompiled)? };
    report("load_precompiled", elapsed_ms(started), "ms");

    let mut linker = Linker::new(&engine);
    Module::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
    let pre = ModulePre::new(linker.instantiate_pre(&component)?)?;

    let instances = 1000;
    let started = Instant::now();
    for _ in 0..instances {
        let mut store = new_store(&engine, Interruption::Epoch)?;
        pre.instantiate(&mut store)?;
    }
    report(
        "instantiate",
        started.elapsed().as_secs_f64() * 1e6 / f64::from(instances),
        "us",
    );

    let iterations = if pulley { 200_000 } else { 1_000_000 };
    let mut store = new_store(&engine, Interruption::Epoch)?;
    let module = pre.instantiate(&mut store)?;
    bench("call_noop", iterations, || module.call_noop(&mut store))?;
    bench("call_add", iterations, || module.call_add(&mut store, 1, 2))?;
    bench("call_one_host_call", iterations, || {
        module.call_call_host(&mut store, 1)
    })?;
    let host_calls_per_call = 1000;
    let started = Instant::now();
    let rounds = 1000;
    for _ in 0..rounds {
        module.call_call_host(&mut store, host_calls_per_call)?;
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
            || module.call_echo(&mut store, &payload),
        )?;
    }

    let mut lean_config = Config::new();
    if pulley {
        lean_config.target("pulley64")?;
    }
    lean_config.concurrency_support(false);
    let lean_engine = Engine::new(&lean_config)?;
    let lean_pre = new_pre(&lean_engine, &guest_bytes)?;
    let mut lean_store = new_store(&lean_engine, Interruption::None)?;
    let lean_module = lean_pre.instantiate(&mut lean_store)?;
    bench("call_noop_without_concurrency_support", iterations, || {
        lean_module.call_noop(&mut lean_store)
    })?;
    bench(
        "call_one_host_call_without_concurrency_support",
        iterations,
        || lean_module.call_call_host(&mut lean_store, 1),
    )?;

    let core_module = CoreModule::new(&engine, CORE_MODULE_WAT)?;
    let mut core_linker = CoreLinker::new(&engine);
    core_linker.func_wrap("host", "tick", |mut caller: Caller<'_, HostState>| {
        caller.data_mut().ticks += 1;
        caller.data().ticks as i64
    })?;
    let mut core_store = new_store(&engine, Interruption::Epoch)?;
    let core_instance = core_linker.instantiate(&mut core_store, &core_module)?;
    let core_noop = core_instance.get_typed_func::<(), ()>(&mut core_store, "noop")?;
    let core_call_host = core_instance.get_typed_func::<i32, i64>(&mut core_store, "call_host")?;
    bench("core_module_call_noop", iterations, || {
        core_noop.call(&mut core_store, ())
    })?;
    bench("core_module_call_one_host_call", iterations, || {
        core_call_host.call(&mut core_store, 1)
    })?;

    for (label, interruption) in [
        ("none", Interruption::None),
        ("epoch", Interruption::Epoch),
        ("fuel", Interruption::Fuel),
    ] {
        let fib_engine = new_engine(pulley, interruption)?;
        let fib_pre = new_pre(&fib_engine, &guest_bytes)?;
        let mut fib_store = new_store(&fib_engine, interruption)?;
        let fib_module = fib_pre.instantiate(&mut fib_store)?;
        fib_module.call_fib(&mut fib_store, 20)?;
        let mut runs_ms = Vec::with_capacity(FIB_RUNS);
        for _ in 0..FIB_RUNS {
            let started = Instant::now();
            fib_module.call_fib(&mut fib_store, 30)?;
            runs_ms.push(elapsed_ms(started));
        }
        runs_ms.sort_by(f64::total_cmp);
        report(
            &format!("fib30_{label}_median"),
            runs_ms[FIB_RUNS / 2],
            "ms",
        );
    }

    let ticker_running = Arc::new(AtomicBool::new(true));
    let ticker = {
        let engine = engine.clone();
        let ticker_running = ticker_running.clone();
        thread::spawn(move || {
            while ticker_running.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
                engine.increment_epoch();
            }
        })
    };
    let mut store = new_store(&engine, Interruption::Epoch)?;
    let module = pre.instantiate(&mut store)?;
    store.set_epoch_deadline(10);
    let started = Instant::now();
    let spin_result = module.call_spin(&mut store);
    report("timeout_10_ticks_of_1ms", elapsed_ms(started), "ms");
    report_text(
        "timeout_trap",
        &match &spin_result {
            Err(error) if is_trap(error, Trap::Interrupt) => "Trap::Interrupt".to_string(),
            Err(error) => format!("other error: {error}"),
            Ok(()) => "returned".to_string(),
        },
    );
    store.set_epoch_deadline(u64::MAX / 2);
    report_text(
        "reuse_after_trap",
        &match module.call_noop(&mut store) {
            Ok(()) => "ok".to_string(),
            Err(error) => format!("refused: {error}"),
        },
    );
    ticker_running.store(false, Ordering::Relaxed);
    ticker.join().unwrap();

    let mut latencies_us = Vec::with_capacity(WATCHDOG_ROUNDS);
    for _ in 0..WATCHDOG_ROUNDS {
        let mut store = new_store(&engine, Interruption::Epoch)?;
        let module = pre.instantiate(&mut store)?;
        store.set_epoch_deadline(1);
        let fired_at = Arc::new(Mutex::new(None));
        let watchdog = {
            let engine = engine.clone();
            let fired_at = fired_at.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                *fired_at.lock().unwrap() = Some(Instant::now());
                engine.increment_epoch();
            })
        };
        let spin_result = module.call_spin(&mut store);
        let returned_at = Instant::now();
        watchdog.join().unwrap();
        assert!(spin_result.is_err_and(|error| is_trap(&error, Trap::Interrupt)));
        let fired_at = fired_at.lock().unwrap().unwrap();
        latencies_us.push(returned_at.duration_since(fired_at).as_secs_f64() * 1e6);
    }
    latencies_us.sort_by(f64::total_cmp);
    report(
        "watchdog_interrupt_latency_median",
        latencies_us[WATCHDOG_ROUNDS / 2],
        "us",
    );
    report(
        "watchdog_interrupt_latency_max",
        latencies_us[WATCHDOG_ROUNDS - 1],
        "us",
    );

    let fuel_engine = new_engine(pulley, Interruption::Fuel)?;
    let fuel_pre = new_pre(&fuel_engine, &guest_bytes)?;
    let mut fuel_store = new_store(&fuel_engine, Interruption::Fuel)?;
    let fuel_module = fuel_pre.instantiate(&mut fuel_store)?;
    fuel_store.set_fuel(10_000_000)?;
    let started = Instant::now();
    let spin_result = fuel_module.call_spin(&mut fuel_store);
    report("fuel_10m_spin", elapsed_ms(started), "ms");
    report_text(
        "fuel_trap",
        &match &spin_result {
            Err(error) if is_trap(error, Trap::OutOfFuel) => "Trap::OutOfFuel".to_string(),
            Err(error) => format!("other error: {error}"),
            Ok(()) => "returned".to_string(),
        },
    );

    let mut store = new_store(&engine, Interruption::Epoch)?;
    let module = pre.instantiate(&mut store)?;
    report_text(
        "grow_1mib_under_16mib_limit",
        &module.call_grow(&mut store, 16)?.to_string(),
    );
    report_text(
        "grow_64mib_over_16mib_limit",
        &module.call_grow(&mut store, 1024)?.to_string(),
    );
    report_text(
        "call_after_denied_grow",
        &module.call_add(&mut store, 2, 3)?.to_string(),
    );
    Ok(())
}
