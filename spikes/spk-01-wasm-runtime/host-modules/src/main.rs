use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value as Json, json};
use tokio::sync::{mpsc, oneshot};
use wasmtime::component::types::{ComponentFunc, ComponentItem};
use wasmtime::component::{Component, Func, HasSelf, Instance, Linker, Type, Val};
use wasmtime::{
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline, bail, format_err,
};

mod deck {
    wasmtime::component::bindgen!({
        path: "../wit-modules",
        world: "deck-module",
        exports: { default: async },
    });
}

mod queue {
    wasmtime::component::bindgen!({
        path: "../wit-modules",
        world: "queue-module",
        imports: { default: async },
        exports: { default: async },
    });
}

use queue::streamline::spike_modules::dialogs;

const MEMORY_LIMIT_BYTES: usize = 16 << 20;
const CPU_BUDGET: Duration = Duration::from_millis(10);
const DIALOG_DELAY: Duration = Duration::from_millis(300);
const DECK_COMMANDS: &str = "streamline:deck/commands@1.0.0";

type Mailboxes = Arc<HashMap<String, mpsc::Sender<Call>>>;

struct HostState {
    limits: StoreLimits,
    mailboxes: Mailboxes,
    dialog_delay: Duration,
    call_started: Instant,
    waited: Duration,
}

impl dialogs::Host for HostState {
    async fn pick_song(&mut self) -> Option<queue::streamline::deck::types::SongRef> {
        let waiting_since = Instant::now();
        if !self.dialog_delay.is_zero() {
            tokio::time::sleep(self.dialog_delay).await;
        }
        self.waited += waiting_since.elapsed();
        Some(queue::streamline::deck::types::SongRef {
            id: 7,
            title: "Picked song".to_string(),
        })
    }
}

enum Args {
    Json(Json),
    Vals(Vec<Val>),
}

enum Failure {
    Unavailable,
    Unsupported,
    Failed(wasmtime::Error),
}

struct Call {
    interface: Option<String>,
    method: String,
    args: Args,
    reply: oneshot::Sender<Result<Args, Failure>>,
}

fn new_store(engine: &Engine, mailboxes: &Mailboxes, dialog_delay: Duration) -> Store<HostState> {
    let limits = StoreLimitsBuilder::new()
        .memory_size(MEMORY_LIMIT_BYTES)
        .build();
    let mut store = Store::new(
        engine,
        HostState {
            limits,
            mailboxes: mailboxes.clone(),
            dialog_delay,
            call_started: Instant::now(),
            waited: Duration::ZERO,
        },
    );
    store.limiter(|state| &mut state.limits);
    // The budget counts the guest's own time. Time spent waiting in host imports doesn't count.
    store.epoch_deadline_callback(|state| {
        let host = state.data();
        if host.call_started.elapsed().saturating_sub(host.waited) > CPU_BUDGET {
            return Err(Trap::Interrupt.into());
        }
        Ok(UpdateDeadline::Continue(1))
    });
    store
}

fn begin_call(store: &mut Store<HostState>) {
    let host = store.data_mut();
    host.call_started = Instant::now();
    host.waited = Duration::ZERO;
    store.set_epoch_deadline(1);
}

async fn run_instance(
    mut store: Store<HostState>,
    instance: Instance,
    mut mailbox: mpsc::Receiver<Call>,
) {
    while let Some(call) = mailbox.recv().await {
        let outcome = invoke(
            &mut store,
            &instance,
            call.interface.as_deref(),
            &call.method,
            call.args,
        )
        .await;
        let _ = call.reply.send(outcome);
    }
}

/// Looks `interface` up by name and version. A request for `commands@1.3.0` finds an export of
/// `commands@1.0.0` (wasmtime matches semver-compatible names), so the method lookup decides.
fn find_func(
    store: &mut Store<HostState>,
    instance: &Instance,
    interface: Option<&str>,
    method: &str,
) -> Option<Func> {
    let interface_index = match interface {
        Some(name) => Some(instance.get_export_index(&mut *store, None, name)?),
        None => None,
    };
    let method_index = instance.get_export_index(&mut *store, interface_index.as_ref(), method)?;
    instance.get_func(&mut *store, method_index)
}

async fn invoke(
    store: &mut Store<HostState>,
    instance: &Instance,
    interface: Option<&str>,
    method: &str,
    args: Args,
) -> Result<Args, Failure> {
    let func = find_func(store, instance, interface, method).ok_or(Failure::Unsupported)?;
    let func_type = func.ty(&*store);
    let (params, reply_as_json) = match args {
        Args::Json(payload) => (
            json_to_params(&func_type, &payload).map_err(Failure::Failed)?,
            true,
        ),
        Args::Vals(params) => (params, false),
    };
    let mut results = vec![Val::Bool(false); func_type.results().len()];
    begin_call(store);
    func.call_async(&mut *store, &params, &mut results)
        .await
        .map_err(Failure::Failed)?;
    Ok(if reply_as_json {
        Args::Json(results.first().map_or(Json::Null, val_to_json))
    } else {
        Args::Vals(results)
    })
}

