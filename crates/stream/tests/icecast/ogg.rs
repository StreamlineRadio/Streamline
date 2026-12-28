//! Opus and Ogg Vorbis through the Icecast test server, heard by a listener that joins late.

use std::f32::consts::TAU;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use streamline_encode::{
    Codec, Encoder, INPUT_SAMPLE_RATE, OGG_CONTENT_TYPE, OpusCodec, PcmFormat, PcmWriter,
    StreamTags, VorbisCodec,
};
use streamline_media::{Deck, DeckEvent};
use streamline_stream::{IcecastClient, IcecastConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::local_icecast::{SOURCES, hang_up, mount, source_config, wait_for_mount};

const BITRATE_KBPS: u32 = 320;
const FORMAT: PcmFormat = PcmFormat {
    sample_rate: INPUT_SAMPLE_RATE,
    channels: 2,
};
const TONE_HZ: f32 = 500.0;
/// A tenth of a second.
const BLOCK_FRAMES: usize = 4_800;

fn title(title: &str) -> StreamTags {
    StreamTags {
        title: Some(title.to_owned()),
        artist: None,
    }
}

/// A tone in noise, which takes a codec all of its bits.
struct Program {
    writer: PcmWriter,
    frame: usize,
    seed: u32,
}

impl Program {
    fn play_block(&mut self) {
        let block: Vec<f32> = (0..BLOCK_FRAMES)
            .flat_map(|_| {
                let phase = TAU * TONE_HZ * self.frame as f32 / INPUT_SAMPLE_RATE as f32;
                self.frame += 1;
                self.seed = self
                    .seed
                    .wrapping_mul(1_664_525)
                    .wrapping_add(1_013_904_223);
                let noise = (self.seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
                let sample = 0.5 * phase.sin() + 0.1 * noise;
                [sample, sample]
            })
            .collect();
        self.writer.push(&block);
    }

    /// Plays at `speed` times the normal speed.
    async fn play(&mut self, seconds: usize, speed: u32) {
        let mut ticker = tokio::time::interval(Duration::from_millis(100) / speed);
        for _ in 0..10 * seconds {
            ticker.tick().await;
            self.play_block();
        }
    }
}

struct Listener {
    socket: TcpStream,
    head: String,
}

impl Listener {
    async fn join(port: u16, mount: &str) -> Listener {
        let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!("GET {mount} HTTP/1.0\r\n\r\n");
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            head.push(char::from(socket.read_u8().await.unwrap()));
        }
        Listener { socket, head }
    }

    /// Everything the server sends until the listener leaves.
    async fn listen(mut self, duration: Duration) -> Vec<u8> {
        let mut heard = Vec::new();
        let _ = tokio::time::timeout(duration, async {
            while self.socket.read_buf(&mut heard).await.unwrap() > 0 {}
            panic!("the server hung up after {} bytes", heard.len());
        })
        .await;
        heard
    }
}

struct Page<'a> {
    starts_stream: bool,
    granule: u64,
    bytes: &'a [u8],
}

/// The whole pages in what a listener heard, from the first byte on.
fn pages(mut heard: &[u8]) -> Vec<Page<'_>> {
    let mut pages = Vec::new();
    while heard.len() > 27 {
        assert_eq!(&heard[..5], b"OggS\0", "not a page after {}", pages.len());
        let segments = usize::from(heard[26]);
        let Some(lengths) = heard.get(27..27 + segments) else {
            break;
        };
        let body: usize = lengths.iter().map(|&length| usize::from(length)).sum();
        let Some((page, rest)) = heard.split_at_checked(27 + segments + body) else {
            break;
        };
        pages.push(Page {
            starts_stream: page[5] & 2 != 0,
            granule: u64::from_le_bytes(page[6..14].try_into().unwrap()),
            bytes: page,
        });
        heard = rest;
    }
    pages
}

