//! Tells when audio was on the clock of the computer, and at which frame a new file starts there.

use std::ops::Range;

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, ZonedDateTime};

use crate::encoder::INPUT_SAMPLE_RATE;

/// Gives the date and the time where the computer is.
pub type Clock = Box<dyn FnMut() -> ZonedDateTime + Send>;

/// A clock that goes this much from one block to the next, on top of the audio, was set to another
/// time. Less is a clock that is put right, or audio that came late.
const MOST_CORRECTION: SignedDuration = SignedDuration::from_secs(10);
/// A file can start this long after its mark when the clock was set. The change to summer or winter
/// time comes right at a mark of the new time, and audio can come a little later than that.
const LATEST_START: SignedDuration = SignedDuration::from_millis(500);

pub(crate) struct RecordingClock {
    clock: Clock,
    /// The seconds from one mark to the next. `None` when no file starts on the clock.
    every: Option<i64>,
    /// Where the next file starts.
    next_mark: DateTime,
    /// The moment of the first frame of all, as the last block has it.
    first_frame: Option<DateTime>,
}

/// The moments in a block of input.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct BlockTime {
    pub(crate) starts: DateTime,
    /// The frame of the block that a new file starts at, and its moment.
    pub(crate) next_file: Option<(u64, DateTime)>,
}

impl RecordingClock {
    pub(crate) fn new(clock: Clock, every: Option<i64>) -> Self {
        Self {
            clock,
            every,
            next_mark: DateTime::MAX,
            first_frame: None,
        }
    }

    /// For the block that was just taken from the ring. `block` has the numbers of its frames, and
    /// `written` is how many the ring got so far. Both count what the ring dropped too.
    ///
    /// The frame that the ring got last is from now, and every other one is as much older as there
    /// is audio between them. So it doesn't matter how long the block waited in the ring, and the
    /// sound can go a little faster or slower than the clock.
    pub(crate) fn time_of(&mut self, block: Range<u64>, written: u64) -> BlockTime {
        let now = (self.clock)();
        let starts = now.datetime() - length(written - block.start);
        let first_frame = starts - length(block.start);
        let before = self.first_frame.replace(first_frame);
        let Some(every) = self.every else {
            return BlockTime {
                starts,
                next_file: None,
            };
        };
        let time_zone = now.time_zone();
        match before {
            None => self.next_mark = mark_after(starts, every, time_zone),
            Some(before) if first_frame.duration_since(before).abs() > MOST_CORRECTION => {
                self.next_mark = mark_after(starts - LATEST_START, every, time_zone);
            }
            Some(_) => {}
        }
        let moment = self.next_mark.max(starts);
        let frame = frames(moment.duration_since(starts));
        let next_file = (frame < block.end - block.start).then(|| {
            self.next_mark = mark_after(moment, every, time_zone);
            (frame, moment)
        });
        BlockTime { starts, next_file }
    }
}

/// The first multiple of `every` seconds since midnight that comes after `moment`, or the next
/// midnight when that is sooner. When summer time starts at midnight, the day starts at 01:00, and
/// that is a mark in place of its midnight.
fn mark_after(moment: DateTime, every: i64, time_zone: &TimeZone) -> DateTime {
    const DAY: i64 = 24 * 3_600;
    if let Ok(day) = moment.date().to_zoned_datetime(time_zone.clone())
        && moment < day.datetime()
    {
        return day.datetime();
    }
    let midnight = moment.start_of_day();
    let seconds = moment.duration_since(midnight).as_secs();
    let mark = (seconds / every + 1) * every;
    midnight + SignedDuration::from_secs(mark.min(DAY))
}

fn length(frames: u64) -> SignedDuration {
    SignedDuration::from_secs_f64(frames as f64 / f64::from(INPUT_SAMPLE_RATE))
}

