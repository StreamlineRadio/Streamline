//! Makes sure that the page of a window comes up, on WebKitGTK.
//!
//! Without compositing (ADR 0004) a web view draws a picture that its web process made. While the page
//! comes in there is none, and then every draw keeps the main thread waiting for one for half a
//! second. The files of the page come in on that same thread, but only once there is nothing left to
//! draw. So the page of a window that keeps having to draw itself, because another app keeps taking
//! the focus, never loaded, and the window stayed empty (#973). That is why a web view draws nothing
//! here until its page has loaded. The window shows its background, as it did before.
//!
//! A page that stays away for another reason gets a new web process, and so does one whose web
//! process crashed. The rest of the app, and the sound with it, doesn't notice either of them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib::object::ObjectExt;
use gtk::glib::{self, ControlFlow, Propagation};
use gtk::prelude::WidgetExt;
use tauri::{Runtime, WebviewWindow};
use webkit2gtk::{BackForwardListExt, LoadEvent, WebProcessTerminationReason, WebView, WebViewExt};

use crate::process_usage;

/// How many seconds a page may take to load without a sign of life. It normally takes less than one.
const PATIENCE: u32 = 60;

/// It takes twice as long every next time, up to this. So a page that needs more than `PATIENCE`
/// gets there as well.
const MOST_PATIENCE: u32 = 600;

/// Debug builds take another `PATIENCE` from here, so that a test doesn't take a minute.
const PATIENCE_ENV: &str = "STREAMLINE_PAGE_PATIENCE_SECONDS";

/// Debug builds have the web view draw itself for this many milliseconds while its page loads, as
/// when another app keeps taking the focus.
#[cfg(debug_assertions)]
const KEEP_DRAWING_ENV: &str = "STREAMLINE_KEEP_DRAWING_MS";

/// The web processes compute more than this in a second when they load a page. They need 900 ms for
/// all of it, so on a computer that is too busy to give them this much, it is there within
/// `PATIENCE`.
const QUIET: Duration = Duration::from_millis(20);

/// A page whose web process crashed opens again at once, but not when it crashed this short before
/// as well. Then `page_watch` first stops the module that did it, or the page waits for `PATIENCE`.
const CRASHES_AGAIN: Duration = Duration::from_secs(10);

struct PageStart {
    address: String,
    /// Since the web process started.
    is_loaded: Cell<bool>,
    is_watched: Cell<bool>,
    silence: RefCell<Silence>,
    last_crash: Cell<Option<Instant>>,
}

/// How long a page that loads has shown no sign of life.
struct Silence {
    seconds: u32,
    patience: u32,
    web_cpu: Duration,
    web_disk_reads: u64,
}

impl Silence {
    fn new(patience: u32) -> Self {
        Silence {
            seconds: 0,
            patience,
            web_cpu: Duration::ZERO,
            web_disk_reads: 0,
        }
    }

    /// Takes what the web processes did up to now, once a second. True when this takes too long.
    fn is_too_long(&mut self, web_cpu: Duration, web_disk_reads: u64) -> bool {
        let computed = web_cpu.saturating_sub(std::mem::replace(&mut self.web_cpu, web_cpu));
        let last_disk_reads = std::mem::replace(&mut self.web_disk_reads, web_disk_reads);
        if computed > QUIET || web_disk_reads > last_disk_reads {
            return false;
        }
        self.seconds += 1;
        if self.seconds < self.patience {
            return false;
        }
        self.seconds = 0;
        self.patience = (self.patience * 2).min(MOST_PATIENCE);
        true
    }
}

fn number_from_env(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.parse().ok()
}

fn patience() -> u32 {
    let of_test = number_from_env(PATIENCE_ENV).filter(|_| cfg!(debug_assertions));
    of_test.unwrap_or(PATIENCE)
}

impl PageStart {
    /// `reload` doesn't know the page before WebKit got the first of it.
    fn open(&self, webview: &WebView) {
        let known = webview
            .back_forward_list()
            .and_then(|pages| pages.current_item());
        if known.is_some() {
            webview.reload();
        } else {
            webview.load_uri(&self.address);
        }
    }

    /// True when it didn't crash shortly before this too.
    fn is_first_crash(&self, now: Instant) -> bool {
        let last = self.last_crash.replace(Some(now));
        last.is_none_or(|last| now.duration_since(last) > CRASHES_AGAIN)
    }
}

pub fn guard<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    window.with_webview(|platform_webview| {
        let webview = platform_webview.inner();
        let page = Rc::new(PageStart {
            address: webview.uri().map(String::from).unwrap_or_default(),
            is_loaded: Cell::new(!webview.is_loading()),
            is_watched: Cell::new(false),
            silence: RefCell::new(Silence::new(patience())),
            last_crash: Cell::new(None),
        });
        draw_once_loaded(&webview, &page);
        open_again_after_a_crash(&webview, &page);
        watch(&webview, &page);
        #[cfg(debug_assertions)]
        if let Some(time) = number_from_env(KEEP_DRAWING_ENV) {
            keep_drawing(&webview, Duration::from_millis(time.into()));
        }
    })
}

fn draw_once_loaded(webview: &WebView, page: &Rc<PageStart>) {
    let drawn_page = Rc::clone(page);
    webview.connect_draw(move |_, _| {
        if drawn_page.is_loaded.get() {
            Propagation::Proceed
        } else {
            Propagation::Stop
        }
    });
    let loading_page = Rc::clone(page);
    webview.connect_estimated_load_progress_notify(move |_| {
        loading_page.silence.borrow_mut().seconds = 0;
    });
    let page = Rc::clone(page);
    webview.connect_load_changed(move |webview, event| {
        if event == LoadEvent::Finished && !page.is_loaded.replace(true) {
            *page.silence.borrow_mut() = Silence::new(patience());
            webview.queue_draw();
        }
    });
}

