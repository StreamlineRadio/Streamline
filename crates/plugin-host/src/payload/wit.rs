//! Types as the description of an interface has them, in the text of a WIT file.

use wit_parser::{Function, Resolve, Type, TypeDefKind};

use super::{Kind, NOT_PLAIN, Names, Shape, Signature, TypeReader};

/// How deep a type may be in others. What a type stands for counts too.
const MAX_TYPE_DEPTH: usize = 32;

impl TypeReader {
    pub(crate) fn wit_signature(
        &mut self,
        wit: &Resolve,
        function: &Function,
    ) -> Result<Signature, String> {
        let parameters = function.params.iter();
        Ok(Signature {
            parameters: self.names(
                parameters.map(|parameter| (parameter.name.as_str(), parameter.ty)),
                |types, ty| types.wit_shape(wit, ty, 0),
            )?,
            result: self.optional_wit_shape(wit, function.result, 0)?,
        })
    }

    /// The fields of a record.
    pub(crate) fn wit_fields(&mut self, wit: &Resolve, ty: Type) -> Result<Names<Shape>, String> {
        match self.wit_shape(wit, ty, 0)?.kind {
            Kind::Record(fields) => Ok(fields),
            _ => Err("it has to be a record".to_owned()),
        }
    }

    /// The cases of a variant.
    pub(crate) fn wit_cases(
        &mut self,
        wit: &Resolve,
        ty: Type,
    ) -> Result<Names<Option<Shape>>, String> {
        match self.wit_shape(wit, ty, 0)?.kind {
            Kind::Variant(cases) => Ok(cases),
            _ => Err("it has to be a variant".to_owned()),
        }
    }

    fn wit_shape(&mut self, wit: &Resolve, ty: Type, depth: usize) -> Result<Shape, String> {
        if depth >= MAX_TYPE_DEPTH {
            return Err(format!(
                "its types are more than {MAX_TYPE_DEPTH} deep in each other"
            ));
        }
        self.take_part()?;
        let depth = depth + 1;
        let kind = match ty {
            Type::Bool => Kind::Bool,
            Type::S8 => Kind::S8,
            Type::U8 => Kind::U8,
            Type::S16 => Kind::S16,
            Type::U16 => Kind::U16,
            Type::S32 => Kind::S32,
            Type::U32 => Kind::U32,
            Type::S64 => Kind::S64,
            Type::U64 => Kind::U64,
            Type::F32 => Kind::Float32,
            Type::F64 => Kind::Float64,
            Type::Char => Kind::Char,
            Type::String => Kind::String,
            Type::ErrorContext => return Err(NOT_PLAIN.to_owned()),
            Type::Id(id) => match &wit.types[id].kind {
                TypeDefKind::Type(ty) => return self.wit_shape(wit, *ty, depth),
                TypeDefKind::List(item) => Kind::List(Box::new(self.wit_shape(wit, *item, depth)?)),
                TypeDefKind::Map(key, value) => Kind::Map(Box::new([
                    self.wit_shape(wit, *key, depth)?,
                    self.wit_shape(wit, *value, depth)?,
                ])),
                TypeDefKind::Record(record) => Kind::Record(
                    self.names(
                        record
                            .fields
                            .iter()
                            .map(|field| (field.name.as_str(), field.ty)),
                        |types, ty| types.wit_shape(wit, ty, depth),
                    )?,
                ),
                TypeDefKind::Tuple(tuple) => Kind::Tuple(
                    tuple
                        .types
                        .iter()
                        .map(|ty| self.wit_shape(wit, *ty, depth))
                        .collect::<Result<_, _>>()?,
                ),
                TypeDefKind::Variant(variant) => Kind::Variant(
                    self.names(
                        variant
                            .cases
                            .iter()
                            .map(|case| (case.name.as_str(), case.ty)),
                        |types, ty| types.optional_wit_shape(wit, ty, depth),
                    )?,
                ),
                TypeDefKind::Enum(cases) => Kind::Enum(self.names(
                    cases.cases.iter().map(|case| (case.name.as_str(), ())),
                    |_, ()| Ok(()),
                )?),
                TypeDefKind::Option(inside) => {
                    Kind::Option(Box::new(self.wit_shape(wit, *inside, depth)?))
                }
                TypeDefKind::Result(result) => Kind::Result(Box::new([
                    self.optional_wit_shape(wit, result.ok, depth)?,
                    self.optional_wit_shape(wit, result.err, depth)?,
                ])),
                TypeDefKind::Flags(flags) => Kind::Flags(self.names(
                    flags.flags.iter().map(|flag| (flag.name.as_str(), ())),
                    |_, ()| Ok(()),
                )?),
                TypeDefKind::Resource
                | TypeDefKind::Handle(_)
                | TypeDefKind::FixedLengthList(..)
                | TypeDefKind::Future(_)
                | TypeDefKind::Stream(_)
                | TypeDefKind::Unknown => return Err(NOT_PLAIN.to_owned()),
            },
        };
        Ok(Shape::new(kind))
    }

    fn optional_wit_shape(
        &mut self,
        wit: &Resolve,
        ty: Option<Type>,
        depth: usize,
    ) -> Result<Option<Shape>, String> {
        ty.map(|ty| self.wit_shape(wit, ty, depth)).transpose()
    }
}