async fn rpc(
    mailboxes: &Mailboxes,
    instance_id: &str,
    interface: Option<&str>,
    method: &str,
    args: Args,
) -> Result<Args, Failure> {
    let mailbox = mailboxes.get(instance_id).ok_or(Failure::Unavailable)?;
    let (reply, answer) = oneshot::channel();
    let call = Call {
        interface: interface.map(str::to_string),
        method: method.to_string(),
        args,
        reply,
    };
    mailbox.send(call).await.map_err(|_| Failure::Unavailable)?;
    answer.await.map_err(|_| Failure::Unavailable)?
}

/// Defines every `<package>/client@<version>` import of `component` as host functions that
/// forward to the target instance's `<package>/commands@<version>` export. The host has no
/// bindings for the interface: it reads the function names from the component's type.
fn link_clients(linker: &mut Linker<HostState>, component: &Component) -> wasmtime::Result<()> {
    let engine = linker.engine().clone();
    let component_type = component.component_type();
    for (import_name, import) in component_type.imports(&engine) {
        let (Some((package, version)), ComponentItem::ComponentInstance(client_type)) =
            (import_name.split_once("/client@"), import.ty)
        else {
            continue;
        };
        let target_interface = format!("{package}/commands@{version}");
        let mut client = linker.instance(import_name)?;
        for (method, _) in client_type.exports(&engine) {
            let target_interface = target_interface.clone();
            let method_name = method.to_string();
            client.func_new_async(method, move |mut store, _func_type, params, results| {
                let mailboxes = store.data().mailboxes.clone();
                let target_interface = target_interface.clone();
                let method_name = method_name.clone();
                Box::new(async move {
                    let waiting_since = Instant::now();
                    results[0] = forward(&mailboxes, &target_interface, &method_name, params).await;
                    store.data_mut().waited += waiting_since.elapsed();
                    Ok(())
                })
            })?;
        }
    }
    Ok(())
}

async fn forward(mailboxes: &Mailboxes, interface: &str, method: &str, params: &[Val]) -> Val {
    let Some((Val::String(target), args)) = params.split_first() else {
        return call_error("unsupported");
    };
    match rpc(
        mailboxes,
        target,
        Some(interface),
        method,
        Args::Vals(args.to_vec()),
    )
    .await
    {
        Ok(Args::Vals(mut results)) => results.remove(0),
        Err(Failure::Unsupported) => call_error("unsupported"),
        _ => call_error("unavailable"),
    }
}

fn call_error(case: &str) -> Val {
    Val::Result(Err(Some(Box::new(Val::Variant(case.to_string(), None)))))
}

fn json_to_params(func_type: &ComponentFunc, payload: &Json) -> wasmtime::Result<Vec<Val>> {
    func_type
        .params()
        .map(|(name, ty)| json_to_val(&ty, &payload[name]))
        .collect()
}

// Covers the types this spike's WIT uses. The real host needs every WIT type.
fn json_to_val(ty: &Type, value: &Json) -> wasmtime::Result<Val> {
    Ok(match (ty, value) {
        (Type::U64, Json::Number(number)) => Val::U64(
            number
                .as_u64()
                .ok_or_else(|| format_err!("{number} isn't a u64"))?,
        ),
        (Type::String, Json::String(text)) => Val::String(text.clone()),
        (Type::Record(record), Json::Object(_)) => Val::Record(
            record
                .fields()
                .map(|field| {
                    Ok((
                        field.name.to_string(),
                        json_to_val(&field.ty, &value[field.name])?,
                    ))
                })
                .collect::<wasmtime::Result<_>>()?,
        ),
        _ => bail!("{value} doesn't match the WIT type"),
    })
}

fn val_to_json(val: &Val) -> Json {
    match val {
        Val::U64(number) => json!(number),
        Val::String(text) => json!(text),
        Val::Record(fields) => fields
            .iter()
            .map(|(name, field)| (name.clone(), val_to_json(field)))
            .collect(),
        Val::Variant(case, payload) => tagged(case, payload),
        Val::Result(Ok(payload)) => tagged("ok", payload),
        Val::Result(Err(payload)) => tagged("err", payload),
        other => unimplemented!("the spike's WIT doesn't use {other:?}"),
    }
}

