#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::accessors::v0::DataContractV0Getters;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::methods::{
    DocumentTypeBasicMethods, DocumentTypeV0Methods,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::document_type::DocumentType;

#[cfg(feature = "legacy-schema-validation")]
use crate::consensus::basic::document::{
    DocumentFieldMaxSizeExceededError, InvalidDocumentTypeError,
};
#[cfg(feature = "legacy-schema-validation")]
use crate::consensus::basic::value_error::ValueError;
#[cfg(feature = "legacy-schema-validation")]
use crate::consensus::basic::BasicError;
#[cfg(feature = "legacy-schema-validation")]
use crate::consensus::ConsensusError;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::schema::DataContractSchemaMethodsV0;
#[cfg(feature = "legacy-schema-validation")]
use crate::data_contract::DataContract;
use crate::document::Document;
#[cfg(feature = "legacy-schema-validation")]
use crate::document::DocumentV0Getters;
#[cfg(test)]
use crate::validation::crate_reference;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;

pub trait DataContractDocumentValidationMethodsV0 {
    fn validate_document(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;

    /// Validates a document's properties, `value`, against its document type: the
    /// schema, the string byte caps and the `propertyConstraints` rules. `system` holds
    /// the system values of the document version being written, what a rule's `$ownerId`
    /// and system times and heights read: an owner the caller does not know equals no
    /// identifier, and a rule reading a time or height it does not know is not judged.
    /// Consensus passes the writer and the block's time and heights on create, and the
    /// stored ones where a replace keeps them. A client (`system.consensus` false) does not
    /// know a property generated from state (`sys.tokens`) that `value` leaves out while
    /// supplying its parameter, which the platform writes before checking the document:
    /// from generation 1, the schema checks a value the property admits in its place, and
    /// a rule reading it is not judged.
    fn validate_document_properties(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}

/// Generation 0 (protocol versions 1 to 13), which holds a document to its type's schema as
/// JSON Schema: in a build with the `legacy-schema-validation` feature alone.
#[cfg(feature = "legacy-schema-validation")]
impl DataContract {
    #[inline(always)]
    pub(super) fn validate_document_properties_v0(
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

        if let Some((key, size)) =
            value.has_data_larger_than(platform_version.system_limits.max_field_value_size)
        {
            let field = match key {
                Some(Value::Text(field)) => field.clone(),
                _ => "".to_string(),
            };
            return Ok(SimpleConsensusValidationResult::new_with_error(
                ConsensusError::BasicError(BasicError::DocumentFieldMaxSizeExceededError(
                    DocumentFieldMaxSizeExceededError::new(
                        field,
                        size as u64,
                        platform_version.system_limits.max_field_value_size as u64,
                    ),
                )),
            ));
        }

        // Added in place at protocol version 14, inert before it: the meta-schemas there
        // refuse `maxBytes`, their parser ignores it (`apply_max_bytes` is `None`, so no
        // string carries a byte cap) and `validate_max_bytes` is `None`, so the check returns
        // an empty result. Computed before the JSON conversion consumes `value`; reported
        // only when the schema validation passes, so a schema error keeps precedence.
        let max_bytes_result =
            document_type.validate_max_bytes_properties(&value, platform_version)?;

        // Added in place at protocol version 14, inert before it: the meta-schemas there
        // refuse `generatedFrom`, their parser ignores it (`apply_generated_from` is
        // `None`, so no property carries a declaration) and `validate_generated_from` is
        // `None`, so the check returns an empty result without reading `value`. Computed and
        // reported like `maxBytes`, after it, so a schema error keeps precedence and every
        // value it compares is known to be a string.
        let generated_from_result =
            document_type.validate_generated_from_properties(&value, platform_version)?;

        // Added in place at protocol version 14, inert for every earlier version that
        // selects this generation: `validate_property_constraints` is `None` in all of their
        // tables, so the call returns an empty result without reading `value`. (Only parser
        // generation 3 reads `propertyConstraints` at all; meta-schema v0, protocol versions
        // 1 to 11, leaves the document type level open, so the version gate is the proof,
        // not the meta-schemas.) Computed and reported like `maxBytes`, after it, so a
        // schema error keeps precedence and every value a rule reads is known to be an
        // integer.
        let property_constraints_result =
            document_type.validate_property_constraints(&value, system, platform_version)?;

        let json_value = match value.try_into_validating_json() {
            Ok(json_value) => json_value,
            Err(e) => {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    ConsensusError::BasicError(BasicError::ValueError(e.into())),
                ))
            }
        };

        // The type's schema as its documents are held to it: enriched with the base schema
        // and the contract's `$defs`. It is normal that we get a protocol error here, since
        // the document type is coming from the state
        let root_json_schema = || {
            let root_schema = DocumentType::enrich_with_base_schema(
                // TODO: I just wondering if we could you references here
                //  instead of cloning
                document_type.schema().clone(),
                self.schema_defs().map(|defs| Value::from(defs.clone())),
                platform_version,
            )?;

            root_schema
                .try_to_validating_json()
                .map_err(ProtocolError::ValueError)
        };

        // Through protocol version 14 the `jsonschema` crate checked the document against the
        // schema; Platform's own code decides the same. A test of this crate can still select
        // the crate to compare the two.
        #[cfg(test)]
        let through_the_crate = crate_reference::selected();
        #[cfg(not(test))]
        let through_the_crate = false;
        let schema_result = if through_the_crate {
            #[cfg(test)]
            {
                crate_reference::validate_document(
                    &root_json_schema()?,
                    &json_value,
                    platform_version,
                )?
            }
            #[cfg(not(test))]
            {
                SimpleConsensusValidationResult::new()
            }
        } else {
            document_type
                .json_schema_validator_ref()
                .check_against_legacy_schema(root_json_schema, &json_value)?
        };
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

    #[inline(always)]
    pub(super) fn validate_document_v0(
        &self,
        name: &str,
        document: &Document,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        // Validate user defined properties
        self.validate_document_properties_v0(
            name,
            document.properties().into(),
            &DocumentSystemValues::of_document(document),
            platform_version,
        )
    }
}

#[cfg(all(test, feature = "fixtures-and-mocks"))]
mod tests {
    use super::DataContractDocumentValidationMethodsV0;
    use crate::consensus::basic::value_error::ValueError;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::data_contract::created_data_contract::CreatedDataContract;
    use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
    use crate::tests::fixtures::get_data_contract_fixture;
    use platform_value::Value;
    use platform_version::version::PlatformVersion;

