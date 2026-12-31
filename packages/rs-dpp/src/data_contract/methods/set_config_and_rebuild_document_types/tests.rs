//! A config edit rebuilds the document types compiled from the config, or changes nothing.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::v0::{
    DataContractConfigGettersV0, DataContractConfigSettersV0, DataContractConfigV0,
};
use crate::data_contract::config::v1::{DataContractConfigGettersV1, DataContractConfigSettersV1};
use crate::data_contract::config::v2::DataContractConfigGettersV2;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::DocumentPropertyType;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformSerializableWithPlatformVersion, ValueConvertible,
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
    contract_of_schemas_at(config, schemas, None, PlatformVersion::latest())
}

/// A contract of the document types `schemas` and the `$defs` `schema_defs` under `config`,
/// built from its schemas at `platform_version`, in the structure that version reads
/// contracts into, as a client builds one from JSON. It holds its schemas.
fn contract_of_schemas_at(
    config: DataContractConfig,
    schemas: JsonValue,
    schema_defs: Option<JsonValue>,
    platform_version: &PlatformVersion,
) -> DataContract {
    let format = DataContractInSerializationFormatV1 {
        id: Identifier::new([70; 32]),
        config,
        version: 1,
        owner_id: Identifier::new([71; 32]),
        schema_defs: schema_defs.map(schema_map),
        document_schemas: schema_map(schemas),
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
    DataContract::try_from_platform_versioned(format.into(), true, &mut vec![], platform_version)
        .expect("expected the contract to build from its schemas")
}

/// `schemas`, a JSON map of names to schemas, as a map of names to values.
fn schema_map(schemas: JsonValue) -> BTreeMap<String, Value> {
    Value::from(schemas)
        .into_btree_string_map()
        .expect("expected a map of schemas")
}

/// `contract`, built from schemas at the latest protocol version, as a client reads it back
/// held as typed definitions.
#[cfg(feature = "json-conversion")]
fn held_as_definitions(contract: &DataContract) -> DataContract {
    let platform_version = PlatformVersion::latest();
    // A definition names the type of each integer property, which these schemas leave to
    // their bounds
    let contract = &contract
        .naming_integer_types(platform_version)
        .expect("expected the contract to name its integer types");
    let contract = DataContract::try_from_platform_versioned(
        DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            contract,
            platform_version,
        )
        .expect("expected the contract as definitions"),
        false,
        &mut vec![],
        platform_version,
    )
    .expect("expected the contract to build from its definitions");
    assert!(contract.is_held_as_definitions());
    contract
}

