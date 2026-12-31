//! The runtime with a real module, the one in `dev/test-module`.

use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use streamline_plugin_host::{
    CallError, CompileCache, CompileProgram, Crash, Instance, InstanceState, Limits, Linker,
    LoadError, Logic, MAX_LOGIC_BYTES, ModuleRuntime, QUEUE_CAPACITY, Val, test_hooks,
};
use streamline_test_module::{COMMANDS, GATE, WASM};
use tokio::sync::Notify;

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Nothing in a test takes this long, unless it hangs.
const WAIT: Duration = Duration::from_secs(20);

/// Windows counts what a thread computes in whole steps, and the first one can end right after a
/// call began. So a call can end up to one step before its time. The limit of the app is 64 steps,
/// and takes a 65th to go over, so there it is never early.
const CLOCK_STEP: Duration = if cfg!(windows) {
    Duration::from_micros(15_625)
} else {
    Duration::ZERO
};

/// Far more than any test needs, so whatever ends a call here, it is not its own limits.
const NO_LIMITS: Limits = Limits {
    time: Duration::from_secs(3600),
    memory_bytes: 16 << 20,
};

fn within_time<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(WAIT, future).await })
        .expect("it hangs")
}

/// Runs what blocks on a thread of its own, so a test fails when it never comes back.
fn returns_within(limit: Duration, blocks: impl FnOnce() + Send + 'static) {
    let (done, is_done) = mpsc::channel();
    thread::spawn(move || {
        blocks();
        let _ = done.send(());
    });
    is_done.recv_timeout(limit).expect("it takes too long");
}

/// Compiles in a process of its own, for the tests here that load a module.
#[test]
fn compiles_for_the_other_tests() {
    test_hooks::compile_if_asked();
}

fn start(limits: Limits) -> ModuleRuntime {
    ModuleRuntime::start(limits, test_hooks::compile_program(), None)
}

fn load(
    runtime: &ModuleRuntime,
    wasm: impl AsRef<[u8]> + Send + 'static,
    host_functions: impl FnOnce(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + 'static,
) -> Result<Logic, LoadError> {
    within_time(runtime.load("com.alice.jingles".parse().unwrap(), wasm, host_functions))
}

/// The functions that the test module gets from the host.
fn gate(
    open: Arc<Notify>,
) -> impl FnOnce(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + 'static {
    move |linker| {
        let mut gate = linker.instance(GATE)?;
        gate.func_wrap_async("wait", move |_, ()| {
            let open = Arc::clone(&open);
            Box::new(async move {
                open.notified().await;
                Ok(())
            })
        })?;
        gate.func_wrap("who-am-i", |state, ()| {
            Ok((state.data().module().to_string(),))
        })
    }
}

struct Host {
    runtime: ModuleRuntime,
    logic: Logic,
    gate: Arc<Notify>,
}

impl Host {
    fn new(limits: Limits) -> Self {
        let runtime = start(limits);
        let open = Arc::new(Notify::new());
        let logic = load(&runtime, WASM, gate(Arc::clone(&open))).unwrap();
        Host {
            runtime,
            logic,
            gate: open,
        }
    }

    fn instance(&self) -> Instance {
        within_time(self.runtime.instantiate(&self.logic, "a")).unwrap()
    }
}

fn run(instance: &Instance, function: &str, arguments: Vec<Val>) -> Result<Option<Val>, CallError> {
    within_time(instance.call(COMMANDS, function, arguments))
}

fn count(instance: &Instance) -> Result<u32, CallError> {
    match run(instance, "count", vec![])? {
        Some(Val::U32(count)) => Ok(count),
        other => panic!("{other:?} is not a count"),
    }
}

fn song(id: u64, title: &str) -> Val {
    Val::Record(vec![
        ("id".to_owned(), Val::U64(id)),
        ("title".to_owned(), Val::String(title.to_owned())),
    ])
}

/// What a crash that is not about time says.
fn trap_text(result: Result<Option<Val>, CallError>) -> String {
    match result {
        Err(CallError::Crashed(Crash::Trapped(problem))) => problem,
        other => panic!("{other:?} is not a trap"),
    }
}

/// Whether a hung or crashed instance left the runtime and the other instances alone.
fn assert_others_go_on(host: &Host, other: &Instance) {
    assert_eq!(count(other), Ok(1));
    assert_eq!(count(&host.instance()), Ok(1));
}

#[test]
fn a_module_answers_a_call() {
    let host = Host::new(Limits::default());
    let instance = host.instance();

    let shouted = run(&instance, "shout", vec![song(7, "Intro")]).unwrap();
    let refused = run(&instance, "shout", vec![song(7, "")]).unwrap();

    let Some(Val::Result(Ok(Some(shouted)))) = shouted else {
        panic!("{shouted:?}");
    };
    assert_eq!(format!("{shouted:?}"), format!("{:?}", song(7, "INTRO")));
    let Some(Val::Result(Err(Some(reason)))) = refused else {
        panic!("{refused:?}");
    };
    assert!(matches!(*reason, Val::String(text) if text == "song 7 has no title"));
}

#[test]
fn every_instance_has_a_state_of_its_own() {
    let host = Host::new(Limits::default());
    let (one, two) = (host.instance(), host.instance());

    assert_eq!(count(&one), Ok(1));
    assert_eq!(count(&one), Ok(2));
    assert_eq!(count(&two), Ok(1));
}

#[test]
fn calls_run_in_the_order_they_were_made() {
    let host = Host::new(NO_LIMITS);
    let instance = host.instance();
    let waiting = instance.call(COMMANDS, "wait", vec![]);
    let calls: Vec<_> = (0..QUEUE_CAPACITY / 2)
        .map(|_| instance.call(COMMANDS, "count", vec![]))
        .collect();

    host.gate.notify_one();

    within_time(waiting).unwrap();
    for (index, call) in calls.into_iter().enumerate().rev() {
        let Ok(Some(Val::U32(number))) = within_time(call) else {
            panic!("no count");
        };
        assert_eq!(number as usize, index + 1);
    }
}

#[test]
fn a_host_function_knows_which_module_calls_it() {
    let host = Host::new(Limits::default());

    let answer = run(&host.instance(), "who-am-i", vec![]).unwrap();

    assert!(matches!(answer, Some(Val::String(id)) if id == "com.alice.jingles"));
}

#[test]
fn a_call_that_never_ends_runs_out_of_time() {
    let time = Duration::from_millis(100);
    let host = Host::new(Limits { time, ..NO_LIMITS });
    let (instance, other) = (host.instance(), host.instance());
    let started = Instant::now();

    let result = run(&instance, "spin", vec![]);

    let elapsed = started.elapsed();
    assert_eq!(result.unwrap_err(), CallError::Crashed(Crash::OutOfTime));
    assert!(elapsed >= time - CLOCK_STEP, "{elapsed:?}");
    assert!(!instance.is_available());
    assert_others_go_on(&host, &other);
}

/// A module can also hang in what the host has it do around a call. `call` hands over a text, and
/// `ask` gets one from a host function: the module has to make room for both. `answer` cleans up
/// after its answer. `again` never ends without a loop.
const HANGS: &str = r#"(component
    (import "test:module/gate@1.0.0" (instance $gate (export "who-am-i" (func (result string)))))
    (core module $m
        (memory (export "memory") 1)
        (func (export "make-room") (param i32 i32 i32 i32) (result i32) (loop (br 0)) unreachable)
        (func (export "clean-up") (loop (br 0)))
        (func (export "call") (param i32 i32))
        (func (export "answer"))
        (func $again (export "again") (return_call $again)))
    (core instance $i (instantiate $m))
    (core func $who (canon lower (func $gate "who-am-i")
        (memory (core memory $i "memory")) (realloc (core func $i "make-room"))))
    (core module $asks
        (import "gate" "who" (func $who (param i32)))
        (func (export "ask") (call $who (i32.const 0))))
    (core instance $a (instantiate $asks (with "gate" (instance (export "who" (func $who))))))
    (func $call (param "text" string) (canon lift (core func $i "call")
        (memory (core memory $i "memory")) (realloc (core func $i "make-room"))))
    (func $ask (canon lift (core func $a "ask")))
    (func $answer (canon lift (core func $i "answer") (post-return (core func $i "clean-up"))))
    (func $again (canon lift (core func $i "again")))
    (instance $commands
        (export "call" (func $call)) (export "ask" (func $ask))
        (export "answer" (func $answer)) (export "again" (func $again)))
    (export "test:module/commands@1.0.0" (instance $commands)))"#;