    fn data_contract() -> CreatedDataContract {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");
        get_data_contract_fixture(None, 0, platform_version.protocol_version)
    }

    fn nested_document_value(container_count: usize, leaf: Value) -> Value {
        let nested = (0..container_count).fold(leaf, |value, depth| {
            if depth % 2 == 0 {
                Value::Array(vec![value])
            } else {
                Value::Map(vec![(Value::Text("nested".to_owned()), value)])
            }
        });

        Value::Map(vec![(Value::Text("name".to_owned()), nested)])
    }

    #[test]
    fn should_reject_excessive_document_value_depth_before_field_size_validation() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");
        let data_contract = data_contract().data_contract_owned();
        let max_depth = platform_version
            .system_limits
            .max_document_value_depth
            .expect("protocol version 13 should enforce document value depth");
        let value = nested_document_value(
            max_depth as usize + 1,
            Value::Text(
                "x".repeat(platform_version.system_limits.max_field_value_size as usize + 1),
            ),
        );

        let result = data_contract
            .validate_document_properties(
                "noTimeDocument",
                value,
                &DocumentSystemValues::default(),
                platform_version,
            )
            .expect("validation should return a consensus result");

        let Some(ConsensusError::BasicError(BasicError::ValueError(ValueError { .. }))) =
            result.first_error()
        else {
            panic!("expected document value depth error, got {result:?}");
        };
        assert_eq!(
            result.first_error().expect("expected an error").to_string(),
            format!(
                "document value depth {} exceeds system maximum {max_depth}",
                max_depth + 1
            )
        );
    }

    #[test]
    fn should_allow_document_value_depth_at_the_limit() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");
        let data_contract = data_contract().data_contract_owned();
        let max_depth = platform_version
            .system_limits
            .max_document_value_depth
            .expect("protocol version 13 should enforce document value depth");
        let value = nested_document_value(
            max_depth as usize,
            Value::Text(
                "x".repeat(platform_version.system_limits.max_field_value_size as usize + 1),
            ),
        );

        let result = data_contract
            .validate_document_properties(
                "noTimeDocument",
                value,
                &DocumentSystemValues::default(),
                platform_version,
            )
            .expect("validation should return a consensus result");

        assert!(matches!(
            result.first_error(),
            Some(ConsensusError::BasicError(
                BasicError::DocumentFieldMaxSizeExceededError(_)
            ))
        ));
    }

    #[test]
    fn should_preserve_valid_document_properties() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");
        let data_contract = data_contract().data_contract_owned();
        let value = Value::Map(vec![(
            Value::Text("name".to_owned()),
            Value::Text("Alice".to_owned()),
        )]);

        let result = data_contract
            .validate_document_properties(
                "noTimeDocument",
                value,
                &DocumentSystemValues::default(),
                platform_version,
            )
            .expect("validation should return a consensus result");

        assert!(
            result.is_valid(),
            "expected valid properties, got {result:?}"
        );
    }
}
