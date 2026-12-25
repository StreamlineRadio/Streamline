use std::time::{Duration, Instant};

/// How often an instance may do something: a number of times at once, and one more every second after
/// that.
pub(crate) struct Allowance {
    at_once: u32,
    left: u32,
    /// Up to when the seconds are in `left`.
    counted: Instant,
}

impl Allowance {
    pub(crate) fn new(at_once: u32) -> Self {
        Allowance {
            at_once,
            left: at_once,
            counted: Instant::now(),
        }
    }

    /// Whether it may, which counts as once.
    pub(crate) fn take(&mut self) -> bool {
        self.take_at(Instant::now())
    }

    fn take_at(&mut self, now: Instant) -> bool {
        let seconds = now.duration_since(self.counted).as_secs();
        self.counted += Duration::from_secs(seconds);
        let more = u32::try_from(seconds).unwrap_or(u32::MAX);
        self.left = self.left.saturating_add(more).min(self.at_once);
        let may = self.left > 0;
        self.left -= u32::from(may);
        may
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_gives_a_number_at_once_and_then_one_every_second() {
        let mut allowance = Allowance::new(3);
        let start = allowance.counted;
        let mut taken = |seconds: f64, asked: usize| {
            let now = start + Duration::from_secs_f64(seconds);
            (0..asked).filter(|_| allowance.take_at(now)).count()
        };

        assert_eq!(taken(0.0, 5), 3);
        assert_eq!(taken(0.9, 5), 0);
        assert_eq!(taken(1.8, 5), 1);
        assert_eq!(taken(2.1, 5), 1, "the part of a second counts too");
        assert_eq!(taken(1_000.0, 5), 3, "they don't pile up");
    }
}