/// Whether `result` is the refusal of an edit with a `NotSupported` error that says `what`.
fn refused_saying(result: Result<(), ProtocolError>, what: &str) -> bool {
    matches!(result, Err(ProtocolError::NotSupported(message)) if message.contains(what))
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
/// no schema back, and is given to a client as them still (format version 3). Its integer
/// property keeps the type its definition names, whatever the config's `sizedIntegerTypes`
/// says, as the contract read back from those bytes holds it.
#[cfg(feature = "json-conversion")]
#[test]
fn should_keep_a_contract_held_as_definitions_held_as_them_and_its_bytes_in_their_format() {
    let platform_version = PlatformVersion::latest();
    let mut contract = held_as_definitions(&contract_of_schemas_under(
        config_sizing_integers(false),
        counter_note(),
    ));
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
        DocumentPropertyType::I64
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

/// A contract of the structure of protocol versions 1 to 8 (structure 0) edited at a later
/// version (structure 1) is upgraded: it becomes the contract a reader at that version builds
/// from its bytes, so its documents are written in that contract's format before and after it
/// is saved and read again.
#[test]
fn should_upgrade_a_contract_of_protocol_versions_1_to_8_edited_at_a_later_version() {
    let latest = PlatformVersion::latest();
    let version_8 = PlatformVersion::get(8).expect("expected protocol version 8");
    let mut contract = contract_of_schemas_at(
        DataContractConfig::default_for_version(version_8).expect("expected the default config"),
        counter_note(),
        None,
        version_8,
    );
    assert!(matches!(contract, DataContract::V0(_)));

    let mut config = config_sizing_integers(false);
    config.set_keeps_history(true);
    contract
        .set_config_and_rebuild_document_types(config.clone(), latest)
        .expect("expected the contract to be upgraded and edited");

    assert!(matches!(contract, DataContract::V1(_)));
    assert_eq!(contract.config(), &config);
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::I64
    );
    assert_eq!(contract, read_back(&contract, latest));
}

/// A contract of the later structure edited at a protocol version before 9, which reads
/// contracts into the structure of protocol versions 1 to 8, has no form there: refused, and
/// nothing changes. Read at that version, it is edited.
#[test]
fn should_refuse_to_edit_a_contract_of_the_later_structure_before_protocol_version_9() {
    let version_8 = PlatformVersion::get(8).expect("expected protocol version 8");
    let mut contract = contract_of_schemas_under(config_sizing_integers(false), counter_note());
    assert!(matches!(contract, DataContract::V1(_)));
    let before = contract.clone();
    let config =
        DataContractConfig::default_for_version(version_8).expect("expected the default config");

    assert!(refused_saying(
        contract.set_config_and_rebuild_document_types(config.clone(), version_8),
        "read the contract at protocol version 8 first"
    ));
    assert_eq!(contract, before);

    let mut read = read_back(&contract, version_8);
    assert!(matches!(read, DataContract::V0(_)));
    read.set_config_and_rebuild_document_types(config, version_8)
        .expect("expected the contract read at the version to be edited");
}

/// Before protocol version 9 the config has no `sizedIntegerTypes`, so the contract read back
/// would hold every integer property as a 64-bit integer, while documents written under the
/// edited contract would hold a property of an object at the size its bounds take. A config
/// that sizes integer properties is refused there, as a contract transition refuses it, and
/// nothing changes. One that does not size them is admitted.
#[test]
fn should_refuse_sized_integer_types_where_the_protocol_version_has_no_such_config_field() {
    let version_8 = PlatformVersion::get(8).expect("expected protocol version 8");
    let mut contract = contract_of_schemas_at(
        DataContractConfig::default_for_version(version_8).expect("expected the default config"),
        json!({
            "note": {
                "type": "object",
                "properties": {
                    "meta": {
                        "type": "object",
                        "properties": {
                            "count": {
                                "type": "integer",
                                "minimum": 0,
                                "maximum": 255,
                                "position": 0,
                            },
                        },
                        "required": ["count"],
                        "additionalProperties": false,
                        "position": 0,
                    },
                },
                "required": ["meta"],
                "additionalProperties": false,
            },
        }),
        None,
        version_8,
    );
    let before = contract.clone();

    assert!(refused_saying(
        contract.set_config_and_rebuild_document_types(config_sizing_integers(true), version_8),
        "sizedIntegerTypes"
    ));
    assert_eq!(contract, before);

    contract
        .set_config_and_rebuild_document_types(config_sizing_integers(false), version_8)
        .expect("expected a config that does not size integers to be set");
    assert_eq!(
        property_type(&contract, "note", "meta.count"),
        DocumentPropertyType::I64
    );
}

/// The `$defs` `replace_document_schemas` compiles the document types against are kept with
/// them, so a later config edit, which rebuilds the types from the contract's `$defs`, keeps a
/// property they widened. A refused replacement changes neither.
#[test]
fn should_keep_the_defs_replace_document_schemas_compiles_with_through_a_config_edit() {
    let platform_version = PlatformVersion::latest();
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "count": { "$ref": "#/$defs/counter", "position": 0 },
            },
            "additionalProperties": false,
        },
    });
    fn counter_up_to(maximum: JsonValue) -> JsonValue {
        json!({ "counter": { "type": "integer", "minimum": 0, "maximum": maximum } })
    }
    let mut contract = contract_of_schemas_at(
        config_sizing_integers(true),
        schemas.clone(),
        Some(counter_up_to(json!(255))),
        platform_version,
    );
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U8
    );

    let widened = schema_map(counter_up_to(json!(65535)));
    contract
        .replace_document_schemas(
            schema_map(schemas.clone()),
            Some(widened.clone()),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the schemas to compile with the widened $defs");
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U16
    );
    assert_eq!(contract.schema_defs(), Some(&widened));

    let before = contract.clone();
    assert!(contract
        .replace_document_schemas(
            schema_map(schemas),
            Some(schema_map(counter_up_to(json!(1.5)))),
            true,
            &mut vec![],
            platform_version,
        )
        .is_err());
    assert_eq!(contract, before);

    let mut config = contract.config().clone();
    config.set_can_be_deleted(!config.can_be_deleted());
    contract
        .set_config_and_rebuild_document_types(config, platform_version)
        .expect("expected the config to be set");
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U16
    );
    assert_eq!(contract.schema_defs(), Some(&widened));
    assert_eq!(contract, read_back(&contract, platform_version));
}

