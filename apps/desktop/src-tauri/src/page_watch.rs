//! Watches the pages that have the UI of a plugin in them, and stops a plugin whose page hangs or
//! asks more than the app can take (ADR 0005). It goes on for as long as such a page is open.
//!
//! Every second it asks each page how its frames do. In WebKit a frame runs on the thread of the
//! page around it, so a plugin in an endless loop keeps the whole page from answering. In WebView2
//! the page does answer, and says which of its frames is silent.
//!
//! | What it sees | What it does |
//! |---|---|
//! | A page or frame that hangs | Stops the plugin. Its window closes its page and says so |
//! | A page that still hangs after that | Ends its web process, and opens the page of the app again |
//! | A plugin that sends more requests than it gets | Stops the plugin |
//! | Memory past a limit | Stops the plugin and ends the web process, which holds the queue |
//!
//! A page that is silent while the web processes compute nothing doesn't hang: the system or a
//! debugger holds it, or the computer has other things to do.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use streamline_plugin_host::{Flooding, ModuleLifecycle, ModuleUis, ModuleWindow, StopReason};
use tauri::{AppHandle, Manager, Runtime};
use tokio::sync::oneshot;
use tokio::time::{MissedTickBehavior, interval};

use crate::lifecycle::MAIN_WINDOW;
use crate::module_commands::{pop_out_label, popped_out_instance};
use crate::process_usage::{self, Usage};

const TICK: Duration = Duration::from_secs(1);

/// Less than this in a tick is not what a page in a loop computes, also when it has to share a core
/// with others. Then something holds the page, and another one draws its meters.
const REAL_WORK: Duration = Duration::from_millis(250);

/// How many ticks the memory gets to come back after a web process ended.
const TICKS_TO_SETTLE: u32 = 3;

/// A page hangs when it is this many ticks behind with its answers, and the web processes computed
/// this much meanwhile.
const HUNG: Silence = Silence {
    ticks: 4,
    cpu: Duration::from_secs(3),
};

/// By now WebKit has cut the script off (`SCRIPT_LIMIT` in graphics.rs) and the page has
/// closed the frame. A page that is still silent hangs in something that no limit stops.
const LOST: Silence = Silence {
    ticks: 8,
    cpu: Duration::from_secs(7),
};

/// WebKit can have cut a script off when a page was silent for this long, in CPU time. The limit is
/// 5 seconds (`SCRIPT_LIMIT` in graphics.rs), but the watch can miss the first and the last of them.
const CUT_OFF: Duration = Duration::from_millis(2500);

/// How many ticks in a row a page may lose every question. After WebKit cuts a script off it goes on
/// to lose what the host has it run, until something of the page itself runs, such as a timer. A page
/// that is slow, or held, doesn't lose a question but leaves it open.
const MOST_LOST_TICKS: u32 = 3;

/// A plugin can still be the one that hangs this many ticks after its turn to open ended. It can end
/// its turn itself.
const TICKS_AFTER_TURN: u32 = 5;

const MEMORY_LIMITS: MemoryLimits = MemoryLimits {
    app_growth: 1 << 30,
    web_process: 2 << 30,
};

/// Debug builds take another limit from here, in MB, so that a test needs no flood of gigabytes.
const MEMORY_LIMIT_ENV: &str = "STREAMLINE_PAGE_MEMORY_MB";

const QUESTION: &str = "window.modulePageStates?.() ?? {}";

/// Goes before the question to a page that lost scripts of the host, or may have. An update of the
/// store that was among them is never acknowledged, so the page has to subscribe again
/// (store.svelte.ts). The turns to open a module can wait for an answer that got lost
/// (module-pages.ts).
const SUBSCRIBE_AGAIN: &str = "window.dispatchEvent(new Event('host-updates-lost'));";

struct MemoryLimits {
    /// How much the app may grow while plugins have pages. Without a flood that is less than 300 MB:
    /// a plugin loads 200 MB of files at once, and the decks and streams have fixed buffers.
    app_growth: u64,
    /// How large a web process may get. With the page of the app that is about 200 MB.
    web_process: u64,
}

impl MemoryLimits {
    fn from_env() -> Self {
        let megabytes = std::env::var(MEMORY_LIMIT_ENV).ok();
        let bytes = megabytes.and_then(|megabytes| Some(megabytes.parse::<u64>().ok()? << 20));
        match bytes {
            Some(bytes) if cfg!(debug_assertions) => MemoryLimits {
                app_growth: bytes,
                web_process: bytes,
            },
            _ => MEMORY_LIMITS,
        }
    }
}

struct Silence {
    ticks: u32,
    cpu: Duration,
}

/// How the frame of a plugin does, as the page around it tells (module-pages.ts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum FrameState {
    Alive,
    Hung,
}

/// By the id of the window.
type Frames = HashMap<String, FrameState>;

/// What there is to see at one tick.
#[derive(Default)]
struct Seen {
    /// The windows with the page of a plugin.
    windows: Vec<ModuleWindow>,
    /// Which of them have a window of their own on the screen.
    popped_out: HashSet<String>,
    flooding: Flooding,
    /// The windows whose plugin had the turn to open its page since the last tick, by the label of
    /// the page around them.
    turns: HashMap<String, Vec<String>>,
    /// Of the pages that answered since the last tick, by the label of their window.
    answers: HashMap<String, Answer>,
    usage: Usage,
}

/// What a page answered since the last tick.
#[derive(Default)]
struct Answer {
    /// `None` when every question got lost. That says nothing about how the page does.
    frames: Option<Frames>,
    /// WebKit ran a question not at all: when it cuts a script off, everything goes that the host
    /// had it run meanwhile.
    lost_scripts: bool,
}

