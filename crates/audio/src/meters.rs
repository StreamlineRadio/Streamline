//! Meters on the master output. The fan-out thread publishes the per-channel sample peak as a
//! live field of the store, which reaches the webview over the latest-value Channel.

use std::sync::Arc;

use serde_json::{Map, json};
use streamline_core::store::{FieldType, InterfaceSchema, Store};

use crate::{Block, CHANNELS};

pub const METERS_INTERFACE: &str = "streamline:meters@1";
const MASTER: &str = "master";

/// Frames without a block before the meter falls to zero: about 300 ms. A device callback
/// longer than one frame leaves frames without blocks in the middle of playback.
const IDLE_FRAMES_BEFORE_SILENCE: u32 = 9;

fn schema() -> InterfaceSchema {
    InterfaceSchema::new().live_field("peak", FieldType::Json)
}

/// The largest absolute sample of each channel. An infinite sample counts as `f32::MAX`, since
/// JSON has no infinity.
fn peak(blocks: &[Block]) -> [f32; CHANNELS] {
    let mut peak = [0.0_f32; CHANNELS];
    for block in blocks {
        for (channel_peak, channel) in peak.iter_mut().zip(block) {
            for sample in channel {
                *channel_peak = channel_peak.max(sample.abs());
            }
        }
    }
    peak.map(|channel_peak| channel_peak.min(f32::MAX))
}

/// A consumer for `FanOut::start`. Registers the interface, and publishes `peak` as
/// `[left, right]` on the `master` instance whenever it changes. Frames without blocks hold the
/// last peak, until enough of them in a row say the engine is idle.
pub fn master_peak_publisher(store: Arc<Store>) -> impl FnMut(&[Block]) + Send + 'static {
    store.register_interface(METERS_INTERFACE, schema());
    let mut published = None;
    let mut idle_frames = 0;
    move |blocks| {
        let current = if blocks.is_empty() {
            idle_frames += 1;
            if idle_frames < IDLE_FRAMES_BEFORE_SILENCE {
                return;
            }
            [0.0; CHANNELS]
        } else {
            idle_frames = 0;
            peak(blocks)
        };
        if published == Some(current) {
            return;
        }
        published = Some(current);
        let mut changes = Map::new();
        changes.insert("peak".into(), json!(current));
        if let Err(err) = store.publish(MASTER, METERS_INTERFACE, changes) {
            tracing::error!(?err, "the master peak was not published");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SILENCE;
    use crate::test_nodes::filled;
    use serde_json::json;
    use std::time::Duration;
    use streamline_core::store::{InterfaceSchema, LiveValue, QUEUE_CAPACITY, Subscription};

    fn block_with_peaks(left: f32, right: f32) -> Block {
        let mut block = SILENCE;
        block[0][10] = left;
        block[1][200] = right;
        block
    }

    fn live_values(subscription: &Subscription) -> Option<Vec<LiveValue>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_millis(300), subscription.live_values())
                    .await
                    .ok()
            })
    }

    fn master_peak(value: serde_json::Value) -> LiveValue {
        LiveValue {
            instance: "master".into(),
            interface: METERS_INTERFACE.into(),
            field: "peak".into(),
            value,
        }
    }

    #[test]
    fn the_peak_is_the_largest_absolute_sample_of_each_channel() {
        let blocks = [
            block_with_peaks(0.5, -0.25),
            block_with_peaks(-0.75, 0.125),
            filled(0.0),
        ];

        assert_eq!(peak(&blocks), [0.75, 0.25]);
    }

    #[test]
    fn nothing_to_measure_is_silence() {
        assert_eq!(peak(&[]), [0.0, 0.0]);
    }

    #[test]
    fn the_publisher_sends_the_master_peak_as_a_live_value() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = master_peak_publisher(store);

        publish(&[block_with_peaks(0.5, -0.25)]);

        assert_eq!(
            live_values(&subscription),
            Some(vec![master_peak(json!([0.5, 0.25]))])
        );
    }

    #[test]
    fn a_peak_that_did_not_change_is_not_published_again() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = master_peak_publisher(store);

        publish(&[block_with_peaks(0.5, 0.5)]);
        assert!(live_values(&subscription).is_some());
        publish(&[block_with_peaks(0.5, 0.5)]);
        assert_eq!(live_values(&subscription), None);

        publish(&[block_with_peaks(0.5, 0.25)]);
        assert_eq!(
            live_values(&subscription),
            Some(vec![master_peak(json!([0.5, 0.25]))])
        );
    }

    #[test]
    fn silence_is_published_once_after_the_idle_frames_so_the_meter_exists() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = master_peak_publisher(store);

        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }
        assert_eq!(live_values(&subscription), None);

        publish(&[]);
        assert_eq!(
            live_values(&subscription),
            Some(vec![master_peak(json!([0.0, 0.0]))])
        );
        publish(&[]);
        assert_eq!(live_values(&subscription), None);
    }

    #[test]
    fn frames_without_blocks_hold_the_last_peak_until_the_idle_frames_pass() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = master_peak_publisher(store);
        publish(&[block_with_peaks(0.5, 0.5)]);
        assert!(live_values(&subscription).is_some());

        // A device callback longer than one frame leaves frames without blocks.
        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }
        assert_eq!(live_values(&subscription), None);

        publish(&[]);
        assert_eq!(
            live_values(&subscription),
            Some(vec![master_peak(json!([0.0, 0.0]))])
        );
    }

    #[test]
    fn a_block_restarts_the_idle_count() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = master_peak_publisher(store);
        publish(&[block_with_peaks(0.5, 0.5)]);
        assert!(live_values(&subscription).is_some());

        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }
        publish(&[block_with_peaks(0.5, 0.5)]);
        for _ in 1..IDLE_FRAMES_BEFORE_SILENCE {
            publish(&[]);
        }

        assert_eq!(live_values(&subscription), None);
    }

    #[test]
    fn an_infinite_sample_gives_a_finite_peak() {
        let peak = peak(&[block_with_peaks(f32::INFINITY, f32::NAN)]);

        assert_eq!(peak, [f32::MAX, 0.0]);
    }

    #[test]
    fn a_rejected_publish_does_not_end_the_thread() {
        let store = Arc::new(Store::new(1));
        let mut publish = master_peak_publisher(Arc::clone(&store));
        store.register_interface(METERS_INTERFACE, InterfaceSchema::new());

        publish(&[block_with_peaks(0.5, 0.5)]);
        publish(&[block_with_peaks(0.25, 0.25)]);
    }
}
