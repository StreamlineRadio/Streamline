wit_bindgen::generate!({
    path: "../../wit-modules",
    world: "queue-module",
    generate_all,
});

use streamline::deck::client;
use streamline::spike_modules::dialogs;

struct Queue;

impl Guest for Queue {
    fn push_next(deck: String) -> Result<String, CallError> {
        let song =
            dialogs::pick_song().ok_or_else(|| CallError::Failed("no song picked".to_string()))?;
        client::load(&deck, &song)
    }

    fn spin() {
        loop {
            core::hint::spin_loop();
        }
    }
}

export!(Queue);
