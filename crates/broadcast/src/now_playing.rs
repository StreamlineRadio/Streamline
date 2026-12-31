//! Picks the title that the listeners of the streams see. Every deck has one in the store, and so has
//! a module that plays something itself, under [`NOW_PLAYING_SOURCE`].

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde_json::{Map, Value};
use streamline_core::layouts::Layouts;
use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage, Subscription};
use streamline_encode::StreamTags;
use streamline_plugin_api::interfaces::NOW_PLAYING_SOURCE;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// No module has it yet. While one with this interface says `isLive`, the title stays as it is.
const MICROPHONE: &str = "streamline:microphone@1";

/// Something that has a title for the listeners.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NowPlayingSource {
    pub instance: String,
    pub is_playing: bool,
    pub send_metadata: bool,
    /// In milliseconds since 1970.
    pub last_started_at: u64,
    pub z_index: i32,
    pub tags: StreamTags,
}

impl NowPlayingSource {
    /// A module can put anything in `nowPlaying`, so what isn't a text is left out.
    fn new(instance: &str, state: &Map<String, Value>, z_index: i32) -> Self {
        let is_true = |field| state.get(field).and_then(Value::as_bool) == Some(true);
        let tag = |name| {
            let tag = state.get("nowPlaying")?.get(name)?.as_str()?;
            Some(tag.to_owned())
        };
        Self {
            instance: instance.to_owned(),
            is_playing: is_true("isPlaying"),
            send_metadata: is_true("sendMetadata"),
            last_started_at: state
                .get("lastStartedAt")
                .and_then(Value::as_f64)
                .unwrap_or_default() as u64,
            z_index,
            tags: StreamTags {
                title: tag("title"),
                artist: tag("artist"),
            },
        }
    }
}

/// The source whose title the listeners see: of those that play and may send it, the one that started
/// last. Ported as-is from `metadata/selector.ts` of the Electron app, `electron-final` tag.
pub fn select_metadata_winner(sources: &[NowPlayingSource]) -> Option<&NowPlayingSource> {
    sources
        .iter()
        .filter(|source| source.send_metadata && source.is_playing)
        .min_by_key(|source| (Reverse(source.last_started_at), source.z_index))
}

/// Keeps the title for the listeners up to date with the store, until the app quits. There is none
/// while nothing plays, and the servers then go on showing the last one.
pub fn follow(
    lifecycle: &Lifecycle,
    store: &Store,
    layouts: Layouts,
    runtime: &Handle,
) -> watch::Receiver<StreamTags> {
    let z_index_of = move |instance: &str| {
        let windows = layouts.active().map(|layout| layout.instances);
        let mut windows = windows.into_iter().flatten();
        windows
            .find(|window| window.id == instance)
            .map_or(i32::MAX, |window| window.z_index)
    };
    let (titles, following) = follow_with(store, z_index_of, runtime);
    lifecycle.on_shutdown(ShutdownStage::BackgroundWork, "song titles", move || {
        following.abort();
    });
    titles
}

/// `z_index_of` gives the place of a window, for two sources that started in the same millisecond.
fn follow_with(
    store: &Store,
    z_index_of: impl Fn(&str) -> i32 + Send + 'static,
    runtime: &Handle,
) -> (watch::Receiver<StreamTags>, JoinHandle<()>) {
    let subscription = store.subscribe_to(QUEUE_CAPACITY, |_, interface| {
        [NOW_PLAYING_SOURCE, MICROPHONE].contains(&interface)
    });
    let (titles, receiver) = watch::channel(StreamTags::default());
    let following = runtime.spawn(keep_picking(subscription, z_index_of, titles));
    (receiver, following)
}

async fn keep_picking(
    subscription: Subscription,
    z_index_of: impl Fn(&str) -> i32,
    titles: watch::Sender<StreamTags>,
) {
    let mut entries = Entries::default();
    loop {
        for message in subscription.messages().await {
            entries.apply(message);
        }
        if entries.a_microphone_is_live() {
            continue;
        }
        let sources = entries.sources(&z_index_of);
        let picked = select_metadata_winner(&sources)
            .map(|winner| winner.tags.clone())
            .unwrap_or_default();
        titles.send_if_modified(|title| {
            let is_another = *title != picked;
            *title = picked;
            is_another
        });
    }
}

/// What the store has of the sources and the microphones, by instance and interface.
#[derive(Default)]
struct Entries(BTreeMap<(String, String), Map<String, Value>>);

