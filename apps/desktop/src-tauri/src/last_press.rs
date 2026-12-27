//! The last press of the mouse in the main window, on Linux and macOS.
//!
//! The page of the app sees by `:active` that the user presses in the frame of a module. WebKit
//! leaves that on when the press opens a list or a menu: those have the mouse, so WebKit never hears
//! that the user let go. For the page, the next thing that the user does looks like the end of a drag
//! out of that module (ADR 0005). It is on for the middle button too. The system does know where a
//! press was, with which button, and what had the mouse.

use std::cell::Cell;

use serde::Serialize;
use specta::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[cfg_attr(target_os = "windows", expect(dead_code))]
pub enum LastPress {
    /// With the main button, in the page or in a frame there. In CSS pixels from its top left.
    InPage { x: i32, y: i32 },
    /// It was another button, or a list or menu had the mouse since.
    Elsewhere,
}

thread_local! {
    /// Of the main thread, where the system tells about a press.
    static LAST_PRESS: Cell<Option<LastPress>> = const { Cell::new(None) };
}

/// Only on the main thread. None when there was no press yet, and on Windows, where nothing watches.
pub fn get() -> Option<LastPress> {
    LAST_PRESS.get()
}

/// These run before the handlers of WebKit.
#[cfg(target_os = "linux")]
pub fn watch<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) -> tauri::Result<()> {
    use gtk::gdk::BUTTON_PRIMARY;
    use gtk::glib::Propagation;
    use gtk::prelude::*;

    window.with_webview(|platform_webview| {
        let webview = platform_webview.inner();
        webview.connect_button_press_event(|_, event| {
            let (x, y) = event.position();
            LAST_PRESS.set(Some(if event.button() == BUTTON_PRIMARY {
                LastPress::InPage {
                    x: x as i32,
                    y: y as i32,
                }
            } else {
                LastPress::Elsewhere
            }));
            Propagation::Proceed
        });
        webview.connect_grab_notify(|_, is_free_again| {
            if !is_free_again {
                LAST_PRESS.set(Some(LastPress::Elsewhere));
            }
        });
    })
}

/// The monitor sees a press before WebKit does. A menu, which an open list is too, has an event loop
/// of its own that the monitor doesn't see.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub fn watch<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) -> tauri::Result<()> {
    use std::{mem, ptr::NonNull};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSEvent, NSEventMask, NSEventType, NSMenuDidBeginTrackingNotification, NSView,
    };
    use objc2_foundation::NSNotificationCenter;

    fn press_in(webview: &NSView, event: &NSEvent) -> LastPress {
        let is_in_window = webview
            .window()
            .is_some_and(|window| window.windowNumber() == event.windowNumber());
        if !is_in_window || event.r#type() != NSEventType::LeftMouseDown {
            return LastPress::Elsewhere;
        }
        let place = webview.convertPoint_fromView(event.locationInWindow(), None);
        LastPress::InPage {
            x: place.x as i32,
            y: place.y as i32,
        }
    }

    window.with_webview(|platform_webview| {
        // SAFETY: it is a WKWebView, and this runs on the main thread.
        let webview = unsafe { Retained::retain(platform_webview.inner().cast::<NSView>()) }
            .expect("the window has a webview");
        let on_press = RcBlock::new(move |event: NonNull<NSEvent>| {
            // SAFETY: AppKit gives the event for as long as this runs.
            LAST_PRESS.set(Some(press_in(&webview, unsafe { event.as_ref() })));
            event.as_ptr()
        });
        let on_menu = RcBlock::new(|_| LAST_PRESS.set(Some(LastPress::Elsewhere)));
        let presses =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        // SAFETY: the block gives back the event that it got. A menu only opens on the main thread.
        let watchers = unsafe {
            (
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(presses, &on_press),
                NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                    Some(NSMenuDidBeginTrackingNotification),
                    None,
                    None,
                    &on_menu,
                ),
            )
        };
        // For as long as the app runs.
        mem::forget(watchers);
    })
}
