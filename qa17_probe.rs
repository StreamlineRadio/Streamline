// Temporary: measures what the machine does while the tests run.
#[allow(dead_code)]
pub mod qa17 {
    use std::io::Write;
    use std::sync::{Mutex, Once};
    use std::thread;
    use std::time::{Duration, Instant};

    static START: Once = Once::new();

    pub fn say(text: &str) {
        let _ = std::io::stderr().write_all(format!("QA17 {text}\n").as_bytes());
    }

    fn watch(name: &'static str, pause: u64, lowest: bool, mut work: impl FnMut() + Send + 'static) {
        thread::spawn(move || {
            if lowest {
                streamline_core::priority::lower_to_lowest(name);
            }
            static LINE: Mutex<()> = Mutex::new(());
            let mut since = Instant::now();
            let (mut most, mut sum, mut count) = (Duration::ZERO, Duration::ZERO, 0u32);
            loop {
                thread::sleep(Duration::from_millis(pause));
                let started = Instant::now();
                work();
                let took = started.elapsed();
                most = most.max(took);
                sum += took;
                count += 1;
                if took > Duration::from_millis(1500) {
                    say(&format!("SLOW {name} {took:?}"));
                }
                if since.elapsed() > Duration::from_secs(10) {
                    let _line = LINE.lock().unwrap();
                    say(&format!("{name}: most {most:?}, mean {:?}, {count}x", sum / count));
                    since = Instant::now();
                    (most, sum, count) = (Duration::ZERO, Duration::ZERO, 0);
                }
            }
        });
    }

    fn compute() {
        let started = Instant::now();
        let mut number = 1u64;
        for step in 0..200_000u64 {
            number = std::hint::black_box(number.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(step));
        }
        std::hint::black_box((number, started));
    }

    pub fn start() {
        START.call_once(|| {
            let cores = thread::available_parallelism().map_or(0, |it| it.get());
            say(&format!("cores {cores}, temp {}", std::env::temp_dir().display()));
            watch("sync-in-temp", 200, false, || {
                let mut file = tempfile::NamedTempFile::new().unwrap();
                file.write_all(&[1; 4096]).unwrap();
                file.as_file().sync_data().unwrap();
            });
            watch("compute", 50, false, compute);
            watch("compute-lowest", 50, true, compute);
            watch("start-a-process", 1_000, false, || {
                let program = std::env::current_exe().unwrap();
                let _ = std::process::Command::new(program).args(["--exact", "no_such_test"]).output();
            });
        });
    }
}
