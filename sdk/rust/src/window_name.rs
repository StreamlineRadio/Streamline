//! The name of the window of the plugin, `streamline:host/window-name`.
//!
//! The title of a window has two parts, such as "Deck: A". The first one is the `title` in the `[ui]` of
//! your manifest, and nobody can change it. The second one is the name of the window. The user can edit
//! it, and until they do you decide it here, as often as you want. When they empty it, yours is back.
//!
//! ```ignore
//! window_name::set(&device.name)?;
//! window_name::set_first_free(('A'..='Z').map(String::from))?;
//! ```
//!
//! Streamline keeps the name with the window, also for the next time that it starts. A plugin with
//! `singleton = true` names all its windows at once.

use crate::bindings::streamline::host::window_name as host;
pub use crate::bindings::streamline::host::window_name::NameError;

/// Names the window. Give the text in the language of the user. It is one line: over 100 characters it
/// is cut off, and characters that nobody sees are left out. An empty text takes the name off, and the
/// window has the `windowName` of the manifest again if there is one.
///
/// Fails with [`NameError::NoWindow`] in a plugin without a window, with [`NameError::Busy`] when the
/// plugin gives more than 10 names at once, or more than one every second after that, and with
/// [`NameError::NotRunning`] while it is being turned off.
pub fn set(name: &str) -> Result<(), NameError> {
    host::set(name)
}

/// Gives the window the first of these names that no other window of the plugin in the layout has, and
/// tells which one that is. The names that the user gave count too. A window that has one of them already
/// keeps it, so you can do this at every start.
///
/// Fails like [`set`], and with [`NameError::AllTaken`] when none is free. Only the first 1,000 names
/// count.
pub fn set_first_free(
    names: impl IntoIterator<Item = impl Into<String>>,
) -> Result<String, NameError> {
    let names: Vec<String> = names.into_iter().take(1000).map(Into::into).collect();
    host::set_first_free(&names)
}
