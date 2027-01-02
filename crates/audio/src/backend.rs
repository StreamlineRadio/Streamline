//! Which clock the engine renders on: a device when there is one, or the null backend, which is
//! the timer clock and never looks at a device.

use std::ffi::OsString;
use std::str::FromStr;
use std::sync::Arc;

use crate::clock::{ClockChoice, ClockState, EngineClock, EnginePace, TimerClock};
use crate::engine::Clock;

/// Set to `null` or `device` to pick the backend. Debug builds only: release builds ignore it.
pub const BACKEND_ENV: &str = "STREAMLINE_AUDIO_BACKEND";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    /// Follows the clock device while there is one, and the timer otherwise.
    #[default]
    Device,
    /// Always the timer: the device layer lists and opens no device, and the clock follows none
    /// even when one is attached.
    Null,
}

#[derive(Debug, thiserror::Error)]
#[error("unknown audio backend {0:?}, expected \"device\" or \"null\"")]
pub struct UnknownBackend(String);

impl FromStr for Backend {
    type Err = UnknownBackend;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        if name.eq_ignore_ascii_case("device") {
            Ok(Self::Device)
        } else if name.eq_ignore_ascii_case("null") {
            Ok(Self::Null)
        } else {
            Err(UnknownBackend(name.into()))
        }
    }
}

impl Backend {
    /// The backend `BACKEND_ENV` names, or `Device` when it is unset or empty, and always in
    /// release builds. A name that is not a backend is an error: a typo must not put a CI run on
    /// real devices.
    pub fn from_env() -> Result<Self, UnknownBackend> {
        Self::pick(cfg!(debug_assertions), std::env::var_os(BACKEND_ENV))
    }

    fn pick(allow_override: bool, name: Option<OsString>) -> Result<Self, UnknownBackend> {
        match name.filter(|name| allow_override && !name.is_empty()) {
            Some(name) => name.to_string_lossy().parse(),
            None => Ok(Self::default()),
        }
    }

    /// The clock for the render thread. `state` is what the device layer attaches to; the null
    /// backend leaves it alone.
    pub fn clock(self, state: Arc<ClockState>) -> BackendClock {
        match self {
            Self::Device => BackendClock::Device(EngineClock::new(state)),
            Self::Null => {
                state.set_chosen(true);
                BackendClock::Null(TimerClock::new(), state)
            }
        }
    }
}

pub enum BackendClock {
    Device(EngineClock),
    /// With the state that it leaves alone.
    Null(TimerClock, Arc<ClockState>),
}

impl BackendClock {
    /// The control side: which device is the clock. On the null backend it changes nothing.
    pub fn choice(&self) -> ClockChoice {
        match self {
            Self::Device(clock) => clock.choice(),
            Self::Null(_, state) => ClockChoice::new(Arc::default(), Arc::clone(state)),
        }
    }
}

impl Clock for BackendClock {
    fn wait(&mut self) -> u32 {
        match self {
            Self::Device(clock) => clock.wait(),
            Self::Null(clock, _) => clock.wait(),
        }
    }

    fn pace(&self) -> Arc<EnginePace> {
        match self {
            Self::Device(clock) => clock.pace(),
            Self::Null(..) => Arc::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(name: &str) -> Result<Backend, UnknownBackend> {
        Backend::pick(true, Some(name.into()))
    }

    #[test]
    fn without_the_variable_the_backend_is_the_device() {
        assert_eq!(Backend::pick(true, None).unwrap(), Backend::Device);
    }

    #[test]
    fn an_empty_variable_counts_as_unset() {
        assert_eq!(pick("").unwrap(), Backend::Device);
    }

    #[test]
    fn null_selects_the_null_backend_whatever_its_case() {
        assert_eq!(pick("null").unwrap(), Backend::Null);
        assert_eq!(pick("Null").unwrap(), Backend::Null);
    }

    #[test]
    fn device_selects_the_device_backend() {
        assert_eq!(pick("device").unwrap(), Backend::Device);
    }

    #[test]
    fn release_builds_ignore_the_variable() {
        assert_eq!(
            Backend::pick(false, Some("null".into())).unwrap(),
            Backend::Device
        );
        assert_eq!(
            Backend::pick(false, Some("nul".into())).unwrap(),
            Backend::Device
        );
    }

    #[test]
    fn an_unknown_name_is_an_error_that_names_it() {
        let unknown_backend = pick("nul").unwrap_err();

        assert_eq!(
            unknown_backend.to_string(),
            "unknown audio backend \"nul\", expected \"device\" or \"null\""
        );
    }

    #[test]
    fn the_null_backend_gets_a_timer_clock_and_the_device_backend_an_engine_clock() {
        let state = ClockState::new();

        assert!(matches!(
            Backend::Null.clock(state.clone()),
            BackendClock::Null(..)
        ));
        assert!(matches!(
            Backend::Device.clock(state),
            BackendClock::Device(_)
        ));
    }
}
