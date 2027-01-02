use std::time::{Duration, Instant};

/// How much something may do: an amount at once, and then so much more every second.
pub(crate) struct Allowance {
    at_once: u32,
    per_second: u32,
    left: u32,
    /// Up to when the seconds are in `left`.
    counted: Instant,
}

impl Allowance {
    pub(crate) fn new(at_once: u32, per_second: u32) -> Self {
        Allowance {
            at_once,
            per_second,
            left: at_once,
            counted: Instant::now(),
        }
    }

    /// Whether there is so much left, and then it is gone.
    pub(crate) fn take(&mut self, amount: u32) -> bool {
        self.take_at(amount, Instant::now())
    }

    pub(crate) fn has(&mut self, amount: u32) -> bool {
        self.has_at(amount, Instant::now())
    }

    /// When there is more, after it had too little.
    pub(crate) fn more_at(&self) -> Instant {
        self.counted + Duration::from_secs(1)
    }

    fn take_at(&mut self, amount: u32, now: Instant) -> bool {
        let has = self.has_at(amount, now);
        if has {
            self.left -= amount;
        }
        has
    }

    fn has_at(&mut self, amount: u32, now: Instant) -> bool {
        let seconds = now.duration_since(self.counted).as_secs();
        self.counted += Duration::from_secs(seconds);
        let more = u32::try_from(seconds).unwrap_or(u32::MAX);
        let more = more.saturating_mul(self.per_second);
        self.left = self.left.saturating_add(more).min(self.at_once);
        self.left >= amount
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_gives_an_amount_at_once_and_then_some_every_second() {
        let mut allowance = Allowance::new(30, 10);
        let start = allowance.counted;
        let mut taken = |seconds: f64, asked: usize| {
            let now = start + Duration::from_secs_f64(seconds);
            (0..asked).filter(|_| allowance.take_at(10, now)).count()
        };

        assert_eq!(taken(0.0, 5), 3);
        assert_eq!(taken(0.9, 5), 0);
        assert_eq!(taken(1.8, 5), 1);
        assert_eq!(taken(2.1, 5), 1, "the part of a second counts too");
        assert_eq!(taken(1_000.0, 5), 3, "they don't pile up");
    }

    #[test]
    fn it_takes_nothing_when_it_has_too_little() {
        let mut allowance = Allowance::new(10, 0);

        assert!(allowance.take(6));
        assert!(!allowance.take(5));
        assert!(allowance.take(4));
        assert!(!allowance.take(1));
    }
}
