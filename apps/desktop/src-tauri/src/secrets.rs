//! Stream passwords go into the host through these commands and never come back out: no command
//! returns one. The stream task resolves them itself. The webview names the encoder a password is
//! for and the server it belongs to. It can only do that together with the password itself, so it
//! can't give a stored password another server. Only the save of the encoder (`encoder_save`) does,
//! and only for the server and the encoder that the user said yes to in a message of the system that
//! the host shows itself (`secret_use_for_server`). The host holds that yes, once, until the save.

use std::sync::Arc;

use secrecy::SecretString;
use streamline_broadcast::encoders::{Encoders, password_ref};
use streamline_core::secrets::{SecretError, SecretFallback, SecretStorage, Secrets, StreamServer};
use streamline_core::settings::{SettingKey, Settings};
use streamline_core::toasts::{Toast, Toasts};
use tauri::State;

use crate::encoder_configs::{EncoderConfigs, RunConfig};
use crate::server_question::{PasswordMove, ServerQuestions};

/// Stores the password of a saved encoder, which goes to `server` and to no other one. On
/// `noKeychain` nothing was stored: ask the user, pass the answer to `secret_choose_fallback`, then
/// store again. On `keychainLocked` the password is in memory only, like after
/// `secret_keep_in_memory`, and the same toast says so. The keychain's own older copy stays,
/// unused, so a locked keychain isn't asked to unlock again. A restart of an encoder that runs on a
/// password the user entered at its start uses the stored one from then on.
#[tauri::command]
pub async fn secret_store(
    secrets: State<'_, Arc<Secrets>>,
    configs: State<'_, Arc<EncoderConfigs>>,
    encoders: State<'_, Arc<Encoders>>,
    toasts: State<'_, Arc<Toasts>>,
    encoder_id: String,
    server: StreamServer,
    password: String,
) -> Result<SecretStorage, SecretError> {
    let secrets = Arc::clone(&secrets);
    let configs = Arc::clone(&configs);
    let encoders = Arc::clone(&encoders);
    let password = SecretString::from(password);
    let storage = blocking(move || {
        secrets
            .store(&ref_of_saved(&configs, &encoder_id)?, &server, password)
            .inspect(|_| encoders.forget_entered_password(&encoder_id))
    })
    .await?;
    if storage == SecretStorage::KeychainLocked {
        toasts.raise(Toast::warning("secret_not_stored"));
    }
    Ok(storage)
}

/// The user's answer when there's no keychain. The settings show it as `secrets.fileFallback`.
#[tauri::command]
pub async fn secret_choose_fallback(
    secrets: State<'_, Arc<Secrets>>,
    settings: State<'_, Arc<Settings>>,
    fallback: SecretFallback,
) -> Result<(), SecretError> {
    let secrets = Arc::clone(&secrets);
    let settings = Arc::clone(&settings);
    blocking(move || {
        secrets.choose_fallback(fallback)?;
        if let Err(err) = settings.reload(SettingKey::SecretsFileFallback) {
            tracing::warn!(%err, "cannot publish the fallback answer to the settings");
        }
        Ok(())
    })
    .await
}

/// For a password that couldn't be stored: keeps it in memory until the app quits, so the stream
/// that starts with it can connect, removes the older copies of the password, and raises a toast
/// that says what happened. Nothing is stored, so the user has to enter it again after a restart.
#[tauri::command]
pub async fn secret_keep_in_memory(
    secrets: State<'_, Arc<Secrets>>,
    configs: State<'_, Arc<EncoderConfigs>>,
    encoders: State<'_, Arc<Encoders>>,
    toasts: State<'_, Arc<Toasts>>,
    encoder_id: String,
    server: StreamServer,
    password: String,
) -> Result<(), SecretError> {
    let secrets = Arc::clone(&secrets);
    let configs = Arc::clone(&configs);
    let encoders = Arc::clone(&encoders);
    let password = SecretString::from(password);
    blocking(move || {
        secrets
            .keep_in_memory_only(&ref_of_saved(&configs, &encoder_id)?, &server, password)
            .inspect(|()| encoders.forget_entered_password(&encoder_id))
    })
    .await?;
    toasts.raise(Toast::warning("secret_not_stored"));
    Ok(())
}

/// The server the stored password of a saved encoder is for, or `None` when it has none. Never the
/// password: the webview shows the server, and that is all it learns.
#[tauri::command]
pub async fn secret_server(
    secrets: State<'_, Arc<Secrets>>,
    configs: State<'_, Arc<EncoderConfigs>>,
    encoder_id: String,
) -> Result<Option<StreamServer>, SecretError> {
    let secrets = Arc::clone(&secrets);
    let configs = Arc::clone(&configs);
    blocking(move || secrets.stored_server(&ref_of_saved(&configs, &encoder_id)?)).await
}

