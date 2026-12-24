use wasmtime::component::{Type, Val};

/// Whether the value has the type. wasmtime checks it too, but only while it writes the value to
/// the memory of the module, and gives up on the instance when it doesn't fit.
///
/// Interfaces between modules have plain data only (ADR 0002), so a handle never fits.
///
/// This looks through the whole type for every value. The commands of modules are checked by their
/// [`Signature`](crate::payload::Signature), which doesn't.
pub(crate) fn fits(ty: &Type, value: &Val) -> bool {
    match (ty, value) {
        (Type::Bool, Val::Bool(_))
        | (Type::S8, Val::S8(_))
        | (Type::U8, Val::U8(_))
        | (Type::S16, Val::S16(_))
        | (Type::U16, Val::U16(_))
        | (Type::S32, Val::S32(_))
        | (Type::U32, Val::U32(_))
        | (Type::S64, Val::S64(_))
        | (Type::U64, Val::U64(_))
        | (Type::Float32, Val::Float32(_))
        | (Type::Float64, Val::Float64(_))
        | (Type::Char, Val::Char(_))
        | (Type::String, Val::String(_)) => true,
        (Type::List(list), Val::List(values)) => {
            let ty = list.ty();
            values.iter().all(|value| fits(&ty, value))
        }
        (Type::FixedLengthList(list), Val::FixedLengthList(values)) => {
            let ty = list.ty();
            values.len() == list.len() as usize && values.iter().all(|value| fits(&ty, value))
        }
        (Type::Map(map), Val::Map(entries)) => {
            let (key_type, value_type) = (map.key(), map.value());
            entries
                .iter()
                .all(|(key, value)| fits(&key_type, key) && fits(&value_type, value))
        }
        (Type::Record(record), Val::Record(values)) => {
            record.fields().len() == values.len()
                && record
                    .fields()
                    .zip(values)
                    .all(|(field, (name, value))| field.name == name && fits(&field.ty, value))
        }
        (Type::Tuple(tuple), Val::Tuple(values)) => {
            tuple.types().len() == values.len()
                && tuple
                    .types()
                    .zip(values)
                    .all(|(ty, value)| fits(&ty, value))
        }
        (Type::Variant(variant), Val::Variant(name, value)) => variant
            .cases()
            .any(|case| case.name == name && fits_optional(case.ty, value.as_deref())),
        (Type::Enum(cases), Val::Enum(name)) => cases.names().any(|case| case == name),
        (Type::Flags(flags), Val::Flags(names)) => names
            .iter()
            .all(|name| flags.names().any(|flag| flag == name)),
        (Type::Option(option), Val::Option(value)) => value
            .as_deref()
            .is_none_or(|value| fits(&option.ty(), value)),
        (Type::Result(result), Val::Result(value)) => match value {
            Ok(value) => fits_optional(result.ok(), value.as_deref()),
            Err(value) => fits_optional(result.err(), value.as_deref()),
        },
        _ => false,
    }
}

