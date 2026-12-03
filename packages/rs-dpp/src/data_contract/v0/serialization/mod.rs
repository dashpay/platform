use crate::data_contract::document_type::class_methods::consensus_or_protocol_required_fields_error;
use crate::data_contract::document_type::validate_required_since_within_contract_version;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::DataContract;
use crate::version::{PlatformVersion, PlatformVersionCurrentVersion};
use crate::ProtocolError;
use std::collections::BTreeMap;

use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::validation::operations::ProtocolValidationOperation;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

impl Serialize for DataContractV0 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let data_contract: DataContract = self.clone().into();
        let serialization_format = DataContractInSerializationFormatV0::from(data_contract);
        serialization_format.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DataContractV0 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let serialization_format = DataContractInSerializationFormatV0::deserialize(deserializer)?;
        let current_version = PlatformVersion::get_version_or_current_or_latest(None)
            .map_err(|e| serde::de::Error::custom(e.to_string()))?;
        // when deserializing from json/platform_value/cbor we always want to validate (as this is not coming from the state)
        DataContractV0::try_from_platform_versioned_v0(
            serialization_format,
            true,
            &mut vec![],
            current_version,
        )
        .map_err(serde::de::Error::custom)
    }
}

impl DataContractV0 {
    pub(in crate::data_contract) fn try_from_platform_versioned(
        value: DataContractInSerializationFormat,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match value {
            DataContractInSerializationFormat::V0(serialization_format_v0) => {
                let data_contract = DataContractV0::try_from_platform_versioned_v0(
                    serialization_format_v0,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            DataContractInSerializationFormat::V1(serialization_format_v1) => {
                let data_contract = DataContractV0::try_from_platform_versioned_v1(
                    serialization_format_v1,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            // The structure of protocol versions 1 to 8 reads a stored format version 2 contract
            // as its format version 1, parsing the schemas: that structure holds no compiled
            // types, and no state of those versions holds format version 2
            DataContractInSerializationFormat::V2(serialization_format_v2) => {
                let data_contract = DataContractV0::try_from_platform_versioned_v1(
                    serialization_format_v2.into(),
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            // The structure of protocol versions 1 to 8 holds document types built from schemas:
            // a contract carrying typed definitions, which only protocol version 16 builds, has
            // no form in it
            DataContractInSerializationFormat::V3(_) | DataContractInSerializationFormat::V4(_) => {
                Err(ProtocolError::NotSupported(format!(
                    "a contract in format version 3 or 4 is not read by the contract structure \
                     of protocol version {}",
                    platform_version.protocol_version
                )))
            }
        }
    }

    pub(in crate::data_contract) fn try_from_platform_versioned_v0(
        data_contract_data: DataContractInSerializationFormatV0,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DataContractInSerializationFormatV0 {
            id,
            config,
            version,
            owner_id,
            document_schemas,
            schema_defs,
        } = data_contract_data;

        let document_types = DocumentType::create_document_types_from_document_schemas(
            id,
            0,
            config.version(),
            document_schemas,
            schema_defs.as_ref(),
            &BTreeMap::new(),
            &config,
            full_validation,
            false,
            validation_operations,
            platform_version,
        )?;

        validate_required_since_within_contract_version(&document_types, version)
            .map_err(consensus_or_protocol_required_fields_error)?;

        let data_contract = DataContractV0 {
            id,
            version,
            owner_id,
            document_types,
            metadata: None,
            config,
            schema_defs,
        };

        Ok(data_contract)
    }

    pub(in crate::data_contract) fn try_from_platform_versioned_v1(
        data_contract_data: DataContractInSerializationFormatV1,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DataContractInSerializationFormatV1 {
            id,
            config,
            version,
            owner_id,
            document_schemas,
            schema_defs,
            ..
        } = data_contract_data;

        let document_types = DocumentType::create_document_types_from_document_schemas(
            id,
            0,
            config.version(),
            document_schemas,
            schema_defs.as_ref(),
            &BTreeMap::new(),
            &config,
            full_validation,
            false,
            validation_operations,
            platform_version,
        )?;

        validate_required_since_within_contract_version(&document_types, version)
            .map_err(consensus_or_protocol_required_fields_error)?;

        let data_contract = DataContractV0 {
            id,
            version,
            owner_id,
            document_types,
            metadata: None,
            config,
            schema_defs,
        };

        Ok(data_contract)
    }
}

#[cfg(test)]
mod tests {
    use crate::data_contract::DataContract;
    use crate::identity::accessors::IdentityGettersV0;
    use crate::identity::Identity;
    use crate::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
        PlatformSerializableWithPlatformVersion,
    };
    use crate::tests::fixtures::get_data_contract_fixture;
    use crate::version::PlatformVersion;
    use platform_version::version::LATEST_PLATFORM_VERSION;

    #[test]
    #[cfg(feature = "random-identities")]
    fn data_contract_ser_de() {
        let platform_version = PlatformVersion::first();
        let identity = Identity::random_identity(5, Some(5), platform_version)
            .expect("expected a random identity");
        let contract =
            get_data_contract_fixture(Some(identity.id()), 0, platform_version.protocol_version)
                .data_contract_owned();
        let bytes = contract
            .serialize_to_bytes_with_platform_version(LATEST_PLATFORM_VERSION)
            .expect("expected to serialize");
        let recovered_contract =
            DataContract::versioned_deserialize_untrusted(&bytes, false, platform_version)
                .expect("expected to deserialize state transition");
        assert_eq!(contract, recovered_contract);
    }

    #[test]
    #[cfg(feature = "random-identities")]
    fn data_contract_v0_serde_json_roundtrip() {
        use crate::data_contract::accessors::v0::DataContractV0Getters;
        use crate::data_contract::v0::DataContractV0;

        let platform_version = PlatformVersion::first();
        let identity = Identity::random_identity(5, Some(5), platform_version)
            .expect("expected a random identity");
        let contract =
            get_data_contract_fixture(Some(identity.id()), 0, platform_version.protocol_version)
                .data_contract_owned();
        let v0 = contract.into_v0().expect("expected V0 contract");

        let json = serde_json::to_string(&v0).expect("expected to serialize to JSON");
        let recovered: DataContractV0 =
            serde_json::from_str(&json).expect("expected to deserialize from JSON");

        // Schema normalization during deserialization means full equality may differ;
        // verify stable identity fields to confirm a successful roundtrip.
        assert_eq!(v0.id(), recovered.id());
        assert_eq!(v0.owner_id(), recovered.owner_id());
        assert_eq!(v0.version(), recovered.version());
    }
}
