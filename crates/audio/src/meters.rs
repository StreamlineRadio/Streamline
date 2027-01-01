//! Meters v1. The fan-out thread keeps the last 300 ms of the block levels of the output node
//! and of every metered node, and publishes the per-channel peak and true RMS of that window as
//! live fields of the store, which reach the webview at most 30 times a second. A deck shows those
//! of its player as its `level` too, and so do a microphone and the master.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, json};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_plugin_api::interfaces::{self, MASTER, MASTER_INSTANCE, MICROPHONE};

use crate::levels::{BlockLevel, LevelEntry, MASTER_NODE};
use crate::playhead::DECK_INTERFACE;
use crate::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE};

pub const METERS_INTERFACE: &str = "streamline:meters@1";

/// Blocks in 300 ms: 56, or 299 ms.
const WINDOW_BLOCKS: usize = SAMPLE_RATE as usize * 3 / 10 / BLOCK_FRAMES;

/// Frames without an entry before a meter falls to zero, and a node's meter leaves the store:
/// about 300 ms. A device callback longer than one frame leaves frames without entries in the
/// middle of playback.
const IDLE_FRAMES_BEFORE_SILENCE: u32 = 9;

fn schema() -> InterfaceSchema {
    InterfaceSchema::new()
        .live_field("peak", FieldType::Json)
        .live_field("rms", FieldType::Json)
}

/// The meter of one node over its last `WINDOW_BLOCKS` blocks.
struct Window {
    blocks: [BlockLevel; WINDOW_BLOCKS],
    oldest: usize,
}

/// What a meter shows: linear values per channel, `[left, right]`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Frame {
    peak: [f32; CHANNELS],
    rms_level: [f32; CHANNELS],
}

impl Window {
    fn new() -> Self {
        Self {
            blocks: [BlockLevel::default(); WINDOW_BLOCKS],
            oldest: 0,
        }
    }

    fn push(&mut self, level: BlockLevel) {
        self.blocks[self.oldest] = level;
        self.oldest = (self.oldest + 1) % WINDOW_BLOCKS;
    }

    fn clear(&mut self) {
        self.blocks = [BlockLevel::default(); WINDOW_BLOCKS];
    }

    /// The largest sample, and the true RMS, of each channel over the whole window. A window
    /// that has not filled yet counts the time before its first block as silence. An infinite
    /// sample gives `f32::MAX`, since JSON has no infinity.
    fn frame(&self) -> Frame {
        let mut peak = [0.0_f32; CHANNELS];
        let mut sum_squares = [0.0_f64; CHANNELS];
        for block in &self.blocks {
            for (channel, channel_peak) in peak.iter_mut().enumerate() {
                *channel_peak = channel_peak.max(block.peak[channel]);
                sum_squares[channel] += f64::from(block.sum_squares[channel]);
            }
        }
        let samples = (WINDOW_BLOCKS * BLOCK_FRAMES) as f64;
        Frame {
            peak: peak.map(|channel_peak| channel_peak.min(f32::MAX)),
            rms_level: sum_squares
                .map(|channel_sum| ((channel_sum / samples).sqrt() as f32).min(f32::MAX)),
        }
    }
}

struct Meter {
    window: Window,
    idle_frames: u32,
    published: Option<Frame>,
}

impl Meter {
    fn new() -> Self {
        Self {
            window: Window::new(),
            idle_frames: 0,
            published: None,
        }
    }

    fn push(&mut self, level: BlockLevel) {
        self.window.push(level);
        self.idle_frames = 0;
    }

    fn is_idle(&self) -> bool {
        self.idle_frames == IDLE_FRAMES_BEFORE_SILENCE
    }

    /// What the meter shows from now on, when that changed.
    fn changed(&mut self) -> Option<Frame> {
        if self.is_idle() {
            self.window.clear();
        }
        let frame = self.window.frame();
        (self.published.replace(frame) != Some(frame)).then_some(frame)
    }

    /// Counts a frame of the fan-out, before the entries in it.
    fn next_frame(&mut self) {
        self.idle_frames = (self.idle_frames + 1).min(IDLE_FRAMES_BEFORE_SILENCE);
    }
}

