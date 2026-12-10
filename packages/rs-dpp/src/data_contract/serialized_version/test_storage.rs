//! For tests: a contract registered from definitions stored with the schemas they write back
//! to, a stored contract read back as a node reads its state, and a contract built from JSON
//! schemas, held as schemas.
//!
//! Protocol version 15 stores every contract in format version 2: its schemas, with each
//! document type compiled from them. The same format, holding the schemas a contract's
//! definitions write back to, is the oracle a contract stored as its definitions alone (format
//! version 3, from protocol version 16) is held to: what a contract loaded from its stored
//! definitions does, one loaded from the format version 2 of the same contract does.

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v2::DataContractInSerializationFormatV2;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{Identifier, Value};
use serde_json::Value as JsonValue;

/// `contract` as a node builds it from the schemas its definitions write back to: its format
/// version 1, each document type's schema and the `$defs` written back, read as a contract of
/// schemas is loaded, without validation. Every document type is parsed from its schema and
/// holds validators of its own. A clone of `contract` made to hold its schemas
/// (`DataContract::into_schema_holding`) is not that: a clone keeps the validators built so
/// far, so it would check documents, and compile, with a validator built from a definition.
pub(crate) fn built_from_written_back_schemas(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let format = DataContractInSerializationFormatV1::from(contract.clone().into_schema_holding());
    DataContract::try_from_platform_versioned(format.into(), false, &mut vec![], platform_version)
}

/// The bytes of `contract` in format version 2: each document type holding the schema its
/// definition writes back to, the contract the `$defs` its definitions write back to, and
/// each document type compiled from them, with nothing built from a definition
/// ([`built_from_written_back_schemas`]).
pub(crate) fn schema_storage_bytes(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let from_schemas = built_from_written_back_schemas(contract, platform_version)?;
    let format = DataContractInSerializationFormat::V2(
        DataContractInSerializationFormatV2::try_from_data_contract(
            &from_schemas,
            platform_version,
        )?,
    );
    bincode::encode_to_vec(format, PLATFORM_BINCODE_CONFIG)
        .map_err(|error| ProtocolError::PlatformSerializationError(error.to_string()))
}

/// The contract `bytes` hold, read as Drive reads its own state: without validation, its
/// document types read back from their compiled forms.
pub(crate) fn loaded_from_storage(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::versioned_deserialize_trusted(bytes, false, platform_version)
}

/// A contract of the document types `schemas`, a map of names to JSON schemas, and the `$defs`
/// `schema_defs`, at `version`, built from its schemas at the latest protocol version: as a
/// client builds a contract from JSON (`full_validation` on), or as a node reads a contract
/// stored with its schemas (off), where what it declares need not register. It holds its
/// schemas. Two contracts of one `seed` have one id and one owner.
pub(crate) fn contract_of_schemas(
    seed: u8,
    version: u32,
    schemas: JsonValue,
    schema_defs: Option<JsonValue>,
    full_validation: bool,
) -> Result<DataContract, ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::new([seed; 32]),
        config: DataContractConfig::default_for_version(platform_version)?,
        version,
        owner_id: Identifier::new([seed.wrapping_add(1); 32]),
        schema_defs: schema_defs
            .map(|defs| Value::from(defs).into_btree_string_map())
            .transpose()?,
        document_schemas: Value::from(schemas).into_btree_string_map()?,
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
    DataContract::try_from_platform_versioned(
        format.into(),
        full_validation,
        &mut vec![],
        platform_version,
    )
}

#[cfg(all(test, feature = "validation"))]
mod tests {
    use super::{built_from_written_back_schemas, contract_of_schemas};
    use crate::data_contract::accessors::v0::DataContractV0Getters;
    use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
    use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use crate::data_contract::document_type::definition::{
        schemas_written, DocumentTypeDefinition, SchemaDefinitions,
    };
    use crate::data_contract::document_type::schema::{
        definition_walks, validate_definition_max_depth,
    };
    use crate::data_contract::document_type::{definitions_written_back, write_backs};
    use crate::data_contract::serialized_version::{
        DataContractInSerializationFormat, UnauthenticatedContractError,
    };
    use crate::data_contract::DataContract;
    use crate::version::PlatformVersion;
    use serde_json::json;

    /// Whether the native validator of the contract's `note` is built, in either way
    /// generation 0 reads a `type` that names an integer type.
    fn holds_a_built_validator(contract: &DataContract) -> bool {
        let validators = contract
            .document_types()
            .get("note")
            .expect("expected the document type")
            .json_schema_validator_ref();
        [false, true].into_iter().any(|integer_type_names| {
            validators
                .native(0, integer_type_names)
                .is_some_and(|slot| slot.get().is_some())
        })
    }