impl Answer {
    /// Without a result the script didn't run. The question itself always has one.
    fn add(&mut self, result: &str) {
        if result.is_empty() {
            self.lost_scripts = true;
        } else {
            self.frames = Some(serde_json::from_str(result).unwrap_or_default());
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Stop(Vec<String>, StopReason),
    /// Ends the web process of this page and opens the page again.
    StartAgain(String),
}

struct PageWatch {
    limits: MemoryLimits,
    pages: HashMap<String, Page>,
    lowest_app_memory: Option<u64>,
    web_cpu: Duration,
    ticks_to_settle: u32,
}

#[derive(Default)]
struct Page {
    /// What it said last.
    frames: Frames,
    /// One more for every tick without an answer in which the web processes did `REAL_WORK`, and one
    /// less for every tick with one. So a page that answers now and then, between long loops, gets
    /// there too.
    ticks_behind: u32,
    /// What the web processes computed in the ticks behind. An answer takes a tick off this as well.
    cpu: Duration,
    /// A plugin of it was stopped. Until the page has closed its frame, that can hang it (again).
    is_blamed: bool,
    /// What the web processes computed since the last answer.
    silent_cpu: Duration,
    /// Or can have. The update of the store can be the only script that got lost: then every question
    /// has its answer, and the page would never hear anything again.
    lost_scripts: bool,
    /// In a row, with every question lost.
    lost_ticks: u32,
    /// The windows that had their turn to open lately, and how many ticks ago. A tick without an
    /// answer doesn't count, because the page can't end a turn then.
    turns: HashMap<String, u32>,
}

impl Page {
    /// `windows` are those whose plugin runs.
    fn answered(&mut self, frames: Frames, windows: &[ModuleWindow]) {
        let runs = |id: &String| windows.iter().any(|window| window.id == *id);
        if self.is_blamed && frames.keys().all(runs) {
            self.is_blamed = false;
            self.ticks_behind = 0;
            self.cpu = Duration::ZERO;
        }
        self.lost_scripts |= std::mem::take(&mut self.silent_cpu) >= CUT_OFF;
        self.ticks_behind = self.ticks_behind.saturating_sub(1);
        self.cpu = self.cpu.saturating_sub(TICK);
        self.frames = frames;
        self.turns.retain(|_, ticks| {
            *ticks += 1;
            *ticks <= TICKS_AFTER_TURN
        });
    }

    fn is_silent(&mut self, cpu: Duration) {
        self.silent_cpu += cpu;
        if cpu >= REAL_WORK {
            self.ticks_behind += 1;
            self.cpu += cpu;
        }
    }

    fn is_past(&self, silence: &Silence) -> bool {
        self.ticks_behind >= silence.ticks && self.cpu >= silence.cpu
    }

    fn question(&self) -> String {
        if self.lost_scripts {
            format!("{SUBSCRIBE_AGAIN} {QUESTION}")
        } else {
            QUESTION.to_owned()
        }
    }
}

impl PageWatch {
    fn new(limits: MemoryLimits) -> Self {
        PageWatch {
            limits,
            pages: HashMap::new(),
            lowest_app_memory: None,
            web_cpu: Duration::ZERO,
            ticks_to_settle: 0,
        }
    }

    fn is_idle(&self) -> bool {
        self.pages.is_empty()
    }

    fn tick(&mut self, mut seen: Seen) -> Vec<Action> {
        let web_cpu = seen.usage.web.map_or(Duration::ZERO, |web| web.cpu);
        let cpu = web_cpu.saturating_sub(std::mem::replace(&mut self.web_cpu, web_cpu));
        // A page without plugins only counts while it has not come back from one that hung.
        self.pages.retain(|label, page| {
            page.is_blamed || page.lost_scripts || has_plugins(label, page, &seen)
        });
        for (label, page) in &mut self.pages {
            let answer = seen.answers.remove(label).unwrap_or_default();
            page.lost_scripts =
                answer.lost_scripts || (page.lost_scripts && answer.frames.is_none());
            page.lost_ticks = if answer.lost_scripts && answer.frames.is_none() {
                page.lost_ticks + 1
            } else {
                0
            };
            match answer.frames {
                Some(frames) => page.answered(frames, &seen.windows),
                None => page.is_silent(cpu),
            }
        }
        let mut actions = self.stop_flooding(&seen);
        actions.extend(self.stop_hung(&seen));
        actions.extend(self.free_memory(&seen));
        self.add_new_pages(&seen);
        for (label, window_ids) in seen.turns {
            if let Some(page) = self.pages.get_mut(&label) {
                page.turns.extend(window_ids.into_iter().map(|id| (id, 0)));
            }
        }
        actions
    }

    /// They get the first question after this tick.
    fn add_new_pages(&mut self, seen: &Seen) {
        for window in &seen.windows {
            let label = if seen.popped_out.contains(&window.id) {
                pop_out_label(&window.id)
            } else {
                MAIN_WINDOW.to_owned()
            };
            self.pages.entry(label).or_default();
        }
    }

    fn stop_flooding(&mut self, seen: &Seen) -> Vec<Action> {
        let mut actions = Vec::new();
        for module_id in &seen.flooding.modules {
            let windows = seen.windows.iter();
            let of_module = windows.filter(|window| window.module_id == *module_id);
            let ids = of_module.map(|window| window.id.clone()).collect();
            actions.push(Action::Stop(ids, StopReason::Flooded));
        }
        if seen.flooding.is_any {
            let suspects = plugins_in_pages(self.likely_pages(), seen);
            actions.extend(blame(&suspects, StopReason::Flooded));
        }
        let is_stopped = |window: &ModuleWindow| {
            actions
                .iter()
                .any(|action| matches!(action, Action::Stop(ids, _) if ids.contains(&window.id)))
        };
        for (label, page) in &mut self.pages {
            let was_stopped = plugins_in(label, page, seen).any(is_stopped);
            page.is_blamed |= was_stopped;
        }
        actions
    }

    /// The pages that a flood can be of. One that is behind with its answers is: they wait in the
    /// same queue. When none is, it can be any of them.
    fn likely_pages(&self) -> Vec<(&String, &Page)> {
        let is_any_behind = self.pages.values().any(|page| page.ticks_behind > 0);
        let pages = self.pages.iter();
        pages
            .filter(|(_, page)| page.ticks_behind > 0 || !is_any_behind)
            .collect()
    }

    fn stop_hung(&mut self, seen: &Seen) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut lost = Vec::new();
        for (label, page) in &mut self.pages {
            for (window_id, state) in &page.frames {
                if *state == FrameState::Hung {
                    actions.push(Action::Stop(vec![window_id.clone()], StopReason::Hung));
                }
            }
            let loses_all = page.lost_ticks >= MOST_LOST_TICKS;
            if loses_all || (page.is_blamed && page.is_past(&LOST)) {
                lost.push(label.clone());
            }
            if !page.is_blamed && (loses_all || page.is_past(&HUNG)) {
                page.is_blamed = true;
                actions.extend(blame(&that_can_hang(label, page, seen), StopReason::Hung));
            }
        }
        for label in lost {
            self.pages.remove(&label);
            actions.push(Action::StartAgain(label));
        }
        actions
    }

    fn free_memory(&mut self, seen: &Seen) -> Vec<Action> {
        let app_memory = seen.usage.app_memory;
        let lowest = self.lowest_app_memory.get_or_insert(app_memory);
        *lowest = app_memory.min(*lowest);
        let app_grew = app_memory - *lowest;
        let web_memory = seen.usage.web.map_or(0, |web| web.largest_memory);
        if self.is_idle() {
            self.lowest_app_memory = None;
        }
        if self.ticks_to_settle > 0 {
            self.ticks_to_settle -= 1;
            return Vec::new();
        }
        let is_web_process = web_memory > self.limits.web_process;
        if app_grew <= self.limits.app_growth && !is_web_process {
            return Vec::new();
        }
        tracing::warn!(
            app_grew,
            web_memory,
            "the page of a module takes too much memory"
        );
        let likely = labels_of(self.likely_pages());
        let labels = self.pages_to_end(&likely, is_web_process);
        let reason = if likely.iter().all(|label| labels.contains(label)) {
            StopReason::Flooded
        } else {
            StopReason::Suspected
        };
        let pages = labels
            .iter()
            .filter_map(|label| self.pages.get_key_value(label));
        let mut actions = Vec::from_iter(blame(&plugins_in_pages(pages, seen), reason));
        // The app may keep what it had for later, so only what comes on top of that is of another.
        self.lowest_app_memory = None;
        self.ticks_to_settle = TICKS_TO_SETTLE;
        for label in labels {
            self.pages.remove(&label);
            actions.push(Action::StartAgain(label));
        }
        actions
    }

    /// Only the pop-outs, as long as there is one that it can be: it has just its plugin in it, and
    /// the page of the app has the whole app. When that was not it, the memory stays, and the page of
    /// the app is next. Nothing tells whose web process it is, so then it can be any pop-out.
    fn pages_to_end(&self, likely: &[String], is_web_process: bool) -> Vec<String> {
        let pop_outs_in = |labels: &[String]| {
            let pop_outs = labels.iter().filter(|label| *label != MAIN_WINDOW);
            pop_outs.cloned().collect::<Vec<_>>()
        };
        let mut pop_outs = pop_outs_in(likely);
        if pop_outs.is_empty() && is_web_process {
            pop_outs = pop_outs_in(&labels_of(&self.pages));
        }
        if pop_outs.is_empty() {
            likely.to_vec()
        } else {
            pop_outs
        }
    }
}

fn labels_of<'a>(pages: impl IntoIterator<Item = (&'a String, &'a Page)>) -> Vec<String> {
    pages.into_iter().map(|(label, _)| label.clone()).collect()
}

