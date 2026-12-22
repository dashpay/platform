use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
#[cfg(not(feature = "legacy-schema-validation"))]
use crate::data_contract::document_type::schema::legacy_schema_check_not_built;
use crate::prelude::DataContract;
use platform_value::Value;
use platform_version::version::PlatformVersion;

#[cfg(all(test, feature = "fixtures-and-mocks"))]
mod duplicate_keys_tests;
mod v0;
mod v1;
mod v2;
mod v3;
mod v4;
use crate::consensus::ConsensusError;
use crate::document::Document;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
pub use v0::*;

/// Whether `error` refuses a document for a byte array or identifier the document serializer
/// cannot read as bytes, a list holding a member that is not a `Value::U8`, which generations
/// 2 and 3 of `validate_document` refuse once the schema check passes. The refusal reads only the
/// document and its type, so check_tx gives it, and a batch failing it is refused unpaid: a
/// proposer drops it and validators reject a block holding it, as they do while serializing
/// such a document is an internal error.
pub fn is_unreadable_byte_array_refusal(error: &ConsensusError) -> bool {
    v2::is_unreadable_byte_array_refusal(error)
}

#[cfg(test)]
impl DataContract {
    /// The checks of a document's properties at the latest protocol version as they ran
    /// before the schema was checked on platform values: the properties converted to JSON
    /// and that checked. What the tests of this crate hold
    /// [`DataContractDocumentValidationMethodsV0::validate_document_properties`] to there.
    pub(crate) fn validate_document_properties_through_json(
        &self,
        name: &str,
        properties: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_document_properties_v3_through_json(
            name,
            properties,
            system,
            platform_version,
        )
    }
}

impl DataContractDocumentValidationMethodsV0 for DataContract {
    fn validate_document(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_document
        {
            // Generations 0 and 1 hold a document to its type's schema as JSON Schema
            #[cfg(not(feature = "legacy-schema-validation"))]
            0 | 1 => Err(legacy_schema_check_not_built(
                "the validation of a document",
            )),
            #[cfg(feature = "legacy-schema-validation")]
            0 => self.validate_document_v0(name, document, platform_version),
            #[cfg(feature = "legacy-schema-validation")]
            1 => self.validate_document_v1(name, document, platform_version),
            2 => self.validate_document_v2(name, document, platform_version),
            3 => self.validate_document_v3(name, document, platform_version),
            4 => self.validate_document_v4(name, document, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_document".to_string(),
                known_versions: vec![0, 1, 2, 3, 4],
                received: version,
            }),
        }
    }

    fn validate_document_properties(
        &self,
        name: &str,
        properties: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_document
        {
            #[cfg(not(feature = "legacy-schema-validation"))]
            0 | 1 => Err(legacy_schema_check_not_built(
                "the validation of a document's properties",
            )),
            #[cfg(feature = "legacy-schema-validation")]
            0 => self.validate_document_properties_v0(name, properties, system, platform_version),
            #[cfg(feature = "legacy-schema-validation")]
            1 => self.validate_document_properties_v1(name, properties, system, platform_version),
            // Generation 2 holds every document type to `max_field_value_size`, the number it
            // always read for itself, measured as it always measured.
            2 => self.validate_document_properties_v2(
                name,
                properties,
                system,
                platform_version.system_limits.max_field_value_size,
                Value::has_data_larger_than,
                platform_version,
            ),
            3 => self.validate_document_properties_v3(name, properties, system, platform_version),
            4 => self.validate_document_properties_v4(name, properties, system, platform_version),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::validate_document_properties".to_string(),
                known_versions: vec![0, 1, 2, 3, 4],
                received: version,
            }),
        }
    }
}
