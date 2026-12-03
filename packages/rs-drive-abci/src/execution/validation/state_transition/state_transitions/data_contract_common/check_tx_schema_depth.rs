//! The schema depth check `check_tx` runs before the non-validating parse of a contract.

use crate::execution::validation::state_transition::ValidationMode;
use dpp::data_contract::document_type::schema::validate_max_depth;
use dpp::data_contract::document_type::DocumentType;
use dpp::data_contract::serialized_version::{
    DataContractInSerializationFormat, SchemasForDepthCheck,
};
use dpp::platform_value::Value;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;

/// In `check_tx` and `recheck_tx`, runs the schema depth check over every document type of
/// `contract`, returning its first consensus error as the parse would. The non-validating parse
/// skips the check, and a `$defs` graph reaching one definition along many paths expands
/// exponentially there.
///
/// Mempool only: block execution runs the same check first under full validation, so this
/// refuses nothing a block accepts. Generation 0 of the check is itself exponential on such a
/// graph, so it runs from generation 1 only.
///
/// The block checks the schema with its property type shorthands rewritten into the long form
/// they stand for (`DocumentType::expand_property_type_shorthands`, protocol version 14), and the
/// check resolves every `$ref`, so a reference to a keyword only the long form writes resolves
/// there. This checks the same rewritten schema and definitions. Without full validation the
/// rewrite refuses nothing: a shorthand the block refuses is left as sent here.
///
/// A contract carried as typed definitions (format version 3, protocol version 16) is walked
/// from its definitions, as a block walks it
/// ([`DataContractInSerializationFormat::first_definition_depth_error`]): each document type's
/// definition with the contract's definitions, and for a contract of tokens alone with non-empty
/// `$defs` the schema a first document type would be checked with.
pub(in crate::execution) fn validate_document_schemas_depth_for_check_tx(
    contract: &DataContractInSerializationFormat,
    validation_mode: ValidationMode,
    platform_version: &PlatformVersion,
) -> Result<(), ProtocolError> {
    if !matches!(
        validation_mode,
        ValidationMode::CheckTx | ValidationMode::RecheckTx
    ) {
        return Ok(());
    }
    let depth_check_version = platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_max_depth;
    if depth_check_version < 1 {
        return Ok(());
    }

    // A contract carried as typed definitions (format version 3) is walked from them, as a block
    // walks it, without reading the schemas they write back to
    if contract.document_definitions().is_some() {
        return match contract.first_definition_depth_error(platform_version)? {
            Some(error) => Err(ProtocolError::ConsensusError(Box::new(error))),
            None => Ok(()),
        };
    }

    // The raw schemas and `$defs` of format versions 0 and 1, or those the definitions of format
    // version 3 write back to, which a block checks too. A definition that does not write back
    // is refused here with the error the block gives it
    let SchemasForDepthCheck {
        document_schemas,
        schema_defs: carried_schema_defs,
    } = contract.schemas_for_depth_check(platform_version)?;
    let expanded_schema_defs = carried_schema_defs
        .as_deref()
        .map(|defs| {
            DocumentType::expand_schema_defs_property_type_shorthands(defs, false, platform_version)
        })
        .transpose()?
        .flatten();
    let schema_defs = match expanded_schema_defs {
        Some(defs) => Some(Value::from(defs)),
        None => carried_schema_defs
            .as_deref()
            .map(|defs| Value::from(defs.clone())),
    };
    for schema in document_schemas.values() {
        let schema =
            DocumentType::expand_property_type_shorthands(schema, false, platform_version)?
                .unwrap_or_else(|| schema.clone());
        let root_schema =
            DocumentType::enrich_with_base_schema(schema, schema_defs.clone(), platform_version)?;
        let result = validate_max_depth(&root_schema, platform_version)?;
        if let Some(error) = result.errors.into_iter().next() {
            return Err(ProtocolError::ConsensusError(Box::new(error)));
        }
    }
    // A contract of tokens alone carried as definitions has no document schema above, and a
    // block walks its `$defs` in the schema a first document type would be checked with: this
    // walks the same schema. Billing is the block's
    if let Some(root_schema) = contract.definitions_schema_for_depth_check(platform_version)? {
        let result = validate_max_depth(&root_schema, platform_version)?;
        if let Some(error) = result.errors.into_iter().next() {
            return Err(ProtocolError::ConsensusError(Box::new(error)));
        }
    }
    Ok(())
}
