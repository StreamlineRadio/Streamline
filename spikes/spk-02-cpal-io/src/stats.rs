#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallbackRecord {
    pub frames: u32,
    pub callback_ns: u64,
    pub device_ns: u64,
    pub wall_ns: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Output,
    Input,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Percentiles {
    pub min: f64,
    pub p50: f64,
    pub p99: f64,
    pub max: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub callbacks: usize,
    pub frame_sizes: Vec<(u32, usize)>,
    pub interval_ms: Option<Percentiles>,
    pub latency_ms: Option<Percentiles>,
    pub rate_ppm: Option<f64>,
}

pub fn percentiles(values: &mut [f64]) -> Option<Percentiles> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let rank = |percent: f64| {
        let index = (percent / 100.0 * values.len() as f64).ceil() as usize;
        values[index.saturating_sub(1)]
    };
    Some(Percentiles {
        min: values[0],
        p50: rank(50.0),
        p99: rank(99.0),
        max: values[values.len() - 1],
    })
}

pub fn summarize(
    records: &[CallbackRecord],
    direction: Direction,
    nominal_rate: u32,
    warmup_ns: u64,
) -> Summary {
    let mut frame_sizes: Vec<(u32, usize)> = Vec::new();
    for record in records {
        match frame_sizes
            .iter_mut()
            .find(|(frames, _)| *frames == record.frames)
        {
            Some((_, count)) => *count += 1,
            None => frame_sizes.push((record.frames, 1)),
        }
    }
    frame_sizes.sort_unstable();

    let mut intervals: Vec<f64> = records
        .windows(2)
        .map(|pair| (pair[1].wall_ns as f64 - pair[0].wall_ns as f64) / 1e6)
        .collect();
    let mut latencies: Vec<f64> = records
        .iter()
        .map(|record| {
            let delta = record.device_ns as f64 - record.callback_ns as f64;
            match direction {
                Direction::Output => delta / 1e6,
                Direction::Input => -delta / 1e6,
            }
        })
        .collect();

    Summary {
        callbacks: records.len(),
        frame_sizes,
        interval_ms: percentiles(&mut intervals),
        latency_ms: percentiles(&mut latencies),
        rate_ppm: rate_ppm(records, nominal_rate, warmup_ns),
    }
}

const MIN_RATE_POINTS: usize = 10;

