//! What the maker of a plugin says about an interface that they made up: a WIT file in the package.
//!
//! The functions of `interface commands` are the commands, as in every interface between modules.
//! `interface state` has the rest: `record fields` and `record live-fields` for what an instance
//! shows, and `variant events` for what it sends. `docs/plugins/own-interfaces.md` is the page about
//! it for makers.
//!
//! The file may come from anyone. Its size is limited before it is read, and how many types it has
//! and how deep they are in each other while they are read.

use std::fmt::Display;
use std::mem;
use std::sync::Arc;

use serde_json::Value;
use streamline_plugin_api::{
    FieldType, HOST_WIT, InterfaceId, InterfaceSchema, InvalidInterfaceId, ModuleId,
};
use wit_parser::{Interface, PackageName, Resolve, UnresolvedPackage, UnresolvedPackageGroup};

use crate::commands::gives_call_error;
use crate::one_line::one_line;
use crate::payload::{Names, PayloadError, Shape, Signature, TypeReader};

/// The most that one file may hold. The time that the parser needs for the parameters of a function
/// grows with the square of this: with 64 KiB it is 17 seconds in a debug build.
pub(crate) const MAX_DESCRIPTION_BYTES: usize = 16 * 1024;

/// The most interfaces in one file, together with those that it uses from others. The three that
/// count, and a few for their types.
const MAX_INTERFACES: usize = 16;

/// An interface that came with a plugin.
#[derive(Debug)]
pub struct Description {
    interface: InterfaceId,
    commands: Names<Signature>,
    fields: Names<Shape>,
    live_fields: Names<Shape>,
    events: Names<Option<Shape>>,
}

impl Description {
    /// Reads the file with this name from a package of `module`. Its types count in `types`,
    /// together with those of the other files. The error is for the author of the module.
    pub(crate) fn read(
        file: &str,
        text: &str,
        module: &ModuleId,
        types: &mut TypeReader,
    ) -> Result<Self, String> {
        Self::read_with(HOST_WIT, file, text, module, types)
    }

    fn read_with(
        host_wit: &str,
        file: &str,
        text: &str,
        module: &ModuleId,
        types: &mut TypeReader,
    ) -> Result<Self, String> {
        let refused = |problem: &dyn Display| one_line(format_args!("{file}: {problem}"));
        let mut wit = Resolve::default();
        let host = wit
            .push_source("host.wit", host_wit)
            .expect("the WIT of the host is right");
        let mut group = UnresolvedPackageGroup::parse(file, text).map_err(|(source, err)| {
            let place = source.render_location(err.kind().span());
            one_line(format_args!("{place}: {err}"))
        })?;
        if !group.nested.is_empty() {
            return Err(refused(&"it has a package inside its package"));
        }
        // The parser goes through a world by calling itself for each interface that it needs, and
        // copies all of it for each world that includes it.
        if group.main.worlds.len() > 0 {
            return Err(refused(&"it has a world, and only interfaces belong in it"));
        }
        if group.main.interfaces.len() > MAX_INTERFACES {
            return Err(refused(&format_args!(
                "it can have and use {MAX_INTERFACES} interfaces at most"
            )));
        }
        // The parser panics at the name of a package that it already has.
        let interface = interface_of(&group.main.name, module).map_err(|err| refused(&err))?;
        take_this_host(&mut group.main, &wit.packages[host].name).map_err(|err| refused(&err))?;
        let package = wit.push_group(group).map_err(|err| {
            let place = wit.source_map.render_location(err.kind().span());
            one_line(format_args!("{place}: {err}"))
        })?;
        let package = &wit.packages[package];
        let part = |name| Some(&wit.interfaces[*package.interfaces.get(name)?]);
        let mut description = Description {
            interface,
            commands: Names::default(),
            fields: Names::default(),
            live_fields: Names::default(),
            events: Names::default(),
        };
        if let Some(commands) = part("commands") {
            description
                .read_commands(&wit, commands, types)
                .map_err(|err| refused(&format_args!("interface commands: {err}")))?;
        }
        if let Some(state) = part("state") {
            description
                .read_state(&wit, state, types)
                .map_err(|err| refused(&format_args!("interface state: {err}")))?;
        }
        if description.is_empty() {
            return Err(refused(
                &"it describes nothing. It needs functions in `interface commands`, or `record \
                  fields`, `record live-fields` or `variant events` in `interface state`",
            ));
        }
        Ok(description)
    }

