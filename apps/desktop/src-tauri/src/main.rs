#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod layouts;
mod lifecycle;
mod native_quit;
mod plugins;
mod secrets;
#[cfg(test)]
mod security_tests;
mod settings;
mod state;
mod system;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use streamline_core::dialogs::Dialogs;
use streamline_core::health::Health;
use streamline_core::layouts::{Layouts, SAVE_DEBOUNCE};
use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::logging;
use streamline_core::media_protocol;
use streamline_core::onair::OnAir;
use streamline_core::paths::AppPaths;
use streamline_core::pool::{self, BackgroundPool};
use streamline_core::quit::QuitConfirmation;
use streamline_core::secrets::{OsKeychain, Secrets};
use streamline_core::settings::Settings;
use streamline_core::store::Store;
use streamline_core::toasts::Toasts;
use streamline_db::Writer;
#[cfg(debug_assertions)]
use tauri::Manager;

fn main() {
    let context = tauri::generate_context!();
    let paths =
        AppPaths::resolve(&context.config().identifier).expect("no app data folder for this user");
    let log_guard = logging::init(&paths.logs())
        .inspect_err(|err| eprintln!("logging is off: {err}"))
        .ok();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Streamline starting");

    let runtime = pool::tokio_runtime().expect("tokio runtime starts");
    tauri::async_runtime::set(runtime.handle().clone());
    let background_pool = BackgroundPool::new();
    let lifecycle = Lifecycle::new();
    lifecycle.on_shutdown(ShutdownStage::Jobs, "background pool", {
        let background_pool = background_pool.clone();
        move || background_pool.shutdown()
    });

    let db_writer = Arc::new(Writer::spawn(
        streamline_db::open(&paths.db()).expect("the database opens"),
    ));
    #[cfg(debug_assertions)]
    let bridge_db_writer = Arc::clone(&db_writer);
    lifecycle.on_shutdown(ShutdownStage::Db, "database writer", {
        let db_writer = Arc::clone(&db_writer);
        move || flush(&db_writer)
    });
    let layouts = Layouts::open(
        Arc::clone(&db_writer),
        streamline_db::open(&paths.db()).expect("the database opens"),
        runtime.handle().clone(),
        SAVE_DEBOUNCE,
    )
    .expect("the layouts load");
    lifecycle.on_shutdown(ShutdownStage::Modules, "layouts", {
        let layouts = layouts.clone();
        move || layouts.flush()
    });
    let secrets = Arc::new(
        Secrets::open(
            Box::new(OsKeychain::new(keychain_service(
                &context.config().identifier,
                paths.root(),
            ))),
            Arc::clone(&db_writer),
            streamline_db::open(&paths.db()).expect("the database opens"),
        )
        .expect("the secrets setting loads"),
    );

    let store = Arc::new(Store::new(store_epoch()));
    let settings = Arc::new(
        Settings::open(
            Arc::clone(&store),
            db_writer,
            streamline_db::open(&paths.db()).expect("the database opens"),
        )
        .expect("the settings load"),
    );
    let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
    let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
    let on_air = Arc::new(OnAir::default());
    let quit_confirmation = QuitConfirmation::new(Arc::clone(&on_air), Arc::clone(&dialogs));
    let health = Arc::new(Health::new(Arc::clone(&store)));
    let health_task = health.spawn(runtime.handle());
    lifecycle.on_shutdown(ShutdownStage::BackgroundWork, "health sampler", move || {
        health_task.abort()
    });

    let cache_dir = paths.cache();
    let media_origins = app_origins(context.config().build.dev_url.as_ref());
    let builder = tauri::Builder::default()
        .plugin(plugins::opener())
        .plugin(plugins::dialog())
        .register_asynchronous_uri_scheme_protocol(
            media_protocol::SCHEME,
            move |_app, request, responder| {
                let cache_dir = cache_dir.clone();
                let media_origins = media_origins.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    responder.respond(media_protocol::respond(
                        &cache_dir,
                        &media_origins,
                        &request,
                    ));
                });
            },
        );
    #[cfg(debug_assertions)]
    let builder = builder.plugin(plugins::mcp_bridge());
    #[cfg(debug_assertions)]
    let dev_inspect_hooks = streamline_dev_inspect::Hooks::default();
    #[cfg(debug_assertions)]
    let builder = builder.on_page_load(dev_inspect_hooks.load_timings.on_page_load());
    #[cfg(target_os = "macos")]
    let builder =
        builder.on_web_content_process_terminate(lifecycle::on_web_content_process_terminate);
    let exit_code = builder
        .manage(lifecycle)
        .invoke_handler(ipc::builder().invoke_handler())
        .manage(background_pool)
        .manage(store)
        .manage(toasts)
        .manage(dialogs)
        .manage(on_air)
        .manage(quit_confirmation)
        .manage(health)
        .manage(secrets)
        .manage(settings)
        .manage(layouts)
        .manage(state::StoreSubscriptions::default())
        .manage(paths)
        .on_window_event(state::on_window_event)
        .setup(move |app| {
            #[cfg(debug_assertions)]
            app.add_capability(include_str!("../debug-capabilities/mcp-bridge.json"))?;
            lifecycle::start(app)?;
            #[cfg(debug_assertions)]
            streamline_dev_inspect::start(
                app.handle().clone(),
                app.state::<AppPaths>().root(),
                bridge_db_writer,
                dev_inspect_hooks,
            )?;
            Ok(())
        })
        .build(context)
        .expect("error while building Streamline")
        .run_return(lifecycle::on_run_event);

    drop(log_guard);
    std::process::exit(exit_code);
}

