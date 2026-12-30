//! The Ultravox client against a server that answers by a script.

use std::time::{Duration, Instant};

use secrecy::SecretString;
use streamline_encode::Codec;
use streamline_stream::{
    ShoutcastConfig, ShoutcastFormat, StreamError, StreamState, UltravoxClient,
};
use streamline_test_ffmpeg::split_frames;
use tokio::net::TcpListener;

use crate::ports::ClosedPort;
use crate::support::{
    ENOUGH_AUDIO, PASSWORD, Playing, SilentAac, Stream, aac_codec, eventually, mp3_codec,
    one_title, shoutcast_config,
};
use crate::ultravox_server::{
    AAC, AUTHENTICATE, BITRATE, CIPHER_KEY, CONTENT_TYPE, GENRE, MAX_PAYLOAD, MP3, PUBLIC,
    REQUESTS, Received, Reply, START, STREAM_NAME, TITLE, URL, UltravoxServer, frame,
};

/// `PASSWORD`, encrypted with the key of the server.
const ENCRYPTED_PASSWORD: &str = "492c25bdc67407cc7516a75f925b2e50";

/// Sources go to port 1 for Shoutcast 1, where nothing listens: Ultravox must not go there.
fn ultravox_config(port: u16) -> ShoutcastConfig {
    ShoutcastConfig {
        port,
        ..shoutcast_config(1)
    }
}

/// Connects to a server that lets the source on, and gives what the server got.
async fn accepted(ultravox_config: impl FnOnce(u16) -> ShoutcastConfig) -> Received {
    let server = UltravoxServer::start(vec![]).await;
    let client = UltravoxClient::connect(&ultravox_config(server.port)).await;
    assert!(client.is_ok(), "{:?}", client.err());
    server.received().remove(0)
}

/// Connects to a server that answers one request in another way.
async fn error_after(at: u16, reply: Reply) -> StreamError {
    let server = UltravoxServer::start(vec![Some((at, reply))]).await;
    UltravoxClient::connect(&ultravox_config(server.port))
        .await
        .err()
        .expect("the source is on")
}

/// Sends audio over a connection until the server has [`ENOUGH_AUDIO`], and gives what it got.
async fn after_enough_audio(
    exception: Option<(u16, Reply)>,
    ultravox_config: impl FnOnce(u16) -> ShoutcastConfig,
    codec: impl Codec + 'static,
) -> Received {
    let server = UltravoxServer::start(vec![exception]).await;
    let (_playing, mut reader) = Playing::start(codec);
    let mut client = UltravoxClient::connect(&ultravox_config(server.port))
        .await
        .unwrap();
    let mut titles = one_title("");

    let sending = client.send_from(&mut reader, &mut titles);
    let has_enough = || server.received()[0].audio_bytes() >= ENOUGH_AUDIO;
    tokio::select! {
        error = sending => panic!("{error}"),
        () = eventually("the audio", has_enough) => {}
    }
    drop(client);

    eventually("the server to see the end", || server.received()[0].eof).await;
    server.received().remove(0)
}

#[tokio::test]
async fn asks_one_thing_at_a_time_and_encrypts_the_password() {
    let received = accepted(ultravox_config).await;

    let asked: Vec<(u16, String)> = received
        .frames
        .iter()
        .map(|frame| (frame.message, frame.text()))
        .collect();
    let expected = [
        (CIPHER_KEY, "2.1".to_owned()),
        (AUTHENTICATE, format!("2.1:1::{ENCRYPTED_PASSWORD}")),
        (CONTENT_TYPE, "audio/mpeg".to_owned()),
        (BITRATE, "128000:128000".to_owned()),
        (MAX_PAYLOAD, "16377:1024".to_owned()),
        (PUBLIC, "0".to_owned()),
        (START, String::new()),
    ];
    assert_eq!(asked, expected);
    assert_eq!(expected.map(|(message, _)| message), REQUESTS);
    assert!(!received.rushed);
    assert!(!received.broken);
}

