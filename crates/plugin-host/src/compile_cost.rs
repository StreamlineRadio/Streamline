//! What it costs to compile a component, counted before wasmtime does it.
//!
//! wasmtime has no limit on the memory and the time that it takes, and a small file can need more
//! memory than there is. There are two ways:
//!
//! - A component can have components in it, and make each of them more than once. wasmtime writes
//!   out all that such a component makes, every time, and copies an instance wherever one is
//!   named. The items count that.
//! - wasmtime keeps track of every value of a function at every branch in it. The cost of a
//!   function counts that.

use std::mem;

use wasmtime::wasmparser::component_types::{
    ComponentAnyTypeId, ComponentEntityType, ComponentInstanceTypeId,
};
use wasmtime::wasmparser::types::TypesRef;
use wasmtime::wasmparser::{
    BinaryReaderError, ComponentAlias, ComponentExternalKind, ComponentInstance,
    ComponentOuterAliasKind, ComponentTypeRef, Encoding, FuncToValidate, FuncValidatorAllocations,
    FunctionBody, Instance, Operator, Parser, Payload, ValidPayload, Validator, ValidatorResources,
    WasmFeatures,
};

use crate::logic::LoadError;
use crate::one_line::one_line;

/// The most that wasmtime may have to write out. A module with 9 functions has 350, so there is
/// room for a few thousand.
const MAX_ITEMS: u64 = 100_000;

/// What an instance of a core module counts for. wasmtime makes code to go from one to another,
/// and what that takes grows with the square of how many there are: 1.2 GB for 12,000. A module
/// has 3 of them, and with more than 10 it doesn't start.
const ITEMS_PER_CORE_INSTANCE: u64 = 1_000;

/// The most that one function may cost. It takes up to 90 bytes for each, so this is 360 MB. In
/// 287 WASM files from other projects the highest was 1.7 million.
const MAX_FUNCTION_COST: u64 = 4_000_000;

/// The most that all functions may cost together, for the time that it takes: up to 30 seconds on
/// one thread. The highest in those files was 9 million.
const MAX_CODE_COST: u64 = 100_000_000;

/// What a branch costs without any values, as if there were this many more.
const VALUES_PER_BRANCH: u64 = 50;

/// A component that is being read, or a core module, which always counts as nothing.
struct Reading {
    encoding: Encoding,
    items: u64,
    /// How many items each component in it makes, by index.
    components: Vec<u64>,
}

#[derive(Debug, Default, PartialEq)]
struct Cost {
    items: u64,
    code: u64,
    /// The highest of a function.
    function: u64,
}

/// Refuses a component that costs too much to compile.
pub(crate) fn check(wasm: &[u8]) -> Result<(), LoadError> {
    count(wasm).map(|_| ())
}

fn count(wasm: &[u8]) -> Result<Cost, LoadError> {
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
            let function = function_cost(function, &body, &mut allocations).map_err(unreadable)?;
            cost.function = cost.function.max(function);
            cost.code = cost.code.saturating_add(function);
            if cost.function > MAX_FUNCTION_COST || cost.code > MAX_CODE_COST {
                return Err(LoadError::TooComplex(
                    "a function in it has too many branches and variables, or all of them together do",
                ));
            }
        }
        match &payload {
            Payload::Version { encoding, .. } => reading.push(Reading {
                encoding: *encoding,
                items: 0,
                components: Vec::new(),
            }),
            Payload::End(_) => {
                let done = reading.pop().expect("what ends has begun");
                if let (Encoding::Component, Some(outer)) = (done.encoding, reading.last_mut()) {
                    outer.components.push(done.items);
                }
            }
            section => {
                let (Some(inside), Some(types)) = (reading.last_mut(), validator.types(0)) else {
                    continue;
                };
                let before = cost.items;
                count_section(section, types, &inside.components, &mut cost.items)?;
                inside.items += cost.items - before;
            }
        }
    }
    Ok(cost)
}

