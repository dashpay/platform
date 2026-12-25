//! A whole write gives back the contract held or refuses, and a rebuild at a protocol version
//! gives the contract a reader there holds or changes nothing.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::accessors::v1::DataContractV1Setters;
use crate::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use crate::data_contract::associated_token::token_configuration::TokenConfiguration;
use crate::data_contract::config::moderation::ContractModerationConfig;
use crate::data_contract::config::v0::DataContractConfigV0;
use crate::data_contract::config::v1::{DataContractConfigGettersV1, DataContractConfigSettersV1};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::DocumentPropertyType;
use crate::data_contract::errors::{
    DataContractNotWholeError, DataContractPartNotWhole, DocumentTypeBuiltOtherwise,
};
use crate::data_contract::methods::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    PlatformSerializableWithPlatformVersion,
};
use crate::util::hash::hash_double_to_vec;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::string_encoding::{decode, Encoding};
use platform_value::{Identifier, Value};
use platform_version::version::{PlatformVersion, PLATFORM_VERSIONS};
use serde_json::{json, Value as JsonValue};
use std::collections::BTreeMap;

/// The protocol version numbered `protocol_version`.
fn version(protocol_version: u32) -> &'static PlatformVersion {
    PlatformVersion::get(protocol_version).expect("expected the protocol version")
}

/// A moderation declaration: an owner-managed banlist.
fn a_banlist() -> ContractModerationConfig {
    ContractModerationConfig {
        banlist: true,
        suspensions: false,
        moderators: Default::default(),
        warnings: false,
    }
}

/// `schemas`, a JSON map of names to schemas, as a map of names to values.
fn schema_map(schemas: JsonValue) -> BTreeMap<String, Value> {
    Value::from(schemas)
        .into_btree_string_map()
        .expect("expected a map of schemas")
}

/// A contract of the document types `schemas` and the `$defs` `schema_defs` under `config`,
/// built from its schemas at `platform_version` under the rules of registration, in the
/// structure that version reads contracts into, as a client builds one from JSON.
fn contract_at(
    config: DataContractConfig,
    schemas: JsonValue,
    schema_defs: Option<JsonValue>,
    platform_version: &PlatformVersion,
) -> DataContract {
    contract_built_at(config, schemas, schema_defs, true, platform_version)
}

/// [`contract_at`], under the rules of registration (`full_validation`) or as a contract is
/// read without them.
fn contract_built_at(
    config: DataContractConfig,
    schemas: JsonValue,
    schema_defs: Option<JsonValue>,
    full_validation: bool,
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
    DataContract::try_from_platform_versioned(
        format.into(),
        full_validation,
        &mut vec![],
        platform_version,
    )
    .expect("expected the contract to build from its schemas")
}

