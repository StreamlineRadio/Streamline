//! Messages to the user of a module without a window, `streamline:host/messages`. The main window
//! shows them between the toasts of the app, with the name of the module. In the store they are apart
//! from those, so whatever a module says can't push out what the app says.
//!
//! They follow the rules of the messages in the window of a module. The webview closes one when its
//! countdown ends or when the user closes it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use serde_json::{Value, json};
use specta::Type;
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_core::toasts::{ToastId, ToastKind, next_toast_id};
use wasmtime::component::Linker;

use crate::host_api::streamline::host::messages::{Kind, ShowError};
use crate::logic::InstanceState;
use crate::module_log::{MAX_TEXT, first_characters};
use crate::modules::{Contract, Modules};
use crate::names::Name;

/// Has the [`ModuleMessages`] of every module that shows any, under its id.
pub const MODULE_MESSAGES_INTERFACE: &str = "streamline:module-messages@1";

const MESSAGES: &str = "streamline:host/messages@1.0.0";

/// How many a module can show before it has to wait.
pub(crate) const AT_ONCE: u32 = 10;
/// One more closes the one that was said longest ago.
const MAX_OPEN: usize = 20;

pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    modules: &Arc<Modules>,
    contract: &Arc<Contract>,
) -> wasmtime::Result<()> {
    let (modules, contract) = (Arc::clone(modules), Arc::clone(contract));
    linker
        .instance(MESSAGES)?
        .func_wrap("show", move |mut store, (kind, text): (Kind, String)| {
            Ok((modules.show_message(store.data_mut(), &contract, kind, &text),))
        })
}

/// What a module shows now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModuleMessages {
    pub module_id: String,
    /// The name of the module by language.
    pub name: Name,
    /// The one that was said longest ago first.
    pub open: Vec<ModuleMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModuleMessage {
    /// Stays the same when the module says it again.
    pub id: ToastId,
    /// Higher than those of all that was said before it. Saying it again gives it a new one, and its
    /// countdown starts over.
    pub last_said: ToastId,
    pub kind: ToastKind,
    pub text: String,
    pub countdown_ms: u32,
}

impl From<Kind> for ToastKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Info => ToastKind::Info,
            Kind::Success => ToastKind::Success,
            Kind::Warning => ToastKind::Warning,
            Kind::Error => ToastKind::Error,
        }
    }
}

/// The open messages of all modules. Locked before the store.
#[derive(Default)]
pub(crate) struct OpenMessages(Mutex<Open>);

/// By module id, of those that have any.
type Open = HashMap<String, ModuleMessages>;

impl Modules {
    fn show_message(
        &self,
        caller: &mut InstanceState,
        contract: &Contract,
        kind: Kind,
        text: &str,
    ) -> Result<(), ShowError> {
        if contract.has_window {
            return Err(ShowError::HasWindow);
        }
        if !caller.messages.take(1) {
            return Err(ShowError::Busy);
        }
        let text = first_characters(text, MAX_TEXT);
        self.while_running(&caller.key, |store| {
            self.messages
                .show(store, &caller.key.id, &contract.name, kind.into(), text);
        })
        .ok_or(ShowError::NotRunning)
    }

    /// Closes a message of a module without a window, when it is still open.
    pub fn close_message(&self, module_id: &str, message_id: u32) {
        self.messages.close(self.store(), module_id, message_id);
    }
}

impl OpenMessages {
    pub(crate) fn interface() -> InterfaceSchema {
        InterfaceSchema::new()
            .field("moduleId", FieldType::String)
            .field("name", FieldType::Json)
            .field("open", FieldType::Json)
    }

    fn show(&self, store: &Store, module_id: &str, name: &Name, kind: ToastKind, text: &str) {
        let mut open = self.lock();
        let messages = open
            .entry(module_id.to_owned())
            .or_insert_with(|| ModuleMessages {
                module_id: module_id.to_owned(),
                name: name.clone(),
                open: Vec::new(),
            });
        let shown = &mut messages.open;
        let last_said = next_toast_id();
        let same = shown
            .iter()
            .position(|message| message.kind == kind && message.text == text);
        let message = match same {
            Some(index) => ModuleMessage {
                last_said,
                ..shown.remove(index)
            },
            None => ModuleMessage {
                id: last_said,
                last_said,
                kind,
                text: text.to_owned(),
                countdown_ms: kind.countdown_ms(),
            },
        };
        shown.push(message);
        if shown.len() > MAX_OPEN {
            shown.remove(0);
        }
        publish(store, messages);
    }

    fn close(&self, store: &Store, module_id: &str, message_id: u32) {
        let mut open = self.lock();
        let Some(messages) = open.get_mut(module_id) else {
            return;
        };
        messages.open.retain(|message| message.id != message_id);
        if messages.open.is_empty() {
            open.remove(module_id);
            store.remove(module_id, MODULE_MESSAGES_INTERFACE);
        } else {
            publish(store, messages);
        }
    }

