use std::fs;
use std::sync::Arc;

use peak_alloc::PeakAlloc;
use streamline_media::{ReadGate, analyze};

#[global_allocator]
static ALLOCATOR: PeakAlloc = PeakAlloc;

const SAMPLE_RATE: u32 = 8_000;
const HOUR: u32 = 3_600;

/// An hour of a tone in an 8-bit mono WAV file, which decodes to 115 MB of samples.
fn hour_long_wav() -> Vec<u8> {
    let data_bytes = HOUR * SAMPLE_RATE;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data_bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(SAMPLE_RATE.to_le_bytes());
    wav.extend(SAMPLE_RATE.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(8_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data_bytes.to_le_bytes());
    wav.extend([128, 198, 228, 198, 128, 58, 28, 58].repeat(data_bytes as usize / 8));
    wav
}

#[test]
fn an_analysis_of_an_hour_stays_within_4_mb() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("hour.wav");
    fs::write(&path, hour_long_wav()).unwrap();
    let before = ALLOCATOR.current_usage();
    ALLOCATOR.reset_peak_usage();

    let analysis = analyze(&path, &Arc::new(ReadGate::new()), || false).unwrap();

    let peak = ALLOCATOR.peak_usage() - before;
    assert!(analysis.loudness.integrated_lufs.is_some());
    assert_eq!(analysis.cue_points.out_ms, 3_600_000);
    assert!(peak <= 4 * 1024 * 1024, "{peak} bytes");
}