/// The instance of `METERS_INTERFACE` that holds the meter of `node`: its stable id, or
/// `MASTER_NODE` for the graph's output node.
pub fn meter_instance(node: u32) -> String {
    if node == MASTER_NODE {
        "master".into()
    } else {
        format!("node-{node}")
    }
}

/// A consumer for `FanOut::start`. Registers the interface, and publishes `peak` and `rms` as
/// `[left, right]` whenever they change: on the `master` instance for the graph's output node,
/// and on `node-<stable id>` for the nodes added with `GraphBuilder::add_metered`. Frames
/// without entries hold the last values, until enough of them in a row say the engine is idle.
/// A meter then falls to zero, and unless it is the master's it leaves the store: a node that
/// left the graph sends no entries. A node still in the graph leaves the same way when it sends
/// none for that long, in a pause or a stall of the engine, and its meter comes back with its
/// next entries.
pub fn meter_publisher(store: Arc<Store>) -> impl FnMut(&[LevelEntry]) + Send + 'static {
    store.register_interface(METERS_INTERFACE, schema());
    let mut meters = HashMap::from([(MASTER_NODE, Meter::new())]);
    move |entries| {
        for meter in meters.values_mut() {
            meter.next_frame();
        }
        for entry in entries {
            let meter = meters.entry(entry.node).or_insert_with(Meter::new);
            meter.push(entry.level);
        }
        meters.retain(|&node, meter| {
            let gone = node != MASTER_NODE && meter.is_idle();
            if gone {
                store.remove(&meter_instance(node), METERS_INTERFACE);
            }
            !gone
        });
        for (&node, meter) in &mut meters {
            let Some(frame) = meter.changed() else {
                continue;
            };
            let mut changes = Map::new();
            changes.insert("peak".into(), json!(frame.peak));
            changes.insert("rms".into(), json!(frame.rms_level));
            if let Err(err) = store.publish(&meter_instance(node), METERS_INTERFACE, changes) {
                tracing::error!(?err, node, "a meter was not published");
            }
        }
    }
}

/// A consumer for `FanOut::start`, for the player `node` of the deck `instance`. Publishes what its
/// meter shows as the live field `level`, on `DECK_INTERFACE`, from the first sound on. Modules can
/// read a deck, and not the meters of the app.
pub fn deck_level_publisher(
    store: Arc<Store>,
    instance: impl Into<String>,
    node: u32,
) -> impl FnMut(&[LevelEntry]) + Send + 'static {
    level_publisher(store, DECK_INTERFACE, instance.into(), node)
}

/// The same for the node of the microphone `instance`, on `MICROPHONE`.
pub fn microphone_level_publisher(
    store: Arc<Store>,
    instance: impl Into<String>,
    node: u32,
) -> impl FnMut(&[LevelEntry]) + Send + 'static {
    level_publisher(store, MICROPHONE, instance.into(), node)
}

/// The same for the output node, as the one instance of `MASTER`. That is there from the start, and
/// is silent then.
pub fn master_level_publisher(store: Arc<Store>) -> impl FnMut(&[LevelEntry]) + Send + 'static {
    store.register_interface(MASTER, interfaces::master());
    publish_level(&store, MASTER, MASTER_INSTANCE, Frame::default());
    level_publisher(store, MASTER, MASTER_INSTANCE.to_owned(), MASTER_NODE)
}

fn level_publisher(
    store: Arc<Store>,
    interface: &'static str,
    instance: String,
    node: u32,
) -> impl FnMut(&[LevelEntry]) + Send + 'static {
    let mut meter = Meter {
        published: Some(Frame::default()),
        ..Meter::new()
    };
    move |entries| {
        meter.next_frame();
        for entry in entries.iter().filter(|entry| entry.node == node) {
            meter.push(entry.level);
        }
        if let Some(frame) = meter.changed() {
            publish_level(&store, interface, &instance, frame);
        }
    }
}

