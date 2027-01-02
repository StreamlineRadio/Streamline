//! The WIT files say which types everything in the interfaces of the app has: the commands in
//! `interface commands`, and the state and the events in `interface state`, as in the description
//! that a plugin brings with an interface of its own.
//!
//! The types of the SDK for JavaScript are made of them here, and those of the state and the events
//! in the SDK for Rust. That one has the commands from wit-bindgen.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;
use std::fs;

use streamline_plugin_api::{FieldType, HOST_WIT, InterfaceSchema, interfaces};
use wit_parser::{Docs, Field, Function, Interface, PackageId, Resolve, Type, TypeDefKind, TypeId};

const TYPESCRIPT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../sdk/js/components/src/interfaces.ts"
);

const RUST_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../sdk/rust/src/interfaces.rs"
);

const WIT_FILES: [(&str, &str); 4] = [
    (interfaces::DECK, include_str!("../wit/interfaces/deck.wit")),
    (
        interfaces::NOW_PLAYING_SOURCE,
        include_str!("../wit/interfaces/now-playing-source.wit"),
    ),
    (
        interfaces::LIBRARY,
        include_str!("../wit/interfaces/library.wit"),
    ),
    (
        interfaces::MASTER,
        include_str!("../wit/interfaces/master.wit"),
    ),
];

/// An interface of the app, as its WIT file describes it.
struct Described {
    name: &'static str,
    wit: Resolve,
    package: PackageId,
}

impl Described {
    fn new(name: &'static str, text: &str) -> Self {
        let mut wit = Resolve::default();
        wit.push_source("host.wit", HOST_WIT).unwrap();
        let package = wit.push_source(name, text).unwrap();
        Described { name, wit, package }
    }

    fn all() -> [Described; 4] {
        WIT_FILES.map(|(name, text)| Described::new(name, text))
    }

    fn part(&self, name: &str) -> Option<&Interface> {
        let interface = self.wit.packages[self.package].interfaces.get(name)?;
        Some(&self.wit.interfaces[*interface])
    }

    fn commands(&self) -> impl Iterator<Item = &Function> {
        let commands = self.part("commands").into_iter();
        commands.flat_map(|commands| commands.functions.values())
    }

    /// `fields`, `live-fields` or `events`, when the interface has it.
    fn state(&self, name: &str) -> Option<&TypeDefKind> {
        let ty = self.part("state")?.types.get(name)?;
        Some(&self.wit.types[*ty].kind)
    }

    fn fields(&self, name: &str) -> &[Field] {
        match self.state(name) {
            Some(TypeDefKind::Record(record)) => &record.fields,
            None => &[],
            Some(_) => panic!("{name} of {} is no record", self.name),
        }
    }

    fn events(&self) -> &[wit_parser::Case] {
        match self.state("events") {
            Some(TypeDefKind::Variant(events)) => &events.cases,
            None => &[],
            Some(_) => panic!("the events of {} are no variant", self.name),
        }
    }

    /// What the names of WIT that have a hyphen are called in another language: those of types, and
    /// those of commands, parameters, fields and cases.
    fn names(
        &self,
        type_name: impl Fn(&str) -> String,
        member_name: impl Fn(&str) -> String,
    ) -> BTreeMap<String, String> {
        // The names of types first: an event can have the same name as the type of its payload.
        let mut names = BTreeMap::new();
        let mut members: Vec<&str> = Vec::new();
        for (_, ty) in &self.wit.types {
            names.extend(ty.name.iter().map(|it| (it.clone(), type_name(it))));
            match &ty.kind {
                TypeDefKind::Record(it) => members.extend(it.fields.iter().map(|it| &*it.name)),
                TypeDefKind::Variant(it) => members.extend(it.cases.iter().map(|it| &*it.name)),
                _ => {}
            }
        }
        for command in self.commands() {
            members.push(&command.name);
            members.extend(command.params.iter().map(|it| &*it.name));
        }
        names.extend(
            members
                .into_iter()
                .map(|it| (it.to_owned(), member_name(it))),
        );
        names.retain(|in_wit, _| in_wit.contains('-'));
        names
    }

