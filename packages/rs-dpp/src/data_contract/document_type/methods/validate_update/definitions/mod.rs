//! Document type update validation for a contract held as typed definitions: the result
//! generation 2 gives on the schemas the definitions write back to, with no schema read.
//!
//! Most of generation 2, and of generation 1 it ends with, compares the parsed document types,
//! and those rules are the ones run here, each called as its generation calls it and in the
//! same order. Three steps read a type as it is written, and each has a form here that reads
//! the definition the type was built from:
//!
//! * the `required` lists an object keeps
//!   ([`DocumentTypeRef::validate_required_lists_kept_of_definitions`]);
//! * the requiredness of the members an update adds, for the objects holding one
//!   ([`DocumentTypeRef::validate_member_requiredness_kept_of_definitions`]);
//! * the comparison of what the two types declare, keyword by keyword
//!   ([`schema_compatibility`]), where generation 1 compares the two schemas.
//!
//! No version table selects this yet: the format a contract is stored in decides when the
//! stored contract is held as definitions, and the change of that format wires it.

mod schema_compatibility;

use super::common::UpdateValidationOptions;
use crate::consensus::basic::data_contract::IncompatibleDocumentTypeSchemaError;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::definition::{
    DocumentTypeDefinition, DocumentTypeDefinitionV0,
};
use crate::data_contract::document_type::DocumentTypeRef;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use schema_compatibility::incompatible_document_type_changes;

impl DocumentTypeRef<'_> {
    /// Verifies that the update of this document type to `new_document_type` is valid, as
    /// [`Self::validate_update`] generation 2 does, for two types held as the definitions they
    /// were built from: `definition` this type's, `new_definition` the new type's.
    /// `new_contract_version` is the version the updated contract will have.
    pub(in crate::data_contract) fn validate_update_from_definitions(
        &self,
        definition: &DocumentTypeDefinition,
        new_document_type: DocumentTypeRef,
        new_definition: &DocumentTypeDefinition,
        new_contract_version: u32,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let DocumentTypeDefinition::V0(definition) = definition;
        let DocumentTypeDefinition::V0(new_definition) = new_definition;

        // The steps of generation 2
        let result = self.validate_erasure_and_sum_width_kept(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_member_order_kept(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_required_lists_kept_of_definitions(
            definition,
            new_document_type,
            new_definition,
        );

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_member_requiredness_kept_of_definitions(
            new_document_type,
            new_definition,
            new_contract_version,
        );

        if !result.is_valid() {
            return Ok(result);
        }

        // The steps of generation 1, which generation 2 ends with
        let options = UpdateValidationOptions {
            allow_history_delete_repair: self.documents_keep_history()
                && new_document_type.documents_keep_history()
                && self.documents_can_be_deleted()
                && !new_document_type.documents_can_be_deleted(),
        };
        let result = self.validate_config_with_options(new_document_type, &options);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_moderator_abilities_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_documents_ttl_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_retracted_when_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_deleted_only_when_consumed_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_generated_from_additions(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_index_definitions_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_byte_array_encoding_stability(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_integer_encoding_stability(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_typed_array_element_encoding_stability(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_indexed_array_bounds_on_expiring_type(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_required_fields_update(new_document_type, new_contract_version);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_immutable_fields_update(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_action_fees_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_token_costs_unchanged(new_document_type);

        if !result.is_valid() {
            return Ok(result);
        }

        self.validate_definition_compatibility(definition, new_definition, &options)
    }

    /// What `validate_schema_with_options` is to two schemas: every change from `definition`
    /// to `new_definition` that the schema comparison refuses, as the error it refuses it
    /// with. The parsed flags already admitted the one change of `canBeDeleted` that
    /// `options` names, so the keyword is left out of the comparison then.
    fn validate_definition_compatibility(
        &self,
        definition: &DocumentTypeDefinitionV0,
        new_definition: &DocumentTypeDefinitionV0,
        options: &UpdateValidationOptions,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        // All good if the definition is the same
        if definition == new_definition {
            return Ok(SimpleConsensusValidationResult::new());
        }

        let errors = incompatible_document_type_changes(
            definition,
            new_definition,
            options.allow_history_delete_repair,
        )?
        .into_iter()
        .map(|operation| {
            IncompatibleDocumentTypeSchemaError::new(
                self.name().clone(),
                operation.name,
                operation.path,
            )
            .into()
        })
        .collect();

        Ok(SimpleConsensusValidationResult::new_with_errors(errors))
    }
}
