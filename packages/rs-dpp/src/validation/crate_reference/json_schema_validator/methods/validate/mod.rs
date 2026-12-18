use crate::validation::crate_reference::JsonSchemaValidator;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use serde_json::Value as JsonValue;

mod v0;

impl JsonSchemaValidator {
    pub fn validate(
        &self,
        instance: &JsonValue,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .validation
            .json_schema_validator
            .validate
        {
            0 => self.validate_v0(instance),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "JsonSchemaValidator::validate".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