/// The origins of the app's own pages: `tauri://localhost` on Linux and macOS,
/// `http://tauri.localhost` on Windows, and in dev builds, the ones Tauri points at `devUrl`, the
/// dev server.
fn app_origins(dev_url: Option<&tauri::Url>) -> Vec<String> {
    let mut origins = vec![
        "tauri://localhost".to_owned(),
        "http://tauri.localhost".to_owned(),
    ];
    if cfg!(dev) {
        origins.extend(dev_url.map(|url| url.origin().ascii_serialization()));
    }
    origins
}

/// Debug builds never use the installed app's keychain entries, and each data root gets entries
/// of its own, so runs with their own `STREAMLINE_DATA_DIR` don't share `encoder:N`. A debug run
/// without the override still shares the installed app's database.
fn keychain_service(identifier: &str, data_root: &Path) -> String {
    if cfg!(debug_assertions) {
        let mut hasher = DefaultHasher::new();
        data_root.hash(&mut hasher);
        format!("{identifier}-debug-{:08x}", hasher.finish() as u32)
    } else {
        identifier.to_owned()
    }
}

/// The writer commits its queue in order, so once this empty write is done, so is every write
/// queued before it.
fn flush(db_writer: &Writer) {
    loop {
        match db_writer.write(|_| Ok(())) {
            Ok(committed) => {
                let _ = committed.blocking_recv();
                return;
            }
            Err(streamline_db::Error::WriterFull) => thread::sleep(Duration::from_millis(10)),
            Err(_) => return,
        }
    }
}

/// Differs from run to run, so a subscriber can tell a restarted store apart.
fn store_epoch() -> u32 {
    let since_unix_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since_unix_epoch.as_secs() as u32
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[test]
    #[cfg(debug_assertions)]
    fn debug_builds_keep_their_passwords_apart_per_data_root() {
        let first_root = Path::new("/work/tree/.data");
        let service = keychain_service("com.example.App", first_root);

        assert!(service.starts_with("com.example.App-debug-"));
        assert_eq!(service, keychain_service("com.example.App", first_root));
        assert_ne!(
            service,
            keychain_service("com.example.App", Path::new("/other/tree/.data"))
        );
    }

    #[test]
    fn only_the_apps_own_pages_may_read_media() {
        let dev_url: tauri::Url = "http://localhost:1420".parse().unwrap();

        let origins = app_origins(Some(&dev_url));

        assert!(origins.contains(&"tauri://localhost".to_owned()));
        assert!(origins.contains(&"http://tauri.localhost".to_owned()));
        assert_eq!(
            origins.contains(&"http://localhost:1420".to_owned()),
            cfg!(dev)
        );
        assert_eq!(app_origins(None).len(), 2);
    }

    #[test]
    fn flush_waits_for_a_full_writer_queue() {
        let dir = tempfile::tempdir().unwrap();
        let db_writer =
            Writer::spawn(streamline_db::open(&dir.path().join("streamline.db")).unwrap());
        let (release, stalled) = mpsc::channel::<()>();
        let _stall = db_writer
            .write(move |_| {
                let _ = stalled.recv();
                Ok(())
            })
            .unwrap();
        while db_writer.write(|_| Ok(())).is_ok() {}

        let flushing = thread::spawn(move || flush(&db_writer));
        thread::sleep(Duration::from_millis(100));
        assert!(!flushing.is_finished());

        release.send(()).unwrap();
        flushing.join().unwrap();
    }
}
