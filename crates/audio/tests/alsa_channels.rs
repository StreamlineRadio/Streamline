//! How many channels a sound card records, on the real ALSA with the made-up cards of
//! `alsa_cards.conf`. ALSA reads that file in place of its own, so no real card is opened.
#![cfg(target_os = "linux")]

use std::process::Command;

use streamline_audio::backend::Backend;
use streamline_audio::clock::ClockState;
use streamline_audio::input::{DeviceInput, find_input};
use streamline_audio::xruns::XrunCounters;
use streamline_core::settings::AudioHost;

const CARDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/alsa_cards.conf");
const CARDS_ENV: &str = "ALSA_CONFIG_PATH";
const TEST: &str = "a_sound_card_records_every_channel_it_has";

#[test]
fn a_sound_card_records_every_channel_it_has() {
    // ALSA reads the variable once, so it has to be there before this process starts.
    if std::env::var(CARDS_ENV).as_deref() != Ok(CARDS) {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env(CARDS_ENV, CARDS)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }

    for (device_id, channels) in [
        ("alsa:hw:CARD=Interface,DEV=0", 8),
        ("alsa:plughw:CARD=Interface,DEV=0", 8),
        ("alsa:hw:CARD=Headset,DEV=0", 1),
        ("alsa:plughw:CARD=Headset,DEV=0", 1),
    ] {
        let found = find_input(Backend::Device, AudioHost::Alsa, Some(device_id)).unwrap();
        let (_input, reader) =
            DeviceInput::open(found, 256, ClockState::new(), &XrunCounters::default()).unwrap();

        assert_eq!(reader.channels(), channels, "{device_id}");
    }
}
