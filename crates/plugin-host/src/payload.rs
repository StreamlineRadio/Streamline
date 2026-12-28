//! What goes in and out of a command. A UI writes and reads JSON, and a module gets the values
//! that the WIT types of the command ask for.
//!
//! In JSON every name is in camelCase. A record is an object, and an optional field may be left
//! out. A list, a tuple and flags are arrays, and a map is an array of pairs. An enum and a case
//! without a value are the name as a text, and a case with a value is an object with one field,
//! such as `{"failed": "no title"}`. A `result` in a value is such an object too, with `ok` or
//! `err`.
//!
//! The types come from modules, and nothing interrupts the host while it checks a value. So it
//! prepares the types once, when the module loads, and refuses those that are too large.

mod wit;

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::{Map, Value, json};
use wasmtime::component::types::ComponentFunc;
use wasmtime::component::{Type, Val};

/// The most that the arguments of a command may take in the memory of the module that gets them,
/// and the most that its result may take. A module has 128 MiB, and one that can't hold what it
/// gets is stopped, so without this a module could stop another one.
pub const MAX_PAYLOAD_BYTES: usize = 1 << 20;

/// The most parts that the types of all commands of a module may have together: every type, field
/// and case is one. The same goes for all commands that it sends.
const MAX_TYPE_PARTS: usize = 10_000;

/// The most bytes in the name of a field or a case. Every value that has it comes with a copy.
const MAX_NAME_BYTES: usize = 100;

/// ADR 0002: what belongs to one module can't go to another.
const NOT_PLAIN: &str = "it has a type that is not plain data";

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

/// The types of a command. Two are equal when they have the same types and the same names in them,
/// in the same order. What the types themselves are called doesn't count.
#[derive(Debug, PartialEq)]
pub(crate) struct Signature {
    parameters: Names<Shape>,
    result: Option<Shape>,
}

impl Signature {
    /// Reads the arguments of the command from an object with a field for each of them. Without
    /// parameters there may also be nothing.
    pub(crate) fn read(&self, payload: &Value) -> Result<Vec<Val>, PayloadError> {
        let nothing = Value::Object(Map::new());
        let payload = if payload.is_null() { &nothing } else { payload };
        let mut memory = Memory::new();
        memory.take(self.parameter_bytes())?;
        let arguments = memory
            .record(&self.parameters, payload)
            .map_err(|err| match err {
                PayloadError::Wrong(Problem { path, text }) if path.is_empty() => {
                    wrong(text).inside("payload")
                }
                other => other,
            })?;
        Ok(arguments.into_iter().map(|(_, value)| value).collect())
    }

    /// Whether the command takes these arguments, and they are within [`MAX_PAYLOAD_BYTES`].
    pub(crate) fn check_arguments(&self, arguments: &[Val]) -> Result<(), PayloadError> {
        if arguments.len() != self.parameters.all.len() {
            return Err(wrong("should have an argument for each parameter"));
        }
        let mut memory = Memory::new();
        memory.take(self.parameter_bytes())?;
        self.parameters
            .all
            .iter()
            .zip(arguments)
            .try_for_each(|(parameter, argument)| memory.check(&parameter.inside, argument))
    }

    /// The same for the result.
    pub(crate) fn check_result(&self, result: &Val) -> Result<(), PayloadError> {
        let Some(shape) = &self.result else {
            return Err(wrong("should be nothing"));
        };
        let mut memory = Memory::new();
        memory.take(shape.slot())?;
        memory.check(shape, result)
    }

    /// The arguments of a function of a `client` as an object, like `read` takes them, without the
    /// instance that comes first. Fields without a value are left out: the app may be older than the
    /// module, and refuses a field that it doesn't know.
    pub(crate) fn arguments_for_the_app(&self, arguments: &[Val]) -> Value {
        let named = self.parameters.all.iter().zip(arguments).skip(1);
        named
            .map(|(parameter, argument)| {
                let argument = as_json(argument, AbsentField::LeftOut);
                (parameter.json_name.clone(), argument)
            })
            .collect()
    }

    /// The result of a command that the app did with this value. The app may be newer than the
    /// module, so an object can have fields that the module doesn't know. It doesn't get those.
    pub(crate) fn read_result_of_the_app(&self, value: &Value) -> Result<Val, PayloadError> {
        let Some(shape) = &self.result else {
            return Err(wrong("should be nothing"));
        };
        let mut memory = Memory {
            skips_unknown_fields: true,
            ..Memory::new()
        };
        memory.take(shape.slot())?;
        memory.read(shape, &json!({"ok": value}))
    }

