use platform_value::Value;
use platform_version::TryFromPlatformVersioned;

use crate::consensus::basic::decode::SerializedObjectParsingError;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;

use crate::data_contract::config::DataContractConfig;
#[cfg(feature = "value-conversion")]
use crate::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use crate::data_contract::created_data_contract::CreatedDataContract;
use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
#[cfg(feature = "value-conversion")]
use crate::data_contract::v0::DataContractV0;
use crate::data_contract::{
    leaves_out_the_schema_checks_of, DataContract, INITIAL_DATA_CONTRACT_VERSION,
};
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
#[cfg(feature = "state-transitions")]
use crate::state_transition::data_contract_create_transition::DataContractCreateTransition;
#[cfg(feature = "state-transitions")]
use crate::state_transition::data_contract_update_transition::DataContractUpdateTransition;

#[cfg(feature = "value-conversion")]
use crate::data_contract::v1::DataContractV1;
use crate::prelude::IdentityNonce;
use crate::version::PlatformVersion;
use crate::{errors::ProtocolError, prelude::Identifier};

/// The version 0 implementation of the data contract factory.
///
/// This implementation manages the creation, validation, and serialization of data contracts.
/// It uses a protocol_version, a DataContractValidator, and an EntropyGenerator for its operations.
pub struct DataContractFactoryV0 {
    /// The feature version used by this factory.
    protocol_version: u32,
}

impl DataContractFactoryV0 {
    pub fn new(protocol_version: u32) -> Self {
        Self { protocol_version }
    }

    /// Create Data Contract
    pub fn create_with_value_config(
        &self,
        owner_id: Identifier,
        identity_nonce: IdentityNonce,
        documents: Value,
        config: Option<Value>,
        definitions: Option<Value>,
    ) -> Result<CreatedDataContract, ProtocolError> {
        let platform_version = PlatformVersion::get(self.protocol_version)?;

        // We need to transform the value into a data contract config
        let config = config
            .map(|config_value| DataContractConfig::from_value(config_value, platform_version))
            .transpose()?;
        self.create(owner_id, identity_nonce, documents, config, definitions)
    }

    /// Create Data Contract
    pub fn create(
        &self,
        owner_id: Identifier,
        identity_nonce: IdentityNonce,
        documents: Value,
        config: Option<DataContractConfig>,
        definitions: Option<Value>,
    ) -> Result<CreatedDataContract, ProtocolError> {
        let data_contract_id =
            DataContract::generate_data_contract_id_v0(owner_id.to_buffer(), identity_nonce);

        self.create_with_id(
            data_contract_id,
            owner_id,
            identity_nonce,
            documents,
            config,
            definitions,
        )
    }

    /// Create Data Contract under a given id instead of the one derived from the owner and
    /// the nonce.
    ///
    /// For the system contracts, whose ids are published constants: the document types keep
    /// the id of the contract they belong to, and the checks that compare against it (a key
    /// reference's `boundTo`, which requires the key bound to this contract, and a lookup into
    /// a document type of the same contract) have to see the real one.
    pub fn create_with_id(
        &self,
        data_contract_id: Identifier,
        owner_id: Identifier,
        identity_nonce: IdentityNonce,
        documents: Value,
        config: Option<DataContractConfig>,
        definitions: Option<Value>,
    ) -> Result<CreatedDataContract, ProtocolError> {
        self.create_with_id_validating(
            data_contract_id,
            owner_id,
            identity_nonce,
            documents,
            config,
            definitions,
            true,
        )
    }

