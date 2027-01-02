use std::cell::RefCell;

use crate::background::{self, Sent};
use crate::state::{self, Message};

/// The logic of a plugin. There is one value of it for every instance, and [`module!`](crate::module)
/// says which type it is.
///
/// An instance does one thing at a time: a command, or one of the functions here. While it waits for the
/// answer of another module, everything else for it waits too. What takes long can run next to it, with
/// [`background`].
///
/// A panic ends the instance. The app says that it crashed, its log has the text of the panic, and the
/// user can load it again. The same goes for `std::process::exit`.
pub trait Module: Sized + 'static {
    /// Makes the instance. This comes before everything else, and the instance can already do
    /// everything here: follow others, show its state and send commands.
    fn start() -> Self;

    /// Gets what the instances show and send that it follows with
    /// [`subscribe`](crate::state::subscribe).
    fn receive(&mut self, _message: Message) {}

    /// The user changed one or more settings of the plugin. [`settings::read`](crate::settings::read)
    /// gives them as they are now.
    fn settings_changed(&mut self) {}

    /// A timer of [`timers`](crate::timers) rang. The id is the one that the module gave it.
    fn timer_rang(&mut self, _timer: u32) {}

    /// Background work gave something with [`background::send`]. `work` says which:
    /// [`Background::id`](background::Background::id).
    fn background_sent(&mut self, _work: u32, _value: Sent) {}

    /// Background work is done, or failed with this error. Work that didn't start comes here too, with the
    /// reason. Work that the module dropped doesn't.
    fn background_ended(&mut self, _work: u32, _outcome: Result<(), String>) {}
}

/// Makes a type that implements [`Module`] the logic of this crate. Use it once.
///
/// The type gets the function `with`, for the commands of its own interfaces. It gives the instance:
///
/// ```ignore
/// impl commands::Guest for Hello {
///     fn greet(name: String) -> Result<String, CallError> {
///         Hello::with(|hello| hello.greet(&name))
///     }
/// }
///
/// streamline_sdk::module!(Hello);
/// ```
#[macro_export]
macro_rules! module {
    ($module:ident) => {
        const _: () = {
            ::std::thread_local! {
                static RUNNING: $crate::__private::Running<$module> =
                    ::std::default::Default::default();
            }

            impl $module {
                /// Does something with the instance. It can't be used inside itself.
                #[allow(dead_code)]
                fn with<T>(work: impl FnOnce(&mut Self) -> T) -> T {
                    RUNNING.with(|running| running.with(work))
                }
            }

            impl $crate::__private::Subscriber for $module {
                fn receive(messages: ::std::vec::Vec<$crate::state::Message>) {
                    RUNNING.with(|running| running.receive(messages));
                }
            }

            impl $crate::__private::SettingsListener for $module {
                fn changed() {
                    RUNNING.with(|running| running.settings_changed());
                }
            }

            impl $crate::__private::TimerListener for $module {
                fn ring(timer: u32) {
                    RUNNING.with(|running| running.with(|module| module.timer_rang(timer)));
                }
            }

            impl $crate::__private::BackgroundListener for $module {
                fn sent(work: u32, value: ::std::vec::Vec<u8>) {
                    RUNNING.with(|running| running.sent(work, value));
                }

                fn ended(work: u32, outcome: ::std::result::Result<(), ::std::string::String>) {
                    RUNNING.with(|running| {
                        running.with(|module| module.background_ended(work, outcome));
                    });
                }
            }

            impl $crate::__private::BackgroundWork for $module {
                fn run(
                    entry: u32,
                    function: u32,
                    value: ::std::vec::Vec<u8>,
                ) -> ::std::result::Result<(), ::std::string::String> {
                    $crate::__private::run(entry, function, value)
                }
            }

            #[cfg(target_family = "wasm")]
            #[used]
            #[unsafe(link_section = ".init_array")]
            static ASK_FOR_THE_START: extern "C" fn() = $crate::__private::ask_for_the_start;
        };

        $crate::bindings::export!($module);
    };
}

/// The instance, once it started.
pub struct Running<M>(RefCell<Option<M>>);

impl<M> Default for Running<M> {
    fn default() -> Self {
        Running(RefCell::default())
    }
}

impl<M: Module> Running<M> {
    pub fn with<T>(&self, work: impl FnOnce(&mut M) -> T) -> T {
        background::assert_is_the_plugin();
        work(self.0.borrow_mut().get_or_insert_with(M::start))
    }

    pub fn receive(&self, messages: Vec<Message>) {
        // The first ones are the answer to `ask_for_the_start`, unless a command was earlier.
        let has_started = self.0.borrow().is_some();
        self.with(|module| {
            if has_started {
                messages
                    .into_iter()
                    .for_each(|message| module.receive(message));
            }
        });
    }

    pub fn sent(&self, work: u32, value: Vec<u8>) {
        self.with(|module| module.background_sent(work, Sent::new(value)));
    }

    /// One that hasn't started reads the new settings when it does.
    pub fn settings_changed(&self) {
        if let Some(module) = &mut *self.0.borrow_mut() {
            module.settings_changed();
        }
    }
}

/// Runs when the host makes the instance. The others don't find it yet, so it can't show anything or
/// send commands. The host always answers a subscription with a snapshot, also this one that is about
/// nothing, and the instance runs by then. In the second copy for background work nothing comes of it.
pub extern "C" fn ask_for_the_start() {
    #[cfg(target_family = "wasm")]
    std::env::set_current_dir(NOT_A_FULL_PATH).expect("the host has it");
    state::subscribe(&[]).expect("nothing is always allowed");
}

/// The current folder, which the standard library puts in front of a path that isn't full. With `/`
/// `list.txt` would be `/list.txt`, and with this one the host sees that it isn't full. It has the same
/// name in `crates/plugin-host/src/files.rs`.
#[cfg(target_family = "wasm")]
const NOT_A_FULL_PATH: &str = "/streamline:not-a-full-path";

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Counter {
        received: usize,
        settings_changes: usize,
    }

    impl Module for Counter {
        fn start() -> Self {
            Counter::default()
        }

        fn receive(&mut self, _message: Message) {
            self.received += 1;
        }

        fn settings_changed(&mut self) {
            self.settings_changes += 1;
        }
    }

    fn snapshot() -> Message {
        Message::Snapshot(Vec::new())
    }

    #[test]
    fn a_module_starts_with_the_first_messages_and_gets_the_later_ones() {
        let running = Running::<Counter>::default();

        running.receive(vec![snapshot()]);
        assert_eq!(running.with(|counter| counter.received), 0);

        running.receive(vec![snapshot(), snapshot()]);
        assert_eq!(running.with(|counter| counter.received), 2);
    }

    #[test]
    fn a_command_can_be_what_starts_a_module() {
        let running = Running::<Counter>::default();

        running.with(|counter| counter.received = 10);
        running.receive(vec![snapshot()]);

        assert_eq!(running.with(|counter| counter.received), 11);
    }

    #[test]
    fn a_module_hears_of_settings_only_after_its_start() {
        let running = Running::<Counter>::default();

        running.settings_changed();
        assert_eq!(running.with(|counter| counter.settings_changes), 0);

        running.settings_changed();
        assert_eq!(running.with(|counter| counter.settings_changes), 1);
    }
}
