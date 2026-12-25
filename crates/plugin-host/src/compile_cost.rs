//! How much memory it takes to compile a component, estimated before wasmtime does it.
//!
//! wasmtime has no limit on that, and a file of a few KB can need more memory than there is. What
//! it makes can be far more than what is in the file. It writes out a component every time that it
//! is made, it keeps track of every value of a function at every branch in it, and it makes code
//! for every function that goes from one component to another.
//!
//! The numbers are bytes, measured with wasmtime 52 and rounded up from the worst case. Real
//! modules take about a quarter of the estimate.

use std::mem;
use std::ops::Range;

use wasmtime::wasmparser::component_types::{
    ComponentAnyTypeId, ComponentDefinedType, ComponentEntityType, ComponentValType,
};
use wasmtime::wasmparser::types::TypesRef;
use wasmtime::wasmparser::{
    BinaryReaderError, BlockType, CanonicalFunction, ComponentAlias, ComponentExternalKind,
    ComponentInstance, ComponentOuterAliasKind, CompositeInnerType, ElementItems, Encoding,
    FuncToValidate, FuncValidatorAllocations, FunctionBody, Instance, Operator, Parser, Payload,
    SubType, ValidPayload, Validator, ValidatorResources, WasmFeatures, WasmModuleResources,
};

use crate::compiler::MAX_THREADS;
use crate::logic::LoadError;
use crate::one_line::one_line;

/// The most that a component may take.
const MAX_BYTES: u64 = 1_500_000_000;

const TOO_MUCH: LoadError = LoadError::TooComplex("it takes too much memory to compile");

/// The most that its functions may take one after the other. This is for the time: up to a minute
/// on one thread.
const MAX_CODE_BYTES: u64 = 15_000_000_000;

/// What stays of a function when it is compiled, besides its code. Another one like it lets code
/// from outside call it.
const FUNCTION: u64 = 7_000;
/// For each parameter and result of a function that code from outside can call.
const PASSED_VALUE: u64 = 150;
/// One of this many bytes that it takes to compile a function stays, as its code.
const KEPT_CODE: u64 = 20;

/// An instance of a core module. wasmtime makes code to go from one to another, and what that
/// takes grows with the square of how many there are: 1.2 GB for 12,000.
const CORE_INSTANCE: u64 = 500_000;
const CORE_MODULE: u64 = 100_000;
/// The largest memory of which wasmtime makes an image of how it starts.
const MAX_MEMORY_IMAGE: u64 = 16 << 20;

/// Something in a component that has a name or a number.
const ITEM: u64 = 1_000;
/// A function that goes from a component to a core module or back.
const CANONICAL_FUNCTION: u64 = 30_000;
/// For each type in what such a function hands from one component to another.
const HANDED_TYPE: u64 = 7_000;

/// A component or a core module that is being read.
struct Reading {
    encoding: Encoding,
    /// What it takes each time that it is made.
    made: Made,
    /// The components in it, by index.
    components: Vec<Made>,
    /// The code that fills the tables, memories and variables of a core module.
    start: u64,
    /// The most parameters and results of a function type in a core module.
    widest: u64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Made {
    bytes: u64,
    /// How often an instance is named in it. Each time wasmtime copies all that the instance has.
    copies: u64,
}

#[derive(Debug, Default)]
struct Cost {
    /// What stays until all is compiled.
    kept: u64,
    /// The functions that take the most. They can all be compiled at the same time.
    largest: [u64; MAX_THREADS],
    code: u64,
}

impl Cost {
    fn bytes(&self) -> u64 {
        self.largest
            .iter()
            .fold(self.kept, |sum, function| sum.saturating_add(*function))
    }

    fn keep(&mut self, bytes: u64) -> Result<(), LoadError> {
        self.kept = self.kept.saturating_add(bytes);
        self.check()
    }

    fn compile(&mut self, function: u64) -> Result<(), LoadError> {
        let smallest = self.largest.iter_mut().min().expect("there is a thread");
        *smallest = function.max(*smallest);
        self.code = self.code.saturating_add(function);
        self.keep(FUNCTION + function / KEPT_CODE)
    }

    fn check(&self) -> Result<(), LoadError> {
        if self.bytes() > MAX_BYTES {
            return Err(TOO_MUCH);
        }
        if self.code > MAX_CODE_BYTES {
            return Err(LoadError::TooComplex("it takes too long to compile"));
        }
        Ok(())
    }
}

impl Made {
    fn add(&mut self, bytes: u64) -> Result<(), LoadError> {
        self.bytes = self.bytes.saturating_add(bytes);
        // The rest of a section can take long to count.
        if self.bytes > MAX_BYTES {
            return Err(TOO_MUCH);
        }
        Ok(())
    }

