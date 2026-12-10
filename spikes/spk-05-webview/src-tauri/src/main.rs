// SPK-05 webview audit spike. Throwaway code: see ../README.md.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

struct SpikeConfig {
    bench_out: Option<PathBuf>,
    event_log: Option<PathBuf>,
    control_file: Option<PathBuf>,
    native_drag_drop: bool,
    phase_seconds: u64,
    run_label: String,
}

impl SpikeConfig {
    fn from_env() -> Self {
        let env_path = |name: &str| std::env::var_os(name).map(PathBuf::from);
        Self {
            bench_out: env_path("SPK05_BENCH_OUT"),
            event_log: env_path("SPK05_EVENT_LOG"),
            control_file: env_path("SPK05_CONTROL"),
            native_drag_drop: std::env::var("SPK05_NATIVE_DND").as_deref() == Ok("1"),
            phase_seconds: std::env::var("SPK05_PHASE_SECONDS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(10),
            run_label: std::env::var("SPK05_LABEL").unwrap_or_else(|_| "manual".into()),
        }
    }
}

#[derive(Default)]
struct SpikeState {
    meter_stops: Mutex<HashMap<String, Arc<AtomicBool>>>,
    phase_start: Mutex<Option<(Instant, HashMap<u32, ProcessSample>)>>,
    results: Mutex<Vec<Value>>,
    system: Mutex<Option<System>>,
}

#[derive(Clone, Serialize)]
struct ProcessSample {
    pid: u32,
    name: String,
    role: String,
    rss_bytes: u64,
    pss_bytes: Option<u64>,
    uss_bytes: Option<u64>,
    cpu_ms: u64,
}

fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn process_role(name: &str, command_line: &str) -> String {
    let lower = name.to_lowercase();
    // Linux truncates process names to 15 characters ("WebKitWebProces").
    if lower.starts_with("webkitwebproc") || lower.contains("webkit.webcontent") {
        return "web".into();
    }
    if lower.starts_with("webkitnetwork") || lower.contains("webkit.networking") {
        return "network".into();
    }
    if lower.starts_with("webkitgpu") || lower.contains("webkit.gpu") {
        return "gpu".into();
    }
    if lower.contains("msedgewebview2") {
        for (flag, role) in [
            ("--type=renderer", "web"),
            ("--type=gpu-process", "gpu"),
            ("--type=utility", "utility"),
            ("--type=crashpad", "crashpad"),
        ] {
            if command_line.contains(flag) {
                return role.into();
            }
        }
        return "browser".into();
    }
    "other".into()
}

#[cfg(target_os = "linux")]
fn linux_proportional_memory(pid: u32) -> (Option<u64>, Option<u64>) {
    let Ok(rollup) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) else {
        return (None, None);
    };
    let field_kib = |field: &str| {
        rollup.lines().find_map(|line| {
            let rest = line.strip_prefix(field)?;
            rest.trim()
                .trim_end_matches("kB")
                .trim()
                .parse::<u64>()
                .ok()
        })
    };
    let pss = field_kib("Pss:").map(|kib| kib * 1024);
    let private_kib =
        field_kib("Private_Clean:").unwrap_or(0) + field_kib("Private_Dirty:").unwrap_or(0);
    (pss, Some(private_kib * 1024))
}

#[cfg(not(target_os = "linux"))]
fn linux_proportional_memory(_pid: u32) -> (Option<u64>, Option<u64>) {
    (None, None)
}

