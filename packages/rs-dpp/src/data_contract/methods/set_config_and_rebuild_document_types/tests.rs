//! A config edit rebuilds the document types compiled from the config, or changes nothing.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::v0::{DataContractConfigGettersV0, DataContractConfigSettersV0};
use crate::data_contract::config::v1::{DataContractConfigGettersV1, DataContractConfigSettersV1};
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::DocumentPropertyType;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformSerializableWithPlatformVersion,
};
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use serde_json::{json, Value as JsonValue};
use std::collections::BTreeMap;

/// The latest protocol version's default config, with integer properties sized or not.
fn config_sizing_integers(sized_integer_types: bool) -> DataContractConfig {
    let mut config = DataContractConfig::default_for_version(PlatformVersion::latest())
        .expect("expected the default config");
    config.set_sized_integer_types_enabled(sized_integer_types);
    config
}

/// A contract of the document types `schemas`, a map of names to JSON schemas, under
/// `config`, built from its schemas at the latest protocol version as a client builds one from
/// JSON. It holds its schemas.
fn contract_of_schemas_under(config: DataContractConfig, schemas: JsonValue) -> DataContract {
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::new([70; 32]),
        config,
        version: 1,
        owner_id: Identifier::new([71; 32]),
        schema_defs: None,
        document_schemas: Value::from(schemas)
            .into_btree_string_map()
            .expect("expected a map of schemas"),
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
        true,
        &mut vec![],
        PlatformVersion::latest(),
    )
    .expect("expected the contract to build from its schemas")
}

/// One document type, `note`, with an integer property `count` bounded 0..255: a 64-bit
/// integer with integer properties unsized, and a `U8` sized.
fn counter_note() -> JsonValue {
    json!({
        "note": {
            "type": "object",
            "properties": {
                "count": { "type": "integer", "minimum": 0, "maximum": 255, "position": 0 },
            },
            "additionalProperties": false,
        },
    })
}

/// The type `contract` holds the property `property` of its document type `document_type` as.
fn property_type(
    contract: &DataContract,
    document_type: &str,
    property: &str,
) -> DocumentPropertyType {
    contract
        .document_type_for_name(document_type)
        .expect("expected the document type")
        .flattened_properties()
        .get(property)
        .expect("expected the property")
        .property_type
        .clone()
}

/// The contract whoever reads `contract`'s bytes as a client is given them at
/// `platform_version` holds.
fn read_back(contract: &DataContract, platform_version: &PlatformVersion) -> DataContract {
    let bytes = contract
        .serialize_to_bytes_with_platform_version(platform_version)
        .expect("expected the contract to serialize");
    DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
        .expect("expected the contract's bytes to read back")
}

/// The format version `contract`'s bytes as a client is given them at `platform_version`
/// lead with: 3 for typed definitions, 1 for JSON schemas.
fn client_format_version(contract: &DataContract, platform_version: &PlatformVersion) -> u32 {
    let bytes = contract
        .serialize_to_bytes_with_platform_version(platform_version)
        .expect("expected the contract to serialize");
    let (format_version, _) = bincode::decode_from_slice::<u32, _>(&bytes, PLATFORM_BINCODE_CONFIG)
        .expect("expected the bytes to lead with a format version");
    format_version
}

/// An integer property whose `maximum` is not an integer is a 64-bit integer while integer
/// properties are unsized, and does not compile once they are sized. Turning sizing on is
/// then refused, and nothing changes: not the config, whatever else it changes, and not the
/// document types.
#[test]
fn should_refuse_a_config_the_schemas_do_not_compile_under_and_leave_the_contract_unchanged() {
    let platform_version = PlatformVersion::latest();
    let mut contract = contract_of_schemas_under(
        config_sizing_integers(false),
        json!({
            "note": {
                "type": "object",
                "properties": {
                    "rating": { "type": "integer", "maximum": 1.5, "position": 0 },
                },
                "additionalProperties": false,
            },
        }),
    );
    assert_eq!(
        property_type(&contract, "note", "rating"),
        DocumentPropertyType::I64
    );
    let before = contract.clone();

    let mut config = config_sizing_integers(true);
    config.set_keeps_history(true);
    let result = contract.set_config_and_rebuild_document_types(config, platform_version);

    assert!(
        result.is_err(),
        "expected sizing a non-integer maximum to be refused, got {result:?}"
    );
    assert_eq!(contract, before);
    assert_eq!(contract.config(), before.config());
    assert_eq!(contract.document_types(), before.document_types());
    assert!(!contract.config().sized_integer_types());
    assert!(!contract.config().keeps_history());
}

/// An integer property bounded 0..255 is a 64-bit integer while integer properties are
/// unsized. Once the config sizes them it is a `U8`, as the contract read back from its own
/// bytes holds it.
#[test]
fn should_rebuild_an_integer_property_to_the_type_its_bounds_take_once_sizing_is_on() {
    let platform_version = PlatformVersion::latest();
    let mut contract = contract_of_schemas_under(config_sizing_integers(false), counter_note());
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::I64
    );

    contract
        .set_config_and_rebuild_document_types(config_sizing_integers(true), platform_version)
        .expect("expected the config to be set");

    assert!(contract.config().sized_integer_types());
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U8
    );
    assert!(!contract.is_held_as_definitions());
    assert_eq!(contract, read_back(&contract, platform_version));
}