    /// The instance stopped, and its messages go with it.
    pub(crate) fn close_all_of(&self, store: &Store, instance_id: &str) {
        let mut open = self.lock();
        if open.remove(instance_id).is_some() {
            store.remove(instance_id, MODULE_MESSAGES_INTERFACE);
        }
    }

    fn lock(&self) -> MutexGuard<'_, Open> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Runs under the lock, so the store gets the messages in the order they changed.
fn publish(store: &Store, messages: &ModuleMessages) {
    let Value::Object(fields) = json!(messages) else {
        unreachable!("a struct is an object");
    };
    store
        .publish(&messages.module_id, MODULE_MESSAGES_INTERFACE, fields)
        .expect("the interface has the fields of ModuleMessages");
}

#[cfg(test)]
mod tests {
    use super::*;

    const JINGLES: &str = "com.alice.jingles";

    struct Rig {
        store: Store,
        messages: OpenMessages,
    }

    impl Rig {
        fn new() -> Self {
            let store = Store::new(1);
            store.register_interface(MODULE_MESSAGES_INTERFACE, OpenMessages::interface());
            Rig {
                store,
                messages: OpenMessages::default(),
            }
        }

        fn show(&self, text: &str) {
            let name = Name::from([("en".to_owned(), "Jingles".to_owned())]);
            self.messages
                .show(&self.store, JINGLES, &name, ToastKind::Info, text);
        }

        fn open(&self) -> Vec<ModuleMessage> {
            let open = self.messages.lock();
            let messages = open.get(JINGLES);
            messages.map_or_else(Vec::new, |messages| messages.open.clone())
        }

        fn texts(&self) -> Vec<String> {
            self.open()
                .into_iter()
                .map(|message| message.text)
                .collect()
        }

        fn is_in_the_store(&self) -> bool {
            let shown = self
                .store
                .list(|_, interface| interface == MODULE_MESSAGES_INTERFACE);
            !shown.is_empty()
        }
    }

    #[test]
    fn the_same_text_is_one_message() {
        let rig = Rig::new();
        rig.show("one");
        rig.show("two");
        rig.show("one");

        assert_eq!(rig.texts(), ["two", "one"]);

        let name = Name::new();
        let error = ToastKind::Error;
        rig.messages.show(&rig.store, JINGLES, &name, error, "one");
        assert_eq!(
            rig.texts(),
            ["two", "one", "one"],
            "an error is another one"
        );
    }

    #[test]
    fn a_message_that_is_said_again_keeps_its_id_and_gets_a_higher_number() {
        let rig = Rig::new();
        for text in ["one", "two", "three", "four"] {
            rig.show(text);
        }
        let before = rig.open();
        assert!(before.iter().all(|message| message.last_said == message.id));

        for text in ["one", "four"] {
            rig.show(text);
        }

        let open = rig.open();
        assert_eq!(rig.texts(), ["two", "three", "one", "four"]);
        assert_eq!(open[..2], before[1..3], "nothing changes for the others");
        assert_eq!([open[2].id, open[3].id], [before[0].id, before[3].id]);
        assert!(before[3].id < open[2].last_said && open[2].last_said < open[3].last_said);
    }

    #[test]
    fn messages_and_toasts_are_numbered_together() {
        let rig = Rig::new();
        let before = next_toast_id();
        rig.show("one");
        let between = next_toast_id();
        rig.show("two");

        let [one, two] = &rig.open()[..] else {
            panic!("there are two");
        };
        assert!(before < one.id && one.id < between && between < two.id);
    }

    #[test]
    fn the_oldest_makes_room() {
        let rig = Rig::new();
        for number in 0..=MAX_OPEN {
            rig.show(&number.to_string());
        }

        let texts = rig.texts();
        assert_eq!(texts.len(), MAX_OPEN);
        assert_eq!(texts[0], "1");

        rig.show("1");
        rig.show("one more");
        let texts = rig.texts();
        assert!(texts.contains(&"1".to_owned()), "it was just said");
        assert!(!texts.contains(&"2".to_owned()));
    }

    #[test]
    fn a_module_without_messages_is_not_in_the_store() {
        let rig = Rig::new();
        rig.show("one");
        rig.show("two");
        let [one, two] = &rig.open()[..] else {
            panic!("there are two");
        };

        rig.messages.close(&rig.store, JINGLES, one.id);
        rig.messages.close(&rig.store, JINGLES, one.id);
        rig.messages.close(&rig.store, "com.bob.other", two.id);
        assert_eq!(rig.texts(), ["two"]);
        assert!(rig.is_in_the_store());

        rig.messages.close(&rig.store, JINGLES, two.id);
        assert!(!rig.is_in_the_store());

        rig.show("three");
        rig.messages.close_all_of(&rig.store, JINGLES);
        assert_eq!(rig.texts(), [""; 0]);
        assert!(!rig.is_in_the_store());
    }
}