    fn read_commands(
        &mut self,
        wit: &Resolve,
        commands: &Interface,
        types: &mut TypeReader,
    ) -> Result<(), String> {
        let functions = commands.functions.iter();
        self.commands = types.names(
            functions.map(|(name, function)| (name.as_str(), function)),
            |types, function| {
                let refused = |problem: &str| format!("`{}`: {problem}", function.name);
                let signature = types
                    .wit_signature(wit, function)
                    .map_err(|problem| refused(&problem))?;
                if !gives_call_error(&signature) {
                    return Err(refused(
                        "it has to give a `result` with the `call-error` of `streamline:host/types`",
                    ));
                }
                Ok(signature)
            },
        )?;
        Ok(())
    }

    fn read_state(
        &mut self,
        wit: &Resolve,
        state: &Interface,
        types: &mut TypeReader,
    ) -> Result<(), String> {
        let named = |name| state.types.get(name).map(|ty| wit_parser::Type::Id(*ty));
        let refused = |name: &str, problem: &str| format!("`{name}`: {problem}");
        for (name, fields) in [
            ("fields", &mut self.fields),
            ("live-fields", &mut self.live_fields),
        ] {
            if let Some(ty) = named(name) {
                *fields = types
                    .wit_fields(wit, ty)
                    .map_err(|problem| refused(name, &problem))?;
            }
        }
        if let Some(ty) = named("events") {
            self.events = types
                .wit_cases(wit, ty)
                .map_err(|problem| refused("events", &problem))?;
        }
        let in_both = |field: &str| self.fields.json_named(field).is_some();
        match self.live_fields.iter().find(|it| in_both(&it.json_name)) {
            Some(field) => Err(format!(
                "`{}` is in `fields` and in `live-fields`",
                field.name
            )),
            None => Ok(()),
        }
    }

    fn is_empty(&self) -> bool {
        self.commands.iter().next().is_none()
            && self.fields.iter().next().is_none()
            && self.live_fields.iter().next().is_none()
            && self.events.iter().next().is_none()
    }

    pub fn interface(&self) -> &InterfaceId {
        &self.interface
    }

    pub(crate) fn commands(&self) -> &Names<Signature> {
        &self.commands
    }

    /// Its names. The store and the commands go by those, and the types of the values are checked
    /// here.
    pub(crate) fn schema(&self) -> InterfaceSchema {
        let mut schema = InterfaceSchema::new();
        for command in self.commands.iter() {
            schema = schema.command(&command.json_name);
        }
        for field in self.fields.iter() {
            schema = schema.field(&field.json_name, FieldType::Json);
        }
        for field in self.live_fields.iter() {
            schema = schema.live_field(&field.json_name, FieldType::Json);
        }
        for event in self.events.iter() {
            schema = schema.event(&event.json_name);
        }
        schema
    }

    /// Whether the value has the type of the field, for a field that it has. Every field may be
    /// null.
    pub(crate) fn check_field(&self, field: &str, value: &Value) -> Result<(), PayloadError> {
        let known = self.fields.json_named(field);
        match known.or_else(|| self.live_fields.json_named(field)) {
            Some(known) if !value.is_null() => known.inside.check_json(value),
            _ => Ok(()),
        }
    }

    /// Whether the payload has the type of the event, for an event that it has. One without a type
    /// has null.
    pub(crate) fn check_event(&self, event: &str, payload: &Value) -> Result<(), PayloadError> {
        match self.events.json_named(event) {
            Some(known) => Shape::check_case_in_json(&known.inside, payload),
            None => Ok(()),
        }
    }

    /// Whether this one only grew from the other: it has every command, field and event of it, with
    /// the same types. The error is the first thing that it doesn't have like that.
    ///
    /// This is the one rule for all that has the same major version: for the update of a plugin,
    /// and for two plugins with the same interface.
    pub(crate) fn check_growth_from(&self, other: &Description) -> Result<(), String> {
        check_kept("command", &other.commands, &self.commands)?;
        check_kept("field", &other.fields, &self.fields)?;
        check_kept("live field", &other.live_fields, &self.live_fields)?;
        check_kept("event", &other.events, &self.events)
    }
}

/// An update that takes something away from the plugins that use an interface.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "it changes the interface {interface}: {problem}. Within a major version an interface can only \
     get more, so this change needs a new one"
)]
pub struct BrokenInterface {
    pub interface: InterfaceId,
    pub problem: String,
}

/// Whether a plugin that brings `new` can take the place of its version that brings `old`. It may
/// leave an interface out, as when it goes on with a new major version. Only going back to an older
/// version may break one, which is for the user to say.
pub fn check_update(
    old: &[Arc<Description>],
    new: &[Arc<Description>],
) -> Result<(), BrokenInterface> {
    broken_interfaces(old, new).next().map_or(Ok(()), Err)
}

