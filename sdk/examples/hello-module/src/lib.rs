//! The logic of a small plugin. It counts the songs that the decks play, says hello to whoever asks,
//! and pauses all decks at once. The user chooses how it says hello, and after how many songs it shows
//! a message. It speaks the language of the app, with the texts in `ui/messages/`.

use exports::com_example::hello::commands;
use serde::{Deserialize, Serialize};
use streamline_sdk::messages::{self, Kind};
use streamline_sdk::state::{self, Followed, Message, StateError};
use streamline_sdk::{CallError, Module, deck, log, settings, text};

// Makes the trait `commands::Guest` from the WIT file, and `export!` for the end of this file.
streamline_sdk::generate!({
    path: ["interfaces/hello.wit"],
    inline: "
        package com-example:hello-logic;
        world logic {
            export com-example:hello/commands@1.0.0;
        }
    ",
});

const HELLO: &str = "com.example:hello@1";

struct Hello {
    decks: Followed<deck::State>,
    songs_played: u32,
    settings: Settings,
}

/// The settings in the manifest.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    greeting: String,
    message_every: u32,
}

/// The state that others see, as `record fields` of the WIT file has it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Shown {
    songs_played: u32,
}

impl Module for Hello {
    fn start() -> Self {
        state::subscribe(&[deck::INTERFACE]).expect("the manifest requires the decks");
        let hello = Hello {
            decks: Followed::new(deck::INTERFACE),
            songs_played: 0,
            settings: Settings::read(),
        };
        hello.show();
        hello
    }

    fn receive(&mut self, message: Message) {
        if let Err(error) = self.decks.apply(&message) {
            log::warn(format_args!("a deck is left out: {error}"));
        }
        if let Message::Event(event) = &message
            && let Some(deck::Event::Ended { .. }) = deck::Event::read(event)
        {
            self.songs_played += 1;
            self.show();
            if self
                .songs_played
                .is_multiple_of(self.settings.message_every)
            {
                // It is only nice to know, so nothing happens when the app doesn't show it.
                let _ = messages::show(Kind::Info, &self.songs_played());
            }
        }
    }

    fn settings_changed(&mut self) {
        self.settings = Settings::read();
    }
}

impl Settings {
    fn read() -> Self {
        settings::read().expect("the struct has what the manifest has")
    }
}

impl Hello {
    fn show(&self) {
        let songs_played = self.songs_played;
        match state::publish(HELLO, &Shown { songs_played }) {
            // The user can turn the plugin off at any moment.
            Ok(()) | Err(StateError::NotRunning) => {}
            Err(error) => panic!("the state doesn't fit the WIT file: {error}"),
        }
    }

    /// In the language of the app.
    fn songs_played(&self) -> String {
        text("songsPlayed", &[("count", &self.songs_played)])
    }

    fn greet(&self, name: &str) -> Result<String, CallError> {
        if name.is_empty() {
            return Err(CallError::Failed("noName".to_owned()));
        }
        state::emit(HELLO, "greeted", &name)?;
        Ok(format!(
            "{} {name}! {}",
            self.settings.greeting,
            self.songs_played()
        ))
    }

    fn pause_all(&self) -> Result<u32, CallError> {
        let mut paused = 0;
        let mut failed = None;
        // Just after the start it doesn't know the decks yet, and `?` says so to who asks.
        for (deck_id, deck) in self.decks.all()? {
            if !deck.is_playing {
                continue;
            }
            match deck::pause(deck_id) {
                Ok(()) => paused += 1,
                // Its window was closed just now.
                Err(CallError::Unavailable) => {}
                Err(error) => failed = Some(error),
            }
        }
        failed.map_or(Ok(paused), Err)
    }
}

impl commands::Guest for Hello {
    fn greet(name: String) -> Result<String, CallError> {
        Hello::with(|hello| hello.greet(&name))
    }

    fn pause_all() -> Result<u32, CallError> {
        Hello::with(|hello| hello.pause_all())
    }
}

streamline_sdk::module!(Hello);
export!(Hello);
