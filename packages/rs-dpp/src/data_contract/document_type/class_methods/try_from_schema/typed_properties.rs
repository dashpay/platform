//! The properties of a document type read from its typed definition.
//!
//! What stands here stands where `parse_document_properties` reads the schema: which
//! properties the type has and in what order, and which of them, at any depth, are required or
//! transient. Each property is still built from the schema the definition writes back for it,
//! which the first function here hands over beside the property's name.

use crate::data_contract::document_type::class_methods::consensus_or_protocol_value_error;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::v0::support::SortedMap;
use crate::data_contract::document_type::definition::DocumentTypeDefinitionV0;
use crate::data_contract::document_type::property_names;
use crate::ProtocolError;
use platform_value::Value;
use std::collections::BTreeSet;

/// What a document type is built from when it is built from its typed definition: the
/// definition, and the definitions of its contract (`$defs`), which a property may refer to.
#[derive(Clone, Copy)]
pub(in crate::data_contract::document_type::class_methods) struct TypedSource<'a> {
    /// The definition of the document type.
    pub(in crate::data_contract::document_type::class_methods) definition:
        &'a DocumentTypeDefinitionV0,
    /// The definitions of the contract, by name.
    pub(in crate::data_contract::document_type::class_methods) definitions:
        Option<&'a SortedMap<Property>>,
}

/// A top-level property in the order of the positions: its name, the position it declares, and
/// the schema the definition writes back for it.
pub(super) type PositionedProperty<'a> = (String, u64, &'a Value);

/// The top-level properties in the order of their positions, those at the same position in the
/// order they are declared, as `Value::inner_optional_index_map` orders the properties of a
/// schema. `schema_map` is the schema the definition writes back.
///
/// A property without a position is refused with the error the reader of a schema gives, in the
/// order it meets them: the first one declared.
pub(super) fn in_position_order<'a>(
    definition: &DocumentTypeDefinitionV0,
    schema_map: &'a [(Value, Value)],
) -> Result<Vec<PositionedProperty<'a>>, ProtocolError> {
    // The schema is written from the definition, property by property in the order they are
    // declared: the two are read side by side
    let mut written_properties =
        Value::get_optional_from_map(schema_map, property_names::PROPERTIES)
            .and_then(Value::as_map)
            .into_iter()
            .flatten();
    let not_the_written_schema = |name: &str| {
        ProtocolError::CorruptedCodeExecution(format!(
            "the schema written from a definition does not hold the property \"{name}\" where \
             the definition declares it"
        ))
    };
    let mut ordered = Vec::with_capacity(definition.properties.len());
    for (name, property) in definition.properties.iter() {
        let written = match written_properties.next() {
            Some((written_name, written)) if written_name.as_text() == Some(name) => written,
            _ => return Err(not_the_written_schema(name)),
        };
        let position = match property.position {
            Some(position) => position,
            // The schema written back holds no position either: its reader's refusal
            None => written
                .get_integer::<u64>(property_names::POSITION)
                .map_err(consensus_or_protocol_value_error)?,
        };
        ordered.push((name.to_string(), position, written));
    }
    if let Some((written_name, _)) = written_properties.next() {
        return Err(not_the_written_schema(
            written_name
                .as_text()
                .unwrap_or("of another kind than a name"),
        ));
    }
    // Stable, as the reader's sort of a schema's properties is
    ordered.sort_by_key(|(_, position, _)| *position);
    Ok(ordered)
}

/// The properties the type requires, at any depth: the names its `required` lists, and those
/// the `required` of each object lists, written `object.member`. As
/// `Value::inner_recursive_optional_array_of_strings` collects them from a schema, an object
/// reached through a `$ref` or held by a list is not looked into.
pub(super) fn required_fields(definition: &DocumentTypeDefinitionV0) -> BTreeSet<String> {
    let mut required: BTreeSet<String> = definition.required.iter().flatten().cloned().collect();
    for (name, property) in definition.properties.iter() {
        required_members(&format!("{name}."), property, &mut required);
    }
    required
}

fn required_members(prefix: &str, property: &Property, required: &mut BTreeSet<String>) {
    required.extend(
        property
            .required
            .iter()
            .flatten()
            .map(|name| format!("{prefix}{name}")),
    );
    for (name, member) in property
        .properties
        .iter()
        .flat_map(|members| members.iter())
    {
        required_members(&format!("{prefix}{name}."), &member.0, required);
    }
}

/// The properties the type does not store with a document (`transient`). Only the document
/// type lists any: an object of a definition has no such keyword.
pub(super) fn transient_fields(definition: &DocumentTypeDefinitionV0) -> BTreeSet<String> {
    definition.transient.iter().flatten().cloned().collect()
}