/// A contract of `schemas` under the default config of `platform_version`, built there.
fn default_contract_at(schemas: JsonValue, platform_version: &PlatformVersion) -> DataContract {
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("expected the default config");
    contract_at(config, schemas, None, platform_version)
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

/// The type `contract` holds the property `count` of its document type `note` as.
fn count_type(contract: &DataContract) -> DocumentPropertyType {
    contract
        .document_type_for_name("note")
        .expect("expected the document type")
        .flattened_properties()
        .get("count")
        .expect("expected the property")
        .property_type
        .clone()
}

/// `contract`, built from schemas, as a client reads it back held as typed definitions at the
/// latest protocol version: each integer property names the type it is stored as, as the
/// definitions a node holds from protocol version 16 do.
fn held_as_definitions(contract: &DataContract) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let named = contract
        .naming_integer_types(platform_version)
        .expect("expected the integer types of the contract to be named");
    let contract = DataContract::try_from_platform_versioned(
        DataContractInSerializationFormat::try_from_data_contract_with_definitions(
            &named,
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

/// The part a refused whole write names, with the protocol version it names.
fn part_not_whole<T: std::fmt::Debug>(
    result: Result<T, ProtocolError>,
) -> (u32, DataContractPartNotWhole) {
    match result {
        Err(ProtocolError::DataContractNotWholeError(error)) => {
            (error.protocol_version(), error.part().clone())
        }
        other => panic!("expected a contract refused as not whole, got {other:?}"),
    }
}

/// The contract a client reads `bytes` as at `platform_version`, without validation.
fn read(bytes: &[u8], platform_version: &PlatformVersion) -> DataContract {
    DataContract::versioned_deserialize_untrusted(bytes, false, platform_version)
        .expect("expected whole bytes to read")
}

/// The format version `bytes` lead with: 3 for typed definitions, 1 or 0 for JSON schemas.
fn format_version(bytes: &[u8]) -> u32 {
    bincode::decode_from_slice::<u32, _>(bytes, PLATFORM_BINCODE_CONFIG)
        .expect("expected the bytes to lead with a format version")
        .0
}

/// Every contract of the mainnet and testnet corpus (`tests/fixtures/contract_corpus`, the
/// contracts the two networks held on 18 October 2026, as a node serves them), by its served
/// bytes.
fn corpus() -> Vec<(String, Vec<u8>)> {
    let lines = include_str!("../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .map(|line| ("mainnet", line))
        .chain(
            include_str!("../../../../tests/fixtures/contract_corpus/testnet.jsonl")
                .lines()
                .map(|line| ("testnet", line)),
        );
    lines
        .map(|(network, line)| {
            let line: JsonValue = serde_json::from_str(line).expect("expected a JSON corpus line");
            let id = line["id"].as_str().expect("expected a contract id");
            let bytes = decode(
                line["data"].as_str().expect("expected contract bytes"),
                Encoding::Base64,
            )
            .expect("expected base64 contract bytes");
            (format!("{network} contract {id}"), bytes)
        })
        .collect()
}

/// How many contracts the corpus holds.
const CORPUS_CONTRACTS: usize = 55 + 694;

/// The guard against a whole write that refuses a contract a client really holds: every
/// contract of the corpus, read at each protocol version that reads it, as a client that
/// fetched it there holds it, saves whole at that version and reads back as itself. From
/// protocol version 16 the same holds for the contract held as typed definitions, as a node
/// at that version serves it, and for one holding one document type as a schema beside the
/// others as definitions, as a client that edited one type holds it. At every protocol
/// version it also holds for the contract built under the rules of registration, where the
/// contract passes them.
///
/// The one exception is the refusal the whole write exists for. The corpus holds the bytes
/// the networks serve today, and a reader at protocol versions 1 to 8 keeps the later config
/// it reads from them, which the write of those versions lowers to a generation 0 config:
/// such a contract is refused there, by its config, and nowhere else.
#[test]
fn should_save_every_corpus_contract_whole_at_each_protocol_version_that_reads_it() {
    let corpus = corpus();
    assert_eq!(corpus.len(), CORPUS_CONTRACTS);
    let latest = PlatformVersion::latest().protocol_version;
    let mut saved_at_latest = 0usize;
    for platform_version in PLATFORM_VERSIONS {
        let protocol_version = platform_version.protocol_version;
        for (origin, bytes) in &corpus {
            let Ok(contract) =
                DataContract::versioned_deserialize_trusted(bytes, false, platform_version)
            else {
                // A contract that uses what a later protocol version brought does not read here
                assert!(
                    protocol_version < 14,
                    "{origin} does not read at {protocol_version}"
                );
                continue;
            };
            let mut forms = vec![("as read", contract.clone())];
            // Read under the rules of registration, a type holds the schema registration
            // compiled for its documents where the protocol version checks them against it
            if let Ok(registered) =
                DataContract::versioned_deserialize_trusted(bytes, true, platform_version)
            {
                forms.push(("as registration builds it", registered));
            }
            if protocol_version == latest {
                let definitions = held_as_definitions(&contract);
                let mut mixed = definitions.clone();
                if let Some((name, schema)) = contract
                    .document_schemas()
                    .into_iter()
                    .next()
                    .map(|(name, schema)| (name, schema.clone()))
                {
                    mixed
                        .set_document_schema(&name, schema, false, &mut vec![], platform_version)
                        .expect("expected a schema of the contract to be set back");
                }
                forms.push(("held as definitions", definitions));
                forms.push(("holding a schema beside definitions", mixed));
            }
            for (form, contract) in forms {
                let whole = match contract.serialize_whole_to_bytes(platform_version) {
                    Ok(whole) => whole,
                    Err(ProtocolError::DataContractNotWholeError(error))
                        if protocol_version <= 8
                            && matches!(
                                error.part(),
                                DataContractPartNotWhole::SizedIntegerTypes
                                    | DataContractPartNotWhole::Config
                            ) =>
                    {
                        assert!(contract.config().version() > 0);
                        continue;
                    }
                    Err(error) => panic!(
                        "{origin} {form} is refused at protocol version {protocol_version}: \
                         {error}"
                    ),
                };
                assert_eq!(
                    whole,
                    contract
                        .serialize_to_bytes_with_platform_version(platform_version)
                        .expect("expected the plain write"),
                    "{origin} {form}: the whole bytes are the plain ones"
                );
                // Read back, it writes the same bytes again: the contract a reader holds
                assert_eq!(
                    read(&whole, platform_version)
                        .serialize_whole_to_bytes(platform_version)
                        .ok(),
                    Some(whole),
                    "{origin} {form} reads back as another contract at protocol version \
                     {protocol_version}"
                );
                if protocol_version == latest {
                    saved_at_latest += 1;
                }
            }
        }
    }
    // Every contract is whole at the latest protocol version in each of the three forms it is
    // held in, and so is each one that registers there
    assert!(saved_at_latest >= CORPUS_CONTRACTS * 3, "{saved_at_latest}");
}

/// A client one protocol version ahead of its network, or one behind, holds every contract of
/// the corpus whole at its own version: read at protocol version 15 and written at 16, and
/// read at 16 and written at 15.
#[test]
fn should_save_every_corpus_contract_whole_one_protocol_version_from_where_it_was_read() {
    for (read_at, written_at) in [(15, 16), (16, 15)] {
        for (origin, bytes) in corpus() {
            let contract =
                DataContract::versioned_deserialize_trusted(&bytes, false, version(read_at))
                    .expect("expected a corpus contract to read");
            contract
                .serialize_whole_to_bytes(version(written_at))
                .unwrap_or_else(|error| {
                    panic!(
                        "{origin} read at protocol version {read_at} is refused at \
                         {written_at}: {error}"
                    )
                });
        }
    }
}

/// The same guard for the rebuild: every contract of the corpus, held as a client at the
/// latest protocol version holds it, is rebuilt at each protocol version or refused, and one
/// rebuilt is whole there and declares what it declared.
#[test]
fn should_rebuild_every_corpus_contract_at_each_protocol_version_to_one_whole_there() {
    let latest = PlatformVersion::latest();
    let mut rebuilt_count = 0usize;
    for (origin, bytes) in corpus() {
        let contract = DataContract::versioned_deserialize_trusted(&bytes, false, latest)
            .expect("expected a corpus contract to read at the latest protocol version");
        for platform_version in PLATFORM_VERSIONS {
            let protocol_version = platform_version.protocol_version;
            let mut rebuilt = contract.clone();
            match rebuilt.rebuild_at(platform_version) {
                Ok(()) => {
                    rebuilt
                        .ensure_whole_at(platform_version)
                        .unwrap_or_else(|error| {
                            panic!(
                                "{origin} rebuilt at protocol version {protocol_version} is \
                                 not whole there: {error}"
                            )
                        });
                    assert_eq!(
                        rebuilt.document_schemas(),
                        contract.document_schemas(),
                        "{origin} rebuilt at protocol version {protocol_version} declares \
                         other document types"
                    );
                    rebuilt_count += 1;
                }
                Err(ProtocolError::DataContractNotWholeError(_)) => {
                    assert_eq!(
                        rebuilt, contract,
                        "{origin}: a refused rebuild changes nothing"
                    );
                }
                Err(error) => panic!(
                    "{origin} at protocol version {protocol_version}: a rebuild is refused \
                     with another error: {error}"
                ),
            }
        }
    }
    assert!(rebuilt_count >= CORPUS_CONTRACTS, "{rebuilt_count} rebuilt");
}

#[test]
fn should_refuse_to_write_what_the_format_of_an_earlier_protocol_version_leaves_out() {
    let latest = PlatformVersion::latest();
    let mut unsized_config =
        DataContractConfig::default_for_version(latest).expect("expected the default config");
    unsized_config.set_sized_integer_types_enabled(false);
    let plain = contract_at(unsized_config, counter_note(), None, latest);

    let mut with_tokens = plain.clone();
    with_tokens.set_tokens(BTreeMap::from([(
        0,
        TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
    )]));
    let mut with_keywords = plain.clone();
    with_keywords.set_keywords(vec!["notes".to_string()]);
    let mut with_description = plain.clone();
    with_description.set_description(Some("a contract of notes".to_string()));

    for (contract, part) in [
        (with_tokens, DataContractPartNotWhole::Tokens),
        (with_keywords, DataContractPartNotWhole::Keywords),
        (with_description, DataContractPartNotWhole::Description),
    ] {
        contract
            .serialize_whole_to_bytes(latest)
            .expect("expected the contract whole at the latest protocol version");
        // The plain write drops the part and says nothing
        let lowered = contract
            .serialize_to_bytes_with_platform_version(version(8))
            .expect("expected the plain write to lower the contract");
        assert_eq!(format_version(&lowered), 0);
        assert_eq!(
            part_not_whole(contract.serialize_whole_to_bytes(version(8))),
            (8, part)
        );
    }
}

#[test]
fn should_refuse_to_write_sized_integer_types_where_the_config_has_no_such_field() {
    let latest = PlatformVersion::latest();
    let contract = default_contract_at(counter_note(), latest);
    assert!(contract.config().sized_integer_types());
    assert_eq!(count_type(&contract), DocumentPropertyType::U8);

    assert_eq!(
        part_not_whole(contract.serialize_whole_to_bytes(version(8))),
        (8, DataContractPartNotWhole::SizedIntegerTypes)
    );
    assert_eq!(
        part_not_whole(contract.hash_whole(version(8))),
        (8, DataContractPartNotWhole::SizedIntegerTypes)
    );
}

#[test]
fn should_refuse_to_write_a_moderation_declaration_before_protocol_version_14() {
    let latest = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(latest)
        .expect("expected the default config")
        .with_moderation(Some(a_banlist()));
    let mut contract = default_contract_at(counter_note(), latest);
    contract.set_config(config);

    assert_eq!(
        part_not_whole(contract.serialize_whole_to_bytes(version(13))),
        (13, DataContractPartNotWhole::Moderation)
    );
}

/// The case a list of what each format lacks does not catch: `canBeErased` is read from
/// protocol version 15. Written at 14 the schema keeps the keyword, and a reader there, whose
/// parser passes over it, builds a document type whose documents cannot be erased.
#[test]
fn should_refuse_to_write_a_keyword_the_parser_of_an_earlier_protocol_version_passes_over() {
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "label": { "type": "string", "maxLength": 50, "position": 0 },
            },
            "additionalProperties": false,
            "documentsKeepHistory": true,
            "canBeDeleted": true,
            "canBeErased": true,
        },
    });
    let contract = default_contract_at(schemas, version(15));
    contract
        .serialize_whole_to_bytes(version(15))
        .expect("expected the contract whole where it was built");

    let lowered = contract
        .serialize_to_bytes_with_platform_version(version(14))
        .expect("expected the plain write");
    let read_at_14 = read(&lowered, version(14));
    assert_eq!(read_at_14.document_schemas(), contract.document_schemas());
    assert_ne!(
        read_at_14.document_types().get("note"),
        contract.document_types().get("note"),
        "the same schema builds another document type at protocol version 14"
    );

    assert_eq!(
        part_not_whole(contract.serialize_whole_to_bytes(version(14))),
        (
            14,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::Other,
            }
        )
    );
}

