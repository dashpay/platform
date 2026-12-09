use crate::consensus::basic::document::InvalidDocumentTypeError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::schema::validation_schema::{
    native_validator_of, DocumentSchemaValidator, EnumViolationListing,
};
use crate::data_contract::document_type::DocumentTypeRef;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DataContract;
use crate::document::{Document, DocumentV0Getters};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;

mod byte_arrays;
pub(super) use byte_arrays::is_refusal as is_unreadable_byte_array_refusal;
// Generation 3 runs the same check of a document's byte arrays
pub(super) use byte_arrays::unreadable_byte_array;
#[cfg(test)]
mod tests;

impl DataContract {
    /// Generation 1's checks ([`Self::validate_document_properties_v1_checks`]), with the
    /// document type's schema checked by its native validator
    /// ([`DocumentSchemaValidator`]) in place of the schema as JSON Schema, which reaches the
    /// same verdicts but for one rule of its own: in a `uniqueItems` list, `0.0` and `-0.0`
    /// are one value however long the list. Once the schema check passes, a byte array or
    /// identifier the document serializer cannot read as bytes, a list holding a member that
    /// is not a `Value::U8`, is refused (`byte_arrays`): the JSON form the schema check reads
    /// does not tell an integer's type. A transient property, dropped before the document is
    /// written, is left to the schema check. A document type whose schema has no validation
    /// schema has its documents refused (`InvalidContractStructure`) before any other check:
    /// no document is held to a schema as JSON Schema at this generation.
    ///
    /// Every value is held to `max_field_value_size` bytes: `max_field_value_size` of the
    /// system limits for this generation, whatever the document type, and the size of the
    /// document type for generation 3, which runs these checks with it. The size is passed
    /// in, not read here, so that generation 3 can reuse the rest; the dispatcher and
    /// [`Self::validate_document_v2`] pass the number this generation always read, so no
    /// verdict of protocol version 15 changes. So is the way a value is measured against it
    /// (`first_value_larger_than`): they pass [`Value::has_data_larger_than`], as generation
    /// 1's checks called it before it was passed in, and generation 3 its own.
    #[inline(always)]
    pub(super) fn validate_document_properties_v2(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        max_field_value_size: u32,
        first_value_larger_than: impl FnOnce(&Value, u32) -> Option<(Option<&Value>, u32)>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let Some(document_type) = self.document_type_optional_for_name(name) else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidDocumentTypeError::new(name.to_owned(), self.id()).into(),
            ));
        };
        let validator = match self.native_validator(&document_type, platform_version)? {
            Ok(validator) => validator,
            Err(refusal) => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ConsensusError::BasicError(BasicError::ContractError(
                        DataContractError::InvalidContractStructure(format!(
                            "document type {name} has no validation schema, which its \
                             documents are checked against: {refusal}"
                        )),
                    )),
                ))
            }
        };

        let max_value_depth = platform_version
            .system_limits
            .max_document_value_depth
            .map(|depth| depth as usize);
        let limits = &platform_version.system_limits;
        let enum_listing = limits
            .max_enum_violation_listed_values
            .zip(limits.max_enum_violation_listed_bytes)
            .map(|(max_values, max_bytes)| EnumViolationListing {
                max_values: usize::from(max_values),
                max_bytes: usize::from(max_bytes),
            });

        // Read before the checks consume the value, reported once the schema check passes
        let unreadable_byte_array = byte_arrays::unreadable_byte_array(
            document_type.properties(),
            document_type.transient_fields(),
            &value,
        );

        Self::validate_document_properties_v1_checks(
            document_type,
            value,
            system,
            max_field_value_size,
            first_value_larger_than,
            platform_version,
            |json_value| {
                Ok(
                    match validator
                        .validate(json_value, max_value_depth, enum_listing)?
                        .or(unreadable_byte_array)
                    {
                        Some(error) => SimpleConsensusValidationResult::new_with_error(error),
                        None => SimpleConsensusValidationResult::new(),
                    },
                )
            },
        )
    }

    #[inline(always)]
    pub(super) fn validate_document_v2(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        self.validate_document_properties_v2(
            name,
            document.properties().into(),
            &DocumentSystemValues::of_document(document),
            platform_version.system_limits.max_field_value_size,
            Value::has_data_larger_than,
            platform_version,
        )
    }

    /// The native validator of the document type `name`, built on first use and kept on the
    /// document type, or the refusal of its schema, kept the same way
    /// ([`native_validator_of`]): a type read back from its stored form is checked against the
    /// typed validation schema stored with it, by the generation that built it, or refused when
    /// it was stored without one; any other against the one the builder `platform_version`
    /// selects builds from its schema, or from its typed definition where it holds one.
    pub(super) fn native_validator<'v>(
        &self,
        document_type: &'v DocumentTypeRef,
        platform_version: &PlatformVersion,
    ) -> Result<Result<&'v DocumentSchemaValidator, &'v DataContractError>, ProtocolError> {
        // A type held as a typed definition, which only protocol version 16 builds or
        // loads, is read from it; any other from its schema, as before
        native_validator_of(
            document_type.json_schema_validator_ref(),
            document_type.declared_in(self.contract_definitions()),
            platform_version,
        )
    }
}
