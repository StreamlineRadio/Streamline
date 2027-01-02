//! Checks an encoder config before an encoder starts. Every problem comes back with the field it
//! belongs to, so the UI can show them next to the inputs.

use std::net::Ipv6Addr;
use std::ops::RangeInclusive;

use serde::Serialize;
use specta::Type;
use streamline_db::encoder_configs::EncoderConfig;

use crate::aac::aac_kbps;
use crate::opus::OPUS_KBPS;

/// The config field a [`ConfigError`] belongs to. It serializes as the field's camel case name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ConfigField {
    Kind,
    Format,
    #[serde(rename = "bitrateKbps")]
    Bitrate,
    SampleRate,
    Channels,
    Host,
    Port,
    Mount,
    StreamName,
    Description,
    Genre,
    Url,
    PathTemplate,
    RotateEveryMinutes,
}

/// The UI words it by its `kind`. The text is for the log.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum ConfigError {
    #[error("unknown target type \"{0}\"")]
    UnknownKind(String),
    #[error("unknown format \"{0}\"")]
    UnknownFormat(String),
    #[error("FLAC can only be written to a file")]
    FlacNeedsFile,
    #[error("{0} kbps is not a bitrate this format supports at this sample rate and channel count")]
    UnsupportedBitrate(u32),
    #[error("{0} Hz is not a supported sample rate")]
    UnsupportedSampleRate(u32),
    #[error("{0} channels is not supported, use 1 or 2")]
    UnsupportedChannels(u16),
    #[error("the host is missing, or has spaces or a slash")]
    InvalidHost,
    #[error("the port must be between 1 and 65535")]
    InvalidPort,
    #[error("the mount must start with / and have a name")]
    InvalidMount,
    #[error("{0:?} has a control character, like a line break")]
    ControlCharacter(ConfigField),
    #[error("the path template is missing")]
    MissingPathTemplate,
    #[error("a file rotates every 1 minute at the earliest")]
    InvalidRotation,
}

impl ConfigError {
    pub fn field(&self) -> ConfigField {
        match self {
            Self::UnknownKind(_) => ConfigField::Kind,
            Self::UnknownFormat(_) | Self::FlacNeedsFile => ConfigField::Format,
            Self::UnsupportedBitrate(_) => ConfigField::Bitrate,
            Self::UnsupportedSampleRate(_) => ConfigField::SampleRate,
            Self::UnsupportedChannels(_) => ConfigField::Channels,
            Self::InvalidHost => ConfigField::Host,
            Self::InvalidPort => ConfigField::Port,
            Self::InvalidMount => ConfigField::Mount,
            Self::ControlCharacter(field) => *field,
            Self::MissingPathTemplate => ConfigField::PathTemplate,
            Self::InvalidRotation => ConfigField::RotateEveryMinutes,
        }
    }
}

const SAMPLE_RATES: [u32; 4] = [22_050, 32_000, 44_100, 48_000];

