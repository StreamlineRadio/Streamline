#![cfg(target_family = "wasm")]

use std::any::Any;
use std::collections::HashMap;
use std::error::Error;
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use exports::test::background::commands;
use serde_json::{Map, Value, json};
use streamline_sdk::background::Sent;
use streamline_sdk::messages::{self, Kind};
use streamline_sdk::{
    CallError, Module, background, engine, folders, http, instance_id, language, log, settings,
    state, text, timers, window_name,
};

streamline_sdk::generate!({
    path: ["wit/background.wit"],
    inline: "
        package test:background-logic;
        world logic {
            export test:background/commands@1.0.0;
        }
    ",
});

const BACKGROUND: &str = "test:background@1";

/// The bytes of one upload that stays open.
const UPLOAD: usize = 8 << 20;

struct Background {
    started: Instant,
    settings_changes: u32,
    rings: Vec<u32>,
    /// Files and connections that stay open.
    open: Vec<Box<dyn Any>>,
    listener: Option<TcpListener>,
    /// An answer of a server that it reads in parts.
    answer: Option<http::Response>,
    works: Vec<background::Background>,
    /// What came of them.
    heard: Vec<String>,
}

impl Module for Background {
    /// Does at once what the setting `atStart` says, such as "name the window: Main".
    fn start() -> Self {
        let mut background = Background {
            started: Instant::now(),
            settings_changes: 0,
            rings: Vec::new(),
            open: Vec::new(),
            listener: None,
            answer: None,
            works: Vec::new(),
            heard: Vec::new(),
        };
        let settings: Map<String, Value> = settings::read().unwrap_or_default();
        let at_start = settings.get("atStart").and_then(Value::as_str);
        if let Some((what, text)) = at_start.and_then(|it| it.split_once(": ")) {
            background.act(what, text).unwrap();
        }
        background
    }

    fn settings_changed(&mut self) {
        self.settings_changes += 1;
    }

    fn timer_rang(&mut self, timer: u32) {
        self.rings.push(timer);
    }

    fn background_sent(&mut self, work: u32, value: Sent) {
        let mut value: String = value.read().unwrap();
        // All that it heard is one answer, and that has a limit.
        if value.len() > 10_000 {
            value = format!("{} bytes", value.len());
        }
        self.heard.push(format!("{work} sent {value}"));
    }

    fn background_ended(&mut self, work: u32, outcome: Result<(), String>) {
        self.heard.push(match outcome {
            Ok(()) => format!("{work} is done"),
            Err(reason) => format!("{work} failed: {reason}"),
        });
    }
}

impl commands::Guest for Background {
    fn act(what: String, text: String) -> Result<String, CallError> {
        Background::with(|background| background.act(&what, &text))
    }
}

