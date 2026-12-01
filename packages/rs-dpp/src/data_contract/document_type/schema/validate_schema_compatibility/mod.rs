use crate::data_contract::JsonValue;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

mod v0;
mod v1;
mod v2;
mod v3;

#[cfg(test)]
mod byte_array_widen_accepted_tests;

use crate::validation::SimpleValidationResult;

#[derive(Debug, Clone)]
pub struct IncompatibleJsonSchemaOperation {
    pub name: String,
    pub path: String,
}

pub fn validate_schema_compatibility(
    original_schema: &JsonValue,
    new_schema: &JsonValue,
    platform_version: &PlatformVersion,
) -> Result<SimpleValidationResult<IncompatibleJsonSchemaOperation>, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .validate_schema_compatibility
    {
        0 => v0::validate_schema_compatibility_v0(original_schema, new_schema),
        1 => v1::validate_schema_compatibility_v1(original_schema, new_schema, platform_version),
        2 => v2::validate_schema_compatibility_v2(original_schema, new_schema, platform_version),
        3 => v3::validate_schema_compatibility_v3(original_schema, new_schema, platform_version),
        version => Err(ProtocolError::UnknownVersionMismatch {
            method: "validate_schema_compatibility".to_string(),
            known_versions: vec![0, 1, 2, 3],
            received: version,
        }),
    }
}
