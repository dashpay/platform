//! Names the integer types of a document schema written for protocol version 15 and below.
//!
//! Through protocol version 15 an integer property is `"type": "integer"`, and the type it is
//! stored as is read off its bounds: the narrowest type that holds its `minimum` and
//! `maximum` (or the integers of its `enum`) in a contract whose config sets
//! `sizedIntegerTypes`, and a 64-bit signed integer in any other. From protocol version 16 a
//! property names the type (`"type": "u16"`), a typed definition holds the name, and nothing
//! is read off the bounds.
//!
//! [`DocumentType::schema_naming_integer_types`] rewrites a schema of the first kind into
//! one of the second: each `"type": "integer"` of a value that is stored becomes the name of
//! the type the schema parser gave it, so the document type the rewritten schema builds is
//! the one the schema built before. Nobody edits a contract by hand for it, and a node does
//! it itself for the contracts it holds: the rewrite of stored contracts to typed definitions
//! at the first block of protocol version 16, and the system contracts, whose sources serve
//! every protocol version.
//!
//! What is rewritten is what a document type stores: its properties, the members of an
//! object at any depth, the elements of a typed array (`items`), and the contract's `$defs`,
//! each a property schema. A `contains` stores nothing, so an `integer` inside one stays the
//! whole number of any size it always was. Nothing else of a schema is read as a schema: a
//! `type` inside an `enum`, a `const`, an example or a reference is left as it is.

use crate::data_contract::document_type::definition::v0::property::{
    referred_definition_name, ValueType,
};
use crate::data_contract::document_type::property::find_integer_type_for_subschema_value;
use crate::data_contract::document_type::property_names::{
    ITEMS, PROPERTIES, REF, REFERS_TO, TYPE,
};
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DefinitionName;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// The `type` of a property that says a whole number and names no type it is stored as.
const INTEGER: &str = "integer";

/// The key of a `refersTo` that makes its property a key id, stored in 32 bits whatever its
/// contract's `sizedIntegerTypes` says.
const IDENTITY_PROPERTY: &str = "identityProperty";

impl DocumentType {
    /// `schema`, a document schema as a contract holds it, with each `"type": "integer"` of a
    /// value its document type stores naming the integer type the schema parser of protocol
    /// version 15 stores it as, in a contract whose config sets `sizedIntegerTypes` to
    /// `sized_integer_types` and whose `$defs` are `schema_defs`. `None` where the schema
    /// holds no such `type`: there is nothing to rewrite.
    ///
    /// The contract's `$defs` are read, not rewritten, for a `type` written beside a `$ref`:
    /// the parser stores such a property as the schema the `$ref` names, so that schema's
    /// type is the one named. [`Self::schema_defs_naming_integer_types`] rewrites the `$defs`
    /// themselves.
    ///
    /// Refuses a schema nested deeper than `platform_version` registers one, and a property
    /// whose bounds the parser reads no type from (a `minimum` that is no 64-bit integer),
    /// which builds no document type either.
    pub fn schema_naming_integer_types(
        schema: &Value,
        schema_defs: Option<&BTreeMap<DefinitionName, Value>>,
        sized_integer_types: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Option<Value>, ProtocolError> {
        within_registered_depth(schema, platform_version)?;
        let naming = Naming {
            schema_defs,
            sized_integer_types,
        };
        let mut named = schema.clone();
        let mut changed = false;
        if let Some(properties) = member_mut(&mut named, PROPERTIES) {
            changed = naming.name_members(properties)?;
        }
        Ok(changed.then_some(named))
    }

    /// `schema_defs`, a contract's `$defs`, each a property schema, rewritten as
    /// [`Self::schema_naming_integer_types`] rewrites the properties of a document schema.
    /// `None` where no definition holds a `"type": "integer"` to name.
    pub fn schema_defs_naming_integer_types(
        schema_defs: &BTreeMap<DefinitionName, Value>,
        sized_integer_types: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Option<BTreeMap<DefinitionName, Value>>, ProtocolError> {
        for definition in schema_defs.values() {
            within_registered_depth(definition, platform_version)?;
        }
        let naming = Naming {
            schema_defs: Some(schema_defs),
            sized_integer_types,
        };
        let mut named = schema_defs.clone();
        let mut changed = false;
        for definition in named.values_mut() {
            changed |= naming.name_schema(definition, Read::AsADefinition)?;
        }
        Ok(changed.then_some(named))
    }
}

/// Refuses `schema` when it nests deeper than a schema `platform_version` registers, which
/// bounds the walk that names its integer types.
fn within_registered_depth(
    schema: &Value,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    let max_depth = usize::from(
        platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .max_depth,
    );
    match schema.first_depth_exceeding(max_depth) {
        Some(depth) => Err(ProtocolError::DataContractError(
            DataContractError::InvalidContractStructure(format!(
                "a schema nests {depth} values deep, past the maximum of {max_depth}"
            )),
        )),
        None => Ok(()),
    }
}

/// The value of the last `key` entry of the map `value`, to rewrite: the entry every reader
/// of a schema takes where a key is written twice. `None` where `value` is no map or has no
/// such entry.
fn member_mut<'v>(value: &'v mut Value, key: &str) -> Option<&'v mut Value> {
    let Value::Map(entries) = value else {
        return None;
    };
    entries
        .iter_mut()
        .rev()
        .find(|(name, _)| name.as_text() == Some(key))
        .map(|(_, member)| member)
}