#[test]
fn a_module_that_hangs_around_a_call_runs_out_of_time_and_holds_up_nobody() {
    let calls = || {
        let text = vec![Val::String("Intro".to_owned())];
        [
            ("call", text),
            ("ask", vec![]),
            ("answer", vec![]),
            ("again", vec![]),
        ]
    };
    let host_functions = |linker: &mut Linker<InstanceState>| {
        let mut gate = linker.instance(GATE)?;
        gate.func_wrap("who-am-i", |_, ()| Ok(("com.alice.jingles".to_owned(),)))
    };
    let start = |time| {
        let host = Host::new(Limits { time, ..NO_LIMITS });
        let hangs = wat::parse_str(HANGS).unwrap();
        let hangs = load(&host.runtime, hangs, host_functions).unwrap();
        (host, hangs)
    };

    let (host, hangs) = start(Duration::from_millis(100));
    for (function, arguments) in calls() {
        let instance = within_time(host.runtime.instantiate(&hangs, "a")).unwrap();
        let result = run(&instance, function, arguments);
        assert_eq!(
            result.unwrap_err(),
            CallError::Crashed(Crash::OutOfTime),
            "{function}"
        );
        assert!(!instance.is_available());
    }

    let (host, hangs) = start(NO_LIMITS.time);
    for (function, arguments) in calls() {
        let instance = within_time(host.runtime.instantiate(&hangs, "a")).unwrap();
        let hung = instance.call(COMMANDS, function, arguments);
        assert_eq!(count(&host.instance()), Ok(1), "{function}");
        drop(instance);
        assert_eq!(within_time(hung).unwrap_err(), CallError::Unavailable);
    }
}

/// The time is per call, so a module that runs for days doesn't use it up.
#[test]
fn every_call_gets_the_limits_again() {
    let time = Duration::from_millis(500);
    let host = Host::new(Limits { time, ..NO_LIMITS });
    let instance = host.instance();
    let mut computed = Duration::ZERO;

    while computed < 2 * time {
        let called = Instant::now();
        run(&instance, "fill", vec![Val::U32(8 << 20)]).unwrap();
        computed += called.elapsed();
    }
}

