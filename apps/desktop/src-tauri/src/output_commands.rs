//! The commands of the Local Output: they list the devices, pick one and set the volume.

use std::sync::{Arc, Mutex, PoisonError};

use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::local_output::{MAX_DEVICE_ID_LENGTH, OutputDeviceView, OutputError};
use streamline_core::settings::Settings;
use tauri::State;

/// The output devices of the audio host in use. The null backend has none. Call it again to
/// refresh: the host tells nobody when a device comes or goes.
#[tauri::command]
pub async fn output_devices(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Vec<OutputDeviceView>, OutputError> {
    let audio_engine = engine(&audio_engine)?;
    blocking(move || {
        let devices = audio_engine.output_devices().map_err(|err| {
            tracing::warn!(%err, "the output devices could not be listed");
            OutputError::Failed {
                message: err.to_string(),
            }
        })?;
        Ok(devices.into_iter().map(OutputDeviceView::from).collect())
    })
    .await
}

/// Held from opening a picked device until it is stored, so two quick picks are stored in the
/// order they opened.
static OUTPUT_PICK: Mutex<()> = Mutex::new(());

/// Plays the output on the device with this id, from `output_devices`, and makes it the clock.
/// The next start opens it again. When it doesn't open, the output stays as it was.
#[tauri::command]
pub async fn output_select(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    settings: State<'_, Arc<Settings>>,
    device_id: String,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    if device_id.is_empty() || device_id.chars().count() > MAX_DEVICE_ID_LENGTH {
        return Err(OutputError::Invalid {
            message: format!("a device id has 1 to {MAX_DEVICE_ID_LENGTH} characters"),
        });
    }
    let settings = Arc::clone(&settings);
    blocking(move || {
        let _pick = OUTPUT_PICK.lock().unwrap_or_else(PoisonError::into_inner);
        audio_engine.select_output(&device_id).map_err(|err| {
            tracing::warn!(%err, device = device_id, "the picked output device did not open");
            OutputError::from(err)
        })?;
        settings
            .set_output_device(&device_id)
            .map_err(|err| OutputError::NotSaved {
                message: err.to_string(),
            })
    })
    .await
}

/// Linear gain, from 0 to 1. Only the device gets it: the encoders don't.
#[tauri::command]
pub async fn output_set_volume(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    volume: f64,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    if !(0.0..=1.0).contains(&volume) {
        return Err(OutputError::Invalid {
            message: "the volume is from 0 to 1".to_owned(),
        });
    }
    audio_engine.set_output_volume(volume as f32)
}

fn engine(
    audio_engine: &State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Arc<AudioEngine>, OutputError> {
    audio_engine.inner().clone().ok_or(OutputError::NoEngine)
}

/// Listing and opening devices wait on the audio host.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the output work does not panic")
}
