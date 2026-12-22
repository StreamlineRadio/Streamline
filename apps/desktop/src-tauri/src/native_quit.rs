//! The quit dialog the host shows itself when the webview can't show it. There is no webview to
//! run Paraglide here, so it reads the message files the UI compiles from.

use streamline_core::quit::{CANCEL_KEY, MESSAGE_KEY, QUIT_KEY, TITLE_KEY};
use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio::sync::oneshot;

use crate::ui_messages;

#[derive(Debug, PartialEq, Eq)]
struct Strings {
    title: String,
    message: String,
    quit: String,
    cancel: String,
}

/// Doesn't wait for the dialog: the answer comes through the receiver, true for Quit.
pub fn ask<R: Runtime>(app: &AppHandle<R>) -> oneshot::Receiver<bool> {
    let strings = strings_for(&sys_locale::get_locales().collect::<Vec<_>>());
    let (sender, receiver) = oneshot::channel();
    app.dialog()
        .message(strings.message)
        .title(strings.title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            strings.quit,
            strings.cancel,
        ))
        .show(move |quit| {
            let _ = sender.send(quit);
        });
    receiver
}

/// `preferred` is the user's languages, best first.
fn strings_for(preferred: &[String]) -> Strings {
    let text = |key: &str| ui_messages::text(preferred, key);
    Strings {
        title: text(TITLE_KEY),
        message: text(MESSAGE_KEY),
        quit: text(QUIT_KEY),
        cancel: text(CANCEL_KEY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_messages::MESSAGE_FILES;

    fn languages(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    #[test]
    fn every_locale_resolves_every_key_the_dialog_uses() {
        for (locale, _) in MESSAGE_FILES {
            let strings = strings_for(&languages(&[locale]));

            for text in [
                &strings.title,
                &strings.message,
                &strings.quit,
                &strings.cancel,
            ] {
                assert!(!text.is_empty(), "{locale}");
                assert!(!text.contains('{'), "{locale}: {text}");
            }
        }
    }

    #[test]
    fn the_dialog_speaks_the_language_of_the_user() {
        assert_eq!(strings_for(&languages(&["en-US"])).quit, "Quit");
        assert_eq!(strings_for(&languages(&["nl-NL"])).quit, "Afsluiten");
        assert_ne!(
            strings_for(&languages(&["nl"])).message,
            strings_for(&languages(&["en"])).message
        );
    }
}