fn has_plugins(label: &str, page: &Page, seen: &Seen) -> bool {
    plugins_in(label, page, seen).next().is_some()
}

/// The windows whose plugin is in this page.
fn plugins_in<'a>(
    label: &'a str,
    page: &'a Page,
    seen: &'a Seen,
) -> impl Iterator<Item = &'a ModuleWindow> {
    seen.windows.iter().filter(move |window| {
        popped_out_instance(label).map_or_else(
            || !seen.popped_out.contains(&window.id) || page.frames.contains_key(&window.id),
            |id| id == window.id,
        )
    })
}

fn plugins_in_pages<'a>(
    pages: impl IntoIterator<Item = (&'a String, &'a Page)>,
    seen: &'a Seen,
) -> Vec<&'a ModuleWindow> {
    pages
        .into_iter()
        .flat_map(|(label, page)| plugins_in(label, page, seen))
        .collect()
}

/// Most plugins that hang do it when they open. So when some had their turn for that lately it is one
/// of those, and otherwise it can be any in the page.
fn that_can_hang<'a>(label: &'a str, page: &'a Page, seen: &'a Seen) -> Vec<&'a ModuleWindow> {
    let plugins: Vec<_> = plugins_in(label, page, seen).collect();
    let opened = plugins.iter().copied();
    let opened: Vec<_> = opened
        .filter(|window| page.turns.contains_key(&window.id))
        .collect();
    if opened.is_empty() { plugins } else { opened }
}

/// Stops all of these. When they are of more than one module, nothing tells which one it was.
fn blame(suspects: &[&ModuleWindow], reason: StopReason) -> Option<Action> {
    let first = suspects.first()?;
    let is_one_module = suspects
        .iter()
        .all(|window| window.module_id == first.module_id);
    let reason = if is_one_module {
        reason
    } else {
        StopReason::Suspected
    };
    let ids = suspects.iter().map(|window| window.id.clone()).collect();
    Some(Action::Stop(ids, reason))
}

/// The windows that get the turn to open the page of their plugin, by the label of the page around
/// them. That page gives the turns (module-pages.ts).
#[derive(Default)]
pub struct OpeningWindows(Mutex<HashMap<String, Turns>>);