/// The interfaces that both have, and that miss something in `new`.
pub(crate) fn broken_interfaces(
    old: &[Arc<Description>],
    new: &[Arc<Description>],
) -> impl Iterator<Item = BrokenInterface> {
    new.iter().filter_map(|newer| {
        let older = old.iter().find(|it| it.interface == newer.interface)?;
        let problem = newer.check_growth_from(older).err()?;
        Some(BrokenInterface {
            interface: newer.interface.clone(),
            problem,
        })
    })
}

fn check_kept<T: PartialEq>(kind: &str, old: &Names<T>, new: &Names<T>) -> Result<(), String> {
    for kept in old.iter() {
        match new.named(&kept.name) {
            Some(found) if found.inside == kept.inside => {}
            Some(_) => return Err(format!("the {kind} `{}` has another type", kept.name)),
            None => return Err(format!("the {kind} `{}` is gone", kept.name)),
        }
    }
    Ok(())
}

/// The parser only finds a package by its exact version, and a description names the one of its
/// maker. Within a major version the host API only grows, so this one is right for it too.
fn take_this_host(package: &mut UnresolvedPackage, host: &PackageName) -> Result<(), String> {
    let count = package.foreign_deps.len();
    package.foreign_deps = mem::take(&mut package.foreign_deps)
        .into_iter()
        .map(|(mut name, items)| {
            let is_host = name.namespace == host.namespace && name.name == host.name;
            if is_host
                && let (Some(theirs), Some(ours)) = (&name.version, &host.version)
                && theirs.major == ours.major
                && theirs <= ours
            {
                name.version = Some(ours.clone());
            }
            (name, items)
        })
        .collect();
    if package.foreign_deps.len() < count {
        return Err(format!(
            "it uses two versions of {}:{}",
            host.namespace, host.name
        ));
    }
    Ok(())
}

