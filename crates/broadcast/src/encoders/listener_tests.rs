//! What a listener on the Icecast test server hears of the song that plays in the engine. The tests
//! skip when the server is down, and fail when `STREAMLINE_TEST_SERVERS=required`.

use std::f32::consts::TAU;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use streamline_audio::player::PlayerHandle;
use streamline_encode::AacProgram;
use streamline_media::{Deck, DeckEvent};
use streamline_test_servers::Icecast;

use super::{StreamConfig, StreamFormat};
use crate::audio::AudioEngine;
use crate::test_host::{config, host};

const WAIT: Duration = Duration::from_secs(10);
/// The tone on the left and the one on the right, so a swap of the sides shows. Both have whole
/// periods in a [`BLOCK`].
const TONES_HZ: [f32; 2] = [500.0, 1_250.0];
const TONE_LEVEL: f32 = 0.25;
/// 20 ms at 48 kHz.
const BLOCK: usize = 960;
/// Far more than a test takes.
const SONG_SECONDS: usize = 30;
/// A second of 128 kbps.
const ENOUGH_TO_HEAR: usize = 16_000;

/// Writes a WAV of 16 bits.
fn write_song(path: &Path) {
    let block: Vec<u8> = (0..BLOCK)
        .flat_map(|frame| {
            TONES_HZ.map(|tone_hz| {
                let phase = TAU * tone_hz * frame as f32 / 48_000.0;
                (TONE_LEVEL * 32_768.0 * phase.sin()) as i16
            })
        })
        .flat_map(i16::to_le_bytes)
        .collect();
    let sound = block.repeat(SONG_SECONDS * 48_000 / BLOCK);
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + sound.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    wav.extend(48_000_u32.to_le_bytes());
    wav.extend(192_000_u32.to_le_bytes());
    wav.extend(b"\x04\0\x10\0data");
    wav.extend((sound.len() as u32).to_le_bytes());
    wav.extend(sound);
    fs::write(path, wav).unwrap();
}

/// The song stops when the deck is dropped.
fn play_in(audio_engine: &AudioEngine, song: &Path) -> Deck {
    let (deck, output) = Deck::new(Arc::default()).unwrap();
    let player = Arc::new(PlayerHandle::new(output));
    audio_engine.set_players(vec![audio_engine.new_player("deck", Arc::clone(&player))]);
    deck.load(song);
    let event = deck.events().recv_timeout(WAIT);
    assert!(matches!(event, Ok(DeckEvent::Loaded { .. })), "{event:?}");
    player.play();
    deck
}

fn request(icecast: &Icecast, path: &str) -> BufReader<TcpStream> {
    let mut connection = TcpStream::connect((icecast.host.as_str(), icecast.port)).unwrap();
    connection.set_read_timeout(Some(WAIT)).unwrap();
    write!(connection, "GET {path} HTTP/1.0\r\n\r\n").unwrap();
    let mut reader = BufReader::new(connection);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert!(reader.read_line(&mut head).unwrap() > 0, "{head}");
    }
    assert!(head.contains(" 200 OK\r\n"), "{head}");
    reader
}

/// Whether the server lists the mount with a live source.
fn is_live(icecast: &Icecast, mount: &str) -> bool {
    let stats: Value = serde_json::from_reader(request(icecast, "/status-json.xsl")).unwrap();
    let sources = match &stats["icestats"]["source"] {
        Value::Array(sources) => sources.as_slice(),
        source => std::slice::from_ref(source),
    };
    sources.iter().any(|source| {
        source["listenurl"]
            .as_str()
            .is_some_and(|url| url.ends_with(mount))
    })
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// What a deck plays of it: 48 kHz stereo.
fn play(bytes: &[u8], extension: &str) -> Vec<f32> {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("heard").with_extension(extension);
    fs::write(&path, bytes).unwrap();
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + WAIT;
    deck.load(&path);
    loop {
        output.sync();
        match deck.events().recv_timeout(Duration::from_millis(1)) {
            Ok(DeckEvent::Loaded { .. }) => break,
            Ok(event) => panic!("{event:?}"),
            Err(_) => assert!(Instant::now() < deadline, "the deck never loaded"),
        }
    }
    let mut played = Vec::new();
    let mut block = [0.0; 2 * BLOCK];
    while !output.is_finished() {
        assert!(Instant::now() < deadline, "{} samples in", played.len());
        let frames = output.read(&mut block);
        played.extend_from_slice(&block[..2 * frames]);
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    played
}

/// How loud a tone is on one side, in the middle one of all blocks. An engine on a busy computer
/// leaves some of them silent.
fn tone_level(samples: &[f32], side: usize, tone_hz: f32) -> f32 {
    let mut levels: Vec<f32> = samples
        .as_chunks::<{ 2 * BLOCK }>()
        .0
        .iter()
        .map(|block| {
            let (mut sine, mut cosine) = (0.0, 0.0);
            for (frame, sample) in block.iter().skip(side).step_by(2).enumerate() {
                let phase = TAU * tone_hz * frame as f32 / 48_000.0;
                sine += sample * phase.sin();
                cosine += sample * phase.cos();
            }
            2.0 * f32::hypot(sine, cosine) / BLOCK as f32
        })
        .collect();
    levels.sort_by(f32::total_cmp);
    levels[levels.len() / 2]
}

fn a_listener_hears_the_song(format: StreamFormat) {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let host = host();
    let folder = tempfile::tempdir().unwrap();
    let song = folder.path().join("song.wav");
    write_song(&song);
    let _deck = play_in(host.audio_engine.as_ref().unwrap(), &song);
    host.store_password(icecast.port, &icecast.source_password);
    let mount = format!("/app-{}-{}", format.name(), process::id());

    host.start(StreamConfig {
        format,
        ..config(icecast.port, &mount)
    })
    .unwrap();
    wait_until("the mount to go live", || is_live(&icecast, &mount));
    let mut heard = vec![0; ENOUGH_TO_HEAR];
    request(&icecast, &mount).read_exact(&mut heard).unwrap();
    host.encoders.stop("main");
    wait_until("the mount to go away", || !is_live(&icecast, &mount));

    let played = play(&heard, format.name());
    let levels = [0, 1].map(|side| TONES_HZ.map(|tone_hz| tone_level(&played, side, tone_hz)));
    for (side, tones) in levels.iter().enumerate() {
        let (own, other) = (tones[side], tones[1 - side]);
        assert!((own / TONE_LEVEL - 1.0).abs() < 0.1, "{levels:?}");
        assert!(other < 0.01, "{levels:?}");
    }
}

#[test]
fn a_listener_hears_the_song_in_mp3() {
    a_listener_hears_the_song(StreamFormat::Mp3);
}

/// With the FFmpeg that Streamline ships.
#[test]
fn a_listener_hears_the_song_in_aac() {
    if streamline_test_ffmpeg::real(AacProgram::bundled().path()).is_some() {
        a_listener_hears_the_song(StreamFormat::Aac);
    }
}