    /// The types of an interface besides the state and the events themselves.
    fn own_types<'a>(&self, interface: &'a Interface) -> impl Iterator<Item = TypeId> + use<'a> {
        let types = interface.types.iter();
        types
            .filter(|(name, _)| !["fields", "live-fields", "events"].contains(&&***name))
            .map(|(_, ty)| *ty)
    }

    /// Every type in what the app sends: the answers, the state and the events.
    fn received(&self) -> HashSet<TypeId> {
        let answers = self.commands().filter_map(|it| it.result);
        let fields = [self.fields("fields"), self.fields("live-fields")].concat();
        let events = self.events().iter().filter_map(|it| it.ty);
        let mut types = HashSet::new();
        for ty in answers.chain(fields.iter().map(|it| it.ty)).chain(events) {
            self.look_into(ty, &mut types);
        }
        types
    }

    /// Adds a type and all types in it.
    fn look_into(&self, ty: Type, types: &mut HashSet<TypeId>) {
        let Type::Id(ty) = ty else { return };
        types.insert(ty);
        let inside: Vec<Type> = match &self.wit.types[ty].kind {
            TypeDefKind::Record(record) => record.fields.iter().map(|it| it.ty).collect(),
            TypeDefKind::Variant(variant) => variant.cases.iter().filter_map(|it| it.ty).collect(),
            TypeDefKind::Tuple(tuple) => tuple.types.clone(),
            TypeDefKind::Option(ty) | TypeDefKind::List(ty) | TypeDefKind::Type(ty) => vec![*ty],
            TypeDefKind::Result(result) => result.ok.into_iter().collect(),
            _ => vec![],
        };
        for ty in inside {
            self.look_into(ty, types);
        }
    }

    /// What the host checks a field by.
    fn field_type(&self, ty: Type) -> FieldType {
        match ty {
            Type::Bool => FieldType::Bool,
            Type::String => FieldType::String,
            Type::Id(ty) => match self.wit.types[ty].kind {
                TypeDefKind::Option(ty) => self.field_type(ty),
                _ => FieldType::Json,
            },
            _ => FieldType::Number,
        }
    }

    /// The WIT file doesn't say which commands only read, so that is as `app` has it.
    fn schema(&self, app: &InterfaceSchema) -> InterfaceSchema {
        let mut schema = InterfaceSchema::new();
        for command in self.commands() {
            let name = camel_case(&command.name);
            schema = if app.only_reads(&name) {
                schema.read_command(name)
            } else {
                schema.command(name)
            };
        }
        for field in self.fields("fields") {
            schema = schema.field(camel_case(&field.name), self.field_type(field.ty));
        }
        for field in self.fields("live-fields") {
            schema = schema.live_field(camel_case(&field.name), self.field_type(field.ty));
        }
        for event in self.events() {
            schema = schema.event(camel_case(&event.name));
        }
        schema
    }
}

/// As the host writes a name in JSON.
fn camel_case(name: &str) -> String {
    let mut words = name.split('-');
    let first = words.next().unwrap().to_owned();
    words.fold(first, |name, word| name + &capitalized(word))
}

fn capitalized(word: &str) -> String {
    word[..1].to_uppercase() + &word[1..]
}

fn pascal_case(name: &str) -> String {
    name.split('-').map(capitalized).collect()
}

/// Fields that no WIT file can have, because they are a list of the record that they are in: the
/// interface, the record, the field and its documentation.
const LISTS_OF_ITSELF: [(&str, &str, &str, &str); 1] = [(
    interfaces::LIBRARY,
    "folder",
    "children",
    "The folders in it, in the order of the user.",
)];

/// The name and the documentation of those fields in one record.
fn lists_of_itself(
    interface: &str,
    record: &str,
) -> impl Iterator<Item = (&'static str, &'static str)> {
    let all = LISTS_OF_ITSELF.into_iter();
    all.filter(move |it| (it.0, it.1) == (interface, record))
        .map(|(_, _, field, docs)| (field, docs))
}

/// What the documentation of a field says when it is only for the app itself. A plugin does get the
/// field, but it is no part of what the interface promises, so the types leave it out.
const FOR_THE_APP_ITSELF: &str = "For the app itself.";

fn is_for_the_app_itself(field: &Field) -> bool {
    let docs = field.docs.contents.as_deref().unwrap_or_default();
    docs.trim() == FOR_THE_APP_ITSELF
}

