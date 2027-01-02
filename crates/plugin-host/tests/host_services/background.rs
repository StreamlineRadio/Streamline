//! Background work of a module. The work does the same things as a command of the test module, and sends
//! the answer.

use std::io::Read;
use std::net::{TcpListener, TcpStream};

use streamline_test_module::CALLER_WASM;

use super::files_and_connections::{Answer, OPEN_OF_ONE_INSTANCE, TIME_TO_QUIT, ok, text};
#[cfg(unix)]
use super::files_and_connections::{HungFiles, OF_ONE_PLUGIN};
use super::*;

/// How much runs at once for an instance.
const AT_ONCE: usize = 8;
const A_MINUTE: &str = "60000";

impl Rig {
    /// Starts work in the background, and gives its id.
    pub fn work(&self, what: &str, text: &str) -> String {
        self.work_in(&self.module_id, what, text)
    }

    fn work_in(&self, instance_id: &str, what: &str, text: &str) -> String {
        self.act_in(instance_id, "start work", &format!("{what}\n{text}"))
            .unwrap()
    }

    pub fn stop_work(&self) {
        assert_eq!(self.act("stop work", ""), ok(""));
    }

    /// What the instance heard of its work since the last time, once it is this much.
    fn heard(&self, count: usize) -> Vec<String> {
        self.heard_in(&self.module_id, count)
    }

    fn heard_in(&self, instance_id: &str, count: usize) -> Vec<String> {
        let mut heard: Vec<String> = Vec::new();
        let deadline = Instant::now() + WAIT;
        while heard.len() < count {
            assert!(Instant::now() < deadline, "it heard only {heard:?}");
            thread::sleep(Duration::from_millis(5));
            let more = self.act_in(instance_id, "heard", "").unwrap();
            heard.extend(serde_json::from_str::<Vec<String>>(&more).unwrap());
        }
        heard
    }

    /// The answer of work that does one thing.
    fn answer_of_work(&self, what: &str, text: &str) -> String {
        let id = self.work(what, text);
        let heard = self.heard(2);
        let sent = heard[0].strip_prefix(&format!("{id} sent "));
        assert_eq!(heard[1], format!("{id} is done"));
        sent.unwrap_or_else(|| panic!("{heard:?}")).to_owned()
    }

    fn until_stopped(&self, instance_id: &str, reason: &str) {
        wait_until(reason, || self.status(instance_id) == "stopped");
        let state = self.entry(instance_id, MODULE_INTERFACE).unwrap();
        assert_eq!(state["stopReason"], reason);
    }
}

/// A server that takes connections and never says anything.
struct SilentServer(TcpListener);

impl SilentServer {
    fn new() -> Self {
        SilentServer(TcpListener::bind("127.0.0.1:0").unwrap())
    }

    fn address(&self) -> String {
        self.0.local_addr().unwrap().to_string()
    }

    /// The next one that connects, after it said hello.
    fn next(&self) -> TcpStream {
        let (mut client, _) = self.0.accept().unwrap();
        client.set_read_timeout(Some(WAIT)).unwrap();
        client.read_exact(&mut [0; "hello\n".len()]).unwrap();
        client
    }
}

/// Waits until the other side closes it. Some systems say that it broke off.
fn assert_is_closed(mut client: TcpStream) {
    let end = client.read(&mut [0]);
    let still_open = end.as_ref().is_err_and(|err| {
        use io::ErrorKind::{TimedOut, WouldBlock};
        matches!(err.kind(), WouldBlock | TimedOut)
    });
    assert!(!still_open && end.unwrap_or(0) == 0);
}

#[test]
fn a_command_arrives_while_the_work_waits_or_computes() {
    let rig = Rig::headless("com.alice.works");
    let server = SilentServer::new();

    rig.work("connect", &server.address());
    let _client = server.next();
    rig.assert_goes_on(&rig.module_id);
    rig.work("sleep", A_MINUTE);
    rig.assert_goes_on(&rig.module_id);
    rig.work("never stop", "");
    for _ in 0..10 {
        rig.assert_goes_on(&rig.module_id);
    }
}

