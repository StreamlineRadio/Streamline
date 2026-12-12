#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod layouts;
mod lifecycle;
mod plugins;
mod secrets;
#[cfg(test)]
mod security_tests;
mod state;
mod system;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use streamline_core::layouts::{Layouts, SAVE_DEBOUNCE};
use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
use streamline_core::logging;
use streamline_core::paths::AppPaths;
use streamline_core::pool::{self, BackgroundPool};
use streamline_core::secrets::{OsKeychain, Secrets};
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
    lifecycle.on_shutdown(ShutdownStage::Jobs, {
        let background_pool = background_pool.clone();
        move || background_pool.shutdown()
    });

    let db_writer = Arc::new(Writer::spawn(
        streamline_db::open(&paths.db()).expect("the database opens"),
    ));
    lifecycle.on_shutdown(ShutdownStage::Db, {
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
    lifecycle.on_shutdown(ShutdownStage::Modules, {
        let layouts = layouts.clone();
        move || layouts.flush()
    });
    let secrets = Arc::new(
        Secrets::open(
            Box::new(OsKeychain::new(keychain_service(
                &context.config().identifier,
                paths.root(),
            ))),
            db_writer,
            streamline_db::open(&paths.db()).expect("the database opens"),
        )
        .expect("the secrets setting loads"),
    );

    let store = Arc::new(Store::new(store_epoch()));
    let toasts = Arc::new(Toasts::new(Arc::clone(&store)));

    let builder = tauri::Builder::default()
        .plugin(plugins::opener())
        .plugin(plugins::dialog());
    #[cfg(debug_assertions)]
    let builder = builder.plugin(plugins::mcp_bridge());
    let exit_code = builder
        .manage(lifecycle)
        .invoke_handler(ipc::builder().invoke_handler())
        .manage(background_pool)
        .manage(store)
        .manage(toasts)
        .manage(secrets)
        .manage(layouts)
        .manage(state::StoreSubscriptions::default())
        .manage(paths)
        .on_window_event(state::on_window_event)
        .setup(|app| {
            #[cfg(debug_assertions)]
            app.add_capability(include_str!("../debug-capabilities/mcp-bridge.json"))?;
            lifecycle::start(app)?;
            #[cfg(debug_assertions)]
            streamline_dev_inspect::start(app.handle().clone(), app.state::<AppPaths>().root())?;
            Ok(())
        })
        .build(context)
        .expect("error while building Streamline")
        .run_return(lifecycle::on_run_event);

    drop(log_guard);
    std::process::exit(exit_code);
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
