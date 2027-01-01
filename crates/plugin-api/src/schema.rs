use std::collections::{BTreeMap, BTreeSet};

/// What an interface between modules has: its commands, the fields of its state and its events.
/// The host refuses everything else under the name of the interface.
///
/// The names are the ones that the webview uses, in camelCase. A command is a function of the
/// WIT package of the interface, where `loadIfIdle` is written `load-if-idle`, and its parameters
/// and result have their types there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceSchema {
    commands: BTreeSet<String>,
    /// Those of `commands` that change nothing.
    read_commands: BTreeSet<String>,
    fields: BTreeMap<String, Field>,
    events: BTreeSet<String>,
}

/// A field of a state. Every field may be null.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub field_type: FieldType,
    /// Only the latest value counts, so it skips the sequenced stream.
    pub live: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Bool,
    Number,
    String,
    /// Any JSON value: lists, objects.
    Json,
}

impl InterfaceSchema {
    pub fn new() -> Self {
        Self::default()
    }

    /// A command that takes `control` over the interface.
    pub fn command(mut self, name: impl Into<String>) -> Self {
        self.commands.insert(name.into());
        self
    }

    /// A command that changes nothing, so `read` is enough for it.
    pub fn read_command(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        self.read_commands.insert(name.clone());
        self.command(name)
    }

    pub fn field(self, name: impl Into<String>, field_type: FieldType) -> Self {
        self.with(name.into(), field_type, false)
    }

    pub fn live_field(self, name: impl Into<String>, field_type: FieldType) -> Self {
        self.with(name.into(), field_type, true)
    }

    pub fn event(mut self, name: impl Into<String>) -> Self {
        self.events.insert(name.into());
        self
    }

    fn with(mut self, name: String, field_type: FieldType, live: bool) -> Self {
        self.fields.insert(name, Field { field_type, live });
        self
    }

    pub fn commands(&self) -> impl Iterator<Item = &str> {
        self.commands.iter().map(String::as_str)
    }

    pub fn has_command(&self, name: &str) -> bool {
        self.commands.contains(name)
    }

    /// Whether the command changes nothing.
    pub fn only_reads(&self, name: &str) -> bool {
        self.read_commands.contains(name)
    }

    pub fn field_named(&self, name: &str) -> Option<Field> {
        self.fields.get(name).copied()
    }

    pub fn has_event(&self, name: &str) -> bool {
        self.events.contains(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schema_has_what_was_put_in_it_and_nothing_else() {
        let deck = InterfaceSchema::new()
            .command("load")
            .field("isPlaying", FieldType::Bool)
            .live_field("position", FieldType::Number)
            .event("ended");

        assert!(deck.has_command("load") && !deck.has_command("ended"));
        assert!(deck.has_event("ended") && !deck.has_event("load"));
        assert_eq!(deck.commands().collect::<Vec<_>>(), ["load"]);
        let field = |field_type, live| Some(Field { field_type, live });
        assert_eq!(deck.field_named("isPlaying"), field(FieldType::Bool, false));
        assert_eq!(deck.field_named("position"), field(FieldType::Number, true));
        assert_eq!(deck.field_named("load"), None);
    }
}