fn open_again_after_a_crash(webview: &WebView, page: &Rc<PageStart>) {
    let page = Rc::clone(page);
    webview.connect_web_process_terminated(move |webview, reason| {
        page.is_loaded.set(false);
        watch(webview, &page);
        // Whoever ends it opens the page again.
        if reason == WebProcessTerminationReason::TerminatedByApi {
            return;
        }
        let opens = page.is_first_crash(Instant::now());
        tracing::warn!(?reason, opens, "the web process of a window ended");
        if opens {
            page.open(webview);
        }
    });
}

/// Looks once a second until the page has loaded. It does so on the main thread, so the time that
/// this is held up itself doesn't count.
fn watch(webview: &WebView, page: &Rc<PageStart>) {
    if page.is_watched.replace(true) {
        return;
    }
    let (webview, page) = (webview.downgrade(), Rc::clone(page));
    glib::timeout_add_seconds_local(1, move || {
        let Some(webview) = webview.upgrade() else {
            return ControlFlow::Break;
        };
        if page.is_loaded.get() {
            page.is_watched.set(false);
            return ControlFlow::Break;
        }
        let web_cpu = process_usage::now()
            .web
            .map_or(Duration::ZERO, |web| web.cpu);
        let web_disk_reads = process_usage::web_disk_reads();
        // The signals of a page that opens borrow it too, so not in the condition itself.
        let is_too_long = page
            .silence
            .borrow_mut()
            .is_too_long(web_cpu, web_disk_reads);
        if is_too_long {
            tracing::warn!("the page of a window does not load, starting its web process again");
            webview.terminate_web_process();
            page.open(&webview);
        }
        ControlFlow::Continue
    });
}

/// Has a draw of the web view ready all the time for this long, from when a page has begun to come in.
/// That is the moment at which it hurts: before it the web view gets a picture of the empty page that
/// was there first, and after it the files are in.
#[cfg(debug_assertions)]
fn keep_drawing(webview: &WebView, time: Duration) {
    webview.connect_load_changed(move |webview, event| {
        if event != LoadEvent::Committed {
            return;
        }
        // By then the page has asked for its files, and the answers still have to come in.
        std::thread::sleep(Duration::from_millis(100));
        let (webview, end) = (webview.clone(), Instant::now() + time);
        webview.queue_draw();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            webview.queue_draw();
            if Instant::now() < end {
                ControlFlow::Continue
            } else {
                ControlFlow::Break
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: Duration = Duration::ZERO;

    /// How many seconds it takes until this is too long, when the web processes do this much in
    /// each of them.
    fn seconds_until_too_long(
        silence: &mut Silence,
        cpu_each: Duration,
        reads_each: u64,
    ) -> Option<u32> {
        let (mut cpu, mut reads) = (silence.web_cpu, silence.web_disk_reads);
        (1..=2 * MOST_PATIENCE).find(|_| {
            cpu += cpu_each;
            reads += reads_each;
            silence.is_too_long(cpu, reads)
        })
    }

    #[test]
    fn a_page_without_a_sign_of_life_takes_too_long_after_a_minute() {
        let mut silence = Silence::new(PATIENCE);

        assert_eq!(seconds_until_too_long(&mut silence, NOTHING, 0), Some(60));
    }

    /// It may be a computer that is slower than this expects.
    #[test]
    fn every_next_time_takes_twice_as_long_up_to_ten_minutes() {
        let mut silence = Silence::new(PATIENCE);

        let times: Vec<_> = (0..6)
            .map(|_| seconds_until_too_long(&mut silence, NOTHING, 0).unwrap())
            .collect();

        assert_eq!(times, [60, 120, 240, 480, 600, 600]);
    }

    #[test]
    fn a_page_that_computes_is_slow_but_not_stuck() {
        let mut silence = Silence::new(PATIENCE);
        let little = QUIET + Duration::from_millis(10);

        assert_eq!(seconds_until_too_long(&mut silence, little, 0), None);
    }

    /// A slow disk: the libraries of WebKit come in while nothing computes.
    #[test]
    fn a_page_that_waits_for_the_disk_is_slow_but_not_stuck() {
        let mut silence = Silence::new(PATIENCE);

        assert_eq!(seconds_until_too_long(&mut silence, NOTHING, 1), None);
    }

    /// The new process starts to count from zero again.
    #[test]
    fn a_new_web_process_that_does_nothing_takes_too_long_as_well() {
        let mut silence = Silence::new(PATIENCE);
        assert!(!silence.is_too_long(Duration::from_secs(9), 900));

        assert!(!silence.is_too_long(QUIET, 3));
        assert!((2..PATIENCE).all(|_| !silence.is_too_long(QUIET, 3)));
        assert!(silence.is_too_long(QUIET, 3));
    }

    #[test]
    fn a_page_that_crashes_on_every_load_does_not_open_at_once_each_time() {
        let page = PageStart {
            address: String::new(),
            is_loaded: Cell::new(true),
            is_watched: Cell::new(false),
            silence: RefCell::new(Silence::new(PATIENCE)),
            last_crash: Cell::new(None),
        };
        let first = Instant::now();
        let again = first + Duration::from_secs(1);

        assert!(page.is_first_crash(first));
        assert!(!page.is_first_crash(again));
        assert!(!page.is_first_crash(again + CRASHES_AGAIN));
        assert!(page.is_first_crash(again + 3 * CRASHES_AGAIN));
    }
}
