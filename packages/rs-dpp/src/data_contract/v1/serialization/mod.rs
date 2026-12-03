use crate::data_contract::document_type::class_methods::consensus_or_protocol_required_fields_error;
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::validate_required_since_within_contract_version;
use crate::data_contract::document_type::{
    ContractSchemaDefinitions, DocumentType, DocumentTypeDeclaration, HeldSchemaDefs,
};
use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::{DataContract, DataContractV1, DocumentName};
use crate::version::{PlatformVersion, PlatformVersionCurrentVersion};
use crate::ProtocolError;
use std::collections::BTreeMap;

use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
use crate::data_contract::serialized_version::v4::DataContractInSerializationFormatV4;
use crate::validation::operations::ProtocolValidationOperation;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

impl Serialize for DataContractV1 {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let data_contract: DataContract = self.clone().into();
        let serialization_format = DataContractInSerializationFormatV1::from(data_contract);
        serialization_format.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DataContractV1 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let serialization_format = DataContractInSerializationFormatV1::deserialize(deserializer)?;
        let current_version = PlatformVersion::get_version_or_current_or_latest(None)
            .map_err(|e| serde::de::Error::custom(e.to_string()))?;
        // when deserializing from json/platform_value/cbor we always want to validate (as this is not coming from the state)
        DataContractV1::try_from_platform_versioned_v1(
            serialization_format,
            true,
            &mut vec![],
            current_version,
        )
        .map_err(serde::de::Error::custom)
    }
}

