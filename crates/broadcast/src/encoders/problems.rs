//! The message at the top of the app for an encoder that has a problem. One problem gives one
//! message, however often the encoder tries. It stays until the encoder is live again or stopped, or
//! until the user closes it. It has the kind of the failure, which the webview puts in words, and
//! follows it when that changes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use streamline_core::toasts::{Toast, ToastId, Toasts};

use super::{EncoderFailure, EncoderRunState, EncoderStatusView, lock};

/// An encoder that isn't live for this long keeps failing. A shorter hiccup gives no message. The
/// time that it waits for the user, who has to unlock the keychain, doesn't count.
const KEEPS_FAILING_AFTER: Duration = Duration::from_secs(30);
/// An encoder is live again once it stays live for this long. Less belongs to the same problem: with
/// a server that lets it on and hangs up at once, the message would come and go with every try.
const LIVE_AGAIN_AFTER: Duration = Duration::from_secs(5);
/// Of a longer name the message shows the first part.
const MAX_NAME_LENGTH: usize = 60;

pub(super) struct Problems {
    toasts: Arc<Toasts>,
    /// By encoder id, from the start of an encoder until it is stopped.
    watched: Mutex<HashMap<String, Watched>>,
}

struct Watched {
    name: String,
    /// `None` while it is live.
    problem: Option<Problem>,
}

struct Problem {
    since: Instant,
    /// While it is live, but not for long enough yet.
    live_since: Option<Instant>,
    /// Its message, which the user may have closed, and what that says.
    message: Option<(ToastId, Toast)>,
    has_stopped: bool,
}

impl Problem {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            live_since: None,
            message: None,
            has_stopped: false,
        }
    }
}

impl Problems {
    pub(super) fn new(toasts: Arc<Toasts>) -> Self {
        Self {
            toasts,
            watched: Mutex::default(),
        }
    }

    /// The user started the encoder, also in place of one that has a problem.
    pub(super) fn start(&self, encoder_id: &str, name: &str, now: Instant) {
        let encoder = Watched {
            name: name.to_owned(),
            problem: Some(Problem::new(now)),
        };
        let replaced = lock(&self.watched).insert(encoder_id.to_owned(), encoder);
        self.close_message(replaced.and_then(|replaced| replaced.problem));
    }

    /// The encoder shows this status at `now`. It has to say so often, also when nothing changed, as
    /// that is when its message comes and goes. `why_stopped` is the message of an encoder that
    /// failed, when there is a better one than the general message. `waited_for_user` tells that until
    /// `now` it couldn't try.
    pub(super) fn see(
        &self,
        encoder_id: &str,
        status: &EncoderStatusView,
        why_stopped: Option<&Toast>,
        waited_for_user: bool,
        now: Instant,
    ) {
        let mut watched = lock(&self.watched);
        let Some(Watched { name, problem }) = watched.get_mut(encoder_id) else {
            return;
        };
        if status.state == EncoderRunState::Live {
            let is_over = problem.as_mut().is_some_and(|problem| {
                let live_since = *problem.live_since.get_or_insert(now);
                now.duration_since(live_since) >= LIVE_AGAIN_AFTER
            });
            if is_over {
                self.close_message(problem.take());
            }
            return;
        }
        let problem = problem.get_or_insert_with(|| Problem::new(now));
        problem.live_since = None;
        if waited_for_user {
            problem.since = now;
        }
        if status.state == EncoderRunState::Failed {
            if !problem.has_stopped {
                problem.has_stopped = true;
                let general = || stopped(name, status.last_error);
                let message = why_stopped.cloned().unwrap_or_else(general);
                let toast_id = self.toasts.raise_lasting(message.clone());
                if let Some((replaced, _)) = problem.message.replace((toast_id, message)) {
                    self.toasts.close(replaced, false);
                }
            }
        } else if let Some((toast_id, says)) = &mut problem.message {
            // Between two tries there can be no reason, and then the last one holds.
            if status.last_error.is_some() {
                let message = keeps_failing(name, status);
                if message != *says {
                    self.toasts.reword(*toast_id, message.clone());
                    *says = message;
                }
            }
        } else if now.duration_since(problem.since) >= KEEPS_FAILING_AFTER {
            let message = keeps_failing(name, status);
            problem.message = Some((self.toasts.raise_lasting(message.clone()), message));
        }
    }

