//! The typed update check against generation 2 of `validate_update`, the oracle.
//!
//! A pair is a contract and an update of it, both written as typed definitions (contract
//! format version 3). The update is built as a block builds it at the latest protocol version,
//! under full validation, and the stored contract is read back from state without validation.
//! The pair is judged twice:
//!
//! * by [`DataContract::validate_update`] as the latest protocol version selects it
//!   (generation 3), on the contract read back from the format a node stores it in (format
//!   version 4, its typed definitions) and the update as built, both held as definitions;
//! * by generation 2 on the same two contracts as a node held them before contracts were
//!   stored as definitions: the stored one read back from format version 2, holding the
//!   schemas its definitions write back to, and the update holding the schemas its own do.
//!
//! The two must give the same verdict, the same errors where a rule that reads the parsed
//! types refuses, and the same kind of error where the comparison of what the contracts are
//! written as refuses. The first must write no schema back, which is counted
//! (`write_backs`).
//!
//! The pairs are every system contract and every contract of the mainnet and testnet corpus
//! against itself, and single changes of those and of contracts written here, each tried both
//! ways (the change as the update, and the change undone as the update): every value of a
//! contract removed and changed, every keyword of the grammar added to every document type
//! and property, an entry put at the front, the middle and the end of every list, every map
//! and list reordered, members added at the next free position and at others, renamed and
//! removed, a document type and the whole `$defs` added and removed.
//!
//! Each rule the typed check makes is then left out alone, and some pair must be judged
//! otherwise than generation 2 judges it: a rule no pair needs is listed with the reason none
//! can ([`rules_no_pair_needs`]).
//!
//! To see what becomes of a change, run the tests with `TYPED_UPDATE_EXPLAIN` set to a part of
//! its name (`written profile: add ttl`): each change whose name holds it is printed with what
//! generation 2 says of it as the update and as the stored contract, or why it is not paired:
//! what of it is no definition, or why either contract of the pair does not build.

use crate::block::block_info::BlockInfo;
use crate::consensus::basic::BasicError;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use crate::data_contract::config::v1::DataContractConfigV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::v0::property::Property;
use crate::data_contract::document_type::definition::{
    DocumentTypeDefinition, DocumentTypeDefinitionV0, SchemaDefinitions,
};
use crate::data_contract::document_type::typed_update_rule::harness::{self, Asked, Rule};
use crate::data_contract::document_type::write_backs;
use crate::data_contract::methods::validate_update::DataContractUpdateValidationMethodsV0;
use crate::data_contract::serialized_version::test_storage::{
    built_from_written_back_schemas, loaded_from_storage, schema_storage_bytes,
};
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::system_data_contracts::{load_system_data_contract, SystemDataContract};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_value::string_encoding::{decode, Encoding};
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Map, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

const IDENTIFIER: &str = "application/x.dash.dpp.identifier";

// ---- a contract, written and built ----

/// A contract as its definitions, and as a node holds it.
struct Built {
    format: DataContractInSerializationFormatV3,
    /// The contract held as definitions: the stored contract as it is read back from the
    /// format the latest protocol version stores it in, or the update as a block builds it.
    contract: DataContract,
    /// The same contract built from the schemas its definitions write back to, so that
    /// nothing generation 2 reads of it was built from a definition: the stored contract as
    /// it is read back from format version 2, or the update parsed from its schemas.
    schema_holding: DataContract,
}

/// `format` as Drive holds a stored contract (`full_validation` off), or as a block builds the
/// contract an update carries (on).
fn try_built(
    format: &DataContractInSerializationFormatV3,
    full_validation: bool,
) -> Result<Built, ProtocolError> {
    let platform_version = PlatformVersion::latest();
    let built = DataContract::try_from_platform_versioned(
        DataContractInSerializationFormat::V3(format.clone()),
        full_validation,
        &mut vec![],
        platform_version,
    )?;
    if full_validation {
        // An update that registers from its definitions and does not build from the schemas
        // they write back to is a disagreement of the two builds, not a verdict: it stops the
        // run where it is, and is never left out as a pair that does not build
        let schema_holding = built_from_written_back_schemas(&built, platform_version)
            .unwrap_or_else(|error| {
                panic!(
                    "an update that registers from its definitions does not build from the \
                     schemas they write back to: {error}"
                )
            });
        return Ok(Built {
            format: format.clone(),
            schema_holding,
            contract: built,
        });
    }
    // A stored contract is what state gives back: stored as the latest protocol version
    // stores it, and as protocol version 16 stored it before, with its schemas
    let stored = built.serialize_to_storage_bytes(platform_version)?;
    let contract = loaded_from_storage(&stored, platform_version)?;
    assert_eq!(contract, built, "a contract read back is the one stored");
    let schema_holding = loaded_from_storage(
        &schema_storage_bytes(&built, platform_version)?,
        platform_version,
    )?;
    Ok(Built {
        format: format.clone(),
        contract,
        schema_holding,
    })
}

/// [`try_built`], `None` when the contract does not build.
fn built(format: &DataContractInSerializationFormatV3, full_validation: bool) -> Option<Built> {
    try_built(format, full_validation).ok()
}

/// `contract` as its definitions. `None` for a contract whose schemas do not read as
/// definitions.
fn written(contract: &DataContract) -> Option<DataContractInSerializationFormatV3> {
    match DataContractInSerializationFormat::try_from_data_contract_with_definitions(
        contract,
        PlatformVersion::latest(),
    ) {
        Ok(DataContractInSerializationFormat::V3(format)) => Some(format),
        _ => None,
    }
}

/// What a pair is judged.
#[derive(Debug, Clone, PartialEq)]
enum Verdict {
    Accepted,
    /// Refused, with the errors as they print.
    Refused(Vec<String>),
    /// Not judged: the check itself failed.
    Failed(String),
}

impl Verdict {
    fn of(result: Result<SimpleConsensusValidationResult, ProtocolError>) -> (Self, Vec<Kind>) {
        match result {
            Ok(result) if result.is_valid() => (Verdict::Accepted, vec![]),
            Ok(result) => (
                Verdict::Refused(
                    result
                        .errors
                        .iter()
                        .map(|error| format!("{error:?}"))
                        .collect(),
                ),
                result.errors.iter().map(Kind::of).collect(),
            ),
            Err(error) => (Verdict::Failed(error.to_string()), vec![]),
        }
    }
}

/// The kind of an error: whether a comparison of what the contracts are written as made it,
/// which reports an operation and a path, or a rule with an error of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    IncompatibleDocumentType,
    IncompatibleDefinitions,
    Other,
}

impl Kind {
    fn of(error: &ConsensusError) -> Self {
        match error {
            ConsensusError::BasicError(BasicError::IncompatibleDocumentTypeSchemaError(_)) => {
                Kind::IncompatibleDocumentType
            }
            ConsensusError::BasicError(BasicError::IncompatibleDataContractSchemaError(_)) => {
                Kind::IncompatibleDefinitions
            }
            _ => Kind::Other,
        }
    }
}

/// A stored contract and an update of it.
struct Pair {
    label: String,
    old: Arc<Built>,
    new: Arc<Built>,
}

/// A pair as both checks judge it.
struct Judged {
    pair: Pair,
    oracle: Verdict,
    oracle_kinds: Vec<Kind>,
    /// What the typed check says of the pair with every rule in place.
    typed: Verdict,
    typed_kinds: Vec<Kind>,
    /// The typed rules that refused the pair.
    refused_by: BTreeSet<Rule>,
}

impl Judged {
    /// Whether the typed check, with every rule in place, judges the pair as the oracle does.
    fn is_judged_alike(&self) -> bool {
        difference(
            &self.oracle,
            &self.oracle_kinds,
            &self.typed,
            &self.typed_kinds,
        )
        .is_none()
    }
}

impl Pair {
    /// Generation 2, on the two contracts holding their schemas.
    fn oracle(&self) -> (Verdict, Vec<Kind>) {
        Verdict::of(self.old.schema_holding.validate_update_v2(
            &self.new.schema_holding,
            &BlockInfo::default(),
            PlatformVersion::latest(),
        ))
    }

    /// The check the latest protocol version selects, on the two contracts held as
    /// definitions, which it judges from them.
    fn typed(&self) -> (Verdict, Vec<Kind>) {
        assert!(
            self.old.contract.held_definitions().is_some()
                && self.new.contract.held_definitions().is_some(),
            "{}: both contracts are held as definitions",
            self.label
        );
        Verdict::of(self.old.contract.validate_update(
            &self.new.contract,
            &BlockInfo::default(),
            PlatformVersion::latest(),
        ))
    }
}

/// How the typed verdict differs from the oracle's, if it does: another verdict, other errors
/// where a rule with an error of its own refuses, or another kind of error where a comparison
/// of what the contracts are written as does.
fn difference(
    oracle: &Verdict,
    oracle_kinds: &[Kind],
    typed: &Verdict,
    typed_kinds: &[Kind],
) -> Option<String> {
    let differs = match (oracle, typed) {
        (Verdict::Accepted, Verdict::Accepted) => false,
        (Verdict::Refused(oracle_errors), Verdict::Refused(typed_errors)) => {
            match oracle_kinds.first() {
                Some(Kind::Other) | None => oracle_errors != typed_errors,
                Some(kind) => typed_kinds.first() != Some(kind),
            }
        }
        (Verdict::Failed(_), Verdict::Failed(_)) => false,
        _ => true,
    };
    differs.then(|| format!("generation 2: {oracle:?}\n    typed: {typed:?}"))
}

// ---- the contracts ----

/// Every contract of the mainnet and testnet corpus, as Drive loads it.
fn corpus_contracts() -> Vec<(String, DataContract)> {
    let platform_version = PlatformVersion::latest();
    include_str!("../../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .map(|line| ("mainnet", line))
        .chain(
            include_str!("../../../../../tests/fixtures/contract_corpus/testnet.jsonl")
                .lines()
                .map(|line| ("testnet", line)),
        )
        .map(|(network, line)| {
            let line: JsonValue = serde_json::from_str(line).expect("expected a JSON corpus line");
            let id = line["id"].as_str().expect("expected a contract id");
            let bytes = decode(
                line["data"].as_str().expect("expected contract bytes"),
                Encoding::Base64,
            )
            .expect("expected base64 contract bytes");
            // With each integer property naming the type it is stored as, which the corpus,
            // registered before protocol version 16, left to its bounds
            let contract =
                DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
                    .expect("expected a corpus contract to load")
                    .naming_integer_types(platform_version)
                    .expect("expected a corpus contract to name its integer types");
            (format!("{network} {id}"), contract)
        })
        .collect()
}

/// Every system contract the latest protocol version has.
fn system_contracts() -> Vec<(String, DataContract)> {
    SystemDataContract::ALL
        .into_iter()
        // A reserved slot, with no contract at any version
        .filter(|system_contract| *system_contract != SystemDataContract::FeatureFlags)
        .map(|system_contract| {
            let contract = load_system_data_contract(system_contract, PlatformVersion::latest())
                .unwrap_or_else(|error| panic!("{system_contract:?} does not load: {error}"));
            (format!("system {system_contract:?}"), contract)
        })
        .collect()
}

fn identifier(position: u64) -> JsonValue {
    json!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": IDENTIFIER,
        "position": position,
    })
}

/// The config a written contract is registered with.
#[derive(Clone, Copy, PartialEq)]
enum Config {
    /// The default.
    Plain,
    /// With moderators, which `moderatorAbilities` and `retractedWhen` need.
    Moderated,
}

/// A contract written here: its name, its config, its document types and its `$defs`.
struct WrittenContract {
    name: &'static str,
    config: Config,
    types: JsonValue,
    defs: Option<JsonValue>,
}