/// [`member_mut`], to read.
fn member<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    let Value::Map(entries) = value else {
        return None;
    };
    entries
        .iter()
        .rev()
        .find(|(name, _)| name.as_text() == Some(key))
        .map(|(_, member)| member)
}

/// Where the schema parser reads a schema it gives a type to.
#[derive(Clone, Copy, PartialEq)]
enum Read {
    /// As a property, a member of an object or the elements of a typed array: beside a
    /// `$ref` the parser reads the definition the `$ref` names in its place.
    AsAProperty,
    /// As a definition of the contract, read in the place of the property whose `$ref`
    /// names it: the parser reads its own keywords, and follows no `$ref` of its own.
    AsADefinition,
}

/// How the integer types of one contract's schemas are named.
struct Naming<'a> {
    /// The contract's `$defs`, which a `$ref` names.
    schema_defs: Option<&'a BTreeMap<DefinitionName, Value>>,
    /// The contract's `sizedIntegerTypes`.
    sized_integer_types: bool,
}

impl Naming<'_> {
    /// Names the integer types of each schema of `properties`, the value of a `properties`
    /// keyword. Says whether any was named.
    fn name_members(&self, properties: &mut Value) -> Result<bool, ProtocolError> {
        let Value::Map(members) = properties else {
            return Ok(false);
        };
        let mut changed = false;
        for (_, member) in members.iter_mut() {
            changed |= self.name_schema(member, Read::AsAProperty)?;
        }
        Ok(changed)
    }

    /// Names the integer types of `property`, a property schema read as `read`, and of the
    /// schemas it holds that are stored: an object's members and a typed array's elements.
    /// Says whether any was named. Recursive, one level per object or array of the schema,
    /// which the caller has held to the depth a schema registers.
    fn name_schema(&self, property: &mut Value, read: Read) -> Result<bool, ProtocolError> {
        let mut changed = false;
        if member(property, TYPE).and_then(Value::as_text) == Some(INTEGER) {
            let name = self.integer_type_of(property, read)?.name();
            if let Some(declared) = member_mut(property, TYPE) {
                *declared = Value::Text(name.to_string());
                changed = true;
            }
        }
        if let Some(members) = member_mut(property, PROPERTIES) {
            changed |= self.name_members(members)?;
        }
        if let Some(items) = member_mut(property, ITEMS) {
            changed |= self.name_schema(items, Read::AsAProperty)?;
        }
        // A `contains` stores nothing: it is left as it is
        Ok(changed)
    }

    /// The integer type `property`, a schema of `"type": "integer"` read as `read`, is stored
    /// as. Read as a property beside a `$ref` that names a definition of the contract which
    /// is itself an integer, that is the type the definition's own keywords give: the parser
    /// reads the definition in the property's place, and follows no `$ref` the definition
    /// holds in turn. A definition is named the same way, by its own keywords, so the
    /// property that refers to it and the definition name one type.
    fn integer_type_of(&self, property: &Value, read: Read) -> Result<ValueType, ProtocolError> {
        let referred = match read {
            Read::AsAProperty => self.referred_integer(property),
            Read::AsADefinition => None,
        };
        self.integer_type_of_its_own(referred.unwrap_or(property))
    }

    /// The definition of the contract the `$ref` of `property` names, where that definition
    /// is an integer: one step, as the parser takes it.
    fn referred_integer<'v>(&'v self, property: &'v Value) -> Option<&'v Value> {
        let reference = member(property, REF).and_then(Value::as_text)?;
        let referred = self
            .schema_defs?
            .get(referred_definition_name(reference)?)?;
        member(referred, TYPE)
            .and_then(Value::as_text)
            .is_some_and(|declared| {
                declared == INTEGER || ValueType::integer_type_named(declared).is_some()
            })
            .then_some(referred)
    }

    /// The integer type the keywords of `property` itself give it, as the schema parser of
    /// protocol version 15 reads them.
    fn integer_type_of_its_own(&self, property: &Value) -> Result<ValueType, ProtocolError> {
        // A schema that names its type already is stored as that type
        if let Some(named) = member(property, TYPE)
            .and_then(Value::as_text)
            .and_then(ValueType::integer_type_named)
        {
            return Ok(named);
        }
        // A key id is stored in 32 bits whatever the contract's `sizedIntegerTypes` says
        let is_key_id = member(property, REFERS_TO)
            .is_some_and(|reference| member(reference, IDENTITY_PROPERTY).is_some());
        if is_key_id {
            return Ok(ValueType::U32);
        }
        if !self.sized_integer_types {
            return Ok(ValueType::I64);
        }
        let keywords = property
            .to_btree_ref_string_map()
            .map_err(ProtocolError::ValueError)?;
        find_integer_type_for_subschema_value(&keywords)?
            .integer_type_name()
            .ok_or_else(|| {
                ProtocolError::DataContractError(DataContractError::InvalidContractStructure(
                    "the bounds of an integer property give it no integer type a schema names"
                        .to_string(),
                ))
            })
    }
}

#[cfg(test)]
mod tests;
