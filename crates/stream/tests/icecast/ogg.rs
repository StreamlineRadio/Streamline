//! What the tests of Opus and Ogg Vorbis on the Icecast test server share: the audio that goes in,
//! a listener, and the checks of what it heard.

use std::f32::consts::TAU;
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use streamline_encode::{INPUT_SAMPLE_RATE, OGG_CONTENT_TYPE, PcmFormat, PcmWriter};
use streamline_media::{Deck, DeckEvent};
use streamline_stream::IcecastConfig;
use streamline_test_servers::Icecast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use crate::local_icecast::source_config;

pub const BITRATE_KBPS: u32 = 320;
pub const FORMAT: PcmFormat = PcmFormat {
    sample_rate: INPUT_SAMPLE_RATE,
    channels: 2,
};
/// 960 samples, the frame of Opus, is not a whole number of periods, so a lost frame shows.
const TONE_HZ: f32 = 510.0;
/// A tenth of a second.
const BLOCK_FRAMES: usize = 4_800;

/// A tone in noise, which takes a codec all of its bits.
pub struct Program {
    writer: PcmWriter,
    frame: usize,
    seed: u32,
}

impl Program {
    pub fn new(writer: PcmWriter) -> Self {
        Self {
            writer,
            frame: 0,
            seed: 1,
        }
    }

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
    pub async fn play(&mut self, seconds: usize, speed: u32) {
        let mut ticker = tokio::time::interval(Duration::from_millis(100) / speed);
        for _ in 0..10 * seconds {
            ticker.tick().await;
            self.play_block();
        }
    }

    /// Plays at normal speed until the task is aborted.
    pub fn play_on(mut self) -> JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                self.play(1, 1).await;
            }
        })
    }
}

pub struct Listener {
    socket: TcpStream,
    pub head: String,
}

impl Listener {
    pub async fn join(port: u16, mount: &str) -> Listener {
        let mut socket = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!("GET {mount} HTTP/1.0\r\n\r\n");
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut head = String::new();
        let answer = tokio::time::timeout(Duration::from_secs(5), async {
            while !head.ends_with("\r\n\r\n") {
                match socket.read_u8().await {
                    Ok(byte) => head.push(char::from(byte)),
                    // Icecast can hang up without an answer while the source goes away.
                    Err(_) => break,
                }
            }
        });
        // Icecast doesn't answer before it has the header pages of the source.
        answer.await.expect("the server has nothing to play");
        Listener { socket, head }
    }

    /// Everything the server sends until the listener leaves.
    pub async fn listen(self, duration: Duration) -> Vec<u8> {
        let (heard, hung_up) = self.listen_to_the_end(duration).await;
        assert!(!hung_up, "the server hung up after {} bytes", heard.len());
        heard
    }

    /// Everything the server sends until the listener leaves or the server hangs up, and whether
    /// it did that.
    pub async fn listen_to_the_end(mut self, duration: Duration) -> (Vec<u8>, bool) {
        let mut heard = Vec::new();
        let hung_up = tokio::time::timeout(duration, async {
            while self.socket.read_buf(&mut heard).await.unwrap() > 0 {}
        })
        .await
        .is_ok();
        (heard, hung_up)
    }
}

pub struct Page<'a> {
    pub starts_stream: bool,
    pub ends_stream: bool,
    pub granule: u64,
    pub serial: u32,
    pub sequence: u32,
    pub bytes: &'a [u8],
}

/// The whole pages in what a listener heard, from the first byte on.
pub fn pages(mut heard: &[u8]) -> Vec<Page<'_>> {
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
            ends_stream: page[5] & 4 != 0,
            granule: u64::from_le_bytes(page[6..14].try_into().unwrap()),
            serial: u32::from_le_bytes(page[14..18].try_into().unwrap()),
            sequence: u32::from_le_bytes(page[18..22].try_into().unwrap()),
            bytes: page,
        });
        heard = rest;
    }
    pages
}

