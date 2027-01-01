//! The commands of the Microphone windows: they put the microphone of one window on air and take it off.
//! All else about it is in the settings of the window. What it does is in the store, see `Microphones`.
//!
//! They wait for nothing. The webview sends one after the answer to the one before, as Tauri can run two
//! of them in either order.

use std::sync::Arc;

use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::microphones::{Microphones, TalkError};
use tauri::State;

/// The talk button goes down: the microphone is on air until it goes up, and no longer locked.
#[tauri::command]
pub async fn microphone_ptt_down(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    window_id: String,
) -> Result<(), TalkError> {
    microphones(&audio_engine)?.ptt_down(&window_id).map(drop)
}

/// The talk button goes up. A microphone that is locked stays on air.
#[tauri::command]
pub async fn microphone_ptt_up(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    window_id: String,
) -> Result<(), TalkError> {
    microphones(&audio_engine)?.ptt_up(&window_id)
}

/// Keeps the microphone on air without a button that is held, or takes one that is locked off air.
#[tauri::command]
pub async fn microphone_lock(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    window_id: String,
    locked: bool,
) -> Result<(), TalkError> {
    let microphones = microphones(&audio_engine)?;
    if locked {
        microphones.lock_on_air(&window_id).map(drop)
    } else {
        microphones.unlock(&window_id)
    }
}

/// There is none without an audio engine.
fn microphones<'a>(
    audio_engine: &'a State<'_, Option<Arc<AudioEngine>>>,
) -> Result<&'a Arc<Microphones>, TalkError> {
    let audio_engine = audio_engine.as_ref().ok_or(TalkError::NoMicrophone)?;
    Ok(audio_engine.microphones())
}
