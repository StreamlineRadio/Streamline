//! `background::start` on `std::thread`.

use std::ffi::{c_int, c_void};
use std::fmt::Display;
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread;

static HEARD: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub struct Background(Thread);

/// The number that libc gave the thread. `std` doesn't tell it on WASI.
#[derive(Clone, Copy)]
struct Thread(*mut c_void);

// SAFETY: it is only a number.
unsafe impl Send for Thread {}

unsafe extern "C" {
    fn pthread_self() -> *mut c_void;
    fn pthread_cancel(thread: *mut c_void) -> c_int;
}

pub fn start<T: Send + 'static, E: Display + 'static>(
    function: fn(T) -> Result<(), E>,
    value: T,
) -> Result<Background, String> {
    let (tell, number) = mpsc::channel();
    thread::Builder::new()
        .spawn(move || {
            // SAFETY: it has no conditions.
            let _ = tell.send(Thread(unsafe { pthread_self() }));
            let end = match function(value) {
                Ok(()) => "ended".to_owned(),
                Err(err) => format!("failed: {err}"),
            };
            HEARD
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(end);
        })
        .map_err(|err| format!("no thread: {err}"))?;
    number.recv().map(Background).map_err(|err| err.to_string())
}

pub fn heard() -> Vec<String> {
    std::mem::take(&mut HEARD.lock().unwrap_or_else(PoisonError::into_inner))
}

/// `std` has nothing that stops a thread, so this tries the function of libc.
impl Drop for Background {
    fn drop(&mut self) {
        // SAFETY: the thread was there, and libc checks the rest.
        let error = unsafe { pthread_cancel(self.0.0) };
        crate::probe::mark(&format!("pthread_cancel gave {error}"));
    }
}