/// A dialog can be open for an hour.
#[test]
fn waiting_in_a_host_function_costs_no_time() {
    let host = Host::new(Limits {
        time: Duration::from_millis(100),
        ..NO_LIMITS
    });
    let instance = host.instance();
    let waiting = instance.call(COMMANDS, "wait", vec![]);

    thread::sleep(Duration::from_millis(300));
    host.gate.notify_one();

    within_time(waiting).unwrap();
    assert_eq!(count(&instance), Ok(1));
}

#[test]
fn a_module_gets_no_more_memory_than_the_limit() {
    let host = Host::new(NO_LIMITS);
    let instance = host.instance();
    let pages = |megabytes: u32| vec![Val::U32(megabytes * 16)];

    let too_much = run(&instance, "grow", pages(16)).unwrap();
    let fits = run(&instance, "grow", pages(8)).unwrap();
    let too_much_together = run(&instance, "grow", pages(8)).unwrap();

    assert!(matches!(too_much, Some(Val::Bool(false))));
    assert!(matches!(fits, Some(Val::Bool(true))));
    assert!(matches!(too_much_together, Some(Val::Bool(false))));
    assert_eq!(count(&instance), Ok(1), "a refusal is not a crash");
}

/// Rust gives up when it gets no memory, as most languages do.
#[test]
fn a_module_that_cant_do_without_more_memory_crashes() {
    let host = Host::new(NO_LIMITS);
    let (instance, other) = (host.instance(), host.instance());

    trap_text(run(&instance, "fill", vec![Val::U32(64 << 20)]));

    assert!(!instance.is_available());
    assert_others_go_on(&host, &other);
}

#[test]
fn a_call_that_calls_itself_forever_runs_out_of_stack() {
    let host = Host::new(NO_LIMITS);
    let (instance, other) = (host.instance(), host.instance());

    let problem = trap_text(run(&instance, "recurse", vec![]));

    assert!(problem.contains("stack"), "{problem}");
    assert!(!instance.is_available());
    assert_others_go_on(&host, &other);
}

#[test]
fn a_trap_ends_the_instance_and_nothing_else() {
    let host = Host::new(NO_LIMITS);
    let (instance, other) = (host.instance(), host.instance());

    let problem = trap_text(run(&instance, "trap", vec![]));

    assert!(problem.contains("unreachable"), "{problem}");
    assert!(!instance.is_available());
    assert_others_go_on(&host, &other);
}

/// The names of functions are in what a crash says, and a module chooses them. It could write a
/// line of its own in the log, or fill the disk.
#[test]
fn what_a_module_says_in_a_crash_is_short_and_on_one_line() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer({
            let captured = captured.clone();
            move || captured.clone()
        })
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let name = format!(
        "a\\n2026-12-24 ERROR all is lost\\u{{202e}}{}",
        "b".repeat(50_000)
    );
    let runtime = start(NO_LIMITS);
    let text = format!(
        r#"(component
            (core module $m (func $inner (@name "{name}") unreachable)
                (func (export "crash") (call $inner)))
            (core instance $i (instantiate $m))
            (func $crash (canon lift (core func $i "crash")))
            (instance $commands (export "crash" (func $crash)))
            (export "test:module/commands@1.0.0" (instance $commands)))"#
    );
    let logic = load_text(&runtime, &text).unwrap();
    let instance = within_time(runtime.instantiate(&logic, "a")).unwrap();

    trap_text(run(&instance, "crash", vec![]));

    let log = captured.text();
    let lines: Vec<_> = log
        .lines()
        .filter(|line| line.contains("all is lost"))
        .collect();
    assert_eq!(lines.len(), 1, "{log:.3000}");
    assert!(lines[0].contains("a module crashed"), "{log:.3000}");
    assert!(lines[0].len() < 5_000, "{} bytes", lines[0].len());
    assert!(!log.contains('\u{202e}'));
}

/// The names of what a module imports are in the reason too, and the app shows that.
#[test]
fn what_a_module_says_when_it_doesnt_load_is_short_and_on_one_line() {
    let runtime = start(NO_LIMITS);
    let name = format!("a\\n{}", "b".repeat(50_000));

    let refused = load_text(
        &runtime,
        &format!(
            r#"(component (core module $m (import "{name}" "c" (func))) (core instance (instantiate $m)))"#
        ),
    );
    let unknown = load_text(
        &runtime,
        &format!(r#"(component (import "{}" (func)))"#, "b".repeat(50_000)),
    );

    for refused in [refused, unknown] {
        let reason = refused.err().unwrap().to_string();
        assert!(reason.len() < 5_000, "{} bytes", reason.len());
        assert!(!reason.contains('\n'), "{reason}");
    }
}

#[test]
fn a_panic_ends_the_instance_and_nothing_else() {
    let host = Host::new(NO_LIMITS);
    let (instance, other) = (host.instance(), host.instance());

    let problem = trap_text(run(&instance, "panic", vec![]));

    assert!(problem.contains("unreachable"), "{problem}");
    assert!(!instance.is_available());
    assert_others_go_on(&host, &other);
}

#[test]
fn a_crashed_instance_answers_nobody_anymore() {
    let host = Host::new(NO_LIMITS);
    let instance = host.instance();
    let waiting = instance.call(COMMANDS, "wait", vec![]);
    let crash = instance.call(COMMANDS, "trap", vec![]);
    let behind_the_crash = instance.call(COMMANDS, "count", vec![]);

    host.gate.notify_one();

    within_time(waiting).unwrap();
    trap_text(within_time(crash));
    assert_eq!(
        within_time(behind_the_crash).unwrap_err(),
        CallError::Unavailable
    );
    assert_eq!(count(&instance), Err(CallError::Unavailable));
    assert!(!instance.is_available());
}

#[test]
fn every_call_during_a_crash_gets_an_answer() {
    let host = Host::new(NO_LIMITS);
    for _ in 0..200 {
        let instance = host.instance();
        let crash = instance.call(COMMANDS, "trap", vec![]);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while instance.is_available() {
                        let _ = count(&instance);
                    }
                });
            }
        });
        trap_text(within_time(crash));
    }
}

