//! Option (a): a deck opens the file, probes it, decodes the first X ms and is ready. The rest
//! streams in behind playback. `preload` is option (c) for comparison.

use std::time::Instant;

use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};
use symphonia_adapter_libopus::OpusDecoder;

use crate::BenchResult;
use crate::stats::frames_for_ms;

/// Symphonia's decoders plus libopus, which Symphonia lacks.
pub fn codec_registry() -> CodecRegistry {
    let mut registry = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut registry);
    registry.register_audio_decoder::<OpusDecoder>();
    registry
}

/// Symphonia's accurate MP3 seek parses every frame header from the start of the file, so MP3
/// seeks coarse (a byte offset from the average bitrate). Every other format has an index or can
/// bisect, so it seeks accurately.
pub fn seek_mode_for(extension: Option<&str>) -> SeekMode {
    match extension {
        Some(extension) if extension.eq_ignore_ascii_case("mp3") => SeekMode::Coarse,
        _ => SeekMode::Accurate,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LoadTimings {
    pub probe_ms: f64,
    pub decoder_ms: f64,
    pub first_audio_ms: f64,
}

pub struct DeckSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    pub sample_rate: u32,
    pub channels: usize,
    pub duration_secs: Option<f64>,
    scratch: Vec<f32>,
}

pub struct Loaded {
    pub source: DeckSource,
    pub ready: Vec<f32>,
    pub timings: LoadTimings,
}

impl Loaded {
    pub fn ready_frames(&self) -> usize {
        self.ready.len() / self.source.channels
    }
}

pub struct Seeked {
    pub position_secs: f64,
    pub ms: f64,
}

pub struct Preloaded {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: usize,
}

fn elapsed_ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// Opens, probes and decodes until `ready_ms` of audio is in `ready`: the deck's `isReady`.
pub fn load(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    codecs: &CodecRegistry,
    ready_ms: f64,
) -> BenchResult<Loaded> {
    let started = Instant::now();
    let (mut source, mut timings) = DeckSource::open(media, extension, codecs, started)?;
    let mut ready = Vec::new();
    source.decode_frames(frames_for_ms(source.sample_rate, ready_ms), &mut ready)?;
    timings.first_audio_ms = elapsed_ms(started);
    Ok(Loaded {
        source,
        ready,
        timings,
    })
}

/// Decodes the whole file into memory.
pub fn preload(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    codecs: &CodecRegistry,
) -> BenchResult<Preloaded> {
    let (mut source, _) = DeckSource::open(media, extension, codecs, Instant::now())?;
    let mut samples = Vec::new();
    while let Some(packet) = source.decode_packet()? {
        samples.extend_from_slice(packet);
    }
    Ok(Preloaded {
        samples,
        sample_rate: source.sample_rate,
        channels: source.channels,
    })
}

/// Decodes the whole file and drops the audio, like the analysis pass. Returns the frame count.
pub fn decode_to_end(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
    codecs: &CodecRegistry,
) -> BenchResult<usize> {
    let (mut source, _) = DeckSource::open(media, extension, codecs, Instant::now())?;
    let mut frames = 0;
    while let Some(packet) = source.decode_packet()? {
        frames += packet.len() / source.channels;
    }
    Ok(frames)
}

impl DeckSource {
    fn open(
        media: Box<dyn MediaSource>,
        extension: Option<&str>,
        codecs: &CodecRegistry,
        started: Instant,
    ) -> BenchResult<(DeckSource, LoadTimings)> {
        let stream = MediaSourceStream::new(media, Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let format = symphonia::default::get_probe().probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;
        let probe_ms = elapsed_ms(started);

        let track = format
            .default_track(TrackType::Audio)
            .ok_or("no audio track")?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or("no audio codec parameters")?;
        let decoder = codecs.make_audio_decoder(params, &AudioDecoderOptions::default())?;
        let sample_rate = params.sample_rate.ok_or("unknown sample rate")?;
        let channels = params
            .channels
            .as_ref()
            .map_or(2, |channels| channels.count());
        let track_id = track.id;
        let time_base = track.time_base;
        let duration_secs = track
            .num_frames
            .map(|frames| frames as f64 / f64::from(sample_rate));
        let decoder_ms = elapsed_ms(started);

        let source = DeckSource {
            format,
            decoder,
            track_id,
            time_base,
            sample_rate,
            channels,
            duration_secs,
            scratch: Vec::new(),
        };
        let timings = LoadTimings {
            probe_ms,
            decoder_ms,
            first_audio_ms: 0.0,
        };
        Ok((source, timings))
    }

    /// Decodes the next packet of the track. Returns its interleaved samples, or `None` at the end.
    pub fn decode_packet(&mut self) -> BenchResult<Option<&[f32]>> {
        loop {
            let packet = match self.format.next_packet()? {
                Some(packet) => packet,
                None => return Ok(None),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    self.sample_rate = decoded.spec().rate();
                    self.channels = decoded.spec().channels().count();
                    decoded.copy_to_vec_interleaved(&mut self.scratch);
                    return Ok(Some(&self.scratch));
                }
                Err(DecodeError::DecodeError(_)) => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    /// Appends at least `frames` frames to `out`, fewer at the end of the file.
    pub fn decode_frames(&mut self, frames: usize, out: &mut Vec<f32>) -> BenchResult<()> {
        let target = out.len() + frames * self.channels;
        while out.len() < target {
            match self.decode_packet()? {
                Some(packet) => out.extend_from_slice(packet),
                None => break,
            }
        }
        Ok(())
    }

    /// Seeks, then decodes `ready_ms` from the new position into the emptied `out`.
    pub fn seek_until_ready(
        &mut self,
        seconds: f64,
        mode: SeekMode,
        ready_ms: f64,
        out: &mut Vec<f32>,
    ) -> BenchResult<Seeked> {
        let started = Instant::now();
        out.clear();
        let time = Time::try_from_secs_f64(seconds).ok_or("seek time out of range")?;
        let seeked = self.format.seek(
            mode,
            SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            },
        )?;
        self.decoder.reset();

        let actual_secs = self.seconds_of(seeked.actual_ts);
        let mut position_secs = actual_secs;
        if mode == SeekMode::Accurate {
            let required_secs = self.seconds_of(seeked.required_ts);
            let skip_frames =
                ((required_secs - actual_secs) * f64::from(self.sample_rate)).round() as usize;
            self.skip_frames(skip_frames, out)?;
            position_secs = actual_secs + skip_frames as f64 / f64::from(self.sample_rate);
        }
        let ready_frames = frames_for_ms(self.sample_rate, ready_ms);
        let missing_frames = ready_frames.saturating_sub(out.len() / self.channels);
        self.decode_frames(missing_frames, out)?;
        Ok(Seeked {
            position_secs,
            ms: elapsed_ms(started),
        })
    }

    /// Decodes and drops `frames` frames; the rest of the last packet goes to `out`.
    fn skip_frames(&mut self, frames: usize, out: &mut Vec<f32>) -> BenchResult<()> {
        let mut to_skip = frames * self.channels;
        while to_skip > 0 {
            let Some(packet) = self.decode_packet()? else {
                break;
            };
            if packet.len() > to_skip {
                out.extend_from_slice(&packet[to_skip..]);
                to_skip = 0;
            } else {
                to_skip -= packet.len();
            }
        }
        Ok(())
    }

    fn seconds_of(&self, timestamp: Timestamp) -> f64 {
        match self.time_base.and_then(|base| base.calc_time(timestamp)) {
            Some(time) => time.as_secs_f64(),
            None => timestamp.get() as f64 / f64::from(self.sample_rate),
        }
    }
}