/// A contract held as definitions whose one document type a client replaced with a schema
/// (`set_document_schema`) holds the other as a definition still, and is given to a client as
/// schemas. Edited, it is rebuilt from schemas: the contract read back from its own bytes.
#[cfg(feature = "json-conversion")]
#[test]
fn should_rebuild_a_contract_of_mixed_forms_as_the_contract_its_bytes_read_back_as() {
    let platform_version = PlatformVersion::latest();
    let note = counter_note()["note"].clone();
    let mut contract = held_as_definitions(&contract_of_schemas_under(
        config_sizing_integers(false),
        json!({ "note": note, "tally": note }),
    ));
    contract
        .set_document_schema(
            "note",
            Value::from(note),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("expected the schema to replace the document type");
    assert!(contract.document_types()["note"].definition().is_none());
    assert!(contract.document_types()["tally"].definition().is_some());
    assert!(!contract.is_held_as_definitions());

    contract
        .set_config_and_rebuild_document_types(config_sizing_integers(true), platform_version)
        .expect("expected the config to be set");

    assert!(!contract.is_held_as_definitions());
    assert_eq!(client_format_version(&contract, platform_version), 1);
    // The schema that replaced `note` says `"type": "integer"`, sized by its bounds once the
    // config sizes integers; `tally` is written back from a definition, which names its type
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U8
    );
    assert_eq!(
        property_type(&contract, "tally", "count"),
        DocumentPropertyType::I64
    );
    assert_eq!(contract, read_back(&contract, platform_version));
}

/// Protocol version 15 builds no contract from typed definitions: a contract held as them is
/// refused an edit there, and nothing changes.
#[cfg(feature = "json-conversion")]
#[test]
fn should_refuse_to_edit_a_contract_held_as_definitions_before_protocol_version_16() {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let mut contract = held_as_definitions(&contract_of_schemas_under(
        config_sizing_integers(false),
        counter_note(),
    ));
    let before = contract.clone();

    assert!(refused_saying(
        contract.set_config_and_rebuild_document_types(config_sizing_integers(true), version_15),
        "typed definitions"
    ));
    assert_eq!(contract, before);
    assert!(contract.is_held_as_definitions());
}

/// A config given in its value form is read at the protocol version: before 9 as config
/// version 0, which passes over `sizedIntegerTypes`. A requested `sizedIntegerTypes: true` is
/// refused there rather than dropped while the rest of the config is set, and nothing
/// changes. A config without the key, or with `false`, is set as before; at a version whose
/// config has the field, the request is set.
#[test]
fn should_refuse_a_config_value_requesting_sized_integer_types_the_version_drops() {
    let version_8 = PlatformVersion::get(8).expect("expected protocol version 8");
    let requesting = |sized_integer_types: Option<bool>| {
        let mut config = json!({ "canBeDeleted": true });
        if let Some(sized_integer_types) = sized_integer_types {
            config["sizedIntegerTypes"] = json!(sized_integer_types);
        }
        Value::from(config)
    };
    let of_version_8 = contract_of_schemas_at(
        DataContractConfig::default_for_version(version_8).expect("expected the default config"),
        counter_note(),
        None,
        version_8,
    );

    let mut contract = of_version_8.clone();
    assert!(refused_saying(
        contract.patch_config_and_rebuild_document_types(requesting(Some(true)), version_8),
        "sizedIntegerTypes"
    ));
    assert_eq!(contract, of_version_8);

    for sized_integer_types in [None, Some(false)] {
        let mut contract = of_version_8.clone();
        contract
            .patch_config_and_rebuild_document_types(requesting(sized_integer_types), version_8)
            .expect("expected a config that does not size integers to be set");
        assert!(contract.config().can_be_deleted());
        assert!(!contract.config().sized_integer_types());
        assert_eq!(
            property_type(&contract, "note", "count"),
            DocumentPropertyType::I64
        );
    }

    let mut contract = contract_of_schemas_under(config_sizing_integers(false), counter_note());
    contract
        .patch_config_and_rebuild_document_types(requesting(Some(true)), PlatformVersion::latest())
        .expect("expected the request to be set where the config has the field");
    assert!(contract.config().can_be_deleted());
    assert!(contract.config().sized_integer_types());
    assert_eq!(
        property_type(&contract, "note", "count"),
        DocumentPropertyType::U8
    );
}