#[test]
fn hung_modules_dont_hold_up_the_others() {
    let host = Host::new(NO_LIMITS);
    let (hung, hung_too, other) = (host.instance(), host.instance(), host.instance());
    let spins = [&hung, &hung_too].map(|instance| instance.call(COMMANDS, "spin", vec![]));

    let mut waits: Vec<_> = (1..=21)
        .map(|number| {
            let called = Instant::now();
            assert_eq!(count(&other), Ok(number));
            called.elapsed()
        })
        .collect();
    waits.sort();

    assert!(hung.is_available() && hung_too.is_available(), "both spin");
    // One turn takes 10 ms. The middle one of the waits, because a busy computer has slow ones.
    assert!(waits[10] < Duration::from_millis(100), "{waits:?}");
    drop((hung, hung_too));
    for spin in spins {
        assert_eq!(within_time(spin).unwrap_err(), CallError::Unavailable);
    }
}

#[test]
fn a_full_queue_refuses_the_next_call() {
    let host = Host::new(NO_LIMITS);
    let (instance, other) = (host.instance(), host.instance());
    let running = instance.call(COMMANDS, "wait", vec![]);
    // The queue has a place again as soon as the instance takes the first call out of it.
    let mut queued = Vec::new();
    let started = Instant::now();
    while queued.len() < QUEUE_CAPACITY {
        assert!(started.elapsed() < WAIT, "it hangs");
        let refused_before = host.runtime.refused_calls();
        let call = instance.call(COMMANDS, "count", vec![]);
        if host.runtime.refused_calls() == refused_before {
            queued.push(call);
        }
    }
    let refused_before = host.runtime.refused_calls();

    let refused = run(&instance, "count", vec![]);

    assert_eq!(refused.unwrap_err(), CallError::Busy);
    assert_eq!(host.runtime.refused_calls(), refused_before + 1);
    assert!(instance.is_available());
    assert_others_go_on(&host, &other);
    host.gate.notify_one();
    within_time(running).unwrap();
    for call in queued {
        within_time(call).unwrap();
    }
}

#[test]
fn dropping_an_instance_ends_its_calls() {
    let host = Host::new(NO_LIMITS);
    for running in ["spin", "wait"] {
        let instance = host.instance();
        let calls: Vec<_> = [running, "count", "count"]
            .map(|function| instance.call(COMMANDS, function, vec![]))
            .into();

        drop(instance);

        for call in calls {
            assert_eq!(within_time(call).unwrap_err(), CallError::Unavailable);
        }
        assert_eq!(count(&host.instance()), Ok(1));
    }
}

#[test]
fn quitting_ends_every_call() {
    let host = Host::new(NO_LIMITS);
    let (spinning, spinning_too) = (host.instance(), host.instance());
    let (waiting, idle) = (host.instance(), host.instance());
    let calls: Vec<_> = [
        (&spinning, "spin"),
        (&spinning, "count"),
        (&spinning_too, "spin"),
        (&waiting, "wait"),
        (&waiting, "count"),
    ]
    .map(|(instance, function)| instance.call(COMMANDS, function, vec![]))
    .into();
    assert_eq!(count(&idle), Ok(1));
    let runtime = Arc::new(host.runtime);

    returns_within(Duration::from_millis(500), {
        let runtime = Arc::clone(&runtime);
        move || runtime.shutdown()
    });

    for call in calls {
        assert_eq!(within_time(call).unwrap_err(), CallError::Unavailable);
    }
    assert!(!idle.is_available());
    assert_eq!(count(&idle), Err(CallError::Unavailable));
    let too_late = within_time(runtime.instantiate(&host.logic, "a"));
    assert_eq!(too_late.err(), Some(CallError::Unavailable));
    returns_within(WAIT, move || runtime.shutdown());
}

#[test]
fn a_function_that_is_not_there_is_unsupported() {
    let host = Host::new(NO_LIMITS);
    let instance = host.instance();
    let call =
        |interface: &str, function: &str| within_time(instance.call(interface, function, vec![]));

    for (interface, function) in [
        (COMMANDS, "eject"),
        (COMMANDS, ""),
        ("test:module/commands@2.0.0", "count"),
        ("test:module/other@1.0.0", "count"),
        (GATE, "wait"),
        ("", "count"),
    ] {
        assert_eq!(
            call(interface, function).unwrap_err(),
            CallError::Unsupported,
            "{interface} {function}"
        );
    }
    // Interfaces only grow, so a caller that knows a later version may ask for that.
    call("test:module/commands@1.3.0", "count").unwrap();
}

