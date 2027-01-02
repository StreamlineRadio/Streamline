#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio_buffer;
mod clipboard;
mod connections;
mod deck;
mod deck_interface;
mod decks;
mod device_picks;
mod encoder_commands;
mod encoder_configs;
mod file_drop;
mod first_run;
#[cfg(target_os = "linux")]
mod graphics;
mod ipc;
mod last_press;
mod layouts;
mod library;
mod library_interface;
mod lifecycle;
#[cfg(target_os = "linux")]
mod lost_release;
mod microphone_commands;
mod microphone_interface;
mod module_commands;
mod module_switches;
mod module_ui;
mod native_quit;
mod navigation;
mod output_commands;
#[cfg(target_os = "linux")]
mod page_start;
mod page_watch;
mod plugin_discovery;
mod plugin_folder;
mod plugin_installs;
mod plugin_removal;
mod plugins;
mod process_usage;
mod second_launch;
mod secrets;
#[cfg(test)]
mod security_tests;
#[cfg(target_os = "linux")]
mod select_popup;
mod server_question;
mod settings;
mod state;
mod system;
mod system_input;
mod system_message;
mod ui_messages;
mod window_place;

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use streamline_audio::backend::Backend;
use streamline_audio::device_watch::DeviceWatch;
#[cfg(debug_assertions)]
use streamline_broadcast::audio::AudioEngine;
use streamline_broadcast::audio::{self, RunningEngine};
use streamline_broadcast::encoders::Encoders;
use streamline_broadcast::now_playing;
#[cfg(debug_assertions)]
use streamline_broadcast::slow_sink::SlowSink;
use streamline_core::device_names::DeviceNames;
use streamline_core::dialogs::Dialogs;
use streamline_core::health::Health;
use streamline_core::launch::LaunchRequests;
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
use streamline_core::single_instance::Handover;
use streamline_core::store::Store;
use streamline_core::toasts::Toasts;
use streamline_core::window_defaults::WindowDefaults;
use streamline_core::window_place::PlaceKeeper;
use streamline_db::Writer;
use streamline_library::Library;
use streamline_media::{Deck, ReadGate};
use streamline_plugin_api::interfaces;
use streamline_plugin_host::{
    CompileCache, CompileProgram, InstalledPackage, Installer, LifecycleParts, ModuleLifecycle,
    ModuleUis, Modules, PluginSource, UnpackCache, compile_if_asked, is_package_file, ui_protocol,
};
use tauri::Manager;

use crate::audio_buffer::AudioBuffer;
use crate::connections::ConnectionMessages;
use crate::deck::DeckShared;
use crate::decks::Decks;
use crate::encoder_configs::EncoderConfigs;
use crate::file_drop::DroppedFiles;
use crate::module_switches::ModuleSwitches;
use crate::plugin_discovery::PluginDiscovery;
use crate::plugin_folder::PluginFolder;
use crate::plugin_installs::PluginInstalls;
use crate::window_place::MainWindowPlace;

