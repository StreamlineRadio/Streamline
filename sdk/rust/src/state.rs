//! What modules show each other and send each other, `streamline:host/state`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::CallError;
use crate::bindings::streamline::host::state as host;
pub use host::{Entry, Event, Field, Message, Source, StateError, list};

/// Follows the state and the events of all instances with these interfaces, in place of what the
/// module followed before. It starts with a snapshot, and all of it comes in
/// [`Module::receive`](crate::Module::receive).
///
/// The manifest has to have every interface in `requires`, or in `implements` to follow what the
/// instance shows itself.
pub fn subscribe(interfaces: &[&str]) -> Result<(), StateError> {
    let interfaces: Vec<_> = interfaces.iter().map(ToString::to_string).collect();
    host::subscribe(&interfaces)
}

/// Shows fields of the state of this instance, under an interface that the manifest `implements`.
/// `fields` is a struct or a map, and those that it doesn't have stay as they are.
///
/// The names are in camelCase, so a struct needs `#[serde(rename_all = "camelCase")]`. When it can't
/// be written as fields at all, this fails with [`StateError::WrongType`] with the interface.
pub fn publish(interface: &str, fields: &impl Serialize) -> Result<(), StateError> {
    let Ok(Value::Object(fields)) = serde_json::to_value(fields) else {
        return Err(StateError::WrongType(interface.to_owned()));
    };
    let changes: Vec<_> = fields
        .into_iter()
        .map(|(name, value)| Field {
            name,
            value: value.to_string(),
        })
        .collect();
    host::publish(interface, &changes)
}

/// Sends an event to the modules that follow this instance now. An event without a payload has `&()`.
pub fn emit(interface: &str, event: &str, payload: &impl Serialize) -> Result<(), StateError> {
    let payload =
        serde_json::to_string(payload).map_err(|_| StateError::WrongType(event.to_owned()))?;
    host::emit(interface, event, &payload)
}

/// So a command can use `?` on what it shows and sends. The reason is for a person to read.
impl From<StateError> for CallError {
    fn from(error: StateError) -> Self {
        CallError::Failed(error.to_string())
    }
}

/// The first snapshot didn't come yet, so the module doesn't know which instances there are. A command
/// can come that early, just after the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotReady;

/// So a command can use `?` on what the module follows. The reason is `notReady`.
impl From<NotReady> for CallError {
    fn from(_: NotReady) -> Self {
        CallError::Failed("notReady".to_owned())
    }
}

impl Event {
    /// The payload as a type of your own.
    pub fn read<T: DeserializeOwned>(&self) -> serde_json::Result<T> {
        serde_json::from_str(&self.payload)
    }

    /// As an enum with the events of this interface of the app, each with its payload.
    pub(crate) fn read_as<T: DeserializeOwned>(&self, interface: &str) -> Option<T> {
        if self.source.interface != interface {
            return None;
        }
        let payload: Value = self.read().ok()?;
        serde_json::from_value(json!({"name": self.name, "payload": payload})).ok()
    }
}

/// The state of all instances with one interface, kept up to date with the messages that a module
/// gets.
///
/// `T` is [`deck::State`](crate::deck::State) or another one of the SDK, or a struct of your own for
/// an interface of a plugin. A field that is `null` or that the instance doesn't show is not there
/// for `T`, so make every field an `Option` or put `#[serde(default)]` on the struct. Fields that `T`
/// doesn't have are left out.
pub struct Followed<T> {
    interface: &'static str,
    fields: BTreeMap<String, Map<String, Value>>,
    /// Not there before the first snapshot.
    states: Option<BTreeMap<String, T>>,
}

impl<T: DeserializeOwned> Followed<T> {
    /// Make it where you [`subscribe`] to the interface.
    pub fn new(interface: &'static str) -> Self {
        Followed {
            interface,
            fields: BTreeMap::new(),
            states: None,
        }
    }

    /// Give it every message. Those about other interfaces and the events change nothing.
    ///
    /// It fails when an instance shows something that `T` can't have. That instance is left out until
    /// it shows something else, and the others are up to date.
    pub fn apply(&mut self, message: &Message) -> serde_json::Result<()> {
        match message {
            Message::Snapshot(entries) => {
                self.fields.clear();
                self.states = Some(BTreeMap::new());
                entries
                    .iter()
                    .map(|entry| self.update(entry))
                    .fold(Ok(()), Result::and)
            }
            Message::Patch(entry) | Message::Live(entry) => self.update(entry),
            Message::Removed(source) => {
                if source.interface == self.interface {
                    self.fields.remove(&source.instance);
                    self.states
                        .as_mut()
                        .and_then(|it| it.remove(&source.instance));
                }
                Ok(())
            }
            Message::Event(_) => Ok(()),
        }
    }

    fn update(&mut self, Entry { source, fields }: &Entry) -> serde_json::Result<()> {
        let Some(states) = &mut self.states else {
            return Ok(());
        };
        if source.interface != self.interface {
            return Ok(());
        }
        let instance = &source.instance;
        let shown = self.fields.entry(instance.clone()).or_default();
        // The old values go first. The folders of a library are so large that a plugin can lack the
        // memory for the old and the new ones together.
        states.remove(instance);
        for Field { name, value } in fields {
            shown.remove(name);
            match serde_json::from_str(value)? {
                Value::Null => {}
                value => {
                    shown.insert(name.clone(), value);
                }
            }
        }
        states.insert(instance.clone(), T::deserialize(&*shown)?);
        Ok(())
    }