/// A config assigned without rebuilding the document types leaves the contract holding types
/// compiled from another config than the one its bytes carry: a reader builds `count` as a
/// `U8` where the contract holds a 64-bit integer. The bytes are not written.
#[test]
fn should_refuse_to_write_document_types_compiled_from_another_config_than_the_one_held() {
    let latest = PlatformVersion::latest();
    let mut unsized_config =
        DataContractConfig::default_for_version(latest).expect("expected the default config");
    unsized_config.set_sized_integer_types_enabled(false);
    let mut contract = contract_at(unsized_config, counter_note(), None, latest);
    assert_eq!(count_type(&contract), DocumentPropertyType::I64);

    contract.set_config(
        DataContractConfig::default_for_version(latest).expect("expected the default config"),
    );
    assert_eq!(count_type(&contract), DocumentPropertyType::I64);

    assert_eq!(
        part_not_whole(contract.serialize_whole_to_bytes(latest)),
        (
            latest.protocol_version,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::PropertyType {
                    property: "count".to_string(),
                    held: "i64".to_string(),
                    read: "u8".to_string(),
                },
            }
        )
    );

    contract
        .rebuild_at(latest)
        .expect("expected the contract to rebuild");
    assert_eq!(count_type(&contract), DocumentPropertyType::U8);
    contract
        .serialize_whole_to_bytes(latest)
        .expect("expected the rebuilt contract whole");
}