impl Entries {
    fn apply(&mut self, message: StoreMessage) {
        match message {
            StoreMessage::Snapshot { entries, .. } => {
                self.0 = entries
                    .into_iter()
                    .map(|entry| ((entry.instance, entry.interface), entry.state))
                    .collect();
            }
            StoreMessage::Patch {
                instance,
                interface,
                changes,
                ..
            } => {
                let entry = self.0.entry((instance, interface));
                entry.or_default().extend(changes);
            }
            StoreMessage::Removed {
                instance,
                interface,
                ..
            } => {
                self.0.remove(&(instance, interface));
            }
            StoreMessage::Event { .. } => {}
        }
    }

    fn of(&self, interface: &str) -> impl Iterator<Item = (&str, &Map<String, Value>)> {
        self.0
            .iter()
            .filter(move |((_, of_interface), _)| of_interface == interface)
            .map(|((instance, _), state)| (instance.as_str(), state))
    }

    fn sources(&self, z_index_of: impl Fn(&str) -> i32) -> Vec<NowPlayingSource> {
        self.of(NOW_PLAYING_SOURCE)
            .map(|(instance, state)| NowPlayingSource::new(instance, state, z_index_of(instance)))
            .collect()
    }

    fn a_microphone_is_live(&self) -> bool {
        self.of(MICROPHONE)
            .any(|(_, state)| state.get("isLive") == Some(&Value::Bool(true)))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;
    use streamline_core::store::{FieldType, InterfaceSchema};
    use streamline_plugin_api::interfaces;

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    /// The defaults of `selector.spec.ts`.
    fn source(instance: &str) -> NowPlayingSource {
        NowPlayingSource {
            instance: instance.to_owned(),
            is_playing: true,
            send_metadata: true,
            last_started_at: 1_000,
            z_index: 1,
            tags: StreamTags::default(),
        }
    }

    fn winner(sources: &[NowPlayingSource]) -> Option<&str> {
        select_metadata_winner(sources).map(|source| source.instance.as_str())
    }

    #[test]
    fn nothing_wins_when_no_decks_are_playing() {
        assert_eq!(winner(&[]), None);
        let paused = NowPlayingSource {
            is_playing: false,
            ..source("d1")
        };
        assert_eq!(winner(&[paused]), None);
    }

    #[test]
    fn nothing_wins_when_no_deck_has_send_metadata_enabled() {
        let silent = NowPlayingSource {
            send_metadata: false,
            ..source("d1")
        };
        assert_eq!(winner(&[silent]), None);
    }

    #[test]
    fn the_most_recently_started_deck_wins() {
        let newest = NowPlayingSource {
            last_started_at: 2_000,
            ..source("d2")
        };
        assert_eq!(winner(&[source("d1"), newest]), Some("d2"));
    }

    #[test]
    fn a_tie_goes_to_the_lowest_z_index() {
        let started_together = [("d1", 3), ("d2", 1)].map(|(instance, z_index)| NowPlayingSource {
            last_started_at: 5_000,
            z_index,
            ..source(instance)
        });
        assert_eq!(winner(&started_together), Some("d2"));
    }

    #[test]
    fn decks_without_send_metadata_are_ignored() {
        let silent = NowPlayingSource {
            last_started_at: 3_000,
            send_metadata: false,
            ..source("d1")
        };
        assert_eq!(winner(&[silent, source("d2")]), Some("d2"));
    }

    /// Decks in a store, and the title that is picked of them.
    struct Studio {
        store: Store,
        titles: watch::Receiver<StreamTags>,
        following: JoinHandle<()>,
    }

    impl Studio {
        /// A window with a higher letter is further to the back.
        fn new() -> Self {
            let store = Store::new(1);
            store.register_interface(NOW_PLAYING_SOURCE, interfaces::now_playing_source());
            store.register_interface(
                MICROPHONE,
                InterfaceSchema::new().field("isLive", FieldType::Bool),
            );
            let z_index_of = |window_id: &str| -i32::from(window_id.as_bytes()[0]);
            let (titles, following) = follow_with(&store, z_index_of, &Handle::current());
            Self {
                store,
                titles,
                following,
            }
        }

        fn publish(&self, instance: &str, interface: &str, changes: Value) {
            let Value::Object(changes) = changes else {
                panic!("not an object: {changes}");
            };
            self.store.publish(instance, interface, changes).unwrap();
        }

        fn play(&self, deck: &str, title: &str, last_started_at: u64) {
            self.publish(
                deck,
                NOW_PLAYING_SOURCE,
                json!({
                    "nowPlaying": {"title": title, "artist": "The Artist", "album": null},
                    "isPlaying": true,
                    "lastStartedAt": last_started_at,
                    "sendMetadata": true,
                }),
            );
        }

        fn pause(&self, deck: &str) {
            self.publish(deck, NOW_PLAYING_SOURCE, json!({"isPlaying": false}));
        }

        fn microphone(&self, is_live: bool) {
            self.publish("microphone", MICROPHONE, json!({"isLive": is_live}));
        }

        /// The next title that is another one than before.
        async fn next_title(&mut self) -> Option<String> {
            let changed = tokio::time::timeout(WAIT, self.titles.changed()).await;
            changed.expect("the title stays the same").unwrap();
            self.titles.borrow_and_update().title.clone()
        }

        /// Whether nothing changed once the changes so far are in.
        async fn keeps_its_title(&self) -> bool {
            tokio::time::sleep(Duration::from_millis(50)).await;
            !self.titles.has_changed().unwrap()
        }
    }

    #[tokio::test]
    async fn the_title_is_that_of_the_deck_that_started_last() {
        let mut studio = Studio::new();
        assert!(studio.keeps_its_title().await);

        studio.play("a", "First", 1_000);
        assert_eq!(studio.next_title().await.as_deref(), Some("First"));
        assert_eq!(studio.titles.borrow().artist.as_deref(), Some("The Artist"));

        studio.play("b", "Second", 2_000);
        assert_eq!(studio.next_title().await.as_deref(), Some("Second"));

        studio.pause("b");
        assert_eq!(studio.next_title().await.as_deref(), Some("First"));

        studio.store.remove("a", NOW_PLAYING_SOURCE);
        assert_eq!(studio.next_title().await, None);
    }

    #[tokio::test]
    async fn of_two_decks_that_start_together_the_one_with_the_lowest_z_index_wins() {
        let mut studio = Studio::new();

        studio.play("a", "In front", 1_000);
        studio.play("b", "At the back", 1_000);

        assert_eq!(studio.next_title().await.as_deref(), Some("At the back"));
    }

    #[tokio::test]
    async fn a_change_that_leaves_the_title_as_it_is_wakes_nobody() {
        let mut studio = Studio::new();
        studio.play("a", "First", 1_000);
        studio.next_title().await;

        studio.play("a", "First", 2_000);
        studio.pause("b");

        assert!(studio.keeps_its_title().await);
    }

    #[tokio::test]
    async fn the_title_stays_while_a_microphone_is_live() {
        let mut studio = Studio::new();
        studio.play("a", "First", 1_000);
        studio.next_title().await;

        studio.microphone(true);
        studio.play("b", "Second", 2_000);
        studio.pause("a");
        assert!(studio.keeps_its_title().await);

        studio.microphone(false);
        assert_eq!(studio.next_title().await.as_deref(), Some("Second"));
    }

    #[tokio::test]
    async fn a_module_that_shows_something_else_than_a_title_does_no_harm() {
        let mut studio = Studio::new();
        for now_playing in [
            json!("Just a text"),
            json!({"title": 7, "artist": ["The Artist"]}),
            json!({"title": null}),
            json!([]),
        ] {
            studio.play("a", "First", 1_000);
            assert_eq!(studio.next_title().await.as_deref(), Some("First"));

            studio.publish(
                "plugin",
                NOW_PLAYING_SOURCE,
                json!({
                    "nowPlaying": now_playing,
                    "isPlaying": true,
                    "lastStartedAt": 2_000.5,
                    "sendMetadata": true,
                }),
            );
            assert_eq!(studio.next_title().await, None, "{now_playing}");

            studio.pause("plugin");
        }
    }

    /// The store gives a reader that fell behind a snapshot in the place of the changes.
    #[tokio::test]
    async fn more_changes_than_the_queue_takes_end_at_the_last_title() {
        let mut studio = Studio::new();
        for number in 0..=QUEUE_CAPACITY as u64 {
            studio.play("a", &format!("Title {number}"), number);
        }

        let last = format!("Title {QUEUE_CAPACITY}");
        assert_eq!(studio.next_title().await, Some(last));
    }

    #[tokio::test]
    async fn the_titles_end_with_the_task() {
        let mut studio = Studio::new();

        studio.following.abort();

        let ended = tokio::time::timeout(WAIT, studio.titles.changed()).await;
        assert!(ended.unwrap().is_err());
    }
}
