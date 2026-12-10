//! A slow disk or network share, simulated on top of files that sit in the page cache.
//!
//! Reads are charged per chunk (the OS read-ahead window). A chunk that isn't cached costs the
//! request overhead plus its transfer time, and a seek when the disk head isn't right behind it.
//! All readers share one queue served in arrival order, so a library scan delays a deck load the
//! way it does on a single spindle or a single network link.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiskProfile {
    pub name: &'static str,
    pub seek_ms: f64,
    pub request_ms: f64,
    pub megabytes_per_second: f64,
    pub chunk_bytes: u64,
}

impl DiskProfile {
    /// A 5400 to 7200 rpm desktop disk with the default 128 KB read-ahead.
    pub const HDD: DiskProfile = DiskProfile {
        name: "hdd",
        seek_ms: 15.0,
        request_ms: 0.0,
        megabytes_per_second: 100.0,
        chunk_bytes: 128 * 1024,
    };
    /// An SMB or NFS share on a NAS with spinning disks, over gigabit Ethernet.
    pub const NAS: DiskProfile = DiskProfile {
        name: "nas",
        seek_ms: 12.0,
        request_ms: 1.0,
        megabytes_per_second: 100.0,
        chunk_bytes: 512 * 1024,
    };
    /// The same NAS over Wi-Fi.
    pub const WIFI: DiskProfile = DiskProfile {
        name: "wifi",
        seek_ms: 12.0,
        request_ms: 5.0,
        megabytes_per_second: 20.0,
        chunk_bytes: 512 * 1024,
    };

    pub fn by_name(name: &str) -> Option<DiskProfile> {
        [Self::HDD, Self::NAS, Self::WIFI]
            .into_iter()
            .find(|profile| profile.name == name)
    }

    fn transfer_ms(&self, bytes: u64) -> f64 {
        bytes as f64 / (self.megabytes_per_second * 1_000_000.0) * 1000.0
    }
}

#[derive(Default)]
struct DiskState {
    head: Option<(u64, u64)>,
    cached: HashSet<(u64, u64)>,
}

pub struct SimDisk {
    pub profile: DiskProfile,
    state: Mutex<DiskState>,
    next_ticket: AtomicU64,
    serving: Mutex<u64>,
    turn: Condvar,
}

impl SimDisk {
    pub fn new(profile: DiskProfile) -> SimDisk {
        SimDisk {
            profile,
            state: Mutex::new(DiskState::default()),
            next_ticket: AtomicU64::new(0),
            serving: Mutex::new(0),
            turn: Condvar::new(),
        }
    }

    /// Waits for its turn in the queue, then sleeps for the service time of the read.
    pub fn read(&self, file_id: u64, offset: u64, length: u64, file_length: u64) {
        if self.is_cached(file_id, offset, length, file_length) {
            return;
        }
        let ticket = self.next_ticket.fetch_add(1, Ordering::SeqCst);
        let mut serving = self.serving.lock().unwrap();
        while *serving != ticket {
            serving = self.turn.wait(serving).unwrap();
        }
        drop(serving);

        let cost_ms = self.charge(file_id, offset, length, file_length);
        if cost_ms > 0.0 {
            thread::sleep(Duration::from_secs_f64(cost_ms / 1000.0));
        }

        *self.serving.lock().unwrap() += 1;
        self.turn.notify_all();
    }

    /// Returns the service time in ms and marks the chunks as cached.
    pub fn charge(&self, file_id: u64, offset: u64, length: u64, file_length: u64) -> f64 {
        let end = (offset + length).min(file_length);
        if end <= offset {
            return 0.0;
        }
        let chunk_bytes = self.profile.chunk_bytes;
        let first_chunk = offset / chunk_bytes;
        let last_chunk = (end - 1) / chunk_bytes;

        let mut state = self.state.lock().unwrap();
        let mut cost_ms = 0.0;
        let mut chunk = first_chunk;
        while chunk <= last_chunk {
            if state.cached.contains(&(file_id, chunk)) {
                chunk += 1;
                continue;
            }
            let run_start = chunk;
            while chunk <= last_chunk && !state.cached.contains(&(file_id, chunk)) {
                state.cached.insert((file_id, chunk));
                chunk += 1;
            }
            let head_is_behind = run_start > 0 && state.head == Some((file_id, run_start - 1));
            if !head_is_behind {
                cost_ms += self.profile.seek_ms;
            }
            let run_bytes = (chunk * chunk_bytes).min(file_length) - run_start * chunk_bytes;
            cost_ms += self.profile.request_ms + self.profile.transfer_ms(run_bytes);
            state.head = Some((file_id, chunk - 1));
        }
        cost_ms
    }

