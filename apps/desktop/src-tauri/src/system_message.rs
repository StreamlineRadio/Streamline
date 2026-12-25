//! A message of the system with two buttons, which no script in a window can answer or skip, also
//! when the window hangs or its page is gone. No is the first button and the default, and every
//! answer but a press of the other button is a no, also closing the message: a key the user meant
//! for another window doesn't say yes to anything.

use tauri::{AppHandle, Manager, Runtime, WebviewWindow};
use tokio::sync::oneshot;

/// The texts of a message. `yes` and `no` are the labels of its buttons.
#[derive(Debug, PartialEq, Eq)]
pub struct Strings {
    pub title: String,
    pub message: String,
    pub yes: String,
    pub no: String,
}

/// Shows the message, over the window with the label `parent` when there is one, and doesn't wait
/// for it: the receiver gets true for yes. A receiver whose sender is gone counts as no.
pub fn show<R: Runtime>(
    app: &AppHandle<R>,
    parent: Option<&'static str>,
    strings: Strings,
) -> oneshot::Receiver<bool> {
    let (sender, receiver) = oneshot::channel();
    let app_on_main = app.clone();
    let _ = app.run_on_main_thread(move || {
        let parent = parent.and_then(|label| app_on_main.get_webview_window(label));
        native::show(parent.as_ref(), strings, sender);
    });
    receiver
}

/// GTK is used directly, as `rfd`, and the dialog plugin with it, gives the same answer there for
/// the second button as for a message that is closed.
#[cfg(target_os = "linux")]
mod native {
    use std::cell::Cell;

    use gtk::prelude::*;
    use gtk::{ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType};

    use super::{Runtime, Strings, WebviewWindow, oneshot};

    const NO: ResponseType = ResponseType::Cancel;
    const YES: ResponseType = ResponseType::Accept;

    pub fn show<R: Runtime>(
        window: Option<&WebviewWindow<R>>,
        strings: Strings,
        sender: oneshot::Sender<bool>,
    ) {
        let parent = window.and_then(|window| window.gtk_window().ok());
        let message_box = MessageDialog::new(
            parent.as_ref(),
            DialogFlags::MODAL,
            MessageType::Warning,
            ButtonsType::None,
            &strings.title,
        );
        message_box.set_title(&strings.title);
        message_box.set_secondary_text(Some(&strings.message));
        message_box.add_button(&strings.no, NO);
        message_box.add_button(&strings.yes, YES);
        message_box.set_default_response(NO);
        let sender = Cell::new(Some(sender));
        message_box.connect_response(move |message_box, response| {
            if let Some(sender) = sender.take() {
                let _ = sender.send(is_yes(response));
                message_box.close();
            }
        });
        message_box.show_all();
    }

    pub fn is_yes(response: ResponseType) -> bool {
        response == YES
    }
}

#[cfg(not(target_os = "linux"))]
mod native {
    use rfd::{AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};

    use super::{Runtime, Strings, WebviewWindow, oneshot};

    pub fn show<R: Runtime>(
        window: Option<&WebviewWindow<R>>,
        strings: Strings,
        sender: oneshot::Sender<bool>,
    ) {
        let mut message_box = AsyncMessageDialog::new()
            .set_level(MessageLevel::Warning)
            .set_title(&strings.title)
            .set_description(&strings.message)
            .set_buttons(buttons(&strings));
        if let Some(window) = window {
            message_box = message_box.set_parent(window);
        }
        let answer = message_box.show();
        tauri::async_runtime::spawn(async move {
            let _ = sender.send(is_yes(&strings, &answer.await));
        });
    }

    pub fn buttons(strings: &Strings) -> MessageButtons {
        MessageButtons::OkCancelCustom(strings.no.clone(), strings.yes.clone())
    }

    pub fn is_yes(strings: &Strings, answer: &MessageDialogResult) -> bool {
        *answer == MessageDialogResult::Custom(strings.yes.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_press_of_the_yes_button_is_a_yes() {
        use gtk::ResponseType;

        assert!(native::is_yes(ResponseType::Accept));
        // The first is what Enter gives, and the second what Escape and closing the message give.
        for answer in [
            ResponseType::Cancel,
            ResponseType::DeleteEvent,
            ResponseType::Close,
            ResponseType::None,
        ] {
            assert!(!native::is_yes(answer), "{answer:?}");
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn only_a_press_of_the_yes_button_is_a_yes() {
        use rfd::{MessageButtons, MessageDialogResult};

        let strings = Strings {
            title: "Title".to_owned(),
            message: "Message".to_owned(),
            yes: "Do it".to_owned(),
            no: "Cancel".to_owned(),
        };

        let MessageButtons::OkCancelCustom(first, second) = native::buttons(&strings) else {
            panic!("the message has other buttons");
        };

        assert_eq!([&first, &second], ["Cancel", "Do it"]);
        assert!(native::is_yes(
            &strings,
            &MessageDialogResult::Custom(second)
        ));
        for answer in [
            MessageDialogResult::Custom(first),
            MessageDialogResult::Cancel,
            MessageDialogResult::Ok,
        ] {
            assert!(!native::is_yes(&strings, &answer), "{answer:?}");
        }
    }
}
