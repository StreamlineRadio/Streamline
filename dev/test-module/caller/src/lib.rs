#![cfg(target_family = "wasm")]

use std::thread;
use std::time::Duration;

use exports::test::caller::commands;
use streamline_sdk::background::{self, Sent};
use streamline_sdk::{CallError, Module, instance_id};
use test::caller::client;

streamline_sdk::generate!({
    path: ["wit/caller.wit"],
    inline: "
        package test:caller-logic;
        world logic {
            import test:caller/client@1.0.0;
            export test:caller/commands@1.0.0;
        }
    ",
    generate_all,
});

#[derive(Default)]
struct Caller {
    works: Vec<background::Background>,
    heard: Vec<String>,
}

impl Module for Caller {
    fn start() -> Self {
        Caller::default()
    }

    fn background_sent(&mut self, _work: u32, value: Sent) {
        self.heard.push(value.read().unwrap());
    }
}

impl commands::Guest for Caller {
    fn pass(milliseconds: u32, route: Vec<String>) -> Result<Vec<String>, CallError> {
        thread::sleep(Duration::from_millis(milliseconds.into()));
        let mut passed = vec![instance_id()];
        if let [next, rest @ ..] = &route[..] {
            passed.extend(client::pass(next, milliseconds, rest)?);
        }
        Ok(passed)
    }

    fn pass_in_background(milliseconds: u32, route: Vec<String>) -> Result<(), CallError> {
        let work = background::start(pass, (milliseconds, route));
        Caller::with(|caller| caller.works.push(work));
        Ok(())
    }

    fn heard() -> Result<Vec<String>, CallError> {
        Ok(Caller::with(|caller| std::mem::take(&mut caller.heard)))
    }
}

fn pass((milliseconds, route): (u32, Vec<String>)) -> Result<(), background::TooLarge> {
    let passed = <Caller as commands::Guest>::pass(milliseconds, route);
    background::send(&match passed {
        Ok(passed) => passed.join(" "),
        Err(err) => format!("{err:?}"),
    })
}

streamline_sdk::module!(Caller);
export!(Caller);
