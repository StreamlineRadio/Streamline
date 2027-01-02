//! Write the logic of a Streamline plugin in Rust.
//!
//! A plugin is a type that implements [`Module`], which [`module!`] makes the logic of the crate.
//! It follows what others show with [`state`], and has the interfaces of the app in [`deck`],
//! [`library`], [`master`] and [`now_playing_source`]. [`generate!`] is for the commands of its own.
//! For itself it has [`log`], [`settings`], [`timers`], [`messages`], [`window_name`], [`engine`],
//! [`http`], [`folders`], its [`instance_id`], and [`text`] in the [`language`] of the user. What takes
//! long runs next to it with [`background`].
//!
//! `sdk/examples/hello-module` in the repository of Streamline is a whole one, and
//! `docs/plugins/rust-sdk.md` tells how to start.

/// Public for the macros. What a module needs of it is in the other modules.
#[doc(hidden)]
pub mod bindings {
    wit_bindgen::generate!({
        path: [
            "../../crates/plugin-api/wit",
            "../../crates/plugin-api/wit/interfaces/deck.wit",
            "../../crates/plugin-api/wit/interfaces/library.wit",
        ],
        inline: "
            package streamline:sdk;
            world sdk {
                import streamline:host/state@1.0.0;
                import streamline:host/log@1.0.0;
                import streamline:host/instance@1.0.0;
                import streamline:host/language@1.0.0;
                import streamline:host/settings@1.0.0;
                import streamline:host/timers@1.0.0;
                import streamline:host/messages@1.0.0;
                import streamline:host/window-name@1.0.0;
                import streamline:host/engine@1.0.0;
                import streamline:host/http@1.0.0;
                import streamline:host/folders@1.0.0;
                import streamline:host/background@1.0.0;
                import streamline:deck/client@1.0.0;
                import streamline:library/client@1.0.0;
                export streamline:host/subscriber@1.0.0;
                export streamline:host/settings-listener@1.0.0;
                export streamline:host/timer-listener@1.0.0;
                export streamline:host/background-work@1.0.0;
                export streamline:host/background-listener@1.0.0;
            }
        ",
        generate_all,
        additional_derives: [PartialEq],
        // It has a connection in it.
        additional_derives_ignore: ["response"],
        pub_export_macro: true,
        default_bindings_module: "streamline_sdk::bindings",
    });
}

pub mod background;
pub mod deck;
pub mod engine;
pub mod folders;
pub mod http;
mod interfaces;
pub mod library;
pub mod log;
pub mod master;
pub mod messages;
mod module;
pub mod now_playing_source;
pub mod settings;
pub mod state;
mod texts;
pub mod timers;
pub mod window_name;

/// The id of this instance, as others see it: that of its window. An instance that is there for all
/// windows of the plugin, or that has no window, has the id of the plugin.
pub use bindings::streamline::host::instance::id as instance_id;
/// The language of Streamline, such as `nl`: that of `hostApi.language` on the page of the plugin. It
/// stays the same for as long as the instance runs.
pub use bindings::streamline::host::language::current as language;
pub use bindings::streamline::host::types::CallError;
pub use module::Module;
pub use texts::text;

include!(concat!(env!("OUT_DIR"), "/generate.rs"));

/// What the macros write in the crate of a module.
#[doc(hidden)]
pub mod __private {
    pub use wit_bindgen;

    pub use crate::background::run;
    pub use crate::bindings::exports::streamline::host::background_listener::Guest as BackgroundListener;
    pub use crate::bindings::exports::streamline::host::background_work::Guest as BackgroundWork;
    pub use crate::bindings::exports::streamline::host::settings_listener::Guest as SettingsListener;
    pub use crate::bindings::exports::streamline::host::subscriber::Guest as Subscriber;
    pub use crate::bindings::exports::streamline::host::timer_listener::Guest as TimerListener;
    pub use crate::bindings::streamline::host::types;
    pub use crate::module::{Running, ask_for_the_start};
}