/// A case with a value has to get one, and a case without must not.
fn fits_optional(ty: Option<Type>, value: Option<&Val>) -> bool {
    match (ty, value) {
        (Some(ty), Some(value)) => fits(&ty, value),
        (None, None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use wasmtime::Engine;
    use wasmtime::component::Component;
    use wasmtime::component::types::ComponentItem;

    use super::*;

    /// The parameter types of a function, each written as WAT.
    fn types(texts: &[&str]) -> Vec<Type> {
        let params: String = texts
            .iter()
            .enumerate()
            .map(|(index, text)| format!("(param \"p{index}\" {text})"))
            .collect();
        let wasm = wat::parse_str(format!("(component (import \"f\" (func {params})))")).unwrap();
        let engine = Engine::default();
        let component = Component::from_binary(&engine, &wasm).unwrap();
        let component_type = component.component_type();
        let function = component_type.imports(&engine).next().unwrap().1;
        let ComponentItem::ComponentFunc(function) = function.ty else {
            panic!("it is a function");
        };
        function.params().map(|(_, ty)| ty).collect()
    }

    fn some(value: Val) -> Option<Box<Val>> {
        Some(Box::new(value))
    }

    fn name(text: &str) -> String {
        text.to_owned()
    }

    #[test]
    fn a_value_fits_its_own_type_and_no_other() {
        let types = types(&[
            "bool", "s8", "u8", "s16", "u16", "s32", "u32", "s64", "u64", "float32", "float64",
            "char", "string",
        ]);
        let values = [
            Val::Bool(true),
            Val::S8(1),
            Val::U8(1),
            Val::S16(1),
            Val::U16(1),
            Val::S32(1),
            Val::U32(1),
            Val::S64(1),
            Val::U64(1),
            Val::Float32(1.0),
            Val::Float64(1.0),
            Val::Char('1'),
            Val::String(name("1")),
        ];
        assert_eq!(types.len(), values.len());

        for (index, ty) in types.iter().enumerate() {
            for (other, value) in values.iter().enumerate() {
                assert_eq!(fits(ty, value), index == other, "{value:?} as {ty:?}");
            }
        }
    }

    #[test]
    fn a_value_with_values_in_it_fits_when_all_of_them_do() {
        let types = types(&[
            "(list u8)",
            "(tuple u8 string)",
            "(option u8)",
            "(result u8 (error string))",
            "(result)",
        ]);
        let [list, tuple, option, result, empty_result] = &types[..] else {
            panic!("five types");
        };
        let (byte, text) = (|| Val::U8(1), || Val::String(name("a")));

        for (ty, value, does_fit) in [
            (list, Val::List(vec![]), true),
            (list, Val::List(vec![byte(), byte()]), true),
            (list, Val::List(vec![byte(), text()]), false),
            (list, Val::Tuple(vec![byte(), byte()]), false),
            (tuple, Val::Tuple(vec![byte(), text()]), true),
            (tuple, Val::Tuple(vec![text(), byte()]), false),
            (tuple, Val::Tuple(vec![byte()]), false),
            (tuple, Val::Tuple(vec![byte(), text(), text()]), false),
            (option, Val::Option(None), true),
            (option, Val::Option(some(byte())), true),
            (option, Val::Option(some(text())), false),
            (option, byte(), false),
            (result, Val::Result(Ok(some(byte()))), true),
            (result, Val::Result(Err(some(text()))), true),
            (result, Val::Result(Ok(some(text()))), false),
            (result, Val::Result(Err(some(byte()))), false),
            (result, Val::Result(Ok(None)), false),
            (empty_result, Val::Result(Ok(None)), true),
            (empty_result, Val::Result(Err(None)), true),
            (empty_result, Val::Result(Err(some(byte()))), false),
        ] {
            assert_eq!(fits(ty, &value), does_fit, "{value:?} as {ty:?}");
        }
    }

    /// WAT wants a name for a type with names in it, so these are read from an instance.
    #[test]
    fn a_value_with_names_fits_when_the_type_has_them() {
        let wasm = wat::parse_str(
            r#"(component (import "i" (instance
                (type $record' (record (field "id" u8) (field "title" string)))
                (export "record" (type $record (eq $record')))
                (type $variant' (variant (case "none") (case "some" u8)))
                (export "variant" (type $variant (eq $variant')))
                (type $enum' (enum "red" "green"))
                (export "enum" (type $enum (eq $enum')))
                (type $flags' (flags "read" "write"))
                (export "flags" (type $flags (eq $flags')))
                (export "f" (func
                    (param "r" $record) (param "v" $variant) (param "e" $enum) (param "f" $flags)))
            )))"#,
        )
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
        let types: Vec<_> = function.params().map(|(_, ty)| ty).collect();
        let [record, variant, one_of, flags] = &types[..] else {
            panic!("four types");
        };
        let id = || (name("id"), Val::U8(1));
        let title = || (name("title"), Val::String(name("a")));
        let case = |case: &str, value| Val::Variant(name(case), value);
        let flag_names = |names: &[&str]| Val::Flags(names.iter().copied().map(name).collect());

        for (ty, value, does_fit) in [
            (record, Val::Record(vec![id(), title()]), true),
            (record, Val::Record(vec![title(), id()]), false),
            (record, Val::Record(vec![id()]), false),
            (record, Val::Record(vec![id(), title(), id()]), false),
            (
                record,
                Val::Record(vec![id(), (name("title"), Val::U8(1))]),
                false,
            ),
            (variant, case("none", None), true),
            (variant, case("some", some(Val::U8(1))), true),
            (variant, case("some", None), false),
            (variant, case("none", some(Val::U8(1))), false),
            (variant, case("other", None), false),
            (one_of, Val::Enum(name("green")), true),
            (one_of, Val::Enum(name("blue")), false),
            (flags, flag_names(&[]), true),
            (flags, flag_names(&["write", "read"]), true),
            (flags, flag_names(&["read", "run"]), false),
        ] {
            assert_eq!(fits(ty, &value), does_fit, "{value:?} as {ty:?}");
        }
    }
}
