//! The commands that start and stop the encoders.

use std::sync::Arc;

use streamline_broadcast::encoders::{EncoderError, Encoders, EnteredPassword, StreamConfig};
use tauri::{AppHandle, Manager, Runtime, State};

/// Starts the stream of `config`, in place of a running one with the same encoder id. A stream
/// that the server refuses for good (a wrong password, a forbidden source, no such mount) stops
/// its encoder and is gone.
///
/// `entered` is what the user entered for this start. A reconnect and a restart of the running
/// encoder use it again, and it goes when the encoder stops or another password is saved. Without
/// it the stream reads the stored password. When that gives none, the encoder stops and the answer
/// is `noPassword`: ask the user, and start with what they enter.
///
/// Returns whether the encoder started. It did not when it was stopped while the keychain waited
/// on its unlock prompt.
#[tauri::command]
pub async fn encoder_start(
    encoders: State<'_, Arc<Encoders>>,
    config: StreamConfig,
    entered: Option<EnteredPassword>,
) -> Result<bool, EncoderError> {
    let encoders = Arc::clone(&encoders);
    let has_password = blocking(move || encoders.start(config, entered)).await?;
    match has_password.await {
        Ok(true) => Ok(true),
        Ok(false) => Err(EncoderError::NoPassword),
        Err(_) => Ok(false),
    }
}

/// Stops the stream and the encoder. An id that isn't running is left alone.
#[tauri::command]
pub async fn encoder_stop<R: Runtime>(app: AppHandle<R>, encoder_id: String) {
    let encoders = Arc::clone(&app.state::<Arc<Encoders>>());
    blocking(move || encoders.stop(&encoder_id)).await
}

/// Stopping an encoder waits for its thread to flush.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the encoder work does not panic")
}
