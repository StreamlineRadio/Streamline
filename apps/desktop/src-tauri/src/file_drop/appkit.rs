//! File drops on macOS, from a view that lies over the webview and only takes drags with files. The
//! other drags go to the webview. Tauri's own drag-drop handler is off: it keeps every drag from the
//! page, so text never gets to a text field, and it doesn't say who started one.

use std::cell::Cell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSDragOperation, NSDraggingDestination, NSDraggingInfo,
    NSPasteboard, NSPasteboardTypeFileURL, NSView,
};
use objc2_foundation::{NSArray, NSObjectProtocol, NSPoint, NSRect, NSURL};
use tauri::{DragDropEvent, PhysicalPosition};

use super::DroppedFiles;

/// Puts the view over `webview`, a `WKWebView`. It goes next to the webview and not in it, because
/// WebKit takes every drag over a view that is in its own.
#[allow(unsafe_code)]
pub(super) fn cover(webview: *mut c_void, dropped_files: Option<Arc<DroppedFiles>>) {
    let main_thread = MainThreadMarker::new().expect("Tauri calls back on the main thread");
    // SAFETY: the webview is a view, and it is live, as Tauri hands it to the closure of its caller.
    let parent = unsafe { (*webview.cast::<NSView>()).superview() };
    let Some(parent) = parent else {
        tracing::error!("the webview is in no window, a dropped file does nothing");
        return;
    };
    parent.addSubview(&FileDropView::new(
        main_thread,
        parent.bounds(),
        dropped_files,
    ));
}

struct FileDrop {
    dropped_files: Option<Arc<DroppedFiles>>,
    /// Whether what is over the view has files to hand over.
    has_files: Cell<bool>,
}

define_class!(
    // SAFETY: `NSView` asks nothing of a subclass, and `FileDropView` has no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = FileDrop]
    struct FileDropView;

    impl FileDropView {
        /// The mouse is for the webview. AppKit doesn't ask this for a drag.
        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }

        /// Counts from the top left, as the page does.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }

    unsafe impl NSObjectProtocol for FileDropView {}

    unsafe impl NSDraggingDestination for FileDropView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, drag: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let paths = dragged_files(drag);
            self.ivars().has_files.set(!paths.is_empty());
            let position = self.position(drag);
            self.tell(DragDropEvent::Enter { paths, position })
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, drag: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            let position = self.position(drag);
            self.tell(DragDropEvent::Over { position })
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _drag: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            self.tell(DragDropEvent::Leave);
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag_operation(&self, drag: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let paths = dragged_files(drag);
            let position = self.position(drag);
            self.tell(DragDropEvent::Drop { paths, position }) != NSDragOperation::None
        }
    }
);

impl FileDropView {
    #[allow(unsafe_code)]
    fn new(
        main_thread: MainThreadMarker,
        frame: NSRect,
        dropped_files: Option<Arc<DroppedFiles>>,
    ) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(FileDrop {
            dropped_files,
            has_files: Cell::new(false),
        });
        // SAFETY: this is the initializer of `NSView`.
        let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
        this.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        // SAFETY: AppKit has the name of the type as long as the app runs.
        let files = unsafe { NSPasteboardTypeFileURL };
        this.registerForDraggedTypes(&NSArray::from_slice(&[files]));
        this
    }

    fn position(&self, drag: &ProtocolObject<dyn NSDraggingInfo>) -> PhysicalPosition<f64> {
        let NSPoint { x, y } = self.convertPoint_fromView(drag.draggingLocation(), None);
        PhysicalPosition::new(x, y)
    }

    /// Passes on what happens to a drag with files. Any other drag is refused, and so is one over a
    /// window whose files nobody takes.
    fn tell(&self, event: DragDropEvent) -> NSDragOperation {
        match &self.ivars().dropped_files {
            Some(dropped_files) if self.ivars().has_files.get() => {
                dropped_files.heard(&event);
                NSDragOperation::Copy
            }
            _ => NSDragOperation::None,
        }
    }
}

fn dragged_files(drag: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    files_of(drag.draggingSource().as_deref(), &drag.draggingPasteboard())
}

/// The files and folders that another program drags. AppKit only knows the source of a drag that
/// this app started, and a page chose what is in that.
fn files_of(source_in_this_app: Option<&AnyObject>, dragged: &NSPasteboard) -> Vec<PathBuf> {
    if source_in_this_app.is_some() {
        return Vec::new();
    }
    // SAFETY: `NSURL` can be read from a pasteboard, and there are no options.
    #[allow(unsafe_code)]
    let addresses = unsafe {
        dragged.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), None)
    };
    addresses
        .iter()
        .flat_map(|addresses| addresses.iter())
        .filter_map(|address| address.downcast::<NSURL>().ok())
        // Finder can give the number of a file, and this looks up its path. A link has none.
        .filter_map(|address| Some(address.filePathURL()?.path()?.to_string().into()))
        .collect()
}

#[cfg(test)]
mod tests {
    use objc2::runtime::NSObject;
    use objc2_foundation::NSString;

    use super::*;

    const SONG: &str = "file:///music/Pop%20hits/a.mp3";

    /// What a program such as Finder puts on it.
    fn with_addresses(addresses: &[&str]) -> Retained<NSPasteboard> {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        let addresses: Vec<_> = addresses
            .iter()
            .filter_map(|address| NSURL::URLWithString(&NSString::from_str(address)))
            .map(ProtocolObject::from_retained)
            .collect();
        assert!(pasteboard.writeObjects(&NSArray::from_retained_slice(&addresses)));
        pasteboard
    }

    #[test]
    fn files_and_folders_of_another_program_are_handed_over() {
        let pasteboard = with_addresses(&[SONG, "file:///music/"]);

        assert_eq!(
            files_of(None, &pasteboard),
            [
                PathBuf::from("/music/Pop hits/a.mp3"),
                PathBuf::from("/music")
            ]
        );
    }

    #[test]
    fn a_drag_of_the_app_itself_hands_over_no_file() {
        let webview = NSObject::new();

        assert!(files_of(Some(&webview), &with_addresses(&[SONG])).is_empty());
    }

    #[test]
    fn a_link_is_no_file() {
        let pasteboard = with_addresses(&["https://example.com/a.mp3"]);

        assert!(files_of(None, &pasteboard).is_empty());
    }
}