/// Asks the user, in a message of the system, whether the stored password of a saved encoder may go
/// to `server` instead of the server it is stored for. The message names both, from what the host
/// has stored and from `server`, and no command answers it. Resolves to the answer. Nothing moves
/// now: after a yes the host holds it, for this encoder and exactly these two servers, and the
/// password goes to `server` when `encoder_save` saves the encoder with `server`. That is once. The
/// yes lapses after 10 minutes, when the encoder is saved with another server or after it, when the
/// password is stored, kept in memory or deleted, when `secret_cancel_use_for_server` is called, and
/// when the app quits. A new question for the encoder takes the place of the yes of the one before,
/// also when it is answered with a no. It also resolves to yes, without asking and without holding
/// anything, when `server` already gets the password: the server it is stored for, or that one with
/// TLS turned on.
///
/// Rejects with `invalid` when the encoder has no stored password, when another question is open,
/// when `server` can't be shown whole, or when the stored password was changed or removed while the
/// question was open: then no yes is held. The password is never read.
#[tauri::command]
pub async fn secret_use_for_server(
    secrets: State<'_, Arc<Secrets>>,
    configs: State<'_, Arc<EncoderConfigs>>,
    questions: State<'_, Arc<ServerQuestions>>,
    encoder_id: String,
    server: StreamServer,
) -> Result<bool, SecretError> {
    let secrets = Arc::clone(&secrets);
    let configs = Arc::clone(&configs);
    let (secrets_to_read, configs_to_read) = (Arc::clone(&secrets), Arc::clone(&configs));
    let (secret_ref, stored_for) = blocking(move || {
        let secret_ref = ref_of_saved(&configs_to_read, &encoder_id)?;
        secrets_to_read.cancel_approved_move(&secret_ref);
        let stored_for = secrets_to_read.stored_server(&secret_ref)?;
        Ok::<_, SecretError>((secret_ref, stored_for))
    })
    .await?;
    let stored_for = stored_for
        .ok_or_else(|| SecretError::Invalid("no password is stored for this encoder".to_owned()))?;
    if server.takes_password_saved_for(&stored_for) {
        return Ok(true);
    }
    let change = PasswordMove::new(stored_for, server)?;
    if !questions.ask(&change).await? {
        return Ok(false);
    }
    let held =
        blocking(move || secrets.approve_move(&secret_ref, change.from(), change.to())).await?;
    if held {
        Ok(true)
    } else {
        Err(SecretError::Invalid(
            "the stored password changed while the question was open".to_owned(),
        ))
    }
}