    /// A read served from the page cache doesn't wait for the disk queue.
    fn is_cached(&self, file_id: u64, offset: u64, length: u64, file_length: u64) -> bool {
        let end = (offset + length).min(file_length);
        if end <= offset {
            return true;
        }
        let chunk_bytes = self.profile.chunk_bytes;
        let state = self.state.lock().unwrap();
        (offset / chunk_bytes..=(end - 1) / chunk_bytes)
            .all(|chunk| state.cached.contains(&(file_id, chunk)))
    }

    /// Drops the file from the simulated cache, so its next read is cold.
    pub fn forget(&self, file_id: u64) {
        let mut state = self.state.lock().unwrap();
        state
            .cached
            .retain(|(cached_file, _)| *cached_file != file_id);
        if state
            .head
            .is_some_and(|(head_file, _)| head_file == file_id)
        {
            state.head = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: DiskProfile = DiskProfile {
        name: "test",
        seek_ms: 10.0,
        request_ms: 1.0,
        megabytes_per_second: 100.0,
        chunk_bytes: 100_000,
    };

    fn close(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() < 1e-9
    }

    #[test]
    fn cold_read_pays_seek_request_and_transfer() {
        let disk = SimDisk::new(PROFILE);
        assert!(close(disk.charge(1, 0, 10, 1_000_000), 10.0 + 1.0 + 1.0));
    }

    #[test]
    fn cached_chunk_is_free() {
        let disk = SimDisk::new(PROFILE);
        disk.charge(1, 0, 10, 1_000_000);
        assert!(close(disk.charge(1, 50, 10, 1_000_000), 0.0));
    }

    #[test]
    fn next_chunk_needs_no_seek() {
        let disk = SimDisk::new(PROFILE);
        disk.charge(1, 0, 10, 1_000_000);
        assert!(close(disk.charge(1, 100_000, 10, 1_000_000), 1.0 + 1.0));
    }

    #[test]
    fn another_file_in_between_moves_the_head() {
        let disk = SimDisk::new(PROFILE);
        disk.charge(1, 0, 10, 1_000_000);
        disk.charge(2, 0, 10, 1_000_000);
        assert!(close(
            disk.charge(1, 100_000, 10, 1_000_000),
            10.0 + 1.0 + 1.0
        ));
    }

    #[test]
    fn a_long_read_is_one_request() {
        let disk = SimDisk::new(PROFILE);
        assert!(close(
            disk.charge(1, 0, 300_000, 1_000_000),
            10.0 + 1.0 + 3.0
        ));
    }

    #[test]
    fn the_last_chunk_transfers_only_up_to_the_end_of_the_file() {
        let disk = SimDisk::new(PROFILE);
        assert!(close(disk.charge(1, 0, 10, 50_000), 10.0 + 1.0 + 0.5));
    }

    #[test]
    fn forget_makes_the_next_read_cold() {
        let disk = SimDisk::new(PROFILE);
        disk.charge(1, 0, 10, 1_000_000);
        disk.forget(1);
        assert!(close(disk.charge(1, 0, 10, 1_000_000), 12.0));
    }

    #[test]
    fn a_cached_read_does_not_wait_behind_a_slow_one() {
        let slow = DiskProfile {
            seek_ms: 300.0,
            ..PROFILE
        };
        let disk = std::sync::Arc::new(SimDisk::new(slow));
        disk.charge(1, 0, 10, 1_000_000);
        let busy = {
            let disk = std::sync::Arc::clone(&disk);
            thread::spawn(move || disk.read(2, 0, 10, 1_000_000))
        };
        thread::sleep(Duration::from_millis(20));
        let started = std::time::Instant::now();
        disk.read(1, 0, 10, 1_000_000);
        assert!(started.elapsed() < Duration::from_millis(100));
        busy.join().unwrap();
    }

    #[test]
    fn profiles_resolve_by_name() {
        assert_eq!(DiskProfile::by_name("wifi"), Some(DiskProfile::WIFI));
        assert_eq!(DiskProfile::by_name("floppy"), None);
    }
}