    /// Whether an instance is the first parameter, as it is in a `client`.
    pub(crate) fn has_target(&self) -> bool {
        let first = self.parameters.all.first();
        first.is_some_and(|parameter| matches!(parameter.inside.kind, Kind::String))
    }

    fn parameter_bytes(&self) -> usize {
        self.parameters.all.iter().map(|it| it.inside.slot()).sum()
    }
}

/// A type, prepared for all the values that it will be asked about.
#[derive(Debug, PartialEq)]
pub(crate) struct Shape {
    kind: Kind,
    /// The bytes of a value itself in the memory of a module, without the texts and lists in it.
    size: usize,
}

#[derive(Debug, PartialEq)]
enum Kind {
    Bool,
    S8,
    U8,
    S16,
    U16,
    S32,
    U32,
    S64,
    U64,
    Float32,
    Float64,
    Char,
    String,
    List(Box<Shape>),
    Map(Box<[Shape; 2]>),
    Record(Names<Shape>),
    Tuple(Vec<Shape>),
    Variant(Names<Option<Shape>>),
    Enum(Names<()>),
    Option(Box<Shape>),
    /// The value of `ok` and that of `err`.
    Result(Box<[Option<Shape>; 2]>),
    Flags(Names<()>),
}

impl Shape {
    fn new(kind: Kind) -> Self {
        let size = match &kind {
            Kind::Bool | Kind::S8 | Kind::U8 => 1,
            Kind::S16 | Kind::U16 => 2,
            Kind::S32 | Kind::U32 | Kind::Float32 | Kind::Char => 4,
            Kind::Record(fields) => fields.all.iter().map(|field| field.inside.slot()).sum(),
            Kind::Tuple(shapes) => shapes.iter().map(Shape::slot).sum(),
            Kind::Variant(cases) => 8 + largest(cases.all.iter().map(|case| &case.inside)),
            Kind::Option(inside) => 8 + inside.slot(),
            Kind::Result(cases) => 8 + largest(cases.iter()),
            Kind::Flags(_) => 4,
            // A text, a list and a map are a place and a length.
            _ => 8,
        };
        Shape { kind, size }
    }

    /// Whether the value is one of this type, within [`MAX_PAYLOAD_BYTES`].
    pub(crate) fn check_json(&self, value: &Value) -> Result<(), PayloadError> {
        let mut memory = Memory::new();
        memory.take(self.slot())?;
        memory.read(self, value).map(drop)
    }

    /// The same for the value of a case, which is null for one without a type.
    pub(crate) fn check_case_in_json(
        shape: &Option<Shape>,
        value: &Value,
    ) -> Result<(), PayloadError> {
        match shape {
            Some(shape) => shape.check_json(value),
            None if value.is_null() => Ok(()),
            None => Err(wrong("has no value")),
        }
    }

    /// The bytes of a value next to others. No type needs more than 8 bytes to start at.
    fn slot(&self) -> usize {
        self.size.next_multiple_of(8)
    }
}

fn largest<'a>(cases: impl Iterator<Item = &'a Option<Shape>>) -> usize {
    cases.flatten().map(Shape::slot).max().unwrap_or(0)
}

/// Fields, cases or flags, which a value has by their name.
#[derive(Debug, PartialEq)]
pub(crate) struct Names<T> {
    all: Vec<Named<T>>,
    /// The places in `all`, by the name in WIT and by that in JSON.
    by_name: HashMap<String, usize>,
    by_json_name: HashMap<String, usize>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Named<T> {
    pub(crate) name: String,
    pub(crate) json_name: String,
    pub(crate) inside: T,
}

impl<T> Default for Names<T> {
    fn default() -> Self {
        Names {
            all: Vec::new(),
            by_name: HashMap::new(),
            by_json_name: HashMap::new(),
        }
    }
}

impl<T> Names<T> {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Named<T>> {
        self.all.iter()
    }

    pub(crate) fn named(&self, name: &str) -> Option<&Named<T>> {
        self.by_name.get(name).map(|place| &self.all[*place])
    }

