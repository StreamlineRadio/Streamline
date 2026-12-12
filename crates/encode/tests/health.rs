//! An encoder that loses audio shows it in the next health frame: its status callback records the
//! dropouts, and health reads them.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use streamline_core::health::Health;
use streamline_core::store::Store;
use streamline_encode::{
    ByteReader, Codec, CodecError, Encoder, INPUT_SAMPLE_RATE, PcmFormat, PcmWriter,
};

const SECOND: Duration = Duration::from_secs(1);

/// Writes one byte per input frame, taking `delay` for each call.
struct FakeCodec {
    bitrate_kbps: u32,
    delay: Duration,
}

impl Codec for FakeCodec {
    fn pcm_format(&self) -> PcmFormat {
        PcmFormat {
            sample_rate: INPUT_SAMPLE_RATE,
            channels: 2,
        }
    }

    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        thread::sleep(self.delay);
        out.resize(out.len() + pcm.len() / 2, 0);
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
        Ok(())
    }
}

/// Starts an encoder that reports into health the way the app's encoder does.
fn start(codec: FakeCodec) -> (Health, Encoder, PcmWriter, ByteReader) {
    let health = Health::new(Arc::new(Store::new(1)));
    let counters = health.add_encoder("stream");
    let (encoder, writer, reader) = Encoder::start(Box::new(codec), move |status| {
        counters.record_dropouts(status.dropouts.pcm, status.dropouts.net);
        counters.record_buffering_events(status.buffering_events);
    })
    .unwrap();
    (health, encoder, writer, reader)
}

fn push_seconds(writer: &mut PcmWriter, seconds: usize) {
    let block = vec![0.25_f32; 480 * 2];
    for _ in 0..seconds * INPUT_SAMPLE_RATE as usize / 480 {
        writer.push(&block);
    }
}

#[test]
fn an_induced_net_dropout_shows_in_the_next_health_frame() {
    // 8 kbps gives a 30 s byte ring of 30,000 bytes, and the fake codec writes 48,000 bytes a
    // second. Nothing reads the bytes, like a sink that has stalled.
    let (health, encoder, mut writer, _reader) = start(FakeCodec {
        bitrate_kbps: 8,
        delay: Duration::ZERO,
    });
    assert!(!health.sample(SECOND).warning);
    push_seconds(&mut writer, 2);
    drop(encoder);

    let frame = health.sample(SECOND);

    assert!(frame.encoder_dropouts_net > 0);
    assert!(frame.warning);
}

#[test]
fn an_induced_pcm_dropout_shows_in_the_next_health_frame() {
    // The PCM ring holds 2 s, and the codec takes 20 ms for each 4,096-frame chunk, far slower
    // than 5 s of audio pushed at once.
    let (health, encoder, mut writer, _reader) = start(FakeCodec {
        bitrate_kbps: 128,
        delay: Duration::from_millis(20),
    });
    push_seconds(&mut writer, 5);
    drop(encoder);

    let frame = health.sample(SECOND);

    assert!(frame.encoder_dropouts_pcm > 0);
    assert!(frame.warning);
}

#[test]
fn buffering_events_a_stream_reports_show_in_the_next_health_frame() {
    let (health, encoder, _writer, reader) = start(FakeCodec {
        bitrate_kbps: 128,
        delay: Duration::ZERO,
    });
    reader.record_buffering_event();
    reader.record_buffering_event();
    drop(encoder);

    let frame = health.sample(SECOND);

    assert_eq!(frame.buffering_events, 2);
    assert!(frame.warning);
}
