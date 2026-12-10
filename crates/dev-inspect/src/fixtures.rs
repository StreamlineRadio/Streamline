//! The audio fixtures in `fixtures/audio`, and a helper that puts them in a test run's library.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// A fixture with known silence before and after its audio.
pub struct SilenceFixture {
    /// The path under `fixtures/audio`.
    pub name: &'static str,
    /// Where the audio starts. 0 for an all-silent file.
    pub cue_in_ms: u32,
    /// Where the audio ends. The duration for an all-silent file.
    pub cue_out_ms: u32,
}

/// The silence fixtures. `fixtures/audio/silence/README.md` describes what is in them.
pub const SILENCE_FIXTURES: [SilenceFixture; 3] = [
    SilenceFixture {
        name: "silence/edges.flac",
        cue_in_ms: 500,
        cue_out_ms: 2500,
    },
    SilenceFixture {
        name: "silence/edges.mp3",
        cue_in_ms: 500,
        cue_out_ms: 2500,
    },
    SilenceFixture {
        name: "silence/silent.flac",
        cue_in_ms: 0,
        cue_out_ms: 3000,
    },
];

/// The `fixtures/audio` folder of this checkout.
pub fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio")
}

/// Copies the named fixtures into `library_dir`, the music folder of a test run, keeping their
/// subfolders. Returns the paths of the copies. Names are paths under `fixtures/audio`.
pub fn load_into(library_dir: &Path, names: &[&str]) -> io::Result<Vec<PathBuf>> {
    names
        .iter()
        .map(|name| {
            let relative = Path::new(name);
            let inside_fixtures = !name.is_empty()
                && relative
                    .components()
                    .all(|component| matches!(component, Component::Normal(_)));
            if !inside_fixtures {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("not a fixture name: {name:?}"),
                ));
            }
            let copy = library_dir.join(relative);
            if let Some(parent) = copy.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(fixtures_dir().join(relative), &copy)?;
            Ok(copy)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::ErrorKind;

    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::errors::Error as DecodeError;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    use super::*;

    const SILENCE_THRESHOLD: f32 = 0.003_162_3;

    struct Decoded {
        samples: Vec<f32>,
        sample_rate: u32,
        channels: usize,
    }

    fn decode(path: &Path) -> Decoded {
        let stream =
            MediaSourceStream::new(Box::new(File::open(path).unwrap()), Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
            hint.with_extension(extension);
        }
        let mut format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .unwrap();
        let track = format.default_track(TrackType::Audio).unwrap();
        let track_id = track.id;
        let params = track.codec_params.as_ref().unwrap().audio().unwrap();
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())
            .unwrap();
        let mut decoded = Decoded {
            samples: Vec::new(),
            sample_rate: 0,
            channels: 0,
        };
        let mut packet_samples = Vec::new();
        while let Some(packet) = format.next_packet().unwrap() {
            if packet.track_id != track_id {
                continue;
            }
            match decoder.decode(&packet) {
                Ok(buffer) => {
                    decoded.sample_rate = buffer.spec().rate();
                    decoded.channels = buffer.spec().channels().count();
                    buffer.copy_to_vec_interleaved(&mut packet_samples);
                    decoded.samples.extend_from_slice(&packet_samples);
                }
                Err(DecodeError::DecodeError(_)) => continue,
                Err(err) => panic!("{}: {err}", path.display()),
            }
        }
        decoded
    }

    fn frame_to_ms(frame: usize, sample_rate: u32) -> f64 {
        frame as f64 * 1000.0 / f64::from(sample_rate)
    }

    #[test]
    fn silence_fixtures_have_the_stated_cues() {
        for fixture in SILENCE_FIXTURES {
            let decoded = decode(&fixtures_dir().join(fixture.name));
            let frames = decoded.samples.len() / decoded.channels;
            let loud_frame = |index: &usize| {
                decoded.samples[index * decoded.channels..(index + 1) * decoded.channels]
                    .iter()
                    .any(|sample| sample.abs() > SILENCE_THRESHOLD)
            };
            let first_loud = (0..frames).find(loud_frame);
            let last_loud = (0..frames).rev().find(loud_frame);
            let (cue_in, cue_out) = match (first_loud, last_loud) {
                (Some(first), Some(last)) => (
                    frame_to_ms(first, decoded.sample_rate),
                    frame_to_ms(last + 1, decoded.sample_rate),
                ),
                _ => (0.0, frame_to_ms(frames, decoded.sample_rate)),
            };
            assert!(
                (cue_in - f64::from(fixture.cue_in_ms)).abs() < 1.0,
                "{}: audio starts at {cue_in} ms",
                fixture.name
            );
            assert!(
                (cue_out - f64::from(fixture.cue_out_ms)).abs() < 1.0,
                "{}: audio ends at {cue_out} ms",
                fixture.name
            );
        }
    }

    #[test]
    fn load_into_copies_fixtures_and_keeps_their_folders() {
        let library = tempfile::tempdir().unwrap();
        let names = ["mp3-cbr.mp3", "silence/edges.flac"];

        let copies = load_into(library.path(), &names).unwrap();

        assert_eq!(
            copies,
            vec![
                library.path().join("mp3-cbr.mp3"),
                library.path().join("silence/edges.flac"),
            ]
        );
        for (name, copy) in names.iter().zip(&copies) {
            assert_eq!(
                std::fs::read(copy).unwrap(),
                std::fs::read(fixtures_dir().join(name)).unwrap()
            );
        }
    }

    #[test]
    fn load_into_refuses_paths_outside_the_fixtures() {
        let library = tempfile::tempdir().unwrap();
        for name in ["../README.md", "/etc/hostname", ""] {
            let err = load_into(library.path(), &[name]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::InvalidInput, "{name}");
        }
    }

    #[test]
    fn load_into_fails_on_a_missing_fixture() {
        let library = tempfile::tempdir().unwrap();
        let err = load_into(library.path(), &["missing.mp3"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
    }
}