#[test]
fn work_can_do_what_the_instance_can() {
    let rig = Rig::windows("com.alice.does-all", &["window-1"]);
    rig.follow(&[("window-1", r#"{ "fade": 4.5 }"#)]);
    let answer = |what: &str, text: &str| {
        let id = rig.work_in("window-1", what, text);
        let heard = rig.heard_in("window-1", 2);
        assert_eq!(heard[1], format!("{id} is done"), "{heard:?}");
        heard[0][format!("{id} sent ").len()..].to_owned()
    };
    wait_until("it heard of its settings", || {
        rig.act_in("window-1", "settings changes", "") == ok("1")
    });

    assert_eq!(answer("instance id", ""), "window-1");
    assert_eq!(answer("language", ""), "en");
    let settings: Value = serde_json::from_str(&answer("settings", "")).unwrap();
    assert_eq!(settings, json!({ "showTitles": true, "fade": 4.5 }));
    answer("log", "from the work");
    assert!(rig.said()[0].contains("instance=\"window-1\" text=\"from the work\""));
    answer("publish", "On air");
    let shown = rig.entry("window-1", BACKGROUND).unwrap();
    assert_eq!(shown["title"], "On air");
}

#[test]
fn what_the_work_sends_arrives_in_order_and_its_end_comes_last() {
    let rig = Rig::headless("com.alice.hears");

    assert_eq!(rig.work("send each", "a b c"), "1");
    let all = ["1 sent a", "1 sent b", "1 sent c", "1 sent ", "1 is done"];
    assert_eq!(rig.heard(5), all);

    assert_eq!(rig.work("read a file", "/no/such/file"), "2");
    let heard = rig.heard(1);
    assert!(heard[0].starts_with("2 failed: "), "{heard:?}");
    assert!(heard[0].contains("NotFound"), "{heard:?}");
}

/// The instance does something else in the meantime, so they wait for it.
#[test]
fn nothing_of_what_the_work_sends_is_lost() {
    let rig = Rig::headless("com.alice.is-busy");
    let small: Vec<_> = (0..500).map(|number| number.to_string()).collect();
    let megabyte = ((1 << 20) - 2).to_string();

    rig.work("send each", &small.join(" "));
    for _ in 0..5 {
        rig.work("send bytes", &megabyte);
    }
    assert_eq!(rig.act("sleep", "500"), ok(""));

    let heard = rig.heard(500 + 2 + 5 * 3);
    let from_the_first = heard
        .iter()
        .filter_map(|heard| heard.strip_prefix("1 sent "));
    let expected: Vec<_> = small.iter().map(String::as_str).chain([""]).collect();
    assert_eq!(from_the_first.collect::<Vec<_>>(), expected);
}

#[test]
fn what_is_over_a_megabyte_cant_be_sent_and_the_work_goes_on() {
    let rig = Rig::headless("com.alice.sends-too-much");

    rig.work("send bytes", &(1 << 20).to_string());

    assert_eq!(rig.heard(1), [r#"1 failed: CallError::Failed("TooLarge")"#]);
}

#[test]
fn dropping_the_work_stops_it_while_it_waits_for_a_server() {
    let rig = Rig::headless("com.alice.stops");
    let server = SilentServer::new();
    rig.work("connect", &server.address());
    let client = server.next();

    rig.stop_work();

    assert_is_closed(client);
    assert_eq!(rig.act("heard", ""), ok("[]"));
}

/// What the system does for it can't be stopped, and nobody waits for that any more.
#[cfg(unix)]
#[test]
fn dropping_the_work_stops_it_while_it_waits_for_a_file() {
    let rig = Rig::headless("com.alice.stops-reading");
    let hung = HungFiles::new(2);
    rig.work("read a file and log", text(&hung.path(0)));
    rig.work("sleep", "200");
    rig.heard(2);

    rig.stop_work();
    hung.answer(0);

    rig.work("read a file and log", text(&hung.path(1)));
    hung.answer(1);
    assert_eq!(rig.heard(2)[1], "3 is done");
    let went_on = rig.said().len();
    assert_eq!(went_on, 1, "{:?}", rig.said());
}

/// So starting it again and again doesn't take the threads of the others.
#[cfg(unix)]
#[test]
fn work_that_hangs_on_a_file_counts_until_the_file_answers() {
    let rig = Rig::headless("com.alice.reads-a-dead-disk");
    let hung = HungFiles::new(OF_ONE_PLUGIN);
    let file = hung.path(0).with_file_name("a.txt");
    std::fs::write(&file, "a").unwrap();
    for number in 0..OF_ONE_PLUGIN {
        rig.work("read a file", text(&hung.path(number)));
        thread::sleep(Duration::from_millis(50));
        rig.stop_work();
    }

    let waits = rig.work("read a file", text(&file));
    thread::sleep(Duration::from_millis(500));
    assert_eq!(rig.act("heard", ""), ok("[]"));

    hung.answer(0);
    let heard = rig.heard(2);
    assert_eq!(
        heard,
        [format!("{waits} sent a"), format!("{waits} is done")]
    );
    (1..OF_ONE_PLUGIN).for_each(|number| hung.answer(number));
}

#[test]
fn the_instance_hears_nothing_of_work_that_it_dropped() {
    let rig = Rig::headless("com.alice.changes-its-mind");

    // By the time that it is dropped, the work has sent all of it and is done.
    let started = rig.act("start work and stop it later", "send each\na b c");
    assert_eq!(started, ok(""));

    assert_eq!(rig.work("send each", "d"), "2");
    assert_eq!(rig.heard(3), ["2 sent d", "2 sent ", "2 is done"]);
}

#[test]
fn a_ninth_piece_of_work_doesnt_start_and_the_instance_hears_why() {
    const OTHER: &str = "com.alice.other";
    let rig = Rig::headless("com.alice.wants-more");
    rig.add_headless(OTHER);
    for _ in 0..AT_ONCE {
        rig.work("sleep", A_MINUTE);
    }

    let ninth = rig.work("log", "the ninth");

    let why = "an instance can have 8 pieces of background work at once";
    assert_eq!(rig.heard(1), [format!("{ninth} failed: {why}")]);
    assert_eq!(rig.said().len(), 0);
    rig.work_in(OTHER, "count words", "a");
    assert_eq!(rig.heard_in(OTHER, 2), ["1 sent a 1", "1 is done"]);

    // The places are free at once, also within the same command.
    let next = rig.act("stop work and start", "log\nthe next").unwrap();
    let all = [format!("{next} sent "), format!("{next} is done")];
    assert_eq!(rig.heard(2), all);
    // And those of work that is done.
    for _ in 0..2 * AT_ONCE {
        rig.answer_of_work("instance id", "");
    }
}

/// Also while the instance itself waits for something.
#[test]
fn a_crash_in_the_work_stops_the_instance_until_the_user_loads_it_again() {
    let rig = Rig::headless("com.alice.falls");
    let busy = rig.start(&rig.module_id, "sleep", "500");
    drop(rig.start(&rig.module_id, "start work", "panic\nno more jingles"));
    let waits = rig.start(&rig.module_id, "sleep", A_MINUTE);
    assert_eq!(rig.end(busy, WAIT), ok(""));

    assert_eq!(rig.end(waits, WAIT), CRASHED);

    rig.until_stopped(&rig.module_id, "crashed");
    let log = rig.log();
    let [report] = &log[..] else {
        panic!("{log:?}");
    };
    assert!(report.contains("a module crashed"), "{report}");
    assert!(report.contains("background work"), "{report}");
    assert!(report.contains("no more jingles"), "{report}");
    assert_eq!(rig.act("count words", "a"), CRASHED);

    rig.lifecycle.load_again(&rig.module_id);
    rig.wait_until_it_runs(&rig.module_id);
    assert_eq!(rig.answer_of_work("count words", "a"), "a 1");
}

#[test]
fn a_crash_of_the_instance_stops_its_work() {
    let rig = Rig::headless("com.alice.falls-alone");
    let server = SilentServer::new();
    rig.work("connect", &server.address());
    let client = server.next();

    assert_eq!(rig.act("panic", "no more jingles"), CRASHED);

    assert_is_closed(client);
}

/// A copy doesn't hear of these, so the log has to say what is wrong.
#[test]
fn what_work_cant_do_stops_the_instance_and_the_log_says_why() {
    let rig = Rig::headless("com.alice.mixes-up");

    for (what, text, why) in [
        ("ring once", "1 10", "background work has no timers"),
        ("cancel", "1", "background work has no timers"),
        ("follow", BACKGROUND, "background work can't subscribe"),
        ("start work", "log\na", "background work can't start other"),
        ("use the plugin", "", "background work can't use the plugin"),
    ] {
        let before = rig.log().len();
        // The instance can be gone before it answers.
        let _ = rig.act("start work", &format!("{what}\n{text}"));
        rig.until_stopped(&rig.module_id, "crashed");
        let log = rig.log().split_off(before);
        assert!(log[0].contains(why), "{what}: {log:?}");

        rig.lifecycle.load_again(&rig.module_id);
        rig.wait_until_it_runs(&rig.module_id);
    }

    let before = rig.log().len();
    assert_eq!(rig.act("send bytes", "1"), CRASHED);
    let log = rig.log().split_off(before);
    let why = "only background work can send";
    assert!(log[0].contains(why), "{log:?}");
}

#[test]
fn turning_the_plugin_off_stops_all_its_work() {
    let rig = Rig::headless("com.alice.turns-off");
    let server = SilentServer::new();
    let clients = [(); AT_ONCE].map(|()| {
        rig.work("connect", &server.address());
        server.next()
    });

    rig.lifecycle.set_enabled(&rig.module_id, false).unwrap();

    clients.into_iter().for_each(assert_is_closed);
}

#[test]
fn quitting_stops_all_work() {
    let rig = Rig::headless("com.alice.quits-its-work");
    let server = SilentServer::new();
    let mut clients: Vec<_> = (0..AT_ONCE - 1)
        .map(|_| {
            rig.work("connect", &server.address());
            server.next()
        })
        .collect();
    rig.work("never stop", "");

    let started = Instant::now();
    rig.lifecycle.shutdown();

    assert!(started.elapsed() < TIME_TO_QUIT);
    clients.drain(..).for_each(assert_is_closed);
}

#[test]
fn an_instance_and_its_work_share_the_memory() {
    let rig = Rig::headless("com.alice.shares-its-memory");

    rig.work("keep memory", "50");
    assert_eq!(rig.heard(1), ["1 sent it has the memory"]);
    rig.work("keep memory", "50");
    assert_eq!(rig.heard(1), ["2 sent it has the memory"]);
    // All of it is there again, also within the same command.
    let replaced = rig.act("stop work and start", "keep memory\n110");
    assert_eq!(replaced, ok("3"));
    assert_eq!(rig.heard(1), ["3 sent it has the memory"]);
    rig.stop_work();
    assert_eq!(rig.act("take memory", "100"), ok("104857600"));

    // The instance keeps what it once took. It can be gone before it answers.
    let _ = rig.act("start work", "keep memory\n50");
    rig.until_stopped(&rig.module_id, "crashed");
    assert!(
        rig.log()[0].contains("memory allocation of"),
        "{:?}",
        rig.log()
    );
}

#[test]
fn work_that_doesnt_fit_in_the_memory_doesnt_start() {
    let rig = Rig::headless("com.alice.is-full");
    assert_eq!(rig.act("take memory", "126"), ok("132120576"));

    let id = rig.work("log", "it runs");

    let why = "the instance has too little memory left for background work";
    assert_eq!(rig.heard(1), [format!("{id} failed: {why}")]);
    assert_eq!(rig.said().len(), 0);
    rig.assert_goes_on(&rig.module_id);
}

#[test]
fn an_instance_and_its_work_share_the_places_for_open_files() {
    let rig = Rig::headless("com.alice.shares-its-files");
    let file = rig.folder.path().join("a.txt");
    std::fs::write(&file, "a").unwrap();
    let open = |times: usize| format!("{}\n{times}", text(&file));
    assert_eq!(rig.act("keep files open", &open(200)), ok("200"));

    let opened = rig.answer_of_work("keep files open", &open(100));

    let left = (OPEN_OF_ONE_INSTANCE - 200).to_string();
    assert!(opened.starts_with(&left), "{opened}");
    assert!(opened.contains("QuotaExceeded"), "{opened}");
    // The system closes those of the work a moment later.
    for _ in 0..OPEN_OF_ONE_INSTANCE - 200 {
        wait_until("there is room for one more", || {
            rig.act("keep files open", &open(1)) == ok("1")
        });
    }
}

#[test]
fn an_instance_and_its_work_share_the_limits_on_the_log_and_the_messages() {
    let rig = Rig::headless("com.alice.shares-its-log");

    rig.act("log a lot", "60").unwrap();
    rig.answer_of_work("log a lot", "60");
    let said = rig.said().len();
    assert!((100..110).contains(&said), "{said} lines");

    let show = |text: u32| -> Answer { rig.act("show", &text.to_string()) };
    (0..8).for_each(|text| assert_eq!(show(text), ok("")));
    rig.answer_of_work("show", "8");
    rig.answer_of_work("show", "9");
    // One more comes every second.
    let refused = (10..15).filter(|text| show(*text).is_err()).count();
    assert!(refused >= 2, "{refused}");
}

/// Work can go on for hours, so its lines don't wait for the end.
#[test]
fn what_the_work_prints_is_in_the_log_while_it_runs() {
    let rig = Rig::headless("com.alice.prints-on");

    rig.work("print and sleep", "half an hour to go");

    wait_until("it is in the log", || !rig.said().is_empty());
    assert!(rig.said()[0].contains("half an hour to go"));
}

/// Instances that send each other commands.
struct Callers(Rig);

impl Callers {
    fn new(module_id: &str) -> Self {
        let more = format!(
            "kind = \"window\"\nui = {{ defaultSize = {{ width = 400, height = 300 }} }}\n\
             [[requires]]\ninterface = \"{CALLER}\"\naccess = \"control\"\n"
        );
        let rig = Rig::with_logic(module_id, CALLER_WASM, CALLER, &more);
        let windows = ["window-1", "window-2", "window-3"];
        rig.follow(&windows.map(|id| (id, "{}")));
        windows.iter().for_each(|id| rig.wait_until_it_runs(id));
        Callers(rig)
    }

    /// Sends a command to the first instance.
    fn send(&self, command: &str, payload: &Value) -> Result<Value, CommandError> {
        let id = "window-1";
        let answer = self.0.modules.send(id, id, CALLER, command, payload);
        let answer = async { timeout(WAIT, answer).await };
        self.0.tasks.block_on(answer).expect("it hangs")
    }

    fn pass(
        &self,
        command: &str,
        milliseconds: u32,
        route: &[&str],
    ) -> Result<Value, CommandError> {
        self.send(
            command,
            &json!({ "milliseconds": milliseconds, "route": route }),
        )
    }

    fn heard(&self) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let heard = self.send("heard", &Value::Null).unwrap();
            if heard != json!([]) {
                return heard;
            }
            assert!(Instant::now() < deadline, "it heard nothing");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn work_sends_commands_to_others_and_to_its_own_instance() {
    let callers = Callers::new("com.alice.calls");

    for (to, passed) in [
        ("window-2", "window-1 window-2"),
        ("window-1", "window-1 window-1"),
    ] {
        callers.pass("passInBackground", 0, &[to]).unwrap();
        assert_eq!(callers.heard(), json!([passed]));
    }
}

/// An instance and its work can both wait for another one at the same time, and the host keeps them
/// apart. It still finds the circle then.
#[test]
fn an_instance_waits_for_others_while_its_work_does() {
    let callers = Callers::new("com.alice.waits-twice");

    callers
        .pass("passInBackground", 250, &["window-3"])
        .unwrap();
    let passed = callers.pass("pass", 200, &["window-2"]);
    assert_eq!(passed, Ok(json!(["window-1", "window-2"])));
    assert_eq!(callers.heard(), json!(["window-1 window-3"]));

    callers
        .pass("passInBackground", 250, &["window-3"])
        .unwrap();
    let circle = callers.pass("pass", 200, &["window-2", "window-1"]);
    assert_eq!(circle, Err(CommandError::Circular));
    assert_eq!(callers.heard(), json!(["window-1 window-3"]));
}

/// It computes 10 seconds with half a core, so it takes 20. In the other window the work looks at the
/// clock all the time, which is asking the app something.
#[test]
fn work_that_hangs_stops_the_instance_after_10_seconds_of_computing() {
    let rig = Rig::windows("com.alice.hangs-behind", &["window-1", "window-2"]);
    let started = Instant::now();
    rig.work_in("window-2", "compute", "25000");

    rig.work_in("window-1", "never stop", "");

    let limit = started + Duration::from_secs(120);
    while rig.status("window-1") == "running" {
        assert!(Instant::now() < limit, "it still runs");
        thread::sleep(Duration::from_millis(100));
    }
    assert!(started.elapsed() >= Duration::from_secs(15));
    rig.until_stopped("window-1", "hung");
    assert!(rig.log()[0].contains("it took too long"), "{:?}", rig.log());
    let end = started + Duration::from_secs(26);
    thread::sleep(end.saturating_duration_since(Instant::now()));
    assert_eq!(rig.heard_in("window-2", 2)[1], "1 is done");
}

/// As one in another language that forgot them. The app says so, and the module goes on.
#[test]
fn a_module_without_the_exports_for_background_work_is_told() {
    // It starts work each time that its settings change, and keeps it.
    let starts = r#"(component
        (import "streamline:host/background@1.0.0" (instance $background
            (export "work" (type $work (sub resource)))
            (export "start" (func (param "entry" u32) (param "function" u32)
                (param "value" (list u8)) (result (own $work))))))
        (core module $memory (memory (export "memory") 1))
        (core instance $memory (instantiate $memory))
        (core func $start (canon lower (func $background "start")
            (memory (core memory $memory "memory"))))
        (core module $logic
            (import "host" "start" (func $start (param i32 i32 i32 i32) (result i32)))
            (func (export "changed")
                (drop (call $start (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)))))
        (core instance $logic (instantiate $logic (with "host" (instance
            (export "start" (func $start))))))
        (func $changed (canon lift (core func $logic "changed")))
        (instance (export "streamline:host/settings-listener@1.0.0")
            (export "changed" (func $changed))))"#;
    let logic = wat::parse_str(starts).unwrap();
    let more = format!("kind = \"headless\"\n{SETTINGS}");
    let rig = Rig::with_logic("com.alice.forgets", &logic, NOTES, &more);
    rig.wait_until_it_runs(&rig.module_id);

    for fade in 1..=10 {
        rig.choose(&format!("{{\"fade\": {fade}}}"));
        thread::sleep(Duration::from_millis(30));
    }

    let log = rig.log();
    let [told] = &log[..] else {
        panic!("{log:?}");
    };
    let problem = "a module starts background work and doesn't export the background-listener";
    assert!(told.contains(problem), "{told}");
    assert_eq!(rig.status(&rig.module_id), "running");
}
