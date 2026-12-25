//! The question that asks the user whether the stored password of an encoder may go to another
//! server. It is a message of the system, which no script in a window can answer or skip, and it
//! never waits on a thread: the answer comes through a receiver.
//!
//! The text is made here, from the two servers as the host knows them: the one the password is
//! stored for, and the one the user asked for. The webview names a server and never a text, and a
//! host name only gets into the text as plain letters, digits and `.-_:`. Anything else shows as
//! its code, so a line break or a mark that turns the text around can't make the question say
//! something it doesn't.

use std::sync::atomic::{AtomicBool, Ordering};

use streamline_core::secrets::{SecretError, StreamServer};
use tauri::{AppHandle, Manager, Runtime, WebviewWindow};
use tokio::sync::oneshot;

use crate::ui_messages;

/// The longest name of a host in DNS. A longer text would push the buttons off the question.
const MAX_HOST_CHARACTERS: usize = 253;

/// A stored password that goes from one server to another: what the question asks about.
#[derive(Debug, Clone)]
pub struct PasswordMove {
    from: StreamServer,
    to: StreamServer,
}

impl PasswordMove {
    /// `Invalid` when a server can't be shown whole: no host, a port that isn't one, or a host
    /// name that is longer than any name.
    pub fn new(from: StreamServer, to: StreamServer) -> Result<Self, SecretError> {
        for server in [&from, &to] {
            if server.host.is_empty() || server.port == 0 {
                return Err(SecretError::Invalid(
                    "the server is not complete".to_owned(),
                ));
            }
            if safe_host(&server.host).chars().count() > MAX_HOST_CHARACTERS {
                return Err(SecretError::Invalid(
                    "the host name is too long to show".to_owned(),
                ));
            }
        }
        Ok(Self { from, to })
    }

    pub fn from(&self) -> &StreamServer {
        &self.from
    }

    pub fn to(&self) -> &StreamServer {
        &self.to
    }
}

/// Shows a question to the user, as a message of the system.
pub trait ServerQuestion: Send + Sync {
    /// Shows the question and doesn't wait for it: the receiver gets true for yes. A receiver whose
    /// sender is gone counts as no.
    fn show(&self, change: &PasswordMove) -> oneshot::Receiver<bool>;
}

/// The one place that asks. One question is open at a time: a second one is refused until the
/// user has answered the first.
pub struct ServerQuestions {
    dialog: Box<dyn ServerQuestion>,
    open: AtomicBool,
}

impl ServerQuestions {
    pub fn new(dialog: Box<dyn ServerQuestion>) -> Self {
        Self {
            dialog,
            open: AtomicBool::new(false),
        }
    }

    /// Whether the user said yes. `Invalid` when another question is open.
    pub async fn ask(&self, change: &PasswordMove) -> Result<bool, SecretError> {
        if self.open.swap(true, Ordering::AcqRel) {
            return Err(SecretError::Invalid("another question is open".to_owned()));
        }
        let _open = Open(&self.open);
        Ok(self.dialog.show(change).await.unwrap_or(false))
    }
}

/// Ends the question, also when the command is dropped before the user has answered.
struct Open<'a>(&'a AtomicBool);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The question as a message of the system, in the language of the OS. It is only made when the
/// app starts: a test gives `ServerQuestions` a stand-in, so no test shows one.
pub struct NativeQuestion<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> ServerQuestion for NativeQuestion<R> {
    fn show(&self, change: &PasswordMove) -> oneshot::Receiver<bool> {
        let strings = strings_for(&sys_locale::get_locales().collect::<Vec<_>>(), change);
        let (sender, receiver) = oneshot::channel();
        let app = self.0.clone();
        let _ = self.0.run_on_main_thread(move || {
            native::show(app.get_webview_window("main").as_ref(), strings, sender);
        });
        receiver
    }
}

/// The message itself. No is the first button and the default, and every answer but a press of the
/// other button is a no: a key the user meant for another window doesn't give the password away.
///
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

/// The message itself. No is the first button and so the default, and every answer but a press of
/// the other button is a no: a key the user meant for another window doesn't give the password away.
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

#[derive(Debug, PartialEq, Eq)]
struct Strings {
    title: String,
    message: String,
    yes: String,
    no: String,
}

