use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::schema::validation_schema::native_validator_of;
use crate::data_contract::document_type::{ContestedIndexFieldMatch, DocumentTypeRef};
use crate::data_contract::DataContract;
use crate::ProtocolError;
use platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use platform_value::Value;
use platform_version::version::fee::document_validation::FeeDocumentValidationVersion;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

impl DataContract {
    #[inline(always)]
    pub(super) fn document_pattern_match_fee_v0(
        &self,
        document_type_name: &str,
        properties: &BTreeMap<String, Value>,
        joins_contests: bool,
        most: u64,
        platform_version: &PlatformVersion,
    ) -> Result<u64, ProtocolError> {
        let Some(document_type) = self.document_type_optional_for_name(document_type_name) else {
            return Ok(0);
        };
        let fees = &platform_version.fee_version.document_validation;
        // The validator the document is checked with. A type without one has no schema its
        // documents are matched against: document validation refuses them all
        let validator = native_validator_of(
            document_type.json_schema_validator_ref(),
            document_type.declared_in(self.contract_definitions()),
            platform_version,
        )?;
        let max_value_depth = platform_version
            .system_limits
            .max_document_value_depth
            .map(usize::from);
        let for_schema = match validator {
            Ok(validator) => {
                validator.pattern_match_fee(properties, fees, most, max_value_depth)?
            }
            Err(_) => 0,
        };
        if !joins_contests || for_schema > most {
            return Ok(for_schema);
        }
        let left = most.saturating_sub(for_schema);
        Ok(for_schema.saturating_add(contest_match_fee(document_type, properties, fees, left)))
    }
}

/// The credits finding the contest a document with these properties joins is charged, or
/// some number above `most` once the count passes it, where counting stops: each text a
/// contested index of the type matches against a `regexPattern`, whichever index the search
/// ends at. A pattern that does not parse is never compiled and matches nothing.
fn contest_match_fee(
    document_type: DocumentTypeRef,
    properties: &BTreeMap<String, Value>,
    fees: &FeeDocumentValidationVersion,
    most: u64,
) -> u64 {
    let field_matches = document_type
        .indexes()
        .values()
        .filter_map(|index| index.contested_index.as_ref())
        .flat_map(|contested| &contested.field_matches);
    let mut credits: u64 = 0;
    for (field, field_match) in field_matches {
        let ContestedIndexFieldMatch::Regex(regex) = field_match else {
            continue;
        };
        let value = properties.get_optional_at_path(field).ok().flatten();
        let Some(text) = value.and_then(|value| value.as_str()) else {
            continue;
        };
        if let Some(size) = regex.size() {
            credits = credits.saturating_add(size.credits_to_match(text.len(), fees));
        }
        if credits > most {
            break;
        }
    }
    credits
}
