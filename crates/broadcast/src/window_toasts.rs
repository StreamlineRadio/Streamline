//! The toasts that the windows of a module keep open: they say why something in a window doesn't play.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use streamline_core::toasts::{Toast, ToastId, Toasts};

/// The toasts of all windows. Two windows that have the same to say share a toast.
#[derive(Clone)]
pub(crate) struct WindowToasts {
    toasts: Arc<Toasts>,
    open: Arc<Mutex<Vec<Weak<WindowToast>>>>,
}

/// Open for as long as a window holds it.
pub(crate) struct WindowToast {
    toasts: Arc<Toasts>,
    toast: Toast,
    id: ToastId,
}

impl Drop for WindowToast {
    fn drop(&mut self) {
        self.toasts.close(self.id, false);
    }
}

impl WindowToasts {
    pub(crate) fn new(toasts: Arc<Toasts>) -> Self {
        Self {
            toasts,
            open: Arc::default(),
        }
    }

    /// One that closes by itself.
    pub(crate) fn raise(&self, toast: Toast) {
        self.toasts.raise(toast);
    }

    /// One that stays open for as long as it is held.
    pub(crate) fn hold(&self, toast: Toast) -> Arc<WindowToast> {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|other| other.strong_count() > 0);
        let same = open.iter().filter_map(Weak::upgrade);
        if let Some(same) = same.into_iter().find(|other| other.toast == toast) {
            return same;
        }
        let raised = Arc::new(WindowToast {
            toasts: Arc::clone(&self.toasts),
            id: self.toasts.raise(toast.clone()),
            toast,
        });
        open.push(Arc::downgrade(&raised));
        raised
    }
}