/// Decodes one logical stream like a song on a deck, and returns the left channel.
fn play(stream: &[Page<'_>]) -> Vec<f32> {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("heard.ogg");
    let bytes: Vec<u8> = stream.iter().flat_map(|page| page.bytes).copied().collect();
    fs::write(&path, bytes).unwrap();
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    deck.load(&path);
    loop {
        output.sync();
        match deck.events().recv_timeout(Duration::from_millis(1)) {
            Ok(DeckEvent::Loaded { .. }) => break,
            Ok(event) => panic!("{event:?}"),
            Err(_) => assert!(Instant::now() < deadline, "the deck never loaded"),
        }
    }
    let mut left = Vec::new();
    let mut block = [0.0; 960];
    while !output.is_finished() {
        assert!(Instant::now() < deadline, "{} frames in", left.len());
        let frames = output.read(&mut block);
        left.extend(block[..2 * frames].iter().step_by(2));
        if frames == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    left
}

/// The level of the tone in every tenth of a second, where 0.5 is what went in.
fn tone_levels(samples: &[f32]) -> Vec<f32> {
    samples
        .as_chunks::<BLOCK_FRAMES>()
        .0
        .iter()
        .map(|block| {
            let (mut sine, mut cosine) = (0.0, 0.0);
            for (frame, sample) in block.iter().enumerate() {
                let phase = TAU * TONE_HZ * frame as f32 / INPUT_SAMPLE_RATE as f32;
                sine += sample * phase.sin();
                cosine += sample * phase.cos();
            }
            2.0 * f32::hypot(sine, cosine) / BLOCK_FRAMES as f32
        })
        .collect()
}

/// A listener joins 4 seconds in. Icecast gives it the last 64 KB too, which is 1.6 seconds, so it
/// misses the start. Two seconds later the title changes.
async fn a_late_listener_hears_it(name: &str, codec: Box<dyn Codec>) {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount(name);
    let icecast_config = IcecastConfig {
        content_type: OGG_CONTENT_TYPE.to_owned(),
        bitrate_kbps: BITRATE_KBPS,
        ..source_config(&icecast, &mount)
    };
    let (encoder, writer, mut reader) = Encoder::start(codec, |_| {}).unwrap();
    let mut client = IcecastClient::connect(&icecast_config).await.unwrap();
    let pump = tokio::spawn(async move { client.send_from(&mut reader).await });
    let mut program = Program {
        writer,
        frame: 0,
        seed: 1,
    };
    program.play(4, 2).await;
    wait_for_mount(&icecast, &mount, true).await;

    let listener = Listener::join(icecast.port, &mount).await;
    let head = listener.head.to_lowercase();
    assert!(head.contains("content-type: audio/ogg"), "{head}");
    let listening = tokio::spawn(listener.listen(Duration::from_secs(4)));
    program.play(2, 1).await;
    encoder.start_stream(title("Second title"));
    program.play(2, 1).await;
    let heard = listening.await.unwrap();
    hang_up(&icecast, &mount, pump).await;

    let pages = pages(&heard);
    let next = 1 + pages[1..]
        .iter()
        .position(|page| page.starts_stream)
        .expect("a new stream for the second title");
    let (first, second) = pages.split_at(next);
    for (stream, expected_title) in [(first, "First title"), (second, "Second title")] {
        assert!(stream[0].starts_stream, "the headers come first");
        let headers = String::from_utf8_lossy(stream[1].bytes);
        assert!(headers.contains(&format!("TITLE={expected_title}")));

        // The headers are at granule position 0.
        let audio: Vec<&Page<'_>> = stream.iter().filter(|page| page.granule > 0).collect();
        let heard_late = audio[0].granule > u64::from(INPUT_SAMPLE_RATE);
        assert_eq!(heard_late, expected_title == "First title");
        let played = play(stream);
        assert!(
            played.len() >= INPUT_SAMPLE_RATE as usize,
            "{}",
            played.len()
        );
        // The decoder is still settling in the first tenth of a second.
        for (index, level) in tone_levels(&played).iter().enumerate().skip(1) {
            assert!((0.45..0.55).contains(level), "{level} at {index} tenths");
        }
    }
}

#[tokio::test]
async fn a_late_listener_hears_opus_and_the_next_title() {
    let codec = OpusCodec::new(BITRATE_KBPS, FORMAT, title("First title")).unwrap();
    a_late_listener_hears_it("opus", Box::new(codec)).await;
}

#[tokio::test]
async fn a_late_listener_hears_vorbis_and_the_next_title() {
    let codec = VorbisCodec::new(BITRATE_KBPS, FORMAT, title("First title")).unwrap();
    a_late_listener_hears_it("vorbis", Box::new(codec)).await;
}