    /// The states by the ids of the instances. In a command, use `?` on it: the sender then hears
    /// `notReady` until the first snapshot is there.
    pub fn all(&self) -> Result<&BTreeMap<String, T>, NotReady> {
        self.states.as_ref().ok_or(NotReady)
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    const NOTES: &str = "com.example:notes@1";

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    struct Notes {
        title: Option<String>,
        is_pinned: bool,
    }

    fn notes(title: Option<&str>, is_pinned: bool) -> Notes {
        Notes {
            title: title.map(str::to_owned),
            is_pinned,
        }
    }

    fn source(instance: &str, interface: &str) -> Source {
        Source {
            instance: instance.to_owned(),
            interface: interface.to_owned(),
        }
    }

    fn entry(instance: &str, interface: &str, fields: &[(&str, &str)]) -> Entry {
        let field = |(name, value): &(&str, &str)| Field {
            name: (*name).to_owned(),
            value: (*value).to_owned(),
        };
        Entry {
            source: source(instance, interface),
            fields: fields.iter().map(field).collect(),
        }
    }

    fn shown(followed: &Followed<Notes>) -> Vec<(&str, &Notes)> {
        let all = followed.all().unwrap().iter();
        all.map(|(instance, notes)| (&**instance, notes)).collect()
    }

    #[test]
    fn it_knows_nothing_before_the_first_snapshot() {
        let mut followed = Followed::<Notes>::new(NOTES);
        assert_eq!(followed.all(), Err(NotReady));

        let early = Message::Patch(entry("a", NOTES, &[("isPinned", "true")]));
        followed.apply(&early).unwrap();
        assert_eq!(followed.all(), Err(NotReady));

        followed.apply(&Message::Snapshot(Vec::new())).unwrap();
        assert_eq!(followed.all(), Ok(&BTreeMap::new()));
    }

    #[test]
    fn a_command_that_comes_too_early_fails_with_a_reason() {
        let answer = || -> Result<usize, CallError> {
            let followed = Followed::<Notes>::new(NOTES);
            Ok(followed.all()?.len())
        };

        assert_eq!(answer(), Err(CallError::Failed("notReady".to_owned())));
    }

    #[test]
    fn it_has_the_latest_state_of_every_instance_of_its_interface() {
        let mut followed = Followed::<Notes>::new(NOTES);

        let snapshot = Message::Snapshot(vec![
            entry("a", NOTES, &[("title", r#""Intro""#)]),
            entry("a", "com.example:other@1", &[("title", "1")]),
            entry("b", NOTES, &[]),
        ]);
        followed.apply(&snapshot).unwrap();
        let (intro, empty) = (notes(Some("Intro"), false), notes(None, false));
        assert_eq!(shown(&followed), [("a", &intro), ("b", &empty)]);

        let patch = entry("a", NOTES, &[("isPinned", "true")]);
        followed.apply(&Message::Patch(patch)).unwrap();
        let live = entry("b", NOTES, &[("title", r#""Live""#)]);
        followed.apply(&Message::Live(live)).unwrap();
        let (pinned, live) = (notes(Some("Intro"), true), notes(Some("Live"), false));
        assert_eq!(shown(&followed), [("a", &pinned), ("b", &live)]);

        let other = Message::Removed(source("a", "com.example:other@1"));
        followed.apply(&other).unwrap();
        assert_eq!(shown(&followed), [("a", &pinned), ("b", &live)]);
        followed
            .apply(&Message::Removed(source("a", NOTES)))
            .unwrap();
        assert_eq!(shown(&followed), [("b", &live)]);

        let snapshot = Message::Snapshot(vec![entry("c", NOTES, &[])]);
        followed.apply(&snapshot).unwrap();
        assert_eq!(shown(&followed), [("c", &empty)]);
    }

    #[test]
    fn a_field_can_become_null_and_unknown_ones_are_left_out() {
        let mut followed = Followed::<Notes>::new(NOTES);
        let fields = [
            ("title", r#""Intro""#),
            ("isPinned", "true"),
            ("color", r#"{"red":1}"#),
        ];
        let snapshot = Message::Snapshot(vec![entry("a", NOTES, &fields)]);
        followed.apply(&snapshot).unwrap();
        assert_eq!(shown(&followed), [("a", &notes(Some("Intro"), true))]);

        let patch = entry("a", NOTES, &[("title", "null"), ("isPinned", "null")]);
        followed.apply(&Message::Patch(patch)).unwrap();
        assert_eq!(shown(&followed), [("a", &notes(None, false))]);
    }

    #[test]
    fn an_instance_that_shows_something_else_is_left_out_until_it_fits() {
        let mut followed = Followed::<Notes>::new(NOTES);
        let snapshot = Message::Snapshot(vec![
            entry("a", NOTES, &[("title", "1")]),
            entry("b", NOTES, &[("title", r#""Intro""#)]),
        ]);

        assert!(followed.apply(&snapshot).is_err());
        assert_eq!(shown(&followed), [("b", &notes(Some("Intro"), false))]);

        let patch = entry("a", NOTES, &[("title", r#""Outro""#)]);
        followed.apply(&Message::Patch(patch)).unwrap();
        let (outro, intro) = (notes(Some("Outro"), false), notes(Some("Intro"), false));
        assert_eq!(shown(&followed), [("a", &outro), ("b", &intro)]);
    }

    #[test]
    fn a_command_fails_with_what_the_state_said() {
        let error = CallError::from(StateError::UnknownField("titel".to_owned()));

        assert_eq!(
            error,
            CallError::Failed(r#"StateError::UnknownField("titel")"#.to_owned())
        );
    }
}
