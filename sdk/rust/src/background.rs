//! Work that runs next to the plugin, `streamline:host/background`. While it reads a stream or waits for
//! a server, the plugin still gets its commands, messages and timers.
//!
//! ```ignore
//! struct Recorder {
//!     recording: Option<Background>,
//! }
//!
//! impl Recorder {
//!     fn record(&mut self, url: String) {
//!         self.recording = Some(background::start(record, url));
//!     }
//!
//!     fn stop(&mut self) {
//!         self.recording = None;
//!     }
//! }
//!
//! fn record(url: String) -> io::Result<()> {
//!     let mut stream = http::get(url)?;
//!     let mut file = File::create(folders::own().join("recording.mp3"))?;
//!     io::copy(&mut stream, &mut file)?;
//!     Ok(())
//! }
//! ```
//!
//! The work runs in a second copy of the plugin, with a memory of its own. So it doesn't see your
//! variables: it has the value that you gave it, and tells the plugin something with [`send`].

use std::fmt::{self, Display};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::bindings::streamline::host::background as host;

/// Whether this is the second copy.
static IS_WORK: AtomicBool = AtomicBool::new(false);

/// Background work that runs, or that ended. Dropping it stops the work at once, also while it waits for a
/// server or a file, and the plugin hears nothing of it after that.
///
/// Drop it too when the work ended. An instance can keep 4096 of these, and after that nothing starts.
#[derive(Debug)]
#[must_use = "dropping it stops the work"]
pub struct Background(host::Work);

impl Background {
    /// Which one it is, for [`Module::background_sent`](crate::Module::background_sent) and
    /// [`Module::background_ended`](crate::Module::background_ended). No other work of this instance ever
    /// has the same one.
    pub fn id(&self) -> u32 {
        self.0.id()
    }
}

/// Runs the function next to the plugin. When it returns,
/// [`Module::background_ended`](crate::Module::background_ended) gets what it gave.
///
/// The value goes over as JSON, so the work has a copy of it. An open file or connection can't go along:
/// open it in the work. The same goes for what is around a closure, so `function` is one that uses nothing
/// but its argument.
///
/// An instance has 8 of these at most, and one counts until it ended or until you drop it. One more
/// doesn't start, and `background_ended` says so. It is the same when the plugin has too little memory
/// left, or keeps 4096 values of work.
///
/// The work can do what the plugin can, except for [`subscribe`](crate::state::subscribe),
/// [`timers`](crate::timers) and this function. Those end the instance, and so do a panic in the work
/// and the function `with` of the plugin. The log says why.
pub fn start<T, E>(function: fn(T) -> Result<(), E>, value: T) -> Background
where
    T: Serialize + DeserializeOwned,
    E: Display,
{
    let value = serde_json::to_vec(&value).expect("the value can be written as JSON");
    let entry: Entry = enter::<T, E>;
    Background(host::start(
        entry as usize as u32,
        function as usize as u32,
        &value,
    ))
}

/// Gives something to the plugin, from its background work.
/// [`Module::background_sent`](crate::Module::background_sent) gets it. Everything arrives, and in this
/// order. Only background work can call this: it ends the instance when the plugin itself does, and the log
/// says why.
///
/// When the plugin is busy the values wait, 64 of them or 1 MiB together. After that this waits until
/// there is room. It fails when the value is over 1 MiB as JSON.
pub fn send(value: &impl Serialize) -> Result<(), TooLarge> {
    let value = serde_json::to_vec(value).expect("the value can be written as JSON");
    host::send(&value).map_err(|()| TooLarge)
}

/// What background work sends can be 1 MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLarge;

impl Display for TooLarge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("what the background work sends is over 1 MiB")
    }
}

impl std::error::Error for TooLarge {}

/// Something that background work gave with [`send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sent(Vec<u8>);

impl Sent {
    pub(crate) fn new(value: Vec<u8>) -> Self {
        Sent(value)
    }

    /// As the type that the work sent.
    pub fn read<T: DeserializeOwned>(&self) -> serde_json::Result<T> {
        serde_json::from_slice(&self.0)
    }
}

/// Knows the types of one [`start`]. It gets the number of the function and the value.
type Entry = fn(u32, Vec<u8>) -> Result<(), String>;

fn enter<T: DeserializeOwned, E: Display>(function: u32, value: Vec<u8>) -> Result<(), String> {
    // SAFETY: `start` with the same types gave this number, in a copy of the same code.
    #[expect(unsafe_code)]
    let function: fn(T) -> Result<(), E> = unsafe { std::mem::transmute(function as usize) };
    let argument = serde_json::from_slice(&value).map_err(|err| err.to_string())?;
    drop(value);
    function(argument).map_err(|err| err.to_string())
}

/// What the app calls in the second copy.
pub fn run(entry: u32, function: u32, value: Vec<u8>) -> Result<(), String> {
    IS_WORK.store(true, Ordering::Relaxed);
    // SAFETY: `start` gave this number, and the app passes it on as it is. WASM checks the type of a
    // function that it gets by its number, so a wrong one ends the copy and does nothing else.
    #[expect(unsafe_code)]
    let entry: Entry = unsafe { std::mem::transmute(entry as usize) };
    entry(function, value)
}

/// The copy has no instance of the module, and would make a second one that nobody hears of.
pub(crate) fn assert_is_the_plugin() {
    assert!(
        !IS_WORK.load(Ordering::Relaxed),
        "background work can't use the plugin itself: give it what it needs when it starts, and tell the \
         plugin something with `background::send`"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_sent_is_read_as_the_type_that_it_had() {
        let sent = Sent::new(serde_json::to_vec(&("Intro", 3)).unwrap());

        assert_eq!(
            sent.read::<(String, u32)>().unwrap(),
            ("Intro".to_owned(), 3)
        );
        assert!(sent.read::<u32>().is_err());
    }
}
