#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    pub p50: f64,
    pub p95: f64,
    pub max: f64,
    pub count: usize,
}

/// Nearest-rank percentile: with 20 samples, p95 is the 19th smallest.
pub fn summarize(values: &[f64]) -> Option<Summary> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = |percent: f64| {
        let position = (percent / 100.0 * sorted.len() as f64).ceil() as usize;
        sorted[position.clamp(1, sorted.len()) - 1]
    };
    Some(Summary {
        p50: rank(50.0),
        p95: rank(95.0),
        max: sorted[sorted.len() - 1],
        count: sorted.len(),
    })
}

pub fn frames_for_ms(sample_rate: u32, milliseconds: f64) -> usize {
    (f64::from(sample_rate) * milliseconds / 1000.0).ceil() as usize
}

/// Finds where `window` sits in `reference` (both interleaved) among the frame offsets
/// `grid_origin + k * step` across the whole reference. Only a near-exact match counts: a decoder
/// that resumes after a seek produces the same samples as one that decoded from the start.
pub fn exact_offset(
    reference: &[f32],
    window: &[f32],
    channels: usize,
    grid_origin: i64,
    step: i64,
) -> Option<i64> {
    let reference_frames = (reference.len() / channels) as i64;
    let window_frames = (window.len() / channels) as i64;
    let energy: f64 = window.iter().map(|sample| f64::from(*sample).powi(2)).sum();
    let first = grid_origin.rem_euclid(step);
    (0..)
        .map(|k| first + k * step)
        .take_while(|&offset| offset + window_frames <= reference_frames)
        .map(|offset| {
            let start = offset as usize * channels;
            let error: f64 = reference[start..start + window.len()]
                .iter()
                .zip(window)
                .map(|(expected, actual)| f64::from(expected - actual).powi(2))
                .sum();
            (offset, error)
        })
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .filter(|(_, error)| *error <= energy * 1e-6)
        .map(|(offset, _)| offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(frames: usize, mut seed: u32) -> Vec<f32> {
        (0..2 * frames)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
            })
            .collect()
    }

    #[test]
    fn exact_offset_finds_the_window_anywhere_on_the_grid() {
        let reference = noise(200_000, 12345);
        let true_offset = 7 + 150 * 1152;
        let window = &reference[true_offset * 2..(true_offset + 2_000) * 2];
        assert_eq!(
            exact_offset(&reference, window, 2, 7 + 3 * 1152, 1152),
            Some(true_offset as i64)
        );
    }

    #[test]
    fn exact_offset_rejects_a_window_that_is_not_there() {
        let reference = noise(50_000, 12345);
        let window = noise(2_000, 999);
        assert_eq!(exact_offset(&reference, &window, 2, 0, 1152), None);
    }

    #[test]
    fn nearest_rank_percentiles() {
        let values: Vec<f64> = (1..=20).rev().map(f64::from).collect();
        let summary = summarize(&values).unwrap();
        assert_eq!(summary.p50, 10.0);
        assert_eq!(summary.p95, 19.0);
        assert_eq!(summary.max, 20.0);
        assert_eq!(summary.count, 20);
    }

    #[test]
    fn single_value_is_every_percentile() {
        let summary = summarize(&[7.0]).unwrap();
        assert_eq!((summary.p50, summary.p95, summary.max), (7.0, 7.0, 7.0));
    }

    #[test]
    fn empty_input_has_no_summary() {
        assert!(summarize(&[]).is_none());
    }

    #[test]
    fn frames_round_up() {
        assert_eq!(frames_for_ms(44_100, 100.0), 4_410);
        assert_eq!(frames_for_ms(48_000, 0.01), 1);
    }
}
