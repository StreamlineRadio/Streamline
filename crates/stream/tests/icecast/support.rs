use std::f32::consts::TAU;
use std::sync::mpsc;
use std::time::Duration;

use secrecy::SecretString;
use streamline_encode::{
    BitrateMode, ByteReader, Encoder, INPUT_SAMPLE_RATE, Mp3Codec, PcmFormat, StreamTags,
};
use streamline_stream::IcecastConfig;

pub const PASSWORD: &str = "s3cret-pass-1234";

pub fn icecast_config(port: u16, mount: &str, password: &str) -> IcecastConfig {
    IcecastConfig {
        host: "127.0.0.1".to_owned(),
        port,
        mount: mount.to_owned(),
        username: "source".to_owned(),
        password: SecretString::from(password),
        content_type: "audio/mpeg".to_owned(),
        stream_name: None,
        description: None,
        genre: None,
        url: None,
        public_listing: false,
        tls: false,
        bitrate_kbps: 128,
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
        #[cfg(debug_assertions)]
        connect_address: None,
    }
}

pub fn title(text: &str) -> StreamTags {
    StreamTags {
        title: Some(text.to_owned()),
        artist: None,
    }
}

/// MP3 that an encoder already made, waiting in its byte ring.
pub struct Mp3Source {
    pub reader: ByteReader,
    /// Everything the encoder wrote, in bytes.
    pub bytes: u64,
}

/// Encodes one second of a tone and stops the encoder, so every byte is in the ring.
pub fn mp3_source() -> Mp3Source {
    let format = PcmFormat {
        sample_rate: INPUT_SAMPLE_RATE,
        channels: 2,
    };
    let codec = Mp3Codec::new(128, BitrateMode::Constant, format).unwrap();
    let (sender, receiver) = mpsc::channel();
    let (encoder, mut writer, reader) = Encoder::start(Box::new(codec), move |status| {
        let _ = sender.send(status);
    })
    .unwrap();
    let tone: Vec<f32> = (0..INPUT_SAMPLE_RATE)
        .flat_map(|frame| {
            let sample = 0.25 * (TAU * 440.0 * frame as f32 / INPUT_SAMPLE_RATE as f32).sin();
            [sample, sample]
        })
        .collect();
    writer.push(&tone);
    drop(encoder);
    let bytes = receiver.try_iter().last().unwrap().bytes;
    Mp3Source { reader, bytes }
}

/// Waits up to 15 seconds for `condition`.
pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
    let wait = async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}