/// Least-squares slope of frames delivered against the stream clock, as parts per million
/// away from the nominal rate. Callbacks in the first `warmup_ns` are skipped because
/// output streams prefill their buffer in a burst.
fn rate_ppm(records: &[CallbackRecord], nominal_rate: u32, warmup_ns: u64) -> Option<f64> {
    let start_ns = records.first()?.callback_ns.saturating_add(warmup_ns);
    let kept: Vec<&CallbackRecord> = records
        .iter()
        .filter(|record| record.callback_ns >= start_ns)
        .collect();
    if kept.len() < MIN_RATE_POINTS {
        return None;
    }
    let origin_ns = kept[0].callback_ns;
    let mut cumulative_frames = 0.0;
    let points: Vec<(f64, f64)> = kept
        .iter()
        .map(|record| {
            let point = (
                (record.callback_ns - origin_ns) as f64 / 1e9,
                cumulative_frames,
            );
            cumulative_frames += f64::from(record.frames);
            point
        })
        .collect();
    let count = points.len() as f64;
    let mean_seconds = points.iter().map(|(x, _)| x).sum::<f64>() / count;
    let mean_frames = points.iter().map(|(_, y)| y).sum::<f64>() / count;
    let covariance: f64 = points
        .iter()
        .map(|(x, y)| (x - mean_seconds) * (y - mean_frames))
        .sum();
    let variance: f64 = points.iter().map(|(x, _)| (x - mean_seconds).powi(2)).sum();
    if variance == 0.0 {
        return None;
    }
    let frames_per_second = covariance / variance;
    Some((frames_per_second / f64::from(nominal_rate) - 1.0) * 1e6)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn steady(count: usize, frames: u32, latency_ns: u64, rate: f64) -> Vec<CallbackRecord> {
        let period_ns = frames as f64 / rate * 1e9;
        (0..count)
            .map(|i| {
                let callback_ns = (i as f64 * period_ns) as u64 + 10_000_000;
                CallbackRecord {
                    frames,
                    callback_ns,
                    device_ns: callback_ns + latency_ns,
                    wall_ns: callback_ns,
                }
            })
            .collect()
    }

    #[test]
    fn percentiles_of_empty_is_none() {
        assert_eq!(percentiles(&mut []), None);
    }

    #[test]
    fn percentiles_use_nearest_rank() {
        let mut values: Vec<f64> = (1..=100).map(f64::from).collect();
        values.reverse();
        let result = percentiles(&mut values).unwrap();
        assert_eq!(result.min, 1.0);
        assert_eq!(result.p50, 50.0);
        assert_eq!(result.p99, 99.0);
        assert_eq!(result.max, 100.0);
    }

    #[test]
    fn summary_counts_frame_sizes_sorted() {
        let mut records = steady(3, 256, 0, RATE as f64);
        records.extend(steady(2, 128, 0, RATE as f64));
        let summary = summarize(&records, Direction::Output, RATE, 0);
        assert_eq!(summary.callbacks, 5);
        assert_eq!(summary.frame_sizes, vec![(128, 2), (256, 3)]);
    }

    #[test]
    fn output_latency_is_playback_minus_callback() {
        let records = steady(100, 256, 12_500_000, RATE as f64);
        let latency = summarize(&records, Direction::Output, RATE, 0)
            .latency_ms
            .unwrap();
        assert!((latency.p50 - 12.5).abs() < 1e-9);
    }

    #[test]
    fn input_latency_is_callback_minus_capture() {
        let mut records = steady(100, 256, 0, RATE as f64);
        for record in &mut records {
            record.device_ns = record.callback_ns - 4_000_000;
        }
        let latency = summarize(&records, Direction::Input, RATE, 0)
            .latency_ms
            .unwrap();
        assert!((latency.p50 - 4.0).abs() < 1e-9);
    }

    #[test]
    fn interval_uses_wall_clock() {
        let records = steady(100, 480, 0, RATE as f64);
        let interval = summarize(&records, Direction::Output, RATE, 0)
            .interval_ms
            .unwrap();
        assert!((interval.p50 - 10.0).abs() < 1e-3);
    }

    #[test]
    fn rate_ppm_is_zero_for_nominal_clock() {
        let records = steady(2_000, 256, 0, RATE as f64);
        let ppm = summarize(&records, Direction::Output, RATE, 0)
            .rate_ppm
            .unwrap();
        assert!(ppm.abs() < 1.0, "ppm was {ppm}");
    }

    #[test]
    fn rate_ppm_detects_fast_device() {
        let records = steady(2_000, 256, 0, RATE as f64 * (1.0 + 100e-6));
        let ppm = summarize(&records, Direction::Output, RATE, 0)
            .rate_ppm
            .unwrap();
        assert!((ppm - 100.0).abs() < 1.0, "ppm was {ppm}");
    }

    #[test]
    fn rate_ignores_warmup_burst() {
        let mut records = steady(2_000, 256, 0, RATE as f64);
        for record in records.iter_mut().take(4) {
            record.callback_ns = 10_000_000;
        }
        let ppm = summarize(&records, Direction::Output, RATE, 50_000_000)
            .rate_ppm
            .unwrap();
        assert!(ppm.abs() < 1.0, "ppm was {ppm}");
    }

    #[test]
    fn rate_needs_enough_callbacks() {
        let records = steady(2, 256, 0, RATE as f64);
        assert_eq!(
            summarize(&records, Direction::Output, RATE, 0).rate_ppm,
            None
        );
    }
}