    pub(crate) fn json_named(&self, json_name: &str) -> Option<&Named<T>> {
        self.by_json_name
            .get(json_name)
            .map(|place| &self.all[*place])
    }
}

/// Prepares the types of the commands of a module, as long as they are within
/// [`MAX_TYPE_PARTS`]. The error says why a module can't have a type.
pub(crate) struct TypeReader {
    parts_left: usize,
}

impl TypeReader {
    pub(crate) fn new() -> Self {
        TypeReader {
            parts_left: MAX_TYPE_PARTS,
        }
    }

    pub(crate) fn signature(&mut self, function: &ComponentFunc) -> Result<Signature, String> {
        Ok(Signature {
            parameters: self.names(function.params(), Self::shape)?,
            result: self.optional(function.results().next())?,
        })
    }

    fn shape(&mut self, ty: Type) -> Result<Shape, String> {
        self.take_part()?;
        Ok(Shape::new(match ty {
            Type::Bool => Kind::Bool,
            Type::S8 => Kind::S8,
            Type::U8 => Kind::U8,
            Type::S16 => Kind::S16,
            Type::U16 => Kind::U16,
            Type::S32 => Kind::S32,
            Type::U32 => Kind::U32,
            Type::S64 => Kind::S64,
            Type::U64 => Kind::U64,
            Type::Float32 => Kind::Float32,
            Type::Float64 => Kind::Float64,
            Type::Char => Kind::Char,
            Type::String => Kind::String,
            Type::List(list) => Kind::List(Box::new(self.shape(list.ty())?)),
            Type::Map(map) => {
                Kind::Map(Box::new([self.shape(map.key())?, self.shape(map.value())?]))
            }
            Type::Record(record) => {
                let fields = record.fields().map(|field| (field.name, field.ty));
                Kind::Record(self.names(fields, Self::shape)?)
            }
            Type::Tuple(tuple) => Kind::Tuple(
                tuple
                    .types()
                    .map(|ty| self.shape(ty))
                    .collect::<Result<_, _>>()?,
            ),
            Type::Variant(variant) => {
                let cases = variant.cases().map(|case| (case.name, case.ty));
                Kind::Variant(self.names(cases, Self::optional)?)
            }
            Type::Enum(cases) => {
                Kind::Enum(self.names(cases.names().map(|name| (name, ())), |_, ()| Ok(()))?)
            }
            Type::Option(option) => Kind::Option(Box::new(self.shape(option.ty())?)),
            Type::Result(result) => Kind::Result(Box::new([
                self.optional(result.ok())?,
                self.optional(result.err())?,
            ])),
            Type::Flags(flags) => {
                Kind::Flags(self.names(flags.names().map(|name| (name, ())), |_, ()| Ok(()))?)
            }
            _ => return Err(NOT_PLAIN.to_owned()),
        }))
    }

    fn optional(&mut self, ty: Option<Type>) -> Result<Option<Shape>, String> {
        ty.map(|ty| self.shape(ty)).transpose()
    }

    /// Names that are all different, with what is inside each of them.
    pub(crate) fn names<'a, T, U>(
        &mut self,
        items: impl Iterator<Item = (&'a str, T)>,
        read: impl Fn(&mut Self, T) -> Result<U, String>,
    ) -> Result<Names<U>, String> {
        let mut names = Names::default();
        let mut taken = HashSet::new();
        for (name, inside) in items {
            self.take_part()?;
            if name.len() > MAX_NAME_BYTES {
                return Err(format!(
                    "a name in its types is longer than {MAX_NAME_BYTES} bytes"
                ));
            }
            // A component can't have both `is-on` and `ison`, and in JSON `a1` and `a-1` are the same.
            if !taken.insert(name.replace('-', "").to_ascii_lowercase()) {
                return Err(format!(
                    "`{name}` is there twice, or only differs in hyphens and capitals from another \
                     name"
                ));
            }
            let item = Named {
                name: name.to_owned(),
                json_name: camel_case(name),
                inside: read(self, inside)?,
            };
            names.by_name.insert(item.name.clone(), names.all.len());
            names
                .by_json_name
                .insert(item.json_name.clone(), names.all.len());
            names.all.push(item);
        }
        Ok(names)
    }

