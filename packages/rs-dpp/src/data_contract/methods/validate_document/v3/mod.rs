use crate::consensus::basic::document::DocumentFieldMaxSizeExceededError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::{property_at_path, DocumentTypeRef};
use crate::data_contract::DataContract;
use crate::document::{Document, DocumentV0Getters};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;

#[cfg(test)]
mod tests;
mod value_sizes;

use value_sizes::{first_value_larger_than, Declared};

impl DataContract {
    /// Generation 2's checks, with each value of the document held to the size its document
    /// type allows ([`Self::max_document_field_value_size`]) instead of to
    /// `max_field_value_size` whatever the type, and a byte array the type declares measured
    /// as one value whether it arrives as bytes or as a list of bytes (`value_sizes`), where
    /// generation 2 measures a list one element at a time.
    ///
    /// On a type allowed the larger size, the values a moderator's deletion keeps in its
    /// public removal record (`moderatorAbilities.deleteKeepsFields`) are still held to
    /// `max_field_value_size`, measured the same way, checked first: a deletion removes the
    /// document, and what it keeps stays readable.
    #[inline(always)]
    pub(super) fn validate_document_properties_v3(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let max_field_value_size = self.max_document_field_value_size(name, platform_version);
        let ordinary_size = platform_version.system_limits.max_field_value_size;
        let document_type = self.document_type_optional_for_name(name);
        if max_field_value_size > ordinary_size {
            if let Some(document_type) = document_type {
                if let Some(error) = kept_value_over(document_type, &value, ordinary_size) {
                    return Ok(SimpleConsensusValidationResult::new_with_error(error));
                }
            }
        }
        // A name the contract does not have is refused by generation 2 before any value is
        // measured
        let declared = document_type
            .as_ref()
            .map_or(Declared::Other, |document_type| {
                Declared::Object(document_type.properties())
            });
        self.validate_document_properties_v2(
            name,
            value,
            system,
            max_field_value_size,
            |value, size| first_value_larger_than(value, declared, size),
            platform_version,
        )
    }

    #[inline(always)]
    pub(super) fn validate_document_v3(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_document_properties_v3(
            name,
            document.properties().into(),
            &DocumentSystemValues::of_document(document),
            platform_version,
        )
    }

    /// The most bytes one value of a document of the document type `name` may take:
    /// `max_elected_moderated_field_value_size` where an elected moderation team can delete
    /// any document of the type at any time, and `max_field_value_size` for any other type,
    /// or a name the contract does not have.
    ///
    /// The declaration has to allow it
    /// ([`ElectedModerators::moderates_large_document_values`]: the team deletes the type's
    /// documents, somebody moderates the type whenever it can be used, and the owner's
    /// documents are not protected from the team), and the type has to: its documents can be
    /// deleted by moderators however long ago they were last changed
    /// (`moderatorAbilities.deleteWithin` absent), since past a window only a settled
    /// deletion removes one, which the interim cannot make.
    ///
    /// [`ElectedModerators::moderates_large_document_values`]:
    /// crate::data_contract::config::moderation::ElectedModerators::moderates_large_document_values
    fn max_document_field_value_size(&self, name: &str, platform_version: &PlatformVersion) -> u32 {
        let limits = &platform_version.system_limits;
        let declared = self
            .config()
            .moderation()
            .and_then(|moderation| moderation.moderators.elected())
            .is_some_and(|elected| elected.moderates_large_document_values(name));
        let deletable_at_any_time =
            self.document_type_optional_for_name(name)
                .is_some_and(|document_type| {
                    document_type
                        .documents_can_be_deleted_by_moderators_for()
                        .is_none()
                });
        limits
            .max_elected_moderated_field_value_size
            .filter(|_| declared && deletable_at_any_time)
            .unwrap_or(limits.max_field_value_size)
    }
}

/// The refusal of the first value a moderator's deletion of a document of `document_type`
/// keeps (`moderatorAbilities.deleteKeepsFields`, in the type's order) that holds a string or
/// byte array of more than `max_field_value_size` bytes, at any depth, a declared byte array
/// measured as one value in either form (`value_sizes`). A system property kept there
/// (`$createdAt`, say) is not among the document's own properties and is skipped.
fn kept_value_over(
    document_type: DocumentTypeRef,
    properties: &Value,
    max_field_value_size: u32,
) -> Option<ConsensusError> {
    document_type
        .moderator_deletion_kept_fields()
        .iter()
        .find_map(|path| {
            let kept = properties.get_optional_value_at_path(path).ok().flatten()?;
            // Resolved as the removal record resolves the path it keeps
            let declared = property_at_path(document_type.properties(), path)
                .map_or(Declared::Other, |property| {
                    Declared::of(&property.property_type)
                });
            let (_, size) = first_value_larger_than(kept, declared, max_field_value_size)?;
            Some(ConsensusError::BasicError(
                BasicError::DocumentFieldMaxSizeExceededError(
                    DocumentFieldMaxSizeExceededError::new(
                        path.clone(),
                        size as u64,
                        max_field_value_size as u64,
                    ),
                ),
            ))
        })
}