/// A config value that leaves `sizedIntegerTypes` out, or gives it as null, keeps the
/// contract's sizing and so the widths its documents are written at, where reading it with the
/// config's default would size an unsized contract's integer properties. The rest of the
/// config is set.
#[test]
fn should_keep_the_sizing_of_integer_properties_a_config_value_leaves_out() {
    let platform_version = PlatformVersion::latest();
    for (sized_integer_types, held_as) in [
        (false, DocumentPropertyType::I64),
        (true, DocumentPropertyType::U8),
    ] {
        for config in [
            json!({ "canBeDeleted": true }),
            json!({ "canBeDeleted": true, "sizedIntegerTypes": null }),
        ] {
            let mut contract = contract_of_schemas_under(
                config_sizing_integers(sized_integer_types),
                counter_note(),
            );

            contract
                .patch_config_and_rebuild_document_types(Value::from(config), platform_version)
                .expect("expected the config to be set");

            assert!(contract.config().can_be_deleted());
            assert_eq!(contract.config().sized_integer_types(), sized_integer_types);
            assert_eq!(property_type(&contract, "note", "count"), held_as);
            assert_eq!(contract, read_back(&contract, platform_version));
        }
    }
}

/// A config of generation 0 has no `sizedIntegerTypes`, so its value form, as a binding gives
/// it, does not carry the key. Given back unchanged at the latest protocol version, nothing
/// changes: the config keeps its generation, and with it the contract's document types and
/// the format of its documents.
#[test]
fn should_change_nothing_when_a_generation_0_config_is_given_back() {
    let platform_version = PlatformVersion::latest();
    let mut contract = contract_of_schemas_at(
        DataContractConfig::V0(DataContractConfigV0::default()),
        counter_note(),
        None,
        platform_version,
    );
    let before = contract.clone();
    let own_config = contract
        .config()
        .to_object()
        .expect("expected the config's value form");
    assert_eq!(own_config.get_optional_value("sizedIntegerTypes"), Ok(None));

    contract
        .patch_config_and_rebuild_document_types(own_config, platform_version)
        .expect("expected the config to be set");

    assert_eq!(contract, before);
    assert_eq!(contract, read_back(&contract, platform_version));
}

/// A config keeps its generation through a patch unless a field of the result needs a later
/// one: `sizedIntegerTypes: true` generation 1, a moderation declaration generation 2. A
/// patch that names neither leaves a generation 0 config one, at any protocol version.
#[test]
fn should_keep_the_generation_of_a_config_unless_a_field_needs_a_later_one() {
    let platform_version = PlatformVersion::latest();
    let generation_0 = || {
        contract_of_schemas_at(
            DataContractConfig::V0(DataContractConfigV0::default()),
            counter_note(),
            None,
            platform_version,
        )
    };
    let moderation = platform_value::to_value(ContractModerationConfig {
        banlist: true,
        suspensions: false,
        moderators: Default::default(),
        warnings: false,
    })
    .expect("expected the moderation declaration's value form");
    let declaring_moderation =
        Value::Map(vec![(Value::Text("moderation".to_string()), moderation)]);
    for (patch, generation, sized_integer_types) in [
        (Value::from(json!({ "keepsHistory": true })), 0, false),
        (Value::from(json!({ "sizedIntegerTypes": false })), 0, false),
        (Value::from(json!({ "sizedIntegerTypes": true })), 1, true),
        (declaring_moderation, 2, false),
        (Value::from(json!({ "moderation": null })), 0, false),
        // The generation follows what the config declares, not a tag in the patch
        (
            Value::from(json!({ "$formatVersion": "2", "readonly": true })),
            0,
            false,
        ),
    ] {
        let mut contract = generation_0();
        contract
            .patch_config_and_rebuild_document_types(patch.clone(), platform_version)
            .unwrap_or_else(|error| panic!("expected the patch {patch} to be set: {error}"));

        assert_eq!(contract.config().version(), generation, "{patch}");
        assert_eq!(
            contract.config().sized_integer_types(),
            sized_integer_types,
            "{patch}"
        );
        assert_eq!(
            property_type(&contract, "note", "count"),
            if sized_integer_types {
                DocumentPropertyType::U8
            } else {
                DocumentPropertyType::I64
            },
            "{patch}"
        );
        assert_eq!(contract, read_back(&contract, platform_version), "{patch}");
    }
}