    /// The user saved the encoder under this name. An open message gets it in place.
    pub(super) fn rename(&self, encoder_id: &str, new_name: &str) {
        let mut watched = lock(&self.watched);
        let Some(Watched { name, problem }) = watched.get_mut(encoder_id) else {
            return;
        };
        new_name.clone_into(name);
        let message = problem
            .as_mut()
            .and_then(|problem| problem.message.as_mut());
        if let Some((toast_id, says)) = message {
            *says = says.clone().param("name", shown_name(new_name));
            self.toasts.reword(*toast_id, says.clone());
        }
    }

    /// The encoder was stopped.
    pub(super) fn forget(&self, encoder_id: &str) {
        let stopped = lock(&self.watched).remove(encoder_id);
        self.close_message(stopped.and_then(|stopped| stopped.problem));
    }

    /// Every encoder was stopped.
    pub(super) fn forget_all(&self) {
        for (_, stopped) in lock(&self.watched).drain() {
            self.close_message(stopped.problem);
        }
    }

    fn close_message(&self, problem: Option<Problem>) {
        if let Some((toast_id, _)) = problem.and_then(|problem| problem.message) {
            self.toasts.close(toast_id, false);
        }
    }
}

fn keeps_failing(name: &str, status: &EncoderStatusView) -> Toast {
    let toast = match status.last_error {
        // A server that answers "mount in use" to a stream that was live is worded another way.
        Some(failure) => Toast::error("encoder_keeps_failing")
            .param("failure", json!(failure))
            .param("afterOutage", status.has_been_live),
        None => Toast::error("encoder_keeps_failing_no_reason"),
    };
    toast.param("name", shown_name(name))
}

/// A failed encoder always has a failure.
fn stopped(name: &str, failure: Option<EncoderFailure>) -> Toast {
    Toast::error("encoder_stopped")
        .param("name", shown_name(name))
        .param("failure", json!(failure.unwrap_or(EncoderFailure::Codec)))
}