    fn take_part(&mut self) -> Result<(), String> {
        self.parts_left = self
            .parts_left
            .checked_sub(1)
            .ok_or_else(|| format!("its types have more than {MAX_TYPE_PARTS} parts"))?;
        Ok(())
    }
}

/// What an object has of an optional field without a value.
#[derive(Clone, Copy, PartialEq)]
enum AbsentField {
    Null,
    LeftOut,
}

pub(crate) fn to_json(value: &Val) -> Value {
    as_json(value, AbsentField::Null)
}

fn as_json(value: &Val, absent: AbsentField) -> Value {
    let to_json = |value: &Val| as_json(value, absent);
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
            .filter(|(_, value)| absent == AbsentField::Null || *value != Val::Option(None))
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

/// What is left of the memory that a payload may take. Everything counts as at least as much as
/// it takes in a module.
struct Memory {
    left: usize,
    /// Whether an object may have fields that its type doesn't have.
    skips_unknown_fields: bool,
}

impl Memory {
    fn new() -> Self {
        Memory {
            left: MAX_PAYLOAD_BYTES,
            skips_unknown_fields: false,
        }
    }

    fn take(&mut self, bytes: usize) -> Result<(), PayloadError> {
        self.left = self.left.checked_sub(bytes).ok_or(PayloadError::TooLarge)?;
        Ok(())
    }

    fn take_list(&mut self, length: usize, item_bytes: usize) -> Result<(), PayloadError> {
        self.take(length.saturating_mul(item_bytes))
    }

    /// Checks that a value has the type, and takes what it has outside itself: texts and lists.
    fn check(&mut self, shape: &Shape, value: &Val) -> Result<(), PayloadError> {
        match (&shape.kind, value) {
            (Kind::Bool, Val::Bool(_))
            | (Kind::S8, Val::S8(_))
            | (Kind::U8, Val::U8(_))
            | (Kind::S16, Val::S16(_))
            | (Kind::U16, Val::U16(_))
            | (Kind::S32, Val::S32(_))
            | (Kind::U32, Val::U32(_))
            | (Kind::S64, Val::S64(_))
            | (Kind::U64, Val::U64(_))
            | (Kind::Float32, Val::Float32(_))
            | (Kind::Float64, Val::Float64(_))
            | (Kind::Char, Val::Char(_))
            | (Kind::Option(_), Val::Option(None)) => Ok(()),
            (Kind::String, Val::String(text)) => self.take(text.len()),
            (Kind::List(item), Val::List(values)) => {
                self.take_list(values.len(), item.size)?;
                values.iter().try_for_each(|value| self.check(item, value))
            }
            (Kind::Map(entry), Val::Map(entries)) => {
                let [key_shape, value_shape] = &**entry;
                self.take_list(entries.len(), key_shape.slot() + value_shape.slot())?;
                entries.iter().try_for_each(|(key, value)| {
                    self.check(key_shape, key)?;
                    self.check(value_shape, value)
                })
            }
            (Kind::Record(fields), Val::Record(values)) if fields.all.len() == values.len() => {
                let mut fields = fields.all.iter().zip(values);
                fields.try_for_each(|(field, (name, value))| {
                    if *name != field.name {
                        return Err(wrong(expected(&shape.kind)));
                    }
                    self.check(&field.inside, value)
                })
            }
            (Kind::Tuple(shapes), Val::Tuple(values)) if shapes.len() == values.len() => shapes
                .iter()
                .zip(values)
                .try_for_each(|(shape, value)| self.check(shape, value)),
            (Kind::Variant(cases), Val::Variant(name, value)) => match cases.named(name) {
                Some(case) => self.check_case(&case.inside, value.as_deref()),
                None => Err(wrong(expected(&shape.kind))),
            },
            (Kind::Enum(names), Val::Enum(name)) if names.named(name).is_some() => Ok(()),
            (Kind::Flags(names), Val::Flags(set))
                if set.iter().all(|name| names.named(name).is_some()) =>
            {
                Ok(())
            }
            (Kind::Option(inside), Val::Option(Some(value))) => self.check(inside, value),
            (Kind::Result(cases), Val::Result(Ok(value))) => {
                self.check_case(&cases[0], value.as_deref())
            }
            (Kind::Result(cases), Val::Result(Err(value))) => {
                self.check_case(&cases[1], value.as_deref())
            }
            (kind, _) => Err(wrong(expected(kind))),
        }
    }

    /// A case with a type has to have a value, and one without must not.
    fn check_case(
        &mut self,
        shape: &Option<Shape>,
        value: Option<&Val>,
    ) -> Result<(), PayloadError> {
        match (shape, value) {
            (Some(shape), Some(value)) => self.check(shape, value),
            (None, None) => Ok(()),
            _ => Err(wrong("should have a value only when the case has one")),
        }
    }

    /// Takes the memory before it makes the values, so a small payload can't make many of them.
    fn read(&mut self, shape: &Shape, value: &Value) -> Result<Val, PayloadError> {
        Ok(match (&shape.kind, value) {
            (Kind::Bool, Value::Bool(value)) => Val::Bool(*value),
            (Kind::S8, _) => Val::S8(whole_number(value)?),
            (Kind::U8, _) => Val::U8(whole_number(value)?),
            (Kind::S16, _) => Val::S16(whole_number(value)?),
            (Kind::U16, _) => Val::U16(whole_number(value)?),
            (Kind::S32, _) => Val::S32(whole_number(value)?),
            (Kind::U32, _) => Val::U32(whole_number(value)?),
            (Kind::S64, _) => Val::S64(whole_number(value)?),
            (Kind::U64, _) => Val::U64(whole_number(value)?),
            (Kind::Float32, Value::Number(value)) => {
                let number = value.as_f64().unwrap_or_default() as f32;
                if number.is_infinite() {
                    return Err(wrong(
                        "should be a number in the range that the command takes",
                    ));
                }
                Val::Float32(number)
            }
            (Kind::Float64, Value::Number(value)) => {
                Val::Float64(value.as_f64().unwrap_or_default())
            }
            (Kind::Char, Value::String(text)) => {
                let mut characters = text.chars();
                match (characters.next(), characters.next()) {
                    (Some(character), None) => Val::Char(character),
                    _ => return Err(wrong(expected(&shape.kind))),
                }
            }
            (Kind::String, Value::String(text)) => {
                self.take(text.len())?;
                Val::String(text.clone())
            }
            (Kind::List(item), Value::Array(values)) => {
                self.take_list(values.len(), item.size)?;
                Val::List(self.read_all(values.iter().map(|value| (&**item, value)))?)
            }
            (Kind::Map(entry), Value::Array(entries)) => {
                let [key_shape, value_shape] = &**entry;
                self.take_list(entries.len(), key_shape.slot() + value_shape.slot())?;
                let mut pairs = Vec::with_capacity(entries.len());
                for (index, entry) in entries.iter().enumerate() {
                    let [key, value] = &entry.as_array().map_or(&[][..], Vec::as_slice) else {
                        return Err(wrong("should be a key and a value").inside(index));
                    };
                    let key = self.read(key_shape, key).map_err(|err| err.inside(index))?;
                    let value = self
                        .read(value_shape, value)
                        .map_err(|err| err.inside(index))?;
                    pairs.push((key, value));
                }
                Val::Map(pairs)
            }
            (Kind::Tuple(shapes), Value::Array(values)) if shapes.len() == values.len() => {
                Val::Tuple(self.read_all(shapes.iter().zip(values))?)
            }
            (Kind::Record(fields), _) => Val::Record(self.record(fields, value)?),
            (Kind::Variant(cases), _) => {
                let (name, inside) = tag(value).ok_or_else(|| wrong(expected(&shape.kind)))?;
                let case = cases
                    .json_named(name)
                    .ok_or_else(|| wrong(format!("has no case `{name}`")))?;
                let value = self.read_case(name, &case.inside, inside)?;
                Val::Variant(case.name.clone(), value)
            }
            (Kind::Result(cases), _) => match tag(value) {
                Some(("ok", inside)) => Val::Result(Ok(self.read_case("ok", &cases[0], inside)?)),
                Some(("err", inside)) => {
                    Val::Result(Err(self.read_case("err", &cases[1], inside)?))
                }
                _ => return Err(wrong(expected(&shape.kind))),
            },
            (Kind::Enum(names), Value::String(name)) => Val::Enum(known_name(names, name)?),
            (Kind::Flags(names), Value::Array(set)) => Val::Flags(
                set.iter()
                    .map(|name| known_name(names, name.as_str().unwrap_or_default()))
                    .collect::<Result<_, _>>()?,
            ),
            (Kind::Option(_), Value::Null) => Val::Option(None),
            (Kind::Option(inside), _) => Val::Option(Some(Box::new(self.read(inside, value)?))),
            (kind, _) => return Err(wrong(expected(kind))),
        })
    }

    fn read_all<'a>(
        &mut self,
        values: impl Iterator<Item = (&'a Shape, &'a Value)>,
    ) -> Result<Vec<Val>, PayloadError> {
        values
            .enumerate()
            .map(|(index, (shape, value))| self.read(shape, value).map_err(|err| err.inside(index)))
            .collect()
    }

    fn record(
        &mut self,
        fields: &Names<Shape>,
        value: &Value,
    ) -> Result<Vec<(String, Val)>, PayloadError> {
        let Value::Object(given) = value else {
            return Err(wrong("should be an object"));
        };
        let mut values = Vec::with_capacity(fields.all.len());
        for field in &fields.all {
            let name = &field.json_name;
            let value = match given.get(name) {
                Some(value) => self
                    .read(&field.inside, value)
                    .map_err(|err| err.inside(name))?,
                None if matches!(field.inside.kind, Kind::Option(_)) => Val::Option(None),
                None => return Err(wrong("is missing").inside(name)),
            };
            values.push((field.name.clone(), value));
        }
        if self.skips_unknown_fields {
            return Ok(values);
        }
        match given.keys().find(|name| fields.json_named(name).is_none()) {
            Some(unknown) => Err(wrong("is not a field that this command knows").inside(unknown)),
            None => Ok(values),
        }
    }

    /// The value of a case. Without a type there must not be one.
    fn read_case(
        &mut self,
        name: &str,
        shape: &Option<Shape>,
        value: Option<&Value>,
    ) -> Result<Option<Box<Val>>, PayloadError> {
        match (shape, value) {
            (Some(shape), Some(value)) => {
                let value = self.read(shape, value).map_err(|err| err.inside(name))?;
                Ok(Some(Box::new(value)))
            }
            (None, None | Some(Value::Null)) => Ok(None),
            (Some(_), None) => Err(wrong("needs a value").inside(name)),
            (None, Some(_)) => Err(wrong("has no value").inside(name)),
        }
    }
}

/// Whether arguments for the app are within [`MAX_PAYLOAD_BYTES`]. The app has no types of WIT to
/// count them by, so every value counts for 8 bytes next to its texts.
pub(crate) fn check_size(value: &Value) -> Result<(), PayloadError> {
    fn take(memory: &mut Memory, value: &Value) -> Result<(), PayloadError> {
        memory.take(8)?;
        match value {
            Value::String(text) => memory.take(text.len()),
            Value::Array(values) => values.iter().try_for_each(|value| take(memory, value)),
            Value::Object(fields) => fields.iter().try_for_each(|(name, value)| {
                memory.take(name.len())?;
                take(memory, value)
            }),
            _ => Ok(()),
        }
    }
    take(&mut Memory::new(), value)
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
fn known_name(names: &Names<()>, given: &str) -> Result<String, PayloadError> {
    names
        .json_named(given)
        .map(|known| known.name.clone())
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

fn expected(kind: &Kind) -> &'static str {
    match kind {
        Kind::Bool => "should be true or false",
        Kind::Float32 | Kind::Float64 => "should be a number",
        Kind::Char => "should be one character",
        Kind::String => "should be a text",
        Kind::List(_) | Kind::Map(_) | Kind::Flags(_) => "should be a list",
        Kind::Tuple(_) => "should be a list of as many values as the command asks for",
        Kind::Record(_) => "should be an object",
        Kind::Enum(_) => "should be the name of a case",
        Kind::Variant(_) | Kind::Result(_) => {
            "should be the name of a case, or an object with only that name"
        }
        _ => "should be a whole number",
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use cpu_time::ThreadTime;
    use wasmtime::Engine;
    use wasmtime::component::Component;
    use wasmtime::component::types::ComponentItem;

    use super::*;

    /// A command with these parameters, each with a type in WAT. The ones that need a name are
    /// `$note`, `$shape`, `$colour`, `$rights` and `$many`, an enum with 2,000 cases.
    fn command(parameters: &[(&str, &str)]) -> ComponentFunc {
        let parameters: Vec<_> = parameters
            .iter()
            .map(|(name, ty)| format!("(param \"{name}\" {ty})"))
            .collect();
        function(&parameters.join(" "))
    }

    fn function(types: &str) -> ComponentFunc {
        let cases: String = (0..2_000).map(|index| format!("\"c{index}\" ")).collect();
        let wasm = wat::parse_str(format!(
            r#"(component (import "i" (instance
                (type $many' (enum {cases}))
                (export "many" (type $many (eq $many')))
                (type $note' (record (field "note-id" u8) (field "pinned-by" (option string))))
                (export "note" (type $note (eq $note')))
                (type $shape' (variant (case "no-shape") (case "round-one" u8)))
                (export "shape" (type $shape (eq $shape')))
                (type $colour' (enum "light-blue" "red"))
                (export "colour" (type $colour (eq $colour')))
                (type $rights' (flags "may-read" "may-write"))
                (export "rights" (type $rights (eq $rights')))
                (export "f" (func {types})))))"#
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
        let mut arguments = signature(ty).read(&json!({"it": value}))?;
        Ok(arguments.remove(0))
    }

    /// Of a command with one parameter, `it`.
    fn signature(ty: &str) -> Signature {
        TypeReader::new()
            .signature(&command(&[("it", ty)]))
            .unwrap()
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
    fn a_value_from_a_module_has_to_have_the_type() {
        let values = [
            ("bool", json!(true)),
            ("s8", json!(1)),
            ("u8", json!(1)),
            ("s16", json!(1)),
            ("u16", json!(1)),
            ("s32", json!(1)),
            ("u32", json!(1)),
            ("s64", json!(1)),
            ("u64", json!(1)),
            ("float32", json!(1)),
            ("float64", json!(1)),
            ("char", json!("a")),
            ("string", json!("a")),
            ("(list u8)", json!([1])),
            ("(list string)", json!(["a"])),
            ("(map string u8)", json!([["a", 1]])),
            ("(tuple u8 string)", json!([1, "a"])),
            ("(tuple u8 string u8)", json!([1, "a", 1])),
            ("(option u8)", json!(1)),
            ("(option string)", json!("a")),
            ("(result u8)", json!({"ok": 1})),
            ("(result (error u8))", json!({"err": 1})),
            ("$note", json!({"noteId": 1})),
            ("$shape", json!({"roundOne": 1})),
            ("$colour", json!("red")),
            ("$rights", json!(["mayRead"])),
        ];
        let signatures: Vec<_> = values.iter().map(|(ty, _)| signature(ty)).collect();

        for (own, value) in &values {
            let value = [read(own, value.clone()).unwrap()];
            for ((other, _), signature) in values.iter().zip(&signatures) {
                let fits = signature.check_arguments(&value).is_ok();
                assert_eq!(fits, own == other, "{value:?} as {other}");
            }
        }
        for arguments in [&[][..], &[Val::U8(1), Val::U8(1)]] {
            assert!(signature("u8").check_arguments(arguments).is_err());
        }
    }

    /// Nothing else goes on while a value from a module is checked.
    #[test]
    fn a_type_with_many_cases_takes_no_longer_to_check() {
        let signature = signature("(list $many)");
        let payload = json!({"it": vec!["c1999"; 130_000]});
        let started = Instant::now();

        let arguments = signature.read(&payload).unwrap();
        signature.check_arguments(&arguments).unwrap();

        let took = started.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?}");
    }

    /// What a list in a list takes depends on its type, and there can be many lists of a large
    /// type. The time is that of this thread, so other work on the computer doesn't count.
    #[test]
    fn a_payload_with_a_large_type_takes_no_longer_to_check() {
        let payload = json!({"it": vec![json!([]); 130_000]});
        let time_to_check = |parts: usize| {
            let signature = signature(&format!("(list (list (tuple {})))", "u8 ".repeat(parts)));
            let started = ThreadTime::now();

            let arguments = signature.read(&payload).unwrap();
            signature.check_arguments(&arguments).unwrap();

            started.elapsed()
        };

        let small = time_to_check(1);
        let large = time_to_check(9_000);

        // Some systems count this time in steps of 16 ms.
        let most = 10 * small + Duration::from_millis(100);
        assert!(large < most, "{large:?}, and {small:?} with a small type");
    }

    /// The names of a type are in every value, and the number of parts counts for every value.
    #[test]
    fn a_type_that_is_too_large_is_refused() {
        let refusal = |parameters: &[(&str, &str)]| {
            let signature = TypeReader::new().signature(&command(parameters));
            signature.map(|_| ()).unwrap_err()
        };
        let tuple = |types: usize| format!("(tuple {})", "u8 ".repeat(types));
        let half = tuple(MAX_TYPE_PARTS / 2);

        // The parameter and the tuple itself are parts too.
        signature(&tuple(MAX_TYPE_PARTS - 2));
        for parameters in [
            &[("it", &*tuple(MAX_TYPE_PARTS))][..],
            &[("a", &half), ("b", &half)],
        ] {
            assert!(refusal(parameters).contains("more than 10000 parts"));
        }
        let long_name = "a".repeat(MAX_NAME_BYTES + 1);
        assert!(refusal(&[(&long_name, "u8")]).contains("longer than 100 bytes"));
    }

    #[test]
    fn a_number_that_is_too_large_for_the_type_is_refused() {
        for number in [json!(1e39), json!(-1e39), json!(f64::MAX)] {
            assert_eq!(
                problem("float32", number),
                "`it` should be a number in the range that the command takes"
            );
        }
        let largest = json!(f64::from(f32::MAX));
        assert_eq!(read("float32", largest).unwrap(), Val::Float32(f32::MAX));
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

    /// The signature of a command of the app that gives this type.
    fn answers(ty: &str) -> Signature {
        let types = format!("(param \"it\" u8) (result (result {ty} (error string)))");
        TypeReader::new().signature(&function(&types)).unwrap()
    }

    #[test]
    fn an_answer_of_a_newer_app_has_fields_that_the_module_doesnt_get() {
        let newer = json!([{"noteId": 1, "pinnedBy": "Bob", "colour": "red"}]);
        let known = json!({"ok": [{"noteId": 1, "pinnedBy": "Bob"}]});
        let signature = answers("(list $note)");

        let answer = signature.read_result_of_the_app(&newer).unwrap();

        assert_eq!(to_json(&answer), known);
        assert_eq!(signature.check_result(&answer), Ok(()));
        // What it does know has to be there with its type.
        for wrong in [json!([{"pinnedBy": "Bob"}]), json!([{"noteId": "1"}])] {
            assert!(signature.read_result_of_the_app(&wrong).is_err());
        }
        let long = json!([{"noteId": 1, "pinnedBy": "a".repeat(MAX_PAYLOAD_BYTES)}]);
        assert_eq!(
            signature.read_result_of_the_app(&long),
            Err(PayloadError::TooLarge)
        );
    }

    #[test]
    fn an_older_app_doesnt_hear_of_fields_without_a_value() {
        let signature = TypeReader::new()
            .signature(&command(&[
                ("instance", "string"),
                ("notes", "(list $note)"),
            ]))
            .unwrap();
        let notes = json!([{"noteId": 1, "pinnedBy": null}, {"noteId": 2, "pinnedBy": "Bob"}]);
        let arguments = signature.read(&json!({"instance": "a", "notes": notes}));

        let for_the_app = signature.arguments_for_the_app(&arguments.unwrap());

        assert_eq!(
            for_the_app,
            json!({"notes": [{"noteId": 1}, {"noteId": 2, "pinnedBy": "Bob"}]})
        );
    }

    #[test]
    fn arguments_for_the_app_that_take_too_much_memory_are_refused() {
        let text = |length: usize| json!({"it": "a".repeat(length)});
        // The object, the name and the text itself.
        let most = MAX_PAYLOAD_BYTES - 18;
        assert_eq!(check_size(&text(most)), Ok(()));
        assert_eq!(check_size(&text(most + 1)), Err(PayloadError::TooLarge));
        let list = json!({"it": vec![0; MAX_PAYLOAD_BYTES / 8]});
        assert_eq!(check_size(&list), Err(PayloadError::TooLarge));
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
            // The text or the list itself takes 8 bytes.
            let most = (MAX_PAYLOAD_BYTES - 8) / bytes;

            let fits = read(ty, of_length(most)).unwrap_or_else(|err| panic!("{ty}: {err:?}"));
            assert_eq!(signature(ty).check_arguments(&[fits]), Ok(()), "{ty}");
            assert_eq!(
                read(ty, of_length(most + 1)),
                Err(PayloadError::TooLarge),
                "{ty}"
            );
        }
    }
}