/// `documentsKeepHistoryContractDefault` reaches a document type that does not declare
/// `documentsKeepHistory`, and not one that does.
#[test]
fn should_carry_a_contract_default_to_the_document_types_that_do_not_declare_it() {
    let platform_version = PlatformVersion::latest();
    let schema = |declared: Option<bool>| {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "message": { "type": "string", "maxLength": 100, "position": 0 },
            },
            "additionalProperties": false,
        });
        if let Some(keeps_history) = declared {
            schema["documentsKeepHistory"] = json!(keeps_history);
        }
        schema
    };
    let mut contract = contract_of_schemas_under(
        config_sizing_integers(true),
        json!({ "note": schema(None), "log": schema(Some(false)) }),
    );
    let keeps_history = |contract: &DataContract, name: &str| {
        contract
            .document_type_for_name(name)
            .expect("expected the document type")
            .documents_keep_history()
    };
    assert!(!keeps_history(&contract, "note"));
    assert!(!keeps_history(&contract, "log"));

    let mut config = contract.config().clone();
    config.set_documents_keep_history_contract_default(true);
    contract
        .set_config_and_rebuild_document_types(config, platform_version)
        .expect("expected the config to be set");

    assert!(contract.config().documents_keep_history_contract_default());
    assert!(keeps_history(&contract, "note"));
    assert!(!keeps_history(&contract, "log"));
    assert_eq!(contract, read_back(&contract, platform_version));
}

/// A contract held as typed definitions is rebuilt from them: it stays held as them, writes
/// no schema back, and is given to a client as them still (format version 3), its integer
/// property sized as the contract read back from those bytes holds it.
#[cfg(feature = "json-conversion")]
#[test]
fn should_keep_a_contract_held_as_definitions_held_as_them_and_its_bytes_in_their_format() {
    let platform_version = PlatformVersion::latest();
    let from_schemas = contract_of_schemas_under(config_sizing_integers(false), counter_note());
    let mut contract = DataContract::try_from_platform_versioned(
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
    assert!(contract.is_held_as_definitions());
    assert_eq!(client_format_version(&contract, platform_version), 3);
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::I64
    );

    contract
        .set_config_and_rebuild_document_types(config_sizing_integers(true), platform_version)
        .expect("expected the config to be set");

    assert!(contract.is_held_as_definitions());
    assert!(!contract.has_written_back_schema());
    assert_eq!(client_format_version(&contract, platform_version), 3);
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U8
    );
    assert_eq!(contract, read_back(&contract, platform_version));
}

/// A moderation declaration is refused where the protocol version cannot carry it (before
/// 14), as serializing the contract refuses it, and the contract is left as it was.
#[test]
fn should_refuse_a_moderation_declaration_the_protocol_version_can_not_carry() {
    let version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
    let mut contract = contract_of_schemas_under(config_sizing_integers(true), counter_note());
    let before = contract.clone();
    let moderated = contract
        .config()
        .clone()
        .with_moderation(Some(ContractModerationConfig {
            banlist: true,
            suspensions: false,
            moderators: Default::default(),
            warnings: false,
        }));

    assert!(matches!(
        contract.set_config_and_rebuild_document_types(moderated.clone(), version_13),
        Err(ProtocolError::NotSupported(_))
    ));
    assert_eq!(contract, before);

    contract
        .set_config_and_rebuild_document_types(moderated, PlatformVersion::latest())
        .expect("expected the declaration to be admitted at the latest protocol version");
    assert!(contract.config().moderation().is_some());
}

/// A contract of tokens alone declares no document type and no `$defs`, so it holds no schema
/// and counts as held as definitions. It has nothing to rebuild, and its config is edited at
/// protocol version 15, which builds no contract from definitions, as at the latest.
#[test]
fn should_edit_the_config_of_a_contract_of_tokens_alone_before_and_from_protocol_version_16() {
    for platform_version in [
        PlatformVersion::get(15).expect("expected protocol version 15"),
        PlatformVersion::latest(),
    ] {
        let format = DataContractInSerializationFormatV1 {
            id: Identifier::new([72; 32]),
            config: DataContractConfig::default_for_version(platform_version)
                .expect("expected the default config"),
            version: 1,
            owner_id: Identifier::new([73; 32]),
            schema_defs: None,
            document_schemas: BTreeMap::new(),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: Default::default(),
            tokens: [(
                0,
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
            )]
            .into_iter()
            .collect(),
            keywords: Default::default(),
            description: None,
        };
        let mut contract = DataContract::try_from_platform_versioned(
            format.into(),
            false,
            &mut vec![],
            platform_version,
        )
        .expect("expected the contract of tokens alone to build");
        assert!(contract.is_held_as_definitions());

        let mut config = contract.config().clone();
        config.set_can_be_deleted(!config.can_be_deleted());
        contract
            .set_config_and_rebuild_document_types(config.clone(), platform_version)
            .expect("expected the config to be set");

        assert_eq!(contract.config(), &config);
        assert!(contract.document_types().is_empty());
        assert!(contract.is_held_as_definitions());
    }
}

/// `set_config` assigns the config alone: the document types stay those of the config it
/// replaced, unlike those of the contract read back from its bytes. The edit that rebuilds
/// them is [`DataContract::set_config_and_rebuild_document_types`].
#[test]
fn should_leave_the_document_types_as_they_were_through_set_config() {
    let platform_version = PlatformVersion::latest();
    let mut contract = contract_of_schemas_under(config_sizing_integers(false), counter_note());
    let before = contract.clone();

    contract.set_config(config_sizing_integers(true));

    assert!(contract.config().sized_integer_types());
    assert_eq!(contract.document_types(), before.document_types());
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::I64
    );
    assert_eq!(
        property_type(&read_back(&contract, platform_version), "note", "count"),
        DocumentPropertyType::U8
    );
}
