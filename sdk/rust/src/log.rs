//! Lines in the log of the app, `streamline:host/log`. What `println!` and `eprintln!` write comes
//! there too, as [`info`].
//!
//! The app puts the id of your plugin and of the instance on every line. A text over 1,000 characters
//! is cut off. An instance can write 100 lines at once, and one every second after that. The log says
//! how many it left out.
//!
//! The functions take a text, or anything else that can be shown:
//!
//! ```ignore
//! log::info("the first song");
//! log::warn(format_args!("{deck_id} doesn't answer: {error}"));
//! ```

use std::fmt::Display;

use crate::bindings::streamline::host::log::{Level, write};

/// Something that the plugin can't do its work with.
pub fn error(text: impl Display) {
    write(Level::Error, &text.to_string());
}

/// Something that isn't as it should be, while the plugin goes on.
pub fn warn(text: impl Display) {
    write(Level::Warn, &text.to_string());
}

/// Something that is good to know afterwards.
pub fn info(text: impl Display) {
    write(Level::Info, &text.to_string());
}

/// Something for while you build the plugin. Only a debug build of Streamline logs it.
pub fn debug(text: impl Display) {
    write(Level::Debug, &text.to_string());
}
