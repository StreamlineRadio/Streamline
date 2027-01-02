//! Host core: state store, worker pools, shutdown, health, secrets, settings and the single running
//! instance.

pub mod autoconnect;
pub mod device_names;
pub mod dialogs;
pub mod health;
pub mod launch;
pub mod layouts;
pub mod lifecycle;
pub mod logging;
pub mod media_protocol;
pub mod node_ranges;
pub mod onair;
pub mod paths;
pub mod pool;
pub mod priority;
pub mod quit;
pub mod routing;
pub mod secrets;
pub mod settings;
pub mod single_instance;
pub mod store;
pub mod toasts;
pub mod window_defaults;
pub mod window_place;