/// Document types compiled against `$defs` the contract does not hold: a reader compiles
/// `attachment` against the stored definition, a string, where the contract holds it compiled
/// against a byte array.
#[test]
fn should_refuse_to_write_document_types_compiled_against_defs_the_contract_does_not_hold() {
    let latest = PlatformVersion::latest();
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "attachment": { "$ref": "#/$defs/payload", "position": 0 },
            },
            "additionalProperties": false,
        },
    });
    let text = json!({ "payload": { "type": "string", "maxLength": 16 } });
    let bytes = json!({
        "payload": { "type": "array", "byteArray": true, "minItems": 1, "maxItems": 16 },
    });
    let config =
        DataContractConfig::default_for_version(latest).expect("expected the default config");
    let mut contract = contract_at(config, schemas.clone(), Some(text), latest);

    contract
        .set_document_schemas(
            schema_map(schemas),
            Some(schema_map(bytes)),
            true,
            &mut vec![],
            latest,
        )
        .expect("expected the schemas to compile against the definitions given");

    assert_eq!(
        part_not_whole(contract.serialize_whole_to_bytes(latest)),
        (
            latest.protocol_version,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::PropertyType {
                    property: "attachment".to_string(),
                    held: "byteArray".to_string(),
                    read: "string".to_string(),
                },
            }
        )
    );
}

/// A config written in an earlier generation that holds every value of it is the same config
/// to a reader, and is not held against the contract: protocol version 15 writes a config V3
/// declaring no roles as a V2.
#[test]
fn should_write_a_contract_whose_config_is_lowered_to_a_generation_holding_all_of_it() {
    let version_15 = version(15);
    let mut contract = default_contract_at(counter_note(), version_15);
    let newest = DataContractConfig::V3(contract.config().clone().values_in_newest_generation());
    contract.set_config(newest.clone());

    let bytes = contract
        .serialize_whole_to_bytes(version_15)
        .expect("expected the contract whole");
    let read_back = read(&bytes, version_15);
    assert_ne!(read_back.config().version(), newest.version());
    assert_eq!(
        read_back.config().clone().values_in_newest_generation(),
        newest.values_in_newest_generation()
    );
}