/// The first key is `clé` in Latin-1. The other one is what becomes of it when it is read as UTF-8.
#[tokio::test]
async fn a_key_that_is_not_utf_8_is_used_byte_for_byte() {
    for (answer, encrypted) in [
        (&b"ACK:cl\xE9\0"[..], "716d63f37007230b6c45c6f134ac9342"),
        (
            "ACK:cl\u{FFFD}\0".as_bytes(),
            "663bfe09f02a9bea68a07933c00b323f",
        ),
    ] {
        let key = Reply::Raw(frame(CIPHER_KEY, answer));
        let server = UltravoxServer::start(vec![Some((CIPHER_KEY, key))]).await;
        let client = UltravoxClient::connect(&ultravox_config(server.port)).await;
        assert!(client.is_ok(), "{:?}", client.err());

        assert_eq!(
            server.received()[0].text_of(AUTHENTICATE),
            Some(format!("2.1:1::{encrypted}")),
            "{answer:?}"
        );
    }
}

#[tokio::test]
async fn describes_the_stream_and_the_station() {
    let received = accepted(|port| ShoutcastConfig {
        stream_id: Some(12),
        format: ShoutcastFormat::Aac,
        stream_name: Some("Café Radio".to_owned()),
        genre: Some("Jazz".to_owned()),
        url: Some("https://radio.example/".to_owned()),
        public_listing: true,
        bitrate_kbps: 64,
        ..ultravox_config(port)
    })
    .await;

    for (message, expected) in [
        (AUTHENTICATE, &*format!("2.1:12::{ENCRYPTED_PASSWORD}")),
        (CONTENT_TYPE, "audio/aacp"),
        (BITRATE, "64000:64000"),
        (STREAM_NAME, "Café Radio"),
        (GENRE, "Jazz"),
        (URL, "https://radio.example/"),
        (PUBLIC, "1"),
    ] {
        assert_eq!(received.text_of(message).as_deref(), Some(expected));
    }
}

/// A name of 16 KiB would not fit a frame, and the DNAS hangs up on a frame that is too long.
#[tokio::test]
async fn station_details_are_one_line_of_a_normal_length() {
    let received = accepted(|port| ShoutcastConfig {
        stream_name: Some("n".repeat(70_000)),
        genre: Some(" \r\n\0".to_owned()),
        url: Some("https://radio.example/\r\n\0audio".to_owned()),
        ..ultravox_config(port)
    })
    .await;

    assert_eq!(received.text_of(STREAM_NAME), Some("n".repeat(256)));
    assert_eq!(received.text_of(GENRE), None);
    assert_eq!(
        received.text_of(URL).as_deref(),
        Some("https://radio.example/audio")
    );
}

#[tokio::test]
async fn control_characters_in_the_password_are_dropped() {
    let received = accepted(|port| ShoutcastConfig {
        password: SecretString::from(format!("\0{PASSWORD}\r\n")),
        ..ultravox_config(port)
    })
    .await;

    assert_eq!(
        received.text_of(AUTHENTICATE),
        Some(format!("2.1:1::{ENCRYPTED_PASSWORD}"))
    );
}

/// The refusals of the DNAS 2.6. It hangs up after them.
#[tokio::test]
async fn the_refusals_have_an_error_of_their_own() {
    let refused = |message: &str| StreamError::Protocol(format!("the server refused {message}"));
    for (at, answer, expected) in [
        (CIPHER_KEY, "NAK:Version Error", refused("message 0x1009")),
        (AUTHENTICATE, "NAK:2.1:Deny", StreamError::Auth),
        (AUTHENTICATE, "nak:2.1:deny", StreamError::Auth),
        (
            AUTHENTICATE,
            "NAK:2.1:Stream ID Error",
            StreamError::MountNotFound,
        ),
        (AUTHENTICATE, "NAK:Stream In Use", StreamError::MountInUse),
        (START, "NAK:Stream In Use", StreamError::MountInUse),
        (
            AUTHENTICATE,
            "NAK:2.1:Parse Error",
            refused("message 0x1001"),
        ),
        (BITRATE, "NAK:Bit Rate Error", StreamError::BitrateRefused),
        (
            MAX_PAYLOAD,
            "NAK:Payload Size Error",
            refused("message 0x1008"),
        ),
        (
            STREAM_NAME,
            "NAK:Unsupported packet type",
            refused("message 0x1100"),
        ),
    ] {
        let server = UltravoxServer::start(vec![Some((at, Reply::Say(answer)))]).await;
        let ultravox_config = ShoutcastConfig {
            stream_name: Some("Radio".to_owned()),
            ..ultravox_config(server.port)
        };

        let outcome = UltravoxClient::connect(&ultravox_config).await;

        assert_eq!(outcome.err(), Some(expected), "{answer}");
        let last_request = server.received()[0].frames.last().unwrap().message;
        assert_eq!(last_request, at, "{answer}");
    }
}

