use super::v2::unreadable_byte_array;
use crate::consensus::basic::document::{
    DocumentFieldMaxSizeExceededError, InvalidDocumentTypeError,
};
use crate::consensus::basic::value_error::ValueError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::methods::{
    with_state_generated_stand_ins, DocumentTypeBasicMethods, DocumentTypeV0Methods,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::schema::validation_schema::EnumViolationListing;
use crate::data_contract::document_type::{property_at_path, DocumentTypeRef};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DataContract;
use crate::document::{Document, DocumentV0Getters};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "random-documents"))]
mod value_parity_tests;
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
    ///
    /// The document type's schema is checked on the document's properties as the platform
    /// values they are (`DocumentSchemaValidator::validate_value`), where generation 2
    /// converts them to JSON and checks that. Every document gets the result generation 2's
    /// order gives: the same verdict and, refused, the same error. A value with no JSON form
    /// is refused where the conversion refused it, with its error.
    ///
    /// The checks generation 2 computes before the schema check and reports after it
    /// (`maxBytes`, `generatedFrom` and the type's `propertyConstraints`) run here once the
    /// schema check has passed, each when the one before it holds: every value they read
    /// then has the type its property declares, and no array holds more elements than its
    /// `maxItems`. The one difference from generation 2's order is a fault of the node in one
    /// of those checks, which generation 2 meets on any document and this one only on a
    /// document the checks before it accept.
    #[inline(always)]
    pub(super) fn validate_document_properties_v3(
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
            |_, _| None,
            platform_version,
        )
    }

    /// Generation 3's checks, then `last_check`, the refusal of a document that passed them, if
    /// it gives one. Generation 3 has none.
    #[inline(always)]
    pub(super) fn validate_document_properties_v3_checks(
        &self,
        name: &str,
        value: Value,
        system: &DocumentSystemValues,
        last_check: impl FnOnce(DocumentTypeRef, &Value) -> Option<ConsensusError>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let refused =
            |error: ConsensusError| Ok(SimpleConsensusValidationResult::new_with_error(error));
        let value_error = |message: String| {
            ConsensusError::BasicError(BasicError::ValueError(ValueError::new_from_string(message)))
        };

        let max_field_value_size = self.max_document_field_value_size(name, platform_version);
        let ordinary_size = platform_version.system_limits.max_field_value_size;
        let document_type = self.document_type_optional_for_name(name);
        if max_field_value_size > ordinary_size {
            if let Some(document_type) = document_type {
                if let Some(error) = kept_value_over(document_type, &value, ordinary_size) {
                    return refused(error);
                }
            }
        }

        // Generation 2's own steps: the document type, and the validator of its schema
        let Some(document_type) = document_type else {
            return refused(InvalidDocumentTypeError::new(name.to_owned(), self.id()).into());
        };
        let validator = match self.native_validator(&document_type, platform_version)? {
            Ok(validator) => validator,
            Err(refusal) => {
                return refused(ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(format!(
                        "document type {name} has no validation schema, which its \
                         documents are checked against: {refusal}"
                    )),
                )))
            }
        };
        let limits = &platform_version.system_limits;
        let max_value_depth = limits.max_document_value_depth.map(|depth| depth as usize);
        let enum_listing = limits
            .max_enum_violation_listed_values
            .zip(limits.max_enum_violation_listed_bytes)
            .map(|(max_values, max_bytes)| EnumViolationListing {
                max_values: usize::from(max_values),
                max_bytes: usize::from(max_bytes),
            });
        // Reported once the schema check passes
        let unreadable_byte_array = unreadable_byte_array(
            document_type.properties(),
            document_type.transient_fields(),
            &value,
        );

        // Generation 1's checks, in their order: the depth, with the full budget for each
        // property; a repeated key; the size of each value
        if let Some(max_depth) = max_value_depth {
            let excess_depth = match &value {
                Value::Map(map) => map.iter().find_map(|(key, property_value)| {
                    key.first_depth_exceeding(max_depth)
                        .or_else(|| property_value.first_depth_exceeding(max_depth))
                }),
                other => other.first_depth_exceeding(max_depth),
            };
            if let Some(actual_depth) = excess_depth {
                return refused(value_error(format!(
                    "document value depth {actual_depth} exceeds system maximum {max_depth}"
                )));
            }
        }
        if value.first_repeated_text_key().is_some() {
            return refused(value_error(
                "document properties contain a repeated map key".to_owned(),
            ));
        }
        let declared = Declared::Object(document_type.properties());
        if let Some((key, size)) = first_value_larger_than(&value, declared, max_field_value_size) {
            let field = match key {
                Some(Value::Text(field)) => field.clone(),
                _ => "".to_string(),
            };
            return refused(ConsensusError::BasicError(
                BasicError::DocumentFieldMaxSizeExceededError(
                    DocumentFieldMaxSizeExceededError::new(
                        field,
                        size as u64,
                        max_field_value_size as u64,
                    ),
                ),
            ));
        }

        // A client's schema check reads a value a property generated from state admits in
        // the place of one the document leaves out; consensus checks the value written. The
        // checks after it read the document as it is
        let with_stand_ins = (!system.consensus).then(|| {
            with_state_generated_stand_ins(document_type.generated_from_fields(), value.clone())
        });

        // The schema, on the values as they are: a value with no JSON form is refused first,
        // as the conversion refused it
        if let Some(error) = validator
            .validate_value(
                with_stand_ins.as_ref().unwrap_or(&value),
                max_value_depth,
                enum_listing,
            )?
            .or(unreadable_byte_array)
        {
            return refused(error);
        }

        // Judged once the schema check has passed, where generation 2 judges them before it
        // and reports them after it: every value they read then has the type its property
        // declares, and no array holds more elements than its `maxItems`. A document the
        // schema refuses gets the same error either way, since that error came first; one it
        // accepts is judged as before
        let max_bytes_result =
            document_type.validate_max_bytes_properties(&value, platform_version)?;
        if !max_bytes_result.is_valid() {
            return Ok(max_bytes_result);
        }
        let generated_from_result =
            document_type.validate_generated_from_properties(&value, platform_version)?;
        if !generated_from_result.is_valid() {
            return Ok(generated_from_result);
        }
        let property_constraints_result =
            document_type.validate_property_constraints(&value, system, platform_version)?;
        if !property_constraints_result.is_valid() {
            return Ok(property_constraints_result);
        }
        Ok(last_check(document_type, &value).map_or(
            property_constraints_result,
            SimpleConsensusValidationResult::new_with_error,
        ))
    }

    /// Generation 3's checks as they ran before the schema was checked on platform values:
    /// generation 2's sequence, which converts the document's properties to JSON and checks
    /// that, with generation 3's sizes. What [`Self::validate_document_properties_v3`] is
    /// held to, for every document.
    #[cfg(test)]
    pub(super) fn validate_document_properties_v3_through_json(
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