/// Debug builds count every allocation inside a real-time section, and warn when they find one.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn main() {
    compile_if_asked();
    let context = tauri::generate_context!();
    #[cfg(debug_assertions)]
    let context = {
        let mut context = context;
        plugins::allow_mcp_helper_scripts(context.config_mut());
        context
    };
    let paths =
        AppPaths::resolve(&context.config().identifier).expect("no app data folder for this user");
    // Never dropped: `exit` below skips destructors, so the data folder stays locked until the
    // process is gone.
    let instance = second_launch::claim_data_folder(&paths);
    #[cfg(target_os = "linux")]
    graphics::set_webkit_variables(&paths.db());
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
    if let Err(err) =
        layouts.create_first_run_layout(&first_run::layout_name(ui_messages::language()))
    {
        tracing::warn!(%err, "cannot make the first-run layout");
    }
    lifecycle.on_shutdown(ShutdownStage::Modules, "layouts", {
        let layouts = layouts.clone();
        move || layouts.flush()
    });
    let window_defaults = WindowDefaults::new(
        Arc::clone(&db_writer),
        streamline_db::open(&paths.db()).expect("the database opens"),
    );
    let main_window_place = MainWindowPlace::new(PlaceKeeper::open(
        Arc::clone(&db_writer),
        &streamline_db::open(&paths.db()).expect("the database opens"),
    ));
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
            Arc::clone(&db_writer),
            streamline_db::open(&paths.db()).expect("the database opens"),
        )
        .expect("the settings load"),
    );
    let device_names = Arc::new(DeviceNames::open(
        Arc::clone(&db_writer),
        &streamline_db::open(&paths.db()).expect("the database opens"),
        device_picks::picked(&layouts, &settings).as_ref(),
    ));
    let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
    let dialogs = Arc::new(Dialogs::new(Arc::clone(&store)));
    let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
    let modules = Arc::new(Modules::new(Arc::clone(&store), interfaces::all()));
    // Whoever starts and stops modules lets the webviews load their UI here.
    let module_uis = Arc::new(ModuleUis::default());
    let unpack_cache = Arc::new(UnpackCache::new(paths.plugin_unpack_cache()));
    let module_lifecycle = start_modules(
        &lifecycle,
        LifecycleParts {
            store: Arc::clone(&store),
            modules: Arc::clone(&modules),
            uis: Arc::clone(&module_uis),
            built_ins: plugin_discovery::bundled(),
            unpack_cache: Arc::clone(&unpack_cache),
            compile_program: CompileProgram::this_app()
                .expect("the system knows which program runs"),
            compile_cache: Arc::new(CompileCache::new(paths.plugin_compile_cache())),
            tasks: runtime.handle().clone(),
            db_writer: Arc::clone(&db_writer),
            language: ui_messages::language().to_owned(),
            host_functions: Arc::new(|_| Ok(())),
        },
        &streamline_db::open(&paths.db()).expect("the database opens"),
        &layouts,
        &window_defaults,
        &paths.plugins(),
    );
    let plugin_installs = PluginInstalls::new(
        Installer::new(
            Arc::clone(&module_lifecycle),
            unpack_cache,
            streamline_db::open(&paths.db()).expect("the database opens"),
            paths.plugins(),
        ),
        Arc::clone(&module_lifecycle),
        Arc::clone(&store),
        Arc::clone(&toasts),
        runtime.handle().clone(),
    );
    let plugin_folder = Arc::new(PluginFolder {
        path: paths.plugin_drop_in(),
        installs: Arc::clone(&plugin_installs),
        toasts: Arc::clone(&toasts),
        db_writer: Arc::clone(&db_writer),
        tasks: runtime.handle().clone(),
    });
    let quit_confirmation = QuitConfirmation::new(Arc::clone(&on_air), Arc::clone(&dialogs));
    let health = Arc::new(Health::new(Arc::clone(&store)));
    health.set_pool(&background_pool);
    let health_task = health.spawn(runtime.handle());
    lifecycle.on_shutdown(ShutdownStage::BackgroundWork, "health sampler", move || {
        health_task.abort()
    });

    // The decks and the library share the gate, so scans yield to any deck.
    let read_gate = Arc::new(ReadGate::new());
    let library = Arc::new(Library::new(
        streamline_db::open(&paths.db()).expect("the database opens"),
        Arc::clone(&db_writer),
        Arc::clone(&store),
        background_pool.clone(),
        Arc::clone(&read_gate),
    ));
    let running_engine = audio::start(
        Backend::from_env(),
        settings.audio_host().expect("the settings load"),
        &store,
        &toasts,
        &health,
        Arc::clone(&device_names),
    );
    let audio_engine = running_engine.as_deref().cloned();
    let device_watch = Arc::new(DeviceWatch::start(
        Backend::from_env().unwrap_or(Backend::Null),
        settings.audio_host().expect("the settings load"),
        Arc::clone(&store),
        device_names,
        {
            let (layouts, settings) = (layouts.clone(), Arc::clone(&settings));
            let audio_engine = audio_engine.clone();
            move || {
                let mut picked = device_picks::picked(&layouts, &settings)?;
                picked.extend(audio_engine.iter().flat_map(|it| it.devices_of_windows()));
                Some(picked)
            }
        },
    ));
    stop_audio_at_quit(&lifecycle, running_engine);
    if let Some(audio_engine) = &audio_engine {
        audio::follow_outputs(
            audio_engine,
            &settings,
            Arc::clone(&device_watch),
            runtime.handle(),
        );
    }
    let audio_buffer = AudioBuffer::new(
        Arc::clone(&settings),
        audio_engine.clone(),
        Arc::clone(&on_air),
        Arc::clone(&dialogs),
    );
    let decks = audio_engine.as_ref().map(|audio_engine| {
        let shared = Arc::new(DeckShared {
            store: Arc::clone(&store),
            toasts: Arc::clone(&toasts),
            library: Mutex::new(streamline_db::open(&paths.db()).expect("the database opens")),
            cache_dir: paths.cache(),
        });
        let named_modules = Arc::clone(&module_lifecycle);
        let named_microphones = Arc::clone(audio_engine.microphones());
        let named_outputs = Arc::clone(audio_engine.outputs());
        start_decks(
            &lifecycle,
            Decks::new(
                shared,
                Arc::clone(audio_engine),
                layouts.clone(),
                runtime.handle().clone(),
                move || Deck::new(Arc::clone(&read_gate)),
            )
            .with_messages(ConnectionMessages::new(
                Arc::clone(&on_air),
                Arc::clone(&toasts),
                ui_messages::language(),
                move |module_id| named_modules.name(module_id),
                move |window_id| {
                    let of_microphone = named_microphones.device_of(window_id);
                    of_microphone.unwrap_or_else(|| named_outputs.device_of(window_id))
                },
                runtime.handle().clone(),
            )),
        )
    });
    if let Some(decks) = &decks {
        deck_interface::provide(&modules, Arc::clone(decks));
    }
    if let Some(audio_engine) = &audio_engine {
        microphone_interface::provide(&modules, audio_engine);
    }
    let library_desk = library_interface::provide(
        &modules,
        Arc::clone(&library),
        decks.clone(),
        streamline_db::open(&paths.db()).expect("the database opens"),
    )
    .expect("the library loads");
    // Well before the database, so what the last change did is saved.
    lifecycle.on_shutdown(
        ShutdownStage::Jobs,
        "library changes of modules",
        move || library_desk.close(),
    );
    let encoder_configs = Arc::new(EncoderConfigs::new(
        db_writer,
        streamline_db::open(&paths.db()).expect("the database opens"),
        layouts.clone(),
        decks.clone(),
    ));
    let titles = now_playing::follow(&lifecycle, &store, layouts.clone(), runtime.handle());
    let encoders = start_encoders(
        &lifecycle,
        Encoders::new(
            audio_engine.clone(),
            Arc::clone(&secrets),
            Arc::clone(&health),
            Arc::clone(&toasts),
            Arc::clone(&on_air),
            Arc::clone(&store),
            runtime.handle().clone(),
        )
        .with_titles(titles),
    );
    connections::follow_plugins(
        runtime.handle(),
        &module_lifecycle,
        layouts.clone(),
        decks.clone(),
    );
    let module_switches = Arc::new(ModuleSwitches::new(
        Arc::clone(&module_lifecycle),
        decks.clone(),
        Arc::clone(&encoders),
        audio_engine.clone(),
        Arc::clone(&on_air),
        Arc::clone(&dialogs),
        layouts.clone(),
    ));

    let plugin_discovery = PluginDiscovery::new(
        paths.clone(),
        plugin_discovery::bundled(),
        streamline_db::open(&paths.db()).expect("the database opens"),
        background_pool.clone(),
    );

    let dropped_files = Arc::new(DroppedFiles::new(Arc::clone(&store)));
    dropped_files.install_with({
        let plugin_installs = Arc::clone(&plugin_installs);
        move |path| plugin_installs.open(path, PluginSource::File)
    });
    let launch_requests = Arc::new(LaunchRequests::default());
    let cache_dir = paths.cache();
    let media_origins = app_origins(context.config().build.dev_url.as_ref());
    let builder = tauri::Builder::default()
        .plugin(plugins::opener())
        .plugin(plugins::dialog())
        .plugin(plugins::clipboard())
        .plugin(navigation::guard())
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
        )
        .register_asynchronous_uri_scheme_protocol(ui_protocol::SCHEME, {
            let module_uis = Arc::clone(&module_uis);
            move |webview, request, responder| {
                module_ui::respond(webview.app_handle(), &module_uis, &request, |response| {
                    responder.respond(response)
                });
            }
        });
    #[cfg(debug_assertions)]
    let builder = builder.plugin(plugins::mcp_bridge());
    #[cfg(debug_assertions)]
    let mut dev_inspect_hooks = dev_inspect_hooks(
        encoders.audio_engine(),
        encoders.slow_sink(),
        Arc::clone(&dropped_files),
        Arc::clone(&launch_requests),
    );
    #[cfg(debug_assertions)]
    let builder = builder.on_page_load(dev_inspect_hooks.load_timings.on_page_load());
    #[cfg(target_os = "macos")]
    let builder =
        builder.on_web_content_process_terminate(lifecycle::on_web_content_process_terminate);
    let in_background = lifecycle::starts_in_background();
    #[cfg(target_os = "macos")]
    let builder = builder.activate_ignoring_other_apps(!in_background);
    let library_at_start = Arc::clone(&library);
    let settings_at_start = Arc::clone(&settings);
    let instance_at_start = Arc::clone(&instance);
    let take_launch = {
        let launch_requests = Arc::clone(&launch_requests);
        let plugin_installs = Arc::clone(&plugin_installs);
        move |handover: &Handover| {
            launch_requests.receive(handover);
            for file in launch_requests.take_files(is_package_file) {
                plugin_installs.open(file, PluginSource::File);
            }
        }
    };
    let plugin_installs_at_start = Arc::clone(&plugin_installs);
    let plugin_folder_at_start = Arc::clone(&plugin_folder);
    let plugin_discovery_at_start = Arc::clone(&plugin_discovery);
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
        .manage(encoders)
        .manage(audio_engine)
        .manage(device_watch)
        .manage(encoder_configs)
        .manage(decks)
        .manage(dropped_files)
        .manage(launch_requests)
        .manage(Arc::new(system::PickedPaths::default()))
        .manage(audio_buffer)
        .manage(settings)
        .manage(layouts)
        .manage(window_defaults)
        .manage(main_window_place)
        .manage(library)
        .manage(modules)
        .manage(module_lifecycle)
        .manage(module_switches)
        .manage(page_watch::OpeningWindows::default())
        .manage(plugin_installs)
        .manage(plugin_folder)
        .manage(plugin_discovery)
        .manage(state::StoreSubscriptions::default())
        .manage(paths)
        .on_window_event(|window, event| {
            state::on_window_event(window, event);
        })
        .setup(move |app| {
            #[cfg(debug_assertions)]
            app.add_capability(include_str!("../debug-capabilities/mcp-bridge.json"))?;
            app.manage(Arc::new(clipboard::SystemClipboard(app.handle().clone()))
                as Arc<dyn clipboard::TextClipboard>);
            app.manage(Arc::new(server_question::ServerQuestions::new(Box::new(
                server_question::NativeQuestion(app.handle().clone()),
            ))));
            lifecycle::start(app, in_background)?;
            page_watch::start(app.handle(), module_uis);
            second_launch::listen(&instance_at_start, app.handle(), {
                let take_launch = take_launch.clone();
                move |handover| take_launch(&handover)
            })?;
            tauri::async_runtime::spawn_blocking(move || {
                plugin_installs_at_start.remove_unused();
                take_launch(&Handover::of_this_process());
            });
            let database = app.state::<AppPaths>().db();
            match plugin_discovery_at_start.scan() {
                Ok(scan) => {
                    tauri::async_runtime::spawn(
                        plugin_folder_at_start.announce_found(scan, database),
                    );
                }
                Err(err) => tracing::warn!(%err, "can't look for plugins"),
            }
            tauri::async_runtime::spawn_blocking(move || {
                library::resume_adding(&library_at_start);
                library::check_at_start(&library_at_start, &settings_at_start);
            });
            #[cfg(debug_assertions)]
            {
                let modules = Arc::clone(&app.state::<Arc<ModuleLifecycle>>());
                let crashing_modules = Arc::clone(&modules);
                dev_inspect_hooks.load_module = Some(Box::new(move |path| {
                    module_ui::load_package(&modules, path).map_err(|err| err.to_string())
                }));
                dev_inspect_hooks.crash_module =
                    Some(Box::new(move |window_id| crashing_modules.crash(window_id)));
                let app_handle = app.handle().clone();
                dev_inspect_hooks.pop_out_module = Some(Box::new(move |instance_id, module_id| {
                    module_ui::open_pop_out(&app_handle, instance_id, module_id)
                        .map_err(|err| err.to_string())
                }));
                let dev_inspect = streamline_dev_inspect::start(
                    app.handle().clone(),
                    app.state::<AppPaths>().root(),
                    bridge_db_writer,
                    dev_inspect_hooks,
                )?;
                app.state::<Lifecycle>().on_shutdown(
                    ShutdownStage::Jobs,
                    "dev-inspect",
                    move || dev_inspect.stop(),
                );
            }
            Ok(())
        })
        .build(context)
        .expect("error while building Streamline")
        .run_return(lifecycle::on_run_event);

    drop(log_guard);
    std::process::exit(exit_code);
}