impl DataContractV1 {
    pub(in crate::data_contract) fn try_from_platform_versioned(
        value: DataContractInSerializationFormat,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        match value {
            DataContractInSerializationFormat::V0(serialization_format_v0) => {
                let data_contract = DataContractV1::try_from_platform_versioned_v0(
                    serialization_format_v0,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            DataContractInSerializationFormat::V1(serialization_format_v1) => {
                let data_contract = DataContractV1::try_from_platform_versioned_v1(
                    serialization_format_v1,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            // Fully validated, a stored contract is parsed from its schemas, which are checked,
            // since a caller asking for full validation does not trust the bytes; its compiled
            // types must then be what those schemas compile to at this version, so the contract
            // read is the one state holds, or none
            DataContractInSerializationFormat::V2(serialization_format_v2) if full_validation => {
                let DataContractInSerializationFormatV2 {
                    base,
                    document_types,
                } = serialization_format_v2;
                let data_contract = DataContractV1::try_from_platform_versioned_v1(
                    base,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;
                data_contract.ensure_compiled_as_parsed(&document_types, platform_version)?;

                Ok(data_contract)
            }
            DataContractInSerializationFormat::V2(serialization_format_v2) => {
                let data_contract =
                    DataContractV1::try_from_platform_versioned_v2(serialization_format_v2)?;

                Ok(data_contract)
            }
            DataContractInSerializationFormat::V3(serialization_format_v3) => {
                let data_contract = DataContractV1::try_from_platform_versioned_v3(
                    serialization_format_v3,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            // Fully validated, a contract stored as definitions is built from them, which are
            // checked, since a caller asking for full validation does not trust the bytes; its
            // compiled types must then be what those definitions compile to at this version,
            // as for a contract stored as schemas
            DataContractInSerializationFormat::V4(serialization_format_v4) if full_validation => {
                let DataContractInSerializationFormatV4 {
                    base,
                    document_types,
                } = serialization_format_v4;
                let data_contract = DataContractV1::try_from_platform_versioned_v3(
                    base,
                    full_validation,
                    validation_operations,
                    platform_version,
                )?;
                data_contract.ensure_compiled_as_parsed(&document_types, platform_version)?;

                Ok(data_contract)
            }
            DataContractInSerializationFormat::V4(serialization_format_v4) => {
                let data_contract =
                    DataContractV1::try_from_platform_versioned_v4(serialization_format_v4)?;

                Ok(data_contract)
            }
        }
    }

    /// A stored format version 4 contract read without full validation, as Drive reads its own
    /// state and proof verification reads state a proof authenticates: its document types read
    /// back from their compiled forms, each holding the typed definition stored beside it, and
    /// the contract holding its typed `$defs`. Nothing is parsed and no schema is written.
    /// Only state holds format version 4, written by consensus from a contract it fully
    /// validated; the untrusted decoders build bytes nothing vouches for from their
    /// definitions ([`DataContractInSerializationFormat::into_schema_form`]) and never reach
    /// here. Refuses compiled types that are not those of the definitions beside them, by
    /// name, which no writer produces. Charges no validation operations.
    pub(in crate::data_contract) fn try_from_platform_versioned_v4(
        data_contract_data: DataContractInSerializationFormatV4,
    ) -> Result<Self, ProtocolError> {
        let DataContractInSerializationFormatV4 {
            base,
            document_types,
        } = data_contract_data;
        let DataContractInSerializationFormatV3 {
            id,
            config,
            version,
            owner_id,
            definitions,
            document_definitions,
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups,
            tokens,
            keywords,
            description,
        } = base;

        if !document_types.keys().eq(document_definitions.keys()) {
            return Err(ProtocolError::CorruptedSerialization(
                "a stored contract's compiled document types are not those of its definitions"
                    .to_string(),
            ));
        }
        // The same names in the same order: each compiled type beside its definition
        let document_types = document_types
            .into_iter()
            .zip(document_definitions.into_values())
            .map(|((name, stored), definition)| {
                let document_type = stored.into_document_type(
                    &name,
                    id,
                    DocumentTypeDeclaration::Definition(Box::new(definition)),
                )?;
                Ok((name, document_type))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()?;

        Self::with_document_types(
            DataContractInSerializationFormatV1 {
                id,
                config,
                version,
                owner_id,
                schema_defs: None,
                document_schemas: BTreeMap::new(),
                created_at,
                updated_at,
                created_at_block_height,
                updated_at_block_height,
                created_at_epoch,
                updated_at_epoch,
                groups,
                tokens,
                keywords,
                description,
            },
            definitions.map(HeldSchemaDefs::from),
            document_types,
        )
    }

    /// A contract in format version 3, its document types built from their typed definitions
    /// ([`DocumentType::create_document_types_from_definitions`], refused before protocol
    /// version 16). Each document type keeps its definition and the contract its definitions,
    /// and neither a JSON schema: a reader of the schemas is given the ones they write back
    /// to, written when first asked for.
    #[cfg(feature = "json-conversion")]
    pub(in crate::data_contract) fn try_from_platform_versioned_v3(
        data_contract_data: DataContractInSerializationFormatV3,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let DataContractInSerializationFormatV3 {
            id,
            config,
            version,
            owner_id,
            definitions,
            document_definitions,
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups,
            tokens,
            keywords,
            description,
        } = data_contract_data;
        let document_types = DocumentType::create_document_types_from_definitions(
            id,
            1,
            config.version(),
            &document_definitions,
            definitions.as_ref(),
            &tokens,
            &config,
            full_validation,
            !tokens.is_empty(),
            validation_operations,
            platform_version,
        )?;

        Self::with_document_types(
            DataContractInSerializationFormatV1 {
                id,
                config,
                version,
                owner_id,
                schema_defs: None,
                document_schemas: BTreeMap::new(),
                created_at,
                updated_at,
                created_at_block_height,
                updated_at_block_height,
                created_at_epoch,
                updated_at_epoch,
                groups,
                tokens,
                keywords,
                description,
            },
            definitions.map(HeldSchemaDefs::from),
            document_types,
        )
    }

    /// A contract in format version 3 is built from typed definitions, which this crate reads
    /// only with the `json-conversion` feature.
    #[cfg(not(feature = "json-conversion"))]
    pub(in crate::data_contract) fn try_from_platform_versioned_v3(
        _data_contract_data: DataContractInSerializationFormatV3,
        _full_validation: bool,
        _validation_operations: &mut Vec<ProtocolValidationOperation>,
        _platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        Err(ProtocolError::NotSupported(
            "a contract in format version 3 is built from its typed definitions only with the \
             `json-conversion` feature"
                .to_string(),
        ))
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
            1,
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

        let data_contract = DataContractV1 {
            id,
            version,
            owner_id,
            document_types,
            config,
            schema_defs: schema_defs.map(HeldSchemaDefs::Schemas),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: Default::default(),
            tokens: Default::default(),
            keywords: Default::default(),
            description: None,
        };

        Ok(data_contract)
    }

    pub(in crate::data_contract) fn try_from_platform_versioned_v1(
        mut data_contract_data: DataContractInSerializationFormatV1,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let document_schemas = std::mem::take(&mut data_contract_data.document_schemas);
        let document_types = DocumentType::create_document_types_from_document_schemas(
            data_contract_data.id,
            1,
            data_contract_data.config.version(),
            document_schemas,
            data_contract_data.schema_defs.as_ref(),
            &data_contract_data.tokens,
            &data_contract_data.config,
            full_validation,
            !data_contract_data.tokens.is_empty(),
            validation_operations,
            platform_version,
        )?;

        let schema_defs = data_contract_data
            .schema_defs
            .take()
            .map(HeldSchemaDefs::Schemas);
        Self::with_document_types(data_contract_data, schema_defs, document_types)
    }

    /// A stored format version 2 contract read without full validation, as Drive reads its own
    /// state and proof verification reads state a proof authenticates: its document types read
    /// back from their compiled forms rather than parsed from their schemas, which is what the
    /// stored form spares. Only state holds format version 2, written by consensus from a
    /// contract it fully validated; the untrusted decoders read bytes nothing vouches for from
    /// their schemas ([`DataContractInSerializationFormat::into_schema_form`]) and never reach
    /// here. Refuses compiled types that are not those of the raw schemas beside them, by name,
    /// which no writer produces. Charges no validation operations.
    pub(in crate::data_contract) fn try_from_platform_versioned_v2(
        data_contract_data: DataContractInSerializationFormatV2,
    ) -> Result<Self, ProtocolError> {
        let DataContractInSerializationFormatV2 {
            mut base,
            document_types,
        } = data_contract_data;
        let document_schemas = std::mem::take(&mut base.document_schemas);

        if !document_types.keys().eq(document_schemas.keys()) {
            return Err(ProtocolError::CorruptedSerialization(
                "a stored contract's compiled document types are not those of its schemas"
                    .to_string(),
            ));
        }
        // The same names in the same order: each compiled type beside its schema
        let document_types = document_types
            .into_iter()
            .zip(document_schemas.into_values())
            .map(|((name, stored), schema)| {
                let document_type = stored.into_document_type(
                    &name,
                    base.id,
                    DocumentTypeDeclaration::Schema(schema),
                )?;
                Ok((name, document_type))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()?;

        let schema_defs = base.schema_defs.take().map(HeldSchemaDefs::Schemas);
        Self::with_document_types(base, schema_defs, document_types)
    }

    /// The contract of format version 1's fields, its raw schemas and `$defs` aside, with
    /// `document_types`, however they were read, and `schema_defs`, the `$defs` in the form
    /// the document types were read with: its `requiredSince` declarations checked against its
    /// version and its keywords lowercased, as every format version reads them.
    fn with_document_types(
        data_contract_data: DataContractInSerializationFormatV1,
        schema_defs: Option<HeldSchemaDefs>,
        document_types: BTreeMap<DocumentName, DocumentType>,
    ) -> Result<Self, ProtocolError> {
        let DataContractInSerializationFormatV1 {
            id,
            config,
            version,
            owner_id,
            document_schemas: _,
            schema_defs: _,
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups,
            tokens,
            keywords,
            description,
        } = data_contract_data;

        validate_required_since_within_contract_version(&document_types, version)
            .map_err(consensus_or_protocol_required_fields_error)?;

        Ok(DataContractV1 {
            id,
            version,
            owner_id,
            document_types,
            config,
            schema_defs,
            created_at,
            updated_at,
            created_at_block_height,
            updated_at_block_height,
            created_at_epoch,
            updated_at_epoch,
            groups,
            tokens,
            keywords: keywords
                .into_iter()
                .map(|keyword| keyword.to_lowercase())
                .collect(),
            description,
        })
    }

    /// Refuses `compiled`, a stored contract's compiled document types, unless they are what
    /// this contract, parsed from the same schemas or built from the same definitions, compiles
    /// to at `platform_version`: the same
    /// names, and for each the same stored form, what its documents are checked against
    /// included. A reader that fully validates a stored contract then holds the document types
    /// state holds, or an error, never others: after a protocol version that parses or builds
    /// differently, the stored contract is read as stored only by a reader that trusts its
    /// bytes.
    fn ensure_compiled_as_parsed(
        &self,
        compiled: &BTreeMap<DocumentName, DocumentTypeInSerializationFormat>,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        if !compiled.keys().eq(self.document_types.keys()) {
            return Err(ProtocolError::CorruptedSerialization(
                "a stored contract's compiled document types are not those of its schemas or \
                 definitions"
                    .to_string(),
            ));
        }
        for ((name, stored), document_type) in compiled.iter().zip(self.document_types.values()) {
            if !stored.is_compiled_from(
                document_type.as_ref(),
                ContractSchemaDefinitions::of_held(self.schema_defs.as_ref()),
                platform_version,
            )? {
                return Err(ProtocolError::CorruptedSerialization(format!(
                    "a stored contract's compiled document type {name} is not what protocol \
                     version {} compiles its schema to",
                    platform_version.protocol_version
                )));
            }
        }
        Ok(())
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
        // V1 of the contract is first present in protocol version 7
        let platform_version = PlatformVersion::get(7).expect("expected protocol version 7");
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
    fn data_contract_v1_serde_json_roundtrip() {
        use crate::data_contract::accessors::v0::DataContractV0Getters;
        use crate::data_contract::DataContractV1;

        // V1 contracts are first produced at platform version 9
        let platform_version = PlatformVersion::get(9).expect("expected protocol version 9");
        let identity = Identity::random_identity(5, Some(5), platform_version)
            .expect("expected a random identity");
        let contract =
            get_data_contract_fixture(Some(identity.id()), 0, platform_version.protocol_version)
                .data_contract_owned();
        let v1 = contract.into_v1().expect("expected V1 contract");

        let json = serde_json::to_string(&v1).expect("expected to serialize to JSON");
        let recovered: DataContractV1 =
            serde_json::from_str(&json).expect("expected to deserialize from JSON");

        // Schema normalization during deserialization means full equality may differ;
        // verify stable identity fields to confirm a successful roundtrip.
        assert_eq!(v1.id(), recovered.id());
        assert_eq!(v1.owner_id(), recovered.owner_id());
        assert_eq!(v1.version(), recovered.version());
    }

    /// A `secret` document type whose `encryptedMessage` carries `encryptedFor`
    /// when `encrypted` is set, and the same type without the keyword otherwise.
    #[cfg(feature = "random-identities")]
    fn secret_schema(encrypted: bool) -> platform_value::Value {
        use platform_value::platform_value;

        let mut encrypted_message = platform_value!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 1040,
            "position": 3
        });
        if encrypted {
            encrypted_message
                .insert(
                    "encryptedFor".to_string(),
                    platform_value!({
                        "recipient": "recipientId",
                        "recipientKey": "recipientKeyId",
                        "senderKey": "senderKeyId",
                        "scheme": "ecdh-secp256k1-aes256-cbc"
                    }),
                )
                .expect("expected to insert encryptedFor");
        }
        platform_value!({
            "type": "object",
            "properties": {
                "recipientId": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 0
                },
                "recipientKeyId": { "type": "integer", "minimum": 0, "maximum": 4294967295_u64, "position": 1 },
                "senderKeyId": { "type": "integer", "minimum": 0, "maximum": 4294967295_u64, "position": 2 },
                "encryptedMessage": encrypted_message
            },
            "required": ["recipientId", "recipientKeyId", "senderKeyId", "encryptedMessage"],
            "additionalProperties": false
        })
    }

    /// The declaration lives in the document schema the contract serializes, so
    /// a contract carrying it round-trips like any other and comes back with
    /// the declaration parsed; one without it serializes exactly as before.
    #[test]
    #[cfg(feature = "random-identities")]
    fn should_round_trip_a_contract_with_and_without_encrypted_for_through_platform_serialization()
    {
        use crate::data_contract::accessors::v0::DataContractV0Getters;
        use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use crate::data_contract::document_type::{
            EncryptedFor, EncryptedForRecipient, EncryptionScheme,
        };
        use crate::data_contract::schema::DataContractSchemaMethodsV0;

        let platform_version = PlatformVersion::latest();
        let identity = Identity::random_identity(5, Some(5), platform_version)
            .expect("expected a random identity");

        for encrypted in [true, false] {
            let mut contract = get_data_contract_fixture(
                Some(identity.id()),
                0,
                platform_version.protocol_version,
            )
            .data_contract_owned();
            contract
                .set_document_schema(
                    "secret",
                    secret_schema(encrypted),
                    true,
                    &mut Vec::new(),
                    platform_version,
                )
                .expect("expected to add the secret document type");

            let bytes = contract
                .serialize_to_bytes_with_platform_version(platform_version)
                .expect("expected to serialize");
            let recovered =
                DataContract::versioned_deserialize_untrusted(&bytes, true, platform_version)
                    .expect("expected to deserialize");
            assert_eq!(contract, recovered);

            let secret_type = recovered
                .document_type_for_name("secret")
                .expect("expected the secret document type");
            let encrypted_properties = secret_type.encrypted_properties();
            if encrypted {
                assert_eq!(
                    encrypted_properties,
                    vec![(
                        &"encryptedMessage".to_string(),
                        &EncryptedFor {
                            recipient: EncryptedForRecipient::Property("recipientId".to_string()),
                            recipient_key: "recipientKeyId".to_string(),
                            sender_key: "senderKeyId".to_string(),
                            scheme: EncryptionScheme::EcdhSecp256k1Aes256Cbc,
                        }
                    )]
                );
            } else {
                assert!(encrypted_properties.is_empty());
            }
        }
    }
}
