wit_bindgen::generate!({
    path: "../../wit-modules",
    world: "deck-module",
    generate_all,
});

use exports::streamline::deck::commands::{CallError, Guest, SongRef};

struct Deck;

impl Guest for Deck {
    fn load(song: SongRef) -> Result<String, CallError> {
        if song.title.is_empty() {
            return Err(CallError::Failed("the song has no title".to_string()));
        }
        Ok(format!("loaded {} (#{})", song.title, song.id))
    }
}

export!(Deck);