#[test]
fn should_write_a_contract_held_as_definitions_in_the_form_each_protocol_version_gives() {
    let latest = PlatformVersion::latest();
    let schemas_held = default_contract_at(counter_note(), version(15));
    let definitions_held = held_as_definitions(&schemas_held);

    // From protocol version 16 as typed definitions, and read back held as them
    let bytes = definitions_held
        .serialize_whole_to_bytes(latest)
        .expect("expected the contract whole as definitions");
    assert_eq!(format_version(&bytes), 3);
    assert_eq!(read(&bytes, latest), definitions_held);

    // Before, as the schemas its definitions write back to: another form, the same contract
    let texts_held = held_as_definitions(&default_contract_at(
        json!({
            "note": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "maxLength": 63, "position": 0 },
                },
                "additionalProperties": false,
            },
        }),
        version(15),
    ));
    let bytes = texts_held
        .serialize_whole_to_bytes(version(15))
        .expect("expected the contract whole as schemas");
    assert_eq!(format_version(&bytes), 1);
    assert!(!read(&bytes, version(15)).is_held_as_definitions());

    // A definition names the type an integer property is stored as (`u8`), which no schema
    // before protocol version 16 reads: such a contract is not whole there, and is refused
    let (protocol_version, part) =
        part_not_whole(definitions_held.serialize_whole_to_bytes(version(15)));
    assert_eq!(protocol_version, 15);
    assert!(
        matches!(&part, DataContractPartNotWhole::NotRead(error) if error.contains("u8")),
        "{part:?}"
    );
}

#[test]
fn should_hash_the_whole_bytes() {
    let latest = PlatformVersion::latest();
    let contract = default_contract_at(counter_note(), latest);
    assert_eq!(
        contract.hash_whole(latest).expect("expected a hash"),
        hash_double_to_vec(
            contract
                .serialize_whole_to_bytes(latest)
                .expect("expected whole bytes")
        )
    );
    assert_eq!(
        contract.hash_whole(latest).expect("expected a hash"),
        contract.hash(latest).expect("expected a hash")
    );
}

/// A contract built at protocol version 1, in the first structure and with a generation 0
/// config, taken to the latest protocol version: the later structure, a generation 1 config
/// with every value kept and integer properties left unsized, whole there.
#[test]
fn should_rebuild_a_contract_of_protocol_version_1_at_the_latest_protocol_version() {
    let first = PlatformVersion::first();
    let latest = PlatformVersion::latest();
    let config = DataContractConfigV0 {
        keeps_history: true,
        ..Default::default()
    };
    let draft = contract_at(config.into(), counter_note(), None, first);
    assert!(matches!(draft, DataContract::V0(_)));
    assert_eq!(count_type(&draft), DocumentPropertyType::I64);
    draft
        .serialize_whole_to_bytes(first)
        .expect("expected the draft whole where it was built");

    let mut rebuilt = draft.clone();
    rebuilt
        .rebuild_at(latest)
        .expect("expected the draft to rebuild");

    assert!(matches!(rebuilt, DataContract::V1(_)));
    assert_eq!(rebuilt.config().version(), 1);
    assert!(!rebuilt.config().sized_integer_types());
    assert_eq!(
        rebuilt.config().clone().values_in_newest_generation(),
        draft.config().clone().values_in_newest_generation()
    );
    assert_eq!(count_type(&rebuilt), DocumentPropertyType::I64);
    assert_eq!(rebuilt.document_schemas(), draft.document_schemas());
    rebuilt
        .serialize_whole_to_bytes(latest)
        .expect("expected the rebuilt contract whole");
}

/// The draft of protocol version 1 as a reader at the latest version holds it without a
/// rebuild keeps its generation 0 config, which a network from protocol version 12 does not
/// register. It is whole there all the same: what registers is the transition's to say.
#[test]
fn should_keep_a_generation_0_config_whole_where_it_is_read_and_raise_it_on_a_rebuild() {
    let first = PlatformVersion::first();
    let latest = PlatformVersion::latest();
    let draft = contract_at(
        DataContractConfigV0::default().into(),
        counter_note(),
        None,
        first,
    );
    let bytes = draft
        .serialize_whole_to_bytes(first)
        .expect("expected whole bytes");

    let mut read_later = read(&bytes, latest);
    assert_eq!(read_later.config().version(), 0);
    read_later
        .serialize_whole_to_bytes(latest)
        .expect("expected the contract whole as read");

    read_later
        .rebuild_at(latest)
        .expect("expected the contract to rebuild");
    assert_eq!(read_later.config().version(), 1);
}