fn tagged(tag: &str, payload: &Option<Box<Val>>) -> Json {
    Json::Object(Map::from_iter([(
        tag.to_string(),
        payload.as_deref().map_or(Json::Null, val_to_json),
    )]))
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

fn describe(outcome: &Result<Args, Failure>) -> String {
    match outcome {
        Ok(Args::Json(value)) => value.to_string(),
        Ok(Args::Vals(values)) => format!("{values:?}"),
        Err(Failure::Unavailable) => "unavailable".to_string(),
        Err(Failure::Unsupported) => "unsupported".to_string(),
        Err(Failure::Failed(error)) => match error.downcast_ref::<Trap>() {
            Some(trap) => format!("Trap::{trap:?}"),
            None => format!("failed: {error}"),
        },
    }
}

macro_rules! bench {
    ($name:expr, $iterations:expr, $call:expr) => {{
        let iterations: u32 = $iterations;
        for _ in 0..iterations / 10 {
            let _ = std::hint::black_box($call);
        }
        let started = Instant::now();
        for _ in 0..iterations {
            let _ = std::hint::black_box($call);
        }
        report(
            $name,
            started.elapsed().as_nanos() as f64 / f64::from(iterations),
            "ns/call",
        );
    }};
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> wasmtime::Result<()> {
    let mut args = std::env::args().skip(1);
    let usage = "usage: host-modules <guest_deck.wasm> <guest_queue.wasm>";
    let deck_bytes = std::fs::read(args.next().expect(usage))?;
    let queue_bytes = std::fs::read(args.next().expect(usage))?;
    report_text(
        "runtime",
        "wasmtime 51 components, async host imports on fibers, concurrency_support(false), epoch deadline per call",
    );
    report_text(
        "platform",
        &format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    );

    let mut engine_config = Config::new();
    engine_config.epoch_interruption(true);
    engine_config.concurrency_support(false);
    let engine = Engine::new(&engine_config)?;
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

    let deck_component = Component::new(&engine, &deck_bytes)?;
    let queue_component = Component::new(&engine, &queue_bytes)?;
    let (deck_sender, deck_mailbox) = mpsc::channel(64);
    let (waiting_queue_sender, waiting_queue_mailbox) = mpsc::channel(64);
    let (quick_queue_sender, quick_queue_mailbox) = mpsc::channel(64);
    let mailboxes: Mailboxes = Arc::new(HashMap::from([
        ("deck-1".to_string(), deck_sender),
        ("queue-1".to_string(), waiting_queue_sender),
        ("queue-2".to_string(), quick_queue_sender),
    ]));

    // Both guests format strings, so std's panic and allocation-failure paths pull in WASI
    // imports. They stay undefined: calling one traps.
    let mut deck_linker = Linker::new(&engine);
    deck_linker.define_unknown_imports_as_traps(&deck_component)?;
    let mut deck_store = new_store(&engine, &mailboxes, Duration::ZERO);
    let deck_instance = deck_linker
        .instantiate_async(&mut deck_store, &deck_component)
        .await?;
    let deck_bindings = deck::DeckModule::new(&mut deck_store, &deck_instance)?;
    let deck_commands = deck_bindings.streamline_deck_commands();
    let load = find_func(&mut deck_store, &deck_instance, Some(DECK_COMMANDS), "load")
        .expect("the deck exports load");
    let load_type = load.ty(&deck_store);
    let song = deck::streamline::deck::types::SongRef {
        id: 7,
        title: "Intro".to_string(),
    };
    let song_vals = vec![Val::Record(vec![
        ("id".to_string(), Val::U64(7)),
        ("title".to_string(), Val::String("Intro".to_string())),
    ])];
    let song_json = json!({ "song": { "id": 7, "title": "Intro" } });
    let mut results = vec![Val::Bool(false)];

    bench!("deck_load_typed", 100_000, {
        begin_call(&mut deck_store);
        deck_commands.call_load(&mut deck_store, &song).await?
    });
    bench!("deck_load_dynamic", 100_000, {
        begin_call(&mut deck_store);
        load.call_async(&mut deck_store, &song_vals, &mut results)
            .await?
    });
    bench!("deck_load_dynamic_without_fiber", 100_000, {
        begin_call(&mut deck_store);
        load.call(&mut deck_store, &song_vals, &mut results)?
    });
    bench!("deck_load_from_json", 100_000, {
        let params = json_to_params(&load_type, &song_json)?;
        begin_call(&mut deck_store);
        load.call_async(&mut deck_store, &params, &mut results)
            .await?;
        val_to_json(&results[0])
    });

    let mut default_config = Config::new();
    default_config.epoch_interruption(true);
    let default_engine = Engine::new(&default_config)?;
    let default_component = Component::new(&default_engine, &deck_bytes)?;
    let mut default_linker = Linker::new(&default_engine);
    default_linker.define_unknown_imports_as_traps(&default_component)?;
    let mut default_store = new_store(&default_engine, &mailboxes, Duration::ZERO);
    let default_instance = default_linker
        .instantiate_async(&mut default_store, &default_component)
        .await?;
    let default_load = find_func(
        &mut default_store,
        &default_instance,
        Some(DECK_COMMANDS),
        "load",
    )
    .expect("the deck exports load");
    bench!("deck_load_dynamic_with_concurrency_support", 100_000, {
        begin_call(&mut default_store);
        default_load
            .call_async(&mut default_store, &song_vals, &mut results)
            .await?
    });
    bench!(
        "deck_load_dynamic_without_fiber_with_concurrency_support",
        100_000,
        {
            begin_call(&mut default_store);
            default_load.call(&mut default_store, &song_vals, &mut results)?
        }
    );
    tokio::spawn(run_instance(deck_store, deck_instance, deck_mailbox));

    let mut queue_linker = Linker::new(&engine);
    dialogs::add_to_linker::<_, HasSelf<_>>(&mut queue_linker, |state| state)?;
    link_clients(&mut queue_linker, &queue_component)?;
    queue_linker.define_unknown_imports_as_traps(&queue_component)?;
    for (dialog_delay, mailbox) in [
        (DIALOG_DELAY, waiting_queue_mailbox),
        (Duration::ZERO, quick_queue_mailbox),
    ] {
        let mut store = new_store(&engine, &mailboxes, dialog_delay);
        let instance = queue_linker
            .instantiate_async(&mut store, &queue_component)
            .await?;
        tokio::spawn(run_instance(store, instance, mailbox));
    }

    for (label, interface, method, payload) in [
        ("rpc_load", DECK_COMMANDS, "load", song_json.clone()),
        (
            "rpc_load_asking_for_1_3",
            "streamline:deck/commands@1.3.0",
            "load",
            song_json.clone(),
        ),
        (
            "rpc_load_asking_for_2_0",
            "streamline:deck/commands@2.0.0",
            "load",
            song_json.clone(),
        ),
        (
            "rpc_unknown_method",
            DECK_COMMANDS,
            "eject",
            song_json.clone(),
        ),
        (
            "rpc_payload_of_wrong_type",
            DECK_COMMANDS,
            "load",
            json!({ "song": { "id": "seven", "title": "Intro" } }),
        ),
        (
            "rpc_refused_by_module",
            DECK_COMMANDS,
            "load",
            json!({ "song": { "id": 7, "title": "" } }),
        ),
    ] {
        let outcome = rpc(
            &mailboxes,
            "deck-1",
            Some(interface),
            method,
            Args::Json(payload),
        )
        .await;
        report_text(label, &describe(&outcome));
    }
    bench!(
        "rpc_load_through_mailbox",
        50_000,
        rpc(
            &mailboxes,
            "deck-1",
            Some(DECK_COMMANDS),
            "load",
            Args::Json(song_json.clone()),
        )
        .await
    );

    let push_next = |deck: &str| Args::Vals(vec![Val::String(deck.to_string())]);
    let outcome = rpc(
        &mailboxes,
        "queue-2",
        None,
        "push-next",
        push_next("deck-1"),
    )
    .await;
    report_text("module_to_module", &describe(&outcome));
    let outcome = rpc(
        &mailboxes,
        "queue-2",
        None,
        "push-next",
        push_next("deck-9"),
    )
    .await;
    report_text("module_to_module_missing_target", &describe(&outcome));
    bench!(
        "module_to_module_through_mailboxes",
        50_000,
        rpc(
            &mailboxes,
            "queue-2",
            None,
            "push-next",
            push_next("deck-1")
        )
        .await
    );

    let started = Instant::now();
    let waiting_call = rpc(
        &mailboxes,
        "queue-1",
        None,
        "push-next",
        push_next("deck-1"),
    );
    tokio::pin!(waiting_call);
    let mut deck_calls_meanwhile = 0u32;
    let outcome = loop {
        tokio::select! {
            outcome = &mut waiting_call => break outcome,
            _ = rpc(&mailboxes, "deck-1", Some(DECK_COMMANDS), "load", Args::Json(song_json.clone())) => {
                deck_calls_meanwhile += 1;
            }
        }
    };
    report("waiting_import_call", elapsed_ms(started), "ms");
    report_text("waiting_import_outcome", &describe(&outcome));
    report(
        "deck_calls_served_while_queue_waited",
        f64::from(deck_calls_meanwhile),
        "calls",
    );

    let started = Instant::now();
    let outcome = rpc(&mailboxes, "queue-1", None, "spin", Args::Vals(Vec::new())).await;
    report("cpu_budget_spin", elapsed_ms(started), "ms");
    report_text("cpu_budget_spin_outcome", &describe(&outcome));

    ticker_running.store(false, Ordering::Relaxed);
    ticker.join().unwrap();
    Ok(())
}