fn unreadable(err: BinaryReaderError) -> LoadError {
    LoadError::Compile(one_line(err))
}

/// The branches of a function times the values that there can be at one: its variables, and what
/// it puts on the stack.
fn function_cost(
    function: FuncToValidate<ValidatorResources>,
    body: &FunctionBody<'_>,
    allocations: &mut FuncValidatorAllocations,
) -> Result<u64, BinaryReaderError> {
    let mut function = function.into_validator(mem::take(allocations));
    function.read_locals(&mut body.get_binary_reader())?;
    let mut operators = body.get_operators_reader()?;
    let mut branches = 1_u64;
    let mut stack = 0;
    while !operators.eof() {
        let at = operators.original_position();
        let operator = operators.read()?;
        function.op(at, &operator)?;
        stack = stack.max(function.operand_stack_height());
        branches += branches_of(&operator);
    }
    let values = u64::from(function.len_locals()) + u64::from(stack) + VALUES_PER_BRANCH;
    *allocations = function.into_allocations();
    Ok(branches.saturating_mul(values))
}

/// How many branches wasmtime makes of it, about. It does that for what works on a lot of memory
/// or on a table too.
fn branches_of(operator: &Operator<'_>) -> u64 {
    match operator {
        Operator::Block { .. }
        | Operator::Loop { .. }
        | Operator::If { .. }
        | Operator::Else
        | Operator::Br { .. }
        | Operator::BrIf { .. }
        | Operator::BrTable { .. }
        | Operator::CallIndirect { .. }
        | Operator::ReturnCallIndirect { .. }
        | Operator::MemoryInit { .. }
        | Operator::MemoryCopy { .. }
        | Operator::MemoryFill { .. }
        | Operator::TableGet { .. }
        | Operator::TableSet { .. } => 1,
        Operator::TableInit { .. }
        | Operator::TableCopy { .. }
        | Operator::TableFill { .. }
        | Operator::TableGrow { .. } => 5,
        _ => 0,
    }
}

/// Adds the items of a section of a component, and refuses the component when they are too many.
///
/// A component can only be made where it is written. If it could go to another one, this would
/// have to follow it there. No toolchain does that.
fn count_section(
    section: &Payload<'_>,
    types: TypesRef<'_>,
    components: &[u64],
    items: &mut u64,
) -> Result<(), LoadError> {
    const HANDED_ON: LoadError =
        LoadError::TooComplex("a component in it is used outside the one it is written in");
    let named = |kind: ComponentExternalKind, index: u32| match kind {
        ComponentExternalKind::Component => Err(HANDED_ON),
        ComponentExternalKind::Instance => {
            Ok(instance_items(types, types.component_instance_at(index)))
        }
        _ => Ok(1),
    };
    let mut add = |more: u64| {
        *items = items.saturating_add(more);
        if *items > MAX_ITEMS {
            return Err(LoadError::TooComplex("it is made of too many parts"));
        }
        Ok(())
    };
    match section {
        Payload::ComponentImportSection(imports) => {
            for import in imports.clone() {
                add(match import.map_err(unreadable)?.ty {
                    ComponentTypeRef::Component(_) => return Err(HANDED_ON),
                    ComponentTypeRef::Instance(ty) => match types.component_any_type_at(ty) {
                        ComponentAnyTypeId::Instance(ty) => instance_items(types, ty),
                        _ => 1,
                    },
                    _ => 1,
                })?;
            }
        }
        Payload::ComponentExportSection(exports) => {
            for export in exports.clone() {
                let export = export.map_err(unreadable)?;
                add(named(export.kind, export.index)?)?;
            }
        }
        Payload::ComponentAliasSection(aliases) => {
            for alias in aliases.clone() {
                add(match alias.map_err(unreadable)? {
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
                        match types[instance].exports.get(name).map(|export| export.ty) {
                            Some(ComponentEntityType::Instance(ty)) => instance_items(types, ty),
                            _ => 1,
                        }
                    }
                    _ => 1,
                })?;
            }
        }
        Payload::ComponentInstanceSection(instances) => {
            for instance in instances.clone() {
                match instance.map_err(unreadable)? {
                    ComponentInstance::Instantiate {
                        component_index,
                        args,
                    } => {
                        let mut handed_in = 0_u64;
                        for arg in &args {
                            let items = named(arg.kind, arg.index)?;
                            add(items)?;
                            if arg.kind == ComponentExternalKind::Instance {
                                handed_in += items;
                            }
                        }
                        let made = components[component_index as usize];
                        // An instance that it gets can have more in it than it says it needs, and
                        // each place that names it copies all of that.
                        add(made.saturating_add(1).saturating_mul(handed_in.max(1)))?;
                    }
                    ComponentInstance::FromExports(exports) => {
                        add(1)?;
                        for export in &exports {
                            add(named(export.kind, export.index)?)?;
                        }
                    }
                }
            }
        }
        Payload::InstanceSection(instances) => {
            for instance in instances.clone() {
                add(match instance.map_err(unreadable)? {
                    Instance::Instantiate { module_index, .. } => {
                        let imports = types[types.module_at(module_index)].imports.len() as u64;
                        ITEMS_PER_CORE_INSTANCE + imports
                    }
                    Instance::FromExports(exports) => 1 + exports.len() as u64,
                })?;
            }
        }
        Payload::ComponentCanonicalSection(functions) => add(functions.count().into())?,
        Payload::ComponentTypeSection(section) => add(section.count().into())?,
        Payload::CoreTypeSection(section) => add(section.count().into())?,
        _ => {}
    }
    Ok(())
}

