//! File drops on Linux, from the signals of GTK. Tauri's own drag-drop handler is off: it keeps
//! every drop with an address in it from the page, so a link never gets to a text field, and it
//! takes what a page of the app drags itself for the drag of another program, so a module could
//! hand over a file that it named.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gtk::glib;
use gtk::prelude::*;
use tauri::{DragDropEvent, Manager, PhysicalPosition, Runtime, WebviewWindow};
use webkit2gtk::WebView;

use super::DroppedFiles;
use crate::lifecycle::MAIN_WINDOW;

/// Takes the files that another program drags over `window` and drops on it. Only those on the
/// main window are handed over, see `file_drop`. In another window they are only kept from its
/// page.
pub fn take_file_drags<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    let dropped_files =
        (window.label() == MAIN_WINDOW).then(|| Arc::clone(&window.state::<Arc<DroppedFiles>>()));
    window.with_webview(move |platform_webview| {
        connect(&platform_webview.inner(), dropped_files);
    })
}

/// These run before the handlers of WebKit, so a drop that is taken here never gets to the page.
fn connect(webview: &WebView, dropped_files: Option<Arc<DroppedFiles>>) {
    let drag = Rc::new(RefCell::new(Drag::default()));
    let tell = Rc::new(move |event: Option<DragDropEvent>| {
        if let (Some(event), Some(dropped_files)) = (event, &dropped_files) {
            dropped_files.heard(&event);
        }
    });

    let (moving, heard) = (Rc::clone(&drag), Rc::clone(&tell));
    webview.connect_drag_motion(move |_, _, x, y, _| {
        let event = moving.borrow_mut().moved(x, y);
        heard(event);
        false
    });
    let (offering, heard) = (Rc::clone(&drag), Rc::clone(&tell));
    webview.connect_drag_data_received(move |_, context, _, _, data, _, _| {
        let from_this_app = context.drag_get_source_widget().is_some();
        let event = offering.borrow_mut().offered(from_this_app, &data.uris());
        heard(event);
    });
    let (leaving, heard) = (Rc::clone(&drag), Rc::clone(&tell));
    webview.connect_drag_leave(move |_, _, _| {
        leaving.borrow_mut().leaving();
        let (left, heard) = (Rc::clone(&leaving), Rc::clone(&heard));
        glib::idle_add_local_once(move || {
            let event = left.borrow_mut().left();
            heard(event);
        });
    });
    webview.connect_drag_drop(move |_, context, x, y, time| {
        let event = drag.borrow_mut().dropped(x, y);
        if event.is_none() {
            return false;
        }
        context.drag_finish(true, false, time);
        tell(event);
        true
    });
}

/// A drag over one webview, as far as it has files to hand over. Without them GTK and WebKit are
/// left alone, and the page gets the drag and its drop.
#[derive(Default)]
struct Drag {
    files: Option<Vec<PathBuf>>,
    position: PhysicalPosition<f64>,
    /// GTK says that a drag leaves, also right before it is dropped.
    leaving: bool,
}

impl Drag {
    /// GTK gives the position in the widget, with the scale of the screen taken out, so it is in
    /// CSS pixels.
    fn moved(&mut self, x: i32, y: i32) -> Option<DragDropEvent> {
        self.position = PhysicalPosition::new(x.into(), y.into());
        let position = self.position;
        self.files
            .as_ref()
            .map(|_| DragDropEvent::Over { position })
    }

    /// The addresses of what is dragged came in. GTK gives the data of a drag in more than one
    /// form, and only that with addresses says something here.
    fn offered(
        &mut self,
        from_this_app: bool,
        addresses: &[impl AsRef<str>],
    ) -> Option<DragDropEvent> {
        if from_this_app {
            self.files = None;
            return None;
        }
        let paths = local_files(addresses);
        if paths.is_empty() {
            return None;
        }
        self.files = Some(paths.clone());
        self.leaving = false;
        Some(DragDropEvent::Enter {
            paths,
            position: self.position,
        })
    }

    fn leaving(&mut self) {
        self.leaving = true;
    }

    /// Nothing came after the drag said it leaves, so it was no drop.
    fn left(&mut self) -> Option<DragDropEvent> {
        if !self.leaving {
            return None;
        }
        self.files.take().map(|_| DragDropEvent::Leave)
    }

