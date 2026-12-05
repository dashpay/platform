use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::DataContract;
use crate::document::{Document, DocumentV0Getters};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;

#[cfg(test)]
mod tests;

impl DataContract {
    /// Generation 2's checks, with each value of the document held to the size its document
    /// type allows ([`Self::max_document_field_value_size`]) instead of to
    /// `max_field_value_size` whatever the type.
    #[inline(always)]
    pub(super) fn validate_document_properties_v3(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_document_properties_v2(
            name,
            value,
            system,
            self.max_document_field_value_size(name, platform_version),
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
    /// the type's documents and somebody moderates the type whenever it can be used
    /// ([`ElectedModerators::moderates_large_document_values`]), and `max_field_value_size`
    /// for any other type, or a name the contract does not have.
    ///
    /// [`ElectedModerators::moderates_large_document_values`]:
    /// crate::data_contract::config::moderation::ElectedModerators::moderates_large_document_values
    fn max_document_field_value_size(&self, name: &str, platform_version: &PlatformVersion) -> u32 {
        let limits = &platform_version.system_limits;
        let moderated_by_an_elected_team = self
            .config()
            .moderation()
            .and_then(|moderation| moderation.moderators.elected())
            .is_some_and(|elected| elected.moderates_large_document_values(name));
        limits
            .max_elected_moderated_field_value_size
            .filter(|_| moderated_by_an_elected_team)
            .unwrap_or(limits.max_field_value_size)
    }
}