/// Roles need generation 3, which no protocol version admits yet, so the patch is read on
/// the config alone, where what a protocol version admits is not judged: a patch declaring a
/// role takes a generation 0 config to generation 3, holding the role and every value it
/// had, and reads back from its value form as itself. An empty map of roles declares none,
/// and leaves the generation where it was.
#[test]
fn should_take_a_config_to_generation_3_for_a_role_and_not_for_an_empty_map_of_roles() {
    let generation_0 = DataContractConfig::V0(DataContractConfigV0 {
        keeps_history: true,
        ..Default::default()
    });
    let a_role = json!({
        "member": {
            "$formatVersion": "0",
            "documentType": "member",
            "findBy": { "identityId": "$actorId" },
        },
    });

    let with_a_role = generation_0
        .patched_with(Value::from(json!({ "roles": a_role })))
        .expect("expected the role to be set");
    assert_eq!(with_a_role.version(), 3);
    assert_eq!(
        with_a_role.roles().map(|roles| roles.len()),
        Some(1),
        "the role is held"
    );
    assert!(with_a_role.keeps_history());
    assert!(!with_a_role.sized_integer_types());
    assert_eq!(
        platform_value::from_value::<DataContractConfig>(
            platform_value::to_value(&with_a_role).expect("expected the config's value form")
        )
        .expect("expected the config to read back"),
        with_a_role
    );

    for no_roles in [json!({ "roles": {} }), json!({ "roles": null })] {
        let patched = generation_0
            .patched_with(Value::from(no_roles.clone()))
            .unwrap_or_else(|error| panic!("expected {no_roles} to be set: {error}"));
        assert_eq!(patched, generation_0, "{no_roles}");

        // Given to a config that holds a role, either removes it
        let cleared = with_a_role
            .patched_with(Value::from(no_roles.clone()))
            .unwrap_or_else(|error| panic!("expected {no_roles} to clear the roles: {error}"));
        assert_eq!(cleared.version(), 3, "{no_roles}");
        assert_eq!(
            cleared.roles().map(|roles| roles.len()),
            Some(0),
            "{no_roles}"
        );
    }
}

/// A whole config given back with one field changed keeps every other value, the ones the
/// config's default differs from included: `keepsHistory`, a contract default and the
/// moderation declaration all survive.
#[test]
fn should_keep_every_value_a_whole_config_given_back_does_not_change() {
    let platform_version = PlatformVersion::latest();
    let mut config =
        config_sizing_integers(false).with_moderation(Some(ContractModerationConfig {
            banlist: true,
            suspensions: false,
            moderators: Default::default(),
            warnings: false,
        }));
    config.set_keeps_history(true);
    config.set_documents_mutable_contract_default(false);
    let mut contract = contract_of_schemas_under(config.clone(), counter_note());

    // Only the field to change
    let mut patched = contract.clone();
    patched
        .patch_config_and_rebuild_document_types(
            Value::from(json!({ "canBeDeleted": true })),
            platform_version,
        )
        .expect("expected the patch to be set");
    // The contract's whole config with that field changed
    let mut whole = contract
        .config()
        .to_object()
        .expect("expected the config's value form");
    whole
        .set_value("canBeDeleted", Value::Bool(true))
        .expect("expected a map");
    contract
        .patch_config_and_rebuild_document_types(whole, platform_version)
        .expect("expected the config to be set");

    let mut expected = config;
    expected.set_can_be_deleted(true);
    assert_eq!(contract.config(), &expected);
    assert_eq!(patched, contract);
}

/// A value of the wrong type for `sizedIntegerTypes` is refused whatever the generation: a
/// generation 0 config has no such field and its reader passes over the key, so the edit
/// would otherwise set the rest of the patch and say nothing of it.
#[test]
fn should_refuse_a_sized_integer_types_that_is_not_a_boolean_at_every_protocol_version() {
    for protocol_version in [1, 8, 9, PlatformVersion::latest().protocol_version] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the protocol version");
        let mut contract = contract_of_schemas_at(
            DataContractConfig::default_for_version(platform_version)
                .expect("expected the default config"),
            counter_note(),
            None,
            platform_version,
        );
        let before = contract.clone();

        contract
            .patch_config_and_rebuild_document_types(
                Value::from(json!({ "sizedIntegerTypes": "yes", "keepsHistory": true })),
                platform_version,
            )
            .expect_err("expected a text for a boolean to be refused");
        assert_eq!(contract, before, "protocol version {protocol_version}");
    }
}

