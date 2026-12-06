use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization_derive::{
    PlatformDeserializeTrusted, PlatformDeserializeUntrusted, PlatformSerialize,
};
use platform_value::Value;
use thiserror::Error;

#[derive(
    Error,
    Debug,
    Clone,
    PartialEq,
    Encode,
    Decode,
    PlatformSerialize,
    PlatformDeserializeTrusted,
    PlatformDeserializeUntrusted,
    DecodeUntrusted,
)]
#[error("JsonSchemaError: {error_summary}, path: {instance_path}")]
#[platform_serialize(unversioned)]
pub struct JsonSchemaError {
    /*

    DO NOT CHANGE ORDER OF FIELDS WITHOUT INTRODUCING OF NEW VERSION

    */
    error_summary: String,
    keyword: String,
    instance_path: String,
    schema_path: String,
    params: Value,
    property_name: String,
}

impl From<JsonSchemaError> for ConsensusError {
    fn from(e: JsonSchemaError) -> Self {
        Self::BasicError(BasicError::JsonSchemaError(e))
    }
}

impl JsonSchemaError {
    /// A JSON Schema error from its parts, as a validator other than the `jsonschema` crate
    /// reports one.
    pub fn new(
        error_summary: String,
        keyword: String,
        instance_path: String,
        schema_path: String,
        params: Value,
        property_name: String,
    ) -> Self {
        Self {
            error_summary,
            keyword,
            instance_path,
            schema_path,
            params,
            property_name,
        }
    }

    pub fn error_summary(&self) -> &str {
        &self.error_summary
    }

    pub fn keyword(&self) -> &str {
        &self.keyword
    }

    pub fn instance_path(&self) -> &str {
        &self.instance_path
    }

    pub fn schema_path(&self) -> &str {
        &self.schema_path
    }

    pub fn property_name(&self) -> &str {
        &self.property_name
    }

    pub fn params(&self) -> &Value {
        &self.params
    }
}