/// The app process, its descendants, and on macOS the WebKit XPC services started after it
/// (launchd is their parent, so the tree walk misses them).
fn sample_processes(state: &SpikeState) -> HashMap<u32, ProcessSample> {
    let mut system_guard = state.system.lock().unwrap();
    let system = system_guard.get_or_insert_with(System::new);
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_memory()
            .with_cpu()
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    let own_pid = Pid::from_u32(std::process::id());
    let own_start = system
        .process(own_pid)
        .map(|process| process.start_time())
        .unwrap_or(0);
    let mut tree: HashSet<Pid> = HashSet::from([own_pid]);
    loop {
        let before = tree.len();
        for (pid, process) in system.processes() {
            let is_process = process.thread_kind().is_none();
            if is_process
                && process
                    .parent()
                    .is_some_and(|parent| tree.contains(&parent))
            {
                tree.insert(*pid);
            }
        }
        if tree.len() == before {
            break;
        }
    }
    if cfg!(target_os = "macos") {
        for (pid, process) in system.processes() {
            let name = process.name().to_string_lossy();
            if name.starts_with("com.apple.WebKit") && process.start_time() + 1 >= own_start {
                tree.insert(*pid);
            }
        }
    }
    tree.iter()
        .filter_map(|pid| system.process(*pid))
        .map(|process| {
            let pid = process.pid().as_u32();
            let name = process.name().to_string_lossy().to_string();
            let command_line = process
                .cmd()
                .iter()
                .map(|part| part.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ");
            let role = if pid == std::process::id() {
                "app".into()
            } else {
                process_role(&name, &command_line)
            };
            let (pss_bytes, uss_bytes) = linux_proportional_memory(pid);
            let sample = ProcessSample {
                pid,
                name,
                role,
                rss_bytes: process.memory(),
                pss_bytes,
                uss_bytes,
                cpu_ms: process.accumulated_cpu_time(),
            };
            (pid, sample)
        })
        .collect()
}

fn sum_by_role<F: Fn(&ProcessSample) -> u64>(
    samples: &HashMap<u32, ProcessSample>,
    metric: F,
) -> Value {
    let mut by_role: HashMap<String, u64> = HashMap::new();
    let mut total = 0;
    for sample in samples.values() {
        *by_role.entry(sample.role.clone()).or_default() += metric(sample);
        total += metric(sample);
    }
    json!({ "total": total, "byRole": by_role })
}

fn append_event_log(config: &SpikeConfig, line: &Value) {
    let Some(path) = &config.event_log else {
        return;
    };
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

#[tauri::command]
fn bench_config(config: State<'_, SpikeConfig>) -> Value {
    json!({
        "bench": config.bench_out.is_some(),
        "phaseSeconds": config.phase_seconds,
        "label": config.run_label,
        "nativeDragDrop": config.native_drag_drop,
    })
}

#[tauri::command]
fn start_meters(
    window: tauri::WebviewWindow,
    spike: State<'_, SpikeState>,
    count: u32,
    hz: u32,
    raw: bool,
    on_frame: Channel<InvokeResponseBody>,
) {
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(previous) = spike
        .meter_stops
        .lock()
        .unwrap()
        .insert(window.label().to_string(), stop.clone())
    {
        previous.store(true, Ordering::Relaxed);
    }
    std::thread::spawn(move || {
        let period = Duration::from_secs_f64(1.0 / hz as f64);
        let mut next_deadline = Instant::now();
        let mut sequence: u32 = 0;
        let mut levels = vec![0f32; count as usize * 4];
        while !stop.load(Ordering::Relaxed) {
            let phase = sequence as f32 * 0.21;
            for (index, level) in levels.iter_mut().enumerate() {
                *level = 0.5 + 0.45 * (phase + index as f32 * 0.37).sin();
            }
            let sent_at = now_epoch_ms();
            let body = if raw {
                let mut bytes = Vec::with_capacity(16 + levels.len() * 4);
                bytes.extend_from_slice(&sent_at.to_le_bytes());
                bytes.extend_from_slice(&sequence.to_le_bytes());
                bytes.extend_from_slice(&count.to_le_bytes());
                for level in &levels {
                    bytes.extend_from_slice(&level.to_le_bytes());
                }
                InvokeResponseBody::Raw(bytes)
            } else {
                InvokeResponseBody::Json(
                    json!({ "t": sent_at, "s": sequence, "m": levels }).to_string(),
                )
            };
            if on_frame.send(body).is_err() {
                break;
            }
            sequence = sequence.wrapping_add(1);
            next_deadline += period;
            let now = Instant::now();
            if next_deadline > now {
                std::thread::sleep(next_deadline - now);
            } else {
                next_deadline = now;
            }
        }
    });
}

#[tauri::command]
fn stop_meters(window: tauri::WebviewWindow, spike: State<'_, SpikeState>) {
    if let Some(stop) = spike.meter_stops.lock().unwrap().remove(window.label()) {
        stop.store(true, Ordering::Relaxed);
    }
}

// Sampling every process takes a few hundred ms. Commands without `async` run on the main
// thread, which also delivers Channel messages, so these must stay async.
#[tauri::command]
async fn phase_begin(spike: State<'_, SpikeState>) -> Result<(), String> {
    let samples = sample_processes(&spike);
    *spike.phase_start.lock().unwrap() = Some((Instant::now(), samples));
    Ok(())
}

#[tauri::command]
async fn phase_end(spike: State<'_, SpikeState>, name: String, js: Value) -> Result<Value, String> {
    let end_samples = sample_processes(&spike);
    let Some((started, start_samples)) = spike.phase_start.lock().unwrap().take() else {
        return Ok(Value::Null);
    };
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut cpu_by_role: HashMap<String, f64> = HashMap::new();
    let mut cpu_total = 0.0;
    for (pid, end) in &end_samples {
        let start_cpu = start_samples
            .get(pid)
            .map(|sample| sample.cpu_ms)
            .unwrap_or(0);
        let percent = end.cpu_ms.saturating_sub(start_cpu) as f64 / wall_ms * 100.0;
        *cpu_by_role.entry(end.role.clone()).or_default() += percent;
        cpu_total += percent;
    }
    let result = json!({
        "kind": "phase",
        "name": name,
        "wallMs": wall_ms,
        "cpuPercent": { "total": cpu_total, "byRole": cpu_by_role },
        "js": js,
    });
    spike.results.lock().unwrap().push(result.clone());
    Ok(result)
}

#[tauri::command]
async fn mem_snapshot(
    spike: State<'_, SpikeState>,
    app: AppHandle,
    tag: String,
) -> Result<Value, String> {
    let samples = sample_processes(&spike);
    let mut processes: Vec<&ProcessSample> = samples.values().collect();
    processes.sort_by_key(|sample| sample.pid);
    let result = json!({
        "kind": "memory",
        "tag": tag,
        "windows": app.webview_windows().len(),
        "rss": sum_by_role(&samples, |sample| sample.rss_bytes),
        "pss": sum_by_role(&samples, |sample| sample.pss_bytes.unwrap_or(0)),
        "uss": sum_by_role(&samples, |sample| sample.uss_bytes.unwrap_or(0)),
        "processes": processes,
    });
    spike.results.lock().unwrap().push(result.clone());
    Ok(result)
}

#[tauri::command]
async fn open_popout(
    app: AppHandle,
    config: State<'_, SpikeConfig>,
    index: u32,
) -> Result<(), String> {
    let label = format!("module-{index}");
    let mut builder =
        WebviewWindowBuilder::new(&app, &label, WebviewUrl::App("popout.html".into()))
            .title(format!("SPK-05 {label}"))
            .inner_size(420.0, 360.0)
            .position(880.0 + 40.0 * index as f64, 40.0 * index as f64);
    if !config.native_drag_drop {
        builder = builder.disable_drag_drop_handler();
    }
    builder.build().map(|_| ()).map_err(|err| err.to_string())
}

/// Sync on purpose: shows what a slow sync command does to Channel delivery.
#[tauri::command]
fn block_main_thread(milliseconds: u64) {
    std::thread::sleep(Duration::from_millis(milliseconds));
}

#[tauri::command]
fn close_popout(app: AppHandle, label: String) {
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.destroy();
    }
}

#[tauri::command]
fn popout_ready(app: AppHandle, window: tauri::WebviewWindow) {
    let _ = app.emit_to("main", "popout-ready", window.label());
}

#[tauri::command]
fn log_event(config: State<'_, SpikeConfig>, window: tauri::WebviewWindow, event: Value) {
    let line = json!({ "t": now_epoch_ms(), "window": window.label(), "event": event });
    append_event_log(&config, &line);
}

#[tauri::command]
fn bench_finish(
    app: AppHandle,
    config: State<'_, SpikeConfig>,
    spike: State<'_, SpikeState>,
    env: Value,
) {
    if let Some(path) = &config.bench_out {
        let report = json!({
            "label": config.run_label,
            "os": std::env::consts::OS,
            "nativeDragDrop": config.native_drag_drop,
            "phaseSeconds": config.phase_seconds,
            "webviewEnv": env,
            "envVars": {
                "GDK_BACKEND": std::env::var("GDK_BACKEND").ok(),
                "WEBKIT_DISABLE_DMABUF_RENDERER": std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").ok(),
                "WEBKIT_DISABLE_COMPOSITING_MODE": std::env::var("WEBKIT_DISABLE_COMPOSITING_MODE").ok(),
            },
            "results": *spike.results.lock().unwrap(),
        });
        let _ = std::fs::write(path, serde_json::to_string_pretty(&report).unwrap());
    }
    app.exit(0);
}

/// Lets the test scripts drive the pages: each line appended to SPK05_CONTROL is
/// `<window label> <json>` and is emitted to that window as a `control` event.
fn watch_control_file(app: AppHandle, path: PathBuf) {
    std::thread::spawn(move || {
        let mut offset = 0u64;
        let mut pending = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let Ok(mut file) = std::fs::File::open(&path) else {
                continue;
            };
            if file.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut chunk = String::new();
            if let Ok(read) = file.read_to_string(&mut chunk) {
                offset += read as u64;
            }
            pending.push_str(&chunk);
            while let Some(newline) = pending.find('\n') {
                let line: String = pending.drain(..=newline).collect();
                let Some((label, payload)) = line.trim().split_once(' ') else {
                    continue;
                };
                if let Ok(command) = serde_json::from_str::<Value>(payload) {
                    let _ = app.emit_to(label, "control", command);
                }
            }
        }
    });
}

fn main() {
    let config = SpikeConfig::from_env();
    let native_drag_drop = config.native_drag_drop;
    let control_file = config.control_file.clone();
    tauri::Builder::default()
        .manage(config)
        .manage(SpikeState::default())
        .invoke_handler(tauri::generate_handler![
            bench_config,
            start_meters,
            stop_meters,
            phase_begin,
            phase_end,
            mem_snapshot,
            open_popout,
            block_main_thread,
            close_popout,
            popout_ready,
            log_event,
            bench_finish,
        ])
        .setup(move |app| {
            let mut builder =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("SPK-05 main")
                    .inner_size(900.0, 700.0)
                    .position(0.0, 0.0);
            if !native_drag_drop {
                builder = builder.disable_drag_drop_handler();
            }
            builder.build()?;
            if let Some(path) = control_file {
                watch_control_file(app.handle().clone(), path);
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running the SPK-05 spike");
}
