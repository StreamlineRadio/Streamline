//! Meters on the master output. The fan-out thread publishes the per-channel sample peak as a
//! live field of the store, which reaches the webview over the latest-value Channel.

use std::sync::Arc;

use serde_json::{Map, json};
use streamline_core::store::{FieldType, InterfaceSchema, Store};

use crate::{Block, CHANNELS};

pub const METERS_INTERFACE: &str = "streamline:meters@1";
const MASTER: &str = "master";

fn schema() -> InterfaceSchema {
    InterfaceSchema::new().live_field("peak", FieldType::Json)
}

/// The largest absolute sample of each channel.
fn peak(blocks: &[Block]) -> [f32; CHANNELS] {
    let mut peak = [0.0_f32; CHANNELS];
    for block in blocks {
        for (channel_peak, channel) in peak.iter_mut().zip(block) {
            for sample in channel {
                *channel_peak = channel_peak.max(sample.abs());
            }
        }
    }
    peak
}

/// A consumer for `FanOut::start`. Registers the interface, and publishes `peak` as
/// `[left, right]` on the `master` instance whenever it changes. A frame without blocks counts
/// as silence.
pub fn master_peak_publisher(store: Arc<Store>) -> impl FnMut(&[Block]) + Send + 'static {
    store.register_interface(METERS_INTERFACE, schema());
    let mut published = None;
    move |blocks| {
        let current = peak(blocks);
        if published == Some(current) {
            return;
        }
        published = Some(current);
        let mut changes = Map::new();
        changes.insert("peak".into(), json!(current));
        store
            .publish(MASTER, METERS_INTERFACE, changes)
            .expect("the peak field matches the meters interface");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SILENCE;
    use crate::test_nodes::filled;
    use serde_json::json;
    use std::time::Duration;
    use streamline_core::store::{LiveValue, QUEUE_CAPACITY, Subscription};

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
    fn silence_is_published_once_so_the_meter_exists_and_falls_back_to_zero() {
        let store = Arc::new(Store::new(1));
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut publish = master_peak_publisher(store);

        publish(&[]);
        assert_eq!(
            live_values(&subscription),
            Some(vec![master_peak(json!([0.0, 0.0]))])
        );

        publish(&[block_with_peaks(0.5, 0.5)]);
        assert!(live_values(&subscription).is_some());
        publish(&[]);
        assert_eq!(
            live_values(&subscription),
            Some(vec![master_peak(json!([0.0, 0.0]))])
        );
    }
}