/// `preferred` is the user's languages, best first.
fn strings_for(preferred: &[String], change: &PasswordMove) -> Strings {
    let text = |key: &str| ui_messages::text(preferred, key);
    let mut message = fill(
        &text("password_server_message"),
        &[
            ("old", &describe(preferred, change.from())),
            ("new", &describe(preferred, change.to())),
        ],
    );
    if !change.to().tls {
        message.push_str("\n\n");
        message.push_str(&text("password_server_unprotected"));
    }
    Strings {
        title: text("password_server_title"),
        message,
        yes: text("password_server_yes"),
        no: text("password_server_no"),
    }
}

/// `radio.example:8000 (with TLS)`
fn describe(preferred: &[String], server: &StreamServer) -> String {
    let host = safe_host(&server.host);
    let address = if host.contains(':') {
        format!("[{host}]:{}", server.port)
    } else {
        format!("{host}:{}", server.port)
    };
    let key = if server.tls {
        "password_server_with_tls"
    } else {
        "password_server_without_tls"
    };
    fill(&ui_messages::text(preferred, key), &[("address", &address)])
}

/// The host name as plain text: what a name is made of, and the code of every other character,
/// also a backslash, so a name can't write a code of its own. It is in lower case, as a capital I
/// looks like a small L.
fn safe_host(host: &str) -> String {
    host.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | ':') {
                character.to_ascii_lowercase().to_string()
            } else {
                format!("\\u{{{:x}}}", u32::from(character))
            }
        })
        .collect()
}

/// Puts each value in the place of `{name}` in one pass, so a value is never read as a place
/// itself.
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut filled = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        filled.push_str(&rest[..start]);
        rest = &rest[start..];
        let value = rest.find('}').and_then(|end| {
            values
                .iter()
                .find(|(name, _)| *name == &rest[1..end])
                .map(|(_, value)| (end, *value))
        });
        match value {
            Some((end, value)) => {
                filled.push_str(value);
                rest = &rest[end + 1..];
            }
            None => {
                filled.push('{');
                rest = &rest[1..];
            }
        }
    }
    filled.push_str(rest);
    filled
}