/// The text of the documentation, with the names of another language in it.
fn documentation(docs: &Docs, names: &BTreeMap<String, String>) -> Option<String> {
    let text = docs.contents.as_ref()?.trim().to_owned();
    Some(names.iter().fold(text, |text, (in_wit, name)| {
        text.replace(&format!("`{in_wit}`"), &format!("`{name}`"))
    }))
}

/// The TypeScript of one interface of the app, with the names and the values as they are in JSON.
struct TypeScript<'a> {
    described: &'a Described,
    /// What the names of its types begin with, such as `Deck`.
    prefix: String,
    /// What the names of WIT that have a hyphen are called here.
    names: BTreeMap<String, String>,
    /// The types that a command takes. What is optional in them can be left out.
    given: HashSet<TypeId>,
}

impl<'a> TypeScript<'a> {
    fn new(described: &'a Described) -> Self {
        let package = &described.wit.packages[described.package].name;
        let prefix = pascal_case(&package.name);
        let type_name = |name: &str| format!("{prefix}{}", pascal_case(name));
        let mut typescript = TypeScript {
            described,
            names: described.names(type_name, camel_case),
            prefix,
            given: HashSet::new(),
        };
        for parameter in described.commands().flat_map(|it| &it.params) {
            described.look_into(parameter.ty, &mut typescript.given);
        }
        typescript.refuse_records_that_go_both_ways();
        typescript
    }

    /// A field that is an option can be left out of what a command takes, and is always in what the
    /// app sends. A record that is both would lose the second for authors who read it.
    fn refuse_records_that_go_both_ways(&self) {
        let received = self.described.received();
        for ty in self.given.intersection(&received) {
            let ty = &self.described.wit.types[*ty];
            if let (Some(name), TypeDefKind::Record(_)) = (&ty.name, &ty.kind) {
                panic!(
                    "`{name}` of {} is in what a command takes and in what the app sends. In the \
                     first a field with an option can be left out, and in the second it is always \
                     there, so one type can't say both. Give the command a record of its own, such \
                     as `{name}-request`.",
                    self.described.name
                );
            }
        }
    }