/// The MPEG-1 bitrates at 32, 44.1 and 48 kHz that the `mp3lame-encoder` builder has a setting for.
/// 56 kbps is missing because its `Bitrate` enum lacks it, not because LAME does.
const MP3_KBPS_MPEG_1: [u32; 13] = [32, 40, 48, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
/// The MPEG-2 bitrates at 22.05 kHz that the builder has a setting for. Same gap: no 56 or 144.
const MP3_KBPS_MPEG_2: [u32; 12] = [8, 16, 24, 32, 40, 48, 64, 80, 96, 112, 128, 160];

/// What libvorbis has a mode for. `None` for a sample rate or a channel count we don't offer.
fn vorbis_kbps(sample_rate: u32, channels: u16) -> Option<RangeInclusive<u32>> {
    Some(match (sample_rate, channels) {
        (22_050, 1) => 22..=90,
        (22_050, 2) => 28..=180,
        (32_000, 1) => 26..=190,
        (32_000, 2) => 28..=380,
        (44_100 | 48_000, 1) => 28..=240,
        (44_100 | 48_000, 2) => 32..=500,
        _ => return None,
    })
}

#[derive(Clone, Copy)]
enum Kind {
    Icecast,
    Shoutcast,
    File,
}

impl Kind {
    fn parse(kind: &str) -> Option<Self> {
        match kind {
            "icecast" => Some(Self::Icecast),
            "shoutcast" => Some(Self::Shoutcast),
            "file" => Some(Self::File),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Format {
    Mp3,
    Aac,
    OggVorbis,
    Opus,
    Flac,
}

impl Format {
    fn parse(format: &str) -> Option<Self> {
        match format {
            "mp3" => Some(Self::Mp3),
            "aac" => Some(Self::Aac),
            "ogg-vorbis" => Some(Self::OggVorbis),
            "opus" => Some(Self::Opus),
            "flac" => Some(Self::Flac),
            _ => None,
        }
    }

    fn takes_bitrate(self, kbps: u32, sample_rate: u32, channels: u16) -> bool {
        match self {
            Self::Mp3 if sample_rate <= 24_000 => MP3_KBPS_MPEG_2.contains(&kbps),
            Self::Mp3 => MP3_KBPS_MPEG_1.contains(&kbps),
            // Refused channels are an error of their own.
            Self::Aac => aac_kbps(sample_rate, channels).is_none_or(|range| range.contains(&kbps)),
            Self::OggVorbis => {
                vorbis_kbps(sample_rate, channels).is_none_or(|range| range.contains(&kbps))
            }
            Self::Opus => OPUS_KBPS.contains(&kbps),
            Self::Flac => true,
        }
    }
}

/// libopus only encodes at 8, 12, 16, 24 and 48 kHz, and 48 kHz is the only one of those we offer.
fn takes_sample_rate(format: Option<Format>, sample_rate: u32) -> bool {
    match format {
        Some(Format::Opus) => sample_rate == 48_000,
        _ => SAMPLE_RATES.contains(&sample_rate),
    }
}

/// Every problem in the config, or `Ok` when an encoder can start from it.
pub fn validate_config(encoder_config: &EncoderConfig) -> Result<(), Vec<ConfigError>> {
    let mut errors = Vec::new();

    let kind = Kind::parse(&encoder_config.kind);
    if kind.is_none() {
        errors.push(ConfigError::UnknownKind(encoder_config.kind.clone()));
    }
    let format = Format::parse(&encoder_config.format);
    match format {
        None => errors.push(ConfigError::UnknownFormat(encoder_config.format.clone())),
        Some(Format::Flac) if matches!(kind, Some(Kind::Icecast | Kind::Shoutcast)) => {
            errors.push(ConfigError::FlacNeedsFile);
        }
        Some(_) => {}
    }

    let sample_rate_is_valid = takes_sample_rate(format, encoder_config.sample_rate);
    if !sample_rate_is_valid {
        errors.push(ConfigError::UnsupportedSampleRate(
            encoder_config.sample_rate,
        ));
    }
    if !matches!(encoder_config.channels, 1 | 2) {
        errors.push(ConfigError::UnsupportedChannels(encoder_config.channels));
    }
    if let Some(format) = format
        && sample_rate_is_valid
        && !format.takes_bitrate(
            encoder_config.bitrate_kbps,
            encoder_config.sample_rate,
            encoder_config.channels,
        )
    {
        errors.push(ConfigError::UnsupportedBitrate(encoder_config.bitrate_kbps));
    }

    match kind {
        Some(Kind::Icecast) => {
            check_network(encoder_config, &mut errors);
            check_mount(encoder_config, &mut errors);
        }
        Some(Kind::Shoutcast) => check_network(encoder_config, &mut errors),
        Some(Kind::File) => check_file(encoder_config, &mut errors),
        None => {}
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// A bare host name or address. A `:` only passes in an IPv6 address, so `host:port` is refused.
fn is_plain_host(host: &str) -> bool {
    !host.is_empty()
        && (host.parse::<Ipv6Addr>().is_ok()
            || !host.contains(|character: char| {
                character.is_whitespace()
                    || character.is_control()
                    || matches!(character, '/' | ':' | '@' | '?' | '#')
            }))
}

fn check_network(encoder_config: &EncoderConfig, errors: &mut Vec<ConfigError>) {
    if !encoder_config.host.as_deref().is_some_and(is_plain_host) {
        errors.push(ConfigError::InvalidHost);
    }
    if encoder_config.port.is_none_or(|port| port == 0) {
        errors.push(ConfigError::InvalidPort);
    }
    // These go out as ice-* HTTP headers, where a line break would split the request.
    for (field, text) in [
        (ConfigField::StreamName, &encoder_config.stream_name),
        (ConfigField::Description, &encoder_config.description),
        (ConfigField::Genre, &encoder_config.genre),
        (ConfigField::Url, &encoder_config.url),
    ] {
        if text
            .as_deref()
            .is_some_and(|text| text.contains(char::is_control))
        {
            errors.push(ConfigError::ControlCharacter(field));
        }
    }
}

fn check_mount(encoder_config: &EncoderConfig, errors: &mut Vec<ConfigError>) {
    let mount_is_valid = encoder_config.mount.as_deref().is_some_and(|mount| {
        mount.len() > 1
            && mount.starts_with('/')
            && !mount.contains(|character: char| {
                character.is_whitespace()
                    || character.is_control()
                    || matches!(character, '?' | '#' | '%')
            })
    });
    if !mount_is_valid {
        errors.push(ConfigError::InvalidMount);
    }
}

fn check_file(encoder_config: &EncoderConfig, errors: &mut Vec<ConfigError>) {
    if encoder_config
        .path_template
        .as_deref()
        .is_none_or(|template| template.trim().is_empty())
    {
        errors.push(ConfigError::MissingPathTemplate);
    }
    if encoder_config.rotate_every_minutes == Some(0) {
        errors.push(ConfigError::InvalidRotation);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use streamline_db::routing::Port;

    use super::*;
    use crate::{
        AacCodec, AacProgram, BitrateMode, FlacCodec, Mp3Codec, OpusCodec, PcmFormat, StreamTags,
        VorbisCodec,
    };

    /// The Icecast config the Electron manager tests start encoders with.
    fn icecast() -> EncoderConfig {
        EncoderConfig {
            id: "enc-1".to_string(),
            name: "Test".to_string(),
            kind: "icecast".to_string(),
            format: "mp3".to_string(),
            bitrate_kbps: 128,
            sample_rate: 44_100,
            channels: 2,
            input: Port {
                node: "host:master".to_string(),
                port: "out".to_string(),
            },
            host: Some("localhost".to_string()),
            port: Some(8000),
            tls: false,
            mount: Some("/stream".to_string()),
            username: None,
            password_ref: Some("ref-1".to_string()),
            public_listing: false,
            stream_name: None,
            description: None,
            genre: None,
            url: None,
            path_template: None,
            rotate_every_minutes: None,
            auto_start: false,
            last_started_at: None,
        }
    }

    /// The file config the Electron manager tests start encoders with.
    fn file() -> EncoderConfig {
        EncoderConfig {
            id: "enc-file".to_string(),
            name: "File".to_string(),
            kind: "file".to_string(),
            host: None,
            port: None,
            mount: None,
            password_ref: None,
            path_template: Some("/tmp/recording.mp3".to_string()),
            ..icecast()
        }
    }

    fn shoutcast() -> EncoderConfig {
        EncoderConfig {
            kind: "shoutcast".to_string(),
            mount: None,
            ..icecast()
        }
    }

    fn errors(encoder_config: &EncoderConfig) -> Vec<ConfigError> {
        validate_config(encoder_config).err().unwrap_or_default()
    }

    #[test]
    fn the_configs_the_electron_manager_starts_are_valid() {
        assert_eq!(validate_config(&icecast()), Ok(()));
        assert_eq!(validate_config(&shoutcast()), Ok(()));
        assert_eq!(validate_config(&file()), Ok(()));
    }

    #[test]
    fn an_unknown_target_type_is_refused() {
        let encoder_config = EncoderConfig {
            kind: "rtmp".to_string(),
            ..icecast()
        };

        assert_eq!(
            errors(&encoder_config),
            [ConfigError::UnknownKind("rtmp".to_string())]
        );
    }

    #[test]
    fn every_format_in_the_spec_is_known() {
        for format in ["mp3", "aac", "ogg-vorbis", "opus"] {
            let encoder_config = EncoderConfig {
                format: format.to_string(),
                sample_rate: 48_000,
                ..icecast()
            };
            assert_eq!(validate_config(&encoder_config), Ok(()), "{format}");
        }
    }

    #[test]
    fn an_unknown_format_is_refused_without_judging_its_bitrate() {
        let encoder_config = EncoderConfig {
            format: "wma".to_string(),
            bitrate_kbps: 0,
            ..icecast()
        };

        assert_eq!(
            errors(&encoder_config),
            [ConfigError::UnknownFormat("wma".to_string())]
        );
    }

    #[test]
    fn flac_goes_to_files_only() {
        let flac_file = EncoderConfig {
            format: "flac".to_string(),
            ..file()
        };
        assert_eq!(validate_config(&flac_file), Ok(()));

        for network in [icecast(), shoutcast()] {
            let encoder_config = EncoderConfig {
                format: "flac".to_string(),
                ..network
            };
            assert_eq!(errors(&encoder_config), [ConfigError::FlacNeedsFile]);
        }
    }

    #[test]
    fn flac_has_no_bitrate_to_check() {
        let encoder_config = EncoderConfig {
            format: "flac".to_string(),
            bitrate_kbps: 0,
            ..file()
        };

        assert_eq!(validate_config(&encoder_config), Ok(()));
    }

    #[test]
    fn the_four_broadcast_sample_rates_are_accepted() {
        for sample_rate in [22_050, 32_000, 44_100, 48_000] {
            let encoder_config = EncoderConfig {
                sample_rate,
                bitrate_kbps: 64,
                ..icecast()
            };
            assert_eq!(validate_config(&encoder_config), Ok(()), "{sample_rate}");
        }
    }

    #[test]
    fn other_sample_rates_are_refused_instead_of_snapped() {
        for sample_rate in [0, 20_000, 45_000, 47_000, 96_000] {
            let encoder_config = EncoderConfig {
                sample_rate,
                bitrate_kbps: 64,
                ..icecast()
            };
            assert_eq!(
                errors(&encoder_config),
                [ConfigError::UnsupportedSampleRate(sample_rate)],
                "{sample_rate}"
            );
        }
    }

    #[test]
    fn opus_only_takes_the_sample_rate_libopus_encodes() {
        let opus_at = |sample_rate| EncoderConfig {
            format: "opus".to_string(),
            sample_rate,
            bitrate_kbps: 64,
            ..icecast()
        };

        assert_eq!(validate_config(&opus_at(48_000)), Ok(()));
        for sample_rate in [22_050, 32_000, 44_100] {
            assert_eq!(
                errors(&opus_at(sample_rate)),
                [ConfigError::UnsupportedSampleRate(sample_rate)],
                "{sample_rate}"
            );
        }
    }

    #[test]
    fn a_refused_sample_rate_does_not_also_refuse_the_bitrate() {
        let encoder_config = EncoderConfig {
            sample_rate: 16_000,
            bitrate_kbps: 192,
            ..icecast()
        };

        assert_eq!(
            errors(&encoder_config),
            [ConfigError::UnsupportedSampleRate(16_000)]
        );
    }

    #[test]
    fn mono_and_stereo_are_accepted() {
        for channels in [1, 2] {
            let encoder_config = EncoderConfig {
                channels,
                ..icecast()
            };
            assert_eq!(validate_config(&encoder_config), Ok(()), "{channels}");
        }
    }

    #[test]
    fn other_channel_counts_are_refused() {
        for channels in [0, 3, 6] {
            let encoder_config = EncoderConfig {
                channels,
                ..icecast()
            };
            assert_eq!(
                errors(&encoder_config),
                [ConfigError::UnsupportedChannels(channels)],
                "{channels}"
            );
        }
    }

    #[test]
    fn mp3_takes_the_bitrates_the_codec_takes() {
        for sample_rate in [22_050, 32_000, 44_100, 48_000] {
            for channels in [1, 2] {
                let format = PcmFormat {
                    sample_rate,
                    channels: usize::from(channels),
                };
                for bitrate_kbps in 0..=400 {
                    let encoder_config = EncoderConfig {
                        sample_rate,
                        channels,
                        bitrate_kbps,
                        ..icecast()
                    };
                    assert_eq!(
                        validate_config(&encoder_config).is_ok(),
                        Mp3Codec::new(bitrate_kbps, BitrateMode::Constant, format).is_ok(),
                        "{bitrate_kbps} kbps at {sample_rate} Hz with {channels} channels"
                    );
                }
            }
        }
    }

    #[test]
    fn mp3_at_32_and_44_1_khz_uses_the_mpeg_1_bitrates() {
        for sample_rate in [32_000, 44_100] {
            for (bitrate_kbps, valid) in [(32, true), (320, true), (8, false), (33, false)] {
                let encoder_config = EncoderConfig {
                    sample_rate,
                    bitrate_kbps,
                    ..icecast()
                };
                assert_eq!(
                    validate_config(&encoder_config).is_ok(),
                    valid,
                    "{bitrate_kbps} kbps at {sample_rate} Hz"
                );
            }
        }
    }

    #[test]
    fn mp3_at_22_05_khz_uses_the_mpeg_2_bitrates() {
        for (bitrate_kbps, valid) in [(8, true), (160, true), (192, false), (320, false)] {
            let encoder_config = EncoderConfig {
                sample_rate: 22_050,
                bitrate_kbps,
                ..icecast()
            };
            assert_eq!(
                validate_config(&encoder_config).is_ok(),
                valid,
                "{bitrate_kbps} kbps"
            );
        }
    }

    #[test]
    fn opus_takes_the_bitrates_the_codec_takes() {
        for channels in [1, 2] {
            let format = PcmFormat {
                sample_rate: 48_000,
                channels: usize::from(channels),
            };
            for bitrate_kbps in 0..=600 {
                let encoder_config = EncoderConfig {
                    format: "opus".to_string(),
                    sample_rate: 48_000,
                    channels,
                    bitrate_kbps,
                    ..icecast()
                };
                assert_eq!(
                    validate_config(&encoder_config).is_ok(),
                    OpusCodec::new(bitrate_kbps, format, StreamTags::default()).is_ok(),
                    "{bitrate_kbps} kbps with {channels} channels"
                );
            }
        }
    }

    #[test]
    fn vorbis_takes_the_bitrates_the_codec_takes() {
        for sample_rate in SAMPLE_RATES {
            for channels in [1, 2] {
                let format = PcmFormat {
                    sample_rate,
                    channels: usize::from(channels),
                };
                let range = vorbis_kbps(sample_rate, channels).unwrap();
                // libvorbis sets up a whole encoder to answer, so inside the range only every
                // eighth bitrate gets asked.
                let near_a_limit = |kbps: u32| {
                    kbps.abs_diff(*range.start()) <= 2 || kbps.abs_diff(*range.end()) <= 2
                };
                for bitrate_kbps in (0..=600).filter(|&kbps| kbps % 8 == 0 || near_a_limit(kbps)) {
                    let encoder_config = EncoderConfig {
                        format: "ogg-vorbis".to_string(),
                        sample_rate,
                        channels,
                        bitrate_kbps,
                        ..icecast()
                    };
                    assert_eq!(
                        validate_config(&encoder_config).is_ok(),
                        VorbisCodec::new(bitrate_kbps, format, StreamTags::default()).is_ok(),
                        "{bitrate_kbps} kbps at {sample_rate} Hz with {channels} channels"
                    );
                }
            }
        }
    }

    #[test]
    fn flac_takes_the_formats_the_codec_takes() {
        for sample_rate in SAMPLE_RATES {
            for channels in 0..=3 {
                let encoder_config = EncoderConfig {
                    format: "flac".to_string(),
                    sample_rate,
                    channels,
                    ..file()
                };
                let format = PcmFormat {
                    sample_rate,
                    channels: usize::from(channels),
                };
                assert_eq!(
                    validate_config(&encoder_config).is_ok(),
                    FlacCodec::new(format).is_ok(),
                    "{sample_rate} Hz with {channels} channels"
                );
            }
        }
    }

    #[test]
    fn a_refused_channel_count_does_not_also_refuse_the_bitrate() {
        let encoder_config = EncoderConfig {
            format: "ogg-vorbis".to_string(),
            channels: 6,
            bitrate_kbps: 600,
            ..icecast()
        };

        assert_eq!(
            errors(&encoder_config),
            [ConfigError::UnsupportedChannels(6)]
        );
        assert_eq!(
            errors(&EncoderConfig {
                format: "aac".to_string(),
                ..encoder_config
            }),
            [ConfigError::UnsupportedChannels(6)]
        );
    }

    /// The tests with the real program check that it keeps to these.
    #[test]
    fn aac_takes_the_bitrates_the_codec_takes() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for sample_rate in SAMPLE_RATES {
            for channels in [1, 2] {
                let format = PcmFormat {
                    sample_rate,
                    channels: usize::from(channels),
                };
                for bitrate_kbps in 0..=600 {
                    let encoder_config = EncoderConfig {
                        format: "aac".to_string(),
                        sample_rate,
                        channels,
                        bitrate_kbps,
                        ..icecast()
                    };
                    let program = AacProgram::bundled();
                    let codec =
                        AacCodec::new(bitrate_kbps, format, program, runtime.handle().clone());
                    assert_eq!(
                        validate_config(&encoder_config).is_ok(),
                        codec.is_ok(),
                        "{bitrate_kbps} kbps at {sample_rate} Hz with {channels} channels"
                    );
                }
            }
        }
    }

    #[test]
    fn aac_takes_48_to_448_kbps_in_the_format_of_the_engine() {
        let refused = |bitrate_kbps| {
            let encoder_config = EncoderConfig {
                format: "aac".to_string(),
                sample_rate: 48_000,
                channels: 2,
                bitrate_kbps,
                ..icecast()
            };
            validate_config(&encoder_config).is_err()
        };
        let taken: Vec<u32> = (0..=600).filter(|&kbps| !refused(kbps)).collect();
        assert_eq!(taken, Vec::from_iter(48..=448));
    }

    #[test]
    fn a_network_target_needs_a_plain_host() {
        for host in [
            None,
            Some(""),
            Some(" "),
            Some("a b"),
            Some("http://example.com"),
            Some("example.com:8000"),
            Some("source@example.com"),
            Some("example.com?x=1"),
            Some("example.com#top"),
            Some("example.com\n"),
            Some("[::1]"),
        ] {
            let encoder_config = EncoderConfig {
                host: host.map(str::to_string),
                ..icecast()
            };
            assert_eq!(
                errors(&encoder_config),
                [ConfigError::InvalidHost],
                "{host:?}"
            );
        }
        for host in [
            "localhost",
            "stream.example.com",
            "192.0.2.1",
            "::1",
            "2001:db8::1",
        ] {
            let encoder_config = EncoderConfig {
                host: Some(host.to_string()),
                ..icecast()
            };
            assert_eq!(validate_config(&encoder_config), Ok(()), "{host}");
        }
    }

    #[test]
    fn a_network_target_needs_a_port() {
        for (port, valid) in [
            (None, false),
            (Some(0), false),
            (Some(1), true),
            (Some(65_535), true),
        ] {
            let encoder_config = EncoderConfig {
                port,
                ..shoutcast()
            };
            assert_eq!(
                errors(&encoder_config),
                if valid {
                    vec![]
                } else {
                    vec![ConfigError::InvalidPort]
                },
                "{port:?}"
            );
        }
    }

    #[test]
    fn an_icecast_mount_starts_with_a_slash_and_has_a_name() {
        for mount in [
            None,
            Some(""),
            Some("/"),
            Some("stream"),
            Some("/a b"),
            Some("/live?x=1"),
            Some("/live#top"),
            Some("/100%"),
            Some("/live\n"),
        ] {
            let encoder_config = EncoderConfig {
                mount: mount.map(str::to_string),
                ..icecast()
            };
            assert_eq!(
                errors(&encoder_config),
                [ConfigError::InvalidMount],
                "{mount:?}"
            );
        }
        for mount in ["/stream", "/live.mp3"] {
            let encoder_config = EncoderConfig {
                mount: Some(mount.to_string()),
                ..icecast()
            };
            assert_eq!(validate_config(&encoder_config), Ok(()), "{mount}");
        }
    }

    #[test]
    fn shoutcast_has_no_mount_to_check() {
        let encoder_config = EncoderConfig {
            mount: Some("not a mount".to_string()),
            ..shoutcast()
        };

        assert_eq!(validate_config(&encoder_config), Ok(()));
    }

    #[test]
    fn stream_details_sent_as_headers_have_no_control_characters() {
        for network in [icecast(), shoutcast()] {
            let encoder_config = EncoderConfig {
                stream_name: Some("Radio\nHost: elsewhere".to_string()),
                description: Some("A\r\nshow".to_string()),
                genre: Some("Jazz\t".to_string()),
                url: Some("https://example.com/\0".to_string()),
                ..network
            };

            assert_eq!(
                errors(&encoder_config),
                [
                    ConfigError::ControlCharacter(ConfigField::StreamName),
                    ConfigError::ControlCharacter(ConfigField::Description),
                    ConfigError::ControlCharacter(ConfigField::Genre),
                    ConfigError::ControlCharacter(ConfigField::Url),
                ]
            );
        }
    }

    #[test]
    fn ordinary_stream_details_are_accepted() {
        let encoder_config = EncoderConfig {
            stream_name: Some("Test radio".to_string()),
            description: Some("Music, news & talk: live from Utrecht".to_string()),
            genre: Some("Various".to_string()),
            url: Some("https://example.com".to_string()),
            ..icecast()
        };

        assert_eq!(validate_config(&encoder_config), Ok(()));
    }

    #[test]
    fn a_file_target_needs_a_path_template() {
        for path_template in [None, Some(""), Some("  ")] {
            let encoder_config = EncoderConfig {
                path_template: path_template.map(str::to_string),
                ..file()
            };
            assert_eq!(
                errors(&encoder_config),
                [ConfigError::MissingPathTemplate],
                "{path_template:?}"
            );
        }
    }

    #[test]
    fn a_file_rotates_every_minute_at_the_earliest() {
        for (rotate_every_minutes, valid) in [(Some(0), false), (Some(1), true), (None, true)] {
            let encoder_config = EncoderConfig {
                rotate_every_minutes,
                ..file()
            };
            assert_eq!(
                errors(&encoder_config),
                if valid {
                    vec![]
                } else {
                    vec![ConfigError::InvalidRotation]
                },
                "{rotate_every_minutes:?}"
            );
        }
    }

    #[test]
    fn every_problem_is_reported_with_its_field() {
        let encoder_config = EncoderConfig {
            bitrate_kbps: 33,
            channels: 5,
            host: None,
            port: Some(0),
            stream_name: Some("a\nb".to_string()),
            mount: Some("stream".to_string()),
            ..icecast()
        };

        let fields: Vec<ConfigField> = errors(&encoder_config)
            .iter()
            .map(ConfigError::field)
            .collect();

        assert_eq!(
            fields,
            [
                ConfigField::Channels,
                ConfigField::Bitrate,
                ConfigField::Host,
                ConfigField::Port,
                ConfigField::StreamName,
                ConfigField::Mount,
            ]
        );
    }

    #[test]
    fn a_file_config_ignores_the_network_fields_and_the_other_way_round() {
        let file_with_junk = EncoderConfig {
            host: Some("a b".to_string()),
            port: Some(0),
            mount: Some("x".to_string()),
            stream_name: Some("a\nb".to_string()),
            ..file()
        };
        let icecast_with_junk = EncoderConfig {
            path_template: Some(" ".to_string()),
            rotate_every_minutes: Some(0),
            ..icecast()
        };

        assert_eq!(validate_config(&file_with_junk), Ok(()));
        assert_eq!(validate_config(&icecast_with_junk), Ok(()));
    }

    #[test]
    fn the_ui_gets_each_error_as_its_kind_and_its_value_without_the_text() {
        let cases = [
            (
                ConfigError::UnknownKind("rtmp".to_string()),
                json!({"kind": "unknownKind", "value": "rtmp"}),
            ),
            (
                ConfigError::UnsupportedBitrate(33),
                json!({"kind": "unsupportedBitrate", "value": 33}),
            ),
            (ConfigError::InvalidHost, json!({"kind": "invalidHost"})),
            (
                ConfigError::ControlCharacter(ConfigField::StreamName),
                json!({"kind": "controlCharacter", "value": "streamName"}),
            ),
            (
                ConfigError::ControlCharacter(ConfigField::Bitrate),
                json!({"kind": "controlCharacter", "value": "bitrateKbps"}),
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(serde_json::to_value(&error).unwrap(), expected, "{error:?}");
        }
    }

    #[test]
    fn a_field_is_named_like_the_config_field_it_belongs_to() {
        let names: Vec<_> = [
            ConfigField::Kind,
            ConfigField::Bitrate,
            ConfigField::SampleRate,
            ConfigField::RotateEveryMinutes,
        ]
        .iter()
        .map(|field| serde_json::to_value(field).unwrap())
        .collect();

        assert_eq!(
            names,
            ["kind", "bitrateKbps", "sampleRate", "rotateEveryMinutes"]
        );
    }
}