impl Background {
    fn act(&mut self, what: &str, text: &str) -> Result<String, CallError> {
        match what {
            "log" => log::info(text),
            "warn" => log::warn(text),
            "print" => println!("{text}"),
            "print an error" => eprintln!("an error: {text}"),
            "print half a line" => eprint!("{text}"),
            "log a lot" => {
                (0..number(text)).for_each(|line| log::info(format_args!("line {line}")))
            }
            "panic" => panic!("{text}"),
            "print and panic" => {
                println!("{text}");
                panic!("after the print");
            }
            "count words" => return Ok(count_words(text)),
            "instance id" => return Ok(instance_id()),
            "language" => return Ok(language()),
            "text" => return Ok(text_with_values(text)),
            "settings" => {
                let settings: Map<String, Value> = settings::read().map_err(failed)?;
                return Ok(Value::Object(settings).to_string());
            }
            "settings changes" => return Ok(self.settings_changes.to_string()),
            "time" => {
                let time = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
                return Ok(time.as_millis().to_string());
            }
            "since the start" => return Ok(self.started.elapsed().as_micros().to_string()),
            "ring once" => return self.set(text, timers::once),
            "ring again and again" => return self.set(text, timers::every),
            "cancel" => timers::cancel(number(text)),
            "rings" => return Ok(format!("{:?}", std::mem::take(&mut self.rings))),
            "compute" => {
                let until = Instant::now() + Duration::from_millis(number(text).into());
                while Instant::now() < until {}
            }
            "never stop" => loop {
                std::hint::spin_loop();
            },
            "show" => messages::show(Kind::Info, text).map_err(failed)?,
            "warn the user" => messages::show(Kind::Warning, text).map_err(failed)?,
            "name the window" => window_name::set(text).map_err(failed)?,
            "name it after the first free" => {
                return window_name::set_first_free(text.split(' ')).map_err(failed);
            }
            "frame of the engine" => return Ok(engine::now().map_err(failed)?.to_string()),
            "read a file" => return fs::read_to_string(text).map_err(failed),
            "write a file" => {
                let (path, content) = text.split_once('\n').unwrap();
                fs::write(path, content).map_err(failed)?;
            }
            "add to a file" => {
                let (path, content) = text.split_once('\n').unwrap();
                let file = File::options().append(true).open(path);
                let mut file = file.map_err(failed)?;
                file.write_all(content.as_bytes()).map_err(failed)?;
            }
            "fill a file" => return fill_a_file(text).map_err(failed),
            "rename a file" => {
                let (from, to) = text.split_once('\n').unwrap();
                fs::rename(from, to).map_err(failed)?;
            }
            "delete a file" => fs::remove_file(text).map_err(failed)?,
            "make a folder" => fs::create_dir_all(text).map_err(failed)?,
            "delete a folder" => fs::remove_dir_all(text).map_err(failed)?,
            "list a folder" => return list_a_folder(text).map_err(failed),
            "describe" => {
                let metadata = fs::metadata(text).map_err(failed)?;
                let kind = if metadata.is_dir() { "folder" } else { "file" };
                let age = metadata.modified().map_err(failed)?.elapsed();
                let is_new = age.is_ok_and(|age| age < Duration::from_secs(60));
                return Ok(format!("{kind} {} {is_new}", metadata.len()));
            }
            "real path" => {
                let path = fs::canonicalize(text).map_err(failed)?;
                return Ok(path.to_str().unwrap().to_owned());
            }
            "own folder" => return Ok(folders::own().into_os_string().into_string().unwrap()),
            "folder of the user" => return Ok(folder_of_the_user(text)),
            "write in its own folder" => {
                let (name, content) = text.split_once('\n').unwrap();
                fs::write(folders::own().join(name), content).map_err(failed)?;
            }
            "make a typed folder" => {
                fs::create_dir_all(folders::path_from(text)).map_err(failed)?;
            }
            "list the folder of a file" => {
                let file = folders::path_from(text);
                let folder = file.parent().unwrap().to_str().unwrap();
                return list_a_folder(folder).map_err(failed);
            }
            "connect" => return talk(text).map_err(failed),
            "keep files open" => return Ok(self.keep_open(text, |path| File::open(path))),
            "keep ports open" => {
                return Ok(self.keep_open(text, |address| UdpSocket::bind(address)));
            }
            "keep connections open" => {
                return Ok(self.keep_open(text, |address| TcpStream::connect(address)));
            }
            "listen" => {
                let listener = TcpListener::bind("127.0.0.1:0").map_err(failed)?;
                let address = listener.local_addr().map_err(failed)?;
                self.listener = Some(listener);
                return Ok(address.to_string());
            }
            "keep callers" => {
                let listener = self.listener.take().unwrap();
                let kept = self.keep_open(text, |_| listener.accept());
                self.listener = Some(listener);
                return Ok(kept);
            }
            "get a page" => {
                return http::get(text)
                    .and_then(http::Response::text)
                    .map_err(failed);
            }
            "ask a server" => return ask(text).map_err(failed),
            "start an answer" => {
                let answer = request(text).send().map_err(failed)?;
                let status = answer.status().to_string();
                self.answer = Some(answer);
                return Ok(status);
            }
            // At most this many bytes.
            "read the answer" => {
                let mut part = vec![0; number(text) as usize];
                let answer = self.answer.as_mut().unwrap();
                let length = answer.read(&mut part).map_err(failed)?;
                return Ok(String::from_utf8_lossy(&part[..length]).into_owned());
            }
            // Without keeping it, so it can be larger than what a command may give.
            "measure an answer" => {
                let answer = http::get(text).map_err(failed)?;
                let mut answer = BufReader::with_capacity(64 << 10, answer);
                let length = io::copy(&mut answer, &mut io::sink()).map_err(failed)?;
                return Ok(length.to_string());
            }
            "keep answers open" => return Ok(self.keep_open(text, |url| http::get(url))),
            "keep what was read" => {
                return Ok(self.keep_open(text, |url| {
                    let mut answer = http::get(url)?;
                    answer.read_to_end(&mut Vec::new())?;
                    Ok(answer)
                }));
            }
            "keep uploads open" => {
                return Ok(self.keep_open(text, |url| {
                    let upload = http::request("POST", url).body(vec![0; UPLOAD]);
                    upload.send()
                }));
            }
            "close everything" => {
                self.open.clear();
                self.listener = None;
                self.answer = None;
            }
            "take memory" => {
                let megabytes: usize = text.parse().unwrap();
                return Ok(vec![1_u8; megabytes << 20].len().to_string());
            }
            "start work" => return Ok(self.start_work(text)),
            "start work often" => {
                let (times, text) = text.split_once('\n').unwrap();
                for _ in 0..number(times) {
                    self.start_work(text);
                }
            }
            "stop work" => self.works.clear(),
            "stop work and start" => {
                self.works.clear();
                return Ok(self.start_work(text));
            }
            "stop work and delete a folder" => {
                self.works.clear();
                fs::remove_dir_all(text).map_err(failed)?;
            }
            "start work and stop it later" => {
                let _work = self.start_work(text);
                thread::sleep(Duration::from_millis(300));
                self.works.clear();
            }
            "heard" => return Ok(json!(std::mem::take(&mut self.heard)).to_string()),
            // These are for background work.
            "send each" => {
                for word in text.split(' ') {
                    background::send(&word).map_err(failed)?;
                }
            }
            "send bytes" => background::send(&"x".repeat(number(text) as usize)).map_err(failed)?,
            "print and sleep" => {
                println!("{text}");
                thread::sleep(Duration::from_secs(60));
            }
            "read a file and log" => {
                let _ = fs::read_to_string(text);
                log::info("it went on");
            }
            "write and sleep" => {
                let mut file = File::create(text).map_err(failed)?;
                file.write_all(b"the first song").map_err(failed)?;
                background::send(&"it has the file").map_err(failed)?;
                thread::sleep(Duration::from_secs(60));
            }
            "keep memory" => {
                let megabytes: usize = text.parse().unwrap();
                let memory = vec![1_u8; megabytes << 20];
                background::send(&"it has the memory").map_err(failed)?;
                thread::sleep(Duration::from_secs(60));
                return Ok(memory.len().to_string());
            }
            "use the plugin" => Background::with(|_| ()),
            "follow" => state::subscribe(&[text])?,
            "publish" => state::publish(BACKGROUND, &json!({ "title": text }))?,
            "environment" => {
                let variables: Vec<_> = std::env::vars().collect();
                let arguments: Vec<_> = std::env::args().collect();
                return Ok(format!("{variables:?} {arguments:?}"));
            }
            "sleep" => thread::sleep(Duration::from_millis(number(text).into())),
            "read the input" => {
                let mut line = String::new();
                io::stdin().read_line(&mut line).map_err(failed)?;
                return Ok(line);
            }
            "exit" => std::process::exit(0),
            _ => return Err(CallError::Unsupported),
        }
        Ok(String::new())
    }