    /// Adds something that is named in the component. wasmtime reads all of its type again.
    fn name(&mut self, ty: ComponentEntityType, types: TypesRef<'_>) -> Result<(), LoadError> {
        if matches!(ty, ComponentEntityType::Instance(_)) {
            self.copies = self.copies.saturating_add(1);
        }
        self.add(type_bytes(ty, types))
    }
}

/// Refuses a component that takes too much to compile.
pub(crate) fn check(wasm: &[u8]) -> Result<(), LoadError> {
    estimate(wasm).map(|_| ())
}

fn estimate(wasm: &[u8]) -> Result<Cost, LoadError> {
    let mut validator = Validator::new_with_features(WasmFeatures::all());
    let mut parser = Parser::new(0);
    parser.set_features(WasmFeatures::all());
    let mut allocations = FuncValidatorAllocations::default();
    let mut reading: Vec<Reading> = Vec::new();
    let mut cost = Cost::default();
    for payload in parser.parse_all(wasm) {
        let payload = payload.map_err(unreadable)?;
        let valid = validator.payload(&payload).map_err(unreadable)?;
        if let ValidPayload::Func(function, body) = valid {
            let bytes = function_bytes(wasm, function, &body, &mut allocations);
            cost.compile(bytes.map_err(unreadable)?)?;
        }
        match &payload {
            Payload::Version { encoding, .. } => reading.push(Reading {
                encoding: *encoding,
                made: Made::default(),
                components: Vec::new(),
                start: 0,
                widest: 0,
            }),
            Payload::End(_) => {
                let done = reading.pop().expect("what ends has begun");
                if done.encoding == Encoding::Module {
                    cost.keep(CORE_MODULE)?;
                    cost.compile(done.start)?;
                } else if let Some(outer) = reading.last_mut() {
                    outer.components.push(done.made);
                }
            }
            section => {
                let Some(inside) = reading.last_mut() else {
                    continue;
                };
                if inside.encoding == Encoding::Module {
                    cost.keep(module_section(section, inside).map_err(unreadable)?)?;
                } else if let Some(types) = validator.types(0) {
                    let before = inside.made.bytes;
                    component_section(section, types, inside)?;
                    cost.keep(inside.made.bytes - before)?;
                }
            }
        }
    }
    Ok(cost)
}

fn unreadable(err: BinaryReaderError) -> LoadError {
    LoadError::Compile(one_line(err))
}

/// What it takes to compile a function, until that is done. It is the most for the values that
/// there can be at each branch: its variables, and what it puts on the stack.
fn function_bytes(
    wasm: &[u8],
    function: FuncToValidate<ValidatorResources>,
    body: &FunctionBody<'_>,
    allocations: &mut FuncValidatorAllocations,
) -> Result<u64, BinaryReaderError> {
    let mut function = function.into_validator(mem::take(allocations));
    function.read_locals(&mut body.get_binary_reader())?;
    let mut operators = body.get_operators_reader()?;
    let mut code = 0_u64;
    let mut branches = 1_u64;
    let mut block_values = 0_u64;
    let mut stack = 0;
    while !operators.eof() {
        let at = operators.original_position();
        let operator = operators.read()?;
        function.op(at, &operator)?;
        stack = stack.max(function.operand_stack_height());
        branches += branches_of(&operator);
        block_values += values_of_block(&operator, function.resources());
        code += match called_type(&operator, function.resources()) {
            Some(ty) => 4_000 + 700 * passed_values(ty),
            None => operator_bytes(wasm[at as usize]),
        };
    }
    // Without any values a branch takes as much as with 50.
    let values = u64::from(function.len_locals()) + u64::from(stack) + 50;
    *allocations = function.into_allocations();
    // Each of these gets a table of all branches before it.
    let for_each_branch = values * 100 + block_values * 4;
    Ok(branches
        .saturating_mul(for_each_branch)
        .saturating_add(code))
}

/// How many branches wasmtime makes of it, about. It makes them for what works on a lot of memory
/// or on a table too, and at a loop it looks whether the time is up.
fn branches_of(operator: &Operator<'_>) -> u64 {
    match operator {
        Operator::Block { .. } | Operator::Else | Operator::Br { .. } | Operator::BrIf { .. } => 1,
        Operator::If { .. }
        | Operator::BrOnNull { .. }
        | Operator::BrOnNonNull { .. }
        | Operator::ReturnCall { .. }
        | Operator::CallRef { .. }
        | Operator::ReturnCallRef { .. } => 2,
        // It has the values for each of its targets, also when they are the same.
        Operator::BrTable { targets } => u64::from(targets.len()) + 1,
        Operator::TableGet { .. }
        | Operator::TableSet { .. }
        | Operator::CallIndirect { .. }
        | Operator::ReturnCallIndirect { .. } => 4,
        Operator::Loop { .. }
        | Operator::MemoryGrow { .. }
        | Operator::MemoryInit { .. }
        | Operator::MemoryCopy { .. }
        | Operator::MemoryFill { .. } => 8,
        Operator::TableInit { .. }
        | Operator::TableCopy { .. }
        | Operator::TableFill { .. }
        | Operator::TableGrow { .. } => 20,
        _ => 0,
    }
}

/// How many values the block takes and gives that starts here.
fn values_of_block(operator: &Operator<'_>, module: &ValidatorResources) -> u64 {
    match operator {
        Operator::Block { blockty } | Operator::Loop { blockty } | Operator::If { blockty } => {
            match blockty {
                BlockType::Empty => 0,
                BlockType::Type(_) => 1,
                BlockType::FuncType(ty) => module.sub_type_at(*ty).map_or(0, passed_values),
            }
        }
        _ => 0,
    }
}

/// What an operator takes that doesn't call a function, by the first byte of its code.
fn operator_bytes(code: u8) -> u64 {
    match code {
        // nop, end and drop, variables and numbers
        0x01 | 0x0b | 0x1a | 0x20..=0x22 | 0x41..=0x44 => 200,
        // reads from memory and writes to it
        0x28..=0x3e => 3_500,
        // rotations, a fraction to a whole number, and SIMD
        0x77 | 0x78 | 0x89 | 0x8a | 0xa8..=0xab | 0xae..=0xb1 | 0xfd => 9_000,
        _ => 4_000,
    }
}

/// The type of the function that an operator calls.
fn called_type<'a>(operator: &Operator<'_>, module: &'a ValidatorResources) -> Option<&'a SubType> {
    let ty = match operator {
        Operator::Call { function_index } | Operator::ReturnCall { function_index } => {
            module.type_index_of_function(*function_index)?
        }
        Operator::CallIndirect { type_index, .. }
        | Operator::ReturnCallIndirect { type_index, .. }
        | Operator::CallRef { type_index }
        | Operator::ReturnCallRef { type_index } => *type_index,
        _ => return None,
    };
    module.sub_type_at(ty)
}

fn passed_values(ty: &SubType) -> u64 {
    match &ty.composite_type.inner {
        CompositeInnerType::Func(function) => {
            (function.params().len() + function.results().len()) as u64
        }
        _ => 0,
    }
}

/// What a section of a core module takes, without its functions.
fn module_section(section: &Payload<'_>, module: &mut Reading) -> Result<u64, BinaryReaderError> {
    // Code from outside can call what is exported or in a table or variable.
    let callable = FUNCTION + PASSED_VALUE * module.widest;
    let mut bytes = 0_u64;
    match section {
        Payload::TypeSection(groups) => {
            for group in groups.clone() {
                for ty in group?.types() {
                    let values = passed_values(ty);
                    module.widest = module.widest.max(values);
                    bytes += FUNCTION + PASSED_VALUE * values;
                }
            }
        }
        Payload::TableSection(tables) => {
            for table in tables.clone() {
                let elements = table?.ty.initial.saturating_mul(10);
                bytes = bytes.saturating_add(callable).saturating_add(elements);
            }
        }
        Payload::MemorySection(memories) => {
            for memory in memories.clone() {
                let memory = memory?;
                let page = 1 << memory.page_size_log2.unwrap_or(16);
                bytes += ITEM + 2 * memory.initial.saturating_mul(page).min(MAX_MEMORY_IMAGE);
            }
        }
        Payload::GlobalSection(globals) => {
            bytes += callable * u64::from(globals.count());
            module.start += 300 * length(globals.range());
        }
        Payload::ExportSection(exports) => bytes += callable * u64::from(exports.count()),
        Payload::ElementSection(segments) => {
            for segment in segments.clone() {
                let elements = match segment?.items {
                    ElementItems::Functions(functions) => functions.count(),
                    ElementItems::Expressions(_, elements) => elements.count(),
                };
                bytes += callable * (1 + u64::from(elements));
            }
        }
        Payload::DataSection(segments) => module.start += 40_000 * u64::from(segments.count()),
        _ => {}
    }
    Ok(bytes)
}

fn length(range: Range<u64>) -> u64 {
    range.end - range.start
}

/// Adds what a section of a component takes.
///
/// A component can only be made where it is written. If it could go to another one, this would
/// have to follow it there. No toolchain does that.
fn component_section(
    section: &Payload<'_>,
    types: TypesRef<'_>,
    component: &mut Reading,
) -> Result<(), LoadError> {
    const HANDED_ON: LoadError =
        LoadError::TooComplex("a component in it is used outside the one it is written in");
    let entity = |kind: ComponentExternalKind, index: u32| match kind {
        ComponentExternalKind::Component => Err(HANDED_ON),
        ComponentExternalKind::Module => Ok(ComponentEntityType::Module(types.module_at(index))),
        ComponentExternalKind::Func => Ok(ComponentEntityType::Func(
            types.component_function_at(index),
        )),
        ComponentExternalKind::Instance => Ok(ComponentEntityType::Instance(
            types.component_instance_at(index),
        )),
        ComponentExternalKind::Value => Ok(ComponentEntityType::Value(types.value_at(index))),
        ComponentExternalKind::Type => {
            let ty = types.component_any_type_at(index);
            Ok(ComponentEntityType::Type {
                referenced: ty,
                created: ty,
            })
        }
    };
    let made = &mut component.made;
    match section {
        Payload::ComponentImportSection(imports) => {
            for import in imports.clone() {
                let name = import.map_err(unreadable)?.name;
                let import = types
                    .component_item_for_import(name.name)
                    .expect("it was just read");
                if matches!(import.ty, ComponentEntityType::Component(_)) {
                    return Err(HANDED_ON);
                }
                made.name(import.ty, types)?;
            }
        }
        Payload::ComponentExportSection(exports) => {
            for export in exports.clone() {
                let export = export.map_err(unreadable)?;
                made.name(entity(export.kind, export.index)?, types)?;
            }
        }
        Payload::ComponentAliasSection(aliases) => {
            for alias in aliases.clone() {
                match alias.map_err(unreadable)? {
                    ComponentAlias::InstanceExport {
                        kind: ComponentExternalKind::Component,
                        ..
                    }
                    | ComponentAlias::Outer {
                        kind:
                            ComponentOuterAliasKind::Component | ComponentOuterAliasKind::CoreModule,
                        ..
                    } => return Err(HANDED_ON),
                    ComponentAlias::InstanceExport {
                        instance_index,
                        name,
                        ..
                    } => {
                        let instance = types.component_instance_at(instance_index);
                        made.name(types[instance].exports[name].ty, types)?;
                    }
                    _ => made.add(ITEM)?,
                }
            }
        }
        Payload::ComponentInstanceSection(instances) => {
            let first = types.component_instance_count() - instances.count();
            for (index, instance) in (first..).zip(instances.clone()) {
                match instance.map_err(unreadable)? {
                    ComponentInstance::Instantiate {
                        component_index,
                        args,
                    } => {
                        let mut handed_in = 0_u64;
                        for arg in &args {
                            let arg = entity(arg.kind, arg.index)?;
                            made.name(arg, types)?;
                            if matches!(arg, ComponentEntityType::Instance(_)) {
                                handed_in = handed_in.saturating_add(type_bytes(arg, types));
                            }
                        }
                        let inner = component.components[component_index as usize];
                        // An instance that it gets can have more in it than it says it needs.
                        made.add(
                            inner
                                .bytes
                                .saturating_add(inner.copies.saturating_mul(handed_in)),
                        )?;
                        made.copies = made.copies.saturating_add(inner.copies);
                    }
                    ComponentInstance::FromExports(exports) => {
                        for export in &exports {
                            made.name(entity(export.kind, export.index)?, types)?;
                        }
                    }
                }
                made.name(entity(ComponentExternalKind::Instance, index)?, types)?;
            }
        }
        Payload::InstanceSection(instances) => {
            for instance in instances.clone() {
                made.add(match instance.map_err(unreadable)? {
                    Instance::Instantiate { module_index, .. } => {
                        let imports = types[types.module_at(module_index)].imports.len() as u64;
                        CORE_INSTANCE + ITEM * imports
                    }
                    Instance::FromExports(exports) => ITEM * (1 + exports.len() as u64),
                })?;
            }
        }
        Payload::ComponentCanonicalSection(functions) => {
            for function in functions.clone() {
                made.add(CANONICAL_FUNCTION)?;
                match function.map_err(unreadable)? {
                    CanonicalFunction::Lift { type_index, .. } => {
                        made.name(entity(ComponentExternalKind::Type, type_index)?, types)?;
                    }
                    CanonicalFunction::Lower { func_index, .. } => {
                        let ty = entity(ComponentExternalKind::Func, func_index)?;
                        made.add(type_bytes(ty, types) / ITEM * HANDED_TYPE)?;
                    }
                    _ => {}
                }
            }
        }
        // There can be types of core functions in these, and wasmtime makes code for each. They
        // are at least this many times smaller.
        Payload::ComponentTypeSection(section) => {
            made.add(ITEM * length(section.range()))?;
        }
        Payload::CoreTypeSection(section) => {
            made.add(ITEM * length(section.range()))?;
        }
        _ => {}
    }
    Ok(())
}

/// What a type takes, with all the types in it: [`ITEM`] for each, and its names. Stops soon after
/// [`MAX_BYTES`].
fn type_bytes(ty: ComponentEntityType, types: TypesRef<'_>) -> u64 {
    let mut bytes = 0;
    let mut unread = vec![ty];
    while let Some(ty) = unread.pop() {
        bytes += ITEM;
        if bytes > MAX_BYTES {
            break;
        }
        match ty {
            ComponentEntityType::Module(id) => {
                let module = &types[id];
                bytes += ITEM * module.types.len() as u64;
                for (from, name) in module.imports.keys() {
                    bytes += ITEM + (from.len() + name.len()) as u64;
                }
                for name in module.exports.keys() {
                    bytes += ITEM + name.len() as u64;
                }
            }
            ComponentEntityType::Func(id) => {
                let function = &types[id];
                unread.extend(
                    function
                        .params
                        .iter()
                        .map(|(_, ty)| ComponentEntityType::Value(*ty)),
                );
                unread.extend(function.result.map(ComponentEntityType::Value));
            }
            ComponentEntityType::Instance(id) => {
                let instance = &types[id];
                bytes += ITEM * instance.core_types.len() as u64;
                for (name, export) in &instance.exports {
                    bytes += name.len() as u64;
                    unread.push(export.ty);
                }
            }
            ComponentEntityType::Component(id) => {
                let component = &types[id];
                bytes += ITEM * component.core_types.len() as u64;
                for (name, item) in component.imports.iter().chain(&component.exports) {
                    bytes += name.len() as u64;
                    unread.push(item.ty);
                }
            }
            ComponentEntityType::Type { referenced, .. } => match referenced {
                ComponentAnyTypeId::Resource(_) => {}
                ComponentAnyTypeId::Defined(id) => {
                    unread.push(ComponentEntityType::Value(ComponentValType::Type(id)));
                }
                ComponentAnyTypeId::Func(id) => unread.push(ComponentEntityType::Func(id)),
                ComponentAnyTypeId::Instance(id) => unread.push(ComponentEntityType::Instance(id)),
                ComponentAnyTypeId::Component(id) => {
                    unread.push(ComponentEntityType::Component(id))
                }
            },
            ComponentEntityType::Value(ComponentValType::Primitive(_)) => {}
            ComponentEntityType::Value(ComponentValType::Type(id)) => {
                let mut value =
                    |ty: &ComponentValType| unread.push(ComponentEntityType::Value(*ty));
                match &types[id] {
                    ComponentDefinedType::Primitive(_)
                    | ComponentDefinedType::Own(_)
                    | ComponentDefinedType::Borrow(_) => {}
                    ComponentDefinedType::Record(record) => {
                        for (name, ty) in &record.fields {
                            bytes += name.len() as u64;
                            value(ty);
                        }
                    }
                    ComponentDefinedType::Variant(variant) => {
                        for (name, case) in &variant.cases {
                            bytes += ITEM + name.len() as u64;
                            case.ty.iter().for_each(&mut value);
                        }
                    }
                    ComponentDefinedType::Flags(names) | ComponentDefinedType::Enum(names) => {
                        for name in names {
                            bytes += ITEM + name.len() as u64;
                        }
                    }
                    ComponentDefinedType::Tuple(tuple) => tuple.types.iter().for_each(value),
                    ComponentDefinedType::List { element: ty, .. }
                    | ComponentDefinedType::FixedLengthList { element: ty, .. }
                    | ComponentDefinedType::Option { ty, .. } => value(ty),
                    ComponentDefinedType::Map { key, value: ty, .. } => {
                        value(key);
                        value(ty);
                    }
                    ComponentDefinedType::Result { ok, err, .. } => {
                        ok.iter().chain(err).for_each(value);
                    }
                    ComponentDefinedType::Future { ty, .. }
                    | ComponentDefinedType::Stream { ty, .. } => ty.iter().for_each(value),
                }
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn estimated(text: &str) -> Cost {
        estimate(&wat::parse_str(text).unwrap()).unwrap()
    }

    /// What a component keeps with this in it, apart from what an empty one does.
    fn kept(inside: &str) -> u64 {
        estimated(&format!("(component {inside})")).kept
    }

    /// What it takes to compile a function with a parameter and this many variables.
    fn function(variables: usize, code: &str) -> u64 {
        let module = |function: &str| {
            let text = format!(
                "(component (core module (memory 1) (table 1 funcref) (type $none (func))
                    (type $two (func (param i32 i32) (result i32 i32)))
                    (data $data \"abc\") (elem $functions funcref (ref.null func)) {function}))"
            );
            estimated(&text).code
        };
        let variables = "i32 ".repeat(variables);
        module(&format!("(func (param i32) (local {variables}) {code})")) - module("")
    }

    /// A component as the toolchain for Rust makes it.
    #[test]
    fn a_real_module_is_no_problem() {
        let cost = estimate(streamline_test_module::WASM).unwrap();

        assert!(cost.bytes() < MAX_BYTES / 10, "{cost:?}");
        assert!(cost.code < MAX_CODE_BYTES / 10, "{cost:?}");
    }

    #[test]
    fn what_a_component_makes_counts_every_time_it_is_made() {
        let component = r#"(component $c (component $e) (instance $i (instantiate $e))
            (export "a" (instance $i)))"#;
        let made = "(instance (instantiate $c))";

        let [none, once, five] =
            [0, 1, 5].map(|times| kept(&format!("{component} {}", made.repeat(times))));

        // Its type is an instance with an instance in it, with a name of one letter. In the
        // component itself both are named once, and the inner one is what it exports.
        assert_eq!(once - none, 2 * ITEM + 1 + 2 * ITEM);
        assert_eq!(five - none, 5 * (once - none));
    }

    /// What 100 of these add to a component or a core module.
    fn hundred(parts: &str, whole: impl Fn(&str) -> String) -> u64 {
        let parts: String = (0..100)
            .map(|n| parts.replace("$n", &n.to_string()))
            .collect();
        estimated(&whole(&parts)).kept - estimated(&whole("")).kept
    }

    /// A small file can have a lot of these. wasmtime makes code for each, or keeps it for as long
    /// as it compiles.
    #[test]
    fn every_part_of_a_component_counts() {
        let long = "a".repeat(5_000);
        for (part, each) in [
            ("(core instance (instantiate $m))", CORE_INSTANCE),
            ("(core module)", CORE_MODULE + FUNCTION),
            ("(core type (func (param i32 i64 i32 i64)))", 7 * ITEM),
            (r#"(type (func (param "a" u8)))"#, 7 * ITEM),
            // With the name in its type.
            (r#"(export "a$n" (core module $imports))"#, 5_000),
            (r#"(export "b$n" (core module $exports))"#, 5_000),
        ] {
            let more = hundred(part, |parts| {
                format!(
                    r#"(component (core module $m)
                        (import "i" (core module $imports (import "{long}" "" (func))))
                        (import "e" (core module $exports (export "{long}" (func))))
                        {parts})"#
                )
            });

            assert!(more >= 100 * each, "{more} for {part}");
        }
    }

    #[test]
    fn every_part_of_a_core_module_counts() {
        for (part, each) in [
            ("(global i32 (i32.const 1))", FUNCTION),
            (r#"(export "f$n" (func $f))"#, FUNCTION),
            ("(table 0 funcref)", FUNCTION),
            ("(memory 0)", ITEM),
            ("(type (func (param i32 i32)))", FUNCTION + 2 * PASSED_VALUE),
            ("(elem funcref (ref.func $f))", 2 * FUNCTION),
            ("(elem func)", FUNCTION),
        ] {
            let more = hundred(part, |parts| {
                format!("(component (core module (func $f) {parts}))")
            });

            assert!(more >= 100 * each, "{more} for {part}");
        }
    }

    /// The code for these runs in one function when the module starts.
    #[test]
    fn what_a_module_starts_with_counts_as_a_function() {
        let start = |inside: &str| {
            estimated(&format!("(component (core module (memory 1) {inside}))")).code
        };
        let sum = "(i32.add (i32.const 1) (i32.const 1))";

        assert_eq!(start(""), 0);
        assert_eq!(start(&format!(r#"(data (offset {sum}) "")"#)), 40_000);
        // The count, the type, 5 bytes of code and the end.
        assert_eq!(start(&format!("(global i32 {sum})")), 300 * 9);
    }

    /// The validator has them under a name without the version.
    #[test]
    fn an_import_can_have_a_version_apart_from_its_name() {
        let import = r#"(import "a:b/c@0.2" (version-suffix ".1") (instance (export "f" (func))))"#;

        assert!(kept(import) >= 2 * ITEM);
    }

    /// Tools that put components together do this. What the inner one gets can be bigger than it
    /// says, and it copies all of it wherever it names it.
    #[test]
    fn an_instance_that_is_handed_in_counts_wherever_the_component_names_it() {
        let with = |handed_in: &str, exports: &str| {
            kept(&format!(
                r#"(component $c (import "i" (instance $i)) {exports})
                (instance $empty)
                (instance $big (export "a" (instance $empty)) (export "b" (instance $empty)))
                (instance (instantiate $c (with "i" (instance {handed_in}))))"#
            ))
        };
        let more = |exports: &str| with("$big", exports) - with("$empty", exports);

        // The big one has two more in it, each with a name of one letter. It counts for what is
        // handed in, and for the import.
        let bigger = 2 * (ITEM + 1);
        assert_eq!(more(""), 2 * bigger);
        assert_eq!(more(r#"(export "a" (instance $i))"#), 3 * bigger);
    }

    #[test]
    fn a_component_that_is_handed_on_is_refused() {
        for text in [
            r#"(component (import "c" (component)))"#,
            r#"(component (component $c) (export "c" (component $c)))"#,
            r#"(component (component $c) (component (alias outer 1 $c (component))))"#,
            r#"(component (core module $m) (component (alias outer 1 $m (core module))))"#,
            r#"(component (component $c) (instance (export "c" (component $c))))"#,
            r#"(component (component $c) (component $d (import "c" (component)))
                (instance (instantiate $d (with "c" (component $c)))))"#,
        ] {
            let refused = check(&wat::parse_str(text).unwrap());

            assert!(matches!(refused, Err(LoadError::TooComplex(_))), "{text}");
        }
    }

    /// A type can have types in it that have types in them, and a name can be long.
    #[test]
    fn a_function_between_components_counts_for_all_the_types_that_it_hands_over() {
        let lowered = |ty: &str| {
            let component = format!(
                r#"(component $c
                    {ty} (export $e "t" (type $t))
                    (core module $m (memory (export "m") 1) (func (export "f") (param i32))
                        (func (export "r") (param i32 i32 i32 i32) (result i32) unreachable))
                    (core instance $i (instantiate $m))
                    (func (export "f") (param "value" $e) (canon lift (core func $i "f")
                        (memory (core memory $i "m")) (realloc (core func $i "r")))))
                (instance $c (instantiate $c))
                (core module $m (memory (export "m") 1))
                (core instance $i (instantiate $m))"#
            );
            let lower = r#"(core func (canon lower (func $c "f") (memory (core memory $i "m"))))"#;
            // The function itself is one, and its parameter.
            let alias = kept(&format!(r#"{component} (alias export $c "f" (func $f))"#));
            let types = kept(&format!("{component} {lower}")) - alias - CANONICAL_FUNCTION;
            types / HANDED_TYPE - 1
        };
        // The core function gets a pointer to it, because it is more than 16 values.
        let bytes = format!("(tuple {})", "u8 ".repeat(17));

        assert_eq!(lowered(&format!("(type $t {bytes})")), 18);
        assert_eq!(
            lowered(&format!("(type $t (tuple {bytes} (list {bytes})))")),
            1 + 18 + 1 + 18
        );
        assert_eq!(
            lowered(&format!("(type $u {bytes}) (type $t (tuple $u $u $u))")),
            1 + 3 * 18
        );
        let name = "a".repeat(20_000);
        assert_eq!(
            lowered(&format!(r#"(type $t (record (field "{name}" {bytes})))"#)),
            1 + 20 + 18
        );
    }

    #[test]
    fn a_function_takes_its_values_at_every_branch() {
        // Three variables, two values on the stack at most, and 50.
        let set = "(local.set 1 (i32.add (local.get 0) (local.get 0)))";
        assert_eq!(function(2, set), 55 * 100 + 3 * 200 + 4_000 + 200);

        // One less on the stack.
        let branch = "(if (local.get 0) (then))";
        let ten = (1 + 10 * 2) * 54 * 100 + 10 * (200 + 4_000 + 200) + 200;
        assert_eq!(function(2, &branch.repeat(10)), ten);
    }

    #[test]
    fn what_wasmtime_makes_branches_of_counts() {
        let get = "(local.get 0)";
        let ranges = format!("{get} {get} {get}");

        for (code, branches) in [
            ("(nop)".to_owned(), 0),
            ("(block)".to_owned(), 1),
            ("(loop)".to_owned(), 8),
            (format!("(if {get} (then) (else (nop)))"), 3),
            ("(br 0)".to_owned(), 1),
            (format!("(br_if 0 {get})"), 1),
            // Three targets and the one for all others, which are the same here.
            (format!("(br_table 0 0 0 0 {get})"), 4),
            ("(call 0)".to_owned(), 0),
            (format!("(call_indirect (type $none) {get})"), 4),
            (format!("(return_call_indirect (type $none) {get})"), 4),
            (format!("(return_call 0 {get})"), 2),
            (format!("(drop (memory.grow {get}))"), 8),
            (format!("(memory.fill {ranges})"), 8),
            (format!("(memory.copy {ranges})"), 8),
            (format!("(memory.init $data {ranges})"), 8),
            (format!("(drop (table.get 0 {get}))"), 4),
            (format!("(table.set 0 {get} (ref.null func))"), 4),
            (format!("(table.copy {ranges})"), 20),
            (format!("(table.init $functions {ranges})"), 20),
            (format!("(table.fill 0 {get} (ref.null func) {get})"), 20),
            (format!("(drop (table.grow 0 (ref.null func) {get}))"), 20),
        ] {
            let code = code.replace("(call 0)", &format!("(call 0 {get})"));

            // Each branch takes more with more variables.
            let with_more = function(1_000, &code) - function(0, &code);

            assert_eq!(with_more, (1 + branches) * 1_000 * 100, "{code}");
        }
    }

    /// wasmtime makes a variable for what a block gives, and for each variable it has a table of
    /// all blocks before the one that writes it.
    #[test]
    fn what_a_block_takes_and_gives_counts_for_every_branch() {
        let two = "(block (result i32 i32) (i32.const 1) (i32.const 1)) (drop) (drop)";
        let with = |block: &str| {
            let code = format!("{} {two}", block.repeat(1_000));
            function(0, &code)
        };
        // The same operators, and as much on the stack.
        let none = with("(block) (i32.const 1) (i32.const 1) (drop) (drop)");

        // The other branches are the start of the function and the last block.
        assert_eq!(with(two) - none, 2_000 * 1_002 * 4);
        let gives_both = "(i32.const 1) (i32.const 1) (loop (type $two)) (drop) (drop)";
        let gives_none = "(i32.const 1) (i32.const 1) (loop) (drop) (drop)";
        assert_eq!(
            with(gives_both) - with(gives_none),
            4 * 1_000 * (1 + 8 * 1_000 + 1) * 4
        );
    }

    /// A value can wait on the stack for as long as one in a variable.
    #[test]
    fn values_that_stay_on_the_stack_count() {
        let branches = "(if (local.get 0) (then))".repeat(100);
        let on_the_stack = format!(
            "{} {branches} {}",
            "(local.get 0)".repeat(200),
            "(local.set 0)".repeat(200)
        );
        let in_variables = format!("{} {branches}", "(local.get 0) (local.set 0)".repeat(200));

        assert_eq!(function(0, &on_the_stack), function(200, &in_variables));
    }

    /// Two bytes of code can hand over 2,000 values.
    #[test]
    fn a_call_counts_for_the_values_that_it_passes() {
        let module = |values: usize| {
            let ty = "i32 ".repeat(values);
            let zeros = "(i32.const 0)".repeat(values);
            let text = format!(
                "(component (core module (table 1 funcref)
                    (type $t (func (param {ty}) (result {ty})))
                    (func (type $t) {zeros} (call 0) (call_indirect (type $t) (i32.const 0)))))"
            );
            estimated(&text).code
        };
        let without_calls = |values: usize| {
            let zeros = "(i32.const 0)".repeat(values);
            let ty = "i32 ".repeat(values);
            estimated(&format!(
                "(component (core module (func (param {ty}) (result {ty}) {zeros})))"
            ))
            .code
        };

        let calls = |values: usize| module(values) - without_calls(values);

        // A call through a table has four branches, and each has the parameters and the stack.
        assert_eq!(calls(100) - calls(0), 2 * 200 * 700 + 4 * 200 * 100);
    }

    #[test]
    fn only_the_functions_that_are_compiled_at_the_same_time_count_together() {
        let module = |functions: usize| {
            let code = "(drop (i32.const 0))".repeat(1_000);
            estimated(&format!(
                "(component (core module {}))",
                format!("(func {code})").repeat(functions)
            ))
        };

        let [one, four, eight] = [1, 4, 8].map(module);

        let largest: u64 = one.largest.iter().sum();
        assert_eq!(four.largest.iter().sum::<u64>(), 4 * largest);
        assert_eq!(eight.largest.iter().sum::<u64>(), 4 * largest);
        assert_eq!(eight.code, 8 * largest);
        assert_eq!(eight.kept - four.kept, 4 * (FUNCTION + largest / KEPT_CODE));
    }

    #[test]
    fn many_functions_that_are_fine_can_take_too_long_together() {
        let branches = "(if (local.get 0) (then))".repeat(500);
        let function = format!(
            "(func (param i32) (local {}) {branches})",
            "i64 ".repeat(947)
        );
        let module = |functions: usize| {
            let text = format!("(component (core module {}))", function.repeat(functions));
            check(&wat::parse_str(text).unwrap())
        };

        // Each takes 0.1 GB.
        assert!(module(145).is_ok());
        let refused = module(150).unwrap_err().to_string();
        assert!(refused.contains("too long"), "{refused}");
    }

    /// All of these are at most a few hundred KB, and wasmtime needs more than 1.5 GB for each, or
    /// many minutes.
    #[test]
    fn a_small_file_that_takes_too_much_memory_is_refused() {
        let module = |inside: &str| format!("(component (core module {inside}))");
        let many = |count: usize, part: &str| -> String {
            (0..count)
                .map(|n| part.replace("$n", &n.to_string()))
                .collect()
        };
        let thousand = "i32 ".repeat(1_000);
        let zeros = "(i32.const 0) ".repeat(1_000);
        let changed = many(901, "(local.set $n (i32.const 1))");
        let record = many(9_999, r#"(field "f$n" u8)"#);

        for (what, text) in [
            (
                "a table to jump with, and variables",
                module(&format!(
                    "(func (param i32) (local {thousand}) (block (block (br_if 0 (local.get 0))
                        {changed} (br_table {} (local.get 0)))))",
                    "0 ".repeat(20_000)
                )),
            ),
            (
                "a large type that goes from one component to another",
                format!(
                    r#"(component
                        (component $c
                            (type $record' (record {record}))
                            (export $record "record" (type $record'))
                            (core module $m (memory (export "m") 1) (func (export "f") (param i32))
                                (func (export "r") (param i32 i32 i32 i32) (result i32) unreachable))
                            (core instance $i (instantiate $m))
                            (func $f (param "record" $record) (canon lift (core func $i "f")
                                (memory (core memory $i "m")) (realloc (core func $i "r"))))
                            (export "f" (func $f)))
                        (instance $c (instantiate $c))
                        (core module $m (memory (export "m") 1))
                        (core instance $i (instantiate $m))
                        {})"#,
                    r#"(core func (canon lower (func $c "f") (memory (core memory $i "m"))))"#.repeat(40)
                ),
            ),
            (
                "tables that start full",
                module(&format!(
                    "(func $f) {}",
                    "(table 1048576 funcref (ref.func $f))".repeat(200)
                )),
            ),
            (
                "memories with something at both ends",
                module(&many(
                    60,
                    r#"(memory $m$n 245) (data (memory $m$n) (i32.const 0) "a")
                        (data (memory $m$n) (i32.const 16000000) "a")"#,
                )),
            ),
            (
                "calls with many values",
                module(&format!(
                    "(func $f (param {thousand}) (result {thousand}) {zeros} {})",
                    "(call $f)".repeat(1_500)
                )),
            ),
            (
                "functions with many parameters that can be called from outside",
                module(&format!(
                    "(type $t (func (param {thousand}))) {} (elem declare func {})",
                    many(15_000, "(func $f$n (type $t))"),
                    many(15_000, "$f$n ")
                )),
            ),
            (
                "functions of nothing",
                module(&"(func)".repeat(300_000)),
            ),
            (
                "types that differ",
                module(
                    &(0..200_000)
                        .map(|n| {
                            let digits = (0..18).map(|digit| if n >> digit & 1 == 1 { "i64 " } else { "i32 " });
                            format!("(type (func (param {})))", digits.collect::<String>())
                        })
                        .collect::<String>(),
                ),
            ),
            (
                "data for a place that is computed",
                module(&format!(
                    "(memory 1) {}",
                    r#"(data (offset (i32.add (i32.const 0) (i32.const 0))) "a")"#.repeat(60_000)
                )),
            ),
            (
                "a table that is filled by code",
                module(&format!(
                    "(func $f) (table 400000 funcref) (elem (i32.const 0) funcref {})",
                    "(ref.func $f)".repeat(400_000)
                )),
            ),
            (
                "a long function",
                module(&format!(
                    "(memory 1) (func (param i32) (result i32) (local.get 0) {})",
                    "(memory.grow)".repeat(60_000)
                )),
            ),
            (
                "blocks that give a value",
                module(&format!(
                    "(func (param i32) {})",
                    "(drop (if (result i32) (local.get 0) (then (i32.const 1)) (else (i32.const 2))))"
                        .repeat(15_000)
                )),
            ),
            (
                "long names",
                format!(
                    r#"(component {} (instance (instantiate $c)))"#,
                    (0..13).fold(
                        format!(r#"(component $c (component $e) (instance $e (instantiate $e)) (instance (export "{}" (instance $e))))"#, "a".repeat(90_000)),
                        |inner, _| format!("(component $c {inner} (instance (instantiate $c)) (instance (instantiate $c)))")
                    )
                ),
            ),
        ] {
            let wasm = wat::parse_str(&text).unwrap_or_else(|err| panic!("{what}: {err}"));

            let refused = check(&wasm);

            assert!(matches!(refused, Err(LoadError::TooComplex(_))), "{what}");
        }
    }
}
