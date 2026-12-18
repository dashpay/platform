#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::accessors::v0::DataContractV0Getters;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV2Getters;
use crate::data_contract::document_type::methods::{
    with_state_generated_stand_ins, DocumentTypeBasicMethods, DocumentTypeV0Methods,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::document_type::DocumentTypeRef;

use crate::consensus::basic::document::DocumentFieldMaxSizeExceededError;
#[cfg(feature = "legacy-schema-validation")]
use crate::consensus::basic::document::InvalidDocumentTypeError;
use crate::consensus::basic::value_error::ValueError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::DataContract;
#[cfg(feature = "legacy-schema-validation")]
use crate::document::{Document, DocumentV0Getters};
#[cfg(test)]
use crate::validation::crate_reference;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use serde_json::Value as JsonValue;

impl DataContract {
    /// Generation 1 (protocol version 14), which holds a document to its type's schema as JSON
    /// Schema: in a build with the `legacy-schema-validation` feature alone.
    #[cfg(feature = "legacy-schema-validation")]
    #[inline(always)]
    pub(super) fn validate_document_properties_v1(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let Some(document_type) = self.document_type_optional_for_name(name) else {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                InvalidDocumentTypeError::new(name.to_owned(), self.id()).into(),
            ));
        };

        Self::validate_document_properties_v1_checks(
            document_type,
            value,
            system,
            platform_version.system_limits.max_field_value_size,
            Value::has_data_larger_than,
            platform_version,
            |json_value| {
                // The type's schema as its documents are held to it. It is normal that we get
                // a protocol error here, since the document type is coming from the state
                let root_json_schema = || {
                    let root_schema = DocumentType::enrich_with_base_schema(
                        document_type.schema().clone(),
                        self.schema_defs().map(|defs| Value::from(defs.clone())),
                        platform_version,
                    )?;
                    // The schema is held as the contract was sent; JSON Schema knows no
                    // `identifier` or `bytes` type, so the long form a shorthand stands for
                    // is what a document is held to, as the parse checked it. The contract
                    // passed the expansion when it was registered.
                    let root_schema = DocumentType::expand_property_type_shorthands(
                        &root_schema,
                        false,
                        platform_version,
                    )?
                    .unwrap_or(root_schema);

                    root_schema
                        .try_to_validating_json()
                        .map_err(ProtocolError::ValueError)
                };

                // At protocol version 14 the `jsonschema` crate checked the document against
                // the schema; Platform's own code decides the same. A test of this crate can
                // still select the crate to compare the two.
                #[cfg(test)]
                if crate_reference::selected() {
                    return crate_reference::validate_document(
                        &root_json_schema()?,
                        json_value,
                        platform_version,
                    );
                }
                document_type
                    .json_schema_validator_ref()
                    .check_against_legacy_schema(root_json_schema, json_value)
            },
        )
    }

    /// Generation 1's checks of a document's properties `value` as a `document_type`, with
    /// `schema_check` checking the JSON they convert to against the type's schema: the
    /// depth, repeated keys and field sizes first, each value held to `max_field_value_size`
    /// bytes; `maxBytes`, `generatedFrom` and the property constraints computed before the
    /// conversion consumes the value and reported only once the schema check passes.
    /// Generation 2 runs them with its own schema check, and generation 3 with the size of
    /// the document type. Generations 1 and 2 pass `max_field_value_size` of the system
    /// limits, the number these checks read for themselves before the size was passed in.
    ///
    /// `first_value_larger_than` finds the first value over `max_field_value_size` and the
    /// top-level property holding it. Generations 1 and 2 pass
    /// [`Value::has_data_larger_than`], which these checks called themselves before it was
    /// passed in, so none of their verdicts changes; generation 3 passes one that measures a
    /// declared byte array as one value in either form it arrives in.
    #[inline(always)]
    pub(super) fn validate_document_properties_v1_checks(
        document_type: DocumentTypeRef,
        value: Value,
        system: &DocumentSystemValues,
        max_field_value_size: u32,
        first_value_larger_than: impl FnOnce(&Value, u32) -> Option<(Option<&Value>, u32)>,
        platform_version: &PlatformVersion,
        schema_check: impl FnOnce(&JsonValue) -> Result<SimpleConsensusValidationResult, ProtocolError>,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        if let Some(max_depth) = platform_version.system_limits.max_document_value_depth {
            let max_depth = max_depth as usize;
            // The enclosing properties map mirrors the transition's plain `BTreeMap` data
            // wrapper, which the wire decoder never counts: each property value receives the
            // full depth budget so no decodable payload can violate this rule.
            let excess_depth = match &value {
                Value::Map(map) => map.iter().find_map(|(key, property_value)| {
                    key.first_depth_exceeding(max_depth)
                        .or_else(|| property_value.first_depth_exceeding(max_depth))
                }),
                other => other.first_depth_exceeding(max_depth),
            };
            if let Some(actual_depth) = excess_depth {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ConsensusError::BasicError(BasicError::ValueError(
                        ValueError::new_from_string(format!(
                            "document value depth {actual_depth} exceeds system maximum {max_depth}"
                        )),
                    )),
                ));
            }
        }

        // Path readers choose the first copy of a key, while JSON and stored objects
        // choose the last. Refuse ambiguity before either view can validate the document.
        if value.first_repeated_text_key().is_some() {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ConsensusError::BasicError(BasicError::ValueError(ValueError::new_from_string(
                    "document properties contain a repeated map key".to_owned(),
                ))),
            ));
        }

        if let Some((key, size)) = first_value_larger_than(&value, max_field_value_size) {
            let field = match key {
                Some(Value::Text(field)) => field.clone(),
                _ => "".to_string(),
            };
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ConsensusError::BasicError(BasicError::DocumentFieldMaxSizeExceededError(
                    DocumentFieldMaxSizeExceededError::new(
                        field,
                        size as u64,
                        max_field_value_size as u64,
                    ),
                )),
            ));
        }

        // Compute path constraints before JSON conversion consumes the value, and report
        // them after schema validation so their inputs are known to have the required types.
        let max_bytes_result =
            document_type.validate_max_bytes_properties(&value, platform_version)?;

        let generated_from_result =
            document_type.validate_generated_from_properties(&value, platform_version)?;

        let property_constraints_result =
            document_type.validate_property_constraints(&value, system, platform_version)?;

        // A client does not know a property generated from state that the document leaves
        // out, as the transition builders leave every one out; the platform writes it before
        // checking the document. The client's schema check reads a value the property admits
        // in its place, so a `required` naming it passes; consensus checks the value written.
        let value = if system.consensus {
            value
        } else {
            with_state_generated_stand_ins(document_type.generated_from_fields(), value)
        };

        let json_value = match value.try_into_validating_json() {
            Ok(json_value) => json_value,
            Err(e) => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ConsensusError::BasicError(BasicError::ValueError(e.into())),
                ))
            }
        };

        let schema_result = schema_check(&json_value)?;
        if !schema_result.is_valid() {
            return Ok(schema_result);
        }
        if !max_bytes_result.is_valid() {
            return Ok(max_bytes_result);
        }
        if !generated_from_result.is_valid() {
            return Ok(generated_from_result);
        }

        Ok(property_constraints_result)
    }

    #[cfg(feature = "legacy-schema-validation")]
    #[inline(always)]
    pub(super) fn validate_document_v1(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        // Validate user defined properties
        self.validate_document_properties_v1(
            name,
            document.properties().into(),
            &DocumentSystemValues::of_document(document),
            platform_version,
        )
    }
}