#[derive(Default)]
struct Turns {
    now: Option<String>,
    ended: Vec<String>,
}

impl OpeningWindows {
    pub fn set(&self, label: &str, window_id: Option<String>) {
        let mut turns = self.lock();
        let turns = turns.entry(label.to_owned()).or_default();
        turns.ended.extend(turns.now.take());
        turns.now = window_id;
    }

    /// The windows that had their turn since the last call, also those that still have it.
    pub fn take(&self) -> HashMap<String, Vec<String>> {
        let mut turns = self.lock();
        let turns = turns.iter_mut().map(|(label, turns)| {
            let mut ids = std::mem::take(&mut turns.ended);
            ids.extend(turns.now.clone());
            (label.clone(), ids)
        });
        turns.collect()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Turns>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Watches until the app quits.
pub fn start<R: Runtime>(app: &AppHandle<R>, module_uis: Arc<ModuleUis>) {
    tauri::async_runtime::spawn(watch(app.clone(), module_uis));
}

async fn watch<R: Runtime>(app: AppHandle<R>, module_uis: Arc<ModuleUis>) {
    let modules = Arc::clone(&app.state::<Arc<ModuleLifecycle>>());
    let mut page_watch = PageWatch::new(MemoryLimits::from_env());
    let (result, results) = channel::<(String, String)>();
    let mut ticks = interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let windows = modules.open_pages();
        page_watch
            .pages
            .retain(|label, _| app.get_webview_window(label).is_some());
        if windows.is_empty() && page_watch.is_idle() {
            continue;
        }
        // The answers come in on the main thread. While that is held up they are not late.
        main_thread(&app).await;
        let popped_out = app.webview_windows().into_keys();
        let mut answers_by_label: HashMap<String, Answer> = HashMap::new();
        for (label, result) in results.try_iter() {
            answers_by_label.entry(label).or_default().add(&result);
        }
        let seen = Seen {
            windows,
            popped_out: popped_out
                .filter_map(|label| popped_out_instance(&label).map(str::to_owned))
                .collect(),
            flooding: module_uis.take_flooding(),
            turns: app.state::<OpeningWindows>().take(),
            answers: answers_by_label,
            usage: process_usage::now(),
        };
        for action in page_watch.tick(seen) {
            match action {
                Action::Stop(window_ids, reason) => modules.stop(&window_ids, reason),
                Action::StartAgain(label) => start_again(&app, &label),
            }
        }
        for (label, page) in &page_watch.pages {
            let Some(window) = app.get_webview_window(label) else {
                continue;
            };
            let (label, result) = (label.clone(), result.clone());
            let asked = window.eval_with_callback(page.question(), move |frames| {
                // Nobody listens any more when the app quits.
                let _ = result.send((label.clone(), frames));
            });
            if let Err(err) = asked {
                tracing::warn!(label = window.label(), %err, "the page of a window can't be asked");
            }
        }
    }
}

/// Whether the page of this window has the UI of a plugin in it. Then `watch` opens it again when its
/// web process crashed, after it stopped the plugins that can have done that.
#[cfg(target_os = "linux")]
pub fn has_modules<R: Runtime>(app: &AppHandle<R>, label: &str) -> bool {
    let windows = app.state::<Arc<ModuleLifecycle>>().open_pages();
    windows.iter().any(|window| {
        let pop_out = pop_out_label(&window.id);
        let is_popped_out = app.get_webview_window(&pop_out).is_some();
        label == if is_popped_out { &pop_out } else { MAIN_WINDOW }
    })
}

/// Waits until the main thread had time for something new.
async fn main_thread<R: Runtime>(app: &AppHandle<R>) {
    let (had_time, waits) = oneshot::channel();
    let asked = app.run_on_main_thread(move || {
        let _ = had_time.send(());
    });
    if asked.is_ok() {
        // An error is an app that quits.
        let _ = waits.await;
    }
}

/// Ends the web process of a window, and with it whatever its page has in a queue, and opens the
/// page of the app in it again.
#[cfg(target_os = "linux")]
fn start_again<R: Runtime>(app: &AppHandle<R>, label: &str) {
    use webkit2gtk::WebViewExt;

    tracing::warn!(label, "ending the web process, which a module keeps busy");
    let Some(window) = app.get_webview_window(label) else {
        return;
    };
    let ended = window.with_webview(|platform_webview| {
        let webview = platform_webview.inner();
        webview.terminate_web_process();
        webview.reload();
    });
    if let Err(err) = ended {
        tracing::error!(label, %err, "the web process can't be ended");
    }
}

/// WebView2 and WKWebView have no public call for this. In WebView2 the frame has a process of its
/// own, which ends when the page closes the frame.
#[cfg(not(target_os = "linux"))]
fn start_again<R: Runtime>(_app: &AppHandle<R>, label: &str) {
    tracing::error!(
        label,
        "a module keeps the page busy, and its web process can't be ended here"
    );
}

#[cfg(test)]
mod tests {
    use FrameState::{Alive, Hung};

    use super::*;
    use crate::process_usage::WebProcesses;

    const MB: u64 = 1 << 20;
    const JINGLES: &str = "com.alice.jingles";
    const CLOCK: &str = "com.bob.clock";
    const BUSY: Duration = Duration::from_secs(1);
    const IDLE: Duration = Duration::from_millis(5);

    /// An app with these plugins in the main window, a second at a time.
    struct Rig {
        page_watch: PageWatch,
        windows: Vec<ModuleWindow>,
        popped_out: HashSet<String>,
        frames: Frames,
        usage: Usage,
        web_memory: u64,
        cpu: Duration,
        /// The windows that had a turn since the last second, by the label of their page.
        turns: Vec<(&'static str, &'static str)>,
        lost_scripts: bool,
        /// The pages that lost every question of this second.
        lost: Vec<&'static str>,
        actions: Vec<Action>,
        seconds: u32,
    }

