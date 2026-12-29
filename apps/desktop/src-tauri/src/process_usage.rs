//! What the app and its web processes use of the computer.

use std::time::Duration;

#[derive(Debug, Clone, Copy, Default)]
pub struct Usage {
    /// The memory of the app itself, in bytes.
    pub app_memory: u64,
    /// `None` where the system doesn't tell, which is everywhere but on Linux.
    pub web: Option<WebProcesses>,
}

/// The processes of the webview together: the web processes and that of the network.
#[derive(Debug, Clone, Copy)]
pub struct WebProcesses {
    /// How long they have computed since they started.
    pub cpu: Duration,
    /// The memory of the largest one, in bytes.
    pub largest_memory: u64,
}

pub fn now() -> Usage {
    Usage {
        app_memory: app_memory(),
        web: web_processes(),
    }
}

fn app_memory() -> u64 {
    memory_stats::memory_stats().map_or(0, |memory| memory.physical_mem as u64)
}

#[cfg(not(target_os = "linux"))]
fn web_processes() -> Option<WebProcesses> {
    None
}

/// The processes that the app started.
#[cfg(target_os = "linux")]
fn children() -> String {
    let threads = std::fs::read_dir("/proc/self/task").into_iter().flatten();
    threads
        .flatten()
        .filter_map(|thread| std::fs::read_to_string(thread.path().join("children")).ok())
        .collect()
}

/// How often the processes of the webview have waited for the disk, for a part of their program or
/// their libraries.
#[cfg(target_os = "linux")]
pub fn web_disk_reads() -> u64 {
    children()
        .split_whitespace()
        .filter_map(process::disk_reads)
        .sum()
}

/// The children of the app that are of WebKit.
#[cfg(target_os = "linux")]
fn web_processes() -> Option<WebProcesses> {
    children()
        .split_whitespace()
        .filter_map(process::usage)
        .reduce(|sum, process| WebProcesses {
            cpu: sum.cpu + process.cpu,
            largest_memory: sum.largest_memory.max(process.largest_memory),
        })
}

/// What `/proc` says of one process.
#[cfg(target_os = "linux")]
mod process {
    use std::fs::read_to_string;
    use std::time::Duration;

    use super::WebProcesses;

    /// What a tick in `/proc` is, on every system that Linux runs on.
    const TICKS_PER_SECOND: u64 = 100;

    /// `None` when it is gone, or not of WebKit.
    pub fn usage(id: &str) -> Option<WebProcesses> {
        let stat = read_to_string(format!("/proc/{id}/stat")).ok()?;
        let cpu = web_cpu(&stat)?;
        let status = read_to_string(format!("/proc/{id}/status")).ok()?;
        Some(WebProcesses {
            cpu,
            largest_memory: memory(&status)?,
        })
    }

    /// `None` when it is gone, or not of WebKit.
    pub fn disk_reads(id: &str) -> Option<u64> {
        major_faults(&read_to_string(format!("/proc/{id}/stat")).ok()?)
    }

    pub fn major_faults(stat: &str) -> Option<u64> {
        numbers_from(12, stat)?.next()
    }

    pub fn web_cpu(stat: &str) -> Option<Duration> {
        let mut times = numbers_from(14, stat)?;
        let mut next = || times.next();
        let ticks = next()? + next()?;
        Some(Duration::from_millis(ticks * 1000 / TICKS_PER_SECOND))
    }

    /// The fields of a process of WebKit from this one on, as `man proc_pid_stat` counts them. The
    /// name before them is in parentheses, and can have some of its own.
    fn numbers_from(field: usize, stat: &str) -> Option<impl Iterator<Item = u64>> {
        let (start, fields) = stat.rsplit_once(')')?;
        let (_, name) = start.split_once('(')?;
        let numbers = fields.split_whitespace().skip(field - 3);
        name.starts_with("WebKit")
            .then(|| numbers.map_while(|number| number.parse().ok()))
    }

    pub fn memory(status: &str) -> Option<u64> {
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?;
        let kilobytes: u64 = line.trim().strip_suffix(" kB")?.parse().ok()?;
        Some(kilobytes * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_uses_memory_on_every_system() {
        assert!(now().app_memory > 1024 * 1024, "{:?}", now());
    }

    /// `smaps` walks through all of it, and holds up a thread of the audio that needs memory.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_memory_is_read_without_going_through_all_of_it() {
        let fastest = |read: &dyn Fn()| {
            let times = (0..50).map(|_| {
                let started = std::time::Instant::now();
                read();
                started.elapsed()
            });
            times.min().unwrap()
        };

        let app_memory = fastest(&|| assert!(app_memory() > 0));
        let smaps = fastest(&|| drop(std::fs::read("/proc/self/smaps").unwrap()));

        assert!(app_memory < smaps / 2, "{app_memory:?} and {smaps:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_the_processes_of_webkit_count() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();

        let usage = now();

        child.kill().unwrap();
        child.wait().unwrap();
        assert!(usage.web.is_none(), "{usage:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_lines_of_proc_are_read() {
        let stat = "12 (WebKitWebProces) S 1 2 3 0 -1 4 5 6 7 8 250 50 0 0 20 0 9 0 99 1 2 3";
        assert_eq!(process::web_cpu(stat), Some(Duration::from_secs(3)));
        let other = "12 (WebKit) x) S 1 2 3 0 -1 4 5 6 7 8 250 50 0 0 20 0 9 0 99 1 2 3";
        assert_eq!(process::web_cpu(other), Some(Duration::from_secs(3)));
        assert_eq!(process::web_cpu(&stat.replace("WebKit", "bash")), None);
        assert_eq!(process::web_cpu(""), None);
        assert_eq!(process::major_faults(stat), Some(7));
        let status = "Name:\tWebKitWebProces\nVmRSS:\t  154200 kB\nThreads:\t9\n";
        assert_eq!(process::memory(status), Some(154_200 * 1024));
        assert_eq!(process::memory("Name:\tx\n"), None);
    }
}
