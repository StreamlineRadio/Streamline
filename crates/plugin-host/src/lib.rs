//! WASM plugin host.
//!
//! A [`Package`] is a `.slplugin` file that was read and checked, and the [`UnpackCache`] is where
//! its files go for a module to run from. [`discover`] finds the packages in the drop-in folder,
//! the plugins that are installed and the built-in modules. The [`ModuleRuntime`] runs the logic
//! of modules, which a [`CompileProgram`] compiles in a process of its own and the [`CompileCache`]
//! keeps. [`Modules`] is how they read each other's state and send each other commands, and
//! the [`ModuleStorage`] is what they keep their data in. The [`ui_protocol`] gives the webview the
//! [`UiFiles`] of the modules in [`ModuleUis`]. The [`ModuleLifecycle`] brings these together: it
//! decides which modules run, and says in the store how they do.

mod allowance;
mod arguments;
mod background;
#[cfg(test)]
mod brought_interfaces_tests;
mod bundled;
mod commands;
mod compile_cache;
mod compile_cost;
mod compile_process;
mod compiler;
mod connections;
mod description;
mod discovery;
mod engine;
mod file_calls;
mod file_streams;
mod files;
mod folders;
#[cfg(test)]
mod greedy_logic;
mod host_api;
mod hotkeys;
mod http;
mod install;
mod lifecycle;
mod log_budget;
mod logic;
mod module_log;
mod module_messages;
mod module_settings;
mod module_state;
mod module_texts;
mod modules;
mod names;
mod offers;
mod one_line;
mod pace;
mod package;
mod package_reader;
mod payload;
mod runtime;
mod settings_form;
mod shared_memory;
mod storage;
mod switches;
#[cfg(test)]
mod test_package;
mod thread_time;
mod timers;
mod ui_files;
pub mod ui_protocol;
mod ui_reader;
mod unpack_cache;
mod wasi;
mod window_names;

pub use bundled::{Bundled, BundledError};
pub use commands::{AppAnswer, AppCommand, AppCommands, CommandError};
pub use compile_cache::CompileCache;
#[cfg(any(test, feature = "test-hooks"))]
pub use compile_process::test_hooks;
pub use compile_process::{CompileLimits, CompileProgram, compile_if_asked};
pub use description::{BrokenInterface, Description, check_update};
pub use discovery::{
    Candidate, Discovery, EXTENSION as PACKAGE_EXTENSION, Installed, Offer, PackageFile, Refusal,
    Relation, discover, is_package_file,
};
pub use folders::{Folders, OwnFolderError, UserFolder};
pub use hotkeys::ListedAction;
pub use install::{InstallError, Installer, PluginUpdate, VersionChange};
pub use lifecycle::{
    ActionAnswer, InstalledPackage, LifecycleParts, ListedModule, MODULE_INTERFACE,
    MODULES_INSTANCE, MODULES_INTERFACE, ModuleLifecycle, ModuleState, ModuleStatus, ModuleStop,
    ModuleWindow, RemoveError, StopReason, StoppedRun, SwitchError,
};
pub use logic::{InstanceState, LoadError, Logic, MAX_LOGIC_BYTES};
pub use module_messages::{MODULE_MESSAGES_INTERFACE, ModuleMessage, ModuleMessages};
pub use module_state::MAX_STATE_BYTES;
pub use modules::{Module, Modules, Sender};
pub use names::Name;
pub use one_line::one_line;
pub use package::{Package, PackageError};
pub use payload::MAX_PAYLOAD_BYTES;
pub use runtime::{CallError, Crash, Instance, Limits, ModuleRuntime, QUEUE_CAPACITY};
pub use settings_form::{FormChoice, FormSetting, FormSettingKind, SettingsForm};
pub use storage::{ModuleStorage, StorageError};
pub use streamline_db::plugins::PluginSource;
pub use ui_files::UiFiles;
pub use ui_protocol::{Flooding, ModuleUis};
pub use unpack_cache::UnpackCache;
/// What goes in and out of a call, and what host functions are put in.
pub use wasmtime::component::{Linker, Val};
pub use window_names::{NameError, NewWindowName};
