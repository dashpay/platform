//! Every case here is checked both ways: as a definition, by this module, and as the schema
//! the definition writes back to, by the schema check. The two must give the same verdict.

use super::super::native_schema;
use super::check_document_type_definition;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::DocumentType;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;

/// The name of the document type every case is checked as.
pub(super) const NAME: &str = "note";

/// Checks the document type `schema` declares, with the contract's `defs`, as a definition
/// and as the schema the definition writes back to, and requires the same verdict of both.
/// Returns the verdict on the definition. Panics on a schema that does not read as a
/// definition: such a case is made with [`checked_definition_both_ways`].
pub(super) fn checked_both_ways(
    schema: JsonValue,
    defs: Option<JsonValue>,
) -> Result<(), ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let definition =
        DocumentTypeDefinition::try_from_schema(&Value::from(schema), platform_version)
            .expect("expected the schema to read as a definition");
    let definitions = defs.map(|defs| {
        let defs: BTreeMap<String, Value> = Value::from(defs)
            .into_btree_string_map()
            .expect("expected the definitions to be an object");
        SchemaDefinitions::try_from_schema_defs(&defs, platform_version)
            .expect("expected the definitions to read as definitions")
    });
    checked_definition_both_ways(&definition, definitions.as_ref())
}

/// [`checked_both_ways`] of a definition in hand, for a value no schema reads to.
pub(super) fn checked_definition_both_ways(
    definition: &DocumentTypeDefinition,
    definitions: Option<&SchemaDefinitions>,
) -> Result<(), ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let schema = definition
        .to_schema(platform_version)
        .expect("expected the definition to write a schema");
    let schema_defs = definitions.map(|definitions| {
        definitions
            .to_schema_defs(platform_version)
            .expect("expected the definitions to write their schemas")
    });
    let root = DocumentType::enrich_with_base_schema(
        schema,
        schema_defs.map(Value::from),
        platform_version,
    )
    .expect("expected the written schema to take the base schema");
    let as_schema = native_schema::check_document_type_schema(&root, platform_version);
    let DocumentTypeDefinition::V0(definition) = definition;
    let as_definition = check_document_type_definition(
        NAME,
        definition,
        definitions.map(|SchemaDefinitions::V0(definitions)| definitions),
        platform_version,
    );
    assert_eq!(
        as_schema.is_ok(),
        as_definition.is_ok(),
        "the definition and the schema it writes back to are judged differently\n\
         as a schema: {as_schema:?}\nas a definition: {as_definition:?}"
    );
    as_definition
}