    fn kind(&self, ty: Type) -> Option<&'a TypeDefKind> {
        match ty {
            Type::Id(ty) => Some(&self.described.wit.types[ty].kind),
            _ => None,
        }
    }

    fn type_name(&self, name: &str) -> String {
        format!("{}{}", self.prefix, pascal_case(name))
    }

    fn ty(&self, ty: Type) -> String {
        let ty = match ty {
            Type::Bool => return "boolean".to_owned(),
            Type::Char | Type::String => return "string".to_owned(),
            Type::Id(ty) => &self.described.wit.types[ty],
            _ => return "number".to_owned(),
        };
        match &ty.kind {
            TypeDefKind::Type(ty) => self.ty(*ty),
            TypeDefKind::Record(_) | TypeDefKind::Variant(_) => {
                self.type_name(ty.name.as_ref().unwrap())
            }
            TypeDefKind::Option(ty) => format!("{} | null", self.ty(*ty)),
            TypeDefKind::Tuple(tuple) => {
                let types: Vec<_> = tuple.types.iter().map(|ty| self.ty(*ty)).collect();
                format!("[{}]", types.join(", "))
            }
            TypeDefKind::List(ty) => match self.ty(*ty) {
                item if item.contains('|') => format!("({item})[]"),
                item => format!("{item}[]"),
            },
            kind => panic!("there is no TypeScript for a {} yet", kind.as_str()),
        }
    }

    /// `artist: string | null`, or `artist?: string | null` where it can be left out.
    fn member(&self, name: &str, ty: Type, may_be_left_out: bool) -> String {
        let is_option = matches!(self.kind(ty), Some(TypeDefKind::Option(_)));
        let mark = if is_option && may_be_left_out {
            "?"
        } else {
            ""
        };
        format!("{}{mark}: {}", camel_case(name), self.ty(ty))
    }

    fn docs(&self, docs: &Docs, indent: &str) -> String {
        let Some(text) = documentation(docs, &self.names) else {
            return String::new();
        };
        if !text.contains('\n') {
            return format!("{indent}/** {text} */\n");
        }
        let lines = text.lines().map(|line| match line {
            "" => format!("{indent} *\n"),
            line => format!("{indent} * {line}\n"),
        });
        format!("{indent}/**\n{}{indent} */\n", lines.collect::<String>())
    }

    fn fields(&self, fields: &[Field], may_be_left_out: bool) -> String {
        let promised = fields.iter().filter(|it| !is_for_the_app_itself(it));
        let fields = promised.map(|field| {
            let member = self.member(&field.name, field.ty, may_be_left_out);
            format!("{}\t{member};\n", self.docs(&field.docs, "\t"))
        });
        fields.collect()
    }

    fn command(&self, command: &Function) -> String {
        let payload: Vec<_> = command
            .params
            .iter()
            .map(|it| self.member(&it.name, it.ty, true))
            .collect();
        let payload = match payload.join("; ") {
            none if none.is_empty() => none,
            members => format!("payload: {{ {members} }}"),
        };
        let result = command.result.and_then(|ty| self.kind(ty));
        let Some(TypeDefKind::Result(result)) = result else {
            panic!("{} gives no result", command.name);
        };
        let answer = result.ok.map_or("null".to_owned(), |ty| self.ty(ty));
        let name = camel_case(&command.name);
        let docs = self.docs(&command.docs, "\t");
        format!("{docs}\t{name}({payload}): {answer};\n")
    }

    fn definition(&self, id: TypeId) -> Option<String> {
        let ty = &self.described.wit.types[id];
        let in_wit = ty.name.as_ref()?;
        let name = self.type_name(in_wit);
        let docs = self.docs(&ty.docs, "");
        match &ty.kind {
            TypeDefKind::Record(record) => {
                let mut fields = self.fields(&record.fields, self.given.contains(&id));
                for (field, docs) in lists_of_itself(self.described.name, in_wit) {
                    write!(fields, "\t/** {docs} */\n\t{field}: {name}[];\n").unwrap();
                }
                Some(format!("{docs}export interface {name} {{\n{fields}}}\n"))
            }
            TypeDefKind::Variant(variant) => {
                let cases = variant.cases.iter().map(|case| {
                    let docs = self.docs(&case.docs, "\t");
                    let value = self.member(&case.name, case.ty.expect("it has a value"), false);
                    format!("\n{docs}\t| {{ {value} }}")
                });
                let cases: String = cases.collect();
                Some(format!("{docs}export type {name} ={cases};\n"))
            }
            _ => None,
        }
    }

    /// The commands, the state, the events and the other types, each as a definition.
    fn definitions(&self) -> Vec<String> {
        let prefix = &self.prefix;
        let mut definitions = Vec::new();
        if let Some(commands) = self.described.part("commands") {
            let docs = self.docs(&commands.docs, "");
            let commands: String = self
                .described
                .commands()
                .map(|it| self.command(it))
                .collect();
            definitions.push(format!(
                "{docs}export interface {prefix}Commands {{\n{commands}}}\n"
            ));
        }
        let state = self.described.part("state").expect("it shows something");
        let docs = self.docs(&state.docs, "");
        let fields = ["fields", "live-fields"].map(|it| self.described.fields(it));
        let fields = self.fields(&fields.concat(), false);
        definitions.push(format!(
            "{docs}export interface {prefix}State {{\n{fields}}}\n"
        ));
        if !self.described.events().is_empty() {
            let events = self.described.events().iter().map(|event| {
                let payload = event.ty.map_or("null".to_owned(), |ty| self.ty(ty));
                let docs = self.docs(&event.docs, "\t");
                format!("{docs}\t{}: {payload};\n", camel_case(&event.name))
            });
            let events: String = events.collect();
            definitions.push(format!(
                "/** The payload of each event. */\nexport interface {prefix}Events {{\n{events}}}\n"
            ));
        }
        let package = &self.described.wit.packages[self.described.package];
        for interface in package.interfaces.values() {
            let interface = &self.described.wit.interfaces[*interface];
            let own = self.described.own_types(interface);
            definitions.extend(own.filter_map(|ty| self.definition(ty)));
        }
        definitions
    }

    /// Its line in the list of all interfaces.
    fn entry(&self) -> String {
        let (name, prefix) = (self.described.name, &self.prefix);
        let one_of = |part: &str, count: usize| match count {
            0 => "object".to_owned(),
            _ => format!("{prefix}{part}"),
        };
        let commands = one_of("Commands", self.described.commands().count());
        let events = one_of("Events", self.described.events().len());
        format!("\t'{name}': {{ state: {prefix}State; commands: {commands}; events: {events} }};\n")
    }
}

