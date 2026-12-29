//! The WIT files say which types everything in the interfaces of the app has: the commands in
//! `interface commands`, and the state and the events in `interface state`, as in the description
//! that a plugin brings with an interface of its own.
//!
//! The types of the SDK for JavaScript are made of them here.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write;
use std::fs;

use streamline_plugin_api::{FieldType, HOST_WIT, InterfaceSchema, interfaces};
use wit_parser::{Docs, Field, Function, Interface, PackageId, Resolve, Type, TypeDefKind, TypeId};

const TYPESCRIPT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../sdk/js/components/src/interfaces.ts"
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

    fn schema(&self) -> InterfaceSchema {
        let mut schema = InterfaceSchema::new();
        for command in self.commands() {
            schema = schema.command(camel_case(&command.name));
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

/// Fields that no WIT file can have, by the type in TypeScript that they are in.
const NOT_IN_WIT: [(&str, &str); 1] = [(
    "LibraryFolder",
    "\t/** The folders in it, in the order of the user. */\n\tchildren: LibraryFolder[];\n",
)];

/// Fields that are newer than their interface, by the type in TypeScript that they are in. An older
/// app sends no such field, and a window gets what the app sends as it is.
const CAME_LATER: [(&str, &str); 1] = [("LibrarySong", "unplayable")];

/// What the documentation of a field says when it is only for the app itself. A plugin does get the
/// field, but it is no part of what the interface promises, so the types leave it out.
const FOR_THE_APP_ITSELF: &str = "For the app itself.";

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
        let mut typescript = TypeScript {
            described,
            prefix: pascal_case(&package.name),
            names: BTreeMap::new(),
            given: HashSet::new(),
        };
        // The names of types first: an event can have the same name as the type of its payload.
        for (_, ty) in &described.wit.types {
            if let Some(name) = &ty.name {
                typescript.name(name, typescript.type_name(name));
            }
        }
        for (_, ty) in &described.wit.types {
            match &ty.kind {
                TypeDefKind::Record(record) => typescript.members(&record.fields, |it| &it.name),
                TypeDefKind::Variant(variant) => typescript.members(&variant.cases, |it| &it.name),
                _ => {}
            }
        }
        for command in described.commands() {
            typescript.name(&command.name, camel_case(&command.name));
            typescript.members(&command.params, |it| &it.name);
            for parameter in &command.params {
                described.look_into(parameter.ty, &mut typescript.given);
            }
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

    fn members<T>(&mut self, members: &[T], name: impl Fn(&T) -> &str) {
        for member in members {
            self.name(name(member), camel_case(name(member)));
        }
    }

    fn name(&mut self, in_wit: &str, name: String) {
        if in_wit.contains('-') {
            self.names.insert(in_wit.to_owned(), name);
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
        let Some(text) = &docs.contents else {
            return String::new();
        };
        let mut text = text.trim().to_owned();
        for (in_wit, name) in &self.names {
            text = text.replace(&format!("`{in_wit}`"), &format!("`{name}`"));
        }
        if !text.contains('\n') {
            return format!("{indent}/** {text} */\n");
        }
        let lines = text.lines().map(|line| match line {
            "" => format!("{indent} *\n"),
            line => format!("{indent} * {line}\n"),
        });
        format!("{indent}/**\n{}{indent} */\n", lines.collect::<String>())
    }

    fn fields(&self, fields: &[Field], may_be_left_out: impl Fn(&Field) -> bool) -> String {
        let promised = fields.iter().filter(|it| !is_for_the_app_itself(it));
        let fields = promised.map(|field| {
            let member = self.member(&field.name, field.ty, may_be_left_out(field));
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
        let name = self.type_name(ty.name.as_ref()?);
        let docs = self.docs(&ty.docs, "");
        match &ty.kind {
            TypeDefKind::Record(record) => {
                let mut fields = self.fields(&record.fields, |field| {
                    self.given.contains(&id) || CAME_LATER.contains(&(&name, &field.name))
                });
                for (_, missing) in NOT_IN_WIT.iter().filter(|(ty, _)| *ty == name) {
                    fields += missing;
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
        let fields = self.fields(&fields.concat(), |_| false);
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
            let types = self.described.wit.interfaces[*interface].types.iter();
            let own =
                types.filter(|(name, _)| !["fields", "live-fields", "events"].contains(&&***name));
            definitions.extend(own.filter_map(|(_, ty)| self.definition(*ty)));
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

fn is_for_the_app_itself(field: &Field) -> bool {
    let docs = field.docs.contents.as_deref().unwrap_or_default();
    docs.trim() == FOR_THE_APP_ITSELF
}

fn pascal_case(name: &str) -> String {
    name.split('-').map(capitalized).collect()
}

/// Writes the types of the SDK for JavaScript. `pnpm bindings` runs only this test for them.
#[test]
fn export_interface_types() {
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
    fs::write(TYPESCRIPT_PATH, text).unwrap();
}

#[test]
fn the_host_checks_what_the_wit_files_describe() {
    let described = Described::all().map(|it| (it.name.parse().unwrap(), it.schema()));

    assert_eq!(described, interfaces::all());
}

/// An interface with a command that takes a record and one that gives a record.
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
fn a_field_that_came_later_can_be_missing_in_what_an_older_app_sends() {
    let library = Described::all()
        .into_iter()
        .find(|it| it.name == interfaces::LIBRARY);
    let definitions = TypeScript::new(&library.unwrap()).definitions().concat();

    assert!(definitions.contains("\tunplayable?: boolean | null;"));
    assert!(definitions.contains("\tduration: number | null;"));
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
}