/// The contracts written here, which between them declare every keyword of the grammar a
/// document type registers with.
fn written_contracts() -> Vec<WrittenContract> {
    let mut user = identifier(0);
    user["refersTo"] = json!({ "type": "identity" });
    let mut friend = identifier(0);
    friend
        .as_object_mut()
        .expect("expected an object")
        .remove("position");
    friend["refersTo"] = json!({ "type": "identity" });
    let mut rival = identifier(6);
    rival["distinctFrom"] = json!("$ownerId");
    vec![
        WrittenContract {
            name: "profile",
            config: Config::Plain,
            types: json!({
                "profile": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "documentsKeepHistory": false,
                    "signatureSecurityLevelRequirement": 2,
                    "transferable": 0,
                    "tradeMode": 0,
                    "creationRestrictionMode": 0,
                    "requiresIdentityEncryptionBoundedKey": 0,
                    "requiresIdentityDecryptionBoundedKey": 0,
                    "description": "a profile of a user",
                    "$comment": "written for the update tests",
                    "indices": [
                        {
                            "name": "byOwnerName",
                            "properties": [{ "$ownerId": "asc" }, { "name": "asc" }],
                            "unique": true,
                        },
                        { "name": "byScore", "properties": [{ "score": "asc" }] },
                    ],
                    "properties": {
                        "name": {
                            "type": "string",
                            "minLength": 1,
                            "maxLength": 63,
                            "pattern": "^[a-z]+$",
                            "position": 0,
                        },
                        "score": { "type": "u8", "minimum": 0, "maximum": 100, "position": 1 },
                        "avatar": identifier(2),
                        "tags": {
                            "type": "array",
                            "items": { "type": "string", "minLength": 1, "maxLength": 20 },
                            "minItems": 1,
                            "maxItems": 5,
                            "uniqueItems": true,
                            "contains": { "type": "string", "minLength": 2 },
                            "position": 3,
                        },
                        "meta": {
                            "type": "object",
                            "properties": {
                                "a": { "type": "string", "maxLength": 5, "position": 0 },
                                "b": { "type": "u8", "minimum": 0, "maximum": 9, "position": 1 },
                                "inner": {
                                    "type": "object",
                                    "properties": {
                                        "x": { "type": "boolean", "position": 0 },
                                        "y": { "type": "string", "maxLength": 3, "position": 1 },
                                    },
                                    "required": ["x"],
                                    "additionalProperties": false,
                                    "position": 2,
                                },
                            },
                            "required": ["a"],
                            "minProperties": 1,
                            "maxProperties": 3,
                            "dependentRequired": { "b": ["a"] },
                            "additionalProperties": false,
                            "position": 4,
                        },
                        "kind": {
                            "type": "string",
                            "enum": ["a", "b", "c"],
                            "maxLength": 1,
                            "position": 5,
                        },
                        "label": { "$ref": "#/$defs/label", "position": 6 },
                        "note": {
                            "type": "string",
                            "maxLength": 100,
                            "maxBytes": 400,
                            "format": "uri",
                            "description": "a note",
                            "$comment": "free text",
                            "examples": ["https://example.org"],
                            "position": 7,
                        },
                        "place": {
                            "$ref": "#/$defs/place",
                            "required": ["city"],
                            "position": 8,
                        },
                        "rating": {
                            "type": "number",
                            "minimum": 0.5,
                            "maximum": 9.5,
                            "position": 9,
                        },
                        "level": {
                            "type": "u8",
                            "enum": [1, 2, 3],
                            "position": 10,
                        },
                        "flag": { "type": "boolean", "position": 11 },
                        "blob": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 1,
                            "maxItems": 64,
                            "position": 12,
                        },
                        "since": {
                            "type": "string",
                            "maxLength": 10,
                            "requiredSince": 1,
                            "position": 13,
                        },
                    },
                    "required": ["name", "since", "$createdAt", "$updatedAt"],
                    "minProperties": 1,
                    "maxProperties": 20,
                    "dependentRequired": { "score": ["name"] },
                    "additionalProperties": false,
                },
            }),
            defs: Some(json!({
                "label": { "type": "string", "minLength": 1, "maxLength": 10 },
                "place": {
                    "type": "object",
                    "properties": {
                        "city": { "type": "string", "maxLength": 20, "position": 0 },
                        "zip": { "type": "string", "maxLength": 10, "position": 1 },
                    },
                    "required": ["city"],
                    "additionalProperties": false,
                },
                "code": { "type": "string", "maxLength": 12 },
                "wrapped": {
                    "type": "object",
                    "properties": {
                        "inner": { "$ref": "#/$defs/code", "position": 0 },
                        "count": { "type": "u8", "minimum": 0, "maximum": 9, "position": 1 },
                    },
                    "additionalProperties": false,
                },
                "unused": { "type": "u8", "minimum": 0, "maximum": 5 },
            })),
        },
        WrittenContract {
            name: "reference",
            config: Config::Plain,
            types: json!({
                "reference": {
                    "type": "object",
                    "deleteConstraints": { "kept": { "present": "other" } },
                    "properties": {
                        "user": user,
                        "friends": {
                            "type": "array",
                            "items": friend,
                            "maxItems": 3,
                            "position": 1,
                        },
                        "secret": {
                            "type": "array",
                            "byteArray": true,
                            "maxItems": 64,
                            "encryptedFor": {
                                "recipient": "user",
                                "recipientKey": "recipientKeyId",
                                "senderKey": "senderKeyId",
                                "scheme": "ecdh-secp256k1-aes256-cbc",
                            },
                            "position": 2,
                        },
                        "recipientKeyId": {
                            "type": "u32",
                            "minimum": 0,
                            "maximum": 4294967295_u64,
                            "position": 3,
                        },
                        "senderKeyId": {
                            "type": "u32",
                            "minimum": 0,
                            "maximum": 4294967295_u64,
                            "position": 4,
                        },
                        "other": identifier(5),
                        "rival": rival,
                        "thirdKeyId": {
                            "type": "u32",
                            "minimum": 0,
                            "maximum": 4294967295_u64,
                            "position": 7,
                        },
                    },
                    "required": ["user"],
                    "additionalProperties": false,
                },
                "second": {
                    "type": "object",
                    "ownerRefersTo": { "type": "identity" },
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                        "tight": {
                            "type": "object",
                            "properties": {
                                "a": { "type": "string", "maxLength": 5, "position": 0 },
                            },
                            "required": ["a"],
                            "maxProperties": 1,
                            "additionalProperties": false,
                            "position": 1,
                        },
                        "chosen": {
                            "type": "object",
                            "properties": {
                                "a": { "type": "string", "maxLength": 5, "position": 0 },
                            },
                            "enum": [{ "a": "x" }, { "a": "y" }],
                            "additionalProperties": false,
                            "position": 2,
                        },
                    },
                    "required": ["text", "tight"],
                    "maxProperties": 2,
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "summed",
            config: Config::Plain,
            types: json!({
                "summed": {
                    "type": "object",
                    "documentsCountable": true,
                    "rangeCountable": true,
                    "documentsSummable": "amount",
                    "rangeSummable": true,
                    "indices": [
                        {
                            "name": "byDay",
                            "properties": [{ "day": "asc" }],
                            "countable": "countableAllowingOffset",
                            "rangeCountable": true,
                            "summable": "amount",
                            "rangeSummable": true,
                        },
                    ],
                    "properties": {
                        "day": { "type": "u32", "minimum": 0, "maximum": 100000, "position": 0 },
                        "amount": { "type": "u16", "minimum": 0, "maximum": 1000, "position": 1 },
                        "slug": {
                            "type": "string",
                            "maxLength": 63,
                            "generatedFrom": {
                                "function": "sys.stringTransformations.lowercase",
                                "params": ["title"],
                            },
                            "position": 2,
                        },
                        "title": { "type": "string", "maxLength": 63, "maxBytes": 100, "position": 3 },
                    },
                    "required": ["day", "amount"],
                    "additionalProperties": false,
                },
                "summedOnly": {
                    "type": "object",
                    "documentsSummable": "amount",
                    "properties": {
                        "day": { "type": "u32", "minimum": 0, "maximum": 100000, "position": 0 },
                        "amount": { "type": "u16", "minimum": 0, "maximum": 1000, "position": 1 },
                    },
                    "required": ["day", "amount"],
                    "additionalProperties": false,
                },
                "everyAggregate": {
                    "type": "object",
                    "documentsCountable": true,
                    "rangeCountable": true,
                    "documentsSummable": "amount",
                    "rangeSummable": true,
                    "documentsAverageable": "amount",
                    "rangeAverageable": true,
                    "properties": {
                        "day": { "type": "u32", "minimum": 0, "maximum": 100000, "position": 0 },
                        "amount": { "type": "u16", "minimum": 0, "maximum": 1000, "position": 1 },
                    },
                    "required": ["day", "amount"],
                    "additionalProperties": false,
                },
                "ranged": {
                    "type": "object",
                    "documentsAverageable": "amount",
                    "rangeAverageable": true,
                    "properties": {
                        "day": { "type": "u32", "minimum": 0, "maximum": 100000, "position": 0 },
                        "amount": { "type": "u16", "minimum": 0, "maximum": 1000, "position": 1 },
                    },
                    "required": ["day", "amount"],
                    "additionalProperties": false,
                },
                "averaged": {
                    "type": "object",
                    "documentsAverageable": "amount",
                    "properties": {
                        "day": { "type": "u32", "minimum": 0, "maximum": 100000, "position": 0 },
                        "amount": { "type": "u16", "minimum": 0, "maximum": 1000, "position": 1 },
                    },
                    "required": ["day", "amount"],
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "dotted",
            config: Config::Plain,
            types: json!({
                "dotted": {
                    "type": "object",
                    "properties": {
                        "place": { "$ref": "#/$defs/shared", "position": 0 },
                        "meta": {
                            "type": "object",
                            "properties": {
                                "a": { "type": "string", "maxLength": 5, "position": 0 },
                            },
                            "additionalProperties": false,
                            "position": 1,
                        },
                    },
                    "required": ["place.zzAdded", "meta.zzAdded", "meta.a"],
                    "additionalProperties": false,
                },
            }),
            defs: Some(json!({
                "shared": {
                    "type": "object",
                    "properties": {
                        "city": { "type": "string", "maxLength": 20, "position": 0 },
                    },
                    "additionalProperties": false,
                },
            })),
        },
        WrittenContract {
            name: "sealed",
            config: Config::Plain,
            types: json!({
                "sealed": {
                    "type": "object",
                    "private": { "entrySize": 256 },
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                    },
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "constrained",
            config: Config::Plain,
            types: json!({
                "constrained": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": false,
                    "ttl": 3600,
                    "transient": ["draft", "scratch"],
                    "immutable": ["text", { "property": "price", "when": { "present": "locked" } }],
                    "propertyConstraints": {
                        "cheap": { "lessThanOrEqual": ["price", 100] },
                        "worded": { "present": "text" },
                    },
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                        "deleted": { "type": "boolean", "position": 1 },
                        "price": { "type": "u64", "minimum": 0, "position": 2 },
                        "locked": { "type": "boolean", "position": 3 },
                        "draft": { "type": "string", "maxLength": 10, "position": 4 },
                        "scratch": { "type": "string", "maxLength": 10, "position": 5 },
                    },
                    "required": ["text", "$createdAt"],
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "fees",
            config: Config::Plain,
            types: json!({
                "fees": {
                    "type": "object",
                    "actionFees": {
                        "pricing": "fixed",
                        "create": { "owner": 1000 },
                        "delete": { "owner": 0, "moderators": 10 },
                    },
                    "tokenCost": {
                        "create": {
                            "contractId": vec![8; 32],
                            "tokenPosition": 0,
                            "amount": 10,
                            "effect": 0,
                            "gasFeesPaidBy": 0,
                        },
                    },
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                    },
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "likes",
            config: Config::Plain,
            types: json!({
                "likes": {
                    "type": "object",
                    "indexOnly": true,
                    "documentsMutable": false,
                    "properties": {
                        "hashtag": { "type": "string", "maxLength": 63, "position": 0 },
                        "postId": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": IDENTIFIER,
                            "refersTo": { "type": "identity" },
                            "position": 1,
                        },
                    },
                    "required": ["hashtag", "postId"],
                    "indices": [
                        {
                            "name": "byHashtagPost",
                            "properties": [{ "hashtag": "asc" }, { "postId": "asc" }],
                            "terminal": "$ownerId",
                            "countable": true,
                            "rangeCountable": true,
                            "rankedCountable": true,
                        },
                        {
                            "name": "byLiker",
                            "properties": [{ "$ownerId": "asc" }],
                            "terminal": "postId",
                        },
                    ],
                    "additionalProperties": false,
                },
                "response": {
                    "type": "object",
                    "indexOnly": true,
                    "documentsMutable": false,
                    "canBeDeleted": true,
                    "indices": [{ "name": "byRequest", "terminal": ["requestHash", "$ownerId"] }],
                    "entryPayload": ["payload", "extra"],
                    "properties": {
                        "requestHash": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 20,
                            "maxItems": 20,
                            "position": 0,
                        },
                        "payload": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 1,
                            "maxItems": 100,
                            "position": 1,
                        },
                        "extra": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 1,
                            "maxItems": 10,
                            "position": 2,
                        },
                    },
                    "required": ["requestHash", "payload", "extra"],
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "moderated",
            config: Config::Moderated,
            types: json!({
                "moderated": {
                    "type": "object",
                    "documentsMutable": true,
                    "canBeDeleted": true,
                    "moderatorAbilities": {
                        "delete": true,
                        "deleteWithin": 86400,
                        "deleteKeepsRecord": true,
                        "deleteKeepsFields": ["text"],
                    },
                    "retractedWhen": { "present": "deleted" },
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                        "deleted": { "type": "boolean", "position": 1 },
                    },
                    "required": ["$updatedAt"],
                    "additionalProperties": false,
                },
                "counted": {
                    "type": "object",
                    "documentsMutable": true,
                    "retractedWhen": { "lessThanOrEqual": ["strikes", 5] },
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                        "strikes": { "type": "u8", "minimum": 0, "maximum": 9, "position": 1 },
                    },
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
        WrittenContract {
            name: "history",
            config: Config::Plain,
            types: json!({
                "history": {
                    "type": "object",
                    "documentsMutable": true,
                    "documentsKeepHistory": true,
                    "canBeDeleted": true,
                    "canBeErased": false,
                    "keepsTransferHistory": true,
                    "keepsPurchaseHistory": true,
                    "keepsPricingHistory": true,
                    "transferable": 1,
                    "tradeMode": 1,
                    "creatorRefersTo": { "type": "identity" },
                    "properties": {
                        "text": { "type": "string", "maxLength": 50, "position": 0 },
                        "choice": { "type": "string", "const": "yes", "maxLength": 3, "position": 1 },
                        "even": {
                            "type": "u8",
                            "minimum": 0,
                            "maximum": 100,
                            "multipleOf": 2,
                            "position": 2,
                        },
                        "open": {
                            "type": "number",
                            "exclusiveMinimum": 0,
                            "exclusiveMaximum": 10,
                            "position": 3,
                        },
                    },
                    "additionalProperties": false,
                },
            }),
            defs: None,
        },
    ]
}

/// `contract` as its definitions, in a contract of its own.
fn written_format(contract: &WrittenContract) -> DataContractInSerializationFormatV3 {
    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("expected a default config");
    let config = match contract.config {
        Config::Moderated => config.with_moderation(Some(ContractModerationConfig {
            banlist: true,
            suspensions: false,
            moderators: ContractModerators::ContractOwner,
            warnings: false,
        })),
        Config::Plain => config,
    };
    let empty = DataContractInSerializationFormatV3 {
        id: Identifier::new([7; 32]),
        config,
        version: 1,
        owner_id: Identifier::new([9; 32]),
        definitions: None,
        document_definitions: BTreeMap::new(),
        created_at: None,
        updated_at: None,
        created_at_block_height: None,
        updated_at_block_height: None,
        created_at_epoch: None,
        updated_at_epoch: None,
        groups: BTreeMap::new(),
        tokens: BTreeMap::new(),
        keywords: Vec::new(),
        description: None,
    };
    with_definitions_of(
        &empty,
        &json!({ "types": contract.types, "defs": contract.defs }),
    )
    .unwrap_or_else(|error| {
        panic!(
            "the written contract {} does not read: {error}",
            contract.name
        )
    })
}

// ---- a contract as JSON, to change it ----

/// The document types and `$defs` of `format`, as `{ "types": .., "defs": .. }`.
fn definitions_json(format: &DataContractInSerializationFormatV3) -> JsonValue {
    json!({
        "types": serde_json::to_value(&format.document_definitions)
            .expect("expected the definitions to write"),
        "defs": format
            .definitions
            .as_ref()
            .map(|definitions| serde_json::to_value(definitions).expect("expected `$defs` to write")),
    })
}

/// `format` with the document types and `$defs` of `json`, or what of `json` is not a
/// definition.
fn with_definitions_of(
    format: &DataContractInSerializationFormatV3,
    json: &JsonValue,
) -> Result<DataContractInSerializationFormatV3, String> {
    let document_definitions = json["types"]
        .as_object()
        .ok_or_else(|| "the document types are no map".to_string())?
        .iter()
        .map(|(name, schema)| {
            serde_json::from_value::<DocumentTypeDefinition>(schema.clone())
                .map(|definition| (name.clone(), definition))
                .map_err(|error| format!("the document type {name} is no definition: {error}"))
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    let definitions = match &json["defs"] {
        JsonValue::Null => None,
        defs => Some(
            serde_json::from_value::<SchemaDefinitions>(defs.clone())
                .map_err(|error| format!("the `$defs` are no definitions: {error}"))?,
        ),
    };
    Ok(DataContractInSerializationFormatV3 {
        definitions,
        document_definitions,
        ..format.clone()
    })
}

type Path = Vec<JsonValue>;

fn at<'v>(value: &'v mut JsonValue, path: &[JsonValue]) -> &'v mut JsonValue {
    path.iter().fold(value, |value, segment| match segment {
        JsonValue::String(key) => &mut value[key.as_str()],
        JsonValue::Number(index) => &mut value[index.as_u64().unwrap_or_default() as usize],
        _ => value,
    })
}

fn shown(path: &[JsonValue]) -> String {
    path.iter()
        .map(|segment| match segment {
            JsonValue::String(key) => key.clone(),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The path of every value below `value`.
fn paths(value: &JsonValue, path: &mut Path, found: &mut Vec<Path>) {
    if !path.is_empty() {
        found.push(path.clone());
    }
    match value {
        JsonValue::Object(map) => {
            for (key, member) in map {
                path.push(json!(key));
                paths(member, path, found);
                path.pop();
            }
        }
        JsonValue::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                path.push(json!(index));
                paths(item, path, found);
                path.pop();
            }
        }
        _ => {}
    }
}

/// The paths of the document types (`true`) and of the property schemas (`false`) below
/// `json`: a property of a document type, a member of an object, the element of an array, a
/// `contains` and a definition of the contract.
fn schema_paths(json: &JsonValue) -> Vec<(Path, bool)> {
    fn below(schema: &JsonValue, path: &mut Path, found: &mut Vec<(Path, bool)>) {
        if let Some(members) = schema.get("properties").and_then(JsonValue::as_object) {
            for (name, member) in members {
                path.extend([json!("properties"), json!(name)]);
                found.push((path.clone(), false));
                below(member, path, found);
                path.truncate(path.len() - 2);
            }
        }
        for keyword in ["items", "contains"] {
            if let Some(held) = schema.get(keyword).filter(|held| held.is_object()) {
                path.push(json!(keyword));
                found.push((path.clone(), false));
                below(held, path, found);
                path.pop();
            }
        }
    }
    let mut found = Vec::new();
    for (name, schema) in json["types"].as_object().into_iter().flatten() {
        let mut path = vec![json!("types"), json!(name)];
        found.push((path.clone(), true));
        below(schema, &mut path, &mut found);
    }
    for (name, schema) in json["defs"].as_object().into_iter().flatten() {
        let mut path = vec![json!("defs"), json!(name)];
        found.push((path.clone(), false));
        below(schema, &mut path, &mut found);
    }
    found
}

/// A change of a contract's JSON, with what it is.
type Change = (String, Box<dyn Fn(&mut JsonValue) + Send + Sync>);

fn change(label: String, apply: impl Fn(&mut JsonValue) + Send + Sync + 'static) -> Change {
    (label, Box::new(apply))
}

/// The values a keyword of a property is added with.
fn property_keyword_values(new_version: u32) -> Vec<(&'static str, Vec<JsonValue>)> {
    vec![
        (
            "type",
            vec![
                json!("string"),
                json!("integer"),
                json!("object"),
                json!(["string"]),
            ],
        ),
        ("position", vec![json!(0), json!(1), json!(99)]),
        ("maxLength", vec![json!(1), json!(10), json!(100)]),
        ("minLength", vec![json!(0), json!(1)]),
        ("byteArray", vec![json!(true)]),
        ("minItems", vec![json!(0), json!(1), json!(32)]),
        ("maxItems", vec![json!(1), json!(32), json!(100)]),
        (
            "contentMediaType",
            vec![json!(IDENTIFIER), json!("application/x")],
        ),
        (
            "properties",
            vec![
                json!({ "zz": { "type": "string", "maxLength": 5, "position": 0 } }),
                json!({ "city": { "type": "string", "maxLength": 20, "position": 0 } }),
            ],
        ),
        (
            "required",
            vec![json!([]), json!(["a"]), json!(["zz"]), json!(["city"])],
        ),
        ("additionalProperties", vec![json!(false), json!(true)]),
        ("pattern", vec![json!("^a$")]),
        ("format", vec![json!("date"), json!("uri")]),
        ("minimum", vec![json!(0), json!(-5), json!(0.5)]),
        ("maximum", vec![json!(10), json!(100), json!(1.5)]),
        (
            "enum",
            vec![json!(["a"]), json!([1, 2]), json!([{ "a": 1 }])],
        ),
        ("items", vec![json!({ "type": "string", "maxLength": 5 })]),
        (
            "$ref",
            vec![json!("#/$defs/label"), json!("#/$defs/unused")],
        ),
        ("description", vec![json!("described")]),
        ("maxBytes", vec![json!(100), json!(400)]),
        ("refersTo", vec![json!({ "type": "identity" })]),
        ("distinctFrom", vec![json!("$ownerId")]),
        ("requiredSince", vec![json!(new_version), json!(1)]),
        (
            "generatedFrom",
            vec![json!({ "function": "sys.stringTransformations.lowercase", "params": ["<p0>"] })],
        ),
        (
            "encryptedFor",
            vec![json!({
                "recipient": "$ownerId",
                "recipientKey": "<p0>",
                "senderKey": "<p1>",
                "scheme": "ecdh-secp256k1-aes256-cbc",
            })],
        ),
        ("uniqueItems", vec![json!(true), json!(false)]),
        ("contains", vec![json!({ "type": "string" })]),
        (
            "const",
            vec![json!("a"), json!(1), json!(null), json!({ "a": 1 })],
        ),
        ("exclusiveMaximum", vec![json!(10)]),
        ("exclusiveMinimum", vec![json!(0)]),
        ("multipleOf", vec![json!(2)]),
        ("maxProperties", vec![json!(5)]),
        ("minProperties", vec![json!(1)]),
        ("dependentRequired", vec![json!({ "a": ["b"] })]),
        ("examples", vec![json!(["a"])]),
        ("$comment", vec![json!("a comment")]),
        ("$id", vec![json!("#x"), json!("x")]),
    ]
}

/// The values a keyword of a document type is added with: `<p0>` and `<p1>` stand for the
/// type's first two properties.
fn document_type_keyword_values() -> Vec<(&'static str, Vec<JsonValue>)> {
    let flags = || vec![json!(true), json!(false)];
    vec![
        ("type", vec![]),
        ("properties", vec![]),
        ("additionalProperties", vec![]),
        (
            "required",
            vec![json!([]), json!(["$createdAt"]), json!(["<p0>"])],
        ),
        (
            "indices",
            vec![json!([{ "name": "zzIndex", "properties": [{ "$ownerId": "asc" }] }])],
        ),
        ("documentsMutable", flags()),
        (
            "canBeDeleted",
            vec![json!(true), json!(false), json!("onlyWhenConsumed")],
        ),
        ("documentsKeepHistory", flags()),
        ("transferable", vec![json!(0), json!(1)]),
        ("tradeMode", vec![json!(0), json!(1)]),
        (
            "creationRestrictionMode",
            vec![json!(0), json!(1), json!(2)],
        ),
        (
            "signatureSecurityLevelRequirement",
            vec![json!(1), json!(2), json!(3)],
        ),
        ("description", vec![json!("a described type")]),
        ("transient", vec![json!([]), json!(["<p0>"])]),
        (
            "requiresIdentityEncryptionBoundedKey",
            vec![json!(0), json!(1), json!(2)],
        ),
        (
            "requiresIdentityDecryptionBoundedKey",
            vec![json!(0), json!(1), json!(2)],
        ),
        (
            "tokenCost",
            vec![
                json!({ "create": { "tokenPosition": 0, "amount": 1 } }),
                json!({}),
            ],
        ),
        ("documentsCountable", flags()),
        ("rangeCountable", flags()),
        ("documentsSummable", vec![json!("<p0>"), json!("<p1>")]),
        ("rangeSummable", flags()),
        ("documentsAverageable", vec![json!("<p0>"), json!("<p1>")]),
        ("rangeAverageable", flags()),
        ("keepsTransferHistory", flags()),
        ("keepsPurchaseHistory", flags()),
        ("keepsPricingHistory", flags()),
        ("canBeErased", flags()),
        ("immutable", vec![json!(["<p0>"])]),
        (
            "propertyConstraints",
            vec![json!({ "held": { "present": "<p0>" } })],
        ),
        (
            "deleteConstraints",
            vec![json!({ "held": { "present": "<p0>" } })],
        ),
        ("retractedWhen", vec![json!({ "present": "<p0>" })]),
        ("ownerRefersTo", vec![json!({ "type": "identity" })]),
        ("creatorRefersTo", vec![json!({ "type": "identity" })]),
        (
            "moderatorAbilities",
            vec![
                json!({ "delete": true }),
                json!({ "delete": false }),
                json!({}),
            ],
        ),
        (
            "actionFees",
            vec![
                json!({ "pricing": "fixed", "create": { "owner": 1000 } }),
                json!({ "pricing": "fixed" }),
                json!({}),
            ],
        ),
        ("ttl", vec![json!(3600)]),
        ("indexOnly", flags()),
        ("entryPayload", vec![json!(["<p0>"])]),
        ("private", vec![json!({ "entrySize": 256 })]),
        ("minProperties", vec![json!(1)]),
        ("maxProperties", vec![json!(50), json!(100)]),
        ("dependentRequired", vec![json!({ "<p0>": ["<p1>"] })]),
        ("$comment", vec![json!("a comment")]),
        // No protocol version these changes are judged at builds a document type declaring
        // `permissions`, so none is added
        ("permissions", vec![]),
    ]
}

/// The keywords a group of the grammar has, as its reader names them when it meets one it
/// does not know.
fn keywords_of<T: serde::de::DeserializeOwned>() -> BTreeSet<String> {
    let error = match serde_json::from_value::<T>(json!({ "no such keyword": 1 })) {
        Err(error) => error.to_string(),
        Ok(_) => panic!("expected the group to refuse a keyword it does not have"),
    };
    let listed = error
        .split_once("expected one of ")
        .unwrap_or_else(|| panic!("expected the keywords to be listed: {error}"))
        .1;
    listed
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

/// `value` with `<p0>` and `<p1>` replaced by `names`.
fn named(value: &JsonValue, names: &[String]) -> JsonValue {
    match value {
        JsonValue::String(text) => {
            let name = match text.as_str() {
                "<p0>" => names.first(),
                "<p1>" => names.get(1),
                _ => None,
            };
            JsonValue::String(name.cloned().unwrap_or_else(|| text.clone()))
        }
        JsonValue::Array(items) => items.iter().map(|item| named(item, names)).collect(),
        JsonValue::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(key, member)| {
                    let key = match named(&json!(key), names) {
                        JsonValue::String(key) => key,
                        _ => key.clone(),
                    };
                    (key, named(member, names))
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// A value of the kind of `value` that it does not hold: for an entry put into a list.
fn fresh(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::String(text) => json!(format!("{text}zz")),
        JsonValue::Number(number) => match number.as_u64() {
            Some(integer) => json!(integer + 1000),
            None => json!(number.as_f64().unwrap_or_default() + 1000.5),
        },
        JsonValue::Bool(flag) => json!(!flag),
        JsonValue::Object(map) => JsonValue::Object(
            map.iter()
                .enumerate()
                .map(|(index, (key, member))| {
                    if index == 0 {
                        match member {
                            JsonValue::String(_) => (key.clone(), fresh(member)),
                            _ => (format!("{key}zz"), member.clone()),
                        }
                    } else {
                        (key.clone(), member.clone())
                    }
                })
                .collect(),
        ),
        JsonValue::Array(items) => JsonValue::Array(items.iter().map(fresh).collect::<Vec<_>>()),
        JsonValue::Null => json!("zz"),
    }
}

/// Other values a value under the key `key` may take, whatever it holds.
fn alternatives(key: &str) -> Vec<JsonValue> {
    match key {
        "type" => vec![
            json!("string"),
            json!("integer"),
            json!("number"),
            json!("boolean"),
            json!("array"),
            json!("object"),
            json!("identity"),
            json!("contract"),
        ],
        "format" => vec![json!("date"), json!("email"), json!("uri")],
        "pricing" => vec![json!("feeMultiplier"), json!("fixed")],
        "function" => vec![
            json!("sys.stringTransformations.uppercase"),
            json!("sys.stringTransformations.lowercase"),
        ],
        "countable" => vec![
            json!(true),
            json!("countable"),
            json!("countableAllowingOffset"),
        ],
        "canBeDeleted" => vec![json!(true), json!(false), json!("onlyWhenConsumed")],
        "$ref" => vec![
            json!("#/$defs/label"),
            json!("#/$defs/place"),
            json!("#/$defs/unused"),
        ],
        "terminal" => vec![json!("$ownerId"), json!(["$ownerId"])],
        "distinctFrom" => vec![json!("$ownerId"), json!("user"), json!("other")],
        "recipient" => vec![json!("$ownerId"), json!("user"), json!("other")],
        "recipientKey" | "senderKey" => vec![
            json!("recipientKeyId"),
            json!("senderKeyId"),
            json!("thirdKeyId"),
        ],
        "ownerRefersTo" | "creatorRefersTo" => vec![
            json!({ "type": "identity" }),
            json!({
                "type": "permanentDocument",
                "documentType": "second",
                "findBy": { "$ownerId": "." },
            }),
            json!({
                "type": "deletableDocument",
                "documentType": "history",
                "findBy": { "$ownerId": "." },
            }),
            json!({
                "anyOf": [
                    { "type": "identity" },
                    {
                        "type": "deletableDocument",
                        "documentType": "history",
                        "findBy": { "$ownerId": "." },
                    },
                ],
            }),
        ],
        _ => vec![],
    }
}

/// Every single change of `base`, the JSON of a contract's definitions, that the tests try.
fn changes(base: &JsonValue, new_version: u32) -> Vec<Change> {
    let mut changes = Vec::new();
    let mut found = Vec::new();
    paths(base, &mut Vec::new(), &mut found);
    let mut scratch = base.clone();
    for path in found {
        // `types` and `defs` themselves are changed below
        if path.len() < 2 {
            continue;
        }
        let place = shown(&path);
        let (parent, last) = (
            path[..path.len() - 1].to_vec(),
            path[path.len() - 1].clone(),
        );
        let value = at(&mut scratch, &path).clone();

        // The value removed
        {
            let (parent, last) = (parent.clone(), last.clone());
            changes.push(change(format!("remove {place}"), move |json| {
                match (at(json, &parent), &last) {
                    (JsonValue::Object(map), JsonValue::String(key)) => {
                        map.shift_remove(key);
                    }
                    (JsonValue::Array(items), JsonValue::Number(index)) => {
                        items.remove(index.as_u64().unwrap_or_default() as usize);
                    }
                    _ => {}
                }
            }));
        }

        // The value changed
        let mut values: Vec<JsonValue> = Vec::new();
        match &value {
            JsonValue::Number(number) => {
                if let Some(integer) = number.as_u64() {
                    values.extend([json!(integer + 1), json!(integer as f64)]);
                    if integer > 0 {
                        values.push(json!(integer - 1));
                    }
                    if integer == 0 {
                        values.extend([json!(-1), json!(-0.0)]);
                    }
                } else if let Some(integer) = number.as_i64() {
                    values.extend([json!(integer + 1), json!(integer - 1)]);
                } else if let Some(float) = number.as_f64() {
                    values.extend([json!(float + 1.0), json!(float - 1.0), json!(-float)]);
                    if float.fract() == 0.0 && float >= 0.0 {
                        values.push(json!(float as u64));
                    }
                }
            }
            JsonValue::Bool(flag) => values.push(json!(!flag)),
            JsonValue::String(text) => {
                values.push(json!(format!("{text}x")));
                if let Some(shorter) = text.get(1..).filter(|shorter| !shorter.is_empty()) {
                    values.push(json!(shorter));
                }
            }
            JsonValue::Array(items) => {
                // An entry put at the front, the middle and the end, one it holds and one it
                // does not, and the entries in other orders
                if let Some(first) = items.first() {
                    for (index, at_what) in [
                        (0, "the front"),
                        (items.len() / 2, "the middle"),
                        (items.len(), "the end"),
                    ] {
                        for (entry, what) in [(fresh(first), "a new"), (first.clone(), "a held")] {
                            let path = path.clone();
                            changes.push(change(
                                format!("put {what} entry at {at_what} of {place}"),
                                move |json| {
                                    if let JsonValue::Array(items) = at(json, &path) {
                                        items.insert(index.min(items.len()), entry.clone());
                                    }
                                },
                            ));
                        }
                    }
                }
                if items.len() > 1 {
                    for (what, turn) in [("rotate", true), ("reverse", false)] {
                        let path = path.clone();
                        changes.push(change(format!("{what} {place}"), move |json| {
                            if let JsonValue::Array(items) = at(json, &path) {
                                if turn {
                                    items.rotate_left(1);
                                } else {
                                    items.reverse();
                                }
                            }
                        }));
                    }
                    // An entry replaced by another the list holds
                    let path = path.clone();
                    changes.push(change(
                        format!("repeat the last entry of {place}"),
                        move |json| {
                            if let JsonValue::Array(items) = at(json, &path) {
                                if let Some(last) = items.last().cloned() {
                                    items[0] = last;
                                }
                            }
                        },
                    ));
                }
                values.push(json!([]));
            }
            JsonValue::Object(map) => {
                if map.len() > 1 {
                    let path = path.clone();
                    changes.push(change(format!("reverse {place}"), move |json| {
                        if let JsonValue::Object(map) = at(json, &path) {
                            *map = std::mem::take(map).into_iter().rev().collect();
                        }
                    }));
                }
                // Its first entry renamed
                if let Some(first) = map.keys().next().cloned() {
                    let path = path.clone();
                    changes.push(change(format!("rename {place}/{first}"), move |json| {
                        if let JsonValue::Object(map) = at(json, &path) {
                            let renamed: Map<String, JsonValue> = std::mem::take(map)
                                .into_iter()
                                .map(|(key, member)| {
                                    if key == first {
                                        (format!("{key}zz"), member)
                                    } else {
                                        (key, member)
                                    }
                                })
                                .collect();
                            *map = renamed;
                        }
                    }));
                }
            }
            JsonValue::Null => {}
        }
        if let JsonValue::String(key) = &last {
            values.extend(
                alternatives(key)
                    .into_iter()
                    .filter(|alternative| *alternative != value),
            );
            // One kind of value written as a list of kinds
            if key == "type" && value.is_string() {
                values.extend([json!([value]), json!([value, "null"])]);
            }
        }
        for new_value in values {
            let path = path.clone();
            changes.push(change(
                format!("change {place} to {new_value}"),
                move |json| *at(json, &path) = new_value.clone(),
            ));
        }
    }

    // Every keyword of the grammar added to every document type and property
    let property_values = property_keyword_values(new_version);
    let document_type_values = document_type_keyword_values();
    for (path, is_document_type) in schema_paths(base) {
        let place = shown(&path);
        let schema = at(&mut scratch, &path).clone();
        let type_path = &path[..2.min(path.len())];
        let names: Vec<String> = at(&mut scratch, type_path)["properties"]
            .as_object()
            .map(|properties| properties.keys().cloned().collect())
            .unwrap_or_default();
        let values = if is_document_type {
            &document_type_values
        } else {
            &property_values
        };
        for (keyword, samples) in values {
            if schema.get(*keyword).is_some() {
                continue;
            }
            for sample in samples {
                let (path, keyword, sample) = (path.clone(), *keyword, named(sample, &names));
                changes.push(change(
                    format!("add {keyword} {sample} to {place}"),
                    move |json| {
                        at(json, &path)[keyword] = sample.clone();
                    },
                ));
            }
        }

        // Members added to every object: at the next free position and at others, at the end
        // and at the front, optional and required
        let Some(members) = schema.get("properties").and_then(JsonValue::as_object) else {
            continue;
        };
        let next = members
            .values()
            .filter_map(|member| member["position"].as_u64())
            .max()
            .map_or(0, |highest| highest + 1);
        for (position, at_what) in [(next, "the next"), (next + 2, "a later"), (0, "the first")] {
            for (in_front, where_listed) in [(false, "the end"), (true, "the front")] {
                for (required, how) in [
                    (None, "optional"),
                    (Some(false), "required"),
                    (Some(true), "required since the update"),
                ] {
                    let path = path.clone();
                    changes.push(change(
                        format!(
                            "add a member at {at_what} position, listed at {where_listed}, \
                             {how}, to {place}"
                        ),
                        move |json| {
                            let schema = at(json, &path);
                            let mut member =
                                json!({ "type": "string", "maxLength": 5, "position": position });
                            if required == Some(true) {
                                member["requiredSince"] = json!(new_version);
                            }
                            if required.is_some() {
                                match &mut schema["required"] {
                                    JsonValue::Array(names) => names.push(json!("zzAdded")),
                                    slot => *slot = json!(["zzAdded"]),
                                }
                            }
                            if let JsonValue::Object(members) = &mut schema["properties"] {
                                if in_front {
                                    members.shift_insert(0, "zzAdded".to_string(), member);
                                } else {
                                    members.insert("zzAdded".to_string(), member);
                                }
                            }
                        },
                    ));
                }
            }
        }
        // An object, with members of its own, added at the next free position
        let path = path.clone();
        changes.push(change(format!("add an object to {place}"), move |json| {
            at(json, &path)["properties"]["zzObject"] = json!({
                "type": "object",
                "properties": {
                    "one": { "type": "string", "maxLength": 5, "position": 0 },
                    "two": { "type": "boolean", "position": 1 },
                },
                "required": ["one"],
                "additionalProperties": false,
                "position": next,
            });
        }));
    }

    // A document type added, and the whole `$defs` added and removed
    changes.push(change("add a document type".to_string(), |json| {
        json["types"]["zzType"] = json!({
            "type": "object",
            "properties": { "text": { "type": "string", "maxLength": 5, "position": 0 } },
            "additionalProperties": false,
        });
    }));
    changes.push(change(
        "add a document type with a required property".to_string(),
        move |json| {
            json["types"]["zzType"] = json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "maxLength": 5, "position": 0 },
                    "since": {
                        "type": "string",
                        "maxLength": 5,
                        "position": 1,
                        "requiredSince": new_version,
                    },
                },
                "required": ["text", "since"],
                "additionalProperties": false,
            });
        },
    ));
    changes.extend(targeted_changes(base, new_version));
    if base["defs"].is_null() {
        changes.push(change("add `$defs`".to_string(), |json| {
            json["defs"] = json!({ "label": { "type": "string", "maxLength": 10 } });
        }));
    } else {
        changes.push(change("remove `$defs`".to_string(), |json| {
            json["defs"] = JsonValue::Null;
        }));
        changes.push(change("add a definition".to_string(), |json| {
            json["defs"]["zzDefinition"] = json!({ "type": "boolean" });
        }));
    }
    changes
}

/// Changes written for the rules the changes above do not reach: a `required` list that names
/// what no document can hold, in an object or a document type the contract gains or has.
fn targeted_changes(base: &JsonValue, new_version: u32) -> Vec<Change> {
    let mut changes = Vec::new();
    for (name, schema) in base["types"].as_object().into_iter().flatten() {
        let path = vec![json!("types"), json!(name)];
        let place = shown(&path);
        let members = |schema: &JsonValue| -> Vec<(String, JsonValue)> {
            schema["properties"]
                .as_object()
                .map(|members| {
                    members
                        .iter()
                        .map(|(name, member)| (name.clone(), member.clone()))
                        .collect()
                })
                .unwrap_or_default()
        };
        let next = members(schema)
            .iter()
            .filter_map(|(_, member)| member["position"].as_u64())
            .max()
            .map_or(0, |highest| highest + 1);

        // A list of the type, or of an object it holds inline, naming a member of an object
        // below it with a dot, and a member it holds that documents may leave out
        let mut lists: Vec<(Path, String)> = Vec::new();
        for (member_name, member) in members(schema) {
            if member["type"] != json!("object") {
                continue;
            }
            for (inner_name, inner) in members(&member) {
                lists.push((path.clone(), format!("{member_name}.{inner_name}")));
                let mut member_path = path.clone();
                member_path.extend([json!("properties"), json!(member_name)]);
                lists.push((member_path.clone(), inner_name.clone()));
                if inner["type"] == json!("object") {
                    for (innermost_name, _) in members(&inner) {
                        lists.push((
                            member_path.clone(),
                            format!("{inner_name}.{innermost_name}"),
                        ));
                    }
                }
            }
        }
        for (list_path, entry) in lists {
            let list_place = shown(&list_path);
            changes.push(change(
                format!("require {entry} in {list_place}"),
                move |json| match &mut at(json, &list_path)["required"] {
                    JsonValue::Array(names) => names.push(json!(entry)),
                    slot => *slot = json!([entry]),
                },
            ));
        }

        // Objects the type gains, whose lists no document can meet, and one that can
        let gained = [
            (
                "requiring a dotted name",
                json!({
                    "type": "object",
                    "properties": {
                        "one": {
                            "type": "object",
                            "properties": { "x": { "type": "boolean", "position": 0 } },
                            "additionalProperties": false,
                            "position": 0,
                        },
                    },
                    "required": ["one.x"],
                    "additionalProperties": false,
                }),
            ),
            (
                "requiring a member it does not hold",
                json!({
                    "type": "object",
                    "properties": { "one": { "type": "boolean", "position": 0 } },
                    "required": ["missing"],
                    "additionalProperties": false,
                }),
            ),
            (
                "requiring more members than it may hold",
                json!({
                    "type": "object",
                    "properties": {
                        "one": { "type": "boolean", "position": 0 },
                        "two": { "type": "boolean", "position": 1 },
                    },
                    "required": ["one", "two"],
                    "maxProperties": 1,
                    "additionalProperties": false,
                }),
            ),
            (
                "taking its members from a definition and closing them",
                json!({
                    "$ref": "#/$defs/zzShared",
                    "properties": {
                        "zip": { "type": "string", "maxLength": 10, "position": 1 },
                    },
                    "additionalProperties": false,
                }),
            ),
            (
                "taking its members from a definition, with an entry requiring a dotted name",
                json!({
                    "$ref": "#/$defs/zzShared",
                    "properties": {
                        "extra": { "type": "object", "required": ["a.b"] },
                    },
                }),
            ),
            (
                "taking its members from a definition, with an entry requiring too many",
                json!({
                    "$ref": "#/$defs/zzShared",
                    "properties": {
                        "extra": { "type": "object", "required": ["a", "b"], "maxProperties": 1 },
                    },
                }),
            ),
            (
                "taking its members from a definition, requiring one of them",
                json!({ "$ref": "#/$defs/zzShared", "required": ["city"] }),
            ),
            (
                "taking its members from a definition, requiring one it does not hold",
                json!({ "$ref": "#/$defs/zzShared", "required": ["missing"] }),
            ),
        ];
        for (what, mut object) in gained {
            object["position"] = json!(next);
            let path = path.clone();
            changes.push(change(
                format!("add an object {what} to {place}"),
                move |json| {
                    at(json, &path)["properties"]["zzObject"] = object.clone();
                    if object.get("$ref").is_some() {
                        let shared = json!({
                            "type": "object",
                            "properties": {
                                "city": { "type": "string", "maxLength": 20, "position": 0 },
                                "zip": { "type": "string", "maxLength": 10, "position": 1 },
                            },
                            "required": ["city"],
                            "additionalProperties": false,
                        });
                        match &mut json["defs"] {
                            JsonValue::Object(defs) => {
                                defs.insert("zzShared".to_string(), shared);
                            }
                            defs => *defs = json!({ "zzShared": shared }),
                        }
                    }
                },
            ));
        }

        // The type's own list grown past what a document may hold
        let required_count = schema["required"].as_array().map_or(0, Vec::len);
        let path_of_type = path.clone();
        changes.push(change(
            format!("require one more property than {place} may hold"),
            move |json| {
                let schema = at(json, &path_of_type);
                schema["maxProperties"] = json!(required_count);
                schema["properties"]["zzAdded"] = json!({
                    "type": "string",
                    "maxLength": 5,
                    "position": next,
                    "requiredSince": new_version,
                });
                match &mut schema["required"] {
                    JsonValue::Array(names) => names.push(json!("zzAdded")),
                    slot => *slot = json!(["zzAdded"]),
                }
            },
        ));
    }

    // Entries written beside a `$ref` the contract keeps
    let mut found = Vec::new();
    paths(base, &mut Vec::new(), &mut found);
    let mut scratch = base.clone();
    for path in found {
        let value = at(&mut scratch, &path).clone();
        if value.get("$ref").is_none() || !value.is_object() {
            continue;
        }
        let place = shown(&path);
        for (what, entries) in [
            (
                "an entry requiring a dotted name",
                json!({ "extra": { "type": "object", "required": ["a.b"] } }),
            ),
            (
                "an entry requiring too many members",
                json!({ "extra": { "type": "object", "required": ["a", "b"], "maxProperties": 1 } }),
            ),
            (
                "an entry no rule refuses",
                json!({ "extra": { "type": "object", "required": ["a"] } }),
            ),
        ] {
            let path = path.clone();
            changes.push(change(
                format!("write {what} beside the $ref of {place}"),
                move |json| {
                    at(json, &path)["properties"] = entries.clone();
                },
            ));
        }
    }

    // Document types the contract gains whose own list no document can meet
    for (what, required, max_properties) in [
        ("a dotted name", json!(["text", "text.x"]), None),
        (
            "a property it does not have",
            json!(["text", "missing"]),
            None,
        ),
        (
            "more properties than a document may hold",
            json!(["text", "since"]),
            Some(1),
        ),
    ] {
        changes.push(change(
            format!("add a document type requiring {what}"),
            move |json| {
                let mut schema = json!({
                    "type": "object",
                    "properties": {
                        "text": { "type": "string", "maxLength": 5, "position": 0 },
                        "since": { "type": "string", "maxLength": 5, "position": 1 },
                    },
                    "required": required.clone(),
                    "additionalProperties": false,
                });
                if let Some(max_properties) = max_properties {
                    schema["maxProperties"] = json!(max_properties);
                }
                json["types"]["zzType"] = schema;
            },
        ));
    }
    changes
}

// ---- the pairs ----

/// How many pairs the changes of a contract gave.
#[derive(Debug, Default, Clone, Copy)]
struct Generated {
    /// Changes tried.
    changes: usize,
    /// Changes that are no definitions, or the definitions they started from.
    not_definitions: usize,
    /// Pairs whose update does not register, or whose stored contract does not build.
    not_built: usize,
}

/// A contract to pair with itself and with its changes.
struct Base {
    label: String,
    format: DataContractInSerializationFormatV3,
    /// The contract as Drive holds it.
    stored: Arc<Built>,
    /// The contract as the next version of itself, registered: `None` when today's rules
    /// refuse it.
    updated: Option<Arc<Built>>,
}

impl Base {
    fn of(label: String, format: DataContractInSerializationFormatV3) -> Option<Self> {
        let stored = Arc::new(built(&format, false)?);
        let updated = built(&next_version(&format), true).map(Arc::new);
        Some(Base {
            label,
            format,
            stored,
            updated,
        })
    }

    /// The contract against itself.
    fn unchanged(&self) -> Option<Pair> {
        Some(Pair {
            label: format!("{}: unchanged", self.label),
            old: self.stored.clone(),
            new: self.updated.clone()?,
        })
    }

    /// The pairs `changes` gives, each change as the update of the contract, and the contract
    /// as the update of each change.
    fn changed(&self, changes: &[&Change], generated: &mut Generated) -> Vec<Pair> {
        let json = definitions_json(&self.format);
        let mut pairs = Vec::new();
        for (what, apply) in changes {
            generated.changes += 1;
            let mut changed = json.clone();
            apply(&mut changed);
            let label = format!("{}: {what}", self.label);
            let undone = format!("{}: undo {what}", self.label);
            // Asked for by the label of either pair the change gives
            let explained = std::env::var("TYPED_UPDATE_EXPLAIN")
                .is_ok_and(|explained| label.contains(&explained) || undone.contains(&explained));
            let format = match with_definitions_of(&self.format, &changed) {
                Ok(format) if format != self.format => format,
                read => {
                    if explained {
                        println!(
                            "EXPLAIN {label}\n  not paired: {}",
                            match read {
                                Ok(_) => "it leaves the definitions as they were".to_string(),
                                Err(error) => error,
                            }
                        );
                    }
                    generated.not_definitions += 1;
                    continue;
                }
            };
            // The change as the update of the contract, and as the stored contract the
            // contract is the update of: a pair either of whose contracts does not build is
            // not judged, and the explanation says why it does not
            let new = try_built(&next_version(&format), true).map(Arc::new);
            let old = try_built(&format, false).map(Arc::new);
            if explained {
                let judged = |old: &Arc<Built>, new: &Arc<Built>| {
                    Pair {
                        label: String::new(),
                        old: old.clone(),
                        new: new.clone(),
                    }
                    .oracle()
                    .0
                };
                println!(
                    "EXPLAIN {label}\n  as the update: {:?}\n  as the stored contract: {:?}",
                    new.as_ref()
                        .map(|new| judged(&self.stored, new))
                        .map_err(|error| format!("it does not register: {error}")),
                    match (&old, &self.updated) {
                        (Ok(old), Some(new)) => Ok(judged(old, new)),
                        (Err(error), _) => Err(format!("it does not build: {error}")),
                        (Ok(_), None) => Err(format!(
                            "the contract does not register as an update: {:?}",
                            try_built(&next_version(&self.format), true)
                                .err()
                                .map(|error| error.to_string())
                        )),
                    },
                );
            }
            match new {
                Ok(new) => pairs.push(Pair {
                    label,
                    old: self.stored.clone(),
                    new,
                }),
                Err(_) => generated.not_built += 1,
            }
            match (old, &self.updated) {
                (Ok(old), Some(new)) => pairs.push(Pair {
                    label: undone,
                    old,
                    new: new.clone(),
                }),
                _ => generated.not_built += 1,
            }
        }
        pairs
    }
}

/// `format` as the next version of its contract, with a config an update may carry: a contract
/// registered with a version 0 config is updated with the same settings in a version 1 config,
/// the least an update is admitted with.
fn next_version(
    format: &DataContractInSerializationFormatV3,
) -> DataContractInSerializationFormatV3 {
    let config = match &format.config {
        DataContractConfig::V0(config) => DataContractConfig::V1(DataContractConfigV1 {
            can_be_deleted: config.can_be_deleted,
            readonly: config.readonly,
            keeps_history: config.keeps_history,
            documents_keep_history_contract_default: config.documents_keep_history_contract_default,
            documents_mutable_contract_default: config.documents_mutable_contract_default,
            documents_can_be_deleted_contract_default: config
                .documents_can_be_deleted_contract_default,
            requires_identity_encryption_bounded_key: config
                .requires_identity_encryption_bounded_key,
            requires_identity_decryption_bounded_key: config
                .requires_identity_decryption_bounded_key,
            sized_integer_types: false,
        }),
        config => config.clone(),
    };
    DataContractInSerializationFormatV3 {
        version: format.version + 1,
        config,
        ..format.clone()
    }
}

/// Every pair, judged by both checks, with what generating them counted and every difference
/// between the two verdicts.
struct Judgement {
    judged: Vec<Judged>,
    asked: BTreeMap<Rule, Asked>,
    differences: Vec<String>,
    /// The pairs a comparison of what the contracts are written as refused, and how many of
    /// them the typed check refused with the very same errors.
    compared: usize,
    compared_alike: usize,
    /// The pairs the wired check judged with no schema written back: every one, or a
    /// difference says which did not.
    unwritten: usize,
    /// The pairs of two versions of one contract.
    versions: usize,
    contracts: usize,
    unchanged: usize,
    written: Generated,
    corpus: Generated,
}

/// How many changes of each corpus contract are tried, drawn at random.
const CORPUS_CHANGES: usize = 12;

fn judge(pairs: Vec<Pair>, judgement: &mut Judgement) {
    for pair in pairs {
        let (oracle, oracle_kinds) = pair.oracle();
        harness::take_asked();
        let written_back = write_backs();
        let (typed, typed_kinds) = pair.typed();
        let written_back = write_backs() - written_back;
        let asked = harness::take_asked();
        let refused_by = asked
            .iter()
            .filter(|(_, asked)| asked.refused > 0)
            .map(|(rule, _)| *rule)
            .collect();
        for (rule, asked) in asked {
            let total = judgement.asked.entry(rule).or_default();
            total.held += asked.held;
            total.refused += asked.refused;
        }
        if let Some(difference) = difference(&oracle, &oracle_kinds, &typed, &typed_kinds) {
            judgement
                .differences
                .push(format!("{}\n    {difference}", pair.label));
        }
        if matches!(oracle_kinds.first(), Some(kind) if *kind != Kind::Other) {
            judgement.compared += 1;
            judgement.compared_alike += usize::from(oracle == typed);
        }
        // The wired check reads no schema: judging the pair wrote none back, and neither
        // contract holds one written back
        if written_back == 0
            && !pair.old.contract.has_written_back_schema()
            && !pair.new.contract.has_written_back_schema()
        {
            judgement.unwritten += 1;
        } else {
            judgement.differences.push(format!(
                "{}\n    the wired check wrote {written_back} schemas back",
                pair.label
            ));
        }
        judgement.judged.push(Judged {
            pair,
            oracle,
            oracle_kinds,
            typed,
            typed_kinds,
            refused_by,
        });
    }
}

fn judgement() -> Judgement {
    let mut judgement = Judgement {
        judged: Vec::new(),
        asked: BTreeMap::new(),
        differences: Vec::new(),
        compared: 0,
        compared_alike: 0,
        unwritten: 0,
        versions: 0,
        contracts: 0,
        unchanged: 0,
        written: Generated::default(),
        corpus: Generated::default(),
    };

    // The contracts written here, with every change of them
    for contract in written_contracts() {
        let format = written_format(&contract);
        let base =
            Base::of(format!("written {}", contract.name), format.clone()).unwrap_or_else(|| {
                panic!(
                    "the written contract {} does not build: {:?}",
                    contract.name,
                    try_built(&format, false).err()
                )
            });
        let unchanged = base.unchanged().unwrap_or_else(|| {
            panic!(
                "the written contract {} does not register: {:?}",
                contract.name,
                try_built(&next_version(&base.format), true).err()
            )
        });
        judgement.contracts += 1;
        judgement.unchanged += 1;
        let changes = changes(&definitions_json(&base.format), base.format.version + 1);
        let mut generated = judgement.written;
        let mut pairs = base.changed(&changes.iter().collect::<Vec<_>>(), &mut generated);
        judgement.written = generated;
        pairs.push(unchanged);
        judge(pairs, &mut judgement);
    }

    // Every system and corpus contract against itself, and some changes of each
    let mut rng = StdRng::seed_from_u64(16);
    let mut by_id: BTreeMap<Identifier, Vec<(String, DataContractInSerializationFormatV3)>> =
        BTreeMap::new();
    for (label, contract) in system_contracts().into_iter().chain(corpus_contracts()) {
        judgement.contracts += 1;
        let Some(base) = written(&contract).and_then(|format| Base::of(label.clone(), format))
        else {
            panic!("{label} does not build from its definitions");
        };
        by_id
            .entry(contract.id())
            .or_default()
            .push((label.clone(), base.format.clone()));
        let mut pairs = Vec::new();
        if let Some(unchanged) = base.unchanged() {
            judgement.unchanged += 1;
            pairs.push(unchanged);
        }
        // The contract against itself with the config it was registered with, which an
        // update of a contract registered with a version 0 config is refused for
        let same_config = DataContractInSerializationFormatV3 {
            version: base.format.version + 1,
            ..base.format.clone()
        };
        if let Some(new) = built(&same_config, true) {
            pairs.push(Pair {
                label: format!("{label}: unchanged, its config too"),
                old: base.stored.clone(),
                new: Arc::new(new),
            });
        }
        let changes = changes(&definitions_json(&base.format), base.format.version + 1);
        let drawn: Vec<&Change> = (0..CORPUS_CHANGES.min(changes.len()))
            .map(|_| &changes[rng.gen_range(0..changes.len())])
            .collect();
        let mut generated = judgement.corpus;
        pairs.extend(base.changed(&drawn, &mut generated));
        judgement.corpus = generated;
        judge(pairs, &mut judgement);
    }

    // A contract the corpus and the system contracts hold in several versions (a system
    // contract as each network holds it and as this build writes it): each as the update of
    // the one before it, and of the one after it
    for (_, mut versions) in by_id {
        versions.sort_by_key(|(_, format)| format.version);
        for index in 1..versions.len() {
            for (old, new) in [(index - 1, index), (index, index - 1)] {
                let ((old_label, old), (new_label, new)) = (&versions[old], &versions[new]);
                if (&old.document_definitions, &old.definitions)
                    == (&new.document_definitions, &new.definitions)
                {
                    continue;
                }
                let update = next_version(&DataContractInSerializationFormatV3 {
                    document_definitions: new.document_definitions.clone(),
                    definitions: new.definitions.clone(),
                    ..old.clone()
                });
                if let (Some(old), Some(new)) = (built(old, false), built(&update, true)) {
                    judgement.versions += 1;
                    judge(
                        vec![Pair {
                            label: format!("{old_label} updated to {new_label}"),
                            old: Arc::new(old),
                            new: Arc::new(new),
                        }],
                        &mut judgement,
                    );
                }
            }
        }
    }
    judgement
}

/// The oracle's verdicts by what refused, for the counts a failure prints.
fn tally(judged: &[Judged]) -> BTreeMap<String, usize> {
    let mut tally = BTreeMap::new();
    for judged in judged {
        let what = match (&judged.oracle, judged.oracle_kinds.first()) {
            (Verdict::Accepted, _) => "accepted".to_string(),
            (Verdict::Failed(_), _) => "failed".to_string(),
            (Verdict::Refused(errors), Some(Kind::Other)) => format!(
                "refused: {}",
                errors[0]
                    .split(['(', ' ', '{'])
                    .take(3)
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            (Verdict::Refused(_), kind) => format!("refused: {kind:?}"),
        };
        *tally.entry(what).or_default() += 1;
    }
    tally
}

/// The sources of the typed rules, by the end of their path, to name a rule by what is written
/// where it is.
const RULE_SOURCES: [(&str, &str); 4] = [
    (
        "validate_update/definitions/schema_compatibility.rs",
        include_str!(
            "../../../document_type/methods/validate_update/definitions/schema_compatibility.rs"
        ),
    ),
    (
        "nested_members/definitions.rs",
        include_str!(
            "../../../document_type/methods/validate_update/v2/nested_members/definitions.rs"
        ),
    ),
    (
        "member_position_order/definitions.rs",
        include_str!("../../../document_type/schema/member_position_order/definitions.rs"),
    ),
    (
        "methods/validate_update/definitions/mod.rs",
        include_str!("mod.rs"),
    ),
];

/// The name of `rule`. A rule of the comparison of what two contracts declare is named by the
/// keyword it judges, which the rule is given, and its case: `document type `ttl`: replace`.
/// Any other is named by the name it is written with (`refuses_as`), or, for the report only,
/// by its file and what its line says.
fn rule_name(rule: &Rule) -> String {
    let (file, line, _, case, keyword) = *rule;
    let Some((end, source)) = RULE_SOURCES
        .iter()
        .find(|(end, _)| file.replace('\\', "/").ends_with(end))
    else {
        return format!("{file}:{line} {case}");
    };
    let lines: Vec<&str> = source.lines().collect();
    let index = line as usize - 1;
    if !end.ends_with("schema_compatibility.rs") {
        let file = end.rsplit('/').nth(1).unwrap_or(end);
        // The name the rule is written with (`refuses_as`), which a reworded line keeps; a
        // rule written without one is named by its line, for the report only
        if !case.is_empty() {
            return format!("{file}: {case}");
        }
        return format!(
            "{file}: {}",
            lines.get(index).copied().unwrap_or_default().trim()
        );
    }
    // Whether the rule is one of a document type's own keywords or of a property's: where it
    // is written, in the function that walks the one or the other
    let starts = |what: &str| lines.iter().position(|line| line.contains(what));
    let scope = match (starts("fn property("), starts("fn document_type(")) {
        (_, Some(document_type)) if index > document_type => "document type",
        (Some(property), _) if index > property => "property",
        _ => "contract",
    };
    format!("{scope} `{keyword}`: {case}")
}

/// What judging every pair gave.
struct Outcome {
    differences: Vec<String>,
    report: String,
    pairs: usize,
    accepted: usize,
    refused: usize,
    failed: usize,
    rules: usize,
    /// The rules no pair needs: left out alone, each leaves every verdict as it was.
    unheld: BTreeSet<String>,
    /// The rules never asked without refusing.
    never_held: BTreeSet<String>,
    /// The runs with a rule left out in which the typed check failed, where with every rule
    /// in place it gave a verdict: the rule and the pair.
    failed_without: Vec<String>,
}

fn outcome() -> &'static Outcome {
    static OUTCOME: OnceLock<Outcome> = OnceLock::new();
    OUTCOME.get_or_init(|| {
        let judgement = judgement();
        let mut report = Vec::new();
        report.push(format!(
            "{} contracts, {} against themselves; written: {:?}; corpus: {:?}",
            judgement.contracts, judgement.unchanged, judgement.written, judgement.corpus
        ));
        report.push(format!(
            "{} pairs: {:#?}",
            judgement.judged.len(),
            tally(&judgement.judged)
        ));
        report.push(format!(
            "{} pairs of two versions of one contract; {} pairs judged with no schema written back; \
             of {} pairs a comparison refused, {} with the same errors",
            judgement.versions, judgement.unwritten, judgement.compared, judgement.compared_alike
        ));

        // Each rule left out alone must change the verdict of a pair it refused. Only a pair
        // the two checks judge alike with every rule in place can show it, and it shows it
        // when the typed check without the rule says something else than with it, compared as
        // the two checks are: a pair the typed check refuses and the oracle accepts would
        // differ from the oracle whichever rule is left out
        let mut unheld = BTreeSet::new();
        let mut never_held = BTreeSet::new();
        let mut failed_without = Vec::new();
        let mut listed = Vec::new();
        for (rule, asked) in &judgement.asked {
            let name = rule_name(rule);
            if asked.held == 0 {
                never_held.insert(name.clone());
            }
            let noticed = judgement
                .judged
                .iter()
                .filter(|judged| judged.refused_by.contains(rule) && judged.is_judged_alike())
                .find(|judged| {
                    let (without, without_kinds) = harness::without(*rule, || judged.pair.typed());
                    // A check that fails without the rule gave no other verdict: it is
                    // reported, and does not show the rule to be needed
                    if let (Verdict::Failed(error), false) =
                        (&without, matches!(judged.typed, Verdict::Failed(_)))
                    {
                        failed_without.push(format!("{name}, {}: {error}", judged.pair.label));
                        return false;
                    }
                    difference(
                        &judged.typed,
                        &judged.typed_kinds,
                        &without,
                        &without_kinds,
                    )
                    .is_some()
                });
            listed.push(format!(
                "{name} (held {}, refused {}){}",
                asked.held,
                asked.refused,
                match noticed {
                    Some(judged) => format!(" needed by: {}", judged.pair.label),
                    None => " NEEDED BY NO PAIR".to_string(),
                }
            ));
            if noticed.is_none() {
                unheld.insert(name);
            }
        }
        harness::take_asked();
        report.push(format!(
            "{} rules, {} no pair needs:\n{}",
            judgement.asked.len(),
            unheld.len(),
            listed.join("\n")
        ));
        let count = |wanted: fn(&Verdict) -> bool| {
            judgement
                .judged
                .iter()
                .filter(|judged| wanted(&judged.oracle))
                .count()
        };
        Outcome {
            pairs: judgement.judged.len(),
            accepted: count(|verdict| matches!(verdict, Verdict::Accepted)),
            refused: count(|verdict| matches!(verdict, Verdict::Refused(_))),
            failed: count(|verdict| matches!(verdict, Verdict::Failed(_))),
            rules: judgement.asked.len(),
            differences: judgement.differences,
            report: report.join("\n"),
            unheld,
            never_held,
            failed_without,
        }
    })
}

#[test]
fn should_judge_every_generated_update_as_generation_2_does() {
    let outcome = outcome();
    println!("{}", outcome.report);
    assert!(
        outcome.differences.is_empty(),
        "{} differences:\n{}",
        outcome.differences.len(),
        outcome
            .differences
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    // Every contract is paired, and the pairs are refused and accepted in numbers
    assert_eq!(
        outcome.pairs,
        outcome.accepted + outcome.refused + outcome.failed
    );
    assert!(outcome.accepted > 5000, "{} accepted", outcome.accepted);
    assert!(outcome.refused > 10000, "{} refused", outcome.refused);
    assert_eq!(outcome.failed, 0);
}

/// The rules no pair needs, each with why none can: left out alone, such a rule changes no
/// verdict, because another rule refuses whatever it refuses.
fn rules_no_pair_needs() -> BTreeMap<String, &'static str> {
    // A value that an earlier step compares as the parsed document type holds it
    const PARSED: &str = "a change of it changes the parsed document type, which an earlier step \
                          compares and refuses";
    let mut rules = BTreeMap::new();
    // Changed, each of these changes the parsed type
    for keyword in [
        "documentsMutable",
        "canBeDeleted",
        "documentsKeepHistory",
        "transferable",
        "tradeMode",
        "creationRestrictionMode",
        "signatureSecurityLevelRequirement",
        "rangeCountable",
        "documentsSummable",
        "rangeSummable",
        "documentsAverageable",
        "keepsTransferHistory",
        "keepsPurchaseHistory",
        "keepsPricingHistory",
        "canBeErased",
        "indexOnly",
    ] {
        rules.insert(format!("document type `{keyword}`: replace"), PARSED);
    }
    // Added, removed or changed, each of these changes the parsed type: none has a value the
    // parse reads as the keyword left out
    for keyword in [
        "requiresIdentityEncryptionBoundedKey",
        "requiresIdentityDecryptionBoundedKey",
        "ttl",
        "private",
    ] {
        for case in ["add", "remove", "replace"] {
            rules.insert(format!("document type `{keyword}`: {case}"), PARSED);
        }
    }
    for keyword in ["retractedWhen", "actionFees"] {
        for case in ["add", "remove"] {
            rules.insert(format!("document type `{keyword}`: {case}"), PARSED);
        }
    }
    // The parsed type holds the names as a set, as this rule compares them
    for case in [
        "add",
        "remove",
        "add an entry",
        "remove an entry",
        "replace an entry",
    ] {
        rules.insert(format!("document type `entryPayload`: {case}"), PARSED);
    }
    for case in ["add", "remove", "replace"] {
        rules.insert(
            format!("document type `permissions`: {case}"),
            "no protocol version these changes are judged at builds a document type declaring \
             `permissions`",
        );
    }
    rules.insert(
        "property `byteArray`: replace".to_string(),
        "the keyword takes one value, `true`",
    );
    rules.insert(
        "property `$id`: replace".to_string(),
        "no `$id` registers (it must start with `#` and be a plain name, which has no `#`), so \
         no update holds one",
    );
    rules.insert(
        "property `items`: add".to_string(),
        "an array without `items` is a byte array, which takes none, so `items` is added only \
         where `byteArray` is removed, which is refused too",
    );
    rules.insert(
        "nested_members: an optional member named in a nested `required` list".to_string(),
        "the next step, which compares the requiredness of the parsed members, refuses the \
         same change with the same words",
    );
    rules.insert(
        "member_position_order: a kept `$ref` that named no definition of the stored contract"
            .to_string(),
        "it judges a `$ref` the stored contract holds that names no definition of it, and a \
         stored contract with such a `$ref` does not build",
    );
    rules
}

/// Every typed rule, left out alone, changes the verdict of a pair against generation 2,
/// except those listed with the reason none can; and every rule is seen to hold as well as to
/// refuse.
#[test]
fn should_have_a_pair_each_typed_rule_alone_refuses() {
    let outcome = outcome();
    // Without a rule the check still gives a verdict: a run that fails shows no rule needed
    assert!(
        outcome.failed_without.is_empty(),
        "the typed check failed with a rule left out:\n{}",
        outcome.failed_without.join("\n")
    );
    let expected: BTreeSet<String> = rules_no_pair_needs().into_keys().collect();
    assert!(
        outcome.unheld == expected,
        "of {} rules, no pair needs these and no reason is given:\n{}\nand a pair needs these, \
         listed as needed by none:\n{}",
        outcome.rules,
        outcome
            .unheld
            .difference(&expected)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
        expected
            .difference(&outcome.unheld)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n"),
    );
    assert!(
        outcome.never_held.is_empty(),
        "never seen to hold:\n{}",
        outcome
            .never_held
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The values the changes add are given for every keyword the grammar has, so a keyword added
/// to the grammar is one the changes do not know until it is given values here.
#[test]
fn should_add_every_keyword_of_the_grammar() {
    let listed = |values: Vec<(&'static str, Vec<JsonValue>)>| -> BTreeSet<String> {
        values
            .into_iter()
            .map(|(keyword, _)| keyword.to_string())
            .collect()
    };
    assert_eq!(
        listed(property_keyword_values(2)),
        keywords_of::<Property>()
    );
    assert_eq!(
        listed(document_type_keyword_values()),
        keywords_of::<DocumentTypeDefinitionV0>()
    );
}

/// The verdicts of generation 2 and of the typed check on the update of a contract of the
/// document types `old`, with the `$defs` `old_defs`, to `new` and `new_defs`: `None` when the
/// stored contract does not build or the update does not register.
fn verdicts_on(
    old: JsonValue,
    old_defs: Option<JsonValue>,
    new: JsonValue,
    new_defs: Option<JsonValue>,
) -> Option<(Verdict, Verdict)> {
    let format = |types: JsonValue, defs: Option<JsonValue>| {
        written_format(&WrittenContract {
            name: "case",
            config: Config::Plain,
            types,
            defs,
        })
    };
    let pair = Pair {
        label: String::new(),
        old: Arc::new(built(&format(old, old_defs), false)?),
        new: Arc::new(built(&next_version(&format(new, new_defs)), true)?),
    };
    Some((pair.oracle().0, pair.typed().0))
}

/// Whether both checks accept the update of the document type `old` to `new`: they must
/// agree, the stored contract must build and the update must register.
fn accepted(old: &JsonValue, new: &JsonValue) -> bool {
    let (oracle, typed) = verdicts_on(json!({ "note": old }), None, json!({ "note": new }), None)
        .unwrap_or_else(|| panic!("expected {old} to build and {new} to register"));
    assert_eq!(
        matches!(oracle, Verdict::Accepted),
        matches!(typed, Verdict::Accepted),
        "{old} to {new}\ngeneration 2: {oracle:?}\ntyped: {typed:?}"
    );
    assert!(!matches!(oracle, Verdict::Failed(_)), "{oracle:?}");
    matches!(typed, Verdict::Accepted)
}

/// A document type of the one property `schema`.
fn of_property(schema: JsonValue) -> JsonValue {
    let mut schema = schema;
    schema["position"] = json!(0);
    json!({
        "type": "object",
        "properties": { "value": schema },
        "additionalProperties": false,
    })
}

/// A list is compared entry by entry at the same place, as the comparison of the schemas
/// compares it, so what an update may do to an `enum` depends on where it puts a member.
#[test]
fn should_compare_a_list_entry_by_entry_at_the_same_place() {
    let choice = |members: JsonValue| {
        of_property(json!({ "type": "string", "enum": members, "maxLength": 1 }))
    };
    let old = choice(json!(["a", "b"]));
    for (members, admitted, why) in [
        (json!(["a", "b", "c"]), true, "a member is added at the end"),
        (
            json!(["c", "a", "b"]),
            false,
            "a member at the front replaces every member behind it, the first by one the list \
             did not hold",
        ),
        (
            json!(["a", "c", "b"]),
            false,
            "a member in the middle replaces the one at its place",
        ),
        (
            json!(["b", "a"]),
            true,
            "each member is replaced by one the list held",
        ),
        (
            json!(["b", "a", "c"]),
            true,
            "reordered, then one added at the end",
        ),
        (json!(["a"]), false, "a member is removed"),
    ] {
        assert_eq!(
            accepted(&old, &choice(members.clone())),
            admitted,
            "{members}: {why}"
        );
    }
}

/// A bound is the same when it is written the same: an integer is not the float it equals, so
/// writing one as the other is a change, and one that admits no more. A zero is a zero
/// whatever its sign.
#[test]
fn should_refuse_a_bound_written_as_another_kind_of_number() {
    let bounded = |minimum: JsonValue, maximum: JsonValue| {
        of_property(json!({ "type": "number", "minimum": minimum, "maximum": maximum }))
    };
    let old = bounded(json!(0.0), json!(10));
    for (minimum, maximum, admitted, why) in [
        (json!(0.0), json!(11), true, "the maximum is raised"),
        (json!(0.0), json!(9), false, "the maximum is lowered"),
        (
            json!(0.0),
            json!(10.0),
            false,
            "the maximum is written as a float: changed, and no higher",
        ),
        (
            json!(-0.0),
            json!(10),
            true,
            "a zero of the other sign is the same bound",
        ),
        (
            json!(0),
            json!(10),
            false,
            "the minimum is written as an integer: changed, and no lower",
        ),
        (json!(-1), json!(10), true, "the minimum is lowered"),
    ] {
        assert_eq!(
            accepted(&old, &bounded(minimum.clone(), maximum.clone())),
            admitted,
            "minimum {minimum}, maximum {maximum}: {why}"
        );
    }
}

/// A map of names is the same whatever order it is written in, which a definition keeps: the
/// rules of a document type may be written in another order, and none changed.
#[test]
fn should_read_a_map_of_names_whatever_its_order() {
    let ruled = |rules: JsonValue| {
        json!({
            "type": "object",
            "propertyConstraints": rules,
            "properties": {
                "price": { "type": "u16", "minimum": 0, "maximum": 1000, "position": 0 },
                "text": { "type": "string", "maxLength": 50, "position": 1 },
            },
            "additionalProperties": false,
        })
    };
    let (cheap, worded) = (
        json!({ "lessThanOrEqual": ["price", 100] }),
        json!({ "present": "text" }),
    );
    let old = ruled(json!({ "cheap": cheap, "worded": worded }));
    assert!(accepted(
        &old,
        &ruled(json!({ "worded": worded, "cheap": cheap }))
    ));
    assert!(!accepted(
        &old,
        &ruled(json!({ "cheap": { "lessThanOrEqual": ["price", 101] }, "worded": worded }))
    ));
    assert!(!accepted(&old, &ruled(json!({ "cheap": cheap }))));
}

/// The comparison of what the contracts are written as leaves out the `required` list of an
/// object written inline, which the rules on the parsed types judge, but not the list written
/// beside a `$ref`, of an object that takes its members from a definition. So an empty list
/// added or removed beside a `$ref` is a change the comparison refuses, where the same change
/// to an object written inline is admitted. Any other change of a list beside a `$ref` is
/// refused before the comparison, by the rule that such a list can not change, and a list
/// written in another order is admitted by both.
#[test]
fn should_compare_the_required_list_written_beside_a_ref() {
    let thing = json!({
        "thing": {
            "type": "object",
            "properties": {
                "a": { "type": "string", "maxLength": 4, "position": 0 },
                "b": { "type": "string", "maxLength": 4, "position": 1 }
            },
            "additionalProperties": false
        }
    });
    let referring = |required: Option<JsonValue>| {
        let mut property = json!({ "type": "object", "$ref": "#/$defs/thing" });
        if let Some(required) = required {
            property["required"] = required;
        }
        json!({ "note": of_property(property) })
    };
    let inline = |required: Option<JsonValue>| {
        let mut property = thing["thing"].clone();
        if let Some(required) = required {
            property["required"] = required;
        }
        json!({ "note": of_property(property) })
    };
    let judged = |old: JsonValue, new: JsonValue| {
        let (oracle, typed) = verdicts_on(old, Some(thing.clone()), new, Some(thing.clone()))
            .expect("expected the stored contract to build and the update to register");
        assert_eq!(oracle, typed);
        typed
    };
    let refused_by_the_comparison = |verdict: &Verdict, operation: &str| {
        matches!(
            verdict,
            Verdict::Refused(errors) if matches!(
                errors.as_slice(),
                [error] if error.contains("IncompatibleDocumentTypeSchemaError")
                    && error.contains(&format!("operation: \"{operation}\""))
                    && error.contains("/properties/value/required")
            )
        )
    };

    // Beside a `$ref` the list is compared: an empty one added or removed is refused
    let added = judged(referring(None), referring(Some(json!([]))));
    assert!(refused_by_the_comparison(&added, "add"), "{added:?}");
    let removed = judged(referring(Some(json!([]))), referring(None));
    assert!(refused_by_the_comparison(&removed, "remove"), "{removed:?}");
    // The list of an object written inline is left out of the comparison
    assert_eq!(
        judged(inline(None), inline(Some(json!([])))),
        Verdict::Accepted
    );
    assert_eq!(
        judged(inline(Some(json!([]))), inline(None)),
        Verdict::Accepted
    );
    // Written in another order, a list is the same list beside a `$ref` as inline
    for of in [
        &referring as &dyn Fn(Option<JsonValue>) -> JsonValue,
        &inline,
    ] {
        assert_eq!(
            judged(of(Some(json!(["a", "b"]))), of(Some(json!(["b", "a"])))),
            Verdict::Accepted
        );
    }
    // Any other change of a list beside a `$ref` is refused by the rule that it can not
    // change, before the comparison
    let grown = judged(
        referring(Some(json!(["a"]))),
        referring(Some(json!(["a", "b"]))),
    );
    assert!(
        matches!(
            &grown,
            Verdict::Refused(errors) if matches!(
                errors.as_slice(),
                [error] if error.contains("DataContractInvalidRequiredFieldsUpdateError")
            )
        ),
        "{grown:?}"
    );
}

// ---- an `enum` reordered ----

/// The update of a contract of the one document type `note`, `old`, to `new`, judged by
/// generation 2 and by the typed check: the two verdicts, which must not differ (the same
/// verdict, and where a comparison of what the contracts are written as refuses, an error of
/// the same kind). `None` for an update that does not register, which neither check judges.
fn judged_alike(case: &str, old: &JsonValue, new: &JsonValue) -> Option<Verdict> {
    let format = |note: &JsonValue| {
        written_format(&WrittenContract {
            name: "case",
            config: Config::Plain,
            types: json!({ "note": note }),
            defs: None,
        })
    };
    let pair = Pair {
        label: case.to_string(),
        old: Arc::new(
            try_built(&format(old), false)
                .unwrap_or_else(|error| panic!("{case}: the stored contract builds: {error}")),
        ),
        new: Arc::new(built(&next_version(&format(new)), true)?),
    };
    let (oracle, oracle_kinds) = pair.oracle();
    let before = write_backs();
    let (typed, typed_kinds) = pair.typed();
    assert_eq!(write_backs(), before, "{case}: a schema was written back");
    assert!(!matches!(oracle, Verdict::Failed(_)), "{case}: {oracle:?}");
    if let Some(difference) = difference(&oracle, &oracle_kinds, &typed, &typed_kinds) {
        panic!("{case}: {difference}");
    }
    Some(typed)
}

/// An `enum` of 2,000 distinct short texts reordered whole asks, for each of its members,
/// whether the old list held it. The typed check writes the old members once and looks each
/// new one up, and judges a reversed list, a rotated one, and each with a member the old list
/// did not hold, exactly as generation 2 judges them.
#[test]
fn should_judge_a_long_enum_reordered_as_generation_2_does() {
    const MEMBERS: usize = 2_000;
    let members: Vec<String> = (0..MEMBERS).map(|member| format!("m{member:04}")).collect();
    let choice = |members: &[String]| {
        of_property(json!({ "type": "string", "enum": members, "maxLength": 5 }))
    };
    let old = choice(&members);

    let reversed: Vec<String> = members.iter().rev().cloned().collect();
    let mut rotated = members.clone();
    rotated.rotate_left(MEMBERS / 3);
    let mut reversed_with_a_new_member = reversed.clone();
    reversed_with_a_new_member[MEMBERS / 2] = "fresh".to_string();
    let mut rotated_with_a_new_member = rotated.clone();
    rotated_with_a_new_member[MEMBERS - 1] = "fresh".to_string();
    let mut rotated_and_grown = rotated.clone();
    rotated_and_grown.push("fresh".to_string());
    // Shorter: the members behind the new length are removed
    let rotated_and_shortened = rotated[..MEMBERS - 1].to_vec();

    for (case, new, admitted) in [
        ("the same list", &members, true),
        ("reversed", &reversed, true),
        ("rotated", &rotated, true),
        (
            "reversed, with a member the list did not hold",
            &reversed_with_a_new_member,
            false,
        ),
        (
            "rotated, with a member the list did not hold",
            &rotated_with_a_new_member,
            false,
        ),
        (
            "rotated, with a member added at the end",
            &rotated_and_grown,
            true,
        ),
        (
            "rotated, with its last member removed",
            &rotated_and_shortened,
            false,
        ),
    ] {
        let verdict = judged_alike(case, &old, &choice(new))
            .unwrap_or_else(|| panic!("{case}: the update does not register"));
        assert_eq!(
            matches!(verdict, Verdict::Accepted),
            admitted,
            "{case}: {verdict:?}"
        );
    }
}

/// Every order of `members`.
fn orders(members: &[JsonValue]) -> Vec<Vec<JsonValue>> {
    if members.len() <= 1 {
        return vec![members.to_vec()];
    }
    let mut found = Vec::new();
    for first in 0..members.len() {
        let mut rest = members.to_vec();
        let member = rest.remove(first);
        for mut order in orders(&rest) {
            order.insert(0, member.clone());
            found.push(order);
        }
    }
    found
}

/// An `enum` that mixes texts, integers, lists and maps keeps generation 2's verdict in every
/// order it is written in, and with a member replaced by a value of each kind the list did
/// not hold: a text is looked up among the old texts, and a member of another kind is
/// compared with the old members of other kinds as it is written. A list at the place of
/// another list, or a map at the place of another map, is a change of that member whatever
/// the list held, so some orders are refused.
#[test]
fn should_judge_an_enum_of_mixed_kinds_reordered_as_generation_2_does() {
    let members = vec![
        json!("a"),
        json!("1"),
        json!(1),
        json!(["a", 1]),
        json!(["b", 2]),
        json!({ "a": 1 }),
        json!({ "b": 2 }),
    ];
    let choice = |members: &[JsonValue]| {
        of_property(json!({ "type": "string", "enum": members, "maxLength": 5 }))
    };
    let old = choice(&members);

    // Every order of the list registers, and is judged
    let (mut admitted, mut refused) = (0, 0);
    let all_orders = orders(&members);
    assert_eq!(all_orders.len(), 5_040);
    for order in &all_orders {
        let case = format!("ordered {}", JsonValue::from(order.clone()));
        match judged_alike(&case, &old, &choice(order)) {
            Some(Verdict::Accepted) => admitted += 1,
            Some(_) => refused += 1,
            None => panic!("{case}: the update does not register"),
        }
    }
    println!("of every order: {admitted} admitted, {refused} refused");
    assert!(admitted >= 100 && refused >= 100, "{admitted} {refused}");

    // A member replaced, at each place, by a value the list did not hold, of each kind, and
    // by ones that differ from a member only in how they are written. An update whose list
    // then holds a member twice (`1.0` beside `1`) does not register, and is not judged
    let (mut admitted, mut refused, mut unregistered) = (0, 0, 0);
    for replacement in [
        json!("b"),
        json!("2"),
        json!(2),
        json!(1.0),
        json!(["a", 2]),
        json!([1, "a"]),
        json!(["a", 1, 1]),
        json!({ "a": 2 }),
        json!({ "b": 1 }),
        json!({ "a": 1, "b": 1 }),
        json!(true),
        json!(null),
    ] {
        for place in 0..members.len() {
            let mut replaced = members.clone();
            replaced[place] = replacement.clone();
            let mut reversed = replaced.clone();
            // Reversed, the replacement meets another member's place
            reversed.reverse();
            for (order, new) in [("in place", replaced), ("reversed", reversed)] {
                match judged_alike(
                    &format!("{replacement} at {place}, {order}"),
                    &old,
                    &choice(&new),
                ) {
                    Some(Verdict::Accepted) => admitted += 1,
                    Some(_) => refused += 1,
                    None => unregistered += 1,
                }
            }
        }
    }
    println!(
        "with a member replaced: {admitted} admitted, {refused} refused, {unregistered} not \
         registered"
    );
    assert!(refused >= 100, "{refused}");
    assert!(unregistered <= 14, "{unregistered}");
}

// ---- a stored contract held as definitions, and an update built from schemas ----

/// The contract `format` writes, with the document types `types` and the `$defs` `defs` built
/// from their JSON schemas and not from its definitions: as a client builds the contract it
/// proposes from JSON (`full_validation` on), or as it is read without validation (off). It
/// holds its schemas.
fn built_from_schemas(
    format: &DataContractInSerializationFormatV3,
    types: &JsonValue,
    defs: Option<&JsonValue>,
    full_validation: bool,
) -> Result<DataContract, ProtocolError> {
    let format = DataContractInSerializationFormatV1 {
        id: format.id,
        config: format.config.clone(),
        version: format.version,
        owner_id: format.owner_id,
        schema_defs: defs
            .map(|defs| Value::from(defs.clone()).into_btree_string_map())
            .transpose()?,
        document_schemas: Value::from(types.clone()).into_btree_string_map()?,
        created_at: format.created_at,
        updated_at: format.updated_at,
        created_at_block_height: format.created_at_block_height,
        updated_at_block_height: format.updated_at_block_height,
        created_at_epoch: format.created_at_epoch,
        updated_at_epoch: format.updated_at_epoch,
        groups: format.groups.clone(),
        tokens: format.tokens.clone(),
        keywords: format.keywords.clone(),
        description: format.description.clone(),
    };
    DataContract::try_from_platform_versioned(
        format.into(),
        full_validation,
        &mut vec![],
        PlatformVersion::latest(),
    )
}

/// A `note` with a text of at most `max_length`, indexed in `direction`, and, with `with_tag`,
/// a second property.
fn indexed_note(max_length: u32, direction: &str, with_tag: bool) -> JsonValue {
    let mut note = json!({
        "type": "object",
        "properties": {
            "text": { "type": "string", "maxLength": max_length, "position": 0 },
        },
        "indices": [{ "name": "byText", "properties": [{ "text": direction }] }],
        "required": ["text"],
        "additionalProperties": false,
    });
    if with_tag {
        note["properties"]["tag"] = json!({ "type": "string", "maxLength": 8, "position": 1 });
    }
    note
}

/// A client checks an update before it sends it: the contract it fetched is held as
/// definitions, as a node stores a contract from protocol version 16, and the one it proposes
/// is built from JSON, and holds schemas. The transition it then builds carries the
/// definitions those schemas read as, so the check judges them: it gives the verdict the same
/// proposed contract held as definitions gives, the one a node gives the update, for an update
/// that is admitted and for one that is refused.
#[test]
fn should_judge_an_update_built_from_schemas_against_a_stored_contract_held_as_definitions() {
    let platform_version = PlatformVersion::latest();
    let format = |types: &JsonValue| {
        written_format(&WrittenContract {
            name: "case",
            config: Config::Plain,
            types: types.clone(),
            defs: None,
        })
    };
    let stored = try_built(
        &format(&json!({ "note": indexed_note(63, "asc", false) })),
        false,
    )
    .expect("expected the stored contract to build")
    .contract;
    assert!(stored.is_held_as_definitions());

    for (case, proposed_note, admitted) in [
        (
            "an optional property added",
            indexed_note(63, "asc", true),
            true,
        ),
        ("a maxLength lowered", indexed_note(62, "asc", false), false),
    ] {
        let types = json!({ "note": proposed_note });
        let proposed_format = next_version(&format(&types));
        let from_schemas = built_from_schemas(&proposed_format, &types, None, true)
            .unwrap_or_else(|error| panic!("{case}: the proposal builds from JSON: {error}"));
        assert!(!from_schemas.is_held_as_definitions(), "{case}");
        let as_definitions = try_built(&proposed_format, true)
            .unwrap_or_else(|error| panic!("{case}: the proposal registers: {error}"))
            .contract;
        assert!(as_definitions.is_held_as_definitions(), "{case}");
        assert!(
            from_schemas.declares_the_same_as(&as_definitions, platform_version),
            "{case}"
        );

        let judge = |proposed: &DataContract| {
            Verdict::of(stored.validate_update(proposed, &BlockInfo::default(), platform_version)).0
        };
        let from_schemas_verdict = judge(&from_schemas);
        assert_eq!(
            matches!(from_schemas_verdict, Verdict::Accepted),
            admitted,
            "{case}: {from_schemas_verdict:?}"
        );
        assert_eq!(
            matches!(from_schemas_verdict, Verdict::Refused(_)),
            !admitted,
            "{case}: {from_schemas_verdict:?}"
        );
        assert_eq!(from_schemas_verdict, judge(&as_definitions), "{case}");
        // The proposal still holds the schemas it was built from, and the stored contract
        // wrote none back to be compared with them
        assert!(!from_schemas.is_held_as_definitions(), "{case}");
        assert!(!stored.has_written_back_schema(), "{case}");
    }
}

/// A proposed contract whose schema reads as no definition, here an index property declared
/// `"desc"`, which no registration admits, is one no transition carries. The check still
/// gives a verdict on it and not an error: generation 2's, on the schemas the stored contract
/// writes back to and the ones proposed.
#[test]
fn should_judge_an_update_whose_schema_reads_as_no_definition_by_generation_2() {
    let platform_version = PlatformVersion::latest();
    let format = |types: &JsonValue| {
        written_format(&WrittenContract {
            name: "case",
            config: Config::Plain,
            types: types.clone(),
            defs: None,
        })
    };
    let stored = try_built(
        &format(&json!({ "note": indexed_note(63, "asc", false) })),
        false,
    )
    .expect("expected the stored contract to build");
    assert!(stored.contract.is_held_as_definitions());

    // The version, config and identifiers of an update of the stored contract
    let proposed_format = next_version(&stored.format);
    for (case, proposed_note) in [
        ("the index descending", indexed_note(63, "desc", false)),
        (
            "the index descending, and an optional property added",
            indexed_note(63, "desc", true),
        ),
        (
            "the index descending, and a maxLength lowered",
            indexed_note(62, "desc", false),
        ),
    ] {
        let types = json!({ "note": proposed_note });
        // No registration admits it, and read without validation it holds its schema
        assert!(
            built_from_schemas(&proposed_format, &types, None, true).is_err(),
            "{case}"
        );
        let proposed = built_from_schemas(&proposed_format, &types, None, false)
            .unwrap_or_else(|error| panic!("{case}: the proposal is read: {error}"));
        assert!(!proposed.is_held_as_definitions(), "{case}");
        assert!(
            proposed.holding_definitions(platform_version).is_none(),
            "{case}: the schema reads as a definition"
        );

        let result =
            stored
                .contract
                .validate_update(&proposed, &BlockInfo::default(), platform_version);
        assert!(result.is_ok(), "{case}: {result:?}");
        let verdict = Verdict::of(result).0;
        // Generation 2's verdict, on the stored contract held either way
        for stored in [&stored.contract, &stored.schema_holding] {
            assert_eq!(
                verdict,
                Verdict::of(stored.validate_update_v2(
                    &proposed,
                    &BlockInfo::default(),
                    platform_version
                ))
                .0,
                "{case}"
            );
        }
        println!("{case}: {verdict:?}");
    }
}
