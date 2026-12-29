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
//! process crashed. When there is a module in the page, `page_watch` does the latter, because it
//! stops the module that can have done it. The rest of the app, and the sound with it, doesn't notice
//! any of this.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib::object::ObjectExt;
use gtk::glib::{self, ControlFlow, Propagation};
use gtk::prelude::WidgetExt;
use tauri::{AppHandle, Manager, Runtime, WebviewWindow};
use webkit2gtk::{BackForwardListExt, LoadEvent, WebProcessTerminationReason, WebView, WebViewExt};

use crate::page_watch;

/// How many seconds the load of a page may stand still. It normally takes less than one in all. This
/// long, because nothing tells a slow computer from a page that is stuck: WebKit doesn't say which web
/// process a window has, and what they do together can be of another window.
const PATIENCE: u32 = 180;

/// It gets twice as long every next time, up to this. So a page that needs more than `PATIENCE` gets
/// there as well.
const MOST_PATIENCE: u32 = 600;

/// Debug builds take another `PATIENCE` from here, so that a test doesn't take minutes.
const PATIENCE_ENV: &str = "STREAMLINE_PAGE_PATIENCE_SECONDS";

/// Debug builds have the web view draw itself for this many milliseconds while its page loads, as
/// when another app keeps taking the focus.
#[cfg(debug_assertions)]
const KEEP_DRAWING_ENV: &str = "STREAMLINE_KEEP_DRAWING_MS";

/// A page whose web process crashed opens again at once, but not when it crashed this short before
/// as well. Then it waits for `PATIENCE`.
const CRASHES_AGAIN: Duration = Duration::from_secs(10);

struct PageStart {
    address: String,
    /// Since the web process started.
    is_loaded: Cell<bool>,
    is_watched: Cell<bool>,
    standstill: RefCell<Standstill>,
    last_crash: Cell<Option<Instant>>,
}

/// How long the load of a page has made no progress.
struct Standstill {
    seconds: u32,
    patience: u32,
}

impl Standstill {
    fn new(patience: u32) -> Self {
        Standstill {
            seconds: 0,
            patience,
        }
    }

    fn ends(&mut self) {
        self.seconds = 0;
    }

    /// Call it once a second. True when this takes too long.
    fn is_too_long(&mut self) -> bool {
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
    fn open(&self, webview: &WebView) {
        if has_begun(webview) {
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

/// Whether WebKit got the first of a page. It can't reload one before that, and there is no module in
/// it.
fn has_begun(webview: &WebView) -> bool {
    webview
        .back_forward_list()
        .is_some_and(|pages| pages.current_item().is_some())
}

pub fn guard<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    let (app, label) = (window.app_handle().clone(), window.label().to_owned());
    window.with_webview(move |platform_webview| {
        let webview = platform_webview.inner();
        let page = Rc::new(PageStart {
            address: webview.uri().map(String::from).unwrap_or_default(),
            is_loaded: Cell::new(!webview.is_loading()),
            is_watched: Cell::new(false),
            standstill: RefCell::new(Standstill::new(patience())),
            last_crash: Cell::new(None),
        });
        draw_once_loaded(&webview, &page);
        open_again_after_a_crash(app, label, &webview, &page);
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
        loading_page.standstill.borrow_mut().ends();
    });
    let page = Rc::clone(page);
    webview.connect_load_changed(move |webview, event| {
        if event == LoadEvent::Finished && !page.is_loaded.replace(true) {
            *page.standstill.borrow_mut() = Standstill::new(patience());
            webview.queue_draw();
        }
    });
}

fn open_again_after_a_crash<R: Runtime>(
    app: AppHandle<R>,
    label: String,
    webview: &WebView,
    page: &Rc<PageStart>,
) {
    let page = Rc::clone(page);
    webview.connect_web_process_terminated(move |webview, reason| {
        page.is_loaded.set(false);
        watch(webview, &page);
        // Whoever ends it opens the page again.
        if reason == WebProcessTerminationReason::TerminatedByApi {
            return;
        }
        let has_modules = has_begun(webview) && page_watch::has_modules(&app, &label);
        let opens = !has_modules && page.is_first_crash(Instant::now());
        tracing::warn!(label, ?reason, opens, "the web process of a window ended");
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
        // The signals of a page that opens borrow it too, so not in the condition itself.
        let is_too_long = page.standstill.borrow_mut().is_too_long();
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

    /// How many seconds it takes until this is too long.
    fn seconds_until_too_long(standstill: &mut Standstill) -> Option<u32> {
        (1..=2 * MOST_PATIENCE).find(|_| standstill.is_too_long())
    }

    /// It may be a computer that is slower than this expects.
    #[test]
    fn a_page_gets_three_minutes_and_twice_as_long_every_next_time_up_to_ten() {
        let mut standstill = Standstill::new(PATIENCE);

        let times: Vec<_> = (0..4)
            .map(|_| seconds_until_too_long(&mut standstill).unwrap())
            .collect();

        assert_eq!(times, [180, 360, 600, 600]);
    }

    #[test]
    fn a_page_that_makes_progress_now_and_then_is_slow_but_not_stuck() {
        let mut standstill = Standstill::new(PATIENCE);

        for _ in 0..10 {
            assert!((1..PATIENCE).all(|_| !standstill.is_too_long()));
            standstill.ends();
        }

        assert_eq!(seconds_until_too_long(&mut standstill), Some(PATIENCE));
    }

    #[test]
    fn a_page_that_crashes_on_every_load_does_not_open_at_once_each_time() {
        let page = PageStart {
            address: String::new(),
            is_loaded: Cell::new(true),
            is_watched: Cell::new(false),
            standstill: RefCell::new(Standstill::new(PATIENCE)),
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