    /// [`Self::create_with_id`] for a contract whose source is this crate's own, a system
    /// contract: asked for full validation, as it always was, but where this build refuses
    /// that as not supported ([`leaves_out_the_schema_checks_of`]: protocol versions 1 to 14
    /// in a client's build), so that a client still loads a system contract there. A node's
    /// build refuses it nowhere, and a build without `validation` reads a system contract
    /// with the checks it has, as before.
    pub(crate) fn create_own_with_id(
        &self,
        data_contract_id: Identifier,
        owner_id: Identifier,
        identity_nonce: IdentityNonce,
        documents: Value,
        config: Option<DataContractConfig>,
        definitions: Option<Value>,
    ) -> Result<CreatedDataContract, ProtocolError> {
        let platform_version = PlatformVersion::get(self.protocol_version)?;
        self.create_with_id_validating(
            data_contract_id,
            owner_id,
            identity_nonce,
            documents,
            config,
            definitions,
            !leaves_out_the_schema_checks_of(platform_version),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn create_with_id_validating(
        &self,
        data_contract_id: Identifier,
        owner_id: Identifier,
        identity_nonce: IdentityNonce,
        documents: Value,
        config: Option<DataContractConfig>,
        definitions: Option<Value>,
        full_validation: bool,
    ) -> Result<CreatedDataContract, ProtocolError> {
        let platform_version = PlatformVersion::get(self.protocol_version)?;

        let defs = definitions
            .map(|defs| defs.into_btree_string_map())
            .transpose()
            .map_err(ProtocolError::ValueError)?;

        let documents_map = documents
            .into_btree_string_map()
            .map_err(ProtocolError::ValueError)?;

        let format = DataContractInSerializationFormat::V0(DataContractInSerializationFormatV0 {
            id: data_contract_id,
            config: config.unwrap_or(DataContractConfig::default_for_version(platform_version)?),
            version: INITIAL_DATA_CONTRACT_VERSION,
            owner_id,
            document_schemas: documents_map,
            schema_defs: defs,
        });

        let data_contract = DataContract::try_from_platform_versioned(
            format,
            full_validation,
            &mut vec![],
            platform_version,
        )?;

        CreatedDataContract::from_contract_and_identity_nonce(
            data_contract,
            identity_nonce,
            platform_version,
        )
    }

    #[cfg(feature = "value-conversion")]
    /// Create Data Contract from plain object
    pub fn create_from_object(
        &self,
        data_contract_object: Value,
        full_validation: bool,
    ) -> Result<DataContract, ProtocolError> {
        let platform_version = PlatformVersion::get(self.protocol_version)?;
        match platform_version
            .dpp
            .contract_versions
            .contract_structure_version
        {
            0 => {
                let v0 = if full_validation {
                    DataContractV0::from_value(data_contract_object, true, platform_version)?
                } else {
                    platform_value::from_value::<DataContractV0>(data_contract_object)
                        .map_err(ProtocolError::ValueError)?
                };
                Ok(v0.into())
            }
            1 => {
                let v1 = if full_validation {
                    DataContractV1::from_value(data_contract_object, true, platform_version)?
                } else {
                    platform_value::from_value::<DataContractV1>(data_contract_object)
                        .map_err(ProtocolError::ValueError)?
                };
                Ok(v1.into())
            }
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContractFactoryV0::create_from_object".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Create Data Contract from buffer
    pub fn create_from_buffer(
        &self,
        buffer: Vec<u8>,
        #[cfg(feature = "validation")] skip_validation: bool,
    ) -> Result<DataContract, ProtocolError> {
        let platform_version = PlatformVersion::get(self.protocol_version)?;
        #[cfg(not(feature = "validation"))]
        let skip_validation = true;

        let data_contract: DataContract = DataContract::versioned_deserialize_untrusted(
            buffer.as_slice(),
            !skip_validation,
            platform_version,
        )
        .map_err(|e| {
            ConsensusError::BasicError(BasicError::SerializedObjectParsingError(
                SerializedObjectParsingError::new(format!("Decode protocol entity: {:#?}", e)),
            ))
        })?;

        // TODO: We validate Data Contract on creation.
        //   Should we disable it when flag is off?
        // #[cfg(feature = "validation")]
        // {
        //     if !skip_validation {
        //         self.validate_data_contract(&data_contract.to_cleaned_object()?)?;
        //     }
        // }

        Ok(data_contract)
    }

    // TODO: We validate Data Contract on creation.
    //   Should we disable it when flag is off?
    // #[cfg(feature = "validation")]
    // pub fn validate_data_contract(&self, raw_data_contract: &Value) -> Result<(), ProtocolError> {
    //     let platform_version = PlatformVersion::get(self.protocol_version)?;
    //     let data_contract = DataContract::from_object(raw_data_contract.clone(), platform_version)?;
    //     let result = data_contract.validate_schema(platform_version)?;
    //
    //     if !result.is_valid() {
    //         return Err(ProtocolError::InvalidDataContractError(
    //             InvalidDataContractError::new(result.errors, raw_data_contract.to_owned()),
    //         ));
    //     }
    //
    //     Ok(())
    // }

    #[cfg(feature = "state-transitions")]
    pub fn create_unsigned_data_contract_create_transition(
        &self,
        created_data_contract: CreatedDataContract,
    ) -> Result<DataContractCreateTransition, ProtocolError> {
        DataContractCreateTransition::try_from_platform_versioned(
            created_data_contract,
            PlatformVersion::get(self.protocol_version)?,
        )
    }

    #[cfg(feature = "state-transitions")]
    pub fn create_unsigned_data_contract_update_transition(
        &self,
        data_contract: DataContract,
        identity_contract_nonce: IdentityNonce,
    ) -> Result<DataContractUpdateTransition, ProtocolError> {
        DataContractUpdateTransition::try_from_platform_versioned(
            (data_contract, identity_contract_nonce),
            PlatformVersion::get(self.protocol_version)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::document_type::definition::DocumentTypeDefinition;
    use crate::data_contract::schema::DataContractSchemaMethodsV0;

    use crate::serialization::PlatformSerializableWithPlatformVersion;
    use crate::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
    use crate::state_transition::StateTransitionLike;
    use crate::tests::fixtures::get_data_contract_fixture;

    pub struct TestData {
        created_data_contract: CreatedDataContract,
        raw_data_contract: Value,
        factory: DataContractFactoryV0,
    }

    fn get_test_data() -> TestData {
        let platform_version = PlatformVersion::latest();
        let created_data_contract =
            get_data_contract_fixture(None, 0, platform_version.protocol_version);

        let raw_data_contract =
            platform_value::to_value(created_data_contract.data_contract()).unwrap();

        let factory = DataContractFactoryV0::new(platform_version.protocol_version);
        TestData {
            created_data_contract,
            raw_data_contract,
            factory,
        }
    }

    #[test]
    fn should_create_data_contract_with_specified_name_and_docs_definition() {
        let TestData {
            created_data_contract,
            raw_data_contract,
            factory,
        } = get_test_data();

        let data_contract = created_data_contract.data_contract_owned();

        let raw_defs = raw_data_contract
            .get_value("schemaDefs")
            .expect("documents property should exist")
            .clone();

        let raw_documents = raw_data_contract
            .get_value("documentSchemas")
            .expect("documents property should exist")
            .clone();

        let result = factory
            .create_with_value_config(
                data_contract.owner_id(),
                1,
                raw_documents,
                None,
                Some(raw_defs),
            )
            .expect("Data Contract should be created")
            .data_contract_owned();

        assert_eq!(data_contract.version(), result.version());
        // id is generated based on entropy which is different every time the `create` call is used
        assert_eq!(data_contract.id().len(), result.id().len());
        assert_ne!(data_contract.id(), result.id());
        assert_eq!(data_contract.schema_defs(), result.schema_defs());
        assert_eq!(data_contract.document_schemas(), result.document_schemas());
        assert_eq!(data_contract.owner_id(), result.owner_id());
    }

    #[tokio::test]
    async fn should_crate_data_contract_from_object() {
        let _platform_version = PlatformVersion::latest();

        let TestData {
            created_data_contract,
            raw_data_contract,
            factory,
        } = get_test_data();

        let data_contract = created_data_contract.data_contract_owned();

        let result = factory
            .create_from_object(raw_data_contract, false)
            .expect("Data Contract should be created");

        assert_eq!(data_contract.version(), result.version());
        assert_eq!(data_contract.id(), result.id());
        assert_eq!(data_contract.owner_id(), result.owner_id());
        assert_eq!(data_contract.document_types(), result.document_types());
    }

    #[tokio::test]
    async fn should_create_data_contract_from_buffer() {
        let platform_version = PlatformVersion::latest();

        let TestData {
            created_data_contract,
            factory,
            ..
        } = get_test_data();

        let data_contract = created_data_contract.data_contract_owned();

        let serialized_data_contract = data_contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("should be serialized to buffer");
        let result = factory
            .create_from_buffer(serialized_data_contract, false)
            .expect("Data Contract should be created from the buffer");

        assert_eq!(data_contract.version(), result.version());
        assert_eq!(data_contract.id(), result.id());
        assert_eq!(data_contract.owner_id(), result.owner_id());
        assert_eq!(data_contract.document_types(), result.document_types());
    }

    #[test]
    fn should_create_data_contract_create_transition_from_data_contract() {
        let platform_version = PlatformVersion::latest();

        let TestData {
            created_data_contract,
            factory,
            raw_data_contract,
        } = get_test_data();

        let result = factory
            .create_unsigned_data_contract_create_transition(created_data_contract.clone())
            .expect("Data Contract Transition should be created");

        assert_eq!(
            platform_version
                .dpp
                .state_transition_serialization_versions
                .contract_create_state_transition
                .default_current_version,
            result.state_transition_protocol_version()
        );
        assert_eq!(
            created_data_contract.identity_nonce(),
            result.identity_nonce()
        );

        // The transition carries the contract in the format a transition built at this
        // protocol version carries: typed definitions from protocol version 16
        assert_eq!(
            result.data_contract(),
            &DataContractInSerializationFormat::try_from_data_contract_for_transition(
                created_data_contract.data_contract(),
                platform_version,
            )
            .expect("expected the carried format")
        );

        let mut contract_value = platform_value::to_value(
            DataContract::try_from_platform_versioned(
                result.data_contract().to_owned(),
                false,
                &mut vec![],
                platform_version,
            )
            .unwrap(),
        )
        .unwrap();

        // A document schema built from a typed definition is the one the definition writes back
        // to, which lists its keywords in the definition's order: the schemas are compared as
        // the declarations they read as, and the rest of the contract as it is
        let mut raw_data_contract = raw_data_contract;
        let declarations = |contract: &mut Value| -> Vec<(String, DocumentTypeDefinition)> {
            contract
                .remove("documentSchemas")
                .expect("expected the document schemas")
                .into_btree_string_map()
                .expect("expected a map of document schemas")
                .into_iter()
                .map(|(name, schema)| {
                    let definition =
                        DocumentTypeDefinition::try_from_schema(&schema, platform_version)
                            .expect("expected the schema to read as a definition");
                    (name, definition)
                })
                .collect()
        };
        assert_eq!(
            declarations(&mut raw_data_contract),
            declarations(&mut contract_value)
        );
        assert_eq!(raw_data_contract, contract_value);
    }
}
