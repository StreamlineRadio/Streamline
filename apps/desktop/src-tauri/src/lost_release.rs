//! The release of the mouse that a list takes from WebKitGTK.
//!
//! The list of a `<select>` takes the mouse while the user still presses on the box, so WebKit never
//! hears that the user lets go. It then takes the next press for that of a second button, and the
//! page gets a `pointermove` in the place of a `pointerdown` (ADR 0005). Here the press on the box
//! gets its release right before the next press, at the same place. A quick click on the box, which
//! is over before the list has the mouse, looks the same to the page.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gdk::ffi::GDK_BUTTON_RELEASE;
use gtk::gdk::{BUTTON_PRIMARY, Event, EventButton, EventType, ModifierType, Rectangle};
use gtk::glib::{Propagation, Value};
use gtk::prelude::*;
use tauri::{Runtime, WebviewWindow};

/// A press of the main button that WebKit heard, and nothing of a release yet.
struct Press {
    event: EventButton,
    /// Only then the release may come late. It can get lost in other ways, such as when the screen
    /// locks or a right click opens a menu, and there a late one would click on what the user held.
    opened_list: bool,
}

/// Whether this very press opened the list, by the arguments of `show-option-menu`: the event that
/// did it, which is NULL for the keyboard, and the place of the box.
fn opens_list(press: &EventButton, arguments: &[Value]) -> bool {
    let (Ok(Some(event)), Ok(place_of_box)) = (
        arguments[2].get::<Option<Event>>(),
        arguments[3].get::<Rectangle>(),
    ) else {
        return false;
    };
    let (x, y) = press.position();
    event.button() == Some(BUTTON_PRIMARY)
        && event.time() == press.time()
        && place_of_box
            .intersect(&Rectangle::new(x as i32, y as i32, 1, 1))
            .is_some()
}

/// These run before the handlers of WebKit.
pub fn watch<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    window.with_webview(|platform_webview| {
        let webview = platform_webview.inner();
        let last_press = Rc::new(RefCell::new(None::<Press>));

        let press = Rc::clone(&last_press);
        // By name, because its event can be NULL, see `select_popup`.
        webview.connect_local("show-option-menu", false, move |arguments| {
            if let Some(press) = press.borrow_mut().as_mut() {
                press.opened_list |= opens_list(&press.event, arguments);
            }
            Some(false.to_value())
        });
        let press = Rc::clone(&last_press);
        webview.connect_button_release_event(move |_, event| {
            if event.button() == BUTTON_PRIMARY {
                press.take();
            }
            Propagation::Proceed
        });
        webview.connect_button_press_event(move |webview, event| {
            // GTK tells about the second press of a double click twice, once with a type of its own.
            if event.button() != BUTTON_PRIMARY || event.event_type() != EventType::ButtonPress {
                return Propagation::Proceed;
            }
            if let Some(Press {
                event: mut release,
                opened_list: true,
            }) = last_press.take()
            {
                release.as_mut().type_ = GDK_BUTTON_RELEASE;
                release.as_mut().state |= ModifierType::BUTTON1_MASK.bits();
                webview.emit_by_name::<bool>("button-release-event", &[&*release]);
            }
            last_press.replace(Some(Press {
                event: event.clone(),
                opened_list: false,
            }));
            Propagation::Proceed
        });
    })
}