/// A worker of a rayon pool that waits for its own pool does other jobs in the meantime. A load
/// on the pool of the library would then come back after a scan of a hard disk.
#[test]
fn a_load_does_no_other_work_of_the_pool_it_is_asked_from() {
    thread_local!(static LOADS: Cell<bool> = const { Cell::new(false) });
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let nested = Arc::new(AtomicBool::new(false));
    let (loaded, has_loaded) = mpsc::channel();
    pool.spawn(move || {
        LOADS.set(true);
        let host = Host::new(NO_LIMITS);
        LOADS.set(false);
        loaded.send(host).unwrap();
    });
    for _ in 0..500 {
        let nested = Arc::clone(&nested);
        pool.spawn(move || {
            nested.fetch_or(LOADS.get(), Ordering::SeqCst);
            thread::sleep(Duration::from_millis(1));
        });
    }

    let host = has_loaded.recv_timeout(WAIT).unwrap();

    assert_eq!(count(&host.instance()), Ok(1));
    assert!(!nested.load(Ordering::SeqCst), "a job ran inside the load");
}

/// Holds up the thread that loads modules until the sender is dropped.
fn slow_load(
    runtime: &Arc<ModuleRuntime>,
) -> (
    mpsc::Sender<()>,
    thread::JoinHandle<Result<Logic, LoadError>>,
) {
    let (hold, held) = mpsc::channel::<()>();
    let (busy, is_busy) = mpsc::channel();
    let runtime = Arc::clone(runtime);
    let loading = thread::spawn(move || {
        load(
            &runtime,
            wat::parse_str("(component)").unwrap(),
            move |_| {
                busy.send(()).unwrap();
                let _ = held.recv();
                Ok(())
            },
        )
    });
    is_busy.recv_timeout(WAIT).unwrap();
    (hold, loading)
}

#[test]
fn a_module_that_takes_long_to_load_only_holds_up_other_loads() {
    let host = Host::new(NO_LIMITS);
    let instance = host.instance();
    let runtime = Arc::new(host.runtime);
    let (hold, slow) = slow_load(&runtime);
    let (loaded, has_loaded) = mpsc::channel();
    let next = {
        let runtime = Arc::clone(&runtime);
        thread::spawn(move || loaded.send(load_text(&runtime, "(component)").is_ok()))
    };

    assert_eq!(count(&instance), Ok(1));
    assert!(within_time(runtime.instantiate(&host.logic, "a")).is_ok());
    let early = has_loaded.recv_timeout(Duration::from_millis(100));
    drop(hold);

    assert!(early.is_err(), "two modules load at once");
    assert!(slow.join().unwrap().is_ok());
    assert_eq!(has_loaded.recv_timeout(WAIT), Ok(true));
    next.join().unwrap().unwrap();
}

/// Whether the module loads, and the code that is in the cache then.
fn load_from(
    cache: &Path,
    program: CompileProgram,
    wasm: &'static [u8],
) -> (Result<Logic, LoadError>, Vec<u8>) {
    let compile_cache = Arc::new(CompileCache::new(cache));
    let runtime = ModuleRuntime::start(NO_LIMITS, program, Some(compile_cache));
    let logic = load(&runtime, wasm, gate(Arc::default()));
    let code = fs::read(cache.join("com.alice.jingles.code")).unwrap_or_default();
    (logic, code)
}

#[test]
fn a_module_is_compiled_once_for_as_long_as_nothing_changes() {
    let folder = tempfile::tempdir().unwrap();
    let cache = folder.path().join("compiled");
    let compiles_nothing = || CompileProgram::app_at("/no/such/program");
    assert!(load_from(&cache, compiles_nothing(), WASM).0.is_err());

    let (first, _) = load_from(&cache, test_hooks::compile_program(), WASM);
    first.unwrap();

    // Only the cache can have it now.
    let runtime = ModuleRuntime::start(
        NO_LIMITS,
        compiles_nothing(),
        Some(Arc::new(CompileCache::new(&cache))),
    );
    let logic = load(&runtime, WASM, gate(Arc::default())).unwrap();
    let instance = within_time(runtime.instantiate(&logic, "a")).unwrap();
    assert_eq!(count(&instance), Ok(1));

    // Another version of the module.
    let other = b"\0asm\x0d\0\x01\0";
    assert!(load_from(&cache, compiles_nothing(), other).0.is_err());
}