    impl Rig {
        fn new(windows: &[(&str, &str)]) -> Self {
            let mut rig = Rig {
                page_watch: PageWatch::new(MEMORY_LIMITS),
                windows: windows
                    .iter()
                    .map(|(id, module_id)| ModuleWindow {
                        id: (*id).to_owned(),
                        module_id: (*module_id).to_owned(),
                        title: String::new(),
                        settings_json: "{}".to_owned(),
                    })
                    .collect(),
                popped_out: HashSet::new(),
                frames: windows
                    .iter()
                    .map(|(id, _)| ((*id).to_owned(), Alive))
                    .collect(),
                usage: Usage {
                    app_memory: 200 * MB,
                    web: None,
                },
                web_memory: 200 * MB,
                cpu: Duration::ZERO,
                turns: Vec::new(),
                lost_scripts: false,
                lost: Vec::new(),
                actions: Vec::new(),
                seconds: 0,
            };
            for _ in 0..3 {
                rig.second(&[MAIN_WINDOW], IDLE);
            }
            assert_eq!(rig.actions, [], "all is well");
            rig.seconds = 0;
            rig
        }

        /// One second in which these pages answer and the web processes compute this much. Like the
        /// app, it takes away what is stopped.
        fn second(&mut self, answering: &[&str], cpu: Duration) {
            self.see(answering, cpu, Flooding::default());
        }

        fn see(&mut self, answering: &[&str], cpu: Duration, flooding: Flooding) {
            self.seconds += 1;
            self.cpu += cpu;
            let of_page = |label: &str| {
                let mut frames = self.frames.clone();
                frames.retain(|id, _| match popped_out_instance(label) {
                    Some(instance_id) => id == instance_id,
                    None => !self.popped_out.contains(id),
                });
                frames
            };
            let actions = self.page_watch.tick(Seen {
                windows: self.windows.clone(),
                popped_out: self.popped_out.clone(),
                flooding,
                turns: by_label(&self.turns),
                answers: answering
                    .iter()
                    .map(|label| {
                        let answer = Answer {
                            frames: Some(of_page(label)),
                            lost_scripts: self.lost_scripts,
                        };
                        ((*label).to_owned(), answer)
                    })
                    .chain(self.lost.iter().map(|label| {
                        let answer = Answer {
                            frames: None,
                            lost_scripts: true,
                        };
                        ((*label).to_owned(), answer)
                    }))
                    .collect(),
                usage: Usage {
                    web: Some(WebProcesses {
                        cpu: self.cpu,
                        largest_memory: self.web_memory,
                    }),
                    ..self.usage
                },
            });
            for action in &actions {
                if let Action::Stop(ids, _) = action {
                    self.windows.retain(|window| !ids.contains(&window.id));
                    self.frames.retain(|id, _| !ids.contains(id));
                }
            }
            self.actions.extend(actions);
        }

        /// The seconds of silence before the next action, which has to come.
        fn silent_until_action(&mut self) -> u32 {
            let before = (self.actions.len(), self.seconds);
            while self.actions.len() == before.0 {
                assert!(self.seconds < before.1 + 60, "nothing happens");
                self.second(&[], BUSY);
            }
            self.seconds - before.1
        }
    }

    fn by_label(turns: &[(&str, &str)]) -> HashMap<String, Vec<String>> {
        let mut by_label: HashMap<_, Vec<_>> = HashMap::new();
        for (label, id) in turns {
            let ids = by_label.entry((*label).to_owned()).or_default();
            ids.push((*id).to_owned());
        }
        by_label
    }

    fn floods_with(module_id: &str) -> Flooding {
        Flooding {
            modules: vec![module_id.to_owned()],
            is_any: false,
        }
    }

    fn stop(ids: &[&str], reason: StopReason) -> Action {
        Action::Stop(ids.iter().map(|id| (*id).to_owned()).collect(), reason)
    }

    fn start_again(label: &str) -> Action {
        Action::StartAgain(label.to_owned())
    }

    #[test]
    fn a_page_that_hangs_is_stopped_within_a_few_seconds() {
        let mut rig = Rig::new(&[("a", JINGLES)]);

        assert_eq!(rig.silent_until_action(), 4);

        assert_eq!(rig.actions, [stop(&["a"], StopReason::Hung)]);
        // WebKit has cut the script off, and the page goes on.
        for _ in 0..60 {
            rig.second(&[MAIN_WINDOW], IDLE);
        }
        assert_eq!(rig.actions.len(), 1);
        assert!(rig.page_watch.is_idle());
    }

    #[test]
    fn the_web_process_of_a_page_that_stays_silent_ends_once() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.silent_until_action();

        assert_eq!(rig.silent_until_action(), 4);

        assert_eq!(rig.actions[1..], [start_again(MAIN_WINDOW)]);
        for _ in 0..60 {
            rig.second(&[], BUSY);
        }
        assert_eq!(rig.actions.len(), 2);
    }

    /// Like a timer that begins the next loop, before the page had time to close the frame.
    #[test]
    fn a_module_that_hangs_again_after_every_cut_loses_its_web_process() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.silent_until_action();
        assert_eq!(rig.actions, [stop(&["a"], StopReason::Hung)]);

        for _ in 0..10 {
            rig.lost = vec![MAIN_WINDOW];
            rig.second(&[], BUSY);
            rig.lost.clear();
            for _ in 0..4 {
                rig.second(&[], BUSY);
            }
        }