/// How many items an instance has, with the instances in it. Stops soon after [`MAX_ITEMS`].
fn instance_items(types: TypesRef<'_>, instance: ComponentInstanceTypeId) -> u64 {
    let mut items = 1;
    let mut unread = vec![instance];
    while let Some(instance) = unread.pop() {
        let exports = &types[instance].exports;
        items += exports.len() as u64;
        if items > MAX_ITEMS {
            break;
        }
        unread.extend(exports.values().filter_map(|export| match export.ty {
            ComponentEntityType::Instance(inner) => Some(inner),
            _ => None,
        }));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(text: &str) -> Result<u64, LoadError> {
        Ok(count(&wat::parse_str(text).unwrap())?.items)
    }

    /// The cost of a function with a parameter and three variables.
    fn cost_of_code(code: &str) -> u64 {
        let text = format!(
            "(component (core module (memory 1) (table 1 funcref)
                (data $data \"abc\") (elem $functions funcref (ref.null func))
                (func (param i32) (local i32 i64 i64) {code})))"
        );
        let cost = count(&wat::parse_str(text).unwrap()).unwrap();
        assert_eq!(cost.code, cost.function);
        cost.function
    }

    /// A component as the toolchain for Rust makes it. It has 9 functions and stays far below.
    #[test]
    fn a_real_module_is_no_problem() {
        let cost = count(streamline_test_module::WASM).unwrap();

        assert!((3_000..5_000).contains(&cost.items), "{cost:?}");
        assert!(cost.function < MAX_FUNCTION_COST / 20, "{cost:?}");
        assert!(cost.code < MAX_CODE_COST / 20, "{cost:?}");
    }

    #[test]
    fn what_a_component_makes_counts_every_time_it_is_made() {
        let once = r#"(component $c (component $e) (instance $i (instantiate $e))
            (export "a" (instance $i)))"#;
        let made = "(instance (instantiate $c))";

        let one = items(&format!("(component {once} {made})")).unwrap();
        let five = items(&format!("(component {once} {})", made.repeat(5))).unwrap();

        // The component makes an instance of nothing and exports it. It counts once as it is read.
        assert_eq!((one, five), (2 + 3, 2 + 5 * 3));
    }

    /// Tools that put components together do this. What the inner one gets can be bigger than it
    /// says, so that counts for all that it does.
    #[test]
    fn an_instance_that_is_handed_in_counts_for_all_that_the_component_does() {
        let text = r#"(component
            (component $c (import "i" (instance $i)) (export "a" (instance $i)))
            (instance $empty)
            (instance $big (export "a" (instance $empty)) (export "b" (instance $empty)))
            (instance (instantiate $c (with "i" (instance $big)))))"#;

        // The inner one has 3: the type of what it gets, the import and the export. The empty
        // instance is 1 and the big one 3. Handing in the big one is 3 again, and then the inner
        // one with its instance counts 3 times.
        assert_eq!(items(text).unwrap(), 3 + 1 + 3 + 3 + 3 * (3 + 1));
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
            let refused = items(text);

            assert!(matches!(refused, Err(LoadError::TooComplex(_))), "{text}");
        }
    }

    #[test]
    fn a_function_costs_its_branches_times_its_values() {
        let without_branches = "(local.set 1 (i32.add (local.get 0) (local.get 0)))";
        let branch = "(if (local.get 0) (then))";

        // 4 variables, 2 values on the stack at most, and 50.
        assert_eq!(cost_of_code(without_branches), 56);
        assert_eq!(cost_of_code(&without_branches.repeat(100)), 56);
        // One value on the stack less.
        assert_eq!(cost_of_code(&branch.repeat(10)), 11 * 55);
    }

    #[test]
    fn what_wasmtime_makes_branches_of_counts() {
        let get = "(local.get 0)";
        let ranges = format!("{get} {get} {get}");

        for (code, branches) in [
            ("(block)".to_owned(), 1),
            ("(loop)".to_owned(), 1),
            (format!("(if {get} (then) (else (nop)))"), 2),
            ("(br 0)".to_owned(), 1),
            (format!("(br_if 0 {get})"), 1),
            (format!("(br_table 0 0 0 0 {get})"), 1),
            (format!("(call_indirect {get})"), 1),
            (format!("(return_call_indirect {get})"), 1),
            (format!("(memory.fill {ranges})"), 1),
            (format!("(memory.copy {ranges})"), 1),
            (format!("(memory.init $data {ranges})"), 1),
            (format!("(drop (table.get 0 {get}))"), 1),
            (format!("(table.set 0 {get} (ref.null func))"), 1),
            (format!("(table.copy {ranges})"), 5),
            (format!("(table.init $functions {ranges})"), 5),
            (format!("(table.fill 0 {get} (ref.null func) {get})"), 5),
            (format!("(drop (table.grow 0 (ref.null func) {get}))"), 5),
        ] {
            // Always three values on the stack at most, so only the branches differ.
            let cost = cost_of_code(&format!("{ranges} drop drop drop {code}"));

            assert_eq!(cost, (1 + branches) * (4 + 3 + 50), "{code}");
        }
    }

    /// A value can wait on the stack for as long as one in a variable.
    #[test]
    fn values_that_stay_on_the_stack_count() {
        let push = "(i32.mul (local.get 0) (local.get 0))".repeat(200);
        let branches = "(if (local.get 0) (then))".repeat(100);
        let drop = "drop ".repeat(200);

        let cost = cost_of_code(&format!("{push} {branches} {drop}"));

        assert_eq!(cost, 101 * (4 + 201 + 50));
    }

    #[test]
    fn many_functions_that_are_fine_can_be_too_much_together() {
        let branches = "(if (local.get 0) (then))".repeat(5_000);
        let function = format!(
            "(func (param i32) (local {}) {branches})",
            "i64 ".repeat(600)
        );
        let module = |functions: usize| {
            let text = format!("(component (core module {}))", function.repeat(functions));
            check(&wat::parse_str(text).unwrap())
        };

        assert!(module(30).is_ok());
        assert!(matches!(module(31), Err(LoadError::TooComplex(_))));
    }
}