/// A disk that fails can do this, and so can a mistake of a module.
#[test]
fn code_that_is_damaged_or_gone_is_made_again() {
    let folder = tempfile::tempdir().unwrap();
    let cache = folder.path().join("compiled");
    let file = cache.join("com.alice.jingles.code");
    let compiles = test_hooks::compile_program;
    let (first, code) = load_from(&cache, compiles(), WASM);
    first.unwrap();
    let mut changed = code.clone();
    *changed.last_mut().unwrap() ^= 1;

    let damages: [&dyn Fn(); 6] = [
        &|| fs::write(&file, &changed).unwrap(),
        &|| fs::write(&file, &code[..code.len() / 2]).unwrap(),
        &|| fs::write(&file, "").unwrap(),
        &|| fs::remove_file(&file).unwrap(),
        &|| {
            fs::remove_file(&file).unwrap();
            fs::create_dir(&file).unwrap();
        },
        &|| fs::remove_dir_all(&cache).unwrap(),
    ];
    for (number, damage) in damages.iter().enumerate() {
        damage();
        let no_program = CompileProgram::app_at("/no/such/program");
        let from_the_cache = load_from(&cache, no_program, WASM).0;
        assert!(from_the_cache.is_err(), "damage {number}");

        let (again, code_again) = load_from(&cache, compiles(), WASM);
        again.unwrap();
        assert!(code_again == code, "damage {number}");
    }
}

/// A file in the place of the folder, as when the disk is full or nobody may write there.
#[test]
fn a_module_also_loads_when_its_code_cant_be_kept() {
    let folder = tempfile::tempdir().unwrap();
    let cache = folder.path().join("compiled");
    fs::write(&cache, "in the way").unwrap();

    load_from(&cache, test_hooks::compile_program(), WASM)
        .0
        .unwrap();
}

#[test]
fn quitting_doesnt_wait_for_a_module_that_loads() {
    let runtime = Arc::new(start(NO_LIMITS));
    let (hold, slow) = slow_load(&runtime);
    let compiled = Arc::new(AtomicBool::new(false));
    let waiting: Vec<_> = (0..3)
        .map(|_| {
            let (runtime, compiled) = (Arc::clone(&runtime), Arc::clone(&compiled));
            thread::spawn(move || {
                load(&runtime, WASM, move |_| {
                    compiled.store(true, Ordering::SeqCst);
                    Ok(())
                })
            })
        })
        .collect();
    thread::sleep(Duration::from_millis(50));

    returns_within(Duration::from_millis(500), {
        let runtime = Arc::clone(&runtime);
        move || runtime.shutdown()
    });

    for load in waiting.into_iter().chain([slow]) {
        assert!(matches!(load.join().unwrap(), Err(LoadError::Stopped)));
    }
    assert!(matches!(
        load_text(&runtime, "(component)"),
        Err(LoadError::Stopped)
    ));
    drop(hold);
    thread::sleep(Duration::from_millis(200));
    assert!(!compiled.load(Ordering::SeqCst), "it still loads");
}

#[test]
fn a_load_that_nobody_waits_for_anymore_is_not_compiled() {
    let runtime = Arc::new(start(NO_LIMITS));
    let (hold, slow) = slow_load(&runtime);
    let compiled = Arc::new(AtomicBool::new(false));

    let given_up = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            let compiled = Arc::clone(&compiled);
            let id = "com.alice.jingles".parse().unwrap();
            let load = runtime.load(id, WASM, move |_| {
                compiled.store(true, Ordering::SeqCst);
                Ok(())
            });
            tokio::time::timeout(Duration::from_millis(50), load).await
        });

    assert!(given_up.is_err());
    drop(hold);
    slow.join().unwrap().unwrap();
    load_text(&runtime, "(component)").unwrap();
    assert!(!compiled.load(Ordering::SeqCst));
}