#[test]
fn should_refuse_a_rebuild_where_the_protocol_version_can_not_hold_the_contract() {
    let latest = PlatformVersion::latest();
    let mut unsized_config =
        DataContractConfig::default_for_version(latest).expect("expected the default config");
    unsized_config.set_sized_integer_types_enabled(false);
    let plain = contract_at(unsized_config, counter_note(), None, latest);

    // What it can hold it rebuilds: the first structure, a generation 0 config
    let mut lowered = plain.clone();
    lowered
        .rebuild_at(version(8))
        .expect("expected a contract protocol version 8 holds to rebuild there");
    assert!(matches!(lowered, DataContract::V0(_)));
    assert_eq!(lowered.config().version(), 0);
    lowered
        .serialize_whole_to_bytes(version(8))
        .expect("expected the rebuilt contract whole");

    let mut with_tokens = plain.clone();
    with_tokens.set_tokens(BTreeMap::from([(
        0,
        TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
    )]));
    let sized = default_contract_at(counter_note(), latest);
    let mut moderated = plain.clone();
    moderated.set_config(plain.config().clone().with_moderation(Some(a_banlist())));

    for (contract, protocol_version, part) in [
        (with_tokens, 8, DataContractPartNotWhole::Tokens),
        (sized, 8, DataContractPartNotWhole::SizedIntegerTypes),
        (moderated, 13, DataContractPartNotWhole::Moderation),
    ] {
        let mut rebuilt = contract.clone();
        assert_eq!(
            part_not_whole(rebuilt.rebuild_at(version(protocol_version))),
            (protocol_version, part)
        );
        assert_eq!(rebuilt, contract, "a refused rebuild changes nothing");
    }
}

#[test]
fn should_say_what_is_not_whole_and_the_way_out() {
    let error = DataContractNotWholeError::new(8, DataContractPartNotWhole::Tokens);
    assert_eq!(
        error.to_string(),
        "the data contract is not whole at protocol version 8: a reader of its bytes there does \
         not hold its tokens. Write it at a protocol version that carries it whole, or rebuild \
         it at protocol version 8 first (`rebuild_at`, `rebuildAt` in JavaScript)"
    );
}

/// A tip with an amount that is summed and may be as large as a 32-bit integer holds, past
/// what a 64-bit sum is held to: a document type protocol version 14 keeps the sums of in 64
/// bits, and protocol version 15 in 128.
fn tips() -> JsonValue {
    json!({
        "tip": {
            "type": "object",
            "documentsMutable": false,
            "documentsSummable": "amount",
            "indices": [
                {
                    "name": "byRecipient",
                    "properties": [{ "recipient": "asc" }],
                    "summable": "amount",
                },
            ],
            "properties": {
                "recipient": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "position": 0,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                },
                "amount": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 4294967295u64,
                    "position": 1,
                },
            },
            "required": ["recipient", "amount"],
            "additionalProperties": false,
        },
    })
}

/// The one difference the contracts of the two networks show between protocol versions 14
/// and 15: a summed property whose bounds pass the 64-bit limit. Built at protocol
/// version 15 or later the type keeps its sums in 128 bits, and a reader at 14 keeps them in
/// 64, as a node at 14 stores them. The refusal says so, in which direction, and the way out;
/// rebuilt at 14 the contract holds what that reader holds.
#[test]
fn should_say_how_the_sums_of_a_document_type_are_kept_otherwise_at_protocol_version_14() {
    let latest = PlatformVersion::latest();
    let contract = default_contract_at(tips(), latest);
    assert!(contract.document_types()["tip"].uses_big_sums());

    let refusal = contract
        .serialize_whole_to_bytes(version(14))
        .expect_err("expected the contract refused at protocol version 14");
    let message = refusal.to_string();
    assert_eq!(
        part_not_whole::<()>(Err(refusal)),
        (
            14,
            DataContractPartNotWhole::DocumentType {
                name: "tip".to_string(),
                difference: DocumentTypeBuiltOtherwise::SummedValueWidth {
                    held: 128,
                    read: 64,
                },
            }
        )
    );
    assert_eq!(
        message,
        "the data contract is not whole at protocol version 14: a reader of its bytes there \
         builds document type `tip` otherwise than the contract holds it: it keeps the sums of \
         its summed property in 64 bits, where the contract holds them in 128. Write it at a \
         protocol version that carries it whole, or rebuild it at protocol version 14 first \
         (`rebuild_at`, `rebuildAt` in JavaScript)"
    );

    // One protocol version apart nothing differs
    contract
        .serialize_whole_to_bytes(version(15))
        .expect("expected the contract whole at protocol version 15");

    let mut rebuilt = contract.clone();
    rebuilt
        .rebuild_at(version(14))
        .expect("expected the contract to rebuild at protocol version 14");
    assert!(!rebuilt.document_types()["tip"].uses_big_sums());
    rebuilt
        .serialize_whole_to_bytes(version(14))
        .expect("expected the rebuilt contract whole");
}

