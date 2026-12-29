//! Messages to the user of a plugin without a window, `streamline:host/messages`.
//!
//! They show in the main window, with the name of your plugin above them. Each plugin has 3 there at
//! most, and the others wait behind a "+N". [`Kind::Info`] and [`Kind::Success`] close after 8 seconds,
//! [`Kind::Warning`] and [`Kind::Error`] after 15. The same text again is one message, which starts its
//! time again.
//!
//! A plugin with a window shows its messages in there, from its page: `hostApi.showToast`.

use crate::bindings::streamline::host::messages as host;
pub use crate::bindings::streamline::host::messages::{Kind, ShowError};

/// Shows a text, so give it in the language of the user. Over 1,000 characters it is cut off.
///
/// Fails with [`ShowError::HasWindow`] in a plugin with a window, with [`ShowError::Busy`] when the
/// plugin shows more than 10 at once, or more than one every second after that, and with
/// [`ShowError::NotRunning`] while it is being turned off.
pub fn show(kind: Kind, text: &str) -> Result<(), ShowError> {
    host::show(kind, text)
}
