use crate::consensus::basic::data_contract::DocumentTypesAreMissingError;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::class_methods::{
    consensus_or_protocol_data_contract_error, consensus_or_protocol_required_fields_error,
};
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::serialized_version::{
    CompiledSizeFloorBudget, DocumentTypeInSerializationFormat,
};
use crate::data_contract::document_type::validate_required_since_within_contract_version;
use crate::data_contract::document_type::{
    ContractSchemaDefinitions, DocumentType, HeldSchemaDefs,
};
use crate::data_contract::serialized_version::v0::DataContractInSerializationFormatV0;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::{DataContract, DataContractV1, DocumentName, TokenContractPosition};
use crate::version::{PlatformVersion, PlatformVersionCurrentVersion};
use crate::ProtocolError;
use std::collections::BTreeMap;

use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
use crate::validation::operations::ProtocolValidationOperation;
use platform_value::Identifier;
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
            None,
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
                    None,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
            DataContractInSerializationFormat::V1(serialization_format_v1) => {
                let data_contract = DataContractV1::try_from_platform_versioned_v1(
                    serialization_format_v1,
                    full_validation,
                    None,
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
                    None,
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
                    None,
                    validation_operations,
                    platform_version,
                )?;

                Ok(data_contract)
            }
        }
    }

    /// A contract in format version 3, its document types built from their typed definitions
    /// ([`DocumentType::create_document_types_from_definitions`], refused before protocol
    /// version 16). Each document type keeps its definition and the contract its definitions,
    /// and neither a JSON schema: a reader of the schemas is given the ones they write back
    /// to, written when first asked for.
    ///
    /// This is also how a contract stored as definitions (from protocol version 16) is read
    /// back, by a node from its state without full validation and by a client from a proof:
    /// state holds no compiled document type, so each is built here, by the generations
    /// `platform_version`, the reading version, selects. The contract read is the one the
    /// create or update that stored it built, held as definitions.
    ///
    /// A document type is built from a definition with the `json-conversion` feature only.
    /// A contract that declares no document type and no `$defs` has nothing to build from
    /// one, and is read by one function in every build of this crate
    /// ([`document_types_of_a_contract_declaring_nothing`]): a contract of tokens alone is
    /// stored in this format from protocol version 16 by a build without the feature too,
    /// which must read back what it stored. One that declares shared roles is built from its
    /// definitions instead under the rules of registration, in a build that has them, so its
    /// roles are checked.
    ///
    /// `unauthenticated` is the bound of a build from stored bytes nothing has authenticated
    /// yet, and `None` for every other build
    /// ([`DocumentType::create_document_types_from_definitions`]).
    pub(in crate::data_contract) fn try_from_platform_versioned_v3(
        data_contract_data: DataContractInSerializationFormatV3,
        full_validation: bool,
        unauthenticated: Option<&mut CompiledSizeFloorBudget>,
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
        // Under the rules of registration a contract declaring shared roles is built from its
        // definitions even where it declares no document type, so that its roles are held to
        // the checks they are held to beside document types. Without those rules, or in a
        // build without them, nothing reads the roles here, and the contract is read as any
        // declaring nothing is
        let declares_roles = config.roles().is_some_and(|roles| !roles.is_empty());
        let document_types = if document_definitions.is_empty()
            && definitions.is_none()
            && !(full_validation && declares_roles && cfg!(feature = "validation"))
        {
            document_types_of_a_contract_declaring_nothing(
                id,
                !tokens.is_empty(),
                full_validation,
                platform_version,
            )?
        } else {
            document_types_built_from_definitions(
                id,
                &config,
                &document_definitions,
                definitions.as_ref(),
                &tokens,
                full_validation,
                unauthenticated,
                validation_operations,
                platform_version,
            )?
        };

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
            definitions.map(HeldSchemaDefs::of_definitions),
            document_types,
        )
    }

    /// A contract in format version 0, its document types parsed from their schemas, counted
    /// against `compiled_size_budget` as each is built where one is given
    /// ([`DocumentType::create_document_types_from_document_schemas_within`]).
    pub(in crate::data_contract) fn try_from_platform_versioned_v0(
        data_contract_data: DataContractInSerializationFormatV0,
        full_validation: bool,
        compiled_size_budget: Option<&mut CompiledSizeFloorBudget>,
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

        let document_types = DocumentType::create_document_types_from_document_schemas_within(
            id,
            1,
            config.version(),
            document_schemas,
            schema_defs.as_ref(),
            &BTreeMap::new(),
            &config,
            full_validation,
            false,
            compiled_size_budget,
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

    /// A contract in format version 1, its document types parsed from their schemas, counted
    /// against `compiled_size_budget` as each is built where one is given
    /// ([`DocumentType::create_document_types_from_document_schemas_within`]).
    pub(in crate::data_contract) fn try_from_platform_versioned_v1(
        mut data_contract_data: DataContractInSerializationFormatV1,
        full_validation: bool,
        compiled_size_budget: Option<&mut CompiledSizeFloorBudget>,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let document_schemas = std::mem::take(&mut data_contract_data.document_schemas);
        let document_types = DocumentType::create_document_types_from_document_schemas_within(
            data_contract_data.id,
            1,
            data_contract_data.config.version(),
            document_schemas,
            data_contract_data.schema_defs.as_ref(),
            &data_contract_data.tokens,
            &data_contract_data.config,
            full_validation,
            !data_contract_data.tokens.is_empty(),
            compiled_size_budget,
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
                let document_type = stored.into_document_type(&name, base.id, schema)?;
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
    /// this contract, parsed from the same schemas, compiles to at `platform_version`: the same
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
                "a stored contract's compiled document types are not those of its schemas"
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

/// The document types of a contract in format version 3 that declares no document type and
/// no `$defs`: none, or the refusal [`DocumentType::create_document_types_from_definitions`]
/// gives such a contract, in the order it gives them. Nothing here is built from a
/// definition, so this is the same function in every build of this crate, whatever its
/// features, and the build with every feature reads such a contract through it too.
///
/// It refuses, in this order: a protocol version that builds no contract from typed
/// definitions (before 16), a contract with no token either, which declares nothing at all,
/// and the rules of registration asked of a build compiled without them. Every later step of
/// the build from definitions reads a document type or a definition, and such a contract has
/// neither. A test holds this function to that build, at every protocol version.
fn document_types_of_a_contract_declaring_nothing(
    data_contract_id: Identifier,
    has_tokens: bool,
    full_validation: bool,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<DocumentName, DocumentType>, ProtocolError> {
    match platform_version
        .dpp
        .contract_versions
        .document_type_versions
        .class_method_versions
        .create_document_types_from_definitions
    {
        Some(0) => {}
        Some(version) => {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentType::create_document_types_from_definitions".to_string(),
                known_versions: vec![0],
                received: version,
            })
        }
        None => {
            return Err(ProtocolError::NotSupported(format!(
                "the document types of a contract are not built from typed definitions at \
                 protocol version {}",
                platform_version.protocol_version
            )))
        }
    }
    if !has_tokens {
        return Err(consensus_or_protocol_data_contract_error(
            DocumentTypesAreMissingError::new(data_contract_id).into(),
        ));
    }
    if full_validation && !cfg!(feature = "validation") {
        return Err(ProtocolError::NotSupported(
            "a contract is built from typed definitions under the rules of registration only \
             with the `validation` feature"
                .to_string(),
        ));
    }
    Ok(BTreeMap::new())
}

/// The document types of a contract in format version 3 that declares a document type or
/// `$defs`, built from its typed definitions
/// ([`DocumentType::create_document_types_from_definitions`]). Also how a client's config edit
/// rebuilds a contract held as definitions
/// ([`DataContract::set_config_and_rebuild_document_types`]).
#[cfg(feature = "json-conversion")]
#[allow(clippy::too_many_arguments)]
pub(in crate::data_contract) fn document_types_built_from_definitions(
    data_contract_id: Identifier,
    config: &DataContractConfig,
    document_definitions: &BTreeMap<DocumentName, DocumentTypeDefinition>,
    definitions: Option<&SchemaDefinitions>,
    tokens: &BTreeMap<TokenContractPosition, TokenConfiguration>,
    full_validation: bool,
    unauthenticated: Option<&mut CompiledSizeFloorBudget>,
    validation_operations: &mut Vec<ProtocolValidationOperation>,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<DocumentName, DocumentType>, ProtocolError> {
    DocumentType::create_document_types_from_definitions(
        data_contract_id,
        1,
        config.version(),
        document_definitions,
        definitions,
        tokens,
        config,
        full_validation,
        !tokens.is_empty(),
        unauthenticated,
        validation_operations,
        platform_version,
    )
}

/// A document type or a contract's `$defs` is built from a typed definition with the
/// `json-conversion` feature only: without it a contract in format version 3 that declares
/// either is refused.
#[cfg(not(feature = "json-conversion"))]
#[allow(clippy::too_many_arguments)]
pub(in crate::data_contract) fn document_types_built_from_definitions(
    _data_contract_id: Identifier,
    _config: &DataContractConfig,
    _document_definitions: &BTreeMap<DocumentName, DocumentTypeDefinition>,
    _definitions: Option<&SchemaDefinitions>,
    _tokens: &BTreeMap<TokenContractPosition, TokenConfiguration>,
    _full_validation: bool,
    _unauthenticated: Option<&mut CompiledSizeFloorBudget>,
    _validation_operations: &mut Vec<ProtocolValidationOperation>,
    _platform_version: &PlatformVersion,
) -> Result<BTreeMap<DocumentName, DocumentType>, ProtocolError> {
    Err(ProtocolError::NotSupported(
        "a contract in format version 3 that declares a document type or `$defs` is built \
         from its typed definitions only with the `json-conversion` feature"
            .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use crate::data_contract::DataContract;
    #[cfg(feature = "random-identities")]
    use crate::identity::accessors::IdentityGettersV0;
    #[cfg(feature = "random-identities")]
    use crate::identity::Identity;
    #[cfg(feature = "random-identities")]
    use crate::serialization::PlatformSerializableWithPlatformVersion;
    use crate::serialization::{
        PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
        PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    };
    #[cfg(feature = "random-identities")]
    use crate::tests::fixtures::get_data_contract_fixture;
    use crate::version::PlatformVersion;
    #[cfg(feature = "random-identities")]
    use platform_version::version::LATEST_PLATFORM_VERSION;

    /// A contract of tokens alone, with no document type and no `$defs`, as protocol version
    /// 15 registers it from a transition carrying schemas, none.
    fn contract_of_tokens_alone() -> DataContract {
        use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
        use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
        use crate::data_contract::config::DataContractConfig;
        use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
        use platform_value::Identifier;
        use std::collections::BTreeMap;

        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let format = DataContractInSerializationFormatV1 {
            id: Identifier::new([7; 32]),
            config: DataContractConfig::default_for_version(version_15)
                .expect("expected a default config"),
            version: 1,
            owner_id: Identifier::new([8; 32]),
            schema_defs: None,
            document_schemas: BTreeMap::new(),
            created_at: Some(1_700_000_000_000),
            updated_at: None,
            created_at_block_height: Some(10),
            updated_at_block_height: None,
            created_at_epoch: Some(3),
            updated_at_epoch: None,
            groups: Default::default(),
            tokens: [(
                0,
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
            )]
            .into_iter()
            .collect(),
            keywords: vec!["token".to_string()],
            description: Some("a contract of tokens alone".to_string()),
        };
        DataContract::try_from_platform_versioned(format.into(), false, &mut vec![], version_15)
            .expect("expected the contract of tokens alone to build")
    }

    /// A contract with no document type and no `$defs` holds no schema, so it is held as
    /// typed definitions, none, and stored from protocol version 16 in format version 3,
    /// wherever it was read from: here from the format version 2 protocol version 15 stored it
    /// in. Nothing in it is built from a definition, so every build of this crate reads it
    /// back, whatever its features: this test runs in a build without `json-conversion`, which
    /// builds no document type from a definition, as it runs with it. Each reader of a stored
    /// contract gives the contract that was stored, which is stored again as the same bytes.
    #[test]
    fn should_read_back_a_contract_declaring_nothing_stored_as_definitions_in_every_build() {
        use crate::data_contract::accessors::v0::DataContractV0Getters;
        use crate::data_contract::serialized_version::DataContractInSerializationFormat;
        use platform_serialization::PLATFORM_BINCODE_CONFIG;

        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let latest = PlatformVersion::latest();
        let registered = contract_of_tokens_alone();
        assert!(registered.document_types().is_empty());

        // Stored at protocol version 15, with the compiled document types it has none of
        let stored_at_15 = registered
            .serialize_to_storage_bytes(version_15)
            .expect("expected the contract to be stored at protocol version 15");
        assert_eq!(stored_at_15[0], 2);
        let loaded = DataContract::versioned_deserialize_trusted(&stored_at_15, false, version_15)
            .expect("expected the contract to load at protocol version 15");
        assert_eq!(loaded, registered);

        // Stored again at the latest version: it holds no schema, so as definitions, none
        assert!(loaded.is_held_as_definitions());
        let stored = loaded
            .serialize_to_storage_bytes(latest)
            .expect("expected the contract to be stored at the latest version");
        assert_eq!(stored[0], 3);

        // Read back as a node reads its state, as bytes nothing vouches for are read, and as
        // a proof's item is: the contract stored
        let from_state = DataContract::versioned_deserialize_trusted(&stored, false, latest)
            .expect("expected the stored contract to be read back");
        assert_eq!(from_state, loaded);
        assert!(from_state.is_held_as_definitions());
        assert_eq!(
            DataContract::versioned_deserialize_untrusted(&stored, false, latest)
                .expect("expected the stored contract to be read untrusted"),
            loaded
        );
        let (format, consumed) =
            bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
                &stored,
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected the stored contract to decode");
        assert_eq!(consumed, stored.len());
        assert_eq!(
            DataContract::try_from_unauthenticated_stored_format(format, latest)
                .expect("expected the stored contract to be built from a proof's bytes"),
            loaded
        );

        // Stored again, the same bytes
        assert_eq!(
            from_state
                .serialize_to_storage_bytes(latest)
                .expect("expected the contract to be stored again"),
            stored
        );
    }

    /// A contract that declares no document type and no `$defs` is read by a function every
    /// build of this crate has, in place of the build from typed definitions, which only a
    /// build with `json-conversion` has. The two give the same answer for such a contract: at
    /// every protocol version, with and without a token, under the rules of registration and
    /// without them, the same empty set of document types or the same refusal, and neither
    /// records a validation operation.
    #[test]
    #[cfg(feature = "json-conversion")]
    fn should_read_a_contract_declaring_nothing_as_the_build_from_definitions_reads_it() {
        use super::document_types_of_a_contract_declaring_nothing;
        use crate::data_contract::accessors::v0::DataContractV0Getters;
        use crate::data_contract::accessors::v1::DataContractV1Getters;
        use crate::data_contract::document_type::DocumentType;
        use platform_version::version::PLATFORM_VERSIONS;
        use std::collections::BTreeMap;

        let contract = contract_of_tokens_alone();
        let mut built = 0;
        let mut refused = 0;
        for platform_version in PLATFORM_VERSIONS {
            for has_tokens in [true, false] {
                let tokens = if has_tokens {
                    contract.tokens().clone()
                } else {
                    BTreeMap::new()
                };
                for full_validation in [false, true] {
                    let mut operations = vec![];
                    let from_definitions = DocumentType::create_document_types_from_definitions(
                        contract.id(),
                        1,
                        contract.config().version(),
                        &BTreeMap::new(),
                        None,
                        &tokens,
                        contract.config(),
                        full_validation,
                        has_tokens,
                        None,
                        &mut operations,
                        platform_version,
                    );
                    assert!(operations.is_empty());
                    let declaring_nothing = document_types_of_a_contract_declaring_nothing(
                        contract.id(),
                        has_tokens,
                        full_validation,
                        platform_version,
                    );
                    let case = format!(
                        "protocol version {}, tokens {has_tokens}, full validation \
                         {full_validation}",
                        platform_version.protocol_version
                    );
                    match (from_definitions, declaring_nothing) {
                        (Ok(from_definitions), Ok(declaring_nothing)) => {
                            assert!(from_definitions.is_empty(), "{case}");
                            assert!(declaring_nothing.is_empty(), "{case}");
                            assert!(has_tokens && platform_version.protocol_version >= 16);
                            built += 1;
                        }
                        (Err(from_definitions), Err(declaring_nothing)) => {
                            assert_eq!(
                                from_definitions.to_string(),
                                declaring_nothing.to_string(),
                                "{case}"
                            );
                            refused += 1;
                        }
                        (from_definitions, declaring_nothing) => panic!(
                            "{case}: the build from definitions gives {from_definitions:?}, \
                             and the read of a contract declaring nothing {declaring_nothing:?}"
                        ),
                    }
                }
            }
        }
        assert!(built >= 2 && refused > built);
    }

    /// A contract of tokens alone that declares shared roles is held, under the rules of
    /// registration, to the checks a contract with document types holds its roles to: a role
    /// finding its document in the contract, which declares no document type, is refused, and
    /// one finding it in another contract is built. Read without those rules, as a node reads
    /// its state, it is read as every contract declaring no document type is.
    #[test]
    #[cfg(feature = "validation")]
    fn should_hold_the_roles_of_a_contract_of_tokens_alone_to_the_rules_of_registration() {
        use crate::data_contract::accessors::v0::DataContractV0Getters;
        use crate::data_contract::config::role::ContractRole;
        use crate::data_contract::config::v3::DataContractConfigV3;
        use crate::data_contract::config::DataContractConfig;
        use crate::data_contract::serialized_version::DataContractInSerializationFormat;
        use platform_serialization::PLATFORM_BINCODE_CONFIG;
        use platform_value::platform_value;
        use std::collections::BTreeMap;

        let latest = PlatformVersion::latest();
        let stored = contract_of_tokens_alone()
            .serialize_to_storage_bytes(latest)
            .expect("expected the contract to be stored at the latest version");
        let (format, _) = bincode::decode_from_slice::<DataContractInSerializationFormat, _>(
            &stored,
            PLATFORM_BINCODE_CONFIG,
        )
        .expect("expected the stored contract to decode");
        let DataContractInSerializationFormat::V3(tokens_alone) = format else {
            panic!("the latest version stores a contract of tokens alone in format version 3");
        };
        let declaring = |role: platform_value::Value| {
            let mut format = tokens_alone.clone();
            format.config = DataContractConfig::V3(DataContractConfigV3 {
                roles: BTreeMap::from([(
                    "member".to_string(),
                    platform_value::from_value::<ContractRole>(role).expect("the role reads"),
                )]),
                ..DataContractConfigV3::default()
            });
            DataContractInSerializationFormat::V3(format)
        };
        let in_the_contract = declaring(platform_value!({
            "$formatVersion": "0",
            "documentType": "member",
            "findBy": { "identityId": "$actorId" },
        }));
        let in_another_contract = declaring(platform_value!({
            "$formatVersion": "0",
            "contractId": "CUjAw7eD64wmaznNrfC5sKdn4Lpr1wBvWKMjGLrmEs5h",
            "documentType": "member",
            "findBy": { "identityId": "$actorId" },
        }));

        let refusal = DataContract::try_from_platform_versioned(
            in_the_contract.clone(),
            true,
            &mut vec![],
            latest,
        )
        .expect_err("a role finding a document type the contract does not declare is refused");
        assert!(
            refusal
                .to_string()
                .contains("which is no document type of the contract"),
            "{refusal}"
        );
        DataContract::try_from_platform_versioned(in_another_contract, true, &mut vec![], latest)
            .expect("a role finding its document in another contract is built");
        let read =
            DataContract::try_from_platform_versioned(in_the_contract, false, &mut vec![], latest)
                .expect("read without the rules of registration, the contract is built");
        assert!(read.document_types().is_empty());
    }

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
