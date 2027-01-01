use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::errors::ProtocolError;
use crate::util::strings::shorten_middle;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_serialization::PLATFORM_BINCODE_CONFIG;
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

/// The bytes [`JsonSchemaError::shortened`] leaves to the summary, which quotes the value.
const SHORTENED_SUMMARY_BYTES: usize = 400;
/// The bytes it leaves to each path, to the keyword and to the property name.
const SHORTENED_NAME_BYTES: usize = 200;
/// The byte budget its params have to be decodable within to be kept.
const SHORTENED_PARAMS_BYTES: usize = 500;

impl JsonSchemaError {
    /// The same error with its long texts shortened, so that it serializes into the bytes a
    /// [`ConsensusError`] is decoded within. Params that are too long are left out.
    ///
    /// For showing the error to a client, never for what a node stores or reports in a block.
    pub fn shortened(&self) -> Self {
        let name = |text: &str| shorten_middle(text, SHORTENED_NAME_BYTES).into_owned();
        // Decoded rather than measured: a list counts for more than its bytes
        let config = PLATFORM_BINCODE_CONFIG.with_limit::<SHORTENED_PARAMS_BYTES>();
        let params_fit = bincode::encode_to_vec(&self.params, PLATFORM_BINCODE_CONFIG)
            .is_ok_and(|bytes| bincode::decode_from_slice::<Value, _>(&bytes, config).is_ok());
        Self {
            error_summary: shorten_middle(&self.error_summary, SHORTENED_SUMMARY_BYTES)
                .into_owned(),
            keyword: name(&self.keyword),
            instance_path: name(&self.instance_path),
            schema_path: name(&self.schema_path),
            params: if params_fit {
                self.params.clone()
            } else {
                Value::Map(Vec::new())
            },
            property_name: name(&self.property_name),
        }
    }

    /// A JSON Schema error from its parts, as each check of a schema or of a document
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialization::{
        PlatformDeserializableUntrusted, PlatformSerializableWithPlatformVersion,
    };
    use platform_value::platform_value;
    use platform_version::version::PlatformVersion;

    #[test]
    fn should_shorten_every_long_field_into_the_bytes_an_error_is_decoded_within() {
        let long = "\u{1F980}".repeat(20_000);
        let most_params_kept = (1..)
            .map(|len| platform_value!({ "pattern": "a".repeat(len) }))
            .take_while(|params| {
                let error = JsonSchemaError {
                    params: params.clone(),
                    ..schema_error()
                };
                error.shortened() == error
            })
            .last()
            .expect("short params are kept");
        for params in [
            platform_value!({ "allowedValues": [long.clone()] }),
            platform_value!({ "allowedValues": vec![1u64; 200] }),
            most_params_kept,
        ] {
            let error = JsonSchemaError::new(
                long.clone(),
                long.clone(),
                long.clone(),
                long.clone(),
                params,
                long.clone(),
            );

            let shortened = ConsensusError::from(error.shortened());

            let bytes = shortened
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .expect("serializes");
            assert_eq!(
                ConsensusError::deserialize_from_bytes_untrusted(&bytes).expect("decodes"),
                shortened
            );
        }
    }

    fn schema_error() -> JsonSchemaError {
        JsonSchemaError::new(
            r#""A" does not match "^[a-z]*$""#.to_string(),
            "pattern".to_string(),
            "/label".to_string(),
            "/properties/label/pattern".to_string(),
            platform_value!({ "pattern": "^[a-z]*$" }),
            String::new(),
        )
    }

    #[test]
    fn should_leave_short_fields_alone() {
        assert_eq!(schema_error().shortened(), schema_error());
    }
}
