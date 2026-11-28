//! Generation 3 of document type update validation: generation 2, then the permission rules.
//!
//! A type's permissions are frozen: an update can neither add, remove nor change a rule, nor
//! give `permissions` to a type that has none or take them from one that has. Generation 2
//! runs first, so a change to the keyword reaches the schema differ, which freezes
//! `permissions` and reports every change at its own path. The parsed rules, with the roles
//! they name, are compared after it, so that no change the differ cannot see (a role whose
//! declaration parses differently) passes either.

use crate::consensus::state::data_contract::document_type_update_error::DocumentTypeUpdateError;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DocumentTypeRef<'_> {
    #[inline(always)]
    pub(super) fn validate_update_v3(
        &self,
        new_document_type: DocumentTypeRef,
        new_contract_version: u32,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let result =
            self.validate_update_v2(new_document_type, new_contract_version, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }
        if self.permissions() != new_document_type.permissions() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                DocumentTypeUpdateError::new(
                    self.data_contract_id(),
                    self.name(),
                    "document type can not change its permissions: its rules and the roles \
                     they name are fixed when it is created",
                )
                .into(),
            ));
        }
        Ok(result)
    }
}