/// Stops the engine at quit, after the encoders.
fn stop_audio_at_quit(lifecycle: &Lifecycle, running_engine: Option<RunningEngine>) {
    lifecycle.on_shutdown(ShutdownStage::EngineAndDevices, "audio engine", move || {
        drop(running_engine)
    });
}

/// Starts the installed plugins in the windows of the active layout, and ends whatever runs at quit.
/// When the database can't tell which are installed there are none, so their windows don't wait.
fn start_modules(
    lifecycle: &Lifecycle,
    parts: LifecycleParts,
    db_reader: &streamline_db::Connection,
    layouts: &Layouts,
    window_defaults: &WindowDefaults,
    plugins_folder: &Path,
) -> Arc<ModuleLifecycle> {
    let modules = ModuleLifecycle::new(parts, db_reader).expect("the module switches load");
    module_switches::follow_defaults(&modules, window_defaults);
    module_switches::follow_layout(&modules, layouts);
    let installed = InstalledPackage::list(db_reader, plugins_folder)
        .inspect_err(|err| tracing::warn!(%err, "can't read the installed plugins"));
    modules.installed(installed.unwrap_or_default());
    lifecycle.on_shutdown(ShutdownStage::Modules, "modules", {
        let modules = Arc::clone(&modules);
        move || modules.shutdown()
    });
    modules
}

