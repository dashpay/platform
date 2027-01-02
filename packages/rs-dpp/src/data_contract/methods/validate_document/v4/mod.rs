use crate::consensus::basic::value_error::ValueError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::DocumentTypeRef;
use crate::data_contract::DataContract;
use crate::document::{Document, DocumentV0Getters};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;

#[cfg(all(test, feature = "fixtures-and-mocks"))]
mod tests;

impl DataContract {
    /// Generation 3's checks, and after them one more: that each value can be stored. The schema
    /// check reads values as JSON, where `1.0` is an integer and bytes are a list of numbers, so
    /// it passes some that the document serializer refuses. That would be an internal error, and
    /// the document is the writer's mistake.
    #[inline(always)]
    pub(super) fn validate_document_properties_v4(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_document_properties_v3_checks(
            name,
            value,
            system,
            unstorable_value,
            platform_version,
        )
    }

    #[inline(always)]
    pub(super) fn validate_document_v4(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_document_properties_v4(
            name,
            document.properties().into(),
            &DocumentSystemValues::of_document(document),
            platform_version,
        )
    }
}

/// The refusal of the first value of a document that the serializer has no bytes for. A transient
/// one is never stored.
fn unstorable_value(document_type: DocumentTypeRef, properties: &Value) -> Option<ConsensusError> {
    let (name, _) = document_type.properties().iter().find(|(name, property)| {
        let value = properties.get_optional_value(name).ok().flatten();
        !property.transient
            && value.is_some_and(|value| {
                let stored = property
                    .property_type
                    .encode_value_ref_with_size(value, true);
                stored.is_err()
            })
    })?;
    let message = format!("the property {name} can not be stored with the value it has");
    let error = BasicError::ValueError(ValueError::new_from_string(message));
    Some(ConsensusError::BasicError(error))
}