/// What the contracts of the two networks show between protocol version 14 and the two after
/// it, in both directions: nine contracts, all of testnet, are not whole across that gap, and
/// each for the one reason that protocol version 15 keeps the sums of a summed property
/// whose bounds pass the 64-bit limit in 128 bits. Nothing else a reader builds differs.
#[test]
fn should_differ_between_protocol_version_14_and_later_only_in_how_sums_are_kept() {
    let corpus = corpus();
    for (read_at, written_at) in [(14, 15), (14, 16), (15, 14), (16, 14)] {
        let mut refused = 0usize;
        for (origin, bytes) in &corpus {
            let contract =
                DataContract::versioned_deserialize_trusted(bytes, false, version(read_at))
                    .expect("expected a corpus contract to read");
            let Err(error) = contract.serialize_whole_to_bytes(version(written_at)) else {
                continue;
            };
            assert!(origin.starts_with("testnet"), "{origin}: {error}");
            let (held, read) = if read_at == 14 { (64, 128) } else { (128, 64) };
            assert!(
                matches!(
                    part_not_whole::<()>(Err(error)),
                    (
                        _,
                        DataContractPartNotWhole::DocumentType {
                            difference: DocumentTypeBuiltOtherwise::SummedValueWidth {
                                held: held_width,
                                read: read_width,
                            },
                            ..
                        }
                    ) if held_width == held && read_width == read
                ),
                "{origin} read at {read_at} and written at {written_at} differs otherwise"
            );
            refused += 1;
        }
        assert_eq!(refused, 9, "read at {read_at}, written at {written_at}");
    }
}

/// A contract of one document type, `note`, whose property `data` is the `$defs` entry
/// `shared`, built holding `stored` as that entry and then given document types compiled
/// against `compiled_against` instead, which the contract does not hold
/// (`set_document_schemas`).
fn note_compiled_against_other_defs(
    stored: JsonValue,
    compiled_against: JsonValue,
) -> DataContract {
    let latest = PlatformVersion::latest();
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "data": { "$ref": "#/$defs/shared", "position": 0 },
            },
            "additionalProperties": false,
        },
    });
    let config =
        DataContractConfig::default_for_version(latest).expect("expected the default config");
    let mut contract = contract_at(
        config,
        schemas.clone(),
        Some(json!({ "shared": stored })),
        latest,
    );
    contract
        .serialize_whole_to_bytes(latest)
        .expect("expected the contract whole as built");
    contract
        .set_document_schemas(
            schema_map(schemas),
            Some(schema_map(json!({ "shared": compiled_against }))),
            true,
            &mut vec![],
            latest,
        )
        .expect("expected the schemas to compile against the definitions given");
    contract
}

/// The one thing a contract may hold that is no part of it. Through protocol version 14 a
/// type built under full validation keeps the schema as registration compiled it, for the
/// documents checked on that very type; a copy of the type does not keep it, and compiles
/// its own as a reader of the bytes does. So the type registration built can decide a
/// document otherwise than its own copy, and the whole write, which gives the bytes of a
/// copy, does not refuse it: the copy and the contract read back decide alike.
///
/// Two ways the two compiles differ. An unedited contract with a `format: regex` field,
/// whose values registration compiled under a larger size limit than a reader does; and a
/// contract whose schemas were replaced against a `$defs` entry it does not hold, with
/// another `pattern`.
#[test]
fn should_save_a_contract_as_its_copy_whatever_schema_registration_kept_through_protocol_version_14(
) {
    let version_14 = version(14);
    let config = || {
        DataContractConfig::default_for_version(version_14).expect("expected the default config")
    };
    let admits = |contract: &DataContract, value: &str| {
        contract
            .validate_document_properties(
                "note",
                Value::from([("data", Value::Text(value.to_string()))]),
                &DocumentSystemValues::default(),
                version_14,
            )
            .expect("expected the document to be checked")
            .is_valid()
    };

    // A value that compiles as a pattern under a reader's size limit, not under registration's
    let between_the_limits = "^\\p{L}{175}$";
    let regex_valued = contract_at(
        config(),
        json!({
            "note": {
                "type": "object",
                "properties": {
                    "data": { "type": "string", "format": "regex", "maxLength": 64, "position": 0 },
                },
                "additionalProperties": false,
            },
        }),
        None,
        version_14,
    );

    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "data": { "$ref": "#/$defs/shared", "position": 0 },
            },
            "additionalProperties": false,
        },
    });
    let text = |pattern: &str| json!({ "type": "string", "maxLength": 8, "pattern": pattern });
    let mut against_other_defs = contract_at(
        config(),
        schemas.clone(),
        Some(json!({ "shared": text("^[a-z]+$") })),
        version_14,
    );
    against_other_defs
        .set_document_schemas(
            schema_map(schemas),
            Some(schema_map(json!({ "shared": text("^[0-9]+$") }))),
            true,
            &mut vec![],
            version_14,
        )
        .expect("expected the schemas to compile against the definitions given");

    // Each with a value the type registration built decides otherwise than its copy
    for (contract, value) in [
        (regex_valued, between_the_limits),
        (against_other_defs, "abc"),
    ] {
        let copy = contract.clone();
        assert!(
            !admits(&contract, value),
            "{value}: as registration built it"
        );
        assert!(admits(&copy, value), "{value}: a copy");

        let bytes = contract
            .serialize_whole_to_bytes(version_14)
            .expect("expected the contract whole, as its copy is");
        assert_eq!(
            bytes,
            copy.serialize_whole_to_bytes(version_14)
                .expect("expected the copy whole")
        );
        let read_back = DataContract::versioned_deserialize_untrusted(&bytes, false, version_14)
            .expect("expected the bytes to read");
        assert_eq!(read_back, copy);
        assert!(admits(&read_back, value), "{value}: read back");
    }
}