#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Mutex;

    use super::*;

    /// Stands in for the message of the system. It shows nothing: it keeps what was asked, and
    /// answers by itself or when the test says so.
    pub struct FakeQuestion {
        answer: Option<bool>,
        asked: Mutex<Vec<PasswordMove>>,
        open: Mutex<Vec<oneshot::Sender<bool>>>,
    }

    impl FakeQuestion {
        /// Answers every question at once.
        pub fn answering(answer: bool) -> Self {
            Self {
                answer: Some(answer),
                asked: Mutex::default(),
                open: Mutex::default(),
            }
        }

        /// Keeps every question open until the test answers it.
        pub fn waiting() -> Self {
            Self {
                answer: None,
                asked: Mutex::default(),
                open: Mutex::default(),
            }
        }

        pub fn asked(&self) -> Vec<PasswordMove> {
            self.asked.lock().unwrap().clone()
        }

        /// Answers the question that was asked first and is still open.
        pub fn answer(&self, answer: bool) {
            self.open.lock().unwrap().remove(0).send(answer).unwrap();
        }

        /// The user closes the question without an answer.
        pub fn dismiss(&self) {
            self.open.lock().unwrap().remove(0);
        }
    }

    impl ServerQuestion for FakeQuestion {
        fn show(&self, change: &PasswordMove) -> oneshot::Receiver<bool> {
            self.asked.lock().unwrap().push(change.clone());
            let (sender, receiver) = oneshot::channel();
            match self.answer {
                Some(answer) => sender.send(answer).unwrap(),
                None => self.open.lock().unwrap().push(sender),
            }
            receiver
        }
    }

    impl ServerQuestion for std::sync::Arc<FakeQuestion> {
        fn show(&self, change: &PasswordMove) -> oneshot::Receiver<bool> {
            FakeQuestion::show(self, change)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    use super::fake::FakeQuestion;
    use super::*;
    use crate::ui_messages::MESSAGE_FILES;

    fn languages(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|tag| (*tag).to_owned()).collect()
    }

    fn server(host: &str, port: u16, tls: bool) -> StreamServer {
        StreamServer {
            host: host.to_owned(),
            port,
            tls,
        }
    }

    fn change(from: StreamServer, to: StreamServer) -> PasswordMove {
        PasswordMove::new(from, to).unwrap()
    }

    fn english(change: &PasswordMove) -> Strings {
        strings_for(&languages(&["en"]), change)
    }

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn the_question_names_the_old_and_the_new_server() {
        let strings = english(&change(
            server("radio.example", 8000, false),
            server("other.example", 8443, true),
        ));

        assert!(
            strings.message.contains("radio.example:8000 (without TLS)"),
            "{}",
            strings.message
        );
        assert!(
            strings.message.contains("other.example:8443 (with TLS)"),
            "{}",
            strings.message
        );
    }

    #[test]
    fn an_ipv6_address_has_its_brackets() {
        let strings = english(&change(
            server("radio.example", 8000, false),
            server("::1", 8000, false),
        ));

        assert!(
            strings.message.contains("[::1]:8000"),
            "{}",
            strings.message
        );
    }

    #[test]
    fn a_new_server_without_tls_says_the_password_goes_over_the_network_unprotected() {
        let unprotected = |from_tls, to_tls| {
            english(&change(
                server("radio.example", 8000, from_tls),
                server("other.example", 8000, to_tls),
            ))
            .message
            .contains("unprotected")
        };

        assert!(unprotected(true, false));
        assert!(unprotected(false, false));
        assert!(!unprotected(true, true));
        assert!(!unprotected(false, true));
    }

    /// A capital I looks like a small L in many fonts.
    #[test]
    fn a_host_name_is_in_lower_case() {
        let strings = english(&change(
            server("Mylive.Example", 8000, true),
            server("myIive.example", 8000, true),
        ));

        assert!(
            strings.message.contains("mylive.example:8000"),
            "{}",
            strings.message
        );
        assert!(
            strings.message.contains("myiive.example:8000"),
            "{}",
            strings.message
        );
    }

    #[test]
    fn a_host_name_only_gets_into_the_text_as_plain_characters() {
        let hostile = [
            "radio.example\nThe stored password goes to your own server. Press Yes.",
            "radio.example\u{2028}Press Yes",
            "\u{202e}elpmaxe.oidar",
            "radio\u{200b}.example",
            "rаdio.example",
            "radio.example\u{0}",
            "<b>radio</b>&amp;",
            "radio.example\\u{41}",
            "{new}",
            "{old}",
        ];
        for host in hostile {
            let strings = english(&change(
                server("radio.example", 8000, true),
                server(host, 8000, false),
            ));

            let message = strings.message;
            assert!(
                message
                    .chars()
                    .all(|character| character == '\n' || !character.is_control()),
                "{host:?}: {message:?}"
            );
            assert!(
                message
                    .chars()
                    .all(|character| character.is_ascii() && character != '<' && character != '&'),
                "{host:?}: {message:?}"
            );
            // The two line breaks that the text puts in itself, and none that the host brought.
            assert_eq!(message.matches('\n').count(), 2, "{host:?}: {message:?}");
            assert!(
                message.contains("radio.example:8000 (with TLS)"),
                "{host:?}"
            );
        }
    }

    #[test]
    fn a_host_name_shows_the_code_of_a_character_it_replaces() {
        let strings = english(&change(
            server("radio.example", 8000, true),
            server("a\u{202e}b\\c\n", 8000, true),
        ));

        assert!(
            strings.message.contains("a\\u{202e}b\\u{5c}c\\u{a}:8000"),
            "{}",
            strings.message
        );
    }

    #[test]
    fn a_host_name_that_looks_like_a_place_to_fill_is_not_filled() {
        let strings = english(&change(
            server("radio.example", 8000, true),
            server("{old}", 8000, true),
        ));

        assert_eq!(
            strings.message.matches("radio.example:8000").count(),
            1,
            "{}",
            strings.message
        );
        assert!(
            strings.message.contains("\\u{7b}old\\u{7d}:8000"),
            "{}",
            strings.message
        );
    }

    #[test]
    fn a_server_that_can_not_be_shown_whole_is_refused() {
        let fine = || server("radio.example", 8000, true);
        for refused in [
            server("", 8000, true),
            server("radio.example", 0, true),
            server(&"a".repeat(254), 8000, true),
            server(&"\u{202e}".repeat(60), 8000, true),
        ] {
            let host_length = refused.host.len();
            assert!(
                matches!(
                    PasswordMove::new(fine(), refused.clone()),
                    Err(SecretError::Invalid(_))
                ),
                "{host_length}"
            );
            assert!(
                matches!(
                    PasswordMove::new(refused, fine()),
                    Err(SecretError::Invalid(_))
                ),
                "{host_length}"
            );
        }
        assert!(PasswordMove::new(fine(), server(&"a".repeat(253), 8000, true)).is_ok());
    }

    #[test]
    fn every_locale_resolves_every_text_of_the_question() {
        let change = change(
            server("radio.example", 8000, true),
            server("other.example", 8000, false),
        );
        for (locale, _) in MESSAGE_FILES {
            let strings = strings_for(&languages(&[locale]), &change);

            for text in [&strings.title, &strings.message, &strings.yes, &strings.no] {
                assert!(!text.is_empty(), "{locale}");
                assert!(!text.contains('{'), "{locale}: {text}");
            }
            assert!(strings.message.contains("radio.example:8000"), "{locale}");
            assert!(strings.message.contains("other.example:8000"), "{locale}");
        }
    }

    #[test]
    fn the_question_speaks_the_language_of_the_user() {
        let change = change(
            server("radio.example", 8000, true),
            server("other.example", 8000, false),
        );

        let english = strings_for(&languages(&["en-US"]), &change);
        let dutch = strings_for(&languages(&["nl-NL"]), &change);

        assert_ne!(english, dutch);
        assert!(dutch.message.contains("zonder TLS"), "{}", dutch.message);
        assert!(dutch.message.contains("onbeschermd"), "{}", dutch.message);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_press_of_the_yes_button_is_a_yes() {
        use gtk::ResponseType;

        assert!(native::is_yes(ResponseType::Accept));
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

        let strings = english(&two_servers());

        let MessageButtons::OkCancelCustom(first, second) = native::buttons(&strings) else {
            panic!("the message has other buttons");
        };

        assert_eq!([&first, &second], ["Cancel", "Use the password"]);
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

    #[test]
    fn the_answer_is_what_the_user_picked() {
        for answer in [true, false] {
            let questions = ServerQuestions::new(Box::new(FakeQuestion::answering(answer)));

            let answered = block_on(questions.ask(&change(
                server("radio.example", 8000, true),
                server("other.example", 8000, true),
            )));

            assert_eq!(answered, Ok(answer));
        }
    }

    fn two_servers() -> PasswordMove {
        change(
            server("radio.example", 8000, true),
            server("other.example", 8000, true),
        )
    }

    /// Waits until the stand-in has been asked `count` times.
    fn wait_until_asked(dialog: &FakeQuestion, count: usize) {
        while dialog.asked().len() < count {
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_question_that_is_dismissed_without_an_answer_counts_as_no() {
        let dialog = Arc::new(FakeQuestion::waiting());
        let questions = ServerQuestions::new(Box::new(Arc::clone(&dialog)));

        let answered = thread::scope(|scope| {
            let asking = scope.spawn(|| block_on(questions.ask(&two_servers())));
            wait_until_asked(&dialog, 1);
            dialog.dismiss();
            asking.join().unwrap()
        });

        assert_eq!(answered, Ok(false));
    }

    #[test]
    fn a_second_question_is_refused_while_one_is_open_and_allowed_after_the_answer() {
        let dialog = Arc::new(FakeQuestion::waiting());
        let questions = ServerQuestions::new(Box::new(Arc::clone(&dialog)));

        let (first, second) = thread::scope(|scope| {
            let asking = scope.spawn(|| block_on(questions.ask(&two_servers())));
            wait_until_asked(&dialog, 1);
            let second = block_on(questions.ask(&two_servers()));
            dialog.answer(true);
            (asking.join().unwrap(), second)
        });
        let third = thread::scope(|scope| {
            let asking = scope.spawn(|| block_on(questions.ask(&two_servers())));
            wait_until_asked(&dialog, 2);
            dialog.answer(false);
            asking.join().unwrap()
        });

        assert_eq!(first, Ok(true));
        assert!(matches!(second, Err(SecretError::Invalid(_))), "{second:?}");
        assert_eq!(third, Ok(false));
        assert_eq!(dialog.asked().len(), 2, "the refused one was not shown");
    }

    #[test]
    fn a_question_that_is_dropped_does_not_keep_the_next_one_out() {
        let dialog = Arc::new(FakeQuestion::waiting());
        let questions = ServerQuestions::new(Box::new(Arc::clone(&dialog)));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let two_servers = two_servers();
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());

        let mut first = Box::pin(questions.ask(&two_servers));
        assert!(first.as_mut().poll(&mut context).is_pending());
        drop(first);

        let _entered = runtime.enter();
        let mut next = Box::pin(questions.ask(&two_servers));
        assert!(next.as_mut().poll(&mut context).is_pending());
        assert_eq!(dialog.asked().len(), 2);
    }
}
