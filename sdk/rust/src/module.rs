use std::cell::RefCell;

use crate::state::{self, Message};

/// The logic of a plugin. There is one value of it for every instance, and [`module!`](crate::module)
/// says which type it is.
///
/// An instance does one thing at a time: a command, or a call to [`receive`](Self::receive). While it
/// waits for the answer of another module, everything else for it waits too.
///
/// A panic ends the instance. The app says that it crashed, and the user can load it again. The same
/// goes for what needs WASI, such as `println!`, `std::time` and a `HashMap`.
pub trait Module: Sized + 'static {
    /// Makes the instance. This comes before everything else, and the instance can already do
    /// everything here: follow others, show its state and send commands.
    fn start() -> Self;

    /// Gets what the instances show and send that it follows with
    /// [`subscribe`](crate::state::subscribe).
    fn receive(&mut self, _message: Message) {}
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
}

/// Runs when the host makes the instance. The others don't find it yet, so it can't show anything or
/// send commands. The host always answers a subscription with a snapshot, also this one that is about
/// nothing, and the instance runs by then.
pub extern "C" fn ask_for_the_start() {
    state::subscribe(&[]).expect("nothing is always allowed");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Counter {
        received: usize,
    }

    impl Module for Counter {
        fn start() -> Self {
            Counter::default()
        }

        fn receive(&mut self, _message: Message) {
            self.received += 1;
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
}