/// The interface that the package of a WIT file is, when the module may bring it. All that a package
/// can show today is its id, so that is what the name of the interface has to begin with.
fn interface_of(package: &PackageName, module: &ModuleId) -> Result<InterfaceId, String> {
    let PackageName {
        namespace,
        name,
        version,
    } = package;
    let Some(version) = version else {
        return Err(format!(
            "`package {namespace}:{name}` needs a version, such as `@1.0.0`"
        ));
    };
    let maker = module.maker();
    let interface: InterfaceId = format!("{maker}:{name}@{}", version.major)
        .parse()
        .map_err(|err: InvalidInterfaceId| err.to_string())?;
    if *namespace != interface.in_wit().maker() {
        return Err(format!(
            "{namespace:?} is not its maker. A plugin with the id {module} can only bring interfaces \
             of {maker}, so its package is `{}:{name}`",
            interface.in_wit().maker()
        ));
    }
    if interface.is_of_the_app() {
        return Err("only the app has interfaces with the name `streamline`".to_owned());
    }
    Ok(interface)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use super::*;

    /// What a description may take at most, on a busy computer and without optimizations.
    const SOON: Duration = Duration::from_secs(5);

    const PLAYLIST: &str = "
        package com-alice:playlist@1.2.0;

        interface types {
            record song { title: string, played-by: option<string>, seconds: f64 }
        }
        interface commands {
            use streamline:host/types@1.0.0.{call-error};
            use types.{song};
            add-song: func(song: song, place: option<u32>) -> result<u32, call-error>;
            clear: func() -> result<_, call-error>;
        }
        interface state {
            use types.{song};
            record fields { songs: list<song>, is-locked: bool }
            record live-fields { position: f64 }
            variant events { song-added(song), cleared }
        }";

    /// From a package of `com.alice.jingles`.
    fn read(text: &str) -> Result<Description, String> {
        read_of("com.alice.jingles", text)
    }

    fn read_of(module: &str, text: &str) -> Result<Description, String> {
        read_with(HOST_WIT, module, text)
    }

    /// On the smallest stack that a package is ever read on. The whole app stops when that is full.
    fn read_with(host_wit: &str, module: &str, text: &str) -> Result<Description, String> {
        let module = module.parse().unwrap();
        thread::scope(|scope| {
            let read = || {
                let started = Instant::now();
                let types = &mut TypeReader::new();
                let description =
                    Description::read_with(host_wit, "interfaces/it.wit", text, &module, types);
                assert!(started.elapsed() < SOON, "{:?}", started.elapsed());
                description
            };
            thread::Builder::new()
                .stack_size(2 << 20)
                .spawn_scoped(scope, read)
                .unwrap()
                .join()
                .unwrap()
        })
    }

    /// As many of these as fit in a file, with `end` after the last one.
    fn full(start: &str, item: impl Fn(usize) -> String, end: impl Fn(usize) -> String) -> String {
        let mut text = format!("package com-alice:it@1.0.0; {start}");
        for index in 0.. {
            let next = item(index);
            if text.len() + next.len() + end(index).len() > MAX_DESCRIPTION_BYTES {
                return text + &end(index);
            }
            text += &next;
        }
        unreachable!()
    }

    #[track_caller]
    fn assert_refused(text: &str, expected: &str) {
        match read(text) {
            Ok(_) => panic!("accepted:\n{text}"),
            Err(problem) => assert!(problem.contains(expected), "{problem}"),
        }
    }

    /// One with this in `interface state`.
    fn state(types: &str) -> String {
        format!("package com-alice:it@1.0.0; interface state {{ {types} }}")
    }

    /// One with a command that has this parameter.
    fn command(types: &str, parameter: &str) -> String {
        format!(
            "package com-alice:it@1.0.0; interface commands {{ \
             use streamline:host/types@1.0.0.{{call-error}}; {types}
             go: func(it: {parameter}) -> result<_, call-error>; }}"
        )
    }

    #[test]
    fn a_description_has_commands_fields_and_events() {
        let playlist = read(PLAYLIST).unwrap();

        assert_eq!(playlist.interface().to_string(), "com.alice:playlist@1");
        let schema = playlist.schema();
        assert_eq!(schema.commands().collect::<Vec<_>>(), ["addSong", "clear"]);
        let is_live = |field: &str| schema.field_named(field).map(|field| field.live);
        assert_eq!(is_live("songs"), Some(false));
        assert_eq!(is_live("isLocked"), Some(false));
        assert_eq!(is_live("position"), Some(true));
        assert_eq!(is_live("song"), None);
        assert!(schema.has_event("songAdded") && schema.has_event("cleared"));
    }

    #[test]
    fn a_description_can_have_only_one_of_the_parts() {
        for text in [
            state("record fields { title: string }"),
            state("record live-fields { level: f32 }"),
            state("variant events { rang }"),
            command("", "string"),
        ] {
            read(&text).unwrap();
        }
        for text in [
            "package com-alice:it@1.0.0;",
            &state(""),
            &state("record field { title: string }"),
            "package com-alice:it@1.0.0; interface command { go: func(); }",
        ] {
            assert_refused(text, "interfaces/it.wit: it describes nothing");
        }
    }

    #[test]
    fn a_plugin_only_brings_interfaces_with_the_name_of_its_maker() {
        let of = |package: &str| {
            format!("package {package}; interface state {{ record fields {{ a: bool }} }}")
        };

        for (module, package, interface) in [
            ("com.alice.jingles", "com-alice:it@1.0.0", "com.alice:it@1"),
            ("acme.jingles", "acme:it@2.1.0", "acme:it@2"),
            (
                "com.7digital.my-radio.x",
                "com-7digital-my-radio:it@1.0.0",
                "com.7digital.my-radio:it@1",
            ),
        ] {
            let description = read_of(module, &of(package)).unwrap();
            assert_eq!(description.interface().to_string(), interface);
        }
        for package in [
            "streamline:deck@1.0.0",
            "streamline:it@1.0.0",
            // The package that is there already.
            "streamline:host@1.0.0",
            "com-bob:it@1.0.0",
            "com:it@1.0.0",
            "com-alice-jingles:it@1.0.0",
            "alice:it@1.0.0",
            // Names that only look like it.
            "com-a1ice:it@1.0.0",
            "comalice:it@1.0.0",
        ] {
            assert_refused(
                &of(package),
                "is not its maker. A plugin with the id com.alice.jingles",
            );
        }
        for package in [
            "com-\u{430}lice:it@1.0.0",
            "COM-ALICE:it@1.0.0",
            "com.alice:it@1.0.0",
        ] {
            assert!(read(&of(package)).is_err(), "{package}");
        }
        for (module, package) in [
            ("streamline.soundboard", "streamline:it@1.0.0"),
            ("streamline.official.x", "streamline-official:it@1.0.0"),
            ("streamline.soundboard", "streamline:host@1.0.0"),
        ] {
            let refusal = read_of(module, &of(package)).unwrap_err();
            assert!(refusal.contains("only the app"), "{refusal}");
        }
        // Its maker has no name in WIT.
        let refusal = read_of("a--b.x", &of("a-b:it@1.0.0")).unwrap_err();
        assert!(refusal.contains("is not an interface"), "{refusal}");
    }

    #[test]
    fn a_package_needs_a_major_version() {
        let of = |package: &str| {
            format!("package {package}; interface state {{ record fields {{ a: bool }} }}")
        };

        assert_refused(&of("com-alice:it"), "needs a version");
        assert_refused(&of("com-alice:it@0.3.0"), "is not an interface");
        assert_refused(&of("com-alice:it@99999999999.0.0"), "is not an interface");
        assert_refused("interface state {}", "package");
    }

    #[test]
    fn a_command_has_plain_data_and_gives_a_call_error() {
        let commands = |types: &str| {
            format!(
                "package com-alice:it@1.0.0; interface commands {{ \
                 use streamline:host/types@1.0.0.{{call-error}}; {types} }}"
            )
        };

        assert_refused(&commands("go: func();"), "`go`: it has to give a `result`");
        assert_refused(&commands("go: func() -> string;"), "`go`: it has to give");
        assert_refused(
            &commands("go: func() -> result<string, string>;"),
            "`go`: it has to give",
        );
        for not_plain in [
            "stream<u8>",
            "future<u8>",
            "own<thing>",
            "borrow<thing>",
            "list<option<thing>>",
        ] {
            assert_refused(&command("resource thing;", not_plain), "not plain data");
        }
    }

    #[test]
    fn a_refusal_says_where_it_is_on_one_line() {
        assert_refused(
            "package com-alice:it@1.0.0;\ninterface state {\n\trecord fields { a: strin }\n}",
            "interfaces/it.wit:3:21: ",
        );
        assert_refused(
            "package com-alice:it@1.0.0;\ninterface state {\n\tuse com-bob:list/types@1.0.0.{a};\n}",
            "interfaces/it.wit:3:",
        );
        for text in [
            state("record fields { a: b\u{1b}[31m }"),
            state("record fields { \u{202e}a: bool }"),
            state("/* \u{0}\r\n */ record fields { a: nothing }"),
            "\u{feff}".to_owned(),
            String::new(),
        ] {
            let problem = read(&text).unwrap_err();
            assert!(!problem.contains(char::is_control), "{problem:?}");
            assert!(!problem.contains('\u{202e}'), "{problem:?}");
        }
    }

    #[test]
    fn a_package_has_no_other_package_in_it() {
        assert_refused(
            "package com-alice:it@1.0.0;
             package com-bob:it@1.0.0 { interface state { record fields { a: bool } } }
             interface state { record fields { a: bool } }",
            "a package inside",
        );
        assert_refused(
            "package com-alice:it@1.0.0;
             package streamline:host@1.0.0 { interface types { type call-error = string; } }",
            "",
        );
    }

    #[test]
    fn names_that_look_alike_are_refused() {
        for text in [
            state("record fields { is-on: bool, ison: bool }"),
            state("record fields { is-on: bool, is-ON: bool }"),
            state("record fields { a1: bool, a-1: bool }"),
            state("variant events { on-air, onair }"),
            state("record fields { a: record-a } record record-a { b-c: bool, bc: bool }"),
        ] {
            // The parser sees some of them too.
            let problem = read(&text).unwrap_err();
            assert!(
                problem.contains("only differs in hyphens and capitals")
                    || problem.contains("conflicts with"),
                "{problem}"
            );
        }
        assert_refused(
            &state("record fields { level: f32 } record live-fields { level: f32 }"),
            "`level` is in `fields` and in `live-fields`",
        );
        for text in [
            state("record fields { a: bool, a: bool }"),
            state("record fields { a: bool } record fields { b: bool }"),
        ] {
            assert!(read(&text).is_err());
        }
        assert_refused(
            &state(&format!("record fields {{ {}: bool }}", "a".repeat(101))),
            "longer than 100 bytes",
        );
    }

    #[test]
    fn fields_are_a_record_and_events_a_variant() {
        for text in [
            state("type fields = string;"),
            state("variant fields { a }"),
            state("record events { a: bool }"),
            state("enum events { a }"),
            state("flags live-fields { a }"),
        ] {
            assert_refused(&text, "it has to be a ");
        }
        // What it is called doesn't matter.
        read(&state("record shown { a: bool } type fields = shown;")).unwrap();
    }

    /// `depth` types in each other, written out and by their names.
    fn deep(depth: usize) -> [String; 2] {
        let lists = "list<".repeat(depth) + "u8" + &">".repeat(depth);
        let names: String = (1..=depth)
            .map(|level| format!("type t{level} = list<t{}>; ", level - 1))
            .collect();
        [
            state(&format!("record fields {{ a: {lists} }}")),
            state(&format!(
                "type t0 = u8; {names} record fields {{ a: t{depth} }}"
            )),
        ]
    }

    #[test]
    fn types_that_are_too_deep_in_each_other_are_refused() {
        read(&deep(20)[0]).unwrap();
        for depth in [40, 90, 200, 3_000] {
            for text in deep(depth) {
                assert!(text.len() > MAX_DESCRIPTION_BYTES || read(&text).is_err());
            }
        }
        assert_refused(&deep(40)[0], "more than 32 deep");
        for text in [
            "record a { b: option<a> } record fields { a: a }",
            "record a { b: list<b> } record b { a: list<a> } record fields { a: a }",
            "type a = b; type b = a; record fields { a: a }",
            "record fields { fields: list<fields> }",
        ] {
            assert_refused(&state(text), "depends on itself");
        }
    }

    /// The parser calls itself for a type in a type. When its stack is full the whole app stops.
    #[test]
    fn a_file_full_of_types_in_each_other_leaves_the_stack_alone() {
        let nested = |open: &str, close: &str| {
            let space = MAX_DESCRIPTION_BYTES - 200;
            let depth = space / (open.len() + close.len());
            let ty = format!("{}u8{}", open.repeat(depth), close.repeat(depth));
            state(&format!("record fields {{ a: {ty} }}"))
        };
        let unclosed = |open: &str| {
            let depth = (MAX_DESCRIPTION_BYTES - 200) / open.len();
            state(&format!("record fields {{ a: {}", open.repeat(depth)))
        };
        let backwards: String = (1..900)
            .rev()
            .map(|level| format!("type t{level}=t{};", level - 1))
            .collect();
        let texts = [
            nested("list<", ">"),
            nested("tuple<", ">"),
            unclosed("list<"),
            unclosed("tuple<"),
            unclosed("result<"),
            full(
                "interface state { type t0=u8;",
                |level| format!("type t{}=t{level};", level + 1),
                |last| format!("record fields {{ a: t{last} }} }}"),
            ),
            state(&format!(
                "type t0=u8;{backwards} record fields {{ a: t899 }}"
            )),
        ];

        for text in texts {
            assert!(text.len() <= MAX_DESCRIPTION_BYTES, "{}", text.len());
            read(&text).unwrap_err();
        }
    }

    /// The parser calls itself for every interface that the exports of a world need, and it copies
    /// what a world has to every world that includes it.
    #[test]
    fn a_world_is_refused() {
        let chain = |index| {
            let next = index + 1;
            format!("interface i{next} {{ use i{index}.{{t{index}}}; type t{next} = u8; }}")
        };
        let imports: String = (0..500)
            .map(|index| format!("import a{index}: func();"))
            .collect();
        for text in [
            full("interface i0 { type t0 = u8; }", chain, |last| {
                format!("world w {{ export i{last}; }}")
            }),
            full(
                &format!("world v {{ {imports} }}"),
                |index| format!("world w{index} {{ include v; }}"),
                |_| String::new(),
            ),
            state("record fields { a: bool }") + " world w { }",
            "package com-alice:it@1.0.0; interface state { record fields { a: bool } } \
             world w { include a:b/c; }"
                .to_owned(),
        ] {
            assert_refused(&text, "it has a world");
        }
    }

    #[test]
    fn a_file_has_a_few_interfaces_at_most() {
        let with_helpers = |count: usize| {
            let helpers = (0..count).map(|index| format!("interface i{index} {{ }}"));
            state("record fields { a: bool }") + &helpers.collect::<String>()
        };
        let chain = |index| {
            let next = index + 1;
            format!("interface i{next} {{ use i{index}.{{t{index}}}; type t{next} = u8; }}")
        };
        let nothing = |_| String::new();

        read(&with_helpers(15)).unwrap();
        for text in [
            with_helpers(16),
            full("interface i0 { type t0 = u8; }", chain, nothing),
            full("", |index| format!("interface i{index} {{ }}"), nothing),
            // Those of others count too.
            full(
                "interface i {",
                |index| format!("use a:b/c{index}.{{t as t{index}}};"),
                |_| "}".to_owned(),
            ),
        ] {
            assert_refused(&text, "16 interfaces at most");
        }
    }

    /// The parser compares every parameter with all that were there before it.
    #[test]
    fn a_function_with_as_many_parameters_as_fit_is_read_in_time() {
        let text = full(
            "interface commands { it: func(",
            |index| format!("a{index}: u8, "),
            |_| "); }".to_owned(),
        );

        assert_refused(&text, "call-error");
    }

    /// The version in a description is the one that its maker had.
    #[test]
    fn a_description_for_an_older_host_api_of_the_same_major_version_is_fine() {
        let newer_host = HOST_WIT.replace("streamline:host@1.0.0", "streamline:host@1.2.0");
        assert_ne!(newer_host, HOST_WIT);
        let read_for = |version: &str| {
            let text = PLAYLIST.replace("types@1.0.0", &format!("types@{version}"));
            read_with(&newer_host, "com.alice.jingles", &text)
        };

        for version in ["1.0.0", "1.1.0", "1.1.9", "1.2.0"] {
            let description = read_for(version).unwrap();
            description
                .check_growth_from(&read(PLAYLIST).unwrap())
                .unwrap();
        }
        for version in ["1.2.1", "1.3.0", "2.0.0", "0.9.0"] {
            let refused = read_for(version).unwrap_err();
            assert!(
                refused.contains(&format!("streamline:host@{version}")),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_description_uses_one_version_of_the_host_api() {
        let newer_host = HOST_WIT.replace("streamline:host@1.0.0", "streamline:host@1.2.0");
        let text = PLAYLIST.replace(
            "interface state {",
            "interface more { use streamline:host/types@1.1.0.{call-error}; } interface state {",
        );

        let refused = read_with(&newer_host, "com.alice.jingles", &text).unwrap_err();

        assert!(
            refused.contains("two versions of streamline:host"),
            "{refused}"
        );
    }

    /// A few lines that stand for 30 million types.
    #[test]
    fn types_that_grow_with_every_name_are_refused() {
        let doubled: String = (1..=25)
            .map(|level| format!("type t{level} = tuple<t{0}, t{0}>; ", level - 1))
            .collect();

        assert_refused(
            &state(&format!(
                "type t0 = u8; {doubled} record fields {{ a: t25 }}"
            )),
            "more than 10000 parts",
        );
        assert_refused(
            &command(&format!("type t0 = u8; {doubled}"), "t25"),
            "more than 10000 parts",
        );
        // Those that nothing uses don't count, but have to be read too.
        read(&state(&format!(
            "type t0 = u8; {doubled} record fields {{ a: u8 }}"
        )))
        .unwrap();
    }

    /// As much as fits in a file, in each way that a list can be long.
    #[test]
    fn a_large_description_is_read_or_refused_in_time() {
        let end = |_| " } }".to_owned();
        let repeated = |start: &str, item: &str| full(start, |_| item.to_owned(), end);
        let texts = [
            full(
                "interface state { record fields {",
                |index| format!("x{index}: u8, "),
                end,
            ),
            full(
                "interface state { variant events {",
                |index| format!("c{index}, "),
                end,
            ),
            full(
                "interface state { type a0 = u8;",
                |index| format!("type a{} = u8;", index + 1),
                |last| format!("record fields {{ a: a{last} }} }}"),
            ),
            repeated("interface state { record fields { ", "/// a\n"),
            repeated("interface state { record fields { a: tuple<", "u8,"),
            repeated("interface state { record fields { ", "a"),
            repeated("interface state { record fields { ", "/*"),
            repeated("", "a:"),
            repeated("", "interface i { "),
        ];

        let accepted = texts.map(|text| read(&text).is_ok());

        assert_eq!(
            accepted,
            [true, true, true, false, false, false, false, false, false]
        );
    }

    /// Changes a good description at random, always in the same way.
    #[test]
    fn no_text_makes_it_panic() {
        const PIECES: [&str; 24] = [
            "{",
            "}",
            "<",
            ">",
            "(",
            ")",
            ";",
            ":",
            ",",
            "@1.0.0",
            "record",
            "variant",
            "list<",
            "option<",
            "use ",
            "type ",
            "func",
            "resource ",
            "include ",
            "world ",
            "package ",
            "//",
            "\u{0}",
            "\u{1f600}",
        ];
        let mut random = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = |below: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % below as u64) as usize
        };
        for _ in 0..3_000 {
            let mut text: Vec<char> = PLAYLIST.chars().collect();
            for _ in 0..=next(4) {
                let start = next(text.len());
                let end = (start + next(30)).min(text.len());
                let new: Vec<char> = match next(3) {
                    0 => Vec::new(),
                    1 => PIECES[next(PIECES.len())].chars().collect(),
                    _ => {
                        let from = next(text.len());
                        text[from..(from + next(60)).min(text.len())].to_vec()
                    }
                };
                text.splice(start..end, new);
            }
            let _ = read(&String::from_iter(text));
        }
    }

    #[test]
    fn a_value_has_to_have_the_type_of_the_field() {
        let playlist = read(PLAYLIST).unwrap();
        let song = json!({"title": "Intro", "seconds": 2.5});

        for (field, value) in [
            ("songs", json!([])),
            (
                "songs",
                json!([song, {"title": "", "playedBy": null, "seconds": 0}]),
            ),
            ("songs", Value::Null),
            ("isLocked", json!(true)),
            ("position", json!(1)),
        ] {
            assert_eq!(playlist.check_field(field, &value), Ok(()), "{value}");
        }
        for (field, value) in [
            ("songs", json!({})),
            ("songs", json!([null])),
            ("songs", json!([{"title": "Intro"}])),
            ("songs", json!([{"title": "Intro", "seconds": "2"}])),
            (
                "songs",
                json!([{"title": "Intro", "seconds": 2, "artist": "Alice"}]),
            ),
            ("isLocked", json!(0)),
            ("position", json!("1")),
        ] {
            assert!(playlist.check_field(field, &value).is_err(), "{value}");
        }
        assert_eq!(playlist.check_event("songAdded", &song), Ok(()));
        assert_eq!(playlist.check_event("cleared", &Value::Null), Ok(()));
        assert!(playlist.check_event("songAdded", &Value::Null).is_err());
        assert!(playlist.check_event("cleared", &song).is_err());
    }

    /// Each item is as large as the largest there can be, so a short text can stand for a lot.
    #[test]
    fn a_value_is_checked_in_time() {
        let fields: String = (0..3_000)
            .map(|index| format!("x{index}: option<u8>, "))
            .collect();
        let wide = read(&state(&format!(
            "record wide {{ {fields} }} record fields {{ all: list<wide>, texts: list<string> }}"
        )))
        .unwrap();
        let started = Instant::now();

        let empty_ones = Value::Array(vec![json!({}); 300_000]);
        assert_eq!(
            wide.check_field("all", &empty_ones),
            Err(PayloadError::TooLarge)
        );
        assert!(wide.check_field("all", &json!([{}, {"x2999": 5}])).is_ok());
        assert!(
            wide.check_field("texts", &json!(vec!["a"; 100_000]))
                .is_ok()
        );

        assert!(started.elapsed() < SOON, "{:?}", started.elapsed());
    }

    #[test]
    fn a_newer_description_may_only_have_more() {
        let growth = |older: &str, newer: &str| {
            read(newer)
                .unwrap()
                .check_growth_from(&read(older).unwrap())
        };
        let with = |old: &str, new: &str| {
            let changed = PLAYLIST.replace(old, new);
            assert_ne!(changed, PLAYLIST, "{old}");
            changed
        };

        for more in [
            PLAYLIST.to_owned(),
            with(
                "clear: func",
                "shuffle: func() -> result<_, call-error>; clear: func",
            ),
            with("is-locked: bool", "is-locked: bool, owner: string"),
            with("position: f64", "position: f64, level: f64"),
            with(", cleared }", ", cleared, shuffled(list<song>) }"),
            // Another name for a type, and types that nothing uses.
            PLAYLIST
                .replace("song }", "tune }")
                .replace("{song}", "{song as tune}")
                .replace("song: song", "song: tune")
                .replace("list<song>", "list<tune>")
                .replace("song-added(song)", "song-added(tune)"),
            with(
                "interface types {",
                "interface types { enum colour { red } ",
            ),
        ] {
            assert_eq!(growth(PLAYLIST, &more), Ok(()), "{more}");
        }
        for (less, problem) in [
            (
                with("clear: func() -> result<_, call-error>;", ""),
                "the command `clear` is gone",
            ),
            (
                with("place: option<u32>", "place: u32"),
                "the command `add-song` has another type",
            ),
            (
                with("place: option", "at: option"),
                "the command `add-song` has another type",
            ),
            (
                with("result<u32", "result<u64"),
                "the command `add-song` has another type",
            ),
            (
                with(", is-locked: bool", ""),
                "the field `is-locked` is gone",
            ),
            // A module of before gets a value that it doesn't expect.
            (
                with("seconds: f64", "seconds: f64, artist: option<string>"),
                "the command `add-song`",
            ),
            (
                with("live-fields", "fields-of-before"),
                "the live field `position` is gone",
            ),
            (
                with("position: f64", "position: u32"),
                "the live field `position` has another type",
            ),
            (
                with(", cleared }", ", emptied }"),
                "the event `cleared` is gone",
            ),
            (
                with(", cleared }", ", cleared(u32) }"),
                "the event `cleared` has another type",
            ),
        ] {
            let refusal = growth(PLAYLIST, &less).unwrap_err();
            assert!(refusal.starts_with(problem), "{refusal}");
        }
    }
}