fn frames(length: SignedDuration) -> u64 {
    (length.as_secs_f64() * f64::from(INPUT_SAMPLE_RATE)).round() as u64
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use jiff::ToSpan;
    use jiff::civil::date;

    use super::*;

    const RATE: u64 = INPUT_SAMPLE_RATE as u64;
    /// 100 ms.
    const BLOCK: u64 = RATE / 10;

    /// A computer that records, with a clock that goes as fast as its audio comes in.
    struct Computer {
        now: Arc<Mutex<ZonedDateTime>>,
        clock: RecordingClock,
        /// The frames that the encoder took, and those that wait for it.
        taken: u64,
        waiting: u64,
        /// The first frame of each file but the first one, and the moment that the file gets.
        files: Vec<(u64, DateTime)>,
    }

    impl Computer {
        /// `start` is a time in Amsterdam.
        fn new(start: DateTime, every_minutes: i64) -> Self {
            Self::new_in("Europe/Amsterdam", start, every_minutes)
        }

        fn new_in(time_zone: &str, start: DateTime, every_minutes: i64) -> Self {
            let now = Arc::new(Mutex::new(start.in_tz(time_zone).unwrap()));
            let clock = Arc::clone(&now);
            Self {
                now,
                clock: RecordingClock::new(
                    Box::new(move || clock.lock().unwrap().clone()),
                    Some(60 * every_minutes),
                ),
                taken: 0,
                waiting: 0,
                files: Vec::new(),
            }
        }

        fn wait(&self, time: SignedDuration) {
            let mut now = self.now.lock().unwrap();
            *now = &*now + time;
        }

        /// The encoder takes the next block. The clock doesn't move.
        fn take(&mut self, frames: u64) {
            let block = self.taken..self.taken + frames;
            self.taken = block.end;
            let time = self.clock.time_of(block.clone(), block.end + self.waiting);
            if let Some((frame, moment)) = time.next_file {
                assert!(frame < frames);
                self.files.push((block.start + frame, moment));
            }
        }

        fn record_in_blocks_of(&mut self, frames: u64, seconds: u64) {
            for _ in 0..seconds * RATE / frames {
                self.wait(SignedDuration::from_micros((frames * 125 / 6) as i64));
                self.take(frames);
            }
        }

        fn record(&mut self, seconds: u64) {
            self.record_in_blocks_of(BLOCK, seconds);
        }

        /// As somebody does who sets the clock.
        fn set(&self, to: DateTime) {
            let mut now = self.now.lock().unwrap();
            *now = to.to_zoned_datetime(now.time_zone().clone()).unwrap();
        }

        /// The moments of the files, in one line.
        fn times(&self) -> String {
            self.times_as("%H:%M")
        }

        fn times_as(&self, format: &str) -> String {
            let times = self.files.iter().map(|(_, moment)| {
                assert_eq!(moment.subsec_nanosecond(), 0, "{moment}");
                assert_eq!(moment.second(), 0, "{moment}");
                moment.strftime(format).to_string()
            });
            times.collect::<Vec<_>>().join(" ")
        }
    }

    fn january(day: i8, hour: i8, minute: i8, second: i8) -> DateTime {
        date(2027, 1, day).at(hour, minute, second, 0)
    }

    #[test]
    fn files_start_at_every_multiple_since_midnight_and_at_midnight() {
        const SECONDS: u64 = 60 * 3_600;
        // More than a day is a day: midnight always starts one.
        for every_minutes in [1, 7, 15, 60, 90, 1_440, 1_500, 10_000] {
            let start = january(2, 22, 10, 17);
            let mut computer = Computer::new(start, every_minutes);

            computer.record_in_blocks_of(7 * RATE, SECONDS);

            let mut minute = january(2, 22, 11, 0);
            let mut expected = Vec::new();
            while minute < start + (SECONDS as i64).seconds() {
                let since_midnight = 60 * i64::from(minute.hour()) + i64::from(minute.minute());
                if since_midnight % every_minutes == 0 {
                    let seconds = minute.duration_since(start).as_secs() as u64;
                    expected.push((seconds * RATE, minute));
                }
                minute += 1.minute();
            }
            assert!(!expected.is_empty());
            assert!(computer.files == expected, "{every_minutes} minutes");
        }
    }

    #[test]
    fn a_short_rest_of_the_day_is_a_file_of_its_own() {
        let mut computer = Computer::new(january(2, 23, 50, 0), 7);

        computer.record(20 * 60);

        assert_eq!(computer.times(), "23:55 00:00 00:07");
    }

    #[test]
    fn the_first_file_ends_at_the_next_mark_however_close_it_is() {
        let hour = january(2, 15, 0, 0);
        let millisecond = SignedDuration::from_millis(1);
        for (start, first_file) in [
            (hour - millisecond, millisecond),
            (hour, SignedDuration::from_hours(1)),
            (
                hour + millisecond,
                SignedDuration::from_hours(1) - millisecond,
            ),
        ] {
            let mut computer = Computer::new(start, 60);

            computer.record(3_601);

            let (frame, moment) = computer.files[0];
            assert_eq!(moment, start + first_file, "{start}");
            let milliseconds = first_file.as_millis() as u64;
            assert_eq!(frame, milliseconds * RATE / 1_000, "{start}");
        }
    }

    #[test]
    fn in_spring_the_files_go_on_at_the_marks_after_the_hour_that_is_not_there() {
        for (every_minutes, times) in [
            (60, "01:00 03:00 04:00"),
            (90, "01:30 03:00"),
            (15, "01:30 01:45 03:00 03:15 03:30 03:45 04:00 04:15"),
            (7, "01:31 01:38 01:45 01:52 01:59 03:02 03:09 03:16"),
        ] {
            let start = date(2027, 3, 28).at(0, 59, 0, 0);
            let mut computer = Computer::new(start, every_minutes);

            computer.record(9_000);

            let all = computer.times();
            assert!(all.contains(times), "{every_minutes} minutes: {all}");
            assert!(!all.contains("02:"), "{every_minutes} minutes: {all}");
        }
    }

    #[test]
    fn in_autumn_the_hour_that_comes_twice_has_its_files_twice() {
        for (every_minutes, times) in [
            (60, "01:00 02:00 02:00 03:00 04:00"),
            (90, "01:30 03:00"),
            (
                15,
                "01:45 02:00 02:15 02:30 02:45 02:00 02:15 02:30 02:45 03:00",
            ),
            (7, "02:41 02:48 02:55 02:06 02:13 02:20"),
        ] {
            let start = date(2027, 10, 31).at(0, 59, 0, 0);
            let mut computer = Computer::new(start, every_minutes);

            computer.record(4 * 3_600 + 120);

            let all = computer.times();
            assert!(all.contains(times), "{every_minutes} minutes: {all}");
        }
    }

    /// In Cairo it is 01:00 after 23:59 on that day. In Apia, 30 December was not there at all.
    #[test]
    fn a_day_without_a_midnight_starts_a_file_with_its_first_moment() {
        let cairo = ("Africa/Cairo", date(2026, 4, 23).at(20, 0, 0, 0));
        let apia = ("Pacific/Apia", date(2011, 12, 29).at(20, 0, 0, 0));
        for ((time_zone, start), every_minutes, hours, files) in [
            (cairo, 1_440, 52, "24/01:00 25/00:00 26/00:00"),
            (
                cairo,
                420,
                28,
                "23/21:00 24/01:00 24/07:00 24/14:00 24/21:00 25/00:00",
            ),
            (cairo, 90, 7, "23/21:00 23/22:30 24/01:00 24/01:30 24/03:00"),
            (cairo, 60, 6, "23/21:00 23/22:00 23/23:00 24/01:00 24/02:00"),
            (apia, 1_440, 29, "31/00:00 01/00:00"),
            (apia, 420, 12, "29/21:00 31/00:00 31/07:00"),
            (apia, 60, 6, "29/21:00 29/22:00 29/23:00 31/00:00 31/01:00"),
        ] {
            let mut computer = Computer::new_in(time_zone, start, every_minutes);

            computer.record_in_blocks_of(7 * RATE, hours * 3_600);

            let case = format!("{time_zone}, {every_minutes} minutes");
            assert_eq!(computer.times_as("%d/%H:%M"), files, "{case}");
            let start = start.in_tz(time_zone).unwrap();
            for (frame, moment) in computer.files {
                let recorded = start.duration_until(&moment.in_tz(time_zone).unwrap());
                assert_eq!(frame, recorded.as_secs() as u64 * RATE, "{case}: {moment}");
            }
        }
    }

    /// On the Azores it is 00:00 again after 00:59, as the hour that comes twice in Amsterdam. In
    /// Cairo it is 23:00 again after 23:59, so the clock gets to midnight only once.
    #[test]
    fn a_midnight_starts_a_file_every_time_that_the_clock_gets_there() {
        let azores = ("Atlantic/Azores", date(2026, 10, 24).at(22, 0, 0, 0));
        let cairo = ("Africa/Cairo", date(2026, 10, 29).at(22, 0, 0, 0));
        for ((time_zone, start), every_minutes, files) in [
            (azores, 1_440, "00:00 00:00"),
            (azores, 60, "23:00 00:00 00:00 01:00 02:00"),
            (cairo, 1_440, "00:00"),
            (cairo, 60, "23:00 23:00 00:00 01:00 02:00"),
        ] {
            let mut computer = Computer::new_in(time_zone, start, every_minutes);

            computer.record_in_blocks_of(7 * RATE, 5 * 3_600 + 60);

            assert_eq!(
                computer.times(),
                files,
                "{time_zone}, {every_minutes} minutes"
            );
        }
    }

    /// The audio of the last moment before the change can come a little after it.
    #[test]
    fn a_file_that_starts_with_the_change_to_summer_time_may_be_a_little_late() {
        for (time_zone, before, change, every_minutes) in [
            (
                "Europe/Amsterdam",
                date(2027, 3, 28).at(1, 59, 59, 0),
                date(2027, 3, 28).at(3, 0, 0, 0),
                60,
            ),
            (
                "Africa/Cairo",
                date(2026, 4, 23).at(23, 59, 59, 0),
                date(2026, 4, 24).at(1, 0, 0, 0),
                1_440,
            ),
        ] {
            for (milliseconds_later, first_file) in [
                // The block starts 70 ms before the change.
                (1_030, (BLOCK + 70 * RATE / 1_000, change)),
                // And this one 30 ms after it.
                (1_130, (BLOCK, change + 30.milliseconds())),
            ] {
                let mut computer = Computer::new_in(time_zone, before, every_minutes);
                computer.take(BLOCK);
                computer.wait(SignedDuration::from_millis(milliseconds_later));

                computer.take(BLOCK);

                assert_eq!(computer.files, [first_file], "{time_zone}");
            }
        }
    }

    #[test]
    fn a_clock_that_is_set_over_the_first_moment_of_a_day_starts_no_file() {
        let mut computer = Computer::new_in("Africa/Cairo", date(2026, 4, 23).at(23, 0, 0, 0), 420);
        computer.record(600);

        computer.set(date(2026, 4, 24).at(1, 20, 30, 0));
        computer.record_in_blocks_of(7 * RATE, 6 * 3_600);

        assert_eq!(computer.times(), "07:00");
    }

    #[test]
    fn a_clock_that_is_set_starts_no_file_before_the_next_mark() {
        for (set_to, next) in [
            (january(2, 13, 20, 30), "14:00"),
            (january(2, 15, 20, 30), "16:00"),
            (january(2, 14, 50, 0), "15:00"),
            (january(1, 23, 59, 0), "00:00"),
            (january(3, 14, 20, 30), "15:00"),
        ] {
            let mut computer = Computer::new(january(2, 14, 10, 0), 60);
            computer.record(600);

            computer.set(set_to);
            computer.record(3_599);

            assert_eq!(computer.times(), next, "set to {set_to}");
        }
    }

    #[test]
    fn a_clock_that_is_put_right_by_seconds_keeps_its_marks() {
        let hour = january(2, 15, 0, 0);
        let second = SignedDuration::from_secs(1);

        // Over the mark: the file starts at once, and there is no wait for the next hour.
        let mut computer = Computer::new(hour - 3 * second, 60);
        computer.record(1);
        computer.set(hour + 2 * second);
        computer.record(3_600);
        let late = hour + 2 * second;
        assert_eq!(computer.files[0], (RATE, late));
        assert_eq!(computer.files[1].1, january(2, 16, 0, 0));

        // Back over it: the file that started there goes on.
        let mut computer = Computer::new(hour - second, 60);
        computer.record(3);
        computer.set(hour - 3 * second);
        computer.record(3_600);
        assert_eq!(computer.times(), "15:00");
    }

    #[test]
    fn an_encoder_that_lags_cuts_at_the_same_frame() {
        let files = |waiting: u64| {
            let mut computer = Computer::new(january(2, 14, 59, 0), 1);
            computer.waiting = waiting;
            computer.wait(SignedDuration::from_secs_f64(waiting as f64 / RATE as f64));
            computer.record(200);
            computer.files
        };

        let without = files(0);

        assert_eq!(without.len(), 3);
        for waiting in [1, BLOCK, 2 * RATE] {
            assert_eq!(files(waiting), without, "{waiting} frames");
        }
    }

    /// The ring dropped the oldest audio. What is left is from when it was before.
    #[test]
    fn dropped_audio_does_not_move_a_mark() {
        for dropped in [RATE / 2, 50 * RATE] {
            let mut computer = Computer::new(january(2, 14, 59, 0), 1);
            computer.record(1);

            computer.taken += dropped;
            computer.wait(SignedDuration::from_secs((dropped / RATE) as i64));
            computer.wait(SignedDuration::from_millis((dropped % RATE / 48) as i64));
            computer.record(60);

            assert_eq!(
                computer.files,
                [(60 * RATE, january(2, 15, 0, 0))],
                "{dropped} frames"
            );
        }
    }

    /// The mark was in the audio that is gone.
    #[test]
    fn a_file_whose_mark_has_no_audio_starts_with_what_comes_next() {
        let mut computer = Computer::new(january(2, 14, 59, 0), 60);
        computer.record(59);

        computer.taken += 3 * RATE;
        computer.wait(SignedDuration::from_secs(3));
        computer.record(3_600);

        let next = (62 * RATE, january(2, 15, 0, 2));
        assert_eq!(computer.files[0], next);
        assert_eq!(computer.files[1].1, january(2, 16, 0, 0));
    }

    /// The clock of a sound device is never as fast as the one of the computer. 200 ppm is a bad
    /// one, and 0.7 seconds an hour.
    #[test]
    fn the_marks_stay_right_when_the_audio_is_faster_or_slower_than_the_clock() {
        for nanoseconds_a_block in [99_980_000, 100_020_000] {
            let start = january(2, 12, 30, 0);
            let mut computer = Computer::new(start, 60);

            for _ in 0..10 * 36_000 {
                computer.wait(SignedDuration::from_nanos(nanoseconds_a_block));
                computer.take(BLOCK);
            }

            assert_eq!(computer.files.len(), 10);
            for (frame, mark) in computer.files {
                let heard = frame as f64 / BLOCK as f64 * nanoseconds_a_block as f64 / 1e9;
                let mark = mark.duration_since(start).as_secs_f64();
                assert!((heard - mark).abs() < 0.001, "{heard} and {mark}");
            }
        }
    }

    #[test]
    fn without_a_length_on_the_clock_no_file_starts_there() {
        let now = january(2, 15, 0, 0).in_tz("Europe/Amsterdam").unwrap();
        let mut clock = RecordingClock::new(Box::new(move || now.clone()), None);

        let time = clock.time_of(0..2 * RATE, 3 * RATE);

        assert_eq!(
            time,
            BlockTime {
                starts: january(2, 14, 59, 57),
                next_file: None,
            }
        );
    }
}
