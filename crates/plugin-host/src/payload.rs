//! What goes in and out of a command. A UI writes and reads JSON, and a module gets the values
//! that the WIT types of the command ask for.
//!
//! In JSON every name is in camelCase. A record is an object, and an optional field may be left
//! out. A list, a tuple and flags are arrays, and a map is an array of pairs. An enum and a case
//! without a value are the name as a text, and a case with a value is an object with one field,
//! such as `{"failed": "no title"}`. A `result` in a value is such an object too, with `ok` or
//! `err`.

use std::fmt;

use serde_json::{Map, Value};
use wasmtime::component::types::ComponentFunc;
use wasmtime::component::{Type, Val};

/// The most that the arguments of a command may take in the memory of the module that gets them,
/// and the most that its result may take. A module has 16 MiB, and one that can't hold what it
/// gets is stopped, so without this a module could stop another one.
pub const MAX_PAYLOAD_BYTES: usize = 1 << 20;

#[derive(Debug, PartialEq)]
pub(crate) enum PayloadError {
    TooLarge,
    Wrong(Problem),
}

/// What is wrong with a value, and where it is.
#[derive(Debug, PartialEq)]
pub(crate) struct Problem {
    path: String,
    text: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}` {}", self.path, self.text)
    }
}

fn wrong(text: impl Into<String>) -> PayloadError {
    PayloadError::Wrong(Problem {
        path: String::new(),
        text: text.into(),
    })
}

impl PayloadError {
    /// The same error, seen from the value that this one is in.
    fn inside(self, name: impl fmt::Display) -> Self {
        match self {
            PayloadError::Wrong(Problem { path, text }) => PayloadError::Wrong(Problem {
                path: if path.is_empty() {
                    name.to_string()
                } else {
                    format!("{name}.{path}")
                },
                text,
            }),
            PayloadError::TooLarge => PayloadError::TooLarge,
        }
    }
}

/// `load-if-idle` as `loadIfIdle`.
pub(crate) fn camel_case(name: &str) -> String {
    let mut words = name.split('-');
    let mut camel = words.next().unwrap_or_default().to_owned();
    for word in words {
        let mut letters = word.chars();
        camel.extend(letters.next().map(|first| first.to_ascii_uppercase()));
        camel.push_str(letters.as_str());
    }
    camel
}

/// Reads the arguments of a command from an object with a field for each of them. Without
/// parameters there may also be nothing.
pub(crate) fn from_json(
    signature: &ComponentFunc,
    payload: &Value,
) -> Result<Vec<Val>, PayloadError> {
    let nothing = Value::Object(Map::new());
    let payload = if payload.is_null() { &nothing } else { payload };
    let mut memory = Memory::new();
    memory.take(signature.params().map(|(_, ty)| slot(&ty)).sum())?;
    let arguments = memory
        .record(signature.params(), payload)
        .map_err(|err| match err {
            PayloadError::Wrong(Problem { path, text }) if path.is_empty() => {
                wrong(text).inside("payload")
            }
            other => other,
        })?;
    Ok(arguments.into_iter().map(|(_, value)| value).collect())
}

pub(crate) fn to_json(value: &Val) -> Value {
    let list = |values: &[Val]| values.iter().map(to_json).collect();
    let tagged =
        |tag: &str, value: &Val| Value::Object(Map::from_iter([(camel_case(tag), to_json(value))]));
    match value {
        Val::Bool(value) => (*value).into(),
        Val::S8(value) => (*value).into(),
        Val::U8(value) => (*value).into(),
        Val::S16(value) => (*value).into(),
        Val::U16(value) => (*value).into(),
        Val::S32(value) => (*value).into(),
        Val::U32(value) => (*value).into(),
        Val::S64(value) => (*value).into(),
        Val::U64(value) => (*value).into(),
        Val::Float32(value) => (*value).into(),
        Val::Float64(value) => (*value).into(),
        Val::Char(value) => value.to_string().into(),
        Val::String(value) => value.as_str().into(),
        Val::List(values) | Val::Tuple(values) => Value::Array(list(values)),
        Val::Map(entries) => entries
            .iter()
            .map(|(key, value)| Value::Array(vec![to_json(key), to_json(value)]))
            .collect(),
        Val::Record(fields) => fields
            .iter()
            .map(|(name, value)| (camel_case(name), to_json(value)))
            .collect(),
        Val::Enum(name) | Val::Variant(name, None) => camel_case(name).into(),
        Val::Variant(name, Some(value)) => tagged(name, value),
        Val::Flags(names) => names.iter().map(|name| camel_case(name)).collect(),
        Val::Option(value) => value.as_deref().map_or(Value::Null, to_json),
        Val::Result(Ok(value)) => tagged("ok", value.as_deref().unwrap_or(&Val::Option(None))),
        Val::Result(Err(value)) => tagged("err", value.as_deref().unwrap_or(&Val::Option(None))),
        // Interfaces between modules have plain data only (ADR 0002).
        _ => Value::Null,
    }
}

/// Whether the values, which have these types, are within [`MAX_PAYLOAD_BYTES`].
pub(crate) fn check_size<'a>(
    values: impl Iterator<Item = (Type, &'a Val)>,
) -> Result<(), PayloadError> {
    let mut memory = Memory::new();
    for (ty, value) in values {
        memory.take(slot(&ty))?;
        memory.take_content(&ty, value)?;
    }
    Ok(())
}

/// What is left of the memory that a payload may take. Everything counts as at least as much as
/// it takes in a module.
struct Memory {
    left: usize,
}

impl Memory {
    fn new() -> Self {
        Memory {
            left: MAX_PAYLOAD_BYTES,
        }
    }

    fn take(&mut self, bytes: usize) -> Result<(), PayloadError> {
        self.left = self.left.checked_sub(bytes).ok_or(PayloadError::TooLarge)?;
        Ok(())
    }

    fn take_list(&mut self, length: usize, item_bytes: usize) -> Result<(), PayloadError> {
        self.take(length.saturating_mul(item_bytes))
    }

    /// Takes what a value has outside itself: texts and lists.
    fn take_content(&mut self, ty: &Type, value: &Val) -> Result<(), PayloadError> {
        let inside = match (ty, value) {
            (Type::String, Val::String(text)) => return self.take(text.len()),
            (Type::List(list), Val::List(values)) => {
                let ty = list.ty();
                self.take_list(values.len(), size(&ty))?;
                return values
                    .iter()
                    .try_for_each(|value| self.take_content(&ty, value));
            }
            (Type::Map(map), Val::Map(entries)) => {
                let (key_type, value_type) = (map.key(), map.value());
                self.take_list(entries.len(), slot(&key_type) + slot(&value_type))?;
                return entries.iter().try_for_each(|(key, value)| {
                    self.take_content(&key_type, key)?;
                    self.take_content(&value_type, value)
                });
            }
            (Type::Record(record), Val::Record(values)) => {
                return record
                    .fields()
                    .zip(values)
                    .try_for_each(|(field, (_, value))| self.take_content(&field.ty, value));
            }
            (Type::Tuple(tuple), Val::Tuple(values)) => {
                return tuple
                    .types()
                    .zip(values)
                    .try_for_each(|(ty, value)| self.take_content(&ty, value));
            }
            (Type::Variant(variant), Val::Variant(name, value)) => variant
                .cases()
                .find(|case| case.name == name)
                .and_then(|case| case.ty)
                .zip(value.as_deref()),
            (Type::Option(option), Val::Option(value)) => Some(option.ty()).zip(value.as_deref()),
            (Type::Result(result), Val::Result(Ok(value))) => result.ok().zip(value.as_deref()),
            (Type::Result(result), Val::Result(Err(value))) => result.err().zip(value.as_deref()),
            _ => None,
        };
        inside.map_or(Ok(()), |(ty, value)| self.take_content(&ty, value))
    }

    /// Takes the memory before it makes the values, so a small payload can't make many of them.
    fn read(&mut self, ty: &Type, value: &Value) -> Result<Val, PayloadError> {
        Ok(match (ty, value) {
            (Type::Bool, Value::Bool(value)) => Val::Bool(*value),
            (Type::S8, _) => Val::S8(whole_number(value)?),
            (Type::U8, _) => Val::U8(whole_number(value)?),
            (Type::S16, _) => Val::S16(whole_number(value)?),
            (Type::U16, _) => Val::U16(whole_number(value)?),
            (Type::S32, _) => Val::S32(whole_number(value)?),
            (Type::U32, _) => Val::U32(whole_number(value)?),
            (Type::S64, _) => Val::S64(whole_number(value)?),
            (Type::U64, _) => Val::U64(whole_number(value)?),
            (Type::Float32, Value::Number(value)) => {
                Val::Float32(value.as_f64().unwrap_or_default() as f32)
            }
            (Type::Float64, Value::Number(value)) => {
                Val::Float64(value.as_f64().unwrap_or_default())
            }
            (Type::Char, Value::String(text)) if text.chars().count() == 1 => {
                Val::Char(text.chars().next().unwrap_or_default())
            }
            (Type::String, Value::String(text)) => {
                self.take(text.len())?;
                Val::String(text.clone())
            }
            (Type::List(list), Value::Array(values)) => {
                let ty = list.ty();
                self.take_list(values.len(), size(&ty))?;
                Val::List(self.read_all(values.iter().map(|value| (&ty, value)))?)
            }
            (Type::Map(map), Value::Array(entries)) => {
                let types = [map.key(), map.value()];
                self.take_list(entries.len(), slot(&types[0]) + slot(&types[1]))?;
                let mut pairs = Vec::with_capacity(entries.len());
                for (index, entry) in entries.iter().enumerate() {
                    let [key, value] = &entry.as_array().map_or(&[][..], Vec::as_slice) else {
                        return Err(wrong("should be a key and a value").inside(index));
                    };
                    let key = self.read(&types[0], key).map_err(|err| err.inside(index))?;
                    let value = self
                        .read(&types[1], value)
                        .map_err(|err| err.inside(index))?;
                    pairs.push((key, value));
                }
                Val::Map(pairs)
            }
            (Type::Tuple(tuple), Value::Array(values)) if tuple.types().len() == values.len() => {
                let types: Vec<_> = tuple.types().collect();
                Val::Tuple(self.read_all(types.iter().zip(values))?)
            }
            (Type::Record(record), _) => {
                let fields = record.fields().map(|field| (field.name, field.ty));
                Val::Record(self.record(fields, value)?)
            }
            (Type::Variant(variant), _) => {
                let (name, inside) = tag(value).ok_or_else(|| wrong(expected(ty)))?;
                let case = variant
                    .cases()
                    .find(|case| camel_case(case.name) == name)
                    .ok_or_else(|| wrong(format!("has no case `{name}`")))?;
                let value = self.read_tagged(name, case.ty, inside)?;
                Val::Variant(case.name.to_owned(), value)
            }
            (Type::Result(result), _) => match tag(value) {
                Some(("ok", inside)) => {
                    Val::Result(Ok(self.read_tagged("ok", result.ok(), inside)?))
                }
                Some(("err", inside)) => {
                    Val::Result(Err(self.read_tagged("err", result.err(), inside)?))
                }
                _ => return Err(wrong(expected(ty))),
            },
            (Type::Enum(cases), Value::String(name)) => Val::Enum(known_name(cases.names(), name)?),
            (Type::Flags(flags), Value::Array(names)) => Val::Flags(
                names
                    .iter()
                    .map(|name| known_name(flags.names(), name.as_str().unwrap_or_default()))
                    .collect::<Result<_, _>>()?,
            ),
            (Type::Option(_), Value::Null) => Val::Option(None),
            (Type::Option(option), _) => {
                Val::Option(Some(Box::new(self.read(&option.ty(), value)?)))
            }
            _ => return Err(wrong(expected(ty))),
        })
    }

    fn read_all<'a>(
        &mut self,
        values: impl Iterator<Item = (&'a Type, &'a Value)>,
    ) -> Result<Vec<Val>, PayloadError> {
        values
            .enumerate()
            .map(|(index, (ty, value))| self.read(ty, value).map_err(|err| err.inside(index)))
            .collect()
    }

    fn record<'a>(
        &mut self,
        fields: impl Iterator<Item = (&'a str, Type)>,
        value: &Value,
    ) -> Result<Vec<(String, Val)>, PayloadError> {
        let Value::Object(given) = value else {
            return Err(wrong("should be an object"));
        };
        let mut names = Vec::new();
        let mut values = Vec::new();
        for (field, ty) in fields {
            let name = camel_case(field);
            let value = match given.get(&name) {
                Some(value) => self.read(&ty, value).map_err(|err| err.inside(&name))?,
                None if matches!(ty, Type::Option(_)) => Val::Option(None),
                None => return Err(wrong("is missing").inside(name)),
            };
            values.push((field.to_owned(), value));
            names.push(name);
        }
        match given.keys().find(|name| !names.contains(name)) {
            Some(unknown) => Err(wrong("is not a field that this command knows").inside(unknown)),
            None => Ok(values),
        }
    }

    /// The value of a case. Without a type there must not be one.
    fn read_tagged(
        &mut self,
        name: &str,
        ty: Option<Type>,
        value: Option<&Value>,
    ) -> Result<Option<Box<Val>>, PayloadError> {
        match (ty, value) {
            (Some(ty), Some(value)) => {
                let value = self.read(&ty, value).map_err(|err| err.inside(name))?;
                Ok(Some(Box::new(value)))
            }
            (None, None | Some(Value::Null)) => Ok(None),
            (Some(_), None) => Err(wrong("needs a value").inside(name)),
            (None, Some(_)) => Err(wrong("has no value").inside(name)),
        }
    }
}

/// The bytes of a value itself in the memory of a module, without the texts and lists in it.
fn size(ty: &Type) -> usize {
    let case = |ty: Option<Type>| ty.map_or(0, |ty| slot(&ty));
    match ty {
        Type::Bool | Type::S8 | Type::U8 => 1,
        Type::S16 | Type::U16 => 2,
        Type::S32 | Type::U32 | Type::Float32 | Type::Char => 4,
        Type::Record(record) => record.fields().map(|field| slot(&field.ty)).sum(),
        Type::Tuple(tuple) => tuple.types().map(|ty| slot(&ty)).sum(),
        Type::Variant(variant) => 8 + variant.cases().map(|item| case(item.ty)).max().unwrap_or(0),
        Type::Option(option) => 8 + slot(&option.ty()),
        Type::Result(result) => 8 + case(result.ok()).max(case(result.err())),
        Type::Flags(flags) => flags.names().len().div_ceil(32) * 4,
        // A text, a list and a map are a place and a length.
        _ => 8,
    }
}

/// The bytes of a value next to others. No type needs more than 8 bytes to start at.
fn slot(ty: &Type) -> usize {
    size(ty).next_multiple_of(8)
}

fn whole_number<T: TryFrom<i128>>(value: &Value) -> Result<T, PayloadError> {
    let number = value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from));
    number
        .and_then(|number| T::try_from(number).ok())
        .ok_or_else(|| wrong("should be a whole number in the range that the command takes"))
}

/// The name in WIT of the one that is written like this in JSON.
fn known_name<'a>(
    names: impl Iterator<Item = &'a str>,
    given: &str,
) -> Result<String, PayloadError> {
    names
        .into_iter()
        .find(|name| camel_case(name) == given)
        .map(str::to_owned)
        .ok_or_else(|| wrong(format!("doesn't know `{given}`")))
}

/// The name of a case, with its value when it has one.
fn tag(value: &Value) -> Option<(&str, Option<&Value>)> {
    match value {
        Value::String(name) => Some((name, None)),
        Value::Object(fields) if fields.len() == 1 => {
            let (name, value) = fields.iter().next()?;
            Some((name, Some(value)))
        }
        _ => None,
    }
}

fn expected(ty: &Type) -> &'static str {
    match ty {
        Type::Bool => "should be true or false",
        Type::Float32 | Type::Float64 => "should be a number",
        Type::Char => "should be one character",
        Type::String => "should be a text",
        Type::List(_) | Type::Map(_) | Type::Flags(_) => "should be a list",
        Type::Tuple(_) => "should be a list of as many values as the command asks for",
        Type::Enum(_) => "should be the name of a case",
        Type::Variant(_) | Type::Result(_) => {
            "should be the name of a case, or an object with only that name"
        }
        _ => "can't be sent",
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wasmtime::Engine;
    use wasmtime::component::Component;
    use wasmtime::component::types::ComponentItem;

    use super::*;

    /// A command with these parameters, each with a type in WAT. The ones that need a name are
    /// `$note`, `$shape`, `$colour` and `$rights`.
    fn command(parameters: &[(&str, &str)]) -> ComponentFunc {
        let parameters: String = parameters
            .iter()
            .map(|(name, ty)| format!("(param \"{name}\" {ty})"))
            .collect();
        let wasm = wat::parse_str(format!(
            r#"(component (import "i" (instance
                (type $note' (record (field "note-id" u8) (field "pinned-by" (option string))))
                (export "note" (type $note (eq $note')))
                (type $shape' (variant (case "no-shape") (case "round-one" u8)))
                (export "shape" (type $shape (eq $shape')))
                (type $colour' (enum "light-blue" "red"))
                (export "colour" (type $colour (eq $colour')))
                (type $rights' (flags "may-read" "may-write"))
                (export "rights" (type $rights (eq $rights')))
                (export "f" (func {parameters})))))"#
        ))
        .unwrap();
        let engine = Engine::default();
        let component = Component::from_binary(&engine, &wasm).unwrap();
        let component_type = component.component_type();
        let instance = component_type.imports(&engine).next().unwrap().1;
        let ComponentItem::ComponentInstance(instance) = instance.ty else {
            panic!("it is an instance");
        };
        let function = instance.get_export(&engine, "f").unwrap();
        let ComponentItem::ComponentFunc(function) = function.ty else {
            panic!("it is a function");
        };
        function
    }

    fn read(ty: &str, value: Value) -> Result<Val, PayloadError> {
        let mut arguments = from_json(&command(&[("it", ty)]), &json!({"it": value}))?;
        Ok(arguments.remove(0))
    }

    fn problem(ty: &str, value: Value) -> String {
        match read(ty, value) {
            Err(PayloadError::Wrong(problem)) => problem.to_string(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn names_are_in_camel_case_in_json() {
        for (wit, json) in [
            ("load", "load"),
            ("load-if-idle", "loadIfIdle"),
            ("set-eq3-band", "setEq3Band"),
            ("load-URL", "loadURL"),
        ] {
            assert_eq!(camel_case(wit), json);
        }
    }

    #[test]
    fn a_value_goes_in_and_comes_out_the_same() {
        for (ty, value) in [
            ("bool", json!(true)),
            ("s8", json!(-128)),
            ("u8", json!(255)),
            ("s16", json!(-32768)),
            ("u16", json!(65535)),
            ("s32", json!(-2_147_483_648_i64)),
            ("u32", json!(4_294_967_295_u32)),
            ("s64", json!(i64::MIN)),
            ("u64", json!(u64::MAX)),
            ("float32", json!(0.5)),
            ("float64", json!(0.1)),
            ("char", json!("é")),
            ("string", json!("Hé")),
            ("(list u8)", json!([1, 2])),
            ("(tuple u8 string)", json!([1, "a"])),
            ("(map string u8)", json!([["a", 1], ["b", 2]])),
            ("(option u8)", json!(null)),
            ("(option u8)", json!(1)),
            ("(result u8 (error string))", json!({"ok": 1})),
            ("(result u8 (error string))", json!({"err": "a"})),
            ("(result)", json!({"ok": null})),
            ("$note", json!({"noteId": 1, "pinnedBy": "Bob"})),
            ("$note", json!({"noteId": 1, "pinnedBy": null})),
            ("$shape", json!("noShape")),
            ("$shape", json!({"roundOne": 1})),
            ("$colour", json!("lightBlue")),
            ("$rights", json!(["mayRead", "mayWrite"])),
        ] {
            let read = read(ty, value.clone()).unwrap_or_else(|err| panic!("{ty}: {err:?}"));

            assert_eq!(to_json(&read), value, "{ty}");
        }
    }

    #[test]
    fn a_number_that_json_cant_write_is_null() {
        assert_eq!(to_json(&Val::Float64(f64::NAN)), Value::Null);
        assert_eq!(to_json(&Val::Float32(f32::INFINITY)), Value::Null);
    }

    #[test]
    fn a_value_that_doesnt_fit_says_where_and_why() {
        for (ty, value, text) in [
            ("bool", json!(1), "`it` should be true or false"),
            ("char", json!("ab"), "`it` should be one character"),
            ("float64", json!("1"), "`it` should be a number"),
            ("string", json!(null), "`it` should be a text"),
            ("(list string)", json!("a"), "`it` should be a list"),
            ("(list string)", json!(["a", 1]), "`it.1` should be a text"),
            (
                "(map string string)",
                json!([["a", 1]]),
                "`it.0` should be a text",
            ),
            (
                "(map string u8)",
                json!([["a"]]),
                "`it.0` should be a key and a value",
            ),
            ("$note", json!([]), "`it` should be an object"),
            ("$note", json!({}), "`it.noteId` is missing"),
            (
                "$note",
                json!({"noteId": 1, "pinnedBy": 1}),
                "`it.pinnedBy` should be a text",
            ),
            (
                "$colour",
                json!("light-blue"),
                "`it` doesn't know `light-blue`",
            ),
            ("$rights", json!(["mayRun"]), "`it` doesn't know `mayRun`"),
            ("$shape", json!("roundOne"), "`it.roundOne` needs a value"),
            ("$shape", json!({"noShape": 1}), "`it.noShape` has no value"),
            ("$shape", json!("square"), "`it` has no case `square`"),
        ] {
            assert_eq!(problem(ty, value), text);
        }
        for (ty, value) in [
            ("u8", json!(256)),
            ("u8", json!(-1)),
            ("s8", json!(128)),
            ("u64", json!(-1)),
            ("s64", json!(u64::MAX)),
            ("u32", json!(1.5)),
            ("u32", json!("1")),
        ] {
            assert!(problem(ty, value).contains("whole number"), "{ty}");
        }
        for value in [json!([1]), json!([1, "a", 2]), json!("a")] {
            assert!(problem("(tuple u8 string)", value).contains("as many values"));
        }
        for value in [json!(1), json!({}), json!({"ok": 1, "err": "a"})] {
            assert!(problem("(result u8 (error string))", value).contains("the name of a case"));
        }
    }

    /// The two ways to count have to agree, whether a value is read from JSON or comes from a
    /// module.
    #[test]
    fn what_a_payload_takes_is_counted_as_it_is_in_the_memory_of_a_module() {
        for (ty, value, bytes) in [
            ("string", json!("a"), 1),
            ("(list u8)", json!([1]), 1),
            ("(list u64)", json!([1]), 8),
            ("(list string)", json!(["a"]), 9),
            ("(list (list u8))", json!([[1, 2]]), 10),
            // The place of a number, a text and what says whether there is one.
            ("(list $note)", json!([{"noteId": 1}]), 24),
            ("(list (option $note))", json!([null]), 32),
            ("(list $shape)", json!(["noShape"]), 16),
            ("(list (tuple u8 u8))", json!([[1, 2]]), 16),
            ("(map u8 string)", json!([[1, "a"]]), 17),
        ] {
            let of_length = |length: usize| match &value {
                Value::Array(values) => vec![values[0].clone(); length].into(),
                _ => Value::from("a".repeat(length)),
            };
            let types = || {
                command(&[("it", ty)])
                    .params()
                    .map(|(_, ty)| ty)
                    .collect::<Vec<_>>()
            };
            // The text or the list itself takes 8 bytes.
            let most = (MAX_PAYLOAD_BYTES - 8) / bytes;

            let fits = read(ty, of_length(most)).unwrap_or_else(|err| panic!("{ty}: {err:?}"));
            assert_eq!(check_size(types().into_iter().zip([&fits])), Ok(()), "{ty}");
            assert_eq!(
                read(ty, of_length(most + 1)),
                Err(PayloadError::TooLarge),
                "{ty}"
            );
        }
    }
}