#[test]
fn a_panic_while_it_loads_ends_only_that_load() {
    let runtime = start(NO_LIMITS);

    let failed = load(&runtime, WASM, |_| panic!("a bug in the host"));

    assert!(matches!(failed, Err(LoadError::Compile(_))));
    load_text(&runtime, "(component)").unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn modules_compile_at_the_lowest_priority() {
    let runtime = start(NO_LIMITS);
    let (niceness, compiles_at) = mpsc::channel();

    load(
        &runtime,
        wat::parse_str("(component)").unwrap(),
        move |_| {
            let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
            let after_name = &stat[stat.rfind(')').unwrap() + 2..];
            let nice: i32 = after_name.split(' ').nth(16).unwrap().parse().unwrap();
            niceness.send(nice).unwrap();
            Ok(())
        },
    )
    .unwrap();

    assert_eq!(compiles_at.recv(), Ok(19));
}

/// Another module may be the one that calls, so it must not be able to crash this one.
#[test]
fn arguments_that_dont_fit_are_refused_and_the_instance_goes_on() {
    let host = Host::new(NO_LIMITS);
    let instance = host.instance();

    for arguments in [
        vec![],
        vec![song(1, "one"), song(2, "two")],
        vec![Val::U32(1)],
        vec![Val::Record(vec![("id".to_owned(), Val::U64(1))])],
        vec![Val::Record(vec![
            ("id".to_owned(), Val::U64(1)),
            ("title".to_owned(), Val::U64(1)),
        ])],
        vec![Val::Record(vec![
            ("title".to_owned(), Val::String("one".to_owned())),
            ("id".to_owned(), Val::U64(1)),
        ])],
    ] {
        assert_eq!(
            run(&instance, "shout", arguments).unwrap_err(),
            CallError::WrongArguments
        );
    }
    assert_eq!(count(&instance), Ok(1));
}

#[test]
fn a_host_function_that_fails_or_panics_ends_only_its_caller() {
    let runtime = start(NO_LIMITS);
    let host_functions = |linker: &mut Linker<InstanceState>| {
        let mut gate = linker.instance(GATE)?;
        gate.func_wrap("wait", |_, ()| -> wasmtime::Result<()> {
            panic!("a bug in the host")
        })?;
        gate.func_wrap("who-am-i", |_, ()| -> wasmtime::Result<(String,)> {
            Err(wasmtime::Error::msg("the disk is gone"))
        })
    };
    let logic = load(&runtime, WASM, host_functions).unwrap();
    let instance = || within_time(runtime.instantiate(&logic, "a")).unwrap();
    let (fails, panics, other) = (instance(), instance(), instance());

    let problem = trap_text(run(&fails, "who-am-i", vec![]));
    assert_eq!(problem, "the disk is gone");
    for function in ["wait", "count"] {
        assert_eq!(
            run(&panics, function, vec![]).unwrap_err(),
            CallError::Unavailable
        );
    }
    assert!(!fails.is_available());
    assert_eq!(count(&other), Ok(1));
}

#[test]
fn a_host_function_that_waits_is_dropped_with_its_instance() {
    struct SetOnDrop(Arc<AtomicBool>);
    impl Drop for SetOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let runtime = start(NO_LIMITS);
    let dropped = Arc::new(AtomicBool::new(false));
    let (entered, has_entered) = mpsc::channel();
    let in_host = Arc::clone(&dropped);
    let logic = load(&runtime, WASM, move |linker| {
        let mut gate = linker.instance(GATE)?;
        gate.func_wrap_async("wait", move |_, ()| {
            let guard = SetOnDrop(Arc::clone(&in_host));
            let entered = entered.clone();
            Box::new(async move {
                let _guard = guard;
                entered.send(()).unwrap();
                std::future::pending::<wasmtime::Result<()>>().await
            })
        })?;
        gate.func_wrap("who-am-i", |_, ()| Ok((String::new(),)))
    })
    .unwrap();
    let instance = within_time(runtime.instantiate(&logic, "a")).unwrap();
    let waiting = instance.call(COMMANDS, "wait", vec![]);
    has_entered.recv_timeout(WAIT).unwrap();
    assert!(!dropped.load(Ordering::SeqCst));

    drop(instance);

    assert_eq!(within_time(waiting).unwrap_err(), CallError::Unavailable);
    assert!(dropped.load(Ordering::SeqCst));
}

fn load_text(runtime: &ModuleRuntime, text: &str) -> Result<Logic, LoadError> {
    load(runtime, wat::parse_str(text).unwrap(), |_| Ok(()))
}

#[test]
fn a_file_that_is_not_a_component_is_refused() {
    let runtime = start(NO_LIMITS);
    let core_module = wat::parse_str("(module)").unwrap();
    let whole = WASM;

    for wasm in [
        &b""[..],
        b"the logic",
        b"(component)",
        &core_module,
        &whole[..whole.len() / 2],
    ] {
        let refused = load(&runtime, wasm.to_vec(), |_| Ok(()));

        assert!(matches!(refused, Err(LoadError::Compile(_))));
    }
}

#[test]
fn logic_that_is_too_large_is_refused() {
    let runtime = start(NO_LIMITS);

    let too_large = load(&runtime, vec![0; MAX_LOGIC_BYTES + 1], |_| Ok(()));
    let nonsense = load(&runtime, vec![0; MAX_LOGIC_BYTES], |_| Ok(()));

    assert!(matches!(too_large, Err(LoadError::TooLarge)));
    assert!(matches!(nonsense, Err(LoadError::Compile(_))));
}

/// wasmtime writes out what a component makes, so these double with every level. With 35 of them
/// the app would run out of memory. With these it only takes a second when nothing refuses them.
#[test]
fn a_small_file_that_becomes_huge_is_refused() {
    let twice_the_inner = (0..21).fold("(component $c)".to_owned(), |inner, _| {
        let instance = "(instance (instantiate $c))";
        format!("(component $c {inner} {instance} {instance})")
    });
    let twice_the_one_before: String = (1..21)
        .map(|level| {
            let alias = format!("(alias outer 1 $c{} (component))", level - 1);
            format!("(component $c{level} {alias} {alias})")
        })
        .collect();
    let instances: String = (1..14)
        .map(|level| {
            let inner = format!("(instance $i{})", level - 1);
            format!(r#"(instance $i{level} (export "a" {inner}) (export "b" {inner}))"#)
        })
        .collect();
    let copies = r#"(instance (export "a" (instance $i13)))"#.repeat(80);
    let runtime = start(NO_LIMITS);

    for text in [
        format!("(component {twice_the_inner} (instance (instantiate $c)))"),
        format!("(component (component $c0) {twice_the_one_before})"),
        format!("(component (instance $i0) {instances} {copies})"),
    ] {
        let wasm = wat::parse_str(&text).unwrap();
        assert!(wasm.len() < 2_000);

        let refused = load_text(&runtime, &text);

        assert!(matches!(refused, Err(LoadError::TooComplex(_))), "{text}");
    }
}

/// wasmtime keeps track of every value at every branch. With ten times as many of both, these
/// would take more memory than most computers have. With these it takes about 500 MB when nothing
/// refuses them.
#[test]
fn code_that_takes_too_much_memory_to_compile_is_refused() {
    let runtime = start(NO_LIMITS);
    let values = 1_000;
    let set: String = (1..values)
        .map(|local| format!("(local.set {local} (i32.mul (local.get 0) (i32.const {local})))"))
        .collect();
    let used: String = (1..values)
        .map(|local| format!("(local.set 0 (i32.add (local.get 0) (local.get {local})))"))
        .collect();
    let locals = "i32 ".repeat(values);

    for branch in [
        "(if (local.get 0) (then))",
        "(memory.fill (local.get 0) (i32.const 0) (i32.const 1))",
    ] {
        let branches = branch.repeat(8_000);
        let text = format!(
            "(component (core module (memory 1)
                (func (param i32) (local {locals}) {set} {branches} {used})))"
        );

        let refused = load_text(&runtime, &text);

        assert!(matches!(refused, Err(LoadError::TooComplex(_))), "{branch}");
    }
}