/// The logical streams in what a listener heard or a server got. Each has to start with its header
/// pages, and with a serial number that no stream before it has. No other page may be in between.
pub fn streams(bytes: &[u8]) -> Vec<Vec<Page<'_>>> {
    let mut streams: Vec<Vec<Page<'_>>> = Vec::new();
    for page in pages(bytes) {
        if page.starts_stream {
            let used = streams.iter().any(|stream| stream[0].serial == page.serial);
            assert!(!used, "two streams with the serial number {}", page.serial);
            streams.push(Vec::new());
        }
        let stream = streams.last_mut().expect("the header pages come first");
        let serial = stream.first().map_or(page.serial, |first| first.serial);
        assert_eq!(page.serial, serial, "a page of a stream that didn't start");
        stream.push(page);
    }
    for stream in &streams {
        // The headers are at granule position 0.
        assert!(stream.len() < 2 || stream[1].granule == 0, "no comments");
    }
    streams
}

/// A comment of a logical stream.
pub fn comment(stream: &[Page<'_>], name: &str) -> Option<String> {
    let header = stream[1].bytes;
    let start = format!("{name}=").into_bytes();
    let position = header
        .windows(start.len())
        .position(|window| window == start)?;
    let length = u32::from_le_bytes(header[position - 4..position].try_into().unwrap()) as usize;
    let comment = &header[position + start.len()..position + length];
    Some(String::from_utf8(comment.to_vec()).unwrap())
}

pub fn titles(streams: &[Vec<Page<'_>>]) -> Vec<String> {
    streams
        .iter()
        .map(|stream| comment(stream, "TITLE").unwrap_or_default())
        .collect()
}

/// Checks that no page is missing: the numbers go on, and every stream but the last one has its
/// end. A listener that joined late gets the header pages, and then the audio from there on.
pub fn assert_no_page_is_missing(streams: &[Vec<Page<'_>>]) {
    for (index, stream) in streams.iter().enumerate() {
        let last = stream.last().unwrap();
        assert_eq!(last.ends_stream, index + 1 < streams.len());
        let audio = stream.iter().skip_while(|page| page.granule == 0);
        for (page, next) in audio.clone().zip(audio.skip(1)) {
            assert_eq!(next.sequence, page.sequence + 1, "in stream {index}");
        }
    }
}

/// Decodes one logical stream like a song on a deck, and returns the left channel.
pub fn play(stream: &[Page<'_>]) -> Vec<f32> {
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

/// The level of the tone in every tenth of a second, where 0.5 is what went in, and its phase in
/// degrees. A sample that is lost or played twice shifts the phase by 3.8 degrees from there on.
fn tone(samples: &[f32]) -> Vec<(f32, f32)> {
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
            (
                2.0 * f32::hypot(sine, cosine) / BLOCK_FRAMES as f32,
                f32::atan2(cosine, sine).to_degrees(),
            )
        })
        .collect()
}

/// How many packets of audio a stream has. One ends at every segment that isn't full.
fn audio_packets(stream: &[Page<'_>]) -> usize {
    stream
        .iter()
        .filter(|page| page.granule > 0)
        .flat_map(|page| &page.bytes[27..27 + usize::from(page.bytes[26])])
        .filter(|&&length| length < 255)
        .count()
}

/// Checks that a listener hears the tone all the way, also from one stream to the next.
pub fn assert_plays_on(streams: &[Vec<Page<'_>>]) {
    let streams = match streams {
        // Vorbis makes no sound of a packet without the one before it. So a listener that joins at
        // the last packet of a stream hears nothing of that stream.
        [first, rest @ ..] if audio_packets(first) < 2 => rest,
        _ => streams,
    };
    let samples: Vec<f32> = streams.iter().flat_map(|stream| play(stream)).collect();
    // The decoder is still settling in the first tenth of a second.
    let heard = &tone(&samples)[1..];
    let (_, phase) = heard[0];
    for (index, (level, phase_there)) in heard.iter().enumerate() {
        assert!((0.45..0.55).contains(level), "{level} at {index} tenths");
        let shift = (phase_there - phase + 540.0).rem_euclid(360.0) - 180.0;
        assert!(shift.abs() < 2.0, "{shift} degrees at {index} tenths");
    }
}

pub fn ogg_config(icecast: &Icecast, mount: &str) -> IcecastConfig {
    IcecastConfig {
        content_type: OGG_CONTENT_TYPE.to_owned(),
        bitrate_kbps: BITRATE_KBPS,
        ..source_config(icecast, mount)
    }
}