    /// A contract held as definitions builds each document type's validator from its
    /// definition, the first time one of its documents is checked or the type is compiled, and
    /// the same contract made to hold its schemas keeps that validator. Storing it builds
    /// none: it is stored as its definitions alone. The oracle is built from the schemas
    /// instead, so what it compiles each document type with is built from the schema.
    #[test]
    fn should_build_the_schema_oracle_with_no_validator_built_from_a_definition() {
        let platform_version = PlatformVersion::latest();
        let from_schemas = contract_of_schemas(
            60,
            1,
            json!({
                "note": {
                    "type": "object",
                    "properties": {
                        "message": { "type": "string", "maxLength": 100, "position": 0 },
                    },
                    "additionalProperties": false,
                },
            }),
            None,
            false,
        )
        .expect("expected the contract to build from its schemas");
        let built = DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &from_schemas,
                platform_version,
            )
            .expect("expected the contract as definitions"),
            false,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to build from its definitions");
        assert!(built.is_held_as_definitions());
        assert!(!holds_a_built_validator(&built));
        built
            .serialize_to_storage_bytes(platform_version)
            .expect("expected the contract to be stored");
        assert!(!holds_a_built_validator(&built));
        built
            .document_type_validation_schema("note", platform_version)
            .expect("expected the validation schema of the document type");
        assert!(holds_a_built_validator(&built));
        assert!(holds_a_built_validator(
            &built.clone().into_schema_holding()
        ));

