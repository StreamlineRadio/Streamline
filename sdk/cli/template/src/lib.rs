//! The logic of the plugin. It counts how often the user clicked the button in the window.

use exports::com_example::my_plugin_counter::commands;
use serde::Serialize;
use streamline_sdk::state::{self, StateError};
use streamline_sdk::{CallError, Module};

// Makes the trait `commands::Guest` from the WIT file, and `export!` for the end of this file.
streamline_sdk::generate!({
    path: ["interfaces/counter.wit"],
    inline: "
        package com-example:my-plugin-logic;
        world logic {
            export com-example:my-plugin-counter/commands@1.0.0;
        }
    ",
});

const COUNTER: &str = "com.example:my-plugin-counter@1";

/// Each window has one. The fields are those of `record fields` in the WIT file.
#[derive(Default, Serialize)]
struct Counter {
    count: u32,
}

impl Module for Counter {
    fn start() -> Self {
        let counter = Counter::default();
        counter.show();
        counter
    }
}

impl Counter {
    fn show(&self) {
        match state::publish(COUNTER, self) {
            // The user can close the window at any moment.
            Ok(()) | Err(StateError::NotRunning) => {}
            Err(error) => panic!("the state doesn't fit the WIT file: {error}"),
        }
    }
}

impl commands::Guest for Counter {
    fn add() -> Result<(), CallError> {
        Counter::with(|counter| {
            counter.count += 1;
            counter.show();
        });
        Ok(())
    }
}

streamline_sdk::module!(Counter);
export!(Counter);
