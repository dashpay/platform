use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;

use crate::data_contract::config::v3::refuse_unread_tagged_declarations;
use crate::data_contract::serialized_version::property_names;
use crate::data_contract::serialized_version::property_names::CONFIG;
use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContractV1;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::{ReplacementType, Value};

pub const DATA_CONTRACT_IDENTIFIER_FIELDS_V0: [&str; 2] =
    [property_names::ID, property_names::OWNER_ID];

impl DataContractValueConversionMethodsV0 for DataContractV1 {
    fn from_value(
        mut value: Value,
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        value.replace_at_paths(
            DATA_CONTRACT_IDENTIFIER_FIELDS_V0,
            ReplacementType::Identifier,
        )?;
        // Acts only on a config declaring `roles` or `feeShares`, which no shipped config version
        // carries:
        // this client read now refuses one below V3 instead of dropping it unread
        if let Ok(Some(config)) = value.get_optional_value(CONFIG) {
            refuse_unread_tagged_declarations(config)?;
        }
        let format_version = value.get_str("$formatVersion")?;
        match format_version {
            "0" => {
                let data_contract_data: DataContractInSerializationFormatV0 =
                    platform_value::from_value(value).map_err(ProtocolError::ValueError)?;

                DataContractV1::try_from_platform_versioned(
                    data_contract_data.into(),
                    full_validation,
                    &mut vec![], // this is not used in consensus code
                    platform_version,
                )
            }
            "1" => {
                let data_contract_data: DataContractInSerializationFormatV1 =
                    platform_value::from_value(value).map_err(ProtocolError::ValueError)?;

                DataContractV1::try_from_platform_versioned(
                    data_contract_data.into(),
                    full_validation,
                    &mut vec![], // this is not used in consensus code
                    platform_version,
                )
            }
            // A value is not state: a contract in the stored format is read as the untrusted
            // decoders read one, from its schemas, its compiled types checked against them when
            // fully validated
            "2" => {
                let data_contract_data: DataContractInSerializationFormatV2 =
                    platform_value::from_value(value).map_err(ProtocolError::ValueError)?;
                let format = DataContractInSerializationFormat::V2(data_contract_data);
                let format = if full_validation {
                    format
                } else {
                    format.into_schema_form()
                };

                DataContractV1::try_from_platform_versioned(
                    format,
                    full_validation,
                    &mut vec![], // this is not used in consensus code
                    platform_version,
                )
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractV1::from_value".to_string(),
                known_versions: vec![0, 1, 2],
                received: version
                    .parse()
                    .map_err(|_| ProtocolError::Generic("Conversion error".to_string()))?,
            }),
        }
    }
}