/// Stops the decks at quit with the modules, after the engine. `ModuleSwitches` starts them.
fn start_decks(lifecycle: &Lifecycle, decks: Decks) -> Arc<Decks> {
    let decks = Arc::new(decks);
    lifecycle.on_shutdown(ShutdownStage::Modules, "decks", {
        let decks = Arc::clone(&decks);
        move || decks.stop()
    });
    decks
}

/// Stops the encoders at quit, before the engine.
fn start_encoders(lifecycle: &Lifecycle, encoders: Encoders) -> Arc<Encoders> {
    let encoders = Arc::new(encoders);
    lifecycle.on_shutdown(ShutdownStage::Encoders, "encoders", {
        let encoders = Arc::clone(&encoders);
        move || encoders.stop_all()
    });
    encoders
}

/// What dev-inspect reads and breaks of the engine and the streams.
#[cfg(debug_assertions)]
fn dev_inspect_hooks(
    audio_engine: Option<Arc<AudioEngine>>,
    slow_sink: SlowSink,
    dropped_files: Arc<DroppedFiles>,
    launch_requests: Arc<LaunchRequests>,
) -> streamline_dev_inspect::Hooks {
    let stats_engine = audio_engine.clone();
    let fake_device_engine = audio_engine.clone();
    let dragged_files = Arc::clone(&dropped_files);
    streamline_dev_inspect::Hooks {
        engine_stats: Some(Box::new(move || {
            stats_engine
                .as_ref()
                .map_or(serde_json::Value::Null, |audio_engine| audio_engine.stats())
        })),
        drop_device: Some(Box::new(move |device_id| {
            audio_engine
                .as_ref()
                .ok_or("the app runs without an audio engine")?
                .outputs()
                .drop_device(device_id)
        })),
        open_fake_device: Some(Box::new(move |device_id| {
            fake_device_engine
                .as_ref()
                .ok_or("the app runs without an audio engine")?
                .outputs()
                .open_fake_device(device_id)
        })),
        slow_sink: Some(Box::new(move |kbps| {
            slow_sink.set(kbps);
            Ok(())
        })),
        drag_files: Some(Box::new(move |paths, at| {
            dragged_files.enter(paths, at.x, at.y);
        })),
        drop_files: Some(Box::new(move |paths, at| match at {
            Some(streamline_dev_inspect::DropAt { x, y, shift }) => {
                dropped_files.dropped(paths, x, y, shift);
            }
            None => dropped_files.set(paths),
        })),
        launch_requests: Some(Box::new(move || {
            launch_requests
                .pending()
                .iter()
                .map(|request| {
                    let files: Vec<_> = request
                        .files
                        .iter()
                        .map(|file| file.to_string_lossy())
                        .collect();
                    serde_json::json!({"files": files, "links": request.links})
                })
                .collect()
        })),
        ..streamline_dev_inspect::Hooks::default()
    }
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

    use streamline_plugin_host::test_hooks;

    #[cfg(debug_assertions)]
    use streamline_broadcast::test_host::null_engine;

    use super::*;

    /// Compiles in a process of its own, for the tests of the app that load a module.
    #[test]
    fn compiles_for_the_other_tests() {
        test_hooks::compile_if_asked();
    }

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
    #[cfg(debug_assertions)]
    fn an_allocation_in_a_real_time_section_is_counted_instead_of_aborting() {
        let before = assert_no_alloc::violation_count();

        assert_no_alloc::assert_no_alloc(|| drop(std::hint::black_box(Box::new(1))));

        assert!(assert_no_alloc::violation_count() > before);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn dev_inspect_reads_the_engine_and_breaks_its_device_and_the_stream_sinks() {
        let store = Arc::new(Store::new(1));
        let audio_engine = null_engine(&store, &Arc::new(Toasts::new(Arc::clone(&store))));
        let hooks = dev_inspect_hooks(
            Some(Arc::clone(&audio_engine)),
            SlowSink::default(),
            dropped_files(),
            Arc::default(),
        );

        let stats = hooks.engine_stats.unwrap()();
        let dropped = hooks.drop_device.unwrap()("alsa:hw:0,0");
        let slowed = hooks.slow_sink.unwrap()(Some(32));

        assert!(stats["blocks"].is_u64(), "{stats}");
        assert!(stats["lateBlocks"].is_u64(), "{stats}");
        assert!(stats["deviceBackendErrors"].is_u64(), "{stats}");
        assert!(stats["deviceRealtimeRefusals"].is_u64(), "{stats}");
        assert_eq!(
            dropped.unwrap_err(),
            "the null backend has no output devices"
        );
        assert_eq!(slowed, Ok(()));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn without_an_engine_dev_inspect_has_no_stats_and_no_device_to_drop() {
        let hooks = dev_inspect_hooks(None, SlowSink::default(), dropped_files(), Arc::default());

        assert_eq!(hooks.engine_stats.unwrap()(), serde_json::Value::Null);
        assert_eq!(
            hooks.drop_device.unwrap()("alsa:hw:0,0").unwrap_err(),
            "the app runs without an audio engine"
        );
    }

    #[cfg(debug_assertions)]
    fn dropped_files() -> Arc<DroppedFiles> {
        Arc::new(DroppedFiles::new(Arc::new(Store::new(1))))
    }

    #[test]
    #[cfg(debug_assertions)]
    fn dev_inspect_reports_the_launch_requests_that_wait_for_something_to_act_on_them() {
        let launch_requests = Arc::new(LaunchRequests::default());
        launch_requests.receive(&streamline_core::single_instance::Handover {
            arguments: vec!["streamline".into(), "streamline://add-repo?x=1".into()],
            working_dir: "/".into(),
        });
        let hooks = dev_inspect_hooks(None, SlowSink::default(), dropped_files(), launch_requests);

        assert_eq!(
            hooks.launch_requests.unwrap()(),
            serde_json::json!([{"files": [], "links": ["streamline://add-repo?x=1"]}])
        );
    }

    #[test]
    #[cfg(all(debug_assertions, target_os = "linux"))]
    fn dev_inspect_reports_a_waiting_file_whose_name_is_not_unicode() {
        use std::os::unix::ffi::OsStringExt;

        let folder = tempfile::tempdir().unwrap();
        let name = std::ffi::OsString::from_vec(b"caf\xe9.wav".to_vec());
        std::fs::write(folder.path().join(&name), b"x").unwrap();
        let launch_requests = Arc::new(LaunchRequests::default());
        launch_requests.receive(&streamline_core::single_instance::Handover {
            arguments: vec!["streamline".into(), name],
            working_dir: folder.path().into(),
        });
        let hooks = dev_inspect_hooks(None, SlowSink::default(), dropped_files(), launch_requests);

        let reported = hooks.launch_requests.unwrap()();

        assert_eq!(
            reported[0]["files"][0],
            format!("{}/caf\u{fffd}.wav", folder.path().display())
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    fn dev_inspect_drops_files_as_the_user_would() {
        let dropped_files = dropped_files();
        let hooks = dev_inspect_hooks(
            None,
            SlowSink::default(),
            Arc::clone(&dropped_files),
            Arc::default(),
        );

        hooks.drop_files.unwrap()(vec!["/music/a.wav".into()], None);

        assert!(dropped_files.contains(std::path::Path::new("/music/a.wav")));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn dev_inspect_drops_files_where_the_webview_hears_of_them_when_told_where() {
        let store = Arc::new(Store::new(1));
        let dropped_files = Arc::new(DroppedFiles::new(Arc::clone(&store)));
        let hooks = dev_inspect_hooks(
            None,
            SlowSink::default(),
            Arc::clone(&dropped_files),
            Arc::default(),
        );
        let subscription = store.subscribe(16);
        let at = streamline_dev_inspect::DropAt {
            x: 40.0,
            y: 12.5,
            shift: true,
        };

        hooks.drop_files.unwrap()(vec!["/music/a.wav".into()], Some(at));

        assert!(dropped_files.contains(std::path::Path::new("/music/a.wav")));
        let messages = tauri::async_runtime::block_on(subscription.messages());
        let payload = messages.into_iter().find_map(|message| match message {
            streamline_core::store::StoreMessage::Event { event, payload, .. }
                if event == "dropped" =>
            {
                Some(payload)
            }
            _ => None,
        });
        assert_eq!(
            payload,
            Some(
                serde_json::json!({"paths": ["/music/a.wav"], "x": 40.0, "y": 12.5, "shift": true})
            )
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