/// Drops the yes that `secret_use_for_server` holds for the encoder: the user closed the dialog, or
/// no longer wants it. It can only take a yes away, so no script gains from calling it.
#[tauri::command]
pub async fn secret_cancel_use_for_server(
    secrets: State<'_, Arc<Secrets>>,
    configs: State<'_, Arc<EncoderConfigs>>,
    encoder_id: String,
) -> Result<(), SecretError> {
    let secrets = Arc::clone(&secrets);
    let configs = Arc::clone(&configs);
    blocking(move || {
        secrets.cancel_approved_move(&ref_of_saved(&configs, &encoder_id)?);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn secret_delete(
    secrets: State<'_, Arc<Secrets>>,
    encoder_id: String,
) -> Result<(), SecretError> {
    let secrets = Arc::clone(&secrets);
    blocking(move || secrets.delete(&password_ref(&encoder_id))).await
}

/// The ref for the password of an encoder that is saved and streams. Without one, deleting the
/// encoder would never remove the password.
fn ref_of_saved(configs: &EncoderConfigs, encoder_id: &str) -> Result<String, SecretError> {
    match configs.get(encoder_id) {
        Ok(RunConfig::Stream(_)) => Ok(password_ref(encoder_id)),
        other => {
            tracing::warn!(?other, "a password came in for an encoder that has none");
            Err(SecretError::Invalid(
                "no encoder that streams is saved under this id".to_owned(),
            ))
        }
    }
}

/// The keychain may wait on its unlock prompt, and storing waits for the DB writer.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the secrets work does not panic")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use secrecy::SecretString;
    use streamline_broadcast::encoders::Encoders;
    use streamline_broadcast::test_host::{config, open_toasts};
    use streamline_core::health::Health;
    use streamline_core::onair::OnAir;
    use streamline_core::secrets::{Keychain, KeychainError, Secrets, StreamServer};
    use streamline_core::settings::Settings;
    use streamline_core::store::Store;
    use streamline_core::toasts::Toasts;
    use streamline_db::Writer;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::EncoderConfigs;
    use crate::ipc::WEBVIEW_ORIGIN;

    fn server() -> StreamServer {
        StreamServer {
            host: "radio.example".to_owned(),
            port: 8000,
            tls: false,
        }
    }

    struct NoKeychain;

    impl Keychain for NoKeychain {
        fn set(&self, _secret_ref: &str, _password: &SecretString) -> Result<(), KeychainError> {
            Err(KeychainError::Unavailable)
        }

        fn get(&self, _secret_ref: &str) -> Result<SecretString, KeychainError> {
            Err(KeychainError::Unavailable)
        }

        fn delete(&self, _secret_ref: &str) -> Result<(), KeychainError> {
            Err(KeychainError::Unavailable)
        }
    }

    struct LockedKeychain;

    impl Keychain for LockedKeychain {
        fn set(&self, _secret_ref: &str, _password: &SecretString) -> Result<(), KeychainError> {
            Err(KeychainError::Locked)
        }

        fn get(&self, _secret_ref: &str) -> Result<SecretString, KeychainError> {
            Err(KeychainError::Locked)
        }

        fn delete(&self, _secret_ref: &str) -> Result<(), KeychainError> {
            Err(KeychainError::Locked)
        }
    }

    fn main_window(dir: &TempDir) -> (Arc<Secrets>, WebviewWindow<MockRuntime>, Arc<Store>) {
        main_window_with(dir, Box::new(NoKeychain))
    }

    fn main_window_with(
        dir: &TempDir,
        keychain: Box<dyn Keychain>,
    ) -> (Arc<Secrets>, WebviewWindow<MockRuntime>, Arc<Store>) {
        let db_path = dir.path().join("streamline.db");
        let db_writer = Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap()));
        let configs = EncoderConfigs::new(
            Arc::clone(&db_writer),
            streamline_db::open(&db_path).unwrap(),
        );
        let store = Arc::new(Store::new(1));
        let settings = Arc::new(
            Settings::open(
                Arc::clone(&store),
                Arc::clone(&db_writer),
                streamline_db::open(&db_path).unwrap(),
            )
            .unwrap(),
        );
        let secrets = Arc::new(
            Secrets::open(keychain, db_writer, streamline_db::open(&db_path).unwrap()).unwrap(),
        );
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let encoders = Encoders::new(
            None,
            Arc::clone(&secrets),
            Arc::new(Health::new(Arc::clone(&store))),
            Arc::clone(&toasts),
            Arc::new(OnAir::new(Arc::clone(&store))),
            Arc::clone(&store),
            tauri::async_runtime::handle().inner().clone(),
        );
        let app = mock_builder()
            .manage(Arc::clone(&secrets))
            .manage(Arc::new(configs))
            .manage(Arc::new(encoders))
            .manage(settings)
            .manage(toasts)
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        let mut encoder = serde_json::to_value(config(8000, "/live")).unwrap();
        encoder["encoderId"] = "1".into();
        encoder["name"] = "Main".into();
        let saved = invoke(
            &window,
            "encoder_save",
            serde_json::json!({ "encoder": encoder }),
        );
        assert_eq!(saved, serde_json::Value::Null);
        (secrets, window, store)
    }

    /// The reply as the webview gets it, success or error.
    fn invoke(
        window: &WebviewWindow<MockRuntime>,
        command: &str,
        args: serde_json::Value,
    ) -> serde_json::Value {
        let reply = get_ipc_response(
            window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        match reply {
            Ok(body) => body.deserialize().expect("a JSON reply"),
            Err(err) => err,
        }
    }

    #[test]
    fn the_webview_stores_a_password_but_never_gets_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let (secrets, window, _store) = main_window(&dir);
        let store = serde_json::json!({"encoderId": "1", "server": server(), "password": "hackme"});

        let no_keychain = invoke(&window, "secret_store", store.clone());
        let chosen = invoke(
            &window,
            "secret_choose_fallback",
            serde_json::json!({"fallback": "askAtStart"}),
        );
        let stored = invoke(&window, "secret_store", store);

        assert_eq!(no_keychain, serde_json::json!({"kind": "noKeychain"}));
        assert_eq!(chosen, serde_json::Value::Null);
        assert_eq!(stored, serde_json::json!("memory"));
        assert!(secrets.resolve("encoder:1", &server()).is_some());
        let deleted = invoke(
            &window,
            "secret_delete",
            serde_json::json!({"encoderId": "1"}),
        );
        assert_eq!(deleted, serde_json::Value::Null);
        assert!(secrets.resolve("encoder:1", &server()).is_none());
    }

    #[test]
    fn the_settings_show_the_fallback_answer_once_the_user_gave_it() {
        let dir = tempfile::tempdir().unwrap();
        let (_secrets, window, _store) = main_window(&dir);
        let key = serde_json::json!({"key": "secrets.fileFallback"});

        let before = invoke(&window, "settings_get", key.clone());
        invoke(
            &window,
            "secret_choose_fallback",
            serde_json::json!({"fallback": "localFile"}),
        );
        let file = invoke(&window, "settings_get", key.clone());
        invoke(
            &window,
            "secret_choose_fallback",
            serde_json::json!({"fallback": "askAtStart"}),
        );
        let ask = invoke(&window, "settings_get", key);

        assert_eq!(before, serde_json::Value::Null);
        assert_eq!(file, serde_json::json!(true));
        assert_eq!(ask, serde_json::json!(false));
    }

    #[test]
    fn a_password_that_could_not_be_stored_is_kept_in_memory_and_the_user_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let (secrets, window, store) = main_window(&dir);

        let kept = invoke(
            &window,
            "secret_keep_in_memory",
            serde_json::json!({"encoderId": "1", "server": server(), "password": "hackme"}),
        );

        assert_eq!(kept, serde_json::Value::Null);
        assert!(secrets.resolve("encoder:1", &server()).is_some());
        let open = open_toasts(&store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "secret_not_stored");
        assert!(!open.to_string().contains("hackme"));
    }

    #[test]
    fn a_password_the_locked_keychain_would_not_take_is_kept_in_memory_and_the_user_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let (secrets, window, store) = main_window_with(&dir, Box::new(LockedKeychain));

        let stored = invoke(
            &window,
            "secret_store",
            serde_json::json!({"encoderId": "1", "server": server(), "password": "hackme"}),
        );

        assert_eq!(stored, serde_json::json!("keychainLocked"));
        assert!(secrets.resolve("encoder:1", &server()).is_some());
        let open = open_toasts(&store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "secret_not_stored");
        assert!(!open.to_string().contains("hackme"));
    }

    #[test]
    fn a_password_the_user_chose_not_to_save_is_stored_without_a_toast() {
        let dir = tempfile::tempdir().unwrap();
        let (_secrets, window, store) = main_window(&dir);

        invoke(
            &window,
            "secret_choose_fallback",
            serde_json::json!({"fallback": "askAtStart"}),
        );
        let stored = invoke(
            &window,
            "secret_store",
            serde_json::json!({"encoderId": "1", "server": server(), "password": "hackme"}),
        );

        assert_eq!(stored, serde_json::json!("memory"));
        assert_eq!(open_toasts(&store).as_array().unwrap().len(), 0);
    }

    #[test]
    fn a_refused_password_is_neither_kept_nor_announced() {
        let dir = tempfile::tempdir().unwrap();
        let (secrets, window, store) = main_window(&dir);

        let refused = invoke(
            &window,
            "secret_keep_in_memory",
            serde_json::json!({"encoderId": "../hackme", "server": server(), "password": "hackme"}),
        );

        assert_eq!(refused["kind"], "invalid");
        assert!(secrets.resolve("encoder:../hackme", &server()).is_none());
        assert_eq!(open_toasts(&store).as_array().unwrap().len(), 0);
        assert!(!refused.to_string().contains("hackme"));
    }

    #[test]
    fn the_not_stored_toast_has_its_text_in_every_language() {
        for messages in [
            include_str!("../../ui/messages/en.json"),
            include_str!("../../ui/messages/nl.json"),
        ] {
            let messages: serde_json::Value = serde_json::from_str(messages).unwrap();
            assert!(messages["secret_not_stored"].as_str().unwrap().len() > 20);
        }
    }

    #[test]
    fn a_refused_password_is_not_echoed_back() {
        let dir = tempfile::tempdir().unwrap();
        let (_secrets, window, _store) = main_window(&dir);

        let refused = invoke(
            &window,
            "secret_store",
            serde_json::json!({"encoderId": "1", "server": server(), "password": "h".repeat(2000)}),
        );
        let bad_ref = invoke(
            &window,
            "secret_store",
            serde_json::json!({"encoderId": "../hackme", "server": server(), "password": "hackme"}),
        );

        assert_eq!(refused["kind"], "invalid");
        assert_eq!(bad_ref["kind"], "invalid");
        for reply in [refused, bad_ref] {
            let reply = reply.to_string();
            assert!(
                !reply.contains("hackme") && !reply.contains("hhhh"),
                "{reply}"
            );
        }
    }
}