/// Interfaces that a plugin shows something under itself. It fills in the types for that, so they
/// are not `non_exhaustive`.
const SHOWN_BY_PLUGINS: [&str; 1] = [interfaces::NOW_PLAYING_SOURCE];

/// What no field can be called in Rust.
const WORDS_OF_RUST: &str = "\
    abstract as async await become box break const continue crate do dyn else enum extern false final \
    fn for gen if impl in let loop macro match mod move mut override priv pub ref return self static \
    struct super trait true try type typeof unsafe unsized use virtual where while yield";

/// The Rust of the state and the events of one interface of the app, with the names of the
/// TypeScript. What is the prefix there is the module here, such as `deck::Song` for `DeckSong`.
struct Rust<'a> {
    described: &'a Described,
    /// What the names of WIT that have a hyphen are called here.
    names: BTreeMap<String, String>,
}

impl<'a> Rust<'a> {
    fn new(described: &'a Described) -> Self {
        Rust {
            described,
            names: described.names(pascal_case, snake_case),
        }
    }

    fn ty(&self, ty: Type) -> String {
        let ty = match ty {
            Type::Bool => return "bool".to_owned(),
            Type::U32 => return "u32".to_owned(),
            Type::U64 => return "u64".to_owned(),
            Type::F64 => return "f64".to_owned(),
            Type::String => return "String".to_owned(),
            Type::Id(ty) => &self.described.wit.types[ty],
            ty => panic!("there is no Rust for {ty:?} yet"),
        };
        match &ty.kind {
            TypeDefKind::Record(_) => pascal_case(ty.name.as_ref().unwrap()),
            TypeDefKind::Option(ty) => format!("Option<{}>", self.ty(*ty)),
            TypeDefKind::List(ty) => format!("Vec<{}>", self.ty(*ty)),
            TypeDefKind::Tuple(tuple) => {
                let types: Vec<_> = tuple.types.iter().map(|ty| self.ty(*ty)).collect();
                format!("({})", types.join(", "))
            }
            kind => panic!("there is no Rust for a {} yet", kind.as_str()),
        }
    }

    fn docs(&self, docs: &Docs) -> String {
        let text = documentation(docs, &self.names).unwrap_or_default();
        text.lines().map(doc_line).collect()
    }

    fn fields(&self, fields: &[Field]) -> String {
        let promised = fields.iter().filter(|it| !is_for_the_app_itself(it));
        let fields = promised.map(|field| {
            let (docs, name) = (self.docs(&field.docs), snake_case(&field.name));
            assert!(
                !WORDS_OF_RUST.split(' ').any(|word| word == name),
                "`{name}` of {} is a word of Rust, so call the field something else in WIT",
                self.described.name
            );
            format!("{docs}pub {name}: {},\n", self.ty(field.ty))
        });
        fields.collect()
    }

    /// A field that isn't there has its default, so a plugin also reads what an app shows that is
    /// older than its SDK.
    fn structure(&self, docs: &str, name: &str, fields: &str) -> String {
        let non_exhaustive = if SHOWN_BY_PLUGINS.contains(&self.described.name) {
            ""
        } else {
            "#[non_exhaustive]\n"
        };
        format!(
            "{docs}#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]\n\
             #[serde(rename_all = \"camelCase\", default)]\n\
             {non_exhaustive}pub struct {name} {{\n{}}}\n",
            indented(fields)
        )
    }