fn publish_level(store: &Store, interface: &str, instance: &str, frame: Frame) {
    let level = json!({"peak": frame.peak, "rms": frame.rms_level});
    let changes = Map::from_iter([("level".to_owned(), level)]);
    if let Err(err) = store.publish(instance, interface, changes) {
        tracing::error!(?err, interface, instance, "a level was not published");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Block, SILENCE};
    use std::time::{Duration, Instant};
    use streamline_core::store::{
        LIVE_INTERVAL, LiveValue, QUEUE_CAPACITY, StoreMessage, Subscription,
    };

    const EPSILON: f64 = 1e-6;

    fn constant(left: f32, right: f32) -> Block {
        [[left; BLOCK_FRAMES], [right; BLOCK_FRAMES]]
    }

    fn level(left: f32, right: f32) -> BlockLevel {
        BlockLevel::of(&constant(left, right))
    }

    fn entry(node: u32, left: f32, right: f32) -> LevelEntry {
        LevelEntry {
            node,
            level: level(left, right),
        }
    }

    /// Four cycles of a sine in the left channel, a square wave in the right.
    fn sine_and_square() -> BlockLevel {
        let mut block = SILENCE;
        for (frame, sample) in block[0].iter_mut().enumerate() {
            *sample = (std::f32::consts::TAU * 4.0 * frame as f32 / BLOCK_FRAMES as f32).sin();
        }
        for (frame, sample) in block[1].iter_mut().enumerate() {
            *sample = if frame % 2 == 0 { 0.5 } else { -0.5 };
        }
        BlockLevel::of(&block)
    }

    fn filled_window(level: BlockLevel) -> Window {
        let mut window = Window::new();
        for _ in 0..WINDOW_BLOCKS {
            window.push(level);
        }
        window
    }

    fn assert_close(actual: [f32; CHANNELS], expected: [f64; CHANNELS]) {
        for (actual, expected) in actual.iter().zip(expected) {
            assert!(
                (f64::from(*actual) - expected).abs() < EPSILON,
                "{actual:?} is not {expected:?}"
            );
        }
    }

    #[test]
    fn the_window_covers_300_ms() {
        assert_eq!(WINDOW_BLOCKS, 56);
    }

    #[test]
    fn a_steady_signal_shows_its_level_on_each_channel() {
        let frame = filled_window(level(0.5, 0.25)).frame();

        assert_close(frame.peak, [0.5, 0.25]);
        assert_close(frame.rms_level, [0.5, 0.25]);
    }

    #[test]
    fn the_rms_is_true_rms_and_the_peak_is_the_largest_sample() {
        let frame = filled_window(sine_and_square()).frame();

        assert_close(frame.peak, [1.0, 0.5]);
        assert_close(frame.rms_level, [std::f64::consts::FRAC_1_SQRT_2, 0.5]);
    }

    #[test]
    fn the_rms_is_the_mean_square_over_the_whole_window() {
        let mut window = Window::new();
        window.push(level(1.0, 0.0));
        for _ in 1..WINDOW_BLOCKS {
            window.push(level(0.0, 0.0));
        }

        let frame = window.frame();

        assert_close(frame.rms_level, [(1.0 / WINDOW_BLOCKS as f64).sqrt(), 0.0]);
        assert_close(frame.peak, [1.0, 0.0]);
    }

    #[test]
    fn a_fresh_window_counts_the_time_before_its_first_block_as_silence() {
        let mut window = Window::new();
        window.push(level(1.0, 1.0));

        assert_close(
            window.frame().rms_level,
            [(1.0 / WINDOW_BLOCKS as f64).sqrt(); 2],
        );
    }

    #[test]
    fn a_block_leaves_the_window_after_300_ms() {
        let mut window = Window::new();
        window.push(level(1.0, 1.0));
        for _ in 1..WINDOW_BLOCKS {
            window.push(level(0.0, 0.0));
        }
        assert_close(window.frame().peak, [1.0, 1.0]);

        window.push(level(0.0, 0.0));

        let frame = window.frame();
        assert_eq!(frame.peak, [0.0, 0.0]);
        assert_eq!(frame.rms_level, [0.0, 0.0]);
    }

    #[test]
    fn clearing_the_window_silences_it() {
        let mut window = filled_window(level(0.5, 0.5));

        window.clear();

        assert_eq!(window.frame().peak, [0.0, 0.0]);
        assert_eq!(window.frame().rms_level, [0.0, 0.0]);
    }

    #[test]
    fn an_infinite_sample_gives_a_finite_frame() {
        let mut window = Window::new();
        window.push(BlockLevel {
            peak: [f32::INFINITY, 0.0],
            sum_squares: [f32::INFINITY, 0.0],
        });

        let frame = window.frame();

        assert_eq!(frame.peak, [f32::MAX, 0.0]);
        assert_eq!(frame.rms_level, [f32::MAX, 0.0]);
    }

    fn live_values(subscription: &Subscription) -> Option<Vec<LiveValue>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                let live_from = Instant::now() + LIVE_INTERVAL;
                let next = async {
                    loop {
                        let live = subscription.next(live_from).await.live;
                        if !live.is_empty() {
                            return live;
                        }
                    }
                };
                tokio::time::timeout(Duration::from_millis(300), next)
                    .await
                    .ok()
            })
    }

    /// The `[left, right]` of a field of an instance, if the values hold it.
    fn reading(values: &[LiveValue], instance: &str, field: &str) -> Option<[f64; 2]> {
        let live = values
            .iter()
            .find(|live| live.instance == instance && live.field == field)?;
        assert_eq!(live.interface, METERS_INTERFACE);
        let numbers = live.value.as_array().unwrap();
        Some([numbers[0].as_f64().unwrap(), numbers[1].as_f64().unwrap()])
    }

    fn assert_reading(values: &[LiveValue], instance: &str, field: &str, expected: [f64; 2]) {
        let actual = reading(values, instance, field)
            .unwrap_or_else(|| panic!("no {field} for {instance} in {values:?}"));
        for (actual, expected) in actual.iter().zip(expected) {
            assert!(
                (actual - expected).abs() < EPSILON,
                "{field} of {instance} is {actual:?}, not {expected:?}"
            );
        }
    }

    fn full_window_of(node: u32, left: f32, right: f32) -> Vec<LevelEntry> {
        vec![entry(node, left, right); WINDOW_BLOCKS]
    }

    #[test]
    fn the_publisher_sends_the_master_peak_and_rms_as_live_values() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);

        publish(&full_window_of(MASTER_NODE, 0.5, 0.25));

        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "master", "peak", [0.5, 0.25]);
        assert_reading(&values, "master", "rms", [0.5, 0.25]);
    }

    #[test]
    fn every_node_has_a_meter_named_after_its_stable_id() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);

        let mut entries = full_window_of(3, 0.25, 0.125);
        entries.extend(full_window_of(MASTER_NODE, 0.5, 0.5));
        publish(&entries);

        let values = live_values(&subscription).unwrap();
        assert_reading(&values, &meter_instance(3), "peak", [0.25, 0.125]);
        assert_reading(&values, &meter_instance(3), "rms", [0.25, 0.125]);
        assert_reading(&values, &meter_instance(MASTER_NODE), "peak", [0.5, 0.5]);
    }

    #[test]
    fn a_deck_shows_the_level_of_its_own_player_until_that_falls_silent() {
        let store = Arc::new(Store::new(1));
        store.register_interface(DECK_INTERFACE, streamline_plugin_api::interfaces::deck());
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = deck_level_publisher(store, "deck-a", 3);
        let levels = |subscription: &Subscription| -> Vec<serde_json::Value> {
            live_values(subscription)
                .unwrap_or_default()
                .into_iter()
                .map(|live| {
                    assert_eq!((&*live.instance, &*live.field), ("deck-a", "level"));
                    live.value
                })
                .collect()
        };

        publish(&full_window_of(3, 0.0, 0.0));
        assert!(levels(&subscription).is_empty());

        let mut entries = full_window_of(3, 0.5, 0.25);
        entries.extend(full_window_of(4, 1.0, 1.0));
        entries.extend(full_window_of(MASTER_NODE, 1.0, 1.0));
        publish(&entries);
        assert_eq!(
            levels(&subscription),
            [json!({"peak": [0.5, 0.25], "rms": [0.5, 0.25]})]
        );

        for _ in 0..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[entry(4, 1.0, 1.0)]);
        }
        assert_eq!(
            levels(&subscription),
            [json!({"peak": [0.0, 0.0], "rms": [0.0, 0.0]})]
        );
    }

    #[test]
    fn the_master_shows_its_level_from_the_start() {
        let store = Arc::new(Store::new(1));
        let mut publish = master_level_publisher(Arc::clone(&store));
        assert_eq!(
            store.list(|_, _| true),
            [("master".to_owned(), MASTER.to_owned())]
        );
        let subscription = store.subscribe(QUEUE_CAPACITY);

        let mut entries = full_window_of(MASTER_NODE, 0.5, 0.25);
        entries.extend(full_window_of(3, 1.0, 1.0));
        publish(&entries);

        let values = live_values(&subscription).unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!(values[0].interface, MASTER);
        assert_eq!(
            values[0].value,
            json!({"peak": [0.5, 0.25], "rms": [0.5, 0.25]})
        );
    }

    #[test]
    fn the_instance_of_a_meter_is_node_and_its_stable_id_or_master() {
        assert_eq!(meter_instance(3), "node-3");
        assert_eq!(meter_instance(MASTER_NODE), "master");
    }

    #[test]
    fn a_meter_follows_its_node_when_the_node_set_changes() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);
        publish(&full_window_of(3, 0.5, 0.5));
        assert!(live_values(&subscription).is_some());

        let mut entries = full_window_of(4, 0.25, 0.25);
        entries.extend(full_window_of(3, 0.125, 0.125));
        publish(&entries);

        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "node-4", "peak", [0.25, 0.25]);
        assert_reading(&values, "node-3", "peak", [0.125, 0.125]);
    }

    #[test]
    fn a_peak_that_arrived_in_an_earlier_frame_is_still_shown() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);

        publish(&[entry(MASTER_NODE, 1.0, 0.0)]);
        for _ in 0..3 {
            publish(&[entry(MASTER_NODE, 0.0, 0.0); 6]);
        }

        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "master", "peak", [1.0, 0.0]);
    }

    #[test]
    fn a_frame_that_did_not_change_is_not_published_again() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);

        publish(&full_window_of(MASTER_NODE, 0.5, 0.5));
        assert!(live_values(&subscription).is_some());
        publish(&[entry(MASTER_NODE, 0.5, 0.5)]);
        assert_eq!(live_values(&subscription), None);

        publish(&[entry(MASTER_NODE, 0.5, 0.25)]);
        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "master", "peak", [0.5, 0.5]);
        assert!(reading(&values, "master", "rms").unwrap()[1] < 0.5);
    }

    #[test]
    fn the_master_meter_reads_zero_from_the_first_frame_of_an_idle_engine() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);

        publish(&[]);
        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "master", "peak", [0.0, 0.0]);
        assert_reading(&values, "master", "rms", [0.0, 0.0]);
        publish(&[]);
        assert_eq!(live_values(&subscription), None);
    }

    #[test]
    fn frames_without_entries_hold_the_last_values_until_the_idle_frames_pass() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);
        publish(&full_window_of(MASTER_NODE, 0.5, 0.5));
        assert!(live_values(&subscription).is_some());

        // A device callback longer than one frame leaves frames without entries.
        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }
        assert_eq!(live_values(&subscription), None);

        publish(&[]);
        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "master", "peak", [0.0, 0.0]);
        assert_reading(&values, "master", "rms", [0.0, 0.0]);
    }

    #[test]
    fn an_entry_restarts_the_idle_count() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);
        publish(&full_window_of(MASTER_NODE, 0.5, 0.5));
        assert!(live_values(&subscription).is_some());

        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }
        publish(&full_window_of(MASTER_NODE, 0.5, 0.5));
        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }

        assert_eq!(live_values(&subscription), None);
    }

    fn messages(subscription: &Subscription) -> Vec<StoreMessage> {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_millis(300), subscription.messages())
                    .await
                    .unwrap_or_default()
            })
    }

    fn removed_instances(messages: &[StoreMessage]) -> Vec<&str> {
        messages
            .iter()
            .filter_map(|message| match message {
                StoreMessage::Removed { instance, .. } => Some(instance.as_str()),
                _ => None,
            })
            .collect()
    }

    fn snapshot_instances(store: &Store) -> Vec<String> {
        match messages(&store.subscribe(QUEUE_CAPACITY))
            .into_iter()
            .next()
        {
            Some(StoreMessage::Snapshot { entries, .. }) => {
                entries.into_iter().map(|entry| entry.instance).collect()
            }
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    fn master_plays_for(publish: &mut impl FnMut(&[LevelEntry]), frames: u32) {
        for _ in 0..frames {
            publish(&full_window_of(MASTER_NODE, 0.5, 0.5));
        }
    }

    #[test]
    fn a_node_without_entries_is_removed_from_the_store_once_its_window_is_empty() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(Arc::clone(&store));
        let mut entries = full_window_of(3, 0.5, 0.5);
        entries.extend(full_window_of(MASTER_NODE, 0.5, 0.5));
        publish(&entries);
        assert!(removed_instances(&messages(&subscription)).is_empty());

        master_plays_for(&mut publish, IDLE_FRAMES_BEFORE_SILENCE - 1);
        assert!(removed_instances(&messages(&subscription)).is_empty());
        assert!(snapshot_instances(&store).contains(&"node-3".to_owned()));

        master_plays_for(&mut publish, 1);
        assert_eq!(removed_instances(&messages(&subscription)), ["node-3"]);
        assert_eq!(snapshot_instances(&store), ["master"]);
        let values = live_values(&subscription).unwrap_or_default();
        assert_eq!(reading(&values, "node-3", "peak"), None);
    }

    #[test]
    fn a_removed_node_is_removed_once() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);
        publish(&full_window_of(3, 0.5, 0.5));
        master_plays_for(&mut publish, IDLE_FRAMES_BEFORE_SILENCE);
        assert_eq!(removed_instances(&messages(&subscription)), ["node-3"]);

        master_plays_for(&mut publish, 3 * IDLE_FRAMES_BEFORE_SILENCE);

        assert!(removed_instances(&messages(&subscription)).is_empty());
    }

    #[test]
    fn a_removed_meter_comes_back_with_its_node() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(Arc::clone(&store));
        publish(&full_window_of(3, 0.5, 0.5));
        master_plays_for(&mut publish, IDLE_FRAMES_BEFORE_SILENCE);
        assert_eq!(removed_instances(&messages(&subscription)), ["node-3"]);

        publish(&full_window_of(3, 0.25, 0.25));

        let values = live_values(&subscription).unwrap();
        assert_reading(&values, "node-3", "peak", [0.25, 0.25]);
        assert_eq!(snapshot_instances(&store), ["master", "node-3"]);
    }

    #[test]
    fn a_node_that_returns_before_its_window_empties_keeps_its_meter() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(store);
        publish(&full_window_of(3, 0.5, 0.5));

        master_plays_for(&mut publish, IDLE_FRAMES_BEFORE_SILENCE - 1);
        publish(&full_window_of(3, 0.5, 0.5));
        master_plays_for(&mut publish, IDLE_FRAMES_BEFORE_SILENCE - 1);

        assert!(removed_instances(&messages(&subscription)).is_empty());
    }

    #[test]
    fn the_master_meter_is_never_removed_not_even_in_an_idle_engine() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = meter_publisher(Arc::clone(&store));
        publish(&full_window_of(MASTER_NODE, 0.5, 0.5));

        for _ in 0..3 * IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }

        assert!(removed_instances(&messages(&subscription)).is_empty());
        assert_eq!(snapshot_instances(&store), ["master"]);
    }

    #[test]
    fn a_rejected_publish_does_not_end_the_thread() {
        let store = Arc::new(Store::new(1));
        let mut publish = meter_publisher(Arc::clone(&store));
        store.register_interface(METERS_INTERFACE, InterfaceSchema::new());

        publish(&[entry(MASTER_NODE, 0.5, 0.5)]);
        publish(&[entry(MASTER_NODE, 0.25, 0.25)]);
    }
}
