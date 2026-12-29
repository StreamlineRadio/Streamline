#![cfg(target_family = "wasm")]

use std::collections::HashMap;
use std::fmt::Display;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use exports::test::background::commands;
use serde_json::{Map, Value};
use streamline_sdk::messages::{self, Kind};
use streamline_sdk::{CallError, Module, instance_id, language, log, settings, text, timers};

streamline_sdk::generate!({
    path: ["wit/background.wit"],
    inline: "
        package test:background-logic;
        world logic {
            export test:background/commands@1.0.0;
        }
    ",
});

struct Background {
    started: Instant,
    settings_changes: u32,
    rings: Vec<u32>,
}

impl Module for Background {
    fn start() -> Self {
        Background {
            started: Instant::now(),
            settings_changes: 0,
            rings: Vec::new(),
        }
    }

    fn settings_changed(&mut self) {
        self.settings_changes += 1;
    }

    fn timer_rang(&mut self, timer: u32) {
        self.rings.push(timer);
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
            "show" => messages::show(Kind::Info, text).map_err(failed)?,
            "warn the user" => messages::show(Kind::Warning, text).map_err(failed)?,
            "read a file" => return std::fs::read_to_string(text).map_err(failed),
            "connect" => drop(std::net::TcpStream::connect(text).map_err(failed)?),
            "environment" => {
                let variables: Vec<_> = std::env::vars().collect();
                let arguments: Vec<_> = std::env::args().collect();
                return Ok(format!("{variables:?} {arguments:?}"));
            }
            "sleep" => std::thread::sleep(Duration::from_millis(1)),
            "read the input" => {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line).map_err(failed)?;
                return Ok(line);
            }
            "exit" => std::process::exit(0),
            _ => return Err(CallError::Unsupported),
        }
        Ok(String::new())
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