        let oracle = built_from_written_back_schemas(&built, platform_version)
            .expect("expected the contract to build from the schemas written back");
        assert!(!oracle.is_held_as_definitions());
        assert!(!holds_a_built_validator(&oracle));
    }

    /// A contract of definitions is built without a schema being written: not its document
    /// types', and not its `$defs`. A node reads one stored as its definitions each time it is
    /// not in its cache, without the rules of registration, and registers one under them. Each
    /// asks whether the definitions would write, to refuse those that do not, and writes none.
    #[test]
    fn should_write_no_schema_to_read_or_register_a_contract_of_definitions() {
        let platform_version = PlatformVersion::latest();
        let referring = json!({
            "type": "object",
            "properties": { "p": { "$ref": "#/$defs/shared", "position": 0 } },
            "additionalProperties": false,
        });
        let from_schemas = contract_of_schemas(
            62,
            1,
            json!({ "first": referring, "second": referring, "third": referring }),
            Some(json!({
                "shared": {
                    "type": "object",
                    "properties": { "v": { "type": "i64", "position": 0 } },
                    "additionalProperties": false,
                },
            })),
            false,
        )
        .expect("expected the contract to build from its schemas");
        let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            &from_schemas,
            platform_version,
        )
        .expect("expected the contract as definitions");

        let written = || (schemas_written(), definitions_written_back(), write_backs());

        let before = written();
        let read = DataContract::try_from_platform_versioned(
            format.clone(),
            false,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to be read");
        assert_eq!(read.document_types().len(), 3);
        assert_eq!(written(), before, "a read from state wrote a schema");

        let before = written();
        DataContract::try_from_platform_versioned(
            format.clone(),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to register");
        assert_eq!(written(), before, "registration wrote a schema");

        // The same contract with tokens alone, whose `$defs` are checked on their own
        let DataContractInSerializationFormat::V3(mut tokens_alone) = format else {
            panic!("expected format version 3");
        };
        tokens_alone.document_definitions.clear();
        tokens_alone.tokens.insert(
            0,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        );
        let before = written();
        let registered = DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::V3(tokens_alone),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract of tokens alone to register");
        assert!(registered.document_types().is_empty());
        assert_eq!(
            written(),
            before,
            "registration of tokens alone wrote a schema"
        );

        // Asked for, the schema is written, once
        let before = write_backs();
        let first = read
            .document_types()
            .get("first")
            .expect("expected the document type");
        first.schema();
        first.schema();
        assert_eq!(write_backs(), before + 1);
    }

    /// The walk a reader of unauthenticated definitions runs before it builds anything holds a
    /// document type to reaching each of the contract's definitions once, through however
    /// many definitions it reaches it: a definition two members of another definition refer
    /// to is refused as one a member refers to twice is. So no definition is built into one
    /// document type twice, and a document type builds no more properties than the
    /// contract's definitions declare. This holds the count of properties, not the bytes or
    /// the time the build takes.
    #[test]
    fn should_refuse_unauthenticated_definitions_that_reach_one_definition_twice_through_another() {
        let platform_version = PlatformVersion::latest();
        let leaf = json!({
            "type": "object",
            "properties": { "v": { "type": "i64", "position": 0 } },
            "additionalProperties": false,
        });
        let referring = |name: &str, position: u32| json!({ "$ref": format!("#/$defs/{name}"), "position": position });
        let through_another = contract_of_schemas(
            63,
            1,
            json!({
                "item": {
                    "type": "object",
                    "properties": { "p": referring("twice", 0) },
                    "additionalProperties": false,
                },
            }),
            Some(json!({
                "leaf": leaf,
                "twice": {
                    "type": "object",
                    "properties": { "a": referring("leaf", 0), "b": referring("leaf", 1) },
                    "additionalProperties": false,
                },
            })),
            false,
        )
        .expect("expected the contract to load from its schemas");
        let format = DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            &through_another,
            platform_version,
        )
        .expect("expected the contract as definitions");

        let refusal = format
            .ensure_definitions_walk_before_unvalidated_build(platform_version)
            .expect_err("expected the walk to refuse the definitions");
        assert!(refusal.to_string().contains("contains cycles"), "{refusal}");
        assert!(matches!(
            DataContract::try_from_unauthenticated_stored_format(format, platform_version),
            Err(UnauthenticatedContractError::DefinitionsWalk(_))
        ));
    }

    /// The issue the walk of a contract answers: the walk of one document type enters the
    /// contract's definitions whole, so a contract cost the number of its document types times
    /// the size of its definitions before anything of it was built. A contract the walk accepts
    /// is answered with its definitions read once and no document type walked. One it refuses
    /// is refused by the walk of the document type at fault, with that walk's error, which is
    /// the error registration refuses the contract with.
    #[test]
    fn should_walk_a_contract_with_its_definitions_read_once() {
        let platform_version = PlatformVersion::latest();
        let leaf = json!({
            "type": "object",
            "properties": { "v": { "type": "i64", "position": 0 } },
            "additionalProperties": false,
        });
        let definitions: serde_json::Map<_, _> = (0..60)
            .map(|definition| (format!("d{definition}"), leaf.clone()))
            .collect();
        // Every other document type refers to a definition of its own, and `refused` to one
        // definition twice
        let contract = |refused: Option<usize>| {
            let schemas: serde_json::Map<_, _> = (0..60)
                .map(|document_type| {
                    let property = |position: u32| {
                        if document_type % 2 == 0 {
                            json!({ "$ref": format!("#/$defs/d{document_type}"), "position": position })
                        } else {
                            json!({ "type": "i64", "position": position })
                        }
                    };
                    let mut properties = serde_json::Map::new();
                    properties.insert("p".to_string(), property(0));
                    if refused == Some(document_type) {
                        properties.insert("q".to_string(), property(1));
                    }
                    (
                        format!("t{document_type}"),
                        json!({
                            "type": "object",
                            "properties": properties,
                            "additionalProperties": false,
                        }),
                    )
                })
                .collect();
            let contract = contract_of_schemas(
                64,
                1,
                serde_json::Value::Object(schemas),
                Some(serde_json::Value::Object(definitions.clone())),
                false,
            )
            .expect("expected the contract to load from its schemas");
            DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &contract,
                platform_version,
            )
            .expect("expected the contract as definitions")
        };

        let accepted = contract(None);
        let walks = definition_walks();
        assert!(accepted
            .first_definition_depth_error(platform_version)
            .expect("expected the walk to run")
            .is_none());
        accepted
            .ensure_definitions_walk_before_unvalidated_build(platform_version)
            .expect("expected the walk to accept the contract");
        assert_eq!(definition_walks(), walks, "a document type was walked");
        DataContract::try_from_platform_versioned(
            accepted.clone(),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract to register");
        DataContract::try_from_unauthenticated_stored_format(accepted, platform_version)
            .expect("expected the contract to build from unauthenticated bytes");

        let refused = contract(Some(30));
        let walks = definition_walks();
        let refusal = refused
            .first_definition_depth_error(platform_version)
            .expect("expected the walk to run")
            .expect("expected the walk to refuse the contract");
        assert_eq!(
            definition_walks(),
            walks + 1,
            "the document type at fault alone is walked"
        );
        let DataContractInSerializationFormat::V3(definitions_held) = &refused else {
            panic!("expected format version 3");
        };
        let DocumentTypeDefinition::V0(at_fault) = definitions_held
            .document_definitions
            .get("t30")
            .expect("expected the document type");
        let walked = validate_definition_max_depth(
            Some(at_fault),
            definitions_held
                .definitions
                .as_ref()
                .map(|SchemaDefinitions::V0(definitions)| definitions),
            platform_version,
        )
        .expect("expected the walk to run");
        assert_eq!(format!("{refusal:?}"), format!("{:?}", walked.errors[0]));
        assert!(refusal.to_string().contains("contains cycles"), "{refusal}");
        let registration = DataContract::try_from_platform_versioned(
            refused.clone(),
            true,
            &mut vec![],
            platform_version,
        )
        .expect_err("expected registration to refuse the contract");
        assert!(
            registration.to_string().contains(&refusal.to_string()),
            "{registration}"
        );
        assert!(matches!(
            DataContract::try_from_unauthenticated_stored_format(refused, platform_version),
            Err(UnauthenticatedContractError::DefinitionsWalk(_))
        ));
    }
}
