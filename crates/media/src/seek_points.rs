//! Where to start reading an MP3 to land on a position, found while the analysis pass decodes it.
//!
//! An exact MP3 seek has to parse every frame header from the start of the file, so in a long
//! file it reads tens of megabytes. With a point about a second before the position it reads one
//! second.

use std::path::{Path, PathBuf};

use streamline_core::media_protocol::is_song_id;

/// A point is recorded about this often, in seconds of audio.
const INTERVAL_SECONDS: i64 = 1;

const POINT_BYTES: usize = 8 + 8 + 4;

/// An MP3 frame: where it starts in the file and when it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeekPoint {
    /// In frames at the sample rate, as Symphonia numbers the packets of the file.
    pub timestamp: i64,
    pub byte_offset: u64,
    /// The four header bytes of the frame. A seek only uses the point when they are still there.
    pub header: [u8; 4],
}

/// The points of one file, in the order they play.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeekPoints {
    points: Vec<SeekPoint>,
}

impl SeekPoints {
    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn points(&self) -> &[SeekPoint] {
        &self.points
    }

    /// The last point that plays at least `guard` frames before `timestamp`.
    pub(crate) fn before(&self, timestamp: i64, guard: i64) -> Option<&SeekPoint> {
        let latest = timestamp.checked_sub(guard)?;
        let after = self
            .points
            .partition_point(|point| point.timestamp <= latest);
        after.checked_sub(1).map(|index| &self.points[index])
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.points.len() * POINT_BYTES);
        for point in &self.points {
            bytes.extend_from_slice(&point.timestamp.to_le_bytes());
            bytes.extend_from_slice(&point.byte_offset.to_le_bytes());
            bytes.extend_from_slice(&point.header);
        }
        bytes
    }

    /// `None` for bytes that [`SeekPoints::to_bytes`] could not have made.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (chunks, rest) = bytes.as_chunks::<POINT_BYTES>();
        if !rest.is_empty() {
            return None;
        }
        let points: Vec<SeekPoint> = chunks
            .iter()
            .map(|chunk| SeekPoint {
                timestamp: i64::from_le_bytes(chunk[0..8].try_into().expect("8 bytes")),
                byte_offset: u64::from_le_bytes(chunk[8..16].try_into().expect("8 bytes")),
                header: chunk[16..20].try_into().expect("4 bytes"),
            })
            .collect();
        let in_order = points.windows(2).all(|pair| {
            pair[0].timestamp < pair[1].timestamp && pair[0].byte_offset < pair[1].byte_offset
        });
        in_order.then_some(Self { points })
    }
}

pub(crate) fn seek_points_path(cache_dir: &Path, song_id: &str) -> Option<PathBuf> {
    is_song_id(song_id).then(|| cache_dir.join("seek-points").join(format!("{song_id}.bin")))
}

/// Picks the points while the analysis pass reads the packets of an MP3.
pub(crate) struct SeekPointsBuilder {
    interval: i64,
    next_at: i64,
    points: Vec<SeekPoint>,
}

impl SeekPointsBuilder {
    pub fn new(sample_rate: u32) -> Self {
        let interval = INTERVAL_SECONDS * i64::from(sample_rate);
        Self {
            interval,
            next_at: interval,
            points: Vec::new(),
        }
    }

    pub fn observe(&mut self, timestamp: i64, byte_offset: u64, header: [u8; 4]) {
        if timestamp < self.next_at {
            return;
        }
        self.points.push(SeekPoint {
            timestamp,
            byte_offset,
            header,
        });
        self.next_at = timestamp - timestamp % self.interval + self.interval;
    }

    pub fn finish(self) -> SeekPoints {
        SeekPoints {
            points: self.points,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(timestamps: &[i64]) -> SeekPoints {
        SeekPoints {
            points: timestamps
                .iter()
                .map(|timestamp| SeekPoint {
                    timestamp: *timestamp,
                    byte_offset: *timestamp as u64 * 2,
                    header: [0xFF, 0xFB, 0x90, 0x00],
                })
                .collect(),
        }
    }

    #[test]
    fn points_survive_their_bytes() {
        let original = points(&[44_100, 88_200, 132_300]);

        assert_eq!(SeekPoints::from_bytes(&original.to_bytes()), Some(original));
    }

    #[test]
    fn bytes_that_are_cut_off_are_refused() {
        let mut bytes = points(&[44_100, 88_200]).to_bytes();
        bytes.pop();

        assert_eq!(SeekPoints::from_bytes(&bytes), None);
    }

    #[test]
    fn points_out_of_order_are_refused() {
        let bytes = points(&[88_200, 44_100]).to_bytes();

        assert_eq!(SeekPoints::from_bytes(&bytes), None);
    }

    #[test]
    fn no_bytes_are_no_points() {
        assert_eq!(SeekPoints::from_bytes(&[]), Some(SeekPoints::default()));
    }

    #[test]
    fn before_finds_the_last_point_a_guard_ahead_of_the_position() {
        let points = points(&[44_100, 88_200, 132_300]);

        assert_eq!(points.before(100_000, 5_000).unwrap().timestamp, 88_200);
        assert_eq!(points.before(93_200, 5_000).unwrap().timestamp, 88_200);
        assert_eq!(points.before(93_199, 5_000).unwrap().timestamp, 44_100);
        assert_eq!(points.before(1_000_000, 5_000).unwrap().timestamp, 132_300);
    }

    #[test]
    fn before_finds_nothing_ahead_of_the_first_point() {
        let points = points(&[44_100, 88_200]);

        assert_eq!(points.before(49_099, 5_000), None);
        assert_eq!(SeekPoints::default().before(1_000_000, 5_000), None);
    }

    #[test]
    fn the_builder_takes_the_first_packet_of_each_second() {
        let mut builder = SeekPointsBuilder::new(44_100);
        // 1,152-sample frames; the first plays 1,105 samples before the start, like a LAME delay.
        for frame in 0..140 {
            let timestamp = frame * 1_152 - 1_105;
            builder.observe(timestamp, frame as u64 * 417, [0xFF, 0xFB, 0x90, 0x00]);
        }

        let timestamps: Vec<i64> = builder
            .finish()
            .points
            .iter()
            .map(|p| p.timestamp)
            .collect();

        assert_eq!(timestamps, [44_975, 88_751, 132_527]);
    }

    #[test]
    fn a_song_id_names_the_cache_file() {
        let id = "d2cb26a4358f79c069d3542f5dfec22b";

        assert_eq!(
            seek_points_path(Path::new("/cache"), id),
            Some(PathBuf::from(format!("/cache/seek-points/{id}.bin")))
        );
    }

    #[test]
    fn anything_else_than_a_song_id_names_no_cache_file() {
        for id in [
            "../../etc/passwd",
            "",
            "D2CB26A4358F79C069D3542F5DFEC22B",
            "a/b",
        ] {
            assert_eq!(seek_points_path(Path::new("/cache"), id), None, "{id}");
        }
    }
}