    /// `None` when the drop is for the page.
    fn dropped(&mut self, x: i32, y: i32) -> Option<DragDropEvent> {
        let paths = self.files.take()?;
        Some(DragDropEvent::Drop {
            paths,
            position: PhysicalPosition::new(x.into(), y.into()),
        })
    }
}

/// The files and folders of this machine among the addresses of a drag.
fn local_files(addresses: &[impl AsRef<str>]) -> Vec<PathBuf> {
    addresses
        .iter()
        .filter_map(|address| glib::filename_from_uri(address.as_ref()).ok())
        .filter(|(_, host)| host.as_deref().is_none_or(|host| host == "localhost"))
        .map(|(path, _)| path)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SONG: &str = "file:///music/a.mp3";

    fn at(x: f64, y: f64) -> PhysicalPosition<f64> {
        PhysicalPosition::new(x, y)
    }

    /// An event as text, as `DragDropEvent` can't be compared.
    fn text(event: &Option<DragDropEvent>) -> String {
        format!("{event:?}")
    }

    #[test]
    fn files_of_another_program_are_entered_moved_over_and_dropped() {
        let mut drag = Drag::default();
        assert!(drag.moved(1, 2).is_none());

        assert_eq!(
            text(&drag.offered(false, &[SONG, "file:///music/Pop%20hits"])),
            text(&Some(DragDropEvent::Enter {
                paths: vec!["/music/a.mp3".into(), "/music/Pop hits".into()],
                position: at(1.0, 2.0),
            }))
        );
        assert_eq!(
            text(&drag.moved(3, 4)),
            text(&Some(DragDropEvent::Over {
                position: at(3.0, 4.0)
            }))
        );
        drag.leaving();
        assert_eq!(
            text(&drag.dropped(5, 6)),
            text(&Some(DragDropEvent::Drop {
                paths: vec!["/music/a.mp3".into(), "/music/Pop hits".into()],
                position: at(5.0, 6.0),
            }))
        );
        assert!(drag.left().is_none(), "it was dropped");
    }

    #[test]
    fn a_drag_of_the_app_itself_hands_over_no_file() {
        let mut drag = Drag::default();

        assert!(drag.offered(true, &[SONG]).is_none());

        assert!(drag.moved(1, 2).is_none());
        drag.leaving();
        assert!(drag.dropped(1, 2).is_none());
    }

    #[test]
    fn a_link_is_no_file_so_the_page_gets_its_drop() {
        let mut drag = Drag::default();
        let links = ["https://example.com/a.mp3", "smb://server/share/a.mp3"];

        assert!(drag.offered(false, &links).is_none());

        drag.leaving();
        assert!(drag.dropped(1, 2).is_none());
    }

    #[test]
    fn only_addresses_of_files_of_this_machine_count() {
        let mut drag = Drag::default();
        let addresses = [
            "file://localhost/music/a.mp3",
            "file://server/share/b.mp3",
            "/etc/passwd",
            "music/c.mp3",
            "https://example.com/d.mp3",
        ];

        assert_eq!(
            text(&drag.offered(false, &addresses)),
            text(&Some(DragDropEvent::Enter {
                paths: vec!["/music/a.mp3".into()],
                position: at(0.0, 0.0),
            }))
        );
    }

    #[test]
    fn data_without_an_address_leaves_the_files_of_the_drag() {
        let mut drag = Drag::default();
        drag.offered(false, &[SONG]);

        assert!(drag.offered(false, &[""; 0]).is_none());

        assert!(drag.dropped(1, 2).is_some());
    }

    #[test]
    fn a_drag_that_leaves_is_gone() {
        let mut drag = Drag::default();
        drag.offered(false, &[SONG]);

        drag.leaving();

        assert_eq!(text(&drag.left()), text(&Some(DragDropEvent::Leave)));
        assert!(drag.dropped(1, 2).is_none());
    }

    #[test]
    fn a_drag_that_comes_back_at_once_stays() {
        let mut drag = Drag::default();
        drag.offered(false, &[SONG]);
        drag.leaving();

        drag.offered(false, &[SONG]);

        assert!(drag.left().is_none());
        assert!(drag.dropped(1, 2).is_some());
    }
}