/// The name of an encoder as it goes in a message. It is the user's own, so it can be very long, or
/// be written in the other direction than the text around it.
pub(super) fn shown_name(name: &str) -> String {
    // Without marks that could end the isolation.
    let mut characters = name
        .chars()
        .filter(|character| !matches!(character, '\u{2066}'..='\u{2069}'));
    let mut shown: String = characters.by_ref().take(MAX_NAME_LENGTH).collect();
    if characters.next().is_some() {
        shown.truncate(shown.trim_end().len());
        shown.push('…');
    }
    format!("\u{2068}{shown}\u{2069}")
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread;

    use serde_json::{Value, json};
    use streamline_core::store::{QUEUE_CAPACITY, Store};
    use streamline_encode::AacProgram;
    use streamline_test_ffmpeg::Fake;

    use super::super::tests::{FailingCodec, PromptingKeychain, wait_until};
    use super::super::{StreamConfig, StreamFormat};
    use super::EncoderRunState::{Connecting, Failed, Live, Reconnecting};
    use super::*;
    use crate::test_host::{
        Host, Source, config, fake_icecast, host, host_with_aac, host_with_keychain, open_toasts,
        status, take_source,
    };

    /// The encoders `main` and `backup`, which have just started, on a clock that the test moves.
    struct Rig {
        store: Arc<Store>,
        toasts: Arc<Toasts>,
        problems: Problems,
        now: Instant,
    }

    impl Rig {
        fn new() -> Self {
            let store = Arc::new(Store::new(1));
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let rig = Self {
                problems: Problems::new(Arc::clone(&toasts)),
                store,
                toasts,
                now: Instant::now(),
            };
            rig.start("main");
            rig.start("backup");
            rig
        }

        fn start(&self, encoder_id: &str) {
            let name = format!("The {encoder_id} stream");
            self.problems.start(encoder_id, &name, self.now);
        }

        /// The encoder is in this state for so many seconds, and says so twice a second.
        fn is(&mut self, encoder_id: &str, state: EncoderRunState, seconds: u32) {
            self.shows(encoder_id, &in_state(state), seconds);
        }

        /// Like `is`, with the reason that the Encoders window shows.
        fn is_because(
            &mut self,
            encoder_id: &str,
            state: EncoderRunState,
            failure: EncoderFailure,
            seconds: u32,
        ) {
            let status = EncoderStatusView {
                last_error: Some(failure),
                ..in_state(state)
            };
            self.shows(encoder_id, &status, seconds);
        }

        fn shows(&mut self, encoder_id: &str, status: &EncoderStatusView, seconds: u32) {
            for _ in 0..=2 * seconds {
                self.problems.see(encoder_id, status, None, false, self.now);
                self.now += Duration::from_millis(500);
            }
        }

        /// The id, the key and the params besides the name of every open message.
        fn reasons(&self) -> Vec<(u64, String, Value)> {
            reasons(&self.store)
        }

        /// The key and the encoder of every open message.
        fn messages(&self) -> Vec<(String, String)> {
            messages(&self.store)
        }

        /// The user closes the only message.
        fn close_message(&self) {
            let open = open_toasts(&self.store);
            assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
            let toast_id = open[0]["id"].as_u64().unwrap();
            assert!(self.toasts.close(toast_id as ToastId, false));
        }
    }

    /// As a stream shows it: a retry and a failure have a reason, the first try has none.
    fn in_state(state: EncoderRunState) -> EncoderStatusView {
        let last_error = match state {
            Reconnecting => Some(EncoderFailure::Network),
            Failed => Some(EncoderFailure::Auth),
            _ => None,
        };
        EncoderStatusView {
            state,
            last_error,
            ..EncoderStatusView::starting(128)
        }
    }

    /// The id, the key and the params besides the name of every open message.
    fn reasons(store: &Store) -> Vec<(u64, String, Value)> {
        let open = open_toasts(store);
        open.as_array()
            .unwrap()
            .iter()
            .map(|toast| {
                let mut params = toast["params"].clone();
                params.as_object_mut().unwrap().remove("name");
                let key = toast["messageKey"].as_str().unwrap().to_owned();
                (toast["id"].as_u64().unwrap(), key, params)
            })
            .collect()
    }

    fn reason(toast_id: u64, key: &str, params: Value) -> (u64, String, Value) {
        (toast_id, key.to_owned(), params)
    }

    fn trying(toast_id: u64, failure: &str, after_outage: bool) -> (u64, String, Value) {
        let params = json!({"failure": failure, "afterOutage": after_outage});
        reason(toast_id, "encoder_keeps_failing", params)
    }

    fn messages(store: &Store) -> Vec<(String, String)> {
        let open = open_toasts(store);
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        open.as_array()
            .unwrap()
            .iter()
            .map(|toast| (text(&toast["messageKey"]), text(&toast["params"]["name"])))
            .collect()
    }

    fn keeps_failing(encoder_id: &str) -> (String, String) {
        message("encoder_keeps_failing", encoder_id)
    }

    fn stopped(encoder_id: &str) -> (String, String) {
        message("encoder_stopped", encoder_id)
    }

    fn message(key: &str, encoder_id: &str) -> (String, String) {
        let name = shown_name(&format!("The {encoder_id} stream"));
        (key.to_owned(), name)
    }

    #[test]
    fn an_encoder_that_is_not_live_30_seconds_after_its_start_gives_one_message() {
        let mut rig = Rig::new();

        rig.is("main", Connecting, 10);
        rig.is("main", Reconnecting, 18);
        assert_eq!(rig.messages(), []);

        rig.is("main", Reconnecting, 2);
        assert_eq!(rig.messages(), [keeps_failing("main")]);
        rig.is("main", Reconnecting, 600);
        assert_eq!(rig.messages(), [keeps_failing("main")]);
    }

    #[test]
    fn the_message_is_an_error_that_stays_until_it_is_closed() {
        let mut rig = Rig::new();

        rig.is("main", Reconnecting, 30);

        let open = open_toasts(&rig.store);
        assert_eq!(open[0]["kind"], "error");
        assert_eq!(open[0]["countdownMs"], json!(null));
        assert_eq!(open[0]["actionKey"], json!(null));
    }

    #[test]
    fn a_hiccup_gives_no_message() {
        let mut rig = Rig::new();
        rig.is("main", Live, 3600);

        for _ in 0..10 {
            rig.is("main", Reconnecting, 28);
            rig.is("main", Live, 5);
        }

        assert_eq!(rig.messages(), []);
    }

    #[test]
    fn an_encoder_that_fails_for_good_gives_one_message_at_once() {
        let mut rig = Rig::new();
        rig.is("main", Live, 60);

        rig.is("main", Failed, 0);
        assert_eq!(rig.messages(), [stopped("main")]);

        rig.is("main", Failed, 60);
        assert_eq!(rig.messages(), [stopped("main")]);
    }

    #[test]
    fn a_message_of_the_encoder_itself_goes_in_place_of_the_general_one() {
        let rig = Rig::new();
        let disk_full = Toast::error("recording_stopped_with_audio").param("name", "Show");

        for _ in 0..3 {
            rig.problems
                .see("main", &in_state(Failed), Some(&disk_full), false, rig.now);
        }

        let open = open_toasts(&rig.store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["messageKey"], "recording_stopped_with_audio");
        assert_eq!(open[0]["countdownMs"], json!(null));
    }

    #[test]
    fn an_encoder_that_stops_after_it_kept_failing_has_one_message_that_says_so() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 30);

        rig.is("main", Failed, 0);

        assert_eq!(rig.messages(), [stopped("main")]);
    }

    #[test]
    fn an_encoder_that_stops_says_so_also_when_the_user_closed_that_it_kept_failing() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 30);
        rig.close_message();

        rig.is("main", Failed, 0);

        assert_eq!(rig.messages(), [stopped("main")]);
    }

    #[test]
    fn the_message_of_an_encoder_that_stopped_gets_its_new_name_in_place() {
        let mut rig = Rig::new();
        rig.is("main", Failed, 0);
        rig.is("backup", Failed, 0);
        let before = rig.reasons();

        rig.problems.rename("main", "Evening show");

        assert_eq!(rig.reasons(), before);
        let renamed = ("encoder_stopped".to_owned(), shown_name("Evening show"));
        assert_eq!(rig.messages(), [renamed, stopped("backup")]);
    }

    #[test]
    fn a_message_that_the_user_closed_does_not_come_back_for_a_new_name() {
        let mut rig = Rig::new();
        rig.is("main", Failed, 0);
        rig.close_message();

        rig.problems.rename("main", "Evening show");
        rig.is("main", Failed, 60);

        assert_eq!(rig.messages(), []);
    }

    #[test]
    fn a_new_name_holds_for_what_the_message_says_later() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 30);

        rig.problems.rename("main", "Evening show");
        rig.is_because("main", Reconnecting, EncoderFailure::ServerFull, 0);
        let keeps_failing = (
            "encoder_keeps_failing".to_owned(),
            shown_name("Evening show"),
        );
        assert_eq!(rig.messages(), [keeps_failing]);

        rig.is("main", Failed, 0);
        let stopped = ("encoder_stopped".to_owned(), shown_name("Evening show"));
        assert_eq!(rig.messages(), [stopped]);
    }

    #[test]
    fn the_message_goes_once_the_encoder_is_live_again_and_a_new_problem_gives_a_new_one() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 30);
        assert_eq!(rig.messages(), [keeps_failing("main")]);

        rig.is("main", Live, 5);
        assert_eq!(rig.messages(), []);

        rig.is("main", Reconnecting, 28);
        assert_eq!(rig.messages(), []);
        rig.is("main", Reconnecting, 2);
        assert_eq!(rig.messages(), [keeps_failing("main")]);
    }

    #[test]
    fn an_encoder_that_is_live_for_a_moment_at_every_try_has_one_message_that_stays() {
        let mut rig = Rig::new();
        rig.is("main", Live, 60);
        let mut shown = Vec::new();

        for _ in 0..20 {
            rig.is("main", Reconnecting, 8);
            shown.push(open_toasts(&rig.store));
            rig.is("main", Live, 2);
            shown.push(open_toasts(&rig.store));
        }

        shown.dedup();
        assert_eq!(shown.len(), 2, "{shown:?}");
        assert_eq!(rig.messages(), [keeps_failing("main")]);
    }

    #[test]
    fn an_encoder_that_is_live_does_not_get_a_message_for_what_came_before() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 28);

        rig.is("main", Live, 60);

        assert_eq!(rig.messages(), []);
    }

    #[test]
    fn a_message_that_the_user_closed_stays_away_until_there_is_a_new_problem() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 30);
        rig.close_message();

        rig.is("main", Reconnecting, 600);
        assert_eq!(rig.messages(), []);

        rig.is("main", Live, 5);
        rig.is("main", Reconnecting, 30);
        assert_eq!(rig.messages(), [keeps_failing("main")]);
        rig.close_message();

        rig.is("main", Failed, 0);
        rig.close_message();
        rig.is("main", Failed, 60);
        assert_eq!(rig.messages(), []);
    }

    #[test]
    fn a_message_gives_the_reason_of_the_problem_as_its_kind() {
        use EncoderFailure::*;
        for (failure, kind) in [
            (Auth, "auth"),
            (Forbidden, "forbidden"),
            (MountNotFound, "mountNotFound"),
            (MountInUse, "mountInUse"),
            (ServerFull, "serverFull"),
            (Network, "network"),
            (Certificate, "certificate"),
            (Tls, "tls"),
            (Protocol, "protocol"),
            (Codec, "codec"),
            (AacMissing, "aacMissing"),
            (AacBlocked, "aacBlocked"),
            (AacFailed, "aacFailed"),
        ] {
            let mut rig = Rig::new();

            rig.is_because("main", Reconnecting, failure, 30);
            assert_eq!(rig.reasons(), [trying(0, kind, false)]);

            rig.is_because("backup", Failed, failure, 0);
            let stopped = reason(1, "encoder_stopped", json!({"failure": kind}));
            assert_eq!(rig.reasons()[1], stopped);
        }
    }

    #[test]
    fn the_message_says_whether_the_stream_was_live_before() {
        let mut rig = Rig::new();
        let after_outage = EncoderStatusView {
            last_error: Some(EncoderFailure::MountInUse),
            has_been_live: true,
            ..in_state(Reconnecting)
        };

        rig.shows("main", &after_outage, 30);

        assert_eq!(rig.reasons(), [trying(0, "mountInUse", true)]);
    }

    #[test]
    fn a_new_reason_changes_the_message_that_is_there_in_its_place() {
        let mut rig = Rig::new();
        rig.is_because("main", Reconnecting, EncoderFailure::Network, 30);
        rig.is("backup", Failed, 0);

        rig.is_because("main", Reconnecting, EncoderFailure::ServerFull, 0);

        assert_eq!(rig.reasons()[0], trying(0, "serverFull", false));
        assert_eq!(rig.messages(), [keeps_failing("main"), stopped("backup")]);
    }

    #[test]
    fn a_reason_that_stays_the_same_changes_nothing() {
        let mut rig = Rig::new();
        rig.is_because("main", Reconnecting, EncoderFailure::Network, 30);
        let subscription = rig.store.subscribe(QUEUE_CAPACITY);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(subscription.messages());

        rig.is_because("main", Reconnecting, EncoderFailure::Network, 600);
        // A last message, which ends the wait below.
        rig.is("backup", Failed, 0);

        let patches = runtime.block_on(subscription.messages());
        assert_eq!(patches.len(), 1, "{patches:?}");
    }

    #[test]
    fn a_message_without_a_reason_gets_one_once_there_is_one() {
        let mut rig = Rig::new();
        rig.is("main", Connecting, 30);
        let without = reason(0, "encoder_keeps_failing_no_reason", json!({}));
        assert_eq!(rig.reasons(), [without]);

        rig.is_because("main", Reconnecting, EncoderFailure::Network, 0);
        assert_eq!(rig.reasons(), [trying(0, "network", false)]);

        // Between two tries there can be no reason, and the last one holds.
        rig.is("main", Connecting, 0);
        assert_eq!(rig.reasons(), [trying(0, "network", false)]);
    }

    #[test]
    fn a_new_reason_does_not_bring_back_a_message_that_the_user_closed() {
        let mut rig = Rig::new();
        rig.is_because("main", Reconnecting, EncoderFailure::Network, 30);
        rig.close_message();

        rig.is_because("main", Reconnecting, EncoderFailure::ServerFull, 600);

        assert_eq!(rig.messages(), []);
    }

    #[test]
    fn every_encoder_has_a_message_of_its_own() {
        let mut rig = Rig::new();

        rig.is("main", Failed, 0);
        rig.is("backup", Reconnecting, 30);
        assert_eq!(rig.messages(), [stopped("main"), keeps_failing("backup")]);

        rig.is("backup", Live, 5);
        assert_eq!(rig.messages(), [stopped("main")]);
    }

    #[test]
    fn a_stop_a_new_start_and_a_quit_close_the_message() {
        for close in [
            |rig: &Rig| rig.problems.forget("main"),
            |rig: &Rig| rig.problems.forget_all(),
            |rig: &Rig| rig.start("main"),
        ] {
            let mut rig = Rig::new();
            rig.is("main", Failed, 0);
            assert_eq!(rig.messages(), [stopped("main")]);

            close(&rig);

            assert_eq!(rig.messages(), []);
        }
    }

    #[test]
    fn a_new_start_has_30_seconds_again() {
        let mut rig = Rig::new();
        rig.is("main", Reconnecting, 28);
        rig.start("main");

        rig.is("main", Reconnecting, 28);
        assert_eq!(rig.messages(), []);
        rig.is("main", Reconnecting, 2);
        assert_eq!(rig.messages(), [keeps_failing("main")]);
    }

    #[test]
    fn an_encoder_that_was_stopped_gives_no_message() {
        let mut rig = Rig::new();
        rig.is("main", Live, 10);
        rig.problems.forget("main");

        rig.is("main", Failed, 60);

        assert_eq!(rig.messages(), []);
    }

    #[test]
    fn a_name_keeps_its_direction_to_itself() {
        assert_eq!(shown_name("רדיו תל אביב"), "\u{2068}רדיו תל אביב\u{2069}");
        assert_eq!(
            shown_name("a\u{2069}b\u{2067}c"),
            "\u{2068}abc\u{2069}",
            "a name can't end its own isolation"
        );
    }

    #[test]
    fn a_very_long_name_is_cut_off() {
        let longest = "é".repeat(60);
        assert_eq!(shown_name(&longest), format!("\u{2068}{longest}\u{2069}"));
        assert_eq!(
            shown_name(&"é".repeat(61)),
            format!("\u{2068}{longest}…\u{2069}")
        );
        assert_eq!(
            shown_name(&format!("{} and more", "e".repeat(59))),
            format!("\u{2068}{}…\u{2069}", "e".repeat(59))
        );
    }

    #[test]
    fn the_messages_have_their_text_in_every_language() {
        for messages in [
            include_str!("../../../../apps/desktop/ui/messages/en.json"),
            include_str!("../../../../apps/desktop/ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            for (key, says_why) in [
                ("encoder_keeps_failing", true),
                ("encoder_keeps_failing_no_reason", false),
                ("encoder_stopped", true),
            ] {
                let message = messages[key].as_str().unwrap();
                assert!(message.contains("{name}"), "{message}");
                assert_eq!(message.contains("{reason}"), says_why, "{message}");
            }
        }
    }

    /// The encoder `main` with a stream to this port.
    fn main_stream(port: u16) -> StreamConfig {
        StreamConfig {
            name: "The main stream".to_owned(),
            ..config(port, "/live")
        }
    }

    /// Waits until the encoder has looked at the clock again.
    fn wait_for_a_look(host: &Host) {
        let seconds = || {
            status(&host.store, "main")["secondsEncoded"]
                .as_f64()
                .unwrap()
        };
        // The first new counts can be from before this.
        for _ in 0..2 {
            let before = seconds();
            wait_until("new counts", || seconds() > before);
        }
    }

    fn wait_for_state(host: &Host, state: &str) {
        wait_until(state, || status(&host.store, "main")["state"] == state);
    }

    /// A server that hangs up on every source, until it lets them on.
    struct MoodyServer {
        port: u16,
        lets_on: Arc<AtomicBool>,
        sources: mpsc::Receiver<Source>,
    }

    impl MoodyServer {
        fn new() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let lets_on = Arc::new(AtomicBool::new(false));
            let lets_on_now = Arc::clone(&lets_on);
            let (accepted, sources) = mpsc::channel();
            thread::spawn(move || {
                for connection in listener.incoming() {
                    if lets_on_now.load(Ordering::Relaxed)
                        && let Some(source) =
                            take_source(connection.unwrap(), "HTTP/1.1 100 Continue")
                        && accepted.send(source).is_err()
                    {
                        return;
                    }
                }
            });
            Self {
                port,
                lets_on,
                sources,
            }
        }

        fn lets_sources_on(&self, lets_on: bool) {
            self.lets_on.store(lets_on, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_server_that_refuses_the_password_gives_one_message_until_the_next_start() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.store_password(port, "hackme");

        host.start(main_stream(port)).unwrap();

        wait_until("the encoder to stop", || !host.encoders.is_running("main"));
        assert_eq!(status(&host.store, "main")["lastError"], "auth");
        assert_eq!(messages(&host.store), [stopped("main")]);
        assert_eq!(reasons(&host.store)[0].2, json!({"failure": "auth"}));

        host.store_password(host.port, "hackme");
        host.start(main_stream(host.port)).unwrap();
        assert_eq!(messages(&host.store), []);
    }

    #[test]
    fn a_server_that_keeps_hanging_up_gives_one_message_until_the_stream_is_live_again() {
        let host = host();
        let server = MoodyServer::new();
        host.store_password(server.port, "hackme");
        host.start(main_stream(server.port)).unwrap();
        wait_for_state(&host, "reconnecting");
        host.let_time_pass(Duration::from_secs(20));
        wait_for_a_look(&host);
        assert_eq!(messages(&host.store), []);

        for _ in 0..2 {
            host.let_time_pass(KEEPS_FAILING_AFTER);
            wait_until("the message", || !messages(&host.store).is_empty());
            host.let_time_pass(Duration::from_secs(600));
            wait_for_a_look(&host);
            assert_eq!(messages(&host.store), [keeps_failing("main")]);

            server.lets_sources_on(true);
            let source = server
                .sources
                .recv_timeout(Duration::from_secs(20))
                .unwrap();
            wait_for_state(&host, "live");
            wait_for_a_look(&host);
            host.let_time_pass(LIVE_AGAIN_AFTER);
            wait_until("the message to go", || messages(&host.store).is_empty());

            server.lets_sources_on(false);
            drop(source);
            wait_for_state(&host, "reconnecting");
            wait_for_a_look(&host);
            assert_eq!(messages(&host.store), []);
        }
    }

    #[test]
    fn a_server_that_is_not_there_is_the_reason_until_one_answers_otherwise() {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let host = host();
        host.store_password(port, "hackme");
        host.start(main_stream(port)).unwrap();
        wait_for_state(&host, "reconnecting");
        host.let_time_pass(KEEPS_FAILING_AFTER);
        wait_until("the message", || !messages(&host.store).is_empty());
        let shown = reasons(&host.store);
        assert_eq!(shown[0].1, "encoder_keeps_failing");
        assert_eq!(shown[0].2["failure"], "network");

        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        thread::spawn(move || {
            for connection in listener.incoming() {
                drop(take_source(
                    connection.unwrap(),
                    "HTTP/1.1 503 Service Unavailable",
                ));
            }
        });

        wait_until("the new reason", || {
            reasons(&host.store)[0].2["failure"] == "serverFull"
        });
        let changed = reasons(&host.store);
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(changed[0].0, shown[0].0, "the same message");
        host.encoders.stop_all();
    }

    #[test]
    fn a_message_has_no_password_and_no_address_of_the_stream() {
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        let host = host();
        host.store_password(port, "sup3r-source-password");
        let stream = StreamConfig {
            url: Some("https://dj:sup3r-web-password@example.test/station".to_owned()),
            ..main_stream(port)
        };

        host.start(stream).unwrap();
        wait_until("the message", || !messages(&host.store).is_empty());

        let open = open_toasts(&host.store).to_string();
        for secret in ["sup3r", "dj:", "example.test", "127.0.0.1", "/live"] {
            assert!(!open.contains(secret), "{secret} is in {open}");
        }
        let params: Vec<_> = open_toasts(&host.store)[0]["params"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        assert_eq!(params, ["failure", "name"]);
    }

    #[test]
    fn a_missing_program_for_aac_is_the_reason() {
        let folder = tempfile::tempdir().unwrap();
        let host = host_with_aac(AacProgram::at(folder.path().join("ffmpeg")));
        host.store_password(host.port, "hackme");
        let aac = StreamConfig {
            format: StreamFormat::Aac,
            ..main_stream(host.port)
        };

        host.start(aac).unwrap();

        wait_until("the message", || !messages(&host.store).is_empty());
        assert_eq!(messages(&host.store), [stopped("main")]);
        assert_eq!(reasons(&host.store)[0].2, json!({"failure": "aacMissing"}));
    }

    #[test]
    fn a_program_for_aac_that_keeps_crashing_gives_a_message_although_the_server_is_fine() {
        let ffmpeg = Fake::new(&["crash-after 0"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        host.store_password(host.port, "hackme");
        let aac = StreamConfig {
            format: StreamFormat::Aac,
            ..main_stream(host.port)
        };
        host.start(aac).unwrap();
        wait_until("the crash", || {
            status(&host.store, "main")["lastError"] == "aacFailed"
        });
        assert_eq!(messages(&host.store), []);

        host.let_time_pass(KEEPS_FAILING_AFTER);

        wait_until("the message", || !messages(&host.store).is_empty());
        assert_eq!(messages(&host.store), [keeps_failing("main")]);
        assert_eq!(reasons(&host.store)[0].2["failure"], "aacFailed");
    }

    #[test]
    fn a_stop_by_the_user_gives_no_message_and_closes_the_one_there_is() {
        let host = host();
        host.store_password(host.port, "hackme");
        host.start(main_stream(host.port)).unwrap();
        wait_for_state(&host, "live");
        host.encoders.stop("main");
        host.let_time_pass(Duration::from_secs(600));
        assert_eq!(status(&host.store, "main")["state"], "stopped");
        assert_eq!(messages(&host.store), []);

        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.store_password(port, "hackme");
        host.start(main_stream(port)).unwrap();
        wait_until("the encoder to stop", || !host.encoders.is_running("main"));
        assert_eq!(messages(&host.store), [stopped("main")]);

        // A removed encoder is stopped first too.
        host.encoders.stop("main");

        assert_eq!(messages(&host.store), []);
    }

    #[test]
    fn a_quit_and_turning_the_encoders_off_close_the_message_and_give_no_other() {
        let quit = |host: &Host| host.encoders.stop_all();
        let turn_off = |host: &Host| host.encoders.set_enabled(false);
        for stop_all in [quit, turn_off] {
            let host = host();
            let server = MoodyServer::new();
            host.store_password(server.port, "hackme");
            host.start(main_stream(server.port)).unwrap();
            wait_for_state(&host, "reconnecting");
            host.let_time_pass(KEEPS_FAILING_AFTER);
            wait_until("the message", || !messages(&host.store).is_empty());

            stop_all(&host);
            host.let_time_pass(Duration::from_secs(600));

            assert_eq!(messages(&host.store), []);
            assert_eq!(status(&host.store, "main")["state"], "stopped");
        }
    }

    /// A stream to this port, which waits until the user unlocks the keychain or closes its prompt.
    fn waiting_for_the_keychain(port: u16) -> (Host, mpsc::Sender<()>) {
        let (answer, prompt) = mpsc::channel();
        let host = host_with_keychain(true, Box::new(PromptingKeychain(Mutex::new(prompt))));
        host.record_password_in_keychain(port);
        (host, answer)
    }

    #[test]
    fn the_30_seconds_start_once_the_user_has_unlocked_the_keychain() {
        let server = MoodyServer::new();
        let (host, answer) = waiting_for_the_keychain(server.port);
        host.start(main_stream(server.port)).unwrap();
        wait_for_a_look(&host);
        host.let_time_pass(Duration::from_secs(600));
        wait_for_a_look(&host);
        assert_eq!(status(&host.store, "main")["state"], "connecting");
        assert_eq!(messages(&host.store), []);

        answer.send(()).unwrap();
        wait_for_state(&host, "reconnecting");
        host.let_time_pass(Duration::from_secs(20));
        wait_for_a_look(&host);
        assert_eq!(messages(&host.store), []);

        host.let_time_pass(Duration::from_secs(10));
        wait_until("the message", || !messages(&host.store).is_empty());
        assert_eq!(messages(&host.store), [keeps_failing("main")]);
    }

    #[test]
    fn an_encoder_that_stops_while_the_keychain_waits_says_so() {
        let server = MoodyServer::new();
        let (host, _answer) = waiting_for_the_keychain(server.port);
        {
            let _entered = host.runtime.enter();
            host.encoders
                .start_with(main_stream(server.port), None, Box::new(FailingCodec))
                .unwrap();
        }

        wait_until("the encoder to stop", || !host.encoders.is_running("main"));

        assert_eq!(messages(&host.store), [stopped("main")]);
    }

    /// The Encoders window asks for it.
    #[test]
    fn a_start_without_a_password_gives_no_message() {
        let host = host();

        let answer = host.start_and_wait(main_stream(host.port), None);

        assert_eq!(answer, Err(json!({"kind": "noPassword"})));
        assert_eq!(messages(&host.store), []);
    }
}