/// Any other text of the server could be the password, sent back.
#[tokio::test]
async fn an_answer_with_the_password_in_it_does_not_reach_the_error() {
    for answer in ["NAK:Bad password: s3cret-pass-1234", "s3cret-pass-1234"] {
        let error = error_after(AUTHENTICATE, Reply::Say(answer)).await;

        assert!(matches!(error, StreamError::Protocol(_)), "{error:?}");
        assert!(!format!("{error} {error:?}").contains(PASSWORD));
    }
}

#[tokio::test]
async fn an_answer_that_is_not_ultravox_is_a_protocol_error() {
    let mut without_an_end = frame(CIPHER_KEY, b"ACK:foobar\0");
    *without_an_end.last_mut().unwrap() = 1;
    let endless = [&[0x5A, 0, 0x10, 0x09, 0xFF, 0xFF][..], &[b'x'; 70_000]].concat();
    for answer in [
        b"HTTP/1.0 400 Bad Request\r\n\r\n".to_vec(),
        b"I".to_vec(),
        vec![0; 100_000],
        frame(AUTHENTICATE, b"ACK:foobar\0"),
        frame(CIPHER_KEY, b"\0"),
        frame(CIPHER_KEY, b""),
        frame(CIPHER_KEY, &[0xFF; 20]),
        without_an_end,
        endless,
    ] {
        let start = answer[..answer.len().min(20)].to_vec();
        let started = Instant::now();

        let error = error_after(CIPHER_KEY, Reply::Raw(answer)).await;

        assert!(matches!(error, StreamError::Protocol(_)), "{start:?}");
        assert!(started.elapsed() < Duration::from_secs(5), "{start:?}");
    }
}

#[tokio::test]
async fn a_server_that_hangs_up_is_a_network_error_at_every_step() {
    for at in REQUESTS {
        let error = error_after(at, Reply::HangUp).await;

        assert_eq!(
            error,
            StreamError::Network("the server closed the connection".to_owned()),
            "{at:#06x}"
        );
    }
}