    /// `text` is what the work does, and the text for that. It gives the id of the work.
    fn start_work(&mut self, text: &str) -> String {
        let (what, text) = text.split_once('\n').unwrap();
        let started = background::start(work, (what.to_owned(), text.to_owned()));
        let id = started.id().to_string();
        self.works.push(started);
        id
    }

    /// `text` is what to open and how often. Says how many opened, and why no more did.
    fn keep_open<T: 'static>(
        &mut self,
        text: &str,
        open: impl Fn(&str) -> io::Result<T>,
    ) -> String {
        let (what, times) = text.split_once('\n').unwrap();
        for opened in 0..number(times) {
            match open(what) {
                Ok(it) => self.open.push(Box::new(it)),
                Err(err) => return format!("{opened} {err:?}"),
            }
        }
        times.to_owned()
    }

    /// `text` is the id and the milliseconds, such as `7 100`.
    fn set(
        &self,
        text: &str,
        set: fn(u32, Duration) -> Result<(), timers::TooManyTimers>,
    ) -> Result<String, CallError> {
        let (id, milliseconds) = text.split_once(' ').unwrap();
        let time = Duration::from_millis(number(milliseconds).into());
        set(number(id), time).map_err(failed)?;
        Ok(String::new())
    }
}

/// Does the same as a command, and sends the answer.
fn work((what, text): (String, String)) -> Result<(), Box<dyn Error>> {
    let answer = Background::start().act(&what, &text);
    background::send(&answer.map_err(|err| format!("{err:?}"))?)?;
    Ok(())
}