/// Two things a document type holds that equality passes over, and a reader of the bytes
/// builds from the `$defs` the contract holds: the order of an object's members, which a
/// document is written in, and the rules a document is checked against. A type compiled
/// against other `$defs` that differ in nothing else is refused for each.
#[test]
fn should_refuse_document_types_equal_but_for_the_order_or_the_rules_documents_follow() {
    let latest = PlatformVersion::latest();
    let pair = |first: &str, second: &str| {
        json!({
            "type": "object",
            "properties": {
                first: { "type": "string", "maxLength": 8, "position": 0 },
                second: { "type": "string", "maxLength": 8, "position": 1 },
            },
            "additionalProperties": false,
        })
    };
    let reordered = note_compiled_against_other_defs(pair("left", "right"), pair("right", "left"));
    assert_eq!(
        part_not_whole(reordered.serialize_whole_to_bytes(latest)),
        (
            latest.protocol_version,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::PropertyOrder,
            }
        )
    );

    let text = |pattern: &str| json!({ "type": "string", "maxLength": 8, "pattern": pattern });
    let checked_otherwise = note_compiled_against_other_defs(text("^[a-z]+$"), text("^[0-9]+$"));
    assert_eq!(
        part_not_whole(checked_otherwise.serialize_whole_to_bytes(latest)),
        (
            latest.protocol_version,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::ValidationRules,
            }
        )
    );
}

/// A bound a reader does not read leaves the property the type it was, held to other bounds:
/// `maxBytes` on a string is read from protocol version 14. The refusal names the bounds, not
/// a change from `string` to `string`.
#[test]
fn should_name_the_bounds_of_a_property_a_reader_holds_as_the_same_type() {
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "label": { "type": "string", "maxLength": 16, "maxBytes": 16, "position": 0 },
            },
            "additionalProperties": false,
        },
    });
    let contract = default_contract_at(schemas, version(14));

    let refusal = contract
        .serialize_whole_to_bytes(version(13))
        .expect_err("expected the contract refused at protocol version 13");
    assert!(
        refusal.to_string().contains(
            "it holds property `label` to other bounds than the contract does, a size or a \
             length it does not read from the declaration"
        ),
        "{refusal}"
    );
    assert_eq!(
        part_not_whole::<()>(Err(refusal)),
        (
            13,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::PropertyBounds {
                    property: "label".to_string(),
                },
            }
        )
    );
}

/// A reader that holds a property as the same type with another reference is named for the
/// reference, not for a size, whichever of the two holds it: protocol version 13 reads no
/// `refersTo`, so a contract built at 14 loses it at 13, and one read at 13 gains it at 14.
#[test]
fn should_name_the_reference_of_a_property_a_reader_holds_as_the_same_type() {
    let schemas = json!({
        "note": {
            "type": "object",
            "properties": {
                "author": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "refersTo": { "type": "identity" },
                    "position": 0,
                },
            },
            "additionalProperties": false,
        },
    });
    let config = |platform_version| {
        DataContractConfig::default_for_version(platform_version)
            .expect("expected the default config")
    };
    let built_at_14 = default_contract_at(schemas.clone(), version(14));
    let read_at_13 = contract_built_at(config(version(13)), schemas, None, false, version(13));

    for (contract, written_at) in [(built_at_14, 13), (read_at_13, 14)] {
        let refusal = contract
            .serialize_whole_to_bytes(version(written_at))
            .expect_err("expected the contract refused at the other protocol version");
        assert!(
            refusal.to_string().contains(
                "it does not hold what property `author` must refer to as the contract does: \
                 the two do not read the `refersTo` of its declaration alike"
            ),
            "{refusal}"
        );
        assert_eq!(
            part_not_whole::<()>(Err(refusal)),
            (
                written_at,
                DataContractPartNotWhole::DocumentType {
                    name: "note".to_string(),
                    difference: DocumentTypeBuiltOtherwise::PropertyReference {
                        property: "author".to_string(),
                    },
                }
            )
        );
    }
}

/// A list of identifiers that differs only in how many it holds refers to the same thing:
/// the difference is named as another rule, not as a reference.
#[test]
fn should_name_the_count_of_a_list_of_references_as_a_rule_not_a_reference() {
    let authors = |max_items: u16| {
        json!({
            "type": "array",
            "items": {
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "refersTo": { "type": "identity" },
            },
            "maxItems": max_items,
        })
    };
    let contract = note_compiled_against_other_defs(authors(2), authors(3));

    assert_eq!(
        part_not_whole(contract.serialize_whole_to_bytes(PlatformVersion::latest())),
        (
            PlatformVersion::latest().protocol_version,
            DataContractPartNotWhole::DocumentType {
                name: "note".to_string(),
                difference: DocumentTypeBuiltOtherwise::PropertyRules {
                    property: "data".to_string(),
                },
            }
        )
    );
}