    fn events(&self) -> String {
        let events = self.described.events().iter().map(|event| {
            let payload = event.ty.map(|ty| format!("({})", self.ty(ty)));
            let (docs, name) = (self.docs(&event.docs), pascal_case(&event.name));
            format!("{docs}{name}{},\n", payload.unwrap_or_default())
        });
        format!(
            "/// The events, each with its payload. A later Streamline can have more.\n\
             #[derive(Debug, Clone, PartialEq, Deserialize)]\n\
             #[serde(tag = \"name\", content = \"payload\", rename_all = \"camelCase\")]\n\
             #[non_exhaustive]\n\
             pub enum Event {{\n{}}}\n\n{READ_EVENT}",
            indented(&events.collect::<String>())
        )
    }

    /// The module with everything of this interface.
    fn module(&self) -> String {
        let state = self.described.part("state").expect("it shows something");
        let mut docs = self.docs(&state.docs);
        if !docs.is_empty() {
            docs += "///\n";
        }
        docs += "/// A field that isn't there is `None`, `false`, 0 or empty.\n";
        let fields = ["fields", "live-fields"].map(|it| self.described.fields(it));
        let mut definitions = vec![self.structure(&docs, "State", &self.fields(&fields.concat()))];
        if !self.described.events().is_empty() {
            definitions.push(self.events());
        }
        for ty in self.described.own_types(state) {
            let ty = &self.described.wit.types[ty];
            let (Some(in_wit), TypeDefKind::Record(record)) = (&ty.name, &ty.kind) else {
                panic!("there is only Rust for records yet");
            };
            let name = pascal_case(in_wit);
            let mut fields = self.fields(&record.fields);
            for (field, docs) in lists_of_itself(self.described.name, in_wit) {
                write!(fields, "/// {docs}\npub {field}: Vec<{name}>,\n").unwrap();
            }
            definitions.push(self.structure(&self.docs(&ty.docs), &name, &fields));
        }
        let interface = self.described.name;
        let package = &self.described.wit.packages[self.described.package].name;
        let content = format!(
            "use serde::{{Deserialize, Serialize}};\n\n\
             pub const INTERFACE: &str = {interface:?};\n\n{}",
            definitions.join("\n")
        );
        let name = snake_case(&package.name);
        format!("pub mod {name} {{\n{}}}\n", indented(&content))
    }
}

const READ_EVENT: &str = "\
impl Event {
    /// `None` for an event of another interface, and for one that this version of the SDK doesn't
    /// know.
    pub fn read(event: &crate::state::Event) -> Option<Self> {
        event.read_as(INTERFACE)
    }
}
";

fn snake_case(name: &str) -> String {
    name.replace('-', "_")
}

fn doc_line(line: &str) -> String {
    match line {
        "" => "///\n".to_owned(),
        line => format!("/// {line}\n"),
    }
}

fn indented(text: &str) -> String {
    let lines = text.lines().map(|line| match line {
        "" => "\n".to_owned(),
        line => format!("    {line}\n"),
    });
    lines.collect()
}

/// Writes the types of the SDK for JavaScript. `pnpm bindings` runs only this test and the next one.
#[test]
fn export_interface_types_for_javascript() {
    let described = Described::all();
    let interfaces: Vec<_> = described.iter().map(TypeScript::new).collect();
    let entries: String = interfaces.iter().map(TypeScript::entry).collect();
    let mut text = format!(
        "// Source: crates/plugin-api/wit/interfaces. Update with `pnpm bindings`.\n\
         // This file is generated, so don't edit it.\n\n\
         /** What the interfaces of the app have, by the names that they have in a manifest. */\n\
         export interface AppInterfaces {{\n{entries}}}\n"
    );
    let mut names = BTreeSet::new();
    for definition in interfaces.iter().flat_map(TypeScript::definitions) {
        let line = definition
            .lines()
            .find(|line| line.starts_with("export "))
            .unwrap();
        // TypeScript makes one interface of two with the same name.
        assert!(names.insert(line.to_owned()), "there are two of {line}");
        write!(text, "\n{definition}").unwrap();
    }
    let live: Vec<_> = described.iter().filter_map(live_entry).collect();
    write!(
        text,
        "\n/** The fields that Streamline sends in `live` messages, by the name of the interface. */\n\
         export const LIVE_FIELDS: Record<string, readonly string[]> = {{\n{}\n}};\n",
        live.join(",\n")
    )
    .unwrap();
    fs::write(TYPESCRIPT_PATH, text).unwrap();
}