#[tokio::test]
async fn a_server_that_is_gone_is_a_network_error() {
    let closed_port = ClosedPort::new().await;

    let outcome = UltravoxClient::connect(&ultravox_config(closed_port.port)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

/// The clock jumps ahead by itself once the client only waits for the answer.
#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let started = tokio::time::Instant::now();

    let outcome = UltravoxClient::connect(&ultravox_config(port)).await;

    assert_eq!(
        outcome.err(),
        Some(StreamError::Network(
            "timed out waiting for the server".to_owned()
        ))
    );
    assert_eq!(started.elapsed(), Duration::from_secs(13));
}

#[tokio::test(start_paused = true)]
async fn half_an_answer_times_out_too() {
    let answer = frame(START, b"ACK:Data transfer mode\0");
    for length in [1, 5, 6, 20, answer.len() - 1] {
        let error = error_after(START, Reply::Raw(answer[..length].to_vec())).await;

        assert_eq!(
            error,
            StreamError::Network("timed out waiting for the server".to_owned()),
            "{length} bytes"
        );
    }
}

/// The encrypted password takes more than a frame has room for.
#[tokio::test]
async fn a_password_that_is_too_long_never_goes_out() {
    let long_password = "p".repeat(40_000);
    let server = UltravoxServer::start(vec![]).await;
    let ultravox_config = ShoutcastConfig {
        password: SecretString::from(long_password.clone()),
        ..ultravox_config(server.port)
    };

    let error = UltravoxClient::connect(&ultravox_config)
        .await
        .err()
        .unwrap();

    assert_eq!(
        error,
        StreamError::Protocol("the message is too long for the server".to_owned())
    );
    assert_eq!(server.received()[0].frames.len(), 1);
}

#[tokio::test]
async fn the_audio_follows_in_frames_until_the_client_is_dropped() {
    for (format, audio) in [(ShoutcastFormat::Mp3, MP3), (ShoutcastFormat::Aac, AAC)] {
        let ultravox_config = |port| ShoutcastConfig {
            format,
            ..ultravox_config(port)
        };
        let received = match format {
            ShoutcastFormat::Mp3 => after_enough_audio(None, ultravox_config, mp3_codec()).await,
            ShoutcastFormat::Aac => {
                after_enough_audio(None, ultravox_config, SilentAac::default()).await
            }
        };

        assert!(!received.broken);
        assert!(!received.rushed);
        let frames = received.all_of(audio);
        assert_eq!(frames.len(), received.frames.len() - REQUESTS.len());
        let audio = frames.concat();
        assert_eq!(audio[0], 0xFF, "not the start of a frame of audio");
    }
}

/// The DNAS drops AAC on its free license, so only this server hears it.
#[tokio::test(flavor = "multi_thread")]
async fn aac_goes_out_in_whole_frames() {
    let Some(codec) = aac_codec() else {
        return;
    };
    let ultravox_config = |port| ShoutcastConfig {
        format: ShoutcastFormat::Aac,
        ..ultravox_config(port)
    };

    let received = after_enough_audio(None, ultravox_config, codec).await;

    assert_eq!(
        received.text_of(CONTENT_TYPE).as_deref(),
        Some("audio/aacp")
    );
    let audio = received.all_of(AAC).concat();
    assert!(split_frames(&audio).0.len() > 10);
}

/// The server decides how much goes in a frame, up to what the client can do.
#[tokio::test]
async fn no_frame_is_longer_than_the_server_wants() {
    let exception = Some((MAX_PAYLOAD, Reply::Say("ACK:1024")));
    let received = after_enough_audio(exception, ultravox_config, HugeChunks).await;

    let frames = received.all_of(MP3);
    let longest = frames.iter().map(Vec::len).max();
    assert_eq!(longest, Some(1_024));
    let audio = frames.concat();
    assert!(
        audio
            .iter()
            .zip((0..251).cycle())
            .all(|(byte, expected)| *byte == expected)
    );

    for answer in ["ACK:16377", "ACK:65535"] {
        let exception = Some((MAX_PAYLOAD, Reply::Say(answer)));
        let received = after_enough_audio(exception, ultravox_config, HugeChunks).await;

        let longest = received.all_of(MP3).iter().map(Vec::len).max();
        assert_eq!(longest, Some(16_377), "{answer}");
    }
}

/// Writes 25,100 bytes for each tenth of a second.
struct HugeChunks;

impl Codec for HugeChunks {
    fn pcm_format(&self) -> streamline_encode::PcmFormat {
        SilentAac::default().pcm_format()
    }

    fn bitrate_kbps(&self) -> u32 {
        2_000
    }

    fn encode(
        &mut self,
        _pcm: &[f32],
        out: &mut Vec<u8>,
    ) -> Result<(), streamline_encode::CodecError> {
        out.extend((0..251).cycle().take(25_100));
        Ok(())
    }

    fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), streamline_encode::CodecError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_frame_size_that_makes_no_sense_is_a_protocol_error() {
    for answer in ["ACK", "ACK:", "ACK:0", "ACK:1023", "ACK:-1", "ACK:lots"] {
        let error = error_after(MAX_PAYLOAD, Reply::Say(answer)).await;

        assert!(
            matches!(error, StreamError::Protocol(_)),
            "{answer}: {error:?}"
        );
    }
}

#[tokio::test]
async fn refusals_that_stay_end_the_stream() {
    for (at, answer, expected) in [
        (AUTHENTICATE, "NAK:2.1:Deny", StreamError::Auth),
        (
            AUTHENTICATE,
            "NAK:2.1:Stream ID Error",
            StreamError::MountNotFound,
        ),
        (BITRATE, "NAK:Bit Rate Error", StreamError::BitrateRefused),
    ] {
        let server = UltravoxServer::start(vec![Some((at, Reply::Say(answer)))]).await;

        let mut stream =
            Stream::start_ultravox(ultravox_config(server.port), mp3_codec(), one_title(""));

        assert_eq!((&mut stream.task).await.unwrap(), expected);
        assert_eq!(
            stream.states(),
            [StreamState::Connecting, StreamState::Failed]
        );
        assert_eq!(server.received().len(), 1);
    }
}

#[tokio::test]
async fn any_other_refusal_is_tried_again_without_ever_being_live() {
    let closed = StreamError::Network("the server closed the connection".to_owned());
    for (at, reply, expected) in [
        (
            AUTHENTICATE,
            Reply::Say("NAK:Stream In Use"),
            StreamError::MountInUse,
        ),
        (START, Reply::HangUp, closed),
    ] {
        let server = UltravoxServer::start(vec![Some((at, reply))]).await;
        let started = Instant::now();

        let stream =
            Stream::start_ultravox(ultravox_config(server.port), mp3_codec(), one_title(""));
        stream.until(StreamState::Live, 1).await;

        assert!(started.elapsed() >= Duration::from_secs(1), "{expected}");
        assert_eq!(
            stream.states(),
            [
                StreamState::Connecting,
                StreamState::Reconnecting,
                StreamState::Live
            ],
            "{expected}"
        );
        assert_eq!(stream.statuses()[1].last_error, Some(expected));
        eventually("the audio", || !server.received()[1].all_of(MP3).is_empty()).await;
    }
}

/// The server hangs up on the first audio. The next connection starts with the title again.
#[tokio::test]
async fn a_stream_that_drops_comes_back_with_its_title() {
    let server = UltravoxServer::start(vec![Some((MP3, Reply::HangUp))]).await;

    let stream = Stream::start_ultravox(
        ultravox_config(server.port),
        mp3_codec(),
        one_title("Title"),
    );
    stream.until(StreamState::Live, 2).await;

    assert!(matches!(
        stream.statuses().last().unwrap().last_error,
        Some(StreamError::Network(_))
    ));
    eventually("the audio", || !server.received()[1].all_of(MP3).is_empty()).await;
    for received in server.received() {
        assert_eq!(received.frames[REQUESTS.len()].message, TITLE);
        assert_eq!(received.titles().len(), 1);
    }
}

#[tokio::test]
async fn stopping_the_stream_hangs_up_at_every_stage() {
    let half_an_answer = |at| Reply::Raw(frame(at, b"ACK\0")[..8].to_vec());
    let stages = REQUESTS
        .iter()
        .flat_map(|at| [(*at, Reply::Nothing), (*at, half_an_answer(*at))]);
    for (at, reply) in stages.chain([(MP3, Reply::Nothing), (TITLE, Reply::Nothing)]) {
        let server = UltravoxServer::start(vec![Some((at, reply.clone()))]).await;
        let stream = Stream::start_ultravox(
            ultravox_config(server.port),
            mp3_codec(),
            one_title("Title"),
        );
        eventually("the stage", || {
            let received = server.received();
            received
                .first()
                .is_some_and(|received| received.frames.iter().any(|frame| frame.message == at))
        })
        .await;
        let stopped = Instant::now();

        drop(stream);

        eventually("the server to see the end", || server.received()[0].eof).await;
        assert!(
            stopped.elapsed() < Duration::from_secs(1),
            "{at:#06x} {reply:?}"
        );
    }
}
