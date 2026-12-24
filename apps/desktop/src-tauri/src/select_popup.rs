//! Tab in the open list of a `<select>`, on WebKitGTK.
//!
//! WebKitGTK shows the list in a window of its own that takes the keyboard, so the page never
//! hears Tab: the list stays open and the focus stays on the box. A key the list doesn't use is
//! dropped. Here Tab and Shift+Tab choose the highlighted item, like Enter does, and go on to the
//! page, which moves the focus and closes the list if it is still open.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gdk::keys::constants::{ISO_Left_Tab, Tab};
use gtk::glib::{self, Propagation, WeakRef};
use gtk::prelude::*;
use tauri::{Runtime, WebviewWindow};
use webkit2gtk::{WebView, WebViewExt};

/// The tree view in the list's window. The window is the one popup that belongs to the app window.
fn list_in_popup(webview: &WebView) -> Option<gtk::TreeView> {
    let app_window = webview.toplevel();
    gtk::Window::list_toplevels()
        .into_iter()
        .find_map(|toplevel| {
            let popup = toplevel.downcast::<gtk::Window>().ok()?;
            let belongs_to_app = popup.transient_for().map(|parent| parent.upcast()) == app_window;
            if popup.window_type() != gtk::WindowType::Popup || !belongs_to_app {
                return None;
            }
            tree_view_in(&popup.child()?)
        })
}

fn tree_view_in(widget: &gtk::Widget) -> Option<gtk::TreeView> {
    if let Some(tree_view) = widget.downcast_ref::<gtk::TreeView>() {
        return Some(tree_view.clone());
    }
    let container = widget.downcast_ref::<gtk::Container>()?;
    container.children().iter().find_map(tree_view_in)
}

fn tab_leaves_the_list(list: &gtk::TreeView, webview: &WebView) {
    let webview = webview.clone();
    list.connect_key_press_event(move |list, event| {
        if event.keyval() != Tab && event.keyval() != ISO_Left_Tab {
            return Propagation::Proceed;
        }
        if let (Some(path), Some(column)) = (list.cursor().0, list.column(0)) {
            list.row_activated(&path, &column);
        }
        // Not `webview.event()`: that drops a key whose window, the list's, is hidden by now.
        webview.emit_by_name::<bool>("key-press-event", &[&**event]);
        Propagation::Stop
    });
}

/// WebKitGTK shows one list window per webview and shows it again for every box, so the key
/// handler goes on it once.
pub fn watch<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    window.with_webview(|platform_webview| {
        let watched_list = Rc::new(RefCell::new(WeakRef::<gtk::TreeView>::new()));
        platform_webview.inner().connect_show_option_menu(
            move |webview, _menu, _event, _rectangle| {
                let webview = webview.clone();
                let watched_list = Rc::clone(&watched_list);
                // The window exists once the default handler has shown it.
                glib::idle_add_local_once(move || {
                    let Some(list) = list_in_popup(&webview) else {
                        return;
                    };
                    if watched_list.borrow().upgrade().as_ref() != Some(&list) {
                        watched_list.borrow().set(Some(&list));
                        tab_leaves_the_list(&list, &webview);
                    }
                });
                false
            },
        );
    })
}