/// Its line in the list of the live fields, when it has any.
fn live_entry(described: &Described) -> Option<String> {
    let names: Vec<_> = described
        .fields("live-fields")
        .iter()
        .map(|field| format!("'{}'", camel_case(&field.name)))
        .collect();
    (!names.is_empty()).then(|| format!("\t'{}': [{}]", described.name, names.join(", ")))
}

#[test]
fn export_interface_types_for_rust() {
    let modules = Described::all().map(|it| Rust::new(&it).module());
    let text = format!(
        "// Source: crates/plugin-api/wit/interfaces. Update with `pnpm bindings`.\n\
         // This file is generated, so don't edit it.\n\n{}",
        modules.join("\n")
    );
    // Cargo builds the SDK again when the file is written, also with the same text.
    if fs::read_to_string(RUST_PATH).is_ok_and(|current| current == text) {
        return;
    }
    fs::write(RUST_PATH, text).unwrap();
}

#[test]
fn the_host_checks_what_the_wit_files_describe() {
    let app = interfaces::all();
    let described: Vec<_> = Described::all()
        .iter()
        .zip(&app)
        .map(|(it, (_, schema))| (it.name.parse().unwrap(), it.schema(schema)))
        .collect();

    assert_eq!(described, app);
}

/// An interface with a command that takes a record and one that gives a record.
/// A key has none to give, so an action can only be one of the others.
#[test]
fn the_host_knows_which_commands_need_arguments() {
    for described in Described::all() {
        let interface = described.name.parse().unwrap();
        for command in described.commands() {
            let is_optional = |ty: &Type| match ty {
                Type::Id(id) => matches!(described.wit.types[*id].kind, TypeDefKind::Option(_)),
                _ => false,
            };
            let needs_arguments = !command.params.iter().all(|it| is_optional(&it.ty));
            let name = camel_case(&command.name);

            assert_eq!(
                interfaces::needs_arguments(&interface, &name),
                needs_arguments,
                "{name} of {interface}"
            );
        }
    }
}

fn with_a_record_that_goes(takes: &str, gives: &str) -> Described {
    let text = format!(
        "package com-alice:playlist@1.0.0;
        interface commands {{
            use streamline:host/types@1.0.0.{{call-error}};
            record song {{ title: string, artist: option<string> }}
            record song-request {{ title: string, artist: option<string> }}
            add: func(songs: list<{takes}>) -> result<_, call-error>;
            find: func() -> result<option<{gives}>, call-error>;
        }}
        interface state {{
            record fields {{
                count: u32,
                /// For the app itself.
                undo: option<string>,
            }}
        }}"
    );
    Described::new("com.alice:playlist@1", &text)
}

#[test]
fn what_is_optional_can_only_be_left_out_of_what_a_command_takes() {
    let described = with_a_record_that_goes("song-request", "song");
    let definitions = TypeScript::new(&described).definitions();

    let of = |name: &str| {
        let start = format!("export interface {name} {{");
        definitions.iter().find(|it| it.contains(&start)).unwrap()
    };
    assert!(of("PlaylistSongRequest").contains("artist?: string | null;"));
    assert!(of("PlaylistSong").contains("artist: string | null;"));
}

#[test]
#[should_panic(expected = "Give the command a record of its own, such as `song-request`")]
fn a_record_is_not_in_what_a_command_takes_and_in_what_the_app_sends() {
    TypeScript::new(&with_a_record_that_goes("song", "song"));
}

#[test]
fn a_field_for_the_app_itself_is_not_in_the_types() {
    let described = with_a_record_that_goes("song-request", "song");
    let definitions = TypeScript::new(&described).definitions().concat();

    assert!(definitions.contains("export interface PlaylistState {\n\tcount: number;\n}"));
    let rust = Rust::new(&described).module();
    assert!(rust.contains("pub struct State {\n        pub count: u32,\n    }"));
}

#[test]
#[should_panic(expected = "`loop` of com.alice:player@1 is a word of Rust")]
fn a_field_that_is_a_word_of_rust_is_refused_before_anything_is_written() {
    let text = "package com-alice:player@1.0.0;
        interface state { record fields { loop: bool } }";
    Rust::new(&Described::new("com.alice:player@1", text)).module();
}