#[test]
fn a_module_that_needs_what_the_host_doesnt_have_is_refused() {
    let runtime = start(NO_LIMITS);

    let imports = |interface: &str| {
        let import = format!("(import \"{interface}\" (instance (export \"read\" (func))))");
        load_text(&runtime, &format!("(component {import})"))
    };
    let news = "streamline:later/news@1.0.0";
    // The app has HTTPS for a module, and not in the way of WASI.
    let http = "wasi:http/types@0.2.0";
    let without_gate = load(&runtime, WASM, |_| Ok(()));

    for (refused, missing) in [
        (imports(news), news),
        (imports(http), http),
        (without_gate, GATE),
    ] {
        let Err(LoadError::Unsatisfied(problem)) = refused else {
            panic!("it loads without {missing}");
        };
        assert!(problem.contains(missing), "{problem}");
    }
}

const HANGS_AT_ITS_START: &str = "(component
    (core module $m (func $start (loop br 0)) (start $start))
    (core instance (instantiate $m)))";

#[test]
fn a_module_that_hangs_as_it_starts_holds_up_nobody() {
    let host = Host::new(NO_LIMITS);
    let other = host.instance();
    let hangs = load_text(&host.runtime, HANGS_AT_ITS_START).unwrap();

    let answer = within_time(async {
        tokio::select! {
            biased;
            _ = host.runtime.instantiate(&hangs, "a") => panic!("it starts"),
            answer = async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                other.call(COMMANDS, "count", vec![]).await
            } => answer,
        }
    });

    assert!(matches!(answer, Ok(Some(Val::U32(1)))));
}

#[test]
fn a_module_that_hangs_or_wants_too_much_as_it_starts_doesnt_start() {
    let runtime = start(Limits {
        time: Duration::from_millis(50),
        ..NO_LIMITS
    });
    let start = |text: &str| {
        let logic = load_text(&runtime, text).unwrap();
        match within_time(runtime.instantiate(&logic, "a")) {
            Err(CallError::Crashed(crash)) => crash,
            Err(other) => panic!("{other}"),
            Ok(_) => panic!("it starts"),
        }
    };

    assert_eq!(start(HANGS_AT_ITS_START), Crash::OutOfTime);

    for greedy in [
        "(core module $m (memory 257)) (core instance (instantiate $m))",
        "(core module $m (memory 1)) (core instance (instantiate $m))
         (core instance (instantiate $m))",
        "(core module $m (table 100001 funcref)) (core instance (instantiate $m))",
    ] {
        let crash = start(&format!("(component {greedy})"));
        assert!(matches!(&crash, Crash::Trapped(_)), "{crash}");
    }
    let parts = "(core instance (instantiate $m))".repeat(11);
    let tables = "(table 1 funcref)".repeat(11);
    for many in [
        format!("(component (core module $m) {parts})"),
        format!("(component (core module $m {tables}) (core instance (instantiate $m)))"),
    ] {
        let crash = start(&many);
        assert!(matches!(&crash, Crash::Trapped(_)), "{crash}");
    }
}

/// A small list can point at the same megabyte many times. What the module has for itself doesn't count:
/// one call hands over 16 MiB at most.
#[test]
fn an_answer_that_is_far_bigger_than_the_module_is_refused() {
    let runtime = start(Limits::default());
    let logic = load_text(
        &runtime,
        r#"(component
            (core module $m
                (memory (export "memory") 32)
                (func (export "answer") (result i32)
                    (local $at i32)
                    (loop $next
                        ;; Every string is the first MiB of the memory.
                        (i32.store offset=1048576 (local.get $at) (i32.const 0))
                        (i32.store offset=1048580 (local.get $at) (i32.const 1048576))
                        (br_if $next (i32.lt_u
                            (local.tee $at (i32.add (local.get $at) (i32.const 8)))
                            (i32.const 256))))
                    (i32.store (i32.const 2000000) (i32.const 1048576))
                    (i32.store (i32.const 2000004) (i32.const 32))
                    (i32.const 2000000)))
            (core instance $i (instantiate $m))
            (func $answer (result (list string))
                (canon lift (core func $i "answer") (memory (core memory $i "memory"))))
            (instance $commands (export "answer" (func $answer)))
            (export "test:module/commands@1.0.0" (instance $commands)))"#,
    )
    .unwrap();
    let instance = within_time(runtime.instantiate(&logic, "a")).unwrap();

    let problem = trap_text(run(&instance, "answer", vec![]));

    assert!(problem.contains("fuel"), "{problem}");
}