        assert_eq!(rig.actions[1..], [start_again(MAIN_WINDOW)]);
    }

    /// The page answers in between, but the frame of the module is still there.
    #[test]
    fn a_page_has_not_come_back_as_long_as_it_has_the_frame_of_what_was_stopped() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.silent_until_action();
        rig.frames.insert("a".to_owned(), Alive);

        rig.second(&[MAIN_WINDOW], BUSY);
        assert_eq!(rig.silent_until_action(), 5);

        assert_eq!(rig.actions[1..], [start_again(MAIN_WINDOW)]);
    }

    /// The requests can be of a loop, and then the page can't close the frame.
    #[test]
    fn a_module_that_was_stopped_for_its_requests_can_still_hang_the_page() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.see(&[], BUSY, floods_with(JINGLES));
        assert_eq!(rig.actions, [stop(&["a"], StopReason::Flooded)]);

        rig.silent_until_action();

        assert_eq!(rig.actions[1..], [start_again(MAIN_WINDOW)]);
    }

    #[test]
    fn a_page_that_answers_between_its_long_loops_hangs_too() {
        let mut rig = Rig::new(&[("a", JINGLES)]);

        while rig.actions.is_empty() {
            assert!(rig.seconds < 20);
            for _ in 0..3 {
                rig.second(&[], BUSY);
            }
            rig.second(&[MAIN_WINDOW], BUSY);
        }

        assert_eq!(rig.actions, [stop(&["a"], StopReason::Hung)]);
    }

    /// The first one still hung the page a moment ago, so that is ended. The other one runs again in
    /// the new page, and there it is the one that hangs.
    #[test]
    fn a_second_module_that_hangs_before_the_page_is_back_is_stopped_after_the_first() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.silent_until_action();
        rig.windows.push(ModuleWindow {
            id: "b".to_owned(),
            module_id: CLOCK.to_owned(),
            title: String::new(),
            settings_json: "{}".to_owned(),
        });

        rig.silent_until_action();
        assert_eq!(rig.actions[1..], [start_again(MAIN_WINDOW)]);
        rig.silent_until_action();

        assert_eq!(rig.actions[2..], [stop(&["b"], StopReason::Hung)]);
    }

    /// Each of these is a page that has done nothing wrong.
    #[test]
    fn a_healthy_page_is_left_alone() {
        type Answers = fn(u32) -> bool;
        let cases: [(&str, Duration, Answers); 6] = [
            ("held by the system or a debugger", Duration::ZERO, |_| {
                false
            }),
            ("at a breakpoint, next to one that draws", BUSY / 5, |_| {
                false
            }),
            // A computer that swaps, or a compiler on every core.
            ("on a slow computer", Duration::from_millis(5), |_| false),
            ("minimized, and answering late", BUSY / 10, |second| {
                second.is_multiple_of(3)
            }),
            ("busy for once", BUSY, |second| second > 3),
            ("busy now and then", BUSY, |second| {
                !second.is_multiple_of(2)
            }),
        ];
        for (name, cpu, answers) in cases {
            let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
            for second in 1..=120 {
                let answering: &[&str] = if answers(second) { &[MAIN_WINDOW] } else { &[] };
                rig.second(answering, cpu);
            }
            assert_eq!(rig.actions, [], "{name}");
        }
    }

    #[test]
    fn nothing_hangs_for_all_we_know_where_the_system_does_not_tell_what_a_page_computes() {
        let mut page_watch = PageWatch::new(MEMORY_LIMITS);
        let window = ModuleWindow {
            id: "a".to_owned(),
            module_id: JINGLES.to_owned(),
            title: String::new(),
            settings_json: "{}".to_owned(),
        };

        for _ in 0..60 {
            let seen = Seen {
                windows: vec![window.clone()],
                ..Seen::default()
            };
            assert_eq!(page_watch.tick(seen), []);
        }
    }

    #[test]
    fn the_plugin_that_is_opening_is_the_one_that_hangs() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
        rig.turns = vec![(MAIN_WINDOW, "b")];
        rig.second(&[MAIN_WINDOW], IDLE);

        rig.silent_until_action();

        assert_eq!(rig.actions, [stop(&["b"], StopReason::Hung)]);
    }

    /// A plugin can say itself that it has loaded, and hang right after that. So can one that means
    /// well.
    #[test]
    fn a_plugin_that_was_opening_a_moment_ago_can_be_the_one_that_hangs() {
        for (seconds, cpu, stopped) in [
            (0, BUSY, stop(&["a", "b"], StopReason::Suspected)),
            (4, BUSY, stop(&["a", "b"], StopReason::Suspected)),
            // On a busy computer it takes longer to see that the page hangs.
            (4, BUSY / 3, stop(&["a", "b"], StopReason::Suspected)),
            (6, BUSY, stop(&["b"], StopReason::Hung)),
        ] {
            let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK), ("c", "com.carol.notes")]);
            rig.turns = vec![(MAIN_WINDOW, "a"), (MAIN_WINDOW, "b")];
            rig.second(&[MAIN_WINDOW], IDLE);
            rig.turns = vec![(MAIN_WINDOW, "b")];
            for _ in 0..seconds {
                rig.second(&[MAIN_WINDOW], IDLE);
            }

            while rig.actions.is_empty() {
                assert!(rig.seconds < 30);
                rig.second(&[], cpu);
            }

            assert_eq!(rig.actions, [stopped], "{seconds} s after its turn");
        }
    }

    #[test]
    fn a_plugin_that_opens_did_not_flood_the_app_or_fill_the_memory() {
        let any = Flooding {
            modules: Vec::new(),
            is_any: true,
        };
        for (flooding, app_memory) in [(any, 200 * MB), (Flooding::default(), 1300 * MB)] {
            let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
            rig.turns = vec![(MAIN_WINDOW, "b")];
            rig.second(&[MAIN_WINDOW], IDLE);

            rig.usage.app_memory = app_memory;
            rig.see(&[MAIN_WINDOW], BUSY, flooding);

            assert_eq!(rig.actions[0], stop(&["a", "b"], StopReason::Suspected));
        }
    }

    #[test]
    fn a_plugin_that_opens_in_another_page_has_nothing_to_do_with_it() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK), ("c", "com.carol.notes")]);
        rig.popped_out.insert("c".to_owned());
        rig.turns = vec![(MAIN_WINDOW, "c")];
        rig.second(&[MAIN_WINDOW, "module-c"], IDLE);

        while rig.actions.is_empty() {
            rig.second(&["module-c"], BUSY);
        }

        assert_eq!(rig.actions, [stop(&["a", "b"], StopReason::Suspected)]);
    }

    /// WebKit goes on to lose every script after it cut one off, until something else runs in the
    /// page. That page computes nothing.
    #[test]
    fn a_page_that_loses_every_question_starts_again() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.silent_until_action();

        rig.lost = vec![MAIN_WINDOW];
        rig.second(&[], IDLE);
        rig.second(&[], IDLE);
        assert_eq!(rig.actions.len(), 1);
        rig.second(&[], IDLE);

        assert_eq!(
            rig.actions,
            [stop(&["a"], StopReason::Hung), start_again(MAIN_WINDOW)]
        );
    }

    /// The loop got so little of the computer that nobody had seen it before the cut.
    #[test]
    fn what_can_have_hung_a_page_that_loses_every_question_is_stopped_with_it() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);

        rig.lost = vec![MAIN_WINDOW];
        for _ in 0..3 {
            rig.second(&[], IDLE);
        }

        assert_eq!(
            rig.actions,
            [
                stop(&["a", "b"], StopReason::Suspected),
                start_again(MAIN_WINDOW)
            ]
        );
    }

    #[test]
    fn a_page_that_loses_a_question_now_and_then_is_left_alone() {
        let mut rig = Rig::new(&[("a", JINGLES)]);

        for second in 0..60 {
            let is_lost = second % 3 != 0;
            rig.lost = if is_lost {
                vec![MAIN_WINDOW]
            } else {
                Vec::new()
            };
            rig.second(if is_lost { &[] } else { &[MAIN_WINDOW] }, IDLE);
        }

        assert_eq!(rig.actions, []);
    }

    #[test]
    fn a_page_that_lost_scripts_is_told_until_one_arrives() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        let question = |rig: &Rig| rig.page_watch.pages[MAIN_WINDOW].question();
        rig.silent_until_action();
        assert_eq!(question(&rig), QUESTION);

        // The plugin is stopped, so without this the page would count no more.
        rig.lost_scripts = true;
        for _ in 0..3 {
            rig.second(&[MAIN_WINDOW], IDLE);
            assert_eq!(question(&rig), format!("{SUBSCRIBE_AGAIN} {QUESTION}"));
        }
        rig.lost_scripts = false;
        rig.second(&[MAIN_WINDOW], IDLE);
        assert_eq!(question(&rig), QUESTION);

        rig.second(&[MAIN_WINDOW], IDLE);
        assert!(rig.page_watch.is_idle());
    }

    #[test]
    fn a_page_that_was_cut_off_is_told_to_subscribe_again_also_without_a_lost_question() {
        let question = |rig: &Rig| rig.page_watch.pages[MAIN_WINDOW].question();
        // Of the 5 seconds that a loop gets, the watch sees no more than these in full.
        for (silent, asked) in [(1, QUESTION), (3, &format!("{SUBSCRIBE_AGAIN} {QUESTION}"))] {
            let mut rig = Rig::new(&[("a", JINGLES)]);
            for _ in 0..silent {
                rig.second(&[], BUSY);
            }
            rig.second(&[MAIN_WINDOW], IDLE);
            assert_eq!(question(&rig), asked, "after {silent} seconds");

            rig.second(&[MAIN_WINDOW], IDLE);
            assert_eq!(question(&rig), QUESTION);
        }
    }

    #[test]
    fn a_page_that_was_held_lost_nothing() {
        let mut rig = Rig::new(&[("a", JINGLES)]);
        for _ in 0..20 {
            rig.second(&[], IDLE);
        }
        rig.second(&[MAIN_WINDOW], IDLE);

        assert_eq!(rig.page_watch.pages[MAIN_WINDOW].question(), QUESTION);
    }

    #[test]
    fn an_answer_without_a_result_is_a_script_that_was_lost() {
        let mut answer = Answer::default();
        answer.add(r#"{"a":"alive"}"#);
        assert!(!answer.lost_scripts);

        answer.add("");
        assert!(answer.lost_scripts);
        assert_eq!(
            answer.frames,
            Some(HashMap::from([("a".to_owned(), Alive)]))
        );
    }

    #[test]
    fn all_plugins_of_a_page_stop_when_nothing_tells_which_one_hangs() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);

        rig.silent_until_action();

        assert_eq!(rig.actions, [stop(&["a", "b"], StopReason::Suspected)]);
    }

    #[test]
    fn two_windows_of_one_module_are_not_two_suspects() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", JINGLES)]);

        rig.silent_until_action();

        assert_eq!(rig.actions, [stop(&["a", "b"], StopReason::Hung)]);
    }

    #[test]
    fn a_pop_out_that_hangs_leaves_the_plugins_in_the_app_alone() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
        rig.popped_out.insert("b".to_owned());
        rig.second(&[MAIN_WINDOW], IDLE);

        while rig.actions.len() < 2 {
            assert!(rig.seconds < 20);
            rig.second(&[MAIN_WINDOW], BUSY);
        }

        assert_eq!(
            rig.actions,
            [stop(&["b"], StopReason::Hung), start_again("module-b")]
        );
    }

    /// WebView2: the frame has a process of its own, and the page around it goes on.
    #[test]
    fn a_frame_that_hangs_by_itself_is_stopped() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
        rig.frames.insert("b".to_owned(), Hung);

        rig.second(&[MAIN_WINDOW], IDLE);

        assert_eq!(rig.actions, [stop(&["b"], StopReason::Hung)]);
    }

    #[test]
    fn a_plugin_that_floods_the_app_with_requests_stops_in_all_its_windows() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK), ("c", JINGLES)]);

        rig.see(&[MAIN_WINDOW], BUSY, floods_with(JINGLES));

        assert_eq!(rig.actions, [stop(&["a", "c"], StopReason::Flooded)]);
    }

    /// A frame that goes to the page of another module, again and again.
    #[test]
    fn a_flood_that_is_of_no_known_module_stops_all_that_can_be_it() {
        let any = || Flooding {
            modules: Vec::new(),
            is_any: true,
        };
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK), ("c", CLOCK)]);
        rig.popped_out.insert("c".to_owned());
        rig.second(&[MAIN_WINDOW, "module-c"], IDLE);

        rig.see(&["module-c"], BUSY, any());

        assert_eq!(rig.actions, [stop(&["a", "b"], StopReason::Suspected)]);

        let mut rig = Rig::new(&[("a", JINGLES)]);
        rig.see(&[MAIN_WINDOW], BUSY, any());
        assert_eq!(rig.actions, [stop(&["a"], StopReason::Flooded)]);
    }

    #[test]
    fn a_flood_past_a_limit_of_the_memory_ends_the_web_process_at_once() {
        for (app, web) in [(1300 * MB, 200 * MB), (200 * MB, 2100 * MB)] {
            let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
            rig.popped_out.insert("b".to_owned());
            let both = [MAIN_WINDOW, "module-b"];
            rig.second(&both, IDLE);
            rig.second(&both, IDLE);
            rig.usage.app_memory = app - 100 * MB;
            rig.web_memory = web - 100 * MB;
            rig.second(&both, BUSY);
            assert_eq!(rig.actions, []);

            rig.usage.app_memory = app;
            rig.web_memory = web;
            rig.second(&[MAIN_WINDOW], BUSY);

            assert_eq!(
                rig.actions,
                [stop(&["b"], StopReason::Flooded), start_again("module-b")],
                "the page that is behind with its answers"
            );
        }
    }

    #[test]
    fn memory_that_grows_while_every_page_answers_can_be_of_any_plugin() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);

        rig.usage.app_memory = 1300 * MB;
        rig.second(&[MAIN_WINDOW], BUSY);
        rig.second(&[MAIN_WINDOW], BUSY);

        assert_eq!(
            rig.actions,
            [
                stop(&["a", "b"], StopReason::Suspected),
                start_again(MAIN_WINDOW)
            ],
            "and once, however long the memory takes to come back"
        );
    }

    /// That memory is of requests, and the answers wait behind them. So the page that is behind is it.
    #[test]
    fn a_pop_out_that_answers_stays_when_the_page_of_the_app_floods_the_app() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
        rig.popped_out.insert("b".to_owned());
        rig.second(&[MAIN_WINDOW, "module-b"], IDLE);
        rig.second(&[MAIN_WINDOW, "module-b"], IDLE);

        rig.usage.app_memory = 1300 * MB;
        rig.second(&["module-b"], BUSY);

        assert_eq!(
            rig.actions,
            [stop(&["a"], StopReason::Flooded), start_again(MAIN_WINDOW)]
        );
    }

    /// Nothing tells whose web process it is. A pop-out has only its module in it, and the page of
    /// the app has the whole app.
    #[test]
    fn a_pop_out_ends_before_the_page_of_the_app_does() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK), ("c", CLOCK)]);
        rig.popped_out.insert("b".to_owned());
        let all = [MAIN_WINDOW, "module-b"];
        rig.second(&all, IDLE);
        rig.second(&all, IDLE);

        rig.web_memory = 2100 * MB;
        rig.second(&["module-b"], BUSY);

        let first = [stop(&["b"], StopReason::Suspected), start_again("module-b")];
        assert_eq!(rig.actions, first);
        // It takes a moment until the memory is back.
        rig.second(&[MAIN_WINDOW], BUSY);
        assert_eq!(rig.actions.len(), 2);
        for _ in 0..10 {
            rig.second(&[MAIN_WINDOW], BUSY);
        }
        assert_eq!(
            rig.actions[2..],
            [
                stop(&["a", "c"], StopReason::Suspected),
                start_again(MAIN_WINDOW)
            ]
        );
    }

    #[test]
    fn the_page_of_the_app_stays_when_it_was_the_pop_out() {
        let mut rig = Rig::new(&[("a", JINGLES), ("b", CLOCK)]);
        rig.popped_out.insert("b".to_owned());
        let all = [MAIN_WINDOW, "module-b"];
        rig.second(&all, IDLE);
        rig.second(&all, IDLE);

        rig.usage.app_memory = 1300 * MB;
        rig.second(&all, BUSY);
        rig.second(&[MAIN_WINDOW], BUSY);
        // Not all of it comes back.
        rig.usage.app_memory = 1250 * MB;
        for _ in 0..10 {
            rig.second(&[MAIN_WINDOW], BUSY);
        }

        let first = [stop(&["b"], StopReason::Suspected), start_again("module-b")];
        assert_eq!(rig.actions, first);
    }

    #[test]
    fn memory_from_before_there_was_a_plugin_does_not_count() {
        let mut page_watch = PageWatch::new(MEMORY_LIMITS);
        let usage = |app_memory| Usage {
            app_memory,
            web: None,
        };
        let window = ModuleWindow {
            id: "a".to_owned(),
            module_id: JINGLES.to_owned(),
            title: String::new(),
            settings_json: "{}".to_owned(),
        };
        page_watch.tick(Seen {
            usage: usage(100 * MB),
            ..Seen::default()
        });

        for _ in 0..3 {
            let seen = Seen {
                windows: vec![window.clone()],
                usage: usage(3000 * MB),
                ..Seen::default()
            };
            assert_eq!(page_watch.tick(seen), []);
        }
    }

    #[test]
    fn the_answer_of_a_page_is_read_as_module_pages_ts_gives_it() {
        let answer = r#"{"a":"alive","b":"hung"}"#;

        let frames: Frames = serde_json::from_str(answer).unwrap();

        assert_eq!(
            frames,
            [("a", Alive), ("b", Hung)]
                .map(|(id, state)| (id.to_owned(), state))
                .into()
        );
    }
}
