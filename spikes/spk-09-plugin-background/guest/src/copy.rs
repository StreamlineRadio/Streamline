//! `background::start` on a second copy of the plugin. The host makes the copy from the same code, so a
//! function has the same number in both.

use std::cell::RefCell;
use std::fmt::Display;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Guest;
use crate::exports::spike::background::{background_listener, background_work};
use crate::spike::background::background;

thread_local! {
    static HEARD: RefCell<Vec<String>> = RefCell::default();
}

/// Dropping it stops the work: the host ends the copy.
pub struct Background(#[expect(dead_code)] background::Work);

/// A function that catches something doesn't fit `fn`, so it doesn't compile. All that the work gets is
/// the value.
pub fn start<T: Serialize + DeserializeOwned, E: Display>(
    function: fn(T) -> Result<(), E>,
    value: T,
) -> Result<Background, String> {
    let value = serde_json::to_vec(&value).map_err(|err| err.to_string())?;
    let entry = run::<T, E> as Entry;
    background::start(entry as usize as u32, function as usize as u32, &value).map(Background)
}

pub fn heard() -> Vec<String> {
    HEARD.with_borrow_mut(std::mem::take)
}

/// Knows the types of one `start`.
type Entry = fn(u32, &[u8]) -> Result<(), String>;

fn run<T: DeserializeOwned, E: Display>(function: u32, value: &[u8]) -> Result<(), String> {
    // SAFETY: `start` of the same types gave this number, in a copy of the same code.
    let function: fn(T) -> Result<(), E> = unsafe { std::mem::transmute(function as usize) };
    let value = serde_json::from_slice(value).map_err(|err| err.to_string())?;
    function(value).map_err(|err| err.to_string())
}

impl background_work::Guest for Guest {
    fn run(entry: u32, function: u32, value: Vec<u8>) -> Result<(), String> {
        // SAFETY: it comes from `start`, and the host passes it on. wasm checks the type of a function
        // that it gets by number, so a wrong one ends the copy and does nothing else.
        let entry: Entry = unsafe { std::mem::transmute(entry as usize) };
        entry(function, &value)
    }
}

impl background_listener::Guest for Guest {
    fn sent(value: Vec<u8>) {
        HEARD.with_borrow_mut(|heard| heard.push(String::from_utf8(value).unwrap()));
    }

    fn ended(error: Option<String>) {
        let end = error.map_or("ended".to_owned(), |error| format!("failed: {error}"));
        HEARD.with_borrow_mut(|heard| heard.push(end));
    }
}
