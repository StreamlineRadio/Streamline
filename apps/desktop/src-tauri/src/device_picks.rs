//! Which audio devices are picked somewhere, so the app doesn't forget what it calls them.

use std::error::Error;

use streamline_broadcast::microphones::MicrophoneSettings;
use streamline_broadcast::outputs::OutputSettings;
use streamline_core::device_names::{Direction, Picked};
use streamline_core::layouts::{LOCAL_OUTPUT_MODULE_ID, Layouts, MICROPHONE_MODULE_ID};
use streamline_core::settings::Settings;

/// The devices that a window of any layout or the clock is set to. `None` when that can't be read.
pub fn picked(layouts: &Layouts, settings: &Settings) -> Option<Picked> {
    read(layouts, settings)
        .inspect_err(|err| tracing::warn!(%err, "cannot read which audio devices are picked"))
        .ok()
}

fn read(layouts: &Layouts, settings: &Settings) -> Result<Picked, Box<dyn Error>> {
    let mut picked = Picked::new();
    for settings_json in layouts.settings_of(LOCAL_OUTPUT_MODULE_ID)? {
        let device_id = OutputSettings::from_json(&settings_json).device_id;
        picked.extend(device_id.map(|device_id| (Direction::Output, device_id)));
    }
    for settings_json in layouts.settings_of(MICROPHONE_MODULE_ID)? {
        let device_id = MicrophoneSettings::from_json(&settings_json).device_id;
        picked.extend(device_id.map(|device_id| (Direction::Input, device_id)));
    }
    // The setting doesn't say which way the sound of the device goes.
    let clock = settings.audio_clock()?;
    picked
        .extend([Direction::Output, Direction::Input].map(|direction| (direction, clock.clone())));
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use streamline_core::settings::{SettingKey, SettingValue};
    use streamline_core::store::Store;
    use streamline_db::Writer;

    use super::*;
    use crate::decks::tests::{Rig, layout};

    #[test]
    fn the_picks_of_every_layout_and_the_clock_count_also_before_they_are_saved() {
        let rig = Rig::new();
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("settings.db");
        let db_writer = Arc::new(Writer::spawn(streamline_db::open(&database).unwrap()));
        let conn = streamline_db::open(&database).unwrap();
        let settings = Settings::open(Arc::new(Store::new(1)), db_writer, conn).unwrap();
        let clock = SettingValue::Text("host:clock".to_owned());
        settings.set(SettingKey::AudioClock, clock).unwrap();
        for (layout_id, module_id, settings_json) in [
            (
                "main",
                LOCAL_OUTPUT_MODULE_ID,
                json!({"deviceId": "host:desk"}),
            ),
            ("other", LOCAL_OUTPUT_MODULE_ID, json!({"volume": 0.5})),
            (
                "third",
                MICROPHONE_MODULE_ID,
                json!({"deviceId": "host:mic"}),
            ),
        ] {
            let mut layout = layout(layout_id, &[]);
            layout.is_active = layout_id == "main";
            layout.instances[0].module_id = module_id.to_owned();
            layout.instances[0].settings_json = settings_json.to_string();
            rig.layouts.save(layout).unwrap();
        }
        let is_known = |expected: &[(Direction, &str)]| {
            let mut expected: Picked = expected
                .iter()
                .map(|(direction, id)| (*direction, (*id).to_owned()))
                .collect();
            expected.insert((Direction::Output, "host:clock".to_owned()));
            expected.insert((Direction::Input, "host:clock".to_owned()));
            assert_eq!(picked(&rig.layouts, &settings), Some(expected));
        };
        is_known(&[
            (Direction::Output, "host:desk"),
            (Direction::Input, "host:mic"),
        ]);

        let window_id = rig.layouts.active().unwrap().instances[0].id.clone();
        rig.layouts
            .keep_setting(&window_id, OutputSettings::DEVICE_ID, json!("host:booth"));
        is_known(&[
            (Direction::Output, "host:booth"),
            (Direction::Input, "host:mic"),
        ]);
    }
}