/// A typed config of a generation the protocol version does not write is held in the one it
/// writes, which holds every value of it, so the contract reads back as itself: an
/// unmoderated generation 2 config set at protocol version 13 is held as generation 1.
#[test]
fn should_hold_a_config_in_the_generation_the_protocol_version_writes() {
    let version_13 = PlatformVersion::get(13).expect("expected protocol version 13");
    let mut contract = contract_of_schemas_at(
        DataContractConfig::default_for_version(version_13).expect("expected the default config"),
        counter_note(),
        None,
        version_13,
    );
    let mut generation_2 =
        DataContractConfig::default_for_version(PlatformVersion::get(15).expect("version 15"))
            .expect("expected the default config");
    generation_2.set_sized_integer_types_enabled(true);
    generation_2.set_keeps_history(true);
    assert_eq!(generation_2.version(), 2);

    contract
        .set_config_and_rebuild_document_types(generation_2, version_13)
        .expect("expected the config to be set");

    assert_eq!(contract.config().version(), 1);
    assert!(contract.config().keeps_history());
    assert!(contract.config().sized_integer_types());
    assert_eq!(contract, read_back(&contract, version_13));
}

/// A patch changes the fields it gives and keeps every other: one of `keepsHistory` leaves an
/// unsized contract unsized, whether its config is of the latest version, of version 0 (which
/// has no `sizedIntegerTypes`, and whose integer properties a config read at the latest
/// version would size by default), or read at protocol version 1.
#[test]
fn should_patch_the_config_keeping_the_fields_the_patch_leaves_out() {
    let latest = PlatformVersion::latest();
    let version_1 = PlatformVersion::get(1).expect("expected protocol version 1");
    let patch = Value::from(json!({ "keepsHistory": true }));
    for (config, platform_version) in [
        (config_sizing_integers(false), latest),
        (
            DataContractConfig::V0(DataContractConfigV0::default()),
            latest,
        ),
        (
            DataContractConfig::default_for_version(version_1)
                .expect("expected the default config"),
            version_1,
        ),
    ] {
        let mut contract =
            contract_of_schemas_at(config.clone(), counter_note(), None, platform_version);

        contract
            .patch_config_and_rebuild_document_types(patch.clone(), platform_version)
            .expect("expected the patch to be set");

        assert!(contract.config().keeps_history());
        assert!(!contract.config().sized_integer_types());
        assert_eq!(contract.config().can_be_deleted(), config.can_be_deleted());
        assert_eq!(
            property_type(&contract, "note", "count"),
            DocumentPropertyType::I64
        );
        assert_eq!(contract, read_back(&contract, platform_version));
    }
}

/// A patch that sizes integer properties where the protocol version's config has no
/// `sizedIntegerTypes` is refused, and nothing changes.
#[test]
fn should_refuse_a_patch_sizing_integer_properties_the_version_drops() {
    let version_1 = PlatformVersion::get(1).expect("expected protocol version 1");
    let mut contract = contract_of_schemas_at(
        DataContractConfig::default_for_version(version_1).expect("expected the default config"),
        counter_note(),
        None,
        version_1,
    );
    let before = contract.clone();

    assert!(refused_saying(
        contract.patch_config_and_rebuild_document_types(
            Value::from(json!({ "sizedIntegerTypes": true, "keepsHistory": true })),
            version_1,
        ),
        "sizedIntegerTypes"
    ));
    assert_eq!(contract, before);
}

/// A patch of a contract of protocol versions 1 to 8 at a later version upgrades it, as any
/// config edit does, keeping its integer properties unsized.
#[test]
fn should_upgrade_a_contract_of_protocol_versions_1_to_8_patched_at_a_later_version() {
    let latest = PlatformVersion::latest();
    let version_1 = PlatformVersion::get(1).expect("expected protocol version 1");
    let mut contract = contract_of_schemas_at(
        DataContractConfig::default_for_version(version_1).expect("expected the default config"),
        counter_note(),
        None,
        version_1,
    );
    assert!(matches!(contract, DataContract::V0(_)));

    contract
        .patch_config_and_rebuild_document_types(
            Value::from(json!({ "keepsHistory": true })),
            latest,
        )
        .expect("expected the contract to be upgraded and patched");

    assert!(matches!(contract, DataContract::V1(_)));
    assert!(contract.config().keeps_history());
    assert!(!contract.config().sized_integer_types());
    assert_eq!(contract, read_back(&contract, latest));
}