/// `text` is the path and the megabytes. It writes them one by one, and says how many bytes it then
/// reads from the file, also one by one.
fn fill_a_file(text: &str) -> io::Result<String> {
    let (path, megabytes) = text.split_once('\n').unwrap();
    let mut megabyte = vec![1; 1 << 20];
    let mut file = File::create(path)?;
    for _ in 0..number(megabytes) {
        file.write_all(&megabyte)?;
    }
    drop(file);
    let mut file = File::open(path)?;
    let mut length = 0;
    loop {
        match file.read(&mut megabyte)? {
            0 => return Ok(length.to_string()),
            read => length += read,
        }
    }
}

fn list_a_folder(path: &str) -> io::Result<String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let slash = if entry.file_type()?.is_dir() { "/" } else { "" };
        names.push(format!("{}{slash}", entry.file_name().to_str().unwrap()));
    }
    names.sort();
    Ok(names.join(", "))
}

fn folder_of_the_user(name: &str) -> String {
    let folder = match name {
        "home" => folders::home(),
        "music" => folders::music(),
        "documents" => folders::documents(),
        "downloads" => folders::downloads(),
        _ => panic!("the user has no folder {name}"),
    };
    folder.map_or("nothing".to_owned(), |folder| {
        folder.into_os_string().into_string().unwrap()
    })
}

/// Says hello to a server and gives the line that it answers.
fn talk(address: &str) -> io::Result<String> {
    let mut server = TcpStream::connect(address)?;
    server.write_all(b"hello\n")?;
    let mut answer = String::new();
    BufReader::new(server).read_line(&mut answer)?;
    Ok(answer)
}

/// A request with these fields, such as `{"url": "https://example.org", "timeout": 100}`.
fn request(asked: &str) -> http::Request {
    let asked: Value = serde_json::from_str(asked).unwrap();
    let method = asked["method"].as_str().unwrap_or("GET");
    let mut request = http::request(method, asked["url"].as_str().unwrap());
    for header in asked["headers"].as_array().into_iter().flatten() {
        let part = |index: usize| header[index].as_str().unwrap();
        request = request.header(part(0), part(1));
    }
    if let Some(body) = asked["body"].as_str() {
        request = request.body(body);
    }
    if let Some(length) = asked["bodyLength"].as_u64() {
        request = request.body(vec![b'x'; length as usize]);
    }
    if let Some(timeout) = asked["timeout"].as_u64() {
        request = request.timeout(Duration::from_millis(timeout));
    }
    request
}

/// The whole answer to such a request, as
/// `{"url": "", "status": 200, "headers": [["name", "value"]], "text": ""}`.
fn ask(asked: &str) -> io::Result<String> {
    let answer = request(asked).send()?;
    let headers: Vec<_> = answer.headers().collect();
    let mut told = json!({ "url": answer.url(), "status": answer.status(), "headers": headers });
    told["text"] = answer.text()?.into();
    Ok(told.to_string())
}

/// Such as `a 2, b 1`.
fn count_words(text: &str) -> String {
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for word in text.split_whitespace() {
        *counts.entry(word).or_default() += 1;
    }
    let mut counts: Vec<_> = counts
        .iter()
        .map(|(word, count)| format!("{word} {count}"))
        .collect();
    counts.sort();
    counts.join(", ")
}

/// `asked` is the key and the values, such as `played count=3 folder=Intro`.
fn text_with_values(asked: &str) -> String {
    let mut parts = asked.split(' ');
    let key = parts.next().unwrap();
    let values: Vec<_> = parts.map(|part| part.split_once('=').unwrap()).collect();
    let values: Vec<_> = values
        .iter()
        .map(|(name, value)| (*name, value as &dyn Display))
        .collect();
    text(key, &values)
}

fn number(text: &str) -> u32 {
    text.parse().unwrap()
}

fn failed(error: impl std::fmt::Debug) -> CallError {
    CallError::Failed(format!("{error:?}"))
}

streamline_sdk::module!(Background);
export!(Background);
