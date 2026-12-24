//! The native schema checks against the document meta-schema they replace, and registration
//! with them (`check_document_type_schema` 1) against registration with the meta-schema
//! check (0), on hand-written document types, on every document type of the contract corpus
//! and on schemas generated from both.

use super::super::written_back_decoy;
use super::document_type::DOCUMENT_SCHEMA_URI;
use super::properties::IDENTIFIER_MEDIA_TYPE;
use super::{check_document_type_schema, Checker, SchemaRules};
use crate::consensus::basic::json_schema_error::JsonSchemaError;
use crate::consensus::basic::BasicError;
use crate::consensus::codes::ErrorWithCode;
use crate::consensus::ConsensusError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::accessors::v1::DataContractV1Getters;
use crate::data_contract::config::moderation::{
    ContractModerationConfig, ContractModerators, ElectedModerators, InterimModerators,
    ModerationAbility, DEFAULT_ELECTION_WINDOW_SECONDS,
};
use crate::data_contract::config::v1::DataContractConfigGettersV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::definition::v0::property::referred_definition_name;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::schema::validation_schema::ValidationSchema;
use crate::data_contract::document_type::schema::{
    definition_walks, first_definition_max_depth_error, validate_definition_max_depth,
    validate_max_depth, written_difference, DefinitionsRoot, MemberPositionOrder,
};
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::ContractSchemaDefinitions;
use crate::data_contract::document_type::{ContestedPatterns, DocumentType};
use crate::data_contract::errors::DataContractError;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::{DataContract, TokenConfiguration, TokenContractPosition};
use crate::serialization::{
    PlatformDeserializableUntrusted,
    PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted,
    PlatformSerializable,
};
use crate::validation::crate_reference::select_document_meta_schema;
use crate::validation::operations::ProtocolValidationOperation;
use crate::ProtocolError;
use platform_value::string_encoding::{decode, Encoding};
use platform_value::{Identifier, Value};
use platform_version::version::PlatformVersion;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

// ---- what the comparisons run ----

/// The first error of the document meta-schema check on `root`, as its instance path.
fn meta_schema_refusal(root: &JsonValue) -> Option<String> {
    let meta_schema = select_document_meta_schema(3, "native schema tests")
        .expect("expected the document meta-schema");
    let refusal = meta_schema
        .validate(root)
        .err()
        .and_then(|mut errors| errors.next())
        .map(|error| error.instance_path.to_string());
    refusal
}

/// The native check of `root`.
fn native_refusal(root: &JsonValue) -> Option<JsonSchemaError> {
    match Checker::new(SchemaRules::Protocol15, PlatformVersion::latest())
        .and_then(|checker| checker.root(root))
    {
        Ok(()) => None,
        Err(ProtocolError::ConsensusError(error)) => match *error {
            ConsensusError::BasicError(BasicError::JsonSchemaError(error)) => Some(error),
            other => panic!("expected a JSON Schema error, got {other:?}"),
        },
        Err(other) => panic!("expected a consensus error, got {other:?}"),
    }
}

/// Whether a refusal is the one rule the native checks hold that the meta-schema did not:
/// an index property name longer than GroveDB's 255-byte keys.
fn is_index_property_name_cap(error: &JsonSchemaError) -> bool {
    error.keyword() == "propertyNames" && error.error_summary().contains("bytes")
}

/// A document type and what its contract gives its parse.
#[derive(Clone)]
pub(super) struct Case {
    pub(super) origin: String,
    pub(super) name: String,
    pub(super) schema: JsonValue,
    pub(super) defs: Option<JsonValue>,
    pub(super) contract_id: Identifier,
    pub(super) config: DataContractConfig,
    pub(super) tokens: BTreeMap<TokenContractPosition, TokenConfiguration>,
}

impl Case {
    /// This case as a client of protocol version 16 writes it: each integer property naming
    /// the type it is stored as, the one its bounds gave it under the case's config
    /// (`DocumentType::schema_naming_integer_types`). The cases are written as schemas of
    /// protocol version 15 and below, which say `"type": "integer"`, the form the meta-schema
    /// check reads; a typed definition holds the name. A case whose integer types cannot be
    /// named (its `$defs` are no map, a bound is no integer) is returned as it is.
    pub(super) fn naming_integer_types(&self) -> Case {
        let platform_version = PlatformVersion::latest();
        let sized = self.config.sized_integer_types();
        let Some(schema_defs) = self.schema_defs() else {
            return self.clone();
        };
        let schema = Value::from(self.schema.clone());
        let Ok(named_schema) = DocumentType::schema_naming_integer_types(
            &schema,
            schema_defs.as_ref(),
            sized,
            platform_version,
        ) else {
            return self.clone();
        };
        let named_defs = match &schema_defs {
            Some(defs) => {
                match DocumentType::schema_defs_naming_integer_types(defs, sized, platform_version)
                {
                    Ok(named) => named,
                    Err(_) => return self.clone(),
                }
            }
            None => None,
        };
        let json = |value: Value| value.try_into_validating_json().ok();
        let mut named = self.clone();
        if let Some(schema) = named_schema.and_then(json) {
            named.schema = schema;
        }
        if let Some(defs) = named_defs {
            let Some(defs) = defs
                .into_iter()
                .map(|(name, schema)| Some((name, json(schema)?)))
                .collect::<Option<serde_json::Map<String, JsonValue>>>()
            else {
                return self.clone();
            };
            named.defs = Some(JsonValue::Object(defs));
        }
        named
    }

    pub(super) fn schema_defs(&self) -> Option<Option<BTreeMap<String, Value>>> {
        match &self.defs {
            None => Some(None),
            Some(JsonValue::Object(defs)) => Some(Some(
                defs.iter()
                    .map(|(name, schema)| (name.clone(), Value::from(schema.clone())))
                    .collect(),
            )),
            Some(_) => None,
        }
    }

    /// The schema the parse checks: expanded, with the base schema and the contract's
    /// expanded `$defs` added. `None` where the parse refuses before it checks the schema.
    pub(super) fn root(&self, platform_version: &PlatformVersion) -> Option<Value> {
        let schema_defs = self.schema_defs()?;
        let schema = Value::from(self.schema.clone());
        let expanded_defs = match &schema_defs {
            Some(defs) => DocumentType::expand_schema_defs_property_type_shorthands(
                defs,
                true,
                platform_version,
            )
            .ok()?
            .or(Some(defs.clone())),
            None => None,
        };
        let schema = DocumentType::expand_property_type_shorthands(&schema, true, platform_version)
            .ok()?
            .unwrap_or(schema);
        DocumentType::enrich_with_base_schema(
            schema,
            expanded_defs.map(Value::from),
            platform_version,
        )
        .ok()
    }

    /// The schema the meta-schema check read.
    fn validating_root(&self, platform_version: &PlatformVersion) -> Option<JsonValue> {
        self.root(platform_version)?.try_to_validating_json().ok()
    }

    /// The document type registered at the latest protocol version, with its schema checked
    /// natively, or against the meta-schema.
    fn parse(&self, native: bool) -> Option<Result<DocumentType, ProtocolError>> {
        let platform_version = if native {
            PlatformVersion::latest()
        } else {
            latest_with_the_meta_schema_check()
        };
        let schema_defs = self.schema_defs()?;
        let schema = Value::from(self.schema.clone());
        Some(DocumentType::try_from_schema(
            self.contract_id,
            1,
            self.config.version(),
            &self.name,
            schema,
            schema_defs.as_ref(),
            &self.tokens,
            &self.config,
            true,
            &mut vec![],
            platform_version,
        ))
    }

    /// Whether the typed validation schema builder refuses this document type.
    fn refused_by_the_builder(&self) -> bool {
        self.root(PlatformVersion::latest())
            .is_some_and(|root| ValidationSchema::try_from_root(&root).is_err())
    }
}

fn consensus_error(error: &ProtocolError) -> Option<&ConsensusError> {
    match error {
        ProtocolError::ConsensusError(error) => Some(error),
        _ => None,
    }
}

fn json_schema_error(error: &ProtocolError) -> Option<&JsonSchemaError> {
    match consensus_error(error)? {
        ConsensusError::BasicError(BasicError::JsonSchemaError(error)) => Some(error),
        _ => None,
    }
}

/// The latest protocol version with `check_document_type_schema` 0: registration checks a
/// schema against the meta-schema through the `jsonschema` crate.
fn latest_with_the_meta_schema_check() -> &'static PlatformVersion {
    static VERSION: OnceLock<PlatformVersion> = OnceLock::new();
    VERSION.get_or_init(|| {
        let mut version = PlatformVersion::latest().clone();
        version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .check_document_type_schema = 0;
        version
    })
}

/// How the native checks compared with the meta-schema, and registration with them with
/// registration with the meta-schema check, over a set of cases.
#[derive(Default, Debug)]
struct Tally {
    checked: usize,
    both_accept: usize,
    both_refuse: usize,
    capped: usize,
    parsed: usize,
    parse_refusals: usize,
    builder_refusals: usize,
    error_class_moves: usize,
}

/// Compares the native checks with the meta-schema on `case`, and registering it with them
/// with registering it with the meta-schema check. Returns what differs that may not.
fn compare(case: &Case, tally: &mut Tally) -> Vec<String> {
    let platform_version = PlatformVersion::latest();
    let mut differences = Vec::new();
    let origin = &case.origin;

    if let Some(root) = case.validating_root(platform_version) {
        tally.checked += 1;
        match (meta_schema_refusal(&root), native_refusal(&root)) {
            (None, None) => tally.both_accept += 1,
            (Some(_), Some(_)) => tally.both_refuse += 1,
            (None, Some(native)) if is_index_property_name_cap(&native) => tally.capped += 1,
            (None, Some(native)) => differences.push(format!(
                "{origin}: the native checks refuse what the meta-schema accepts: {native}\n{root:#}"
            )),
            (Some(_), None) if root.get("canBeErased").is_some_and(JsonValue::is_boolean) => {},
            (Some(path), None) => differences.push(format!(
                "{origin}: the native checks accept what the meta-schema refuses at {path}\n{root:#}"
            )),
        }
    }

    let (Some(with_meta), Some(with_native)) = (case.parse(false), case.parse(true)) else {
        return differences;
    };
    tally.parsed += 1;
    match (with_meta, with_native) {
        (Ok(meta), Ok(native)) => {
            if meta != native {
                differences.push(format!("{origin}: the checks parse different types"));
            }
        }
        (Err(_), Ok(_))
            if case
                .schema
                .get("canBeErased")
                .is_some_and(JsonValue::is_boolean) => {}
        (Err(meta), Ok(_)) => differences.push(format!(
            "{origin}: the native check admits what the meta-schema check refuses: {meta}\n{:#}",
            case.schema
        )),
        (Ok(_), Err(native)) => {
            if json_schema_error(&native).is_some_and(is_index_property_name_cap) {
                tally.capped += 1;
            } else if case.refused_by_the_builder() {
                tally.builder_refusals += 1;
            } else {
                differences.push(format!(
                    "{origin}: the native check refuses what the meta-schema check admits: \
                     {native}\n{:#}",
                    case.schema
                ));
            }
        }
        (Err(meta), Err(native)) => {
            tally.parse_refusals += 1;
            let code = |error: &ProtocolError| consensus_error(error).map(ErrorWithCode::code);
            if code(&meta) != code(&native) {
                tally.error_class_moves += 1;
                // The refusals that may change class: a refusal of the `jsonschema` compile,
                // which the builder now makes, and the byte cap
                let moved = (json_schema_error(&meta).is_some()
                    && case
                        .validating_root(platform_version)
                        .is_some_and(|root| meta_schema_refusal(&root).is_none()))
                    || json_schema_error(&native).is_some_and(is_index_property_name_cap)
                    || case
                        .schema
                        .get("canBeErased")
                        .is_some_and(JsonValue::is_boolean);
                if !moved {
                    differences.push(format!(
                        "{origin}: the native check refuses with code {:?} ({native}) where the \
                         meta-schema check refused with {:?} ({meta})\n{:#}",
                        code(&native),
                        code(&meta),
                        case.schema
                    ));
                }
            }
        }
    }
    differences
}

// ---- the cases ----

fn moderated_config(platform_version: &PlatformVersion) -> DataContractConfig {
    DataContractConfig::default_for_version(platform_version)
        .expect("expected a default config")
        .with_moderation(Some(ContractModerationConfig {
            banlist: true,
            suspensions: false,
            moderators: ContractModerators::ContractOwner,
            warnings: false,
        }))
}

fn identifier_property(position: u64) -> JsonValue {
    json!({
        "type": "array",
        "byteArray": true,
        "minItems": 32,
        "maxItems": 32,
        "contentMediaType": IDENTIFIER_MEDIA_TYPE,
        "position": position,
    })
}

/// Hand-written document types using the keywords the corpus uses little or not at all.
pub(super) fn written_cases() -> Vec<Case> {
    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("expected a default config");
    let mut user = identifier_property(0);
    user["refersTo"] = json!({ "type": "identity" });
    let mut post = identifier_property(1);
    post["refersTo"] = json!({
        "type": "permanentDocument",
        "contractId": "6hVQW16jyvZyGSQk2YVty4ND6bgFXozizYWnPt753uW5",
        "documentType": "post",
    });
    let schemas = [
        (
            "profile",
            json!({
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
                "indices": [
                    {
                        "name": "byOwnerName",
                        "properties": [{ "$ownerId": "asc" }, { "name": "asc" }],
                        "unique": true,
                    },
                    {
                        "name": "byScore",
                        "properties": [{ "score": "asc" }],
                    },
                ],
                "properties": {
                    "name": {
                        "type": "string",
                        "minLength": 1,
                        "maxLength": 63,
                        "pattern": "^[a-z]+$",
                        "position": 0,
                    },
                    "score": { "type": "integer", "minimum": 0, "maximum": 100, "position": 1 },
                    "avatar": identifier_property(2),
                    "tags": {
                        "type": "array",
                        "items": { "type": "string", "maxLength": 20 },
                        "maxItems": 5,
                        "position": 3,
                    },
                    "meta": {
                        "type": "object",
                        "properties": {
                            "a": { "type": "string", "maxLength": 5, "position": 0 },
                        },
                        "additionalProperties": false,
                        "position": 4,
                    },
                    "kind": { "type": "string", "enum": ["a", "b"], "maxLength": 1, "position": 5 },
                    "label": { "$ref": "#/$defs/label", "position": 6 },
                    "note": {
                        "type": "string",
                        "maxLength": 100,
                        "description": "a note",
                        "$comment": "free text",
                        "position": 7,
                    },
                },
                "required": ["name", "$createdAt"],
                "additionalProperties": false,
            }),
        ),
        (
            "reference",
            json!({
                "type": "object",
                "properties": {
                    "user": user,
                    "post": post,
                    "friends": {
                        "type": "array",
                        "items": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": IDENTIFIER_MEDIA_TYPE,
                            "refersTo": { "type": "identity" },
                        },
                        "maxItems": 3,
                        "position": 2,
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
                        "position": 3,
                    },
                    "recipientKeyId": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 4294967295_u64,
                        "position": 4,
                    },
                    "senderKeyId": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 4294967295_u64,
                        "position": 5,
                    },
                },
                "required": ["user"],
                "additionalProperties": false,
            }),
        ),
        (
            "summed",
            json!({
                "type": "object",
                "documentsCountable": true,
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
                    "day": { "type": "integer", "minimum": 0, "maximum": 100000, "position": 0 },
                    "amount": { "type": "integer", "minimum": 0, "maximum": 1000, "position": 1 },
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
            }),
        ),
        (
            "constrained",
            json!({
                "type": "object",
                "documentsMutable": true,
                "canBeDeleted": false,
                "ttl": 3600,
                "transient": ["draft"],
                "immutable": ["text", { "property": "price", "when": { "present": "locked" } }],
                "propertyConstraints": { "cheap": { "lessThanOrEqual": ["price", 100] } },
                "properties": {
                    "text": { "type": "string", "maxLength": 50, "position": 0 },
                    "deleted": { "type": "boolean", "position": 1 },
                    "price": { "type": "integer", "minimum": 0, "position": 2 },
                    "locked": { "type": "boolean", "position": 3 },
                    "draft": { "type": "string", "maxLength": 10, "position": 4 },
                    "late": { "type": "string", "maxLength": 10, "requiredSince": 2, "position": 5 },
                },
                "required": ["late", "$createdAt"],
                "additionalProperties": false,
            }),
        ),
        (
            "fees",
            json!({
                "type": "object",
                "actionFees": {
                    "pricing": "fixed",
                    "create": { "owner": 1000 },
                    "delete": { "owner": 0, "moderators": 10 },
                },
                "tokenCost": {
                    "create": {
                        "contractId": vec![7; 32],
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
            }),
        ),
        (
            "windowed",
            json!({
                "type": "object",
                "documentsCountable": true,
                "indices": [
                    {
                        "name": "byHour",
                        "properties": [{ "$createdAt": "asc" }],
                        "countable": "countable",
                        "timeRange": { "on": "$createdAt", "range": 3600000, "step": 3600000 },
                    },
                    {
                        "name": "byLevel",
                        "properties": [{ "level": "asc" }],
                        "countable": true,
                        "rangeCountable": true,
                        "rankedCountable": true,
                    },
                ],
                "properties": {
                    "level": { "type": "integer", "minimum": 0, "maximum": 100, "position": 0 },
                },
                "required": ["$createdAt"],
                "additionalProperties": false,
            }),
        ),
        (
            "likes",
            json!({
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
                        "contentMediaType": IDENTIFIER_MEDIA_TYPE,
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
            }),
        ),
        (
            "response",
            json!({
                "type": "object",
                "indexOnly": true,
                "documentsMutable": false,
                "canBeDeleted": true,
                "indices": [{ "name": "byRequest", "terminal": ["requestHash", "$ownerId"] }],
                "entryPayload": ["payload"],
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
                },
                "required": ["requestHash", "payload"],
                "additionalProperties": false,
            }),
        ),
    ];
    let mut cases: Vec<Case> = schemas
        .into_iter()
        .map(|(name, schema)| Case {
            origin: format!("written {name}"),
            name: name.to_string(),
            schema,
            defs: Some(json!({ "label": { "type": "string", "maxLength": 10 } })),
            contract_id: Identifier::new([1; 32]),
            config: config.clone(),
            tokens: BTreeMap::new(),
        })
        .collect();
    cases.push(Case {
        origin: "written moderated".to_string(),
        name: "moderated".to_string(),
        schema: json!({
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
        }),
        defs: None,
        contract_id: Identifier::new([1; 32]),
        config: moderated_config(platform_version),
        tokens: BTreeMap::new(),
    });
    cases
}

/// Every document type of the contract corpus (`tests/fixtures/contract_corpus`).
pub(super) fn corpus_cases() -> Vec<Case> {
    let platform_version = PlatformVersion::latest();
    let lines = include_str!("../../../../../../tests/fixtures/contract_corpus/mainnet.jsonl")
        .lines()
        .chain(
            include_str!("../../../../../../tests/fixtures/contract_corpus/testnet.jsonl").lines(),
        );
    let mut cases = Vec::new();
    for line in lines {
        let line: JsonValue = serde_json::from_str(line).expect("expected a JSON corpus line");
        let id = line["id"].as_str().expect("expected a contract id");
        let bytes = decode(
            line["data"].as_str().expect("expected contract bytes"),
            Encoding::Base64,
        )
        .expect("expected base64 contract bytes");
        let contract = DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
            .expect("expected a corpus contract to load");
        let defs = contract.schema_defs().map(|defs| {
            JsonValue::Object(
                defs.iter()
                    .map(|(name, schema)| {
                        let schema = schema
                            .try_to_validating_json()
                            .expect("expected JSON definitions");
                        (name.clone(), schema)
                    })
                    .collect(),
            )
        });
        for (name, document_type) in contract.document_types() {
            cases.push(Case {
                origin: format!("corpus {id} {name}"),
                name: name.clone(),
                schema: document_type
                    .schema()
                    .try_to_validating_json()
                    .expect("expected a JSON schema"),
                defs: defs.clone(),
                contract_id: contract.id(),
                config: contract.config().clone(),
                tokens: contract.tokens().clone(),
            });
        }
    }
    cases
}

// ---- generated schemas ----

/// Keys a generated schema gains: every keyword the meta-schema names somewhere, and some
/// it names nowhere.
pub(super) const GENERATED_KEYS: [&str; 48] = [
    "type",
    "properties",
    "additionalProperties",
    "required",
    "indices",
    "position",
    "maxLength",
    "minLength",
    "pattern",
    "format",
    "items",
    "maxItems",
    "minItems",
    "uniqueItems",
    "byteArray",
    "contentMediaType",
    "enum",
    "const",
    "minimum",
    "maximum",
    "multipleOf",
    "refersTo",
    "encryptedFor",
    "distinctFrom",
    "maxBytes",
    "generatedFrom",
    "requiredSince",
    "$ref",
    "$id",
    "examples",
    "description",
    "documentsMutable",
    "canBeDeleted",
    "canBeErased",
    "documentsSummable",
    "rangeAverageable",
    "moderatorAbilities",
    "actionFees",
    "tokenCost",
    "transient",
    "immutable",
    "name",
    "unique",
    "summableOffCountIndex",
    "rankedSummable",
    "permissions",
    "unknownKeyword",
    "a-b",
];

pub(super) fn generated_values() -> Vec<JsonValue> {
    vec![
        json!(null),
        json!(true),
        json!(false),
        json!(0),
        json!(1),
        json!(2),
        json!(-1),
        json!(1.5),
        json!(2.0),
        json!(32),
        json!(256),
        json!(65536),
        json!(4294967296_u64),
        json!(281474976710656_u64),
        json!(""),
        json!("a"),
        json!("a.b"),
        json!("a-b"),
        json!("asc"),
        json!("desc"),
        json!("object"),
        json!("array"),
        json!("string"),
        json!("integer"),
        json!("identity"),
        json!("deletableDocument"),
        json!("$ownerId"),
        json!("#/$defs/label"),
        json!("["),
        json!(IDENTIFIER_MEDIA_TYPE),
        json!("date-time"),
        json!("x".repeat(65)),
        json!("x".repeat(300)),
        json!([]),
        json!([1]),
        json!(["a"]),
        json!(["a", "a"]),
        json!([{ "a": "asc" }]),
        json!({}),
        json!({ "a": 1 }),
        json!({ "$id": "x" }),
        json!({ "at": "a" }),
        json!({ "type": "string", "maxLength": 10, "position": 9 }),
        json!({ "type": "identity" }),
        json!({ "owner": 1 }),
        json!({ "tokenPosition": 0, "amount": 1 }),
        json!({ "on": "$createdAt", "range": 1, "step": 1 }),
        json!({ "property": "a", "when": { "a": 1 } }),
        json!({ "edit": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] } }),
    ]
}

/// The path of every value below the schema and the definitions of `case`.
fn paths(value: &JsonValue, path: &mut Vec<JsonValue>, found: &mut Vec<Vec<JsonValue>>) {
    found.push(path.clone());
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

fn at_path<'v>(value: &'v mut JsonValue, path: &[JsonValue]) -> &'v mut JsonValue {
    path.iter().fold(value, |value, segment| match segment {
        JsonValue::String(key) => &mut value[key.as_str()],
        JsonValue::Number(index) => &mut value[index.as_u64().unwrap_or_default() as usize],
        _ => value,
    })
}

/// `case` with one to three changes at random places, one most often: a member removed, added, renamed,
/// nulled or replaced, an item removed, added, repeated or replaced.
pub(super) fn mutated(case: &Case, rng: &mut StdRng, values: &[JsonValue]) -> Case {
    mutated_with_keys(case, rng, values, &GENERATED_KEYS)
}

/// [`mutated`], with a member added or renamed under one of `keys`.
pub(super) fn mutated_with_keys(
    case: &Case,
    rng: &mut StdRng,
    values: &[JsonValue],
    keys: &[&str],
) -> Case {
    let mut mutated = case.clone();
    let mut target = json!({ "schema": mutated.schema, "defs": mutated.defs });
    let changes = match rng.gen_range(0..10) {
        0..=5 => 1,
        6..=8 => 2,
        _ => 3,
    };
    for _ in 0..changes {
        let mut found = Vec::new();
        paths(&target, &mut Vec::new(), &mut found);
        let candidates: Vec<&Vec<JsonValue>> = found
            .iter()
            .filter(|path| !path.is_empty() && (path[0] == json!("schema") || path.len() > 1))
            .collect();
        let path = candidates[rng.gen_range(0..candidates.len())].clone();
        let value = values[rng.gen_range(0..values.len())].clone();
        let node = at_path(&mut target, &path);
        match node {
            JsonValue::Object(map) if !map.is_empty() && rng.gen_bool(0.6) => {
                let key = map
                    .keys()
                    .nth(rng.gen_range(0..map.len()))
                    .cloned()
                    .unwrap_or_default();
                match rng.gen_range(0..4) {
                    0 => {
                        map.remove(&key);
                    }
                    1 => {
                        map.insert(key, JsonValue::Null);
                    }
                    2 => {
                        map.insert(key, value);
                    }
                    _ => {
                        if let Some(member) = map.remove(&key) {
                            let renamed = keys[rng.gen_range(0..keys.len())];
                            map.insert(renamed.to_string(), member);
                        }
                    }
                }
            }
            JsonValue::Object(map) => {
                let key = keys[rng.gen_range(0..keys.len())];
                map.insert(key.to_string(), value);
            }
            JsonValue::Array(items) if !items.is_empty() => {
                let index = rng.gen_range(0..items.len());
                match rng.gen_range(0..4) {
                    0 => {
                        items.remove(index);
                    }
                    1 => items.push(value),
                    2 => {
                        let item = items[index].clone();
                        items.push(item);
                    }
                    _ => items[index] = value,
                }
            }
            node => *node = value,
        }
    }
    mutated.schema = target["schema"].take();
    mutated.defs = match target["defs"].take() {
        JsonValue::Null => None,
        defs => Some(defs),
    };
    mutated.origin = format!("{} (generated)", case.origin);
    mutated
}

fn compare_all(cases: &[Case]) -> Tally {
    let mut tally = Tally::default();
    let differences: Vec<String> = cases
        .iter()
        .flat_map(|case| compare(case, &mut tally))
        .collect();
    assert!(
        differences.is_empty(),
        "{} differences, the first: {}",
        differences.len(),
        differences
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    tally
}

// ---- the tests ----

#[test]
fn should_admit_every_written_document_type_as_the_meta_schema_check_does() {
    let platform_version = PlatformVersion::latest();
    for case in written_cases() {
        let root = case
            .validating_root(platform_version)
            .unwrap_or_else(|| panic!("{}: expected a root", case.origin));
        assert_eq!(meta_schema_refusal(&root), None, "{}", case.origin);
        assert!(native_refusal(&root).is_none(), "{}", case.origin);
        let parsed = case.parse(true).expect("expected definitions");
        assert!(parsed.is_ok(), "{}: {parsed:?}", case.origin);
    }
}

#[test]
fn should_register_every_corpus_document_type_as_the_meta_schema_check_does() {
    let cases = corpus_cases();
    assert_eq!(cases.len(), 106 + 1397);
    let tally = compare_all(&cases);
    assert_eq!(tally.both_accept, cases.len(), "{tally:?}");
}

#[test]
fn should_refuse_generated_schemas_as_the_meta_schema_check_does() {
    let values = generated_values();
    let mut rng = StdRng::seed_from_u64(15);
    let written = written_cases();
    let cases: Vec<Case> = written
        .iter()
        .flat_map(|case| {
            (0..300)
                .map(|_| mutated(case, &mut rng, &values))
                .collect::<Vec<_>>()
        })
        .collect();
    let tally = compare_all(&cases);
    assert!(tally.both_refuse > 1000, "{tally:?}");
    assert!(tally.both_accept > 100, "{tally:?}");
}

#[test]
fn should_refuse_generated_corpus_schemas_as_the_meta_schema_check_does() {
    let values = generated_values();
    let mut rng = StdRng::seed_from_u64(1503);
    let cases: Vec<Case> = corpus_cases()
        .iter()
        .flat_map(|case| {
            (0..2)
                .map(|_| mutated(case, &mut rng, &values))
                .collect::<Vec<_>>()
        })
        .collect();
    let tally = compare_all(&cases);
    assert!(tally.both_refuse > 1000, "{tally:?}");
}

// ---- the typed definition ----

/// Whether the registration of a contract refuses `case` for the order of its objects' members:
/// the check registration makes on the contract's schemas, beside parsing each document type.
/// It reads the `position` of every member of an object, which no document type compiles.
fn member_order_refused(case: &Case) -> bool {
    let Some(defs) = case.schema_defs() else {
        return true;
    };
    let schema = Value::from(case.schema.clone());
    MemberPositionOrder::new(None, defs.as_ref(), PlatformVersion::latest())
        .first_error_of_registration([&schema])
        .is_some()
}

/// Whether registration admits `case`: its document type parses, and the contract's check of
/// its objects' member order passes.
fn registers(case: &Case) -> bool {
    matches!(case.parse(true), Some(Ok(_))) && !member_order_refused(case)
}

/// What the typed definition of `case` does that it may not, when registration admits the
/// document type: it does not read, it writes back another schema than it read, or its bytes do
/// not read back. `None` when registration refuses the type, which the definition's reader is
/// not held to: it reads the shape of a schema, and registration's rules decide the rest.
fn definition_difference(case: &Case) -> Option<String> {
    // As a client of protocol version 16 writes it, each integer type named
    let case = &case.naming_integer_types();
    let platform_version = PlatformVersion::latest();
    let origin = &case.origin;
    if !registers(case) {
        return None;
    }
    let schema = Value::from(case.schema.clone());
    let definition = match DocumentTypeDefinition::try_from_schema(&schema, platform_version) {
        Ok(definition) => definition,
        Err(error) => return Some(format!("{origin}: registered, and not read: {error}")),
    };
    let written = match definition.to_schema(platform_version) {
        Ok(written) => written,
        Err(error) => return Some(format!("{origin}: read, and not written: {error}")),
    };
    // Every step past the reading is one a definition that read must take: a step that fails is
    // a difference, never a case passed over
    let failed = |step: &str, error: &dyn std::fmt::Display| {
        Some(format!("{origin}: read, and {step} failed: {error}"))
    };
    let expanded =
        match DocumentType::expand_property_type_shorthands(&schema, false, platform_version) {
            Ok(expanded) => expanded.unwrap_or(schema),
            Err(error) => return failed("expanding its shorthands", &error),
        };
    match (
        written.try_to_validating_json(),
        expanded.try_to_validating_json(),
    ) {
        (Ok(written), Ok(expanded)) if written == expanded => {}
        (Ok(_), Ok(_)) => return Some(format!("{origin}: written back as another schema")),
        (Err(error), _) | (_, Err(error)) => return failed("converting a schema to JSON", &error),
    }
    let bytes = match definition.serialize_to_bytes() {
        Ok(bytes) => bytes,
        Err(error) => return failed("serializing it", &error),
    };
    match DocumentTypeDefinition::deserialize_from_bytes_untrusted_exact(&bytes) {
        Ok(read_back) if read_back == definition => {}
        Ok(_) => {
            return Some(format!(
                "{origin}: its bytes read back as another definition"
            ))
        }
        Err(error) => return failed("reading its bytes back", &error),
    }
    // The contract's `$defs`, which registration read for this type: a case registration
    // admitted has them as a map, or has none
    let schema_defs = case.schema_defs().flatten()?;
    let definitions = match SchemaDefinitions::try_from_schema_defs(&schema_defs, platform_version)
    {
        Ok(definitions) => definitions,
        Err(error) => return Some(format!("{origin}: registered, and not read: {error}")),
    };
    let written = match definitions.to_schema_defs(platform_version) {
        Ok(written) => written,
        Err(error) => return Some(format!("{origin}: read, and not written: {error}")),
    };
    let expanded = match DocumentType::expand_schema_defs_property_type_shorthands(
        &schema_defs,
        false,
        platform_version,
    ) {
        Ok(expanded) => expanded.unwrap_or(schema_defs),
        Err(error) => return failed("expanding the shorthands of its `$defs`", &error),
    };
    let json = |defs: &BTreeMap<String, Value>| {
        defs.iter()
            .map(|(name, value)| Ok((name.clone(), value.try_to_validating_json()?)))
            .collect::<Result<Vec<(String, JsonValue)>, platform_value::Error>>()
    };
    match (json(&written), json(&expanded)) {
        (Ok(written), Ok(expanded)) if written == expanded => {}
        (Ok(_), Ok(_)) => return Some(format!("{origin}: `$defs` written back as others")),
        (Err(error), _) | (_, Err(error)) => {
            return failed("converting its `$defs` to JSON", &error)
        }
    }
    let bytes = match definitions.serialize_to_bytes() {
        Ok(bytes) => bytes,
        Err(error) => return failed("serializing its `$defs`", &error),
    };
    match SchemaDefinitions::deserialize_from_bytes_untrusted_exact(&bytes) {
        Ok(read_back) if read_back == definitions => None,
        Ok(_) => Some(format!(
            "{origin}: the bytes of its `$defs` read back as others"
        )),
        Err(error) => failed("reading the bytes of its `$defs` back", &error),
    }
}

/// The differences of `cases`, each kind once with how many cases show it, and how many of
/// the cases registration admits.
fn definition_differences(cases: &[Case]) -> (usize, Vec<String>) {
    let mut registered = 0;
    let mut kinds: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for case in cases {
        if registers(case) {
            registered += 1;
        }
        if let Some(difference) = definition_difference(case) {
            // The same difference whatever the case and the value: grouped by its words
            let kind: String = difference
                .split(": ")
                .skip(1)
                .collect::<Vec<_>>()
                .join(": ")
                .chars()
                .filter(|c| !c.is_ascii_digit())
                .collect();
            let entry = kinds.entry(kind).or_insert((0, difference));
            entry.0 += 1;
        }
    }
    (
        registered,
        kinds
            .into_values()
            .map(|(count, first)| format!("{count} x {first}"))
            .collect(),
    )
}

/// What a schema may hold where registration reads it loosely: an entry to add to any object
/// of a schema. Registration decides which of them it admits where.
fn loosely_read_entries() -> Vec<(&'static str, JsonValue)> {
    vec![
        ("contains", json!(true)),
        ("contains", json!({ "type": "string" })),
        (
            "contains",
            json!({ "type": "string", "maxLength": 3, "pattern": "^a" }),
        ),
        (
            "contains",
            json!({ "type": "object", "properties": {}, "additionalProperties": true }),
        ),
        ("contains", json!({ "type": ["string", "null"] })),
        ("format", json!("uuid")),
        ("format", json!("date-time")),
        ("format", json!("uri")),
        ("pattern", json!("^[a-z]+$")),
        ("maxLength", json!(5.0)),
        ("maxLength", json!(63)),
        ("minLength", json!(1.0)),
        ("maxItems", json!(4.0)),
        ("position", json!(4294967296_u64)),
        ("position", json!(1.0)),
        ("requiredSince", json!(1.0)),
        ("maxBytes", json!(8.0)),
        ("minimum", json!(0.0)),
        ("minimum", json!(-0.0)),
        ("maximum", json!(1e300)),
        ("multipleOf", json!(0.5)),
        ("enum", json!([1, 1.5, null, "a", true])),
        (
            "enum",
            json!([{ "b": 1, "a": [2, { "c": null }] }, [1, [2]]]),
        ),
        ("const", json!(null)),
        ("const", json!({ "a": [1, -0.0] })),
        ("examples", json!([null, 1.5, { "a": 1 }])),
        ("description", json!("a description")),
        ("description", json!(0)),
        ("$comment", json!("a comment")),
        ("$comment", json!(["a"])),
        ("$id", json!("#name")),
        ("$id", json!("name")),
        ("$ref", json!("#/$defs/label")),
        ("additionalProperties", json!(true)),
        ("additionalProperties", json!(false)),
        ("required", json!([])),
        ("minProperties", json!(1)),
        ("maxProperties", json!(9.0)),
        ("dependentRequired", json!({ "a": ["b"] })),
        ("uniqueItems", json!(true)),
        ("unknownKeyword", json!({ "a": 1 })),
    ]
}

/// Calls `visit` on every reference `schema` declares: `refersTo` on a top-level property or on
/// the `items` of one, `ownerRefersTo` and `creatorRefersTo`, and every operand of a reference
/// expression among them.
fn for_each_reference(schema: &mut JsonValue, visit: &mut dyn FnMut(&mut JsonValue)) {
    fn with_operands(reference: Option<&mut JsonValue>, visit: &mut dyn FnMut(&mut JsonValue)) {
        let Some(reference) = reference.filter(|reference| reference.is_object()) else {
            return;
        };
        visit(reference);
        for combinator in ["anyOf", "allOf"] {
            for operand in reference
                .get_mut(combinator)
                .and_then(JsonValue::as_array_mut)
                .into_iter()
                .flatten()
            {
                with_operands(Some(operand), visit);
            }
        }
    }
    for keyword in ["ownerRefersTo", "creatorRefersTo"] {
        with_operands(schema.get_mut(keyword), visit);
    }
    for property in schema
        .get_mut("properties")
        .and_then(JsonValue::as_object_mut)
        .into_iter()
        .flat_map(|properties| properties.values_mut())
    {
        with_operands(property.get_mut("refersTo"), visit);
        with_operands(
            property
                .get_mut("items")
                .and_then(|items| items.get_mut("refersTo")),
            visit,
        );
    }
}

/// Every reference `schema` declares, in the order [`for_each_reference`] visits them.
fn references_of(schema: &JsonValue) -> Vec<&JsonValue> {
    fn with_operands<'a>(reference: &'a JsonValue, found: &mut Vec<&'a JsonValue>) {
        if !reference.is_object() {
            return;
        }
        found.push(reference);
        for combinator in ["anyOf", "allOf"] {
            for operand in reference[combinator].as_array().into_iter().flatten() {
                with_operands(operand, found);
            }
        }
    }
    let mut references = Vec::new();
    for keyword in ["ownerRefersTo", "creatorRefersTo"] {
        with_operands(&schema[keyword], &mut references);
    }
    for property in schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|properties| properties.values())
    {
        with_operands(&property["refersTo"], &mut references);
        with_operands(&property["items"]["refersTo"], &mut references);
    }
    references
}

/// Every entry of a `where` among the references `schema` declares.
fn where_entries_of(schema: &JsonValue) -> Vec<JsonValue> {
    references_of(schema)
        .iter()
        .flat_map(|reference| {
            reference["where"]
                .as_object()
                .into_iter()
                .flat_map(|entries| entries.values().cloned())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Every function a `findBy` among the references `schema` declares computes a key with.
fn find_by_functions_of(schema: &JsonValue) -> Vec<JsonValue> {
    references_of(schema)
        .iter()
        .flat_map(|reference| {
            reference["findBy"]
                .as_object()
                .into_iter()
                .flat_map(|entries| {
                    entries
                        .values()
                        .filter(|source| source.is_object())
                        .cloned()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The key of every condition and of every operation of the rules `schema` declares, under
/// `propertyConstraints`, `deleteConstraints`, `retractedWhen` and the entries of `immutable`.
/// The operands of a total are not looked into: they are names and a filter, whose keys are
/// properties and what it binds them to, none of them a condition or an operation.
fn rule_keys_of(schema: &JsonValue) -> Vec<&str> {
    fn keys<'a>(rule: &'a JsonValue, found: &mut Vec<&'a str>) {
        match rule {
            JsonValue::Object(entries) => {
                for (key, operand) in entries {
                    found.push(key.as_str());
                    if !matches!(key.as_str(), "countOf" | "sumOf") {
                        keys(operand, found);
                    }
                }
            }
            JsonValue::Array(operands) => operands.iter().for_each(|operand| keys(operand, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for keyword in ["propertyConstraints", "deleteConstraints"] {
        for rule in schema[keyword]
            .as_object()
            .into_iter()
            .flat_map(|rules| rules.values())
        {
            keys(rule, &mut found);
        }
    }
    keys(&schema["retractedWhen"], &mut found);
    for entry in schema["immutable"].as_array().into_iter().flatten() {
        keys(&entry["when"], &mut found);
    }
    found
}

/// A change to a reference, with what it does.
type ReferenceChange = (&'static str, fn(&mut JsonValue));

/// Applies `change` to the first slot `reference` requires of a document type the referring
/// document names, where it requires one.
fn slot_change(reference: &mut JsonValue, change: fn(&mut JsonValue)) {
    if let Some(slot) = reference
        .get_mut("documentTypeRequirements")
        .and_then(|requirements| requirements.get_mut("properties"))
        .and_then(JsonValue::as_object_mut)
        .and_then(|slots| slots.values_mut().next())
    {
        change(slot);
    }
}

/// Sets the condition of the first slot `reference` requires of a document type the referring
/// document names, where it requires one.
fn condition_change(reference: &mut JsonValue, condition: JsonValue) {
    if let Some(slot) = reference
        .get_mut("documentTypeRequirements")
        .and_then(|requirements| requirements.get_mut("properties"))
        .and_then(JsonValue::as_object_mut)
        .and_then(|slots| slots.values_mut().next())
    {
        slot["when"] = condition;
    }
}

/// The slots the references of `schema` require of a document type the referring document
/// names.
fn required_slots_of(schema: &JsonValue) -> Vec<JsonValue> {
    references_of(schema)
        .iter()
        .flat_map(|reference| {
            reference["documentTypeRequirements"]["properties"]
                .as_object()
                .into_iter()
                .flat_map(|slots| slots.values().cloned())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The key of every condition of a `when` among the references of `schema`, at any depth.
fn condition_keys_of(schema: &JsonValue) -> Vec<String> {
    fn keys(condition: &JsonValue, found: &mut Vec<String>) {
        for (key, operand) in condition.as_object().into_iter().flatten() {
            found.push(key.clone());
            match operand {
                JsonValue::Array(operands) => {
                    operands.iter().for_each(|operand| keys(operand, found))
                }
                operand => keys(operand, found),
            }
        }
    }
    let mut found = Vec::new();
    for reference in references_of(schema) {
        keys(&reference["documentTypeRequirements"]["when"], &mut found);
    }
    for slot in required_slots_of(schema) {
        keys(&slot["when"], &mut found);
    }
    found
}

/// Changes to a reference whose target the referring document names, as
/// [`reference_changes`] are to any reference: each acts on a reference that requires
/// something of the document type named, and leaves another as it is.
fn dynamic_reference_changes() -> Vec<ReferenceChange> {
    vec![
        // A target the referring document names
        ("of a kind that does not stay", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["type"] = json!("deletableDocument");
            }
        }),
        ("of either kind", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["type"] = json!(["permanentDocument", "moderatedDocument"]);
            }
        }),
        ("of one kind listed", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["type"] = json!(["permanentDocument"]);
            }
        }),
        ("of a kind listed that does not stay", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["type"] = json!(["permanentDocument", "deletableDocument"]);
            }
        }),
        ("named by the document with a condition", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["where"] = json!({ "$ownerId": "$ownerId" });
            }
        }),
        ("named by the document in part", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["documentType"] = json!("note");
            }
        }),
        ("named by one property of the document", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["documentType"] = reference["contractId"].clone();
            }
        }),
        ("named by a member of the document", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["documentType"] = json!("$self.target.kind");
            }
        }),
        ("requiring no slot", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["documentTypeRequirements"]["properties"] = json!({});
            }
        }),
        (
            "requiring a slot with a name that is no word",
            |reference| {
                if let Some(slots) = reference
                    .get_mut("documentTypeRequirements")
                    .and_then(|requirements| requirements.get_mut("properties"))
                    .and_then(JsonValue::as_object_mut)
                {
                    if let Some(slot) = slots.values().next().cloned() {
                        slots.insert("not a word".to_string(), slot);
                    }
                }
            },
        ),
        ("requiring a slot left out of require", |reference| {
            if let Some(slots) = reference
                .get_mut("documentTypeRequirements")
                .and_then(|requirements| requirements.get_mut("properties"))
                .and_then(JsonValue::as_object_mut)
            {
                slots.insert(
                    "spare".to_string(),
                    json!({ "name": "$any", "type": "string" }),
                );
            }
        }),
        ("requiring a slot no property names", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["documentTypeRequirements"]["require"] = json!("missing");
            }
        }),
        ("requiring one term", |reference| {
            if let Some(require) = reference
                .get_mut("documentTypeRequirements")
                .and_then(|requirements| requirements.get_mut("require"))
            {
                for combinator in ["anyOf", "allOf"] {
                    if let Some(terms) = require
                        .get_mut(combinator)
                        .and_then(JsonValue::as_array_mut)
                    {
                        terms.truncate(1);
                    }
                }
            }
        }),
        ("requiring a term twice", |reference| {
            if let Some(require) = reference
                .get_mut("documentTypeRequirements")
                .and_then(|requirements| requirements.get_mut("require"))
            {
                for combinator in ["anyOf", "allOf"] {
                    if let Some(terms) = require
                        .get_mut(combinator)
                        .and_then(JsonValue::as_array_mut)
                    {
                        if let Some(first) = terms.first().cloned() {
                            terms.push(first);
                        }
                    }
                }
            }
        }),
        ("requiring a combination inside its like", |reference| {
            if let Some(require) = reference
                .get_mut("documentTypeRequirements")
                .and_then(|requirements| requirements.get_mut("require"))
            {
                for combinator in ["anyOf", "allOf"] {
                    if let Some(terms) = require[combinator].as_array().cloned() {
                        require[combinator][0] = json!({ combinator: terms });
                    }
                }
            }
        }),
        ("requiring a slot twice in a group", |reference| {
            if let Some(require) = reference
                .get_mut("documentTypeRequirements")
                .and_then(|requirements| requirements.get_mut("require"))
            {
                for (combinator, other) in [("anyOf", "allOf"), ("allOf", "anyOf")] {
                    if let Some(first) = require[combinator]
                        .as_array()
                        .and_then(|terms| terms.iter().find(|term| term.is_string()).cloned())
                    {
                        require[combinator][0] = json!({ other: [first.clone(), first] });
                    }
                }
            }
        }),
        ("with a type condition on a property", |reference| {
            if reference["documentTypeRequirements"].is_object() {
                reference["documentTypeRequirements"]["when"] =
                    json!({ "equal": ["$property", { "const": "title" }] });
            }
        }),
        // The slots of such a target, each change on its first
        ("with a slot of any name", |reference| {
            slot_change(reference, |slot| {
                slot["name"] = json!("$any");
            })
        }),
        ("with a slot of a name that is no word", |reference| {
            slot_change(reference, |slot| {
                slot["name"] = json!("not a word");
            })
        }),
        ("with a slot named by a member", |reference| {
            slot_change(reference, |slot| {
                slot["name"] = json!("$self.target.name");
            })
        }),
        ("with a slot of a list", |reference| {
            slot_change(reference, |slot| {
                slot["type"] = json!("array");
                slot.as_object_mut().map(|keys| keys.remove("byteArray"));
            })
        }),
        ("with a slot of a string of bytes", |reference| {
            slot_change(reference, |slot| {
                slot["type"] = json!("string");
                slot["byteArray"] = json!(true);
            })
        }),
        ("with a slot of bounded integers", |reference| {
            slot_change(reference, |slot| {
                slot["type"] = json!("integer");
                slot.as_object_mut().map(|keys| keys.remove("byteArray"));
                slot["maxBytes"] = json!(8);
            })
        }),
        ("with a slot of no bytes", |reference| {
            slot_change(reference, |slot| {
                if slot["maxBytes"].is_u64() {
                    slot["maxBytes"] = json!(0);
                }
            })
        }),
        ("with a slot distinct from itself", |reference| {
            if let Some(slots) = reference
                .get_mut("documentTypeRequirements")
                .and_then(|requirements| requirements.get_mut("properties"))
                .and_then(JsonValue::as_object_mut)
            {
                if let Some((name, slot)) = slots.iter_mut().next() {
                    slot["distinctFrom"] = json!(name);
                }
            }
        }),
        ("with a slot distinct from two others", |reference| {
            let Some(requirements) = reference.get_mut("documentTypeRequirements") else {
                return;
            };
            let Some(slots) = requirements
                .get_mut("properties")
                .and_then(JsonValue::as_object_mut)
            else {
                return;
            };
            let Some(mut spare) = slots.values().next().cloned() else {
                return;
            };
            if let Some(keys) = spare.as_object_mut() {
                keys.remove("distinctFrom");
                keys.remove("when");
            }
            spare["name"] = json!("$any");
            slots.insert("spare".to_string(), spare.clone());
            slots.insert("spare2".to_string(), spare);
            let names: Vec<String> = slots.keys().cloned().collect();
            let Some((first, others)) = names.split_first() else {
                return;
            };
            slots[first.as_str()]["distinctFrom"] = json!(others);
            requirements["require"] = json!({ "allOf": names });
        }),
        ("with a slot distinct from no slot", |reference| {
            slot_change(reference, |slot| {
                slot["distinctFrom"] = json!("missing");
            })
        }),
        ("with a slot distinct from none", |reference| {
            slot_change(reference, |slot| {
                slot["distinctFrom"] = json!([]);
            })
        }),
        ("with a slot distinct from one twice", |reference| {
            slot_change(reference, |slot| {
                slot["distinctFrom"] = json!(["other", "other"]);
            })
        }),
        // The conditions of such a target, each change on the condition of its first slot
        ("when two literals are equal", |reference| {
            condition_change(
                reference,
                json!(
                    { "equal": [{ "const": "a" }, { "const": "b" }] }
                ),
            )
        }),
        ("when the kind is one there is none of", |reference| {
            condition_change(
                reference,
                json!(
                    { "notEqual": ["$kind", { "const": "deletableDocument" }] }
                ),
            )
        }),
        ("when the kind is permanent", |reference| {
            condition_change(
                reference,
                json!(
                    { "equal": [{ "const": "permanentDocument" }, "$kind"] }
                ),
            )
        }),
        ("when the name is an empty text", |reference| {
            condition_change(
                reference,
                json!(
                    { "equal": ["$property", { "const": "" }] }
                ),
            )
        }),
        ("when the name is among one", |reference| {
            condition_change(
                reference,
                json!(
                    { "in": ["$property", ["title"]] }
                ),
            )
        }),
        ("when the name is among one twice", |reference| {
            condition_change(
                reference,
                json!(
                    { "notIn": ["$property", ["title", "title"]] }
                ),
            )
        }),
        (
            "when the kind is among ones there are none of",
            |reference| {
                condition_change(
                    reference,
                    json!(
                        { "in": ["$kind", ["moderatedDocument", "deletableDocument"]] }
                    ),
                )
            },
        ),
        ("when the kind is among both", |reference| {
            condition_change(
                reference,
                json!(
                    { "in": ["$kind", ["permanentDocument", "moderatedDocument"]] }
                ),
            )
        }),
        ("when the name is among too many", |reference| {
            condition_change(
                reference,
                json!(
                    { "in": ["$property", (0..500).map(|name| format!("n{name}")).collect::<Vec<_>>()] }
                ),
            )
        }),
        ("when the team may not do what is no ability", |reference| {
            condition_change(
                reference,
                json!(
                    { "contains": ["$electedAbilities", { "const": "fly" }] }
                ),
            )
        }),
        ("when the team may do what the name says", |reference| {
            condition_change(
                reference,
                json!(
                    { "contains": ["$electedAbilities", "$property"] }
                ),
            )
        }),
        ("when the kept fields hold the kind", |reference| {
            condition_change(
                reference,
                json!(
                    { "contains": ["$moderatorAbilities.deleteKeepsFields", "$kind"] }
                ),
            )
        }),
        ("when the changeable fields hold the name", |reference| {
            condition_change(
                reference,
                json!(
                    { "contains": ["$moderatorAbilities.changeFields", "$property"] }
                ),
            )
        }),
        ("when the kept fields hold the name", |reference| {
            condition_change(
                reference,
                json!({ "contains": ["$moderatorAbilities.deleteKeepsFields", "$property"] }),
            )
        }),
        ("when all of too many hold", |reference| {
            condition_change(
                reference,
                json!({ "allOf": (0..300)
                    .map(|name| json!({ "equal": ["$property", { "const": format!("n{name}") }] }))
                    .collect::<Vec<_>>() }),
            )
        }),
        ("when not not", |reference| {
            condition_change(
                reference,
                json!(
                    { "not": { "not": { "present": "$moderatorAbilities.deleteWithin" } } }
                ),
            )
        }),
        ("when not among none", |reference| {
            condition_change(
                reference,
                json!(
                    { "not": { "notIn": ["$property", ["a", "b"]] } }
                ),
            )
        }),
        ("when any of one", |reference| {
            condition_change(
                reference,
                json!(
                    { "anyOf": [{ "present": "$moderatorAbilities.deleteWithin" }] }
                ),
            )
        }),
        ("when any of any", |reference| {
            condition_change(
                reference,
                json!(
                    { "anyOf": [
                        { "anyOf": [
                            { "present": "$moderatorAbilities.deleteWithin" },
                            { "absent": "$moderatorAbilities.deleteSettled" },
                        ] },
                        { "absent": "$moderatorAbilities.deleteSettled.approversPredateDocument" },
                    ] }
                ),
            )
        }),
        ("when all of one twice", |reference| {
            condition_change(
                reference,
                json!(
                    { "allOf": [
                        { "present": "$moderatorAbilities.deleteWithin" },
                        { "present": "$moderatorAbilities.deleteWithin" },
                    ] }
                ),
            )
        }),
        ("when one then another, or a third", |reference| {
            condition_change(
                reference,
                json!(
                    { "ifThenElse": [
                        { "present": "$moderatorAbilities.deleteWithin" },
                        { "absent": "$moderatorAbilities.deleteSettled" },
                        { "ifThen": [
                            { "equal": ["$kind", { "const": "moderatedDocument" }] },
                            { "notEqual": ["$property", { "const": "title" }] },
                        ] },
                    ] }
                ),
            )
        }),
    ]
}

/// Changes to a reference that break one of its rules, or bend it into another form it may
/// take: each is applied to one reference of a document type that builds.
fn reference_changes() -> Vec<ReferenceChange> {
    fn first_entry_mut(map: &mut JsonValue) -> Option<&mut JsonValue> {
        map.as_object_mut()?.values_mut().next()
    }
    vec![
        // What it refers to
        ("of no type", |reference| {
            reference.as_object_mut().map(|keys| keys.remove("type"));
        }),
        ("of two types", |reference| {
            reference["type"] = json!(["permanentDocument", "deletableDocument"]);
        }),
        ("to an identity", |reference| {
            reference["type"] = json!("identity")
        }),
        ("to a contract", |reference| {
            reference["type"] = json!("contract")
        }),
        ("to a token", |reference| reference["type"] = json!("token")),
        ("to a key", |reference| {
            reference["type"] = json!("identityPublicKey")
        }),
        ("to a permanent document", |reference| {
            reference["type"] = json!("permanentDocument")
        }),
        ("to a deletable document", |reference| {
            reference["type"] = json!("deletableDocument")
        }),
        ("to a moderated document", |reference| {
            reference["type"] = json!("moderatedDocument")
        }),
        ("of no document type", |reference| {
            reference
                .as_object_mut()
                .map(|keys| keys.remove("documentType"));
        }),
        ("of an unnamed document type", |reference| {
            reference["documentType"] = json!("")
        }),
        ("of a long document type", |reference| {
            reference["documentType"] = json!("t".repeat(65))
        }),
        ("of a contract that is no id", |reference| {
            reference["contractId"] = json!("not an id")
        }),
        ("of a contract by its bytes", |reference| {
            reference["contractId"] = json!(vec![7u8; 32])
        }),
        ("of a contract the document names", |reference| {
            reference["contractId"] = json!("$self.contract");
            reference["documentType"] = json!("$self.kind");
        }),
        // The keys of another kind of target
        ("with contract requirements", |reference| {
            reference["contractRequirements"] = json!({ "owner": "self" })
        }),
        ("with key requirements", |reference| {
            reference["keyRequirements"] = json!({ "purpose": "authentication" })
        }),
        ("with an unnamed key binding", |reference| {
            reference["keyRequirements"] = json!({ "boundTo": "" })
        }),
        ("with a key id property", |reference| {
            reference["keyIdProperty"] = json!("keyId")
        }),
        ("with an unnamed key id property", |reference| {
            reference["keyIdProperty"] = json!("")
        }),
        ("with an identity property", |reference| {
            reference["identityProperty"] = json!("$ownerId")
        }),
        ("with a system identity property", |reference| {
            reference["identityProperty"] = json!("$revision")
        }),
        ("to a key of an identity property", |reference| {
            *reference = json!({ "type": "identityPublicKey", "identityProperty": "$ownerId" });
        }),
        ("to a key for authentication", |reference| {
            *reference = json!({
                "type": "identityPublicKey",
                "keyIdProperty": "keyId",
                "keyRequirements": { "purpose": "authentication" },
            });
        }),
        ("to a key for encryption", |reference| {
            *reference = json!({
                "type": "identityPublicKey",
                "keyIdProperty": "keyId",
                "keyRequirements": { "purpose": "encryption" },
            });
        }),
        ("to a key for decryption", |reference| {
            *reference = json!({
                "type": "identityPublicKey",
                "keyIdProperty": "keyId",
                "keyRequirements": { "purpose": "decryption" },
            });
        }),
        ("to a key for transfers", |reference| {
            *reference = json!({
                "type": "identityPublicKey",
                "keyIdProperty": "keyId",
                "keyRequirements": { "purpose": "transfer" },
            });
        }),
        ("to a key for voting", |reference| {
            *reference = json!({
                "type": "identityPublicKey",
                "keyIdProperty": "keyId",
                "keyRequirements": { "purpose": "voting" },
            });
        }),
        ("to a key of an owner", |reference| {
            *reference = json!({
                "type": "identityPublicKey",
                "keyIdProperty": "keyId",
                "keyRequirements": { "purpose": "owner" },
            });
        }),
        ("in a list", |reference| {
            reference["inList"] = json!("members")
        }),
        ("in a list of a system property", |reference| {
            reference["inList"] = json!("$members")
        }),
        ("in a list found by its id", |reference| {
            reference["inList"] = json!("members");
            reference["findBy"] = json!({ "$id": "holder" });
        }),
        ("in a list found by the writer's id", |reference| {
            reference["inList"] = json!("members");
            reference["findBy"] = json!({ "$id": "$ownerId" });
        }),
        ("in a list compared by its id again", |reference| {
            reference["inList"] = json!("members");
            reference["findBy"] = json!({ "$id": "holder" });
            reference["where"] = json!({ "$id": "other" });
        }),
        ("in a list read twice", |reference| {
            reference["inList"] = json!("members");
            reference["findBy"] = json!({ "$id": "holder" });
            reference["where"] = json!({ "$ownerId": "holder" });
        }),
        ("consumed", |reference| reference["consume"] = json!(true)),
        ("consumed by its owner", |reference| {
            reference["consume"] = json!(true);
            reference["where"]["$ownerId"] = json!("$ownerId");
        }),
        ("aged", |reference| {
            reference["constraints"] = json!({ "minimumAgeBlocks": 3 })
        }),
        // Its conditions
        ("compared with nothing", |reference| {
            reference["where"] = json!({})
        }),
        ("compared with eleven properties", |reference| {
            reference["where"] = (0..11)
                .map(|property| (format!("p{property}"), json!(format!("q{property}"))))
                .collect::<serde_json::Map<_, _>>()
                .into();
        }),
        ("gated on the writer", |reference| {
            reference["where"]["gate"] = json!("$ownerId")
        }),
        ("gated on another than the writer", |reference| {
            reference["where"]["gate"] = json!({ "notEqual": "$ownerId" })
        }),
        ("compared by a system property", |reference| {
            reference["where"]["$revision"] = json!("count")
        }),
        ("compared with a system property", |reference| {
            reference["where"]["other"] = json!("$revision")
        }),
        ("compared with its own value", |reference| {
            reference["where"]["other"] = json!(".")
        }),
        ("compared with an unnamed property", |reference| {
            reference["where"]["other"] = json!("")
        }),
        ("compared twice with one property", |reference| {
            reference["where"]["one"] = json!("same");
            reference["where"]["two"] = json!("same");
        }),
        ("among values of two kinds", |reference| {
            reference["where"]["kind"] = json!({ "in": [1, "one"] })
        }),
        ("among a value twice", |reference| {
            reference["where"]["kind"] = json!({ "in": ["one", "one"] })
        }),
        ("among integers written two ways", |reference| {
            reference["where"]["kind"] = json!({ "in": [1, 1.0] })
        }),
        ("among booleans", |reference| {
            reference["where"]["kind"] = json!({ "in": [true, false] })
        }),
        ("with an identifier that holds", |reference| {
            reference["where"]["$ownerId"] = json!({ "contains": "members" })
        }),
        ("with an identifier that holds every one", |reference| {
            reference["where"]["$id"] = json!({ "containsAll": "members" })
        }),
        ("holding every one of the writer", |reference| {
            reference["where"]["members"] = json!({ "containsAll": "$ownerId" })
        }),
        ("with an identifier ordered", |reference| {
            reference["where"]["$id"] = json!({ "lessThan": "count" })
        }),
        ("ordered by the writer", |reference| {
            reference["where"]["rank"] = json!({ "lessThan": "$ownerId" })
        }),
        (
            "ordered by a system property that is no time",
            |reference| reference["where"]["rank"] = json!({ "lessThanOrEqual": "$revision" }),
        ),
        ("differing from a system property", |reference| {
            reference["where"]["rank"] = json!({ "notEqual": "$revision" })
        }),
        // How its document is found
        ("found by nothing", |reference| {
            reference["findBy"] = json!({})
        }),
        ("found by its id", |reference| {
            reference["findBy"] = json!({ "$id": "." })
        }),
        ("found by the writer alone", |reference| {
            reference["findBy"] = json!({ "$ownerId": "$ownerId" })
        }),
        ("found by its value twice", |reference| {
            reference["findBy"] = json!({ "one": ".", "two": "." })
        }),
        ("found by a system property", |reference| {
            reference["findBy"] = json!({ "one": ".", "two": "$revision" })
        }),
        ("found by an unnamed property", |reference| {
            reference["findBy"] = json!({ "one": ".", "two": "" })
        }),
        ("found by an unnamed key property", |reference| {
            reference["findBy"] = json!({ "": "." })
        }),
        ("found by five properties", |reference| {
            reference["findBy"] = json!({ "a": ".", "b": "b", "c": "c", "d": "d", "e": "e", "f": "f", "g": "g", "h": "h", "i": "i" })
        }),
        ("found by two computed keys", |reference| {
            let function = json!({ "function": "sys.hash.sha256d", "params": ["."] });
            reference["findBy"] = json!({ "one": function, "two": function });
        }),
        ("found by a computed system property", |reference| {
            reference["findBy"] =
                json!({ "$ownerId": { "function": "sys.hash.sha256d", "params": ["."] } })
        }),
        ("found by a key computed from nothing", |reference| {
            reference["findBy"] =
                json!({ "hash": { "function": "sys.hash.sha256d", "params": [] } })
        }),
        (
            "found by a key computed from a system property",
            |reference| {
                reference["findBy"] = json!({ "hash": { "function": "sys.hash.sha256d", "params": [".", "$revision"] } })
            },
        ),
        ("found by a key computed from an empty text", |reference| {
            reference["findBy"] = json!({
                "hash": { "function": "sys.hash.sha256d", "params": [".", { "const": "" }] }
            })
        }),
        (
            "found by a key computed from seventeen values",
            |reference| {
                reference["findBy"] = json!({
                    "hash": { "function": "sys.hash.sha256d", "params": vec!["."; 17] }
                })
            },
        ),
        ("found by a key of its value and the writer", |reference| {
            reference["findBy"] = json!({
                "hash": { "function": "sys.hash.sha256d", "params": [".", "$ownerId", { "const": "/" }, "label"] }
            })
        }),
        // The constraints on the document found
        ("constrained by nothing", |reference| {
            reference["constraints"] = json!({})
        }),
        ("aged zero blocks beside its key", |reference| {
            if reference["findBy"].is_object() {
                reference["constraints"] = json!({ "minimumAgeBlocks": 0 });
            }
        }),
        ("chosen first among a system property", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["among"] = json!("$ownerId");
            }
        }),
        ("chosen first by nothing", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["by"] = json!([]);
            }
        }),
        ("chosen first by a property twice", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["by"] = json!(["rank", { "rank": "desc" }]);
            }
        }),
        ("chosen first by its id before another", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["by"] = json!(["$id", "rank"]);
            }
        }),
        ("chosen first by its id against the order", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["by"] = json!([{ "rank": "desc" }, "$id"]);
            }
        }),
        ("chosen first by its id with the order", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["by"] = json!([{ "rank": "desc" }, { "$id": "desc" }]);
            }
        }),
        ("chosen first by what it is grouped by", |reference| {
            if let Some(choose_first) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
            {
                choose_first["by"] = json!([choose_first["among"].clone()]);
            }
        }),
        ("chosen first when a system property holds", |reference| {
            if let Some(valid_when) = reference
                .get_mut("constraints")
                .and_then(|constraints| constraints.get_mut("chooseFirst"))
                .and_then(|choose_first| choose_first.get_mut("validWhen"))
            {
                let function = first_entry_mut(valid_when).map(|function| function.take());
                *valid_when = json!({ "$ownerId": function });
            }
        }),
        // Its expression
        ("of one operand", |reference| {
            for combinator in ["anyOf", "allOf"] {
                if let Some(operands) = reference
                    .get_mut(combinator)
                    .and_then(JsonValue::as_array_mut)
                {
                    operands.truncate(1);
                }
            }
        }),
        ("of an expression with a key beside it", |reference| {
            if reference["anyOf"].is_array() || reference["allOf"].is_array() {
                reference["documentType"] = json!("note");
            }
        }),
        ("of an expression inside its like", |reference| {
            for combinator in ["anyOf", "allOf"] {
                if let Some(operands) = reference[combinator].as_array().cloned() {
                    reference[combinator][0] = json!({ combinator: operands });
                }
            }
        }),
        ("of an expression inside the other", |reference| {
            for (combinator, other) in [("anyOf", "allOf"), ("allOf", "anyOf")] {
                if let Some(operands) = reference[combinator].as_array().cloned() {
                    reference[combinator][0] = json!({ other: operands });
                }
            }
        }),
        ("made any of two", |reference| {
            let operand = reference.take();
            *reference = json!({ "anyOf": [operand.clone(), { "type": "identity" }] });
        }),
        ("made all of two", |reference| {
            let operand = reference.take();
            *reference = json!({ "allOf": [{ "type": "identity" }, operand] });
        }),
    ]
}

const ORDERINGS: [&str; 4] = [
    "greaterThan",
    "greaterThanOrEqual",
    "lessThan",
    "lessThanOrEqual",
];

/// `case` with `change` applied to its schema and its `$defs`, named after `what` was done.
pub(super) fn changed(case: &Case, what: &str, change: impl FnOnce(&mut JsonValue)) -> Case {
    let mut changed = case.clone();
    let mut target = json!({ "schema": changed.schema, "defs": changed.defs });
    change(&mut target);
    changed.schema = target["schema"].take();
    changed.defs = match target["defs"].take() {
        JsonValue::Null => None,
        defs => Some(defs),
    };
    changed.origin = format!("{} ({what})", case.origin);
    changed
}

/// The document type `case` compiles to, when it parses: what the parse made of the schema.
/// Two schemas that compile alike are not thereby both registered: registration also checks
/// the order of their objects' members ([`member_order_refused`]).
fn compiled(case: &Case) -> Option<DocumentTypeInSerializationFormat> {
    let document_type = case.parse(true)?.ok()?;
    let schema_defs = case.schema_defs()?;
    DocumentTypeInSerializationFormat::try_from_document_type(
        document_type.as_ref(),
        ContractSchemaDefinitions::of_schema_defs(schema_defs.as_ref()),
        PlatformVersion::latest(),
    )
    .ok()
}

/// Every schema `case` becomes by one change where registration reads loosely: an entry of
/// [`loosely_read_entries`] set on one of its objects, a number written in its other form (an
/// integer with a fraction of zero), or one value replaced by `null`. A number in its other
/// form compiles to what the integer did wherever registration takes it, read or not, so it
/// comes with the change that tells the two apart: the next integer at the same place.
fn loosely_changed(case: &Case) -> Vec<(Case, Option<Case>)> {
    let target = json!({ "schema": case.schema, "defs": case.defs });
    let mut found = Vec::new();
    paths(&target, &mut Vec::new(), &mut found);
    let entries = loosely_read_entries();
    let mut cases = Vec::new();
    for path in found.iter().filter(|path| !path.is_empty()) {
        let at = path
            .iter()
            .map(|segment| match segment {
                JsonValue::String(key) => key.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(".");
        let mut probe = target.clone();
        match at_path(&mut probe, path) {
            JsonValue::Object(_) => {
                for (key, value) in &entries {
                    let entry = changed(case, &format!("{key}: {value} at {at}"), |target| {
                        at_path(target, path)[*key] = value.clone();
                    });
                    cases.push((entry, None));
                }
            }
            JsonValue::Number(number) => {
                if let Some(integer) = number.as_i64() {
                    let float = changed(case, &format!("{integer}.0 at {at}"), |target| {
                        *at_path(target, path) = json!(integer as f64);
                    });
                    let next = changed(case, &format!("{} at {at}", integer + 1), |target| {
                        *at_path(target, path) = json!(integer + 1);
                    });
                    cases.push((float, Some(next)));
                }
            }
            _ => {}
        }
        let null = changed(case, &format!("null at {at}"), |target| {
            *at_path(target, path) = JsonValue::Null;
        });
        cases.push((null, None));
    }
    cases
}

/// The typed definition reads every document type registration admits, and writes its schema
/// back: over the document types written for these tests, which use every keyword, and over
/// changes generated on them and on the corpus, of which registration still admits some.
#[test]
fn should_read_as_a_typed_definition_every_document_type_registration_admits() {
    let values = generated_values();
    let written = written_cases();
    let mut rng = StdRng::seed_from_u64(16);
    let mut cases = written.clone();
    cases.extend(written.iter().flat_map(|case| {
        (0..300)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let corpus = corpus_cases();
    cases.extend(corpus.iter().flat_map(|case| {
        (0..2)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let (registered, differences) = definition_differences(&cases);
    assert!(
        differences.is_empty(),
        "{} kinds of difference over {registered} registered of {} cases:\n{}",
        differences.len(),
        cases.len(),
        differences.join("\n")
    );
    // Enough of the generated changes register for the comparison to mean something
    assert!(registered > written.len() + 300, "{registered}");
}

/// The contract between the typed definition and registration, held on one change at a time:
/// each entry of [`loosely_read_entries`] set on every object of the written document types and
/// their `$defs`, every integer written with a fraction of zero, every value replaced by `null`.
///
/// Where registration admits the changed schema, the definition reads it and writes it back,
/// with one exception: a change at a place registration checks for its shape and reads no
/// further. An entry of a `$defs` no property refers to, a keyword beside a `$ref`: the schema
/// check takes a value of the right kind there (any string for a `format`, a length written
/// with a fraction), nothing compiles it, and the definition holds it to the grammar all the
/// same, so that what it carries is the grammar and nothing else.
///
/// Registration read no further when nothing of it depends on the value: the document type
/// compiles to what it compiled to before the change. A number written in its other form
/// compiles alike read or not, so there the next integer at the same place decides: registration
/// read the place when that one compiles to another document type, or is refused, by the parse
/// or by the order of an object's members, which reads every member's `position`.
#[test]
fn should_read_as_a_typed_definition_every_change_registration_reads() {
    let mut registered = 0;
    let mut unread = 0;
    let mut differences: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for case in written_cases() {
        let before =
            compiled(&case).unwrap_or_else(|| panic!("{}: expected it to compile", case.origin));
        for (changed, telling) in loosely_changed(&case) {
            let Some(after) = compiled(&changed) else {
                continue;
            };
            if member_order_refused(&changed) {
                continue;
            }
            registered += 1;
            let Some(difference) = definition_difference(&changed) else {
                continue;
            };
            let read = match &telling {
                None => after != before,
                Some(telling) => {
                    compiled(telling).as_ref() != Some(&before) || member_order_refused(telling)
                }
            };
            if !read {
                unread += 1;
                continue;
            }
            // The same difference at every place it shows: grouped by what the reader says
            let kind = difference
                .rsplit(": ")
                .next()
                .unwrap_or_default()
                .to_string();
            differences.entry(kind).or_insert((0, difference)).0 += 1;
        }
    }
    assert!(
        differences.is_empty(),
        "{} kinds of difference over {registered} registered changes:\n{}",
        differences.len(),
        differences
            .values()
            .map(|(count, first)| format!("{count} x {first}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    // Enough changes register, and enough of those are ones registration does not read, for
    // both halves of the contract to be exercised
    assert!(registered > 1000, "{registered}");
    assert!(unread > 20, "{unread}");
}

/// Why `read`, a definition read from a schema, is not the definition the schema it writes back
/// to reads as: `None` when it is.
fn definition_round_trip_difference(
    read: &DocumentTypeDefinition,
    platform_version: &PlatformVersion,
) -> Option<String> {
    let written = match read.to_schema(platform_version) {
        Ok(written) => written,
        Err(error) => return Some(format!("not written: {error}")),
    };
    match DocumentTypeDefinition::try_from_schema(&written, platform_version) {
        Ok(again) if again == *read => None,
        Ok(_) => Some("written back, and read as another definition".to_string()),
        Err(error) => Some(format!("written back, and not read again: {error}")),
    }
}

/// [`definition_round_trip_difference`] for a contract's `$defs`.
fn definitions_round_trip_difference(
    read: &SchemaDefinitions,
    platform_version: &PlatformVersion,
) -> Option<String> {
    let written = match read.to_schema_defs(platform_version) {
        Ok(written) => written,
        Err(error) => return Some(format!("`$defs` not written: {error}")),
    };
    match SchemaDefinitions::try_from_schema_defs(&written, platform_version) {
        Ok(again) if again == *read => None,
        Ok(_) => Some("`$defs` written back, and read as other definitions".to_string()),
        Err(error) => Some(format!("`$defs` written back, and not read again: {error}")),
    }
}

/// A definition read from a schema, written back and read again, is the definition it was: on
/// the written document types, the corpus and the changes generated on both, wherever a schema
/// reads as a definition, registered or not. Proof verification relies on it: a contract
/// stored from definitions keeps the schemas they write back to, and must give the same
/// definitions back.
#[test]
fn should_read_the_definition_a_schema_reads_as_from_the_schema_it_writes_back() {
    let platform_version = PlatformVersion::latest();
    let values = generated_values();
    let written = written_cases();
    let mut rng = StdRng::seed_from_u64(17);
    let mut cases = written.clone();
    cases.extend(written.iter().flat_map(|case| {
        (0..300)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let corpus = corpus_cases();
    cases.extend(corpus.iter().cloned());
    cases.extend(corpus.iter().flat_map(|case| {
        (0..2)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let (mut read, mut defs_read) = (0, 0);
    // Each kind of difference once, with how many cases show it and the smallest of them
    let mut differences: BTreeMap<String, (usize, usize, String)> = BTreeMap::new();
    let mut record = |case: &Case, difference: String| {
        let size = case.schema.to_string().len()
            + case.defs.as_ref().map_or(0, |defs| defs.to_string().len());
        let kind: String = difference.chars().filter(|c| !c.is_ascii_digit()).collect();
        let example = format!(
            "{}: {difference}\nschema: {}\n$defs: {}",
            case.origin,
            case.schema,
            case.defs.clone().unwrap_or(JsonValue::Null)
        );
        let entry = differences
            .entry(kind)
            .or_insert((0, usize::MAX, String::new()));
        entry.0 += 1;
        if size < entry.1 {
            entry.1 = size;
            entry.2 = example;
        }
    };
    for case in &cases {
        // As a client of protocol version 16 writes it, each integer type named
        let case = &case.naming_integer_types();
        let schema = Value::from(case.schema.clone());
        if let Ok(definition) = DocumentTypeDefinition::try_from_schema(&schema, platform_version) {
            read += 1;
            if let Some(difference) =
                definition_round_trip_difference(&definition, platform_version)
            {
                record(case, difference);
            }
        }
        if let Some(Some(schema_defs)) = case.schema_defs() {
            if let Ok(definitions) =
                SchemaDefinitions::try_from_schema_defs(&schema_defs, platform_version)
            {
                defs_read += 1;
                if let Some(difference) =
                    definitions_round_trip_difference(&definitions, platform_version)
                {
                    record(case, difference);
                }
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} kinds of difference over {read} definitions and {defs_read} `$defs` read of {} \
         cases:\n{}",
        differences.len(),
        cases.len(),
        differences
            .values()
            .map(|(count, _, smallest)| format!("{count} x, the smallest: {smallest}"))
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    // The corpus reads whole, and enough of the generated changes read for the comparison to
    // mean something
    // 2,449 definitions and 2,390 `$defs` of 7,218 cases when this was written
    assert!(read > corpus.len() + written.len() + 500, "{read}");
    assert!(defs_read > 1000, "{defs_read}");
}

/// A `contains` and the schema of a system property are the two places registration reads a
/// schema and passes over the keys it does not know. The definition has no place for them: it
/// refuses the schema, and so reads less than registration admits there, by intent.
#[test]
fn should_refuse_as_a_typed_definition_a_key_registration_passes_over() {
    let platform_version = PlatformVersion::latest();
    let case = written_cases()
        .into_iter()
        .find(|case| case.name == "profile")
        .expect("expected the profile type");
    for (what, change) in [
        (
            "an unknown key in a `contains`",
            Box::new(|schema: &mut JsonValue| {
                schema["properties"]["tags"]["contains"] =
                    json!({ "type": "string", "title": "a tag" });
            }) as Box<dyn Fn(&mut JsonValue)>,
        ),
        (
            "an unknown key in the schema of a system property",
            Box::new(|schema: &mut JsonValue| {
                schema["properties"]["$createdAt"] =
                    json!({ "type": "integer", "title": "when", "position": 8 });
            }),
        ),
    ] {
        let mut changed = case.clone();
        change(&mut changed.schema);
        let registered = changed.parse(true);
        assert!(
            matches!(registered, Some(Ok(_))),
            "{what}: expected registration to admit it: {registered:?}"
        );
        let error = DocumentTypeDefinition::try_from_schema(
            &Value::from(changed.schema.clone()),
            platform_version,
        )
        .expect_err(what)
        .to_string();
        assert!(error.contains("unknown field `title`"), "{what}: {error}");
    }
}

/// Every `$ref` the properties of `case` declare, where a definition holds them: of each
/// property of its schema and of its `$defs`, and of their members, `items` and `contains`, at
/// any depth. A `$ref` written inside a literal is no `$ref` of a property.
fn property_refs(case: &Case) -> Vec<String> {
    fn of_property(property: &JsonValue, found: &mut Vec<String>) {
        if let Some(reference) = property["$ref"].as_str() {
            found.push(reference.to_string());
        }
        for below in ["items", "contains"] {
            if property[below].is_object() {
                of_property(&property[below], found);
            }
        }
        of_properties(&property["properties"], found);
    }
    fn of_properties(properties: &JsonValue, found: &mut Vec<String>) {
        for property in properties
            .as_object()
            .into_iter()
            .flat_map(|properties| properties.values())
        {
            of_property(property, found);
        }
    }
    let mut found = Vec::new();
    of_properties(&case.schema["properties"], &mut found);
    if let Some(defs) = &case.defs {
        of_properties(defs, &mut found);
    }
    found
}

/// Whether `case` declares a `$ref` that names no definition of the contract
/// (`#/$defs/<name>`): its schema may hold one, its definition may not. Registration refuses
/// it wherever it is declared.
fn holds_a_ref_naming_no_definition(case: &Case) -> bool {
    property_refs(case)
        .iter()
        .any(|reference| referred_definition_name(reference).is_none())
}

/// Whether a reader of `case` meets a `$ref` that names no definition of the contract, reading
/// the properties of its schema and following each `$ref` naming a definition into it: the
/// builder of the validator, which reads every schema of a property (`by_the_validator`), or
/// the walk of the properties, which reads an object's members and, beside a `$ref`, only the
/// schema it names. A `$ref` neither reads, in a definition nothing refers to say, is read by
/// registration alone.
fn reads_a_ref_naming_no_definition(case: &Case, by_the_validator: bool) -> bool {
    fn read(
        property: &JsonValue,
        defs: &JsonValue,
        by_the_validator: bool,
        followed: &mut Vec<String>,
    ) -> bool {
        let mut entered = None;
        if let Some(reference) = property["$ref"].as_str() {
            match referred_definition_name(reference) {
                None => return true,
                // A definition already on the way is a cycle, which both refuse alike
                Some(name) if followed.iter().any(|on_the_way| on_the_way == name) => return false,
                Some(name) => {
                    followed.push(name.to_string());
                    entered = Some(&defs[name]);
                }
            }
        }
        let mut found = false;
        if let Some(definition) = entered {
            // The validator builds the schema a `$ref` names as a schema, a `$ref` of its own
            // included. The walk of the properties resolves the one `$ref` of a property: it
            // reads the members of the schema it names, and not a `$ref` that schema holds
            found = if by_the_validator {
                read(definition, defs, by_the_validator, followed)
            } else {
                read_members(definition, defs, by_the_validator, followed)
            };
            followed.pop();
            if !by_the_validator {
                return found;
            }
        }
        if by_the_validator {
            for below in ["items", "contains"] {
                found = found
                    || (property[below].is_object()
                        && read(&property[below], defs, by_the_validator, followed));
            }
        }
        found || read_members(property, defs, by_the_validator, followed)
    }
    fn read_members(
        schema: &JsonValue,
        defs: &JsonValue,
        by_the_validator: bool,
        followed: &mut Vec<String>,
    ) -> bool {
        schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(|members| members.values())
            .any(|member| read(member, defs, by_the_validator, followed))
    }
    let defs = case.defs.clone().unwrap_or(JsonValue::Null);
    case.schema["properties"]
        .as_object()
        .into_iter()
        .flat_map(|properties| properties.values())
        .any(|property| read(property, &defs, by_the_validator, &mut Vec::new()))
}

/// Whether `refusal`, of a definition registered with `full_validation` or without, is the
/// refusal of a `$ref` that names no definition of the contract: the definition's error at the
/// `$ref` under full validation, the walk of the properties' otherwise.
fn refused_for_a_ref_naming_no_definition(refusal: &ProtocolError, full_validation: bool) -> bool {
    if full_validation {
        matches!(
            consensus_error(refusal),
            Some(ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(error)))
                if error.path().ends_with("$ref")
        )
    } else {
        refusal
            .to_string()
            .contains("does not name a definition of the contract")
    }
}

/// `case`, which declares a `$ref` naming no definition of the contract, registered from its
/// definition: `None` where its schema does not read as a definition, `Ok` with the refusal,
/// and `Err` saying it built, which a definition holding such a `$ref` may not.
fn refused_from_its_definition(
    case: &Case,
    full_validation: bool,
) -> Option<Result<ProtocolError, String>> {
    // As a client of protocol version 16 writes it, each integer type named
    let case = &case.naming_integer_types();
    let platform_version = PlatformVersion::latest();
    let schema_defs = case.schema_defs()?;
    let definition = DocumentTypeDefinition::try_from_schema(
        &Value::from(case.schema.clone()),
        platform_version,
    )
    .ok()?;
    let definitions = match &schema_defs {
        Some(schema_defs) => {
            Some(SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version).ok()?)
        }
        None => None,
    };
    Some(
        match DocumentType::try_from_definition(
            case.contract_id,
            1,
            case.config.version(),
            &case.name,
            &definition,
            definitions.as_ref(),
            &case.tokens,
            &case.config,
            full_validation,
            ContestedPatterns::CompiledOnBuild,
            &mut vec![],
            platform_version,
        ) {
            Ok(_) => Err(format!(
                "{}: built from its definition, which holds a `$ref` naming no definition of \
                 the contract (full validation: {full_validation})",
                case.origin
            )),
            Err(refusal) => Ok(refusal),
        },
    )
}

/// How `case` builds from its typed definition against how it builds from its schema, where the
/// schema reads as a definition: `None` where it does not, and then whether both built, with the
/// difference between them if there is one. Built both ways, the document types compile alike;
/// refused one way, the case is refused the other. Which rule refuses the author's schema first
/// is not compared, since a definition writes its keywords in the order of the grammar and a
/// schema holds them in its author's: the refusal of the definition is the refusal of the schema
/// the definition writes back to, which holds them in the definition's order.
fn built_both_ways(case: &Case, full_validation: bool) -> Option<(bool, Option<String>)> {
    // As a client of protocol version 16 writes it, each integer type named
    let case = &case.naming_integer_types();
    let platform_version = PlatformVersion::latest();
    let origin = &case.origin;
    let schema_defs = case.schema_defs()?;
    let schema = Value::from(case.schema.clone());
    let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version).ok()?;
    let definitions = match &schema_defs {
        Some(schema_defs) => {
            Some(SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version).ok()?)
        }
        None => None,
    };
    let from_schema = DocumentType::try_from_schema(
        case.contract_id,
        1,
        case.config.version(),
        &case.name,
        schema,
        schema_defs.as_ref(),
        &case.tokens,
        &case.config,
        full_validation,
        &mut vec![],
        platform_version,
    );
    let from_definition = DocumentType::try_from_definition(
        case.contract_id,
        1,
        case.config.version(),
        &case.name,
        &definition,
        definitions.as_ref(),
        &case.tokens,
        &case.config,
        full_validation,
        ContestedPatterns::CompiledOnBuild,
        &mut vec![],
        platform_version,
    );
    let compiled = |document_type: &DocumentType| {
        DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            ContractSchemaDefinitions::of_schema_defs(schema_defs.as_ref()),
            platform_version,
        )
        .unwrap_or_else(|error| {
            panic!("{origin} does not compile (full validation: {full_validation}): {error}")
        })
    };
    Some(match (from_schema, from_definition) {
        (Ok(from_schema), Ok(from_definition)) => (
            true,
            (compiled(&from_schema) != compiled(&from_definition)).then(|| {
                format!("{origin}: its definition builds another document type than its schema")
            }),
        ),
        (Err(_), Err(from_definition)) => (
            false,
            match verdict_on_the_written_schema(
                case,
                &definition,
                definitions.as_ref(),
                full_validation,
            ) {
                // The definition is refused for not writing back
                WrittenSchema::NotWritten => None,
                WrittenSchema::Builds => Some(format!(
                    "{origin}: refused from its definition, where the schema it writes back to \
                     builds: {from_definition}"
                )),
                // The schema check refuses a definition with an error of its own, and says
                // where by the definition's keywords: there the two agree on the verdict
                WrittenSchema::Refused(from_written)
                    if refused_by_the_schema_check(&from_written)
                        && refused_as_a_definition(&from_definition) =>
                {
                    None
                }
                WrittenSchema::Refused(from_written) => {
                    (from_written.to_string() != from_definition.to_string()).then(|| {
                        format!(
                            "{origin}: refused from its definition with another refusal than from \
                         the schema it writes back to: {from_definition}, where the schema is \
                         refused with: {from_written}"
                        )
                    })
                }
            },
        ),
        (Ok(_), Err(error)) => (
            false,
            Some(format!(
                "{origin}: built from its schema, refused from its definition: {error}"
            )),
        ),
        (Err(error), Ok(_)) => (
            false,
            Some(format!(
                "{origin}: built from its definition, refused from its schema: {error}"
            )),
        ),
    })
}

/// What registration makes of the schema a definition writes back to.
enum WrittenSchema {
    /// The definition, or the definitions of its contract, do not write back.
    NotWritten,
    /// The schema builds a document type.
    Builds,
    /// The schema is refused, with this refusal.
    Refused(Box<ProtocolError>),
}

/// Whether `refusal` is the schema check's, of a schema.
fn refused_by_the_schema_check(refusal: &ProtocolError) -> bool {
    matches!(
        refusal,
        ProtocolError::ConsensusError(error)
            if matches!(**error, ConsensusError::BasicError(BasicError::JsonSchemaError(_)))
    )
}

/// Whether `refusal` is the schema check's, of a definition.
fn refused_as_a_definition(refusal: &ProtocolError) -> bool {
    matches!(
        refusal,
        ProtocolError::ConsensusError(error)
            if matches!(
                **error,
                ConsensusError::BasicError(BasicError::InvalidDocumentTypeDefinitionError(_))
            )
    )
}

/// What becomes of the schema `definition` writes back to, with the `$defs` `definitions`
/// write back to.
fn verdict_on_the_written_schema(
    case: &Case,
    definition: &DocumentTypeDefinition,
    definitions: Option<&SchemaDefinitions>,
    full_validation: bool,
) -> WrittenSchema {
    let platform_version = PlatformVersion::latest();
    let Ok(schema) = definition.to_schema(platform_version) else {
        return WrittenSchema::NotWritten;
    };
    let schema_defs =
        match definitions.map(|definitions| definitions.to_schema_defs(platform_version)) {
            Some(Ok(schema_defs)) => Some(schema_defs),
            Some(Err(_)) => return WrittenSchema::NotWritten,
            None => None,
        };
    match DocumentType::try_from_schema(
        case.contract_id,
        1,
        case.config.version(),
        &case.name,
        schema,
        schema_defs.as_ref(),
        &case.tokens,
        &case.config,
        full_validation,
        &mut vec![],
        platform_version,
    ) {
        Ok(_) => WrittenSchema::Builds,
        Err(error) => WrittenSchema::Refused(Box::new(error)),
    }
}

/// The cases a document type built from its definition is compared on: the written document
/// types, the corpus and schemas generated from both, and changes made to declare what none of
/// them does or to be refused.
pub(super) struct DefinitionCases {
    pub(super) cases: Vec<Case>,
    written: Vec<Case>,
    /// The case read as a contract holds it alone, and not registered.
    pub(super) read_as_held_alone: String,
}

pub(super) fn definition_cases() -> DefinitionCases {
    let values = generated_values();
    let written = written_cases();
    let mut rng = StdRng::seed_from_u64(16);
    let mut cases = written.clone();
    cases.extend(written.iter().flat_map(|case| {
        (0..300)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let corpus = corpus_cases();
    cases.extend(corpus.iter().cloned());
    cases.extend(corpus.iter().flat_map(|case| {
        (0..2)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    // No written document type that builds keeps a history it lets be erased, or is deleted
    // only when consumed: each of them made to
    cases.extend(written.iter().flat_map(|case| {
        [
            changed(case, "erasable", |target| {
                target["schema"]["documentsKeepHistory"] = json!(true);
                target["schema"]["canBeDeleted"] = json!(true);
                target["schema"]["canBeErased"] = json!(true);
            }),
            changed(case, "deleted only when consumed", |target| {
                target["schema"]["canBeDeleted"] = json!("onlyWhenConsumed");
            }),
        ]
    }));

    // And the aggregate and moderator keywords no written document type declares
    let named = |name: &str| {
        written
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| panic!("expected a written document type {name}"))
    };
    // Each kind of history kept on its own, so that one flag is not read for another
    cases.extend(
        [
            "keepsTransferHistory",
            "keepsPurchaseHistory",
            "keepsPricingHistory",
        ]
        .map(|keyword| {
            changed(named("profile"), keyword, |target| {
                for other in [
                    "keepsTransferHistory",
                    "keepsPurchaseHistory",
                    "keepsPricingHistory",
                ] {
                    target["schema"][other] = json!(other == keyword);
                }
            })
        }),
    );
    cases.extend([
        changed(named("summed"), "counted over a range", |target| {
            target["schema"]["rangeCountable"] = json!(true);
        }),
        changed(named("summed"), "averaged", |target| {
            let schema = target["schema"]
                .as_object_mut()
                .expect("expected a schema object");
            for keyword in ["documentsCountable", "documentsSummable", "rangeSummable"] {
                schema.remove(keyword);
            }
            schema.insert("documentsAverageable".to_string(), json!("amount"));
            schema.insert("rangeAverageable".to_string(), json!(true));
        }),
        changed(named("profile"), "private", |target| {
            target["schema"] = json!({
                "type": "object",
                "private": { "entrySize": 704 },
                "documentsMutable": false,
                "canBeDeleted": false,
                "properties": {
                    "accountReference": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 4_294_967_295u64,
                        "position": 0,
                    },
                    "encryptedPublicKey": {
                        "type": "array",
                        "byteArray": true,
                        "minItems": 96,
                        "maxItems": 96,
                        "position": 1,
                    },
                },
                "required": ["accountReference", "encryptedPublicKey"],
                "additionalProperties": false,
            });
        }),
        changed(named("profile"), "integers of several widths", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len()) as u64;
            let integers = [
                ("capped", json!({ "type": "integer", "maximum": 300 })),
                (
                    "small",
                    json!({ "type": "integer", "minimum": -100, "maximum": 100 }),
                ),
                (
                    "wide",
                    json!({ "type": "integer", "minimum": -70000, "maximum": 70000 }),
                ),
                ("floor", json!({ "type": "integer", "minimum": -1 })),
                (
                    "listed",
                    json!({ "type": "integer", "enum": [1, 2, 70000] }),
                ),
                ("signed", json!({ "type": "integer", "enum": [-1, 0, 1] })),
                ("free", json!({ "type": "integer" })),
            ];
            for (offset, (name, mut integer)) in integers.into_iter().enumerate() {
                integer["position"] = json!(next + offset as u64);
                target["schema"]["properties"][name] = integer;
            }
        }),
        changed(named("profile"), "typed arrays", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len()) as u64;
            let arrays = [
                (
                    "scores",
                    json!({
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "uniqueItems": true,
                        "items": { "type": "integer", "minimum": 1, "maximum": 300 },
                    }),
                ),
                (
                    "grades",
                    json!({
                        "type": "array",
                        "maxItems": 3,
                        "items": { "type": "integer", "enum": [1, 5, 10] },
                    }),
                ),
                (
                    "levels",
                    json!({
                        "type": "array",
                        "maxItems": 3,
                        "items": { "type": "string", "maxLength": 8, "enum": ["low", "high"] },
                    }),
                ),
                (
                    "friends",
                    json!({
                        "type": "array",
                        "maxItems": 5,
                        "items": identifier_property(0)
                            .as_object()
                            .map(|identifier| {
                                let mut identifier = identifier.clone();
                                identifier.remove("position");
                                JsonValue::Object(identifier)
                            })
                            .expect("expected an identifier schema"),
                    }),
                ),
            ];
            for (offset, (name, mut array)) in arrays.into_iter().enumerate() {
                array["position"] = json!(next + offset as u64);
                target["schema"]["properties"][name] = array;
            }
        }),
        changed(named("profile"), "bounded and distinct", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len()) as u64;
            let identifier = || {
                let mut identifier = identifier_property(0);
                identifier
                    .as_object_mut()
                    .expect("expected an identifier schema")
                    .remove("position");
                identifier
            };
            let mut other = identifier();
            other["distinctFrom"] = json!("$ownerId");
            let mut others = identifier();
            others["distinctFrom"] = json!("$ownerId");
            let properties = [
                (
                    "motto",
                    json!({ "type": "string", "minLength": 2, "maxLength": 20, "maxBytes": 40 }),
                ),
                (
                    "mottos",
                    json!({
                        "type": "array",
                        "maxItems": 3,
                        "items": { "type": "string", "maxLength": 20, "maxBytes": 60 },
                    }),
                ),
                ("other", other),
                (
                    "others",
                    json!({ "type": "array", "maxItems": 3, "items": others }),
                ),
            ];
            for (offset, (name, mut property)) in properties.into_iter().enumerate() {
                property["position"] = json!(next + offset as u64);
                target["schema"]["properties"][name] = property;
            }
        }),
        changed(named("profile"), "an object two down", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len());
            target["schema"]["properties"]["deep"] = json!({
                "type": "object",
                "properties": {
                    "inner": {
                        "type": "object",
                        "properties": {
                            "leaf": { "type": "string", "maxLength": 10, "position": 0 },
                            "other": { "type": "string", "maxLength": 10, "position": 1 },
                        },
                        "required": ["leaf"],
                        "additionalProperties": false,
                        "position": 0,
                    },
                },
                "required": ["inner"],
                "additionalProperties": false,
                "position": next,
            });
        }),
        // `requiredSince` on a member, and on what a `$ref` refers to: a definition of the
        // contract, a member of one, and another property of the type
        changed(named("profile"), "a member required since", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len());
            target["schema"]["properties"]["versioned"] = json!({
                "type": "object",
                "properties": {
                    "since": {
                        "type": "string",
                        "maxLength": 10,
                        "requiredSince": 2,
                        "position": 0,
                    },
                },
                "required": ["since"],
                "additionalProperties": false,
                "position": next,
            });
        }),
        changed(named("profile"), "referring to definitions", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len()) as u64;
            if !target["defs"].is_object() {
                target["defs"] = json!({});
            }
            target["defs"]["stamp"] =
                json!({ "type": "string", "maxLength": 10, "requiredSince": 2 });
            target["defs"]["box"] = json!({
                "type": "object",
                "properties": {
                    "inner": {
                        "type": "string",
                        "maxLength": 10,
                        "requiredSince": 3,
                        "position": 0,
                    },
                },
                "additionalProperties": false,
            });
            target["schema"]["properties"]["stamped"] =
                json!({ "$ref": "#/$defs/stamp", "position": next });
            target["schema"]["properties"]["boxed"] =
                json!({ "$ref": "#/$defs/box/properties/inner", "position": next + 1 });
            let mut required = target["schema"]["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            required.extend([json!("stamped"), json!("boxed")]);
            target["schema"]["required"] = json!(required);
        }),
        // The same with every `$ref` naming a definition of the contract: the one form a
        // definition holds
        changed(
            named("profile"),
            "referring to definitions alone",
            |target| {
                let next = target["schema"]["properties"]
                    .as_object()
                    .map_or(0, |properties| properties.len()) as u64;
                if !target["defs"].is_object() {
                    target["defs"] = json!({});
                }
                target["defs"]["stamp"] =
                    json!({ "type": "string", "maxLength": 10, "requiredSince": 2 });
                target["defs"]["box"] = json!({
                    "type": "object",
                    "properties": {
                        "inner": { "type": "string", "maxLength": 10, "position": 0 },
                    },
                    "additionalProperties": false,
                });
                target["schema"]["properties"]["stamped"] =
                    json!({ "$ref": "#/$defs/stamp", "position": next });
                target["schema"]["properties"]["boxed"] =
                    json!({ "$ref": "#/$defs/box", "position": next + 1 });
                let mut required = target["schema"]["required"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                required.extend([json!("stamped"), json!("boxed")]);
                target["schema"]["required"] = json!(required);
            },
        ),
        changed(named("constrained"), "referring to a property", |target| {
            let next = target["schema"]["properties"]
                .as_object()
                .map_or(0, |properties| properties.len());
            target["schema"]["properties"]["again"] =
                json!({ "$ref": "#/properties/late", "position": next });
            let mut required = target["schema"]["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            required.push(json!("again"));
            target["schema"]["required"] = json!(required);
        }),
        changed(named("constrained"), "two conditions", |target| {
            target["schema"]["immutable"] = json!([
                { "property": "text", "when": { "absent": "locked" } },
                { "property": "price", "when": { "present": "locked" } },
            ]);
        }),
        changed(named("fees"), "every action priced", |target| {
            target["schema"]["documentsMutable"] = json!(true);
            target["schema"]["canBeDeleted"] = json!(true);
            target["schema"]["transferable"] = json!(1);
            target["schema"]["tradeMode"] = json!(1);
            target["schema"]["actionFees"] = json!({
                "pricing": "fixed",
                "create": { "owner": 1 },
                "replace": { "owner": 2 },
                "delete": { "owner": 3 },
                "transfer": { "owner": 4 },
                "update_price": { "owner": 5 },
                "purchase": { "owner": 6 },
            });
            let cost = |amount: u64, paid_by: u64, optional: bool| {
                json!({
                    "contractId": vec![7; 32],
                    "tokenPosition": amount,
                    "amount": amount * 10,
                    "gasFeesPaidBy": paid_by,
                    "optional": optional,
                })
            };
            target["schema"]["tokenCost"] = json!({
                "create": cost(1, 0, false),
                "replace": cost(2, 1, false),
                "delete": cost(3, 2, false),
                "transfer": cost(4, 0, true),
                "update_price": cost(5, 1, false),
                "purchase": cost(6, 2, true),
            });
        }),
        changed(named("moderated"), "keeping no record", |target| {
            let abilities = target["schema"]["moderatorAbilities"]
                .as_object_mut()
                .expect("expected the abilities");
            abilities.remove("deleteKeepsFields");
            abilities.insert("deleteKeepsRecord".to_string(), json!(false));
        }),
        changed(named("moderated"), "refunding the owner", |target| {
            target["schema"]["moderatorAbilities"]["deleteRefundsOwner"] = json!(true);
        }),
        {
            // A settled deletion names the leader of an elected team
            let mut settled = changed(named("moderated"), "settled", |target| {
                target["schema"]["moderatorAbilities"]["deleteSettled"] = json!({ "leader": true });
                target["schema"]["required"] = json!(["$createdAt", "$updatedAt"]);
            });
            settled.config = DataContractConfig::default_for_version(PlatformVersion::latest())
                .expect("expected a default config")
                .with_moderation(Some(ContractModerationConfig {
                    banlist: true,
                    suspensions: false,
                    moderators: ContractModerators::Elected(Box::new(ElectedModerators {
                        join_window: DEFAULT_ELECTION_WINDOW_SECONDS,
                        vote_window: DEFAULT_ELECTION_WINDOW_SECONDS,
                        challenge_cool_down: None,
                        election_delay: None,
                        max_added_moderators: 0,
                        moderated_document_types: BTreeMap::from([(
                            "moderated".to_string(),
                            BTreeSet::from([ModerationAbility::DeleteDocuments]),
                        )]),
                        interim: InterimModerators::ContractOwner,
                        owner_protected: false,
                    })),
                    warnings: false,
                }));
            settled
        },
        changed(named("moderated"), "changing a field", |target| {
            target["schema"]["moderatorAbilities"]["changeFields"] = json!(["deleted"]);
        }),
    ]);

    // A private type with a keyword it may not declare is refused both ways
    let private = cases
        .iter()
        .find(|case| case.origin.ends_with("(private)"))
        .expect("expected the private document type")
        .clone();
    cases.push(changed(&private, "with a security level", |target| {
        target["schema"]["signatureSecurityLevelRequirement"] = json!(2);
    }));

    // The document type with a value at every keyword of a few names or codes: it declares
    // `encryptedFor` and `generatedFrom`
    let mut closed = written[0].clone();
    closed.origin = "written closed keywords".to_string();
    closed.defs = None;
    closed.schema = closed_keywords_schema();
    cases.push(closed);

    // `encryptedFor` on a property that is no byte array is refused both ways
    cases.push(changed(
        named("reference"),
        "a string encrypted",
        |target| {
            let properties = target["schema"]["properties"]
                .as_object_mut()
                .expect("expected the properties");
            let encrypted = properties
                .values_mut()
                .find(|property| property["encryptedFor"].is_object())
                .expect("expected a property encrypted for a recipient");
            let position = encrypted["position"].clone();
            let encrypted_for = encrypted["encryptedFor"].clone();
            *encrypted = json!({
                "type": "string",
                "maxLength": 64,
                "encryptedFor": encrypted_for,
                "position": position,
            });
        },
    ));

    // A token's decimals generated onto an integer property, the same on an integer that does
    // not admit every one of them, and a generated element of a typed array: the last two are
    // refused both ways
    let order = |what: &str, decimals: JsonValue| {
        changed(named("profile"), what, |target| {
            target["defs"] = JsonValue::Null;
            target["schema"] = json!({
                "type": "object",
                "properties": {
                    "tokenId": identifier_property(0),
                    "decimals": decimals,
                    "label": { "type": "string", "maxLength": 32, "position": 2 },
                },
                "required": ["tokenId", "decimals"],
                "additionalProperties": false,
            });
        })
    };
    let generated = json!({ "function": "sys.tokens.decimals", "params": ["tokenId"] });
    cases.extend([
        order(
            "an order",
            json!({
                "type": "integer",
                "minimum": 0,
                "maximum": 255,
                "generatedFrom": generated,
                "position": 1,
            }),
        ),
        order(
            "an order of decimals above zero",
            json!({
                "type": "integer",
                "minimum": 1,
                "maximum": 255,
                "generatedFrom": generated,
                "position": 1,
            }),
        ),
        order(
            "an order with generated elements",
            json!({
                "type": "array",
                "maxItems": 2,
                "items": { "type": "integer", "generatedFrom": generated },
                "position": 1,
            }),
        ),
    ]);

    // A `$ref` to a property schema spelled in a `const`, where a definition holds a literal:
    // the walk reads the schema written back for it, and the document type builds both ways
    cases.push(changed(named("profile"), "a ref into a const", |target| {
        target["defs"] = JsonValue::Null;
        target["schema"] = json!({
            "type": "object",
            "properties": {
                "title": {
                    "type": "string",
                    "maxLength": 63,
                    "position": 0,
                    "const": {
                        "type": "string",
                        "maxLength": 63,
                        "position": 1,
                        "pattern": "^[a-z]+$",
                    },
                },
                "code": { "$ref": "#/properties/title/const", "position": 1 },
            },
            "additionalProperties": false,
        });
    }));

    // Document types that register with the index keywords no written one declares, taken
    // from the tests of those keywords (`index_keyword_cases.json`), and the same with a phase
    // on each range
    let index_keyword_cases: Vec<JsonValue> =
        serde_json::from_str(include_str!("index_keyword_cases.json"))
            .expect("expected the index keyword cases to parse");
    for (position, fixture) in index_keyword_cases.iter().enumerate() {
        let mut case = written[0].clone();
        case.name = fixture["name"]
            .as_str()
            .expect("expected a document type name")
            .to_string();
        case.origin = format!("index keywords {position} {}", case.name);
        case.defs = None;
        case.schema = fixture["schema"].clone();
        if fixture["moderated"] == json!(true) {
            case.config = moderated_config(PlatformVersion::latest());
        }
        let phased = changed(&case, "with a phase", |target| {
            for index in target["schema"]["indices"]
                .as_array_mut()
                .into_iter()
                .flatten()
            {
                for range in ["timeRange", "integerRange"] {
                    if index[range].is_object() {
                        index[range]["phase"] = json!(1);
                    }
                }
            }
        });
        // Naming every optional property of an index is the flag spelled out, so a named
        // skip set is only told from the flag where the index has an optional property left
        // unnamed
        if case.schema["indices"][0]["skipIfAbsent"].is_array() {
            cases.push(changed(
                &case,
                "with an optional property unnamed",
                |target| {
                    target["schema"]["indices"][0]["properties"]
                        .as_array_mut()
                        .expect("expected the properties of the index")
                        .push(json!({ "author": "asc" }));
                },
            ));
        }
        if case.schema["indices"][0]["contested"]["resolution"] == json!(1) {
            cases.push(changed(&case, "resolved among documents", |target| {
                target["schema"]["indices"][0]["contested"]["resolution"] = json!(2);
            }));
        }
        // An index averaged over a range counts and sums over it: said not to do either, it
        // is refused both ways, where left unsaid it does both
        for axis in ["rangeCountable", "rangeSummable"] {
            let averaged = case.schema["indices"]
                .as_array()
                .into_iter()
                .flatten()
                .position(|index| index["rangeAverageable"] == json!(true));
            if let Some(averaged) = averaged {
                cases.push(changed(&case, &format!("said not {axis}"), |target| {
                    target["schema"]["indices"][averaged][axis] = json!(false);
                }));
            }
        }
        // A keyword that names a property, properties or an index, naming none, is refused
        // both ways with the refusal of that keyword
        for (keyword, empty) in [
            ("averageable", json!("")),
            ("skipIfAbsent", json!([])),
            ("summableOffCountIndex", json!("")),
        ] {
            let declaring = case.schema["indices"]
                .as_array()
                .into_iter()
                .flatten()
                .position(|index| !index[keyword].is_null());
            if let Some(declaring) = declaring {
                cases.push(changed(
                    &case,
                    &format!("with an empty {keyword}"),
                    |target| {
                        target["schema"]["indices"][declaring][keyword] = empty;
                    },
                ));
            }
        }
        cases.extend([case, phased]);
    }

    // The rule language: a document type with a property of each kind (`rule_cases.json`),
    // and each rule of its list as a rule of `propertyConstraints` and as the condition of an
    // `immutable` entry, some of them as a rule of `deleteConstraints` and as `retractedWhen`.
    // The list holds every condition and every operation in the forms that build, and each
    // rule of the language broken
    let rule_cases: JsonValue = serde_json::from_str(include_str!("rule_cases.json"))
        .expect("expected the rule cases to parse");
    let mut ruled = written[0].clone();
    ruled.name = rule_cases["name"]
        .as_str()
        .expect("expected a document type name")
        .to_string();
    ruled.origin = "ruled".to_string();
    ruled.defs = None;
    ruled.schema = rule_cases["schema"].clone();
    ruled.config = moderated_config(PlatformVersion::latest());
    for (position, rule) in rule_cases["rules"]
        .as_array()
        .expect("expected a list of rules")
        .iter()
        .enumerate()
    {
        cases.push(changed(&ruled, &format!("rule {position}"), |target| {
            target["schema"]["propertyConstraints"] = json!({ "rule": rule });
        }));
        cases.push(changed(
            &ruled,
            &format!("rule {position} as a condition of immutable"),
            |target| {
                target["schema"]["immutable"] = json!([{ "property": "label", "when": rule }]);
            },
        ));
        if position % 4 == 0 {
            cases.push(changed(
                &ruled,
                &format!("rule {position} of deletes"),
                |target| {
                    target["schema"]["deleteConstraints"] = json!({ "rule": rule });
                },
            ));
            cases.push(changed(
                &ruled,
                &format!("rule {position} of a retraction"),
                |target| {
                    target["schema"]["retractedWhen"] = rule.clone();
                },
            ));
        }
    }
    // A rule nested deeper than the language allows. It is read as a contract holds it alone,
    // as the cases that change a reference are: registration checks the schema first
    let mut nested_past_the_limit = json!({ "lessThan": ["count", 10] });
    for _ in 0..33 {
        nested_past_the_limit =
            json!({ "not": { "anyOf": [nested_past_the_limit, { "present": "other" }] } });
    }
    let nested_past_the_limit = changed(&ruled, "a rule nested past the limit", |target| {
        target["schema"]["propertyConstraints"] = json!({ "rule": nested_past_the_limit });
    });
    let read_as_held_alone = nested_past_the_limit.origin.clone();
    cases.push(nested_past_the_limit);
    cases.extend([
        changed(&ruled, "a rule with a name that is no word", |target| {
            target["schema"]["propertyConstraints"] =
                json!({ "not a word": { "lessThan": ["count", 10] } });
        }),
        changed(&ruled, "no rule", |target| {
            target["schema"]["propertyConstraints"] = json!({});
        }),
        changed(&ruled, "no rule of deletes", |target| {
            target["schema"]["deleteConstraints"] = json!({});
        }),
        changed(&ruled, "two rules", |target| {
            target["schema"]["propertyConstraints"] = json!({
                "second": { "present": "other" },
                "first": { "lessThan": ["count", 10] },
            });
        }),
    ]);

    // Document types that register with the forms of a reference no written one declares,
    // taken from the tests of those forms (`reference_keyword_cases.json`), and the forms
    // those do not declare either, made from them
    let reference_keyword_cases: Vec<JsonValue> =
        serde_json::from_str(include_str!("reference_keyword_cases.json"))
            .expect("expected the reference keyword cases to parse");
    let mut a_named_target_changed = false;
    for (position, fixture) in reference_keyword_cases.iter().enumerate() {
        let mut case = written[0].clone();
        case.name = fixture["name"]
            .as_str()
            .expect("expected a document type name")
            .to_string();
        case.origin = format!("reference keywords {position} {}", case.name);
        case.defs = None;
        case.schema = fixture["schema"].clone();
        if fixture["moderated"] == json!(true) {
            case.config = moderated_config(PlatformVersion::latest());
        }
        let each_where_entry = |target: &mut JsonValue, change: &dyn Fn(&mut JsonValue)| {
            for_each_reference(&mut target["schema"], &mut |reference| {
                for entry in reference
                    .get_mut("where")
                    .and_then(JsonValue::as_object_mut)
                    .into_iter()
                    .flat_map(|entries| entries.values_mut())
                {
                    change(entry);
                }
            });
        };
        // An ordering by each of its names, and with a literal or a property for its bound
        for ordering in ORDERINGS {
            cases.push(changed(
                &case,
                &format!("ordered by {ordering}"),
                |target| {
                    each_where_entry(target, &|entry| {
                        if let Some(bound) = entry.get("greaterThan").cloned() {
                            *entry = json!({ ordering: bound });
                        }
                    });
                },
            ));
        }
        let integer_property = case.schema["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .find(|(_, property)| property["type"] == json!("integer"))
            .map(|(name, _)| name.clone());
        for (what, bound) in [
            ("a literal", Some(json!({ "const": 5 }))),
            ("a negative literal", Some(json!({ "const": -5 }))),
            ("a whole number", Some(json!({ "const": 5.0 }))),
            ("a property", integer_property.map(JsonValue::String)),
        ] {
            let Some(bound) = bound else { continue };
            cases.push(changed(&case, &format!("ordered by {what}"), |target| {
                each_where_entry(target, &|entry| {
                    if entry.get("greaterThan").is_some() {
                        *entry = json!({ "greaterThan": bound });
                    }
                });
            }));
        }
        // A literal a property must differ from, where one says what it must equal
        cases.push(changed(&case, "differing from a literal", |target| {
            each_where_entry(target, &|entry| {
                if let Some(literal) = entry.get("const").cloned() {
                    *entry = json!({ "notEqual": { "const": literal } });
                }
            });
        }));
        // Each requirement of a contract no document type asks for, and all of them
        let requirements = [
            ("minimumSecondsSinceUpdate", json!(60)),
            ("ownerProtected", json!(true)),
            ("ownerProtected", json!(false)),
            ("keepsHistory", json!(true)),
            ("readonly", json!(true)),
        ];
        for (requirement, value) in &requirements {
            cases.push(changed(
                &case,
                &format!("requiring {requirement} {value}"),
                |target| {
                    for_each_reference(&mut target["schema"], &mut |reference| {
                        if reference["contractRequirements"].is_object() {
                            reference["contractRequirements"][requirement] = value.clone();
                        }
                    });
                },
            ));
        }
        // A function that reads the writer
        cases.push(changed(&case, "a key computed with the writer", |target| {
            for_each_reference(&mut target["schema"], &mut |reference| {
                for source in reference
                    .get_mut("findBy")
                    .and_then(JsonValue::as_object_mut)
                    .into_iter()
                    .flat_map(|entries| entries.values_mut())
                {
                    if let Some(params) = source.get_mut("params").and_then(JsonValue::as_array_mut)
                    {
                        params.push(json!("$ownerId"));
                    }
                }
            });
        }));
        // Refusals a reference is held to from its definition as from its schema: a list of
        // one value, a requirement of nothing, a key that finds no document
        cases.push(changed(&case, "among one value", |target| {
            each_where_entry(target, &|entry| {
                if let Some(values) = entry.get_mut("in").and_then(JsonValue::as_array_mut) {
                    values.truncate(1);
                }
            });
        }));
        cases.push(changed(&case, "requiring nothing", |target| {
            for_each_reference(&mut target["schema"], &mut |reference| {
                for requirements in ["contractRequirements", "keyRequirements", "constraints"] {
                    if reference[requirements].is_object() {
                        reference[requirements] = json!({});
                    }
                }
            });
        }));
        cases.push(changed(&case, "found by nothing", |target| {
            for_each_reference(&mut target["schema"], &mut |reference| {
                if reference["findBy"].is_object() {
                    reference["findBy"] = json!({});
                }
            });
        }));
        cases.push(changed(&case, "aged zero blocks", |target| {
            for_each_reference(&mut target["schema"], &mut |reference| {
                if reference["constraints"]["minimumAgeBlocks"].is_u64() {
                    reference["constraints"]["minimumAgeBlocks"] = json!(0);
                }
                if reference["contractRequirements"]["minimumAgeSeconds"].is_u64() {
                    reference["contractRequirements"]["minimumAgeSeconds"] = json!(0);
                }
            });
        }));
        // A reference declared on a typed array itself, where its elements declare it
        for key_reference in [false, true] {
            let on_the_array = changed(&case, "its elements' reference on the array", |target| {
                for property in target["schema"]
                    .get_mut("properties")
                    .and_then(JsonValue::as_object_mut)
                    .into_iter()
                    .flat_map(|properties| properties.values_mut())
                {
                    let Some(reference) = property
                        .get_mut("items")
                        .and_then(JsonValue::as_object_mut)
                        .and_then(|items| items.remove("refersTo"))
                    else {
                        continue;
                    };
                    property["refersTo"] = if key_reference {
                        json!({ "type": "identityPublicKey", "keyIdProperty": "keyId" })
                    } else {
                        reference
                    };
                }
            });
            if on_the_array.schema != case.schema {
                cases.push(on_the_array);
            }
        }
        // The rules of a reference, each broken on one reference at a time: a definition is
        // refused as the schema it writes back to is, with the same refusal, whichever rule
        // comes first
        // The changes to any reference are made to one document type alone of those whose
        // reference names its target through the referring document: such a reference is
        // refused for most of them before it is read
        let names_its_target = references_of(&case.schema).iter().any(|reference| {
            reference["contractId"]
                .as_str()
                .is_some_and(|id| id.starts_with("$self."))
        });
        let changes = if !names_its_target {
            reference_changes()
        } else if std::mem::replace(&mut a_named_target_changed, true) {
            dynamic_reference_changes()
        } else {
            let mut changes = reference_changes();
            changes.extend(dynamic_reference_changes());
            changes
        };
        let count = references_of(&case.schema).len();
        for (what, change) in changes {
            for position in 0..count {
                let changed_case =
                    changed(&case, &format!("reference {position} {what}"), |target| {
                        let mut visited = 0;
                        for_each_reference(&mut target["schema"], &mut |reference| {
                            if visited == position {
                                change(reference);
                            }
                            visited += 1;
                        });
                    });
                // A change that does not apply to this reference makes no new case
                if changed_case.schema != case.schema {
                    cases.push(changed_case);
                }
            }
        }
        cases.push(case);
    }

    // An index counted over a range and said not to be countable is refused both ways: left
    // unsaid, the range count would imply it
    cases.push(changed(named("summed"), "said not countable", |target| {
        target["schema"]["indices"][0]["countable"] = json!(false);
    }));

    // An element keyword on a typed array itself is refused both ways
    let bounded = cases
        .iter()
        .find(|case| case.origin.ends_with("(bounded and distinct)"))
        .expect("expected the bounded document type")
        .clone();
    cases.extend([
        changed(&bounded, "maxBytes on the array", |target| {
            target["schema"]["properties"]["mottos"]["maxBytes"] = json!(60);
        }),
        changed(&bounded, "distinctFrom on the array", |target| {
            target["schema"]["properties"]["others"]["distinctFrom"] = json!("$ownerId");
        }),
    ]);
    DefinitionCases {
        cases,
        written,
        read_as_held_alone,
    }
}

/// A document type is built from its typed definition as it is built from its schema: on the
/// written document types, the corpus and schemas generated from both, under the rules of
/// registration and as a contract holds it, the two build the same document type or both
/// refuse. The keywords `try_from_definition` reads from the definition's typed fields are each
/// declared by document types that build, so each typed reader is held to the reader of the
/// schema it stands for.
#[test]
fn should_build_a_document_type_from_its_definition_as_from_its_schema() {
    let DefinitionCases {
        cases,
        written,
        read_as_held_alone,
    } = definition_cases();

    // The keywords read from the definition's typed fields, and whether a case declares one
    type Declares = fn(&JsonValue) -> bool;
    let typed: Vec<(&str, Declares)> = vec![
        ("indexOnly", |schema| schema["indexOnly"] == json!(true)),
        ("entryPayload", |schema| schema["entryPayload"].is_array()),
        ("ttl", |schema| schema["ttl"].is_u64()),
        ("canBeErased", |schema| schema["canBeErased"] == json!(true)),
        ("canBeDeleted: onlyWhenConsumed", |schema| {
            schema["canBeDeleted"] == json!("onlyWhenConsumed")
        }),
        ("documentsCountable", |schema| {
            schema["documentsCountable"] == json!(true)
        }),
        ("rangeCountable", |schema| {
            schema["rangeCountable"] == json!(true)
        }),
        ("documentsSummable", |schema| {
            schema["documentsSummable"].is_string()
        }),
        ("rangeSummable", |schema| {
            schema["rangeSummable"] == json!(true)
        }),
        ("documentsAverageable", |schema| {
            schema["documentsAverageable"].is_string()
        }),
        ("rangeAverageable", |schema| {
            schema["rangeAverageable"] == json!(true)
        }),
        ("moderatorAbilities.delete", |schema| {
            schema["moderatorAbilities"]["delete"] == json!(true)
        }),
        ("moderatorAbilities.deleteWithin", |schema| {
            schema["moderatorAbilities"]["deleteWithin"].is_u64()
        }),
        // Said to be `false`: left out, a deletion keeps a record
        ("moderatorAbilities.deleteKeepsRecord", |schema| {
            schema["moderatorAbilities"]["deleteKeepsRecord"] == json!(false)
        }),
        ("moderatorAbilities.deleteRefundsOwner", |schema| {
            schema["moderatorAbilities"]["deleteRefundsOwner"].is_boolean()
        }),
        ("moderatorAbilities.deleteSettled", |schema| {
            schema["moderatorAbilities"]["deleteSettled"].is_object()
        }),
        ("moderatorAbilities.deleteKeepsFields", |schema| {
            schema["moderatorAbilities"]["deleteKeepsFields"].is_array()
        }),
        ("moderatorAbilities.changeFields", |schema| {
            schema["moderatorAbilities"]["changeFields"].is_array()
        }),
        ("immutable, by name", |schema| {
            schema["immutable"]
                .as_array()
                .is_some_and(|entries| entries.iter().any(JsonValue::is_string))
        }),
        ("immutable, with a condition", |schema| {
            schema["immutable"]
                .as_array()
                .is_some_and(|entries| entries.iter().any(JsonValue::is_object))
        }),
        ("immutable, with two conditions", |schema| {
            schema["immutable"]
                .as_array()
                .is_some_and(|entries| entries.iter().filter(|entry| entry.is_object()).count() > 1)
        }),
        ("actionFees, every action", |schema| {
            schema["actionFees"]
                .as_object()
                .is_some_and(|fees| fees.len() == 7)
        }),
        ("actionFees.pricing", |schema| {
            schema["actionFees"]["pricing"] == json!("fixed")
        }),
        ("actionFees, an owner's part", |schema| {
            schema["actionFees"]
                .as_object()
                .is_some_and(|fees| fees.values().any(|fee| fee["owner"].is_u64()))
        }),
        ("actionFees, the moderators' part", |schema| {
            schema["actionFees"]
                .as_object()
                .is_some_and(|fees| fees.values().any(|fee| fee["moderators"].is_u64()))
        }),
        ("documentsKeepHistory", |schema| {
            schema["documentsKeepHistory"] == json!(true)
        }),
        ("keepsTransferHistory alone", |schema| {
            schema["keepsTransferHistory"] == json!(true)
                && schema["keepsPurchaseHistory"] == json!(false)
                && schema["keepsPricingHistory"] == json!(false)
        }),
        ("keepsPurchaseHistory alone", |schema| {
            schema["keepsPurchaseHistory"] == json!(true)
                && schema["keepsTransferHistory"] == json!(false)
                && schema["keepsPricingHistory"] == json!(false)
        }),
        ("keepsPricingHistory alone", |schema| {
            schema["keepsPricingHistory"] == json!(true)
                && schema["keepsTransferHistory"] == json!(false)
                && schema["keepsPurchaseHistory"] == json!(false)
        }),
        ("documentsMutable: true", |schema| {
            schema["documentsMutable"] == json!(true)
        }),
        ("documentsMutable: false", |schema| {
            schema["documentsMutable"] == json!(false)
        }),
        ("canBeDeleted: true", |schema| {
            schema["canBeDeleted"] == json!(true)
        }),
        ("canBeDeleted: false", |schema| {
            schema["canBeDeleted"] == json!(false)
        }),
        ("transferable", |schema| schema["transferable"] == json!(1)),
        ("tradeMode", |schema| schema["tradeMode"] == json!(1)),
        ("creationRestrictionMode", |schema| {
            schema["creationRestrictionMode"]
                .as_u64()
                .is_some_and(|mode| mode > 0)
        }),
        ("signatureSecurityLevelRequirement", |schema| {
            schema["signatureSecurityLevelRequirement"]
                .as_u64()
                .is_some_and(|level| level != 2)
        }),
        ("requiresIdentityEncryptionBoundedKey", |schema| {
            schema["requiresIdentityEncryptionBoundedKey"].is_u64()
        }),
        ("requiresIdentityDecryptionBoundedKey", |schema| {
            schema["requiresIdentityDecryptionBoundedKey"].is_u64()
        }),
        ("tokenCost, in another contract's token", |schema| {
            schema["tokenCost"]
                .as_object()
                .is_some_and(|costs| costs.values().any(|cost| cost["contractId"].is_array()))
        }),
        ("tokenCost, in a token of the contract", |schema| {
            schema["tokenCost"].as_object().is_some_and(|costs| {
                costs
                    .values()
                    .any(|cost| cost.is_object() && cost.get("contractId").is_none())
            })
        }),
        ("tokenCost, burnt", |schema| {
            schema["tokenCost"]
                .as_object()
                .is_some_and(|costs| costs.values().any(|cost| cost["effect"] == json!(1)))
        }),
        ("tokenCost.gasFeesPaidBy", |schema| {
            schema["tokenCost"].as_object().is_some_and(|costs| {
                costs
                    .values()
                    .any(|cost| cost["gasFeesPaidBy"].as_u64().is_some_and(|by| by > 0))
            })
        }),
        ("tokenCost.optional", |schema| {
            schema["tokenCost"]
                .as_object()
                .is_some_and(|costs| costs.values().any(|cost| cost["optional"] == json!(true)))
        }),
        ("tokenCost, every action", |schema| {
            schema["tokenCost"]
                .as_object()
                .is_some_and(|costs| costs.len() == 6)
        }),
        ("private", |schema| schema["private"]["entrySize"].is_u64()),
        ("required", |schema| {
            schema["required"]
                .as_array()
                .is_some_and(|required| !required.is_empty())
        }),
        ("required, of an object's members", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["required"]
                        .as_array()
                        .is_some_and(|required| !required.is_empty())
                })
            })
        }),
        ("required, two objects down", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["properties"].as_object().is_some_and(|members| {
                        members.values().any(|member| {
                            member["required"]
                                .as_array()
                                .is_some_and(|required| !required.is_empty())
                        })
                    })
                })
            })
        }),
        ("transient", |schema| {
            schema["transient"]
                .as_array()
                .is_some_and(|transient| !transient.is_empty())
        }),
        (
            "properties declared out of the order of their positions",
            |schema| {
                schema["properties"].as_object().is_some_and(|properties| {
                    let positions: Vec<u64> = properties
                        .values()
                        .filter_map(|property| property["position"].as_u64())
                        .collect();
                    positions.len() == properties.len()
                        && positions.windows(2).any(|pair| pair[0] > pair[1])
                })
            },
        ),
        ("requiredSince", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["requiredSince"].is_u64())
            })
        }),
        ("requiredSince, on a member", |schema| {
            schema["properties"]["versioned"]["properties"]["since"]["requiredSince"].is_u64()
        }),
        ("$ref, to a definition of the contract", |schema| {
            schema["properties"]["stamped"]["$ref"] == json!("#/$defs/stamp")
        }),
        ("$ref, to a definition of an object", |schema| {
            schema["properties"]["boxed"]["$ref"] == json!("#/$defs/box")
        }),
        ("an integer with a minimum and a maximum", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("integer")
                        && property["minimum"].is_i64()
                        && property["maximum"].is_i64()
                })
            })
        }),
        (
            "an integer with a negative minimum and a maximum",
            |schema| {
                schema["properties"].as_object().is_some_and(|properties| {
                    properties.values().any(|property| {
                        property["type"] == json!("integer")
                            && property["minimum"]
                                .as_i64()
                                .is_some_and(|minimum| minimum < 0)
                            && property["maximum"].is_i64()
                    })
                })
            },
        ),
        ("an integer with a minimum alone", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("integer")
                        && property["minimum"].is_i64()
                        && property.get("maximum").is_none()
                })
            })
        }),
        ("an integer with a maximum alone", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("integer")
                        && property["maximum"].is_i64()
                        && property.get("minimum").is_none()
                })
            })
        }),
        ("an integer with an enum alone", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("integer")
                        && property["enum"].is_array()
                        && property.get("minimum").is_none()
                        && property.get("maximum").is_none()
                })
            })
        }),
        ("an integer with no bound", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("integer")
                        && property.get("enum").is_none()
                        && property.get("minimum").is_none()
                        && property.get("maximum").is_none()
                })
            })
        }),
        ("a string with a minimum length", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("string") && property["minLength"].is_u64()
                })
            })
        }),
        ("a string with a maximum length", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("string") && property["maxLength"].is_u64()
                })
            })
        }),
        ("a byte array with a minimum size", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["byteArray"] == json!(true)
                        && property["minItems"].is_u64()
                        && property.get("contentMediaType").is_none()
                })
            })
        }),
        ("a byte array with a maximum size", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["byteArray"] == json!(true)
                        && property["maxItems"].is_u64()
                        && property.get("contentMediaType").is_none()
                })
            })
        }),
        ("an identifier", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["contentMediaType"] == json!("application/x.dash.dpp.identifier")
                })
            })
        }),
        ("an object", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["type"] == json!("object"))
            })
        }),
        ("a boolean", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["type"] == json!("boolean"))
            })
        }),
        ("a number", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["type"] == json!("number"))
            })
        }),
        ("a typed array", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["maxItems"].is_u64()
                })
            })
        }),
        ("a typed array with a minimum of items", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["minItems"].as_u64().is_some_and(|items| items > 0)
                })
            })
        }),
        ("a typed array of unique items", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["uniqueItems"] == json!(true)
                })
            })
        }),
        ("a typed array of strings", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["items"]["type"] == json!("string")
                })
            })
        }),
        ("a typed array of integers", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["items"]["type"] == json!("integer")
                })
            })
        }),
        ("a typed array of identifiers", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["items"]["contentMediaType"]
                            == json!("application/x.dash.dpp.identifier")
                })
            })
        }),
        ("a typed array whose elements have an enum", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["items"]["enum"].is_array()
                })
            })
        }),
        ("a typed array whose elements have a minimum", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["items"]["minimum"].is_number()
                })
            })
        }),
        ("a typed array whose elements have a maximum", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("array")
                        && property["items"].is_object()
                        && property["items"]["maximum"].is_number()
                })
            })
        }),
        ("maxBytes on a string", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("string") && property["maxBytes"].is_u64()
                })
            })
        }),
        ("maxBytes on the elements of a typed array", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["items"]["maxBytes"].is_u64())
            })
        }),
        ("distinctFrom on an identifier", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["distinctFrom"].is_string())
            })
        }),
        ("distinctFrom on the elements of a typed array", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["items"]["distinctFrom"].is_string())
            })
        }),
        ("encryptedFor", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["encryptedFor"]["recipient"].is_string())
            })
        }),
        ("generatedFrom", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["generatedFrom"]["function"].is_string())
            })
        }),
        ("generatedFrom, a token's decimals", |schema| {
            schema["properties"]["decimals"]["generatedFrom"]["function"]
                == json!("sys.tokens.decimals")
        }),
        ("an index of two properties", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices.iter().any(|index| {
                    index["properties"]
                        .as_array()
                        .is_some_and(|properties| properties.len() > 1)
                })
            })
        }),
        ("a unique index", |schema| {
            schema["indices"]
                .as_array()
                .is_some_and(|indices| indices.iter().any(|index| index["unique"] == json!(true)))
        }),
        ("an index not searchable by null", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["nullSearchable"] == json!(false))
            })
        }),
        ("a contested index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["contested"]["resolution"].is_u64())
            })
        }),
        ("a contested index with field matches", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["contested"]["fieldMatches"].is_array())
            })
        }),
        ("an index countable by a flag", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["countable"] == json!(true))
            })
        }),
        ("an index countable by a mode", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["countable"] == json!("countableAllowingOffset"))
            })
        }),
        ("a range countable index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rangeCountable"] == json!(true))
            })
        }),
        ("a summable index", |schema| {
            schema["indices"]
                .as_array()
                .is_some_and(|indices| indices.iter().any(|index| index["summable"].is_string()))
        }),
        ("a range summable index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rangeSummable"] == json!(true))
            })
        }),
        ("an index ranked countable by a flag", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rankedCountable"] == json!(true))
            })
        }),
        ("an index over a time range", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["timeRange"]["on"].is_string())
            })
        }),
        ("a terminal of one property", |schema| {
            schema["indices"]
                .as_array()
                .is_some_and(|indices| indices.iter().any(|index| index["terminal"].is_string()))
        }),
        ("a terminal of several properties", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices.iter().any(|index| {
                    index["terminal"]
                        .as_array()
                        .is_some_and(|terminal| terminal.len() > 1)
                })
            })
        }),
        ("an index skipped for named properties", |schema| {
            schema["indices"]
                .as_array()
                .is_some_and(|indices| indices.iter().any(|index| index["skipIfAbsent"].is_array()))
        }),
        ("an averageable index", |schema| {
            schema["indices"]
                .as_array()
                .is_some_and(|indices| indices.iter().any(|index| index["averageable"].is_string()))
        }),
        ("a range averageable index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rangeAverageable"] == json!(true))
            })
        }),
        ("a ranked summable index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rankedSummable"] == json!(true))
            })
        }),
        ("a ranked averageable index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rankedAverageable"] == json!(true))
            })
        }),
        ("a time range with a phase", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices.iter().any(|index| {
                    index["timeRange"]["phase"]
                        .as_u64()
                        .is_some_and(|phase| phase > 0)
                })
            })
        }),
        ("a time range with a ttl", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["timeRange"]["ttl"].is_u64())
            })
        }),
        ("an index over an integer range", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["integerRange"]["on"].is_string())
            })
        }),
        ("an integer range with a phase", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices.iter().any(|index| {
                    index["integerRange"]["phase"]
                        .as_u64()
                        .is_some_and(|phase| phase > 0)
                })
            })
        }),
        ("an index that outlives a delete", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["outlivesDelete"] == json!(true))
            })
        }),
        ("an index skipped by a flag", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["skipIfAbsent"] == json!(true))
            })
        }),
        (
            "an index skipped for some of its optional properties",
            |schema| {
                let required: Vec<&str> = schema["required"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(JsonValue::as_str)
                    .collect();
                schema["indices"].as_array().is_some_and(|indices| {
                    indices.iter().any(|index| {
                        let optional = index["properties"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(JsonValue::as_object)
                            .flat_map(|property| property.keys())
                            .filter(|name| !required.contains(&name.as_str()))
                            .count();
                        index["skipIfAbsent"]
                            .as_array()
                            .is_some_and(|names| !names.is_empty() && names.len() < optional)
                    })
                })
            },
        ),
        ("a contested index resolved without locking", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["contested"]["resolution"] == json!(1))
            })
        }),
        ("a count ranking at named levels", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rankedCountable"]["at"].is_array())
            })
        }),
        ("a sum ranking at named levels", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rankedSummable"]["at"].is_array())
            })
        }),
        ("an average ranking at named levels", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["rankedAverageable"]["at"].is_array())
            })
        }),
        ("a preallocated index", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["preallocated"] == json!(true))
            })
        }),
        ("an index summed off the counts of another", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["summableOffCountIndex"].is_string())
            })
        }),
        ("a contested index resolved among documents", |schema| {
            schema["indices"].as_array().is_some_and(|indices| {
                indices
                    .iter()
                    .any(|index| index["contested"]["resolution"] == json!(2))
            })
        }),
        ("a target the referring document names", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["contractId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("$self."))
            })
        }),
        ("a named target of either kind", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["type"].is_array())
        }),
        ("a named target that is moderated", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["type"] == json!("moderatedDocument")
                    && reference["contractId"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("$self."))
            })
        }),
        ("a named target with no requirement", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["contractId"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("$self."))
                    && reference["documentTypeRequirements"].is_null()
            })
        }),
        ("a slot of any name", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["name"] == json!("$any"))
        }),
        ("a slot of a name", |schema| {
            required_slots_of(schema).iter().any(|slot| {
                slot["name"]
                    .as_str()
                    .is_some_and(|name| !name.starts_with('$'))
            })
        }),
        ("a slot named by the document", |schema| {
            required_slots_of(schema).iter().any(|slot| {
                slot["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("$self."))
            })
        }),
        ("a slot of a string", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["type"] == json!("string"))
        }),
        ("a slot of an identifier", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["type"] == json!("identifier"))
        }),
        ("a slot of an integer", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["type"] == json!("integer"))
        }),
        ("a slot of a boolean", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["type"] == json!("boolean"))
        }),
        ("a slot of bytes", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["byteArray"] == json!(true))
        }),
        ("a slot of bounded bytes", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["maxBytes"].is_u64())
        }),
        ("a slot distinct from another", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["distinctFrom"].is_string())
        }),
        ("a slot distinct from several", |schema| {
            required_slots_of(schema).iter().any(|slot| {
                slot["distinctFrom"]
                    .as_array()
                    .is_some_and(|others| others.len() > 1)
            })
        }),
        ("a slot with a condition", |schema| {
            required_slots_of(schema)
                .iter()
                .any(|slot| slot["when"].is_object())
        }),
        ("a condition on the named type", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["documentTypeRequirements"]["when"].is_object())
        }),
        ("a requirement of one slot", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["documentTypeRequirements"]["require"].is_string())
        }),
        ("a requirement of any of several", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["documentTypeRequirements"]["require"]["anyOf"].is_array()
            })
        }),
        ("a requirement of all of several", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["documentTypeRequirements"]["require"]["allOf"].is_array()
            })
        }),
        ("a requirement of a group", |schema| {
            references_of(schema).iter().any(|reference| {
                ["anyOf", "allOf"].iter().any(|combinator| {
                    reference["documentTypeRequirements"]["require"][*combinator]
                        .as_array()
                        .is_some_and(|terms| terms.iter().any(JsonValue::is_object))
                })
            })
        }),
        ("a condition by equal", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "equal")
        }),
        ("a condition by notEqual", |schema| {
            condition_keys_of(schema)
                .iter()
                .any(|key| key == "notEqual")
        }),
        ("a condition by in", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "in")
        }),
        ("a condition by notIn", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "notIn")
        }),
        ("a condition by contains", |schema| {
            condition_keys_of(schema)
                .iter()
                .any(|key| key == "contains")
        }),
        ("a condition by present", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "present")
        }),
        ("a condition by absent", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "absent")
        }),
        ("a condition by not", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "not")
        }),
        ("a condition by anyOf", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "anyOf")
        }),
        ("a condition by allOf", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "allOf")
        }),
        ("a condition by ifThen", |schema| {
            condition_keys_of(schema).iter().any(|key| key == "ifThen")
        }),
        ("a condition by ifThenElse", |schema| {
            condition_keys_of(schema)
                .iter()
                .any(|key| key == "ifThenElse")
        }),
        ("a rule of deletes", |schema| {
            schema["deleteConstraints"].is_object()
        }),
        ("a condition a retraction meets", |schema| {
            schema["retractedWhen"].is_object()
        }),
        ("a condition of an immutable entry", |schema| {
            schema["immutable"]
                .as_array()
                .is_some_and(|entries| entries.iter().any(|entry| entry["when"].is_object()))
        }),
        ("two rules", |schema| {
            schema["propertyConstraints"]
                .as_object()
                .is_some_and(|rules| rules.len() > 1)
        }),
        ("a rule by equal", |schema| {
            rule_keys_of(schema).contains(&"equal")
        }),
        ("a rule by notEqual", |schema| {
            rule_keys_of(schema).contains(&"notEqual")
        }),
        ("a rule by lessThan", |schema| {
            rule_keys_of(schema).contains(&"lessThan")
        }),
        ("a rule by lessThanOrEqual", |schema| {
            rule_keys_of(schema).contains(&"lessThanOrEqual")
        }),
        ("a rule by greaterThan", |schema| {
            rule_keys_of(schema).contains(&"greaterThan")
        }),
        ("a rule by greaterThanOrEqual", |schema| {
            rule_keys_of(schema).contains(&"greaterThanOrEqual")
        }),
        ("a rule by in", |schema| {
            rule_keys_of(schema).contains(&"in")
        }),
        ("a rule by notIn", |schema| {
            rule_keys_of(schema).contains(&"notIn")
        }),
        ("a rule by startsWith", |schema| {
            rule_keys_of(schema).contains(&"startsWith")
        }),
        ("a rule by endsWith", |schema| {
            rule_keys_of(schema).contains(&"endsWith")
        }),
        ("a rule by contains", |schema| {
            rule_keys_of(schema).contains(&"contains")
        }),
        ("a rule by present", |schema| {
            rule_keys_of(schema).contains(&"present")
        }),
        ("a rule by absent", |schema| {
            rule_keys_of(schema).contains(&"absent")
        }),
        ("a rule by anyOf", |schema| {
            rule_keys_of(schema).contains(&"anyOf")
        }),
        ("a rule by allOf", |schema| {
            rule_keys_of(schema).contains(&"allOf")
        }),
        ("a rule by not", |schema| {
            rule_keys_of(schema).contains(&"not")
        }),
        ("a rule by ifThen", |schema| {
            rule_keys_of(schema).contains(&"ifThen")
        }),
        ("a rule by ifThenElse", |schema| {
            rule_keys_of(schema).contains(&"ifThenElse")
        }),
        ("a rule by referenced", |schema| {
            rule_keys_of(schema).contains(&"referenced")
        }),
        ("a rule by ifAbsent", |schema| {
            rule_keys_of(schema).contains(&"ifAbsent")
        }),
        ("a rule by add", |schema| {
            rule_keys_of(schema).contains(&"add")
        }),
        ("a rule by multiply", |schema| {
            rule_keys_of(schema).contains(&"multiply")
        }),
        ("a rule by subtract", |schema| {
            rule_keys_of(schema).contains(&"subtract")
        }),
        ("a rule by divide", |schema| {
            rule_keys_of(schema).contains(&"divide")
        }),
        ("a rule by modulo", |schema| {
            rule_keys_of(schema).contains(&"modulo")
        }),
        ("a rule by power", |schema| {
            rule_keys_of(schema).contains(&"power")
        }),
        ("a rule by min", |schema| {
            rule_keys_of(schema).contains(&"min")
        }),
        ("a rule by max", |schema| {
            rule_keys_of(schema).contains(&"max")
        }),
        ("a rule by abs", |schema| {
            rule_keys_of(schema).contains(&"abs")
        }),
        ("a rule by length", |schema| {
            rule_keys_of(schema).contains(&"length")
        }),
        ("a rule by byteLength", |schema| {
            rule_keys_of(schema).contains(&"byteLength")
        }),
        ("a rule by count", |schema| {
            rule_keys_of(schema).contains(&"count")
        }),
        ("a rule by countPresent", |schema| {
            rule_keys_of(schema).contains(&"countPresent")
        }),
        ("a rule by byteAt", |schema| {
            rule_keys_of(schema).contains(&"byteAt")
        }),
        ("a rule by countOf", |schema| {
            rule_keys_of(schema).contains(&"countOf")
        }),
        ("a rule by sumOf", |schema| {
            rule_keys_of(schema).contains(&"sumOf")
        }),
        ("a rule by const", |schema| {
            rule_keys_of(schema).contains(&"const")
        }),
        ("a reference to a token", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["type"] == json!("token"))
        }),
        ("a reference to a contract of another", |schema| {
            // Named by the declaration, not through the referring document
            references_of(schema).iter().any(|reference| {
                [&reference["contractId"], &reference["documentType"]]
                    .iter()
                    .all(|named| {
                        named
                            .as_str()
                            .is_some_and(|named| !named.starts_with("$self."))
                    })
            })
        }),
        ("a contract named by the bytes of its id", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractId"].is_array())
        }),
        ("a reference to a moderated document", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["type"] == json!("moderatedDocument"))
        }),
        ("a reference to a deletable document", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["type"] == json!("deletableDocument"))
        }),
        ("a contract of a minimum age", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractRequirements"]["minimumAgeSeconds"].is_u64())
        }),
        ("a contract last updated long enough ago", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["contractRequirements"]["minimumSecondsSinceUpdate"].is_u64()
            })
        }),
        ("a contract with a moderation", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractRequirements"]["moderation"].is_string())
        }),
        ("a contract of an owner", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractRequirements"]["owner"].is_string())
        }),
        ("a contract with a protected owner", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractRequirements"]["ownerProtected"] == json!(true))
        }),
        ("a contract without a protected owner", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["contractRequirements"]["ownerProtected"] == json!(false)
            })
        }),
        ("a read-only contract", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractRequirements"]["readonly"] == json!(true))
        }),
        ("a contract keeping its history", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["contractRequirements"]["keepsHistory"] == json!(true))
        }),
        ("a where equality", |schema| {
            where_entries_of(schema).iter().any(JsonValue::is_string)
        }),
        ("a where literal", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| !entry["const"].is_null())
        }),
        ("a where differing from the writer", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| entry["notEqual"] == json!("$ownerId"))
        }),
        ("a where differing from a property", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                entry["notEqual"]
                    .as_str()
                    .is_some_and(|name| name != "$ownerId")
            })
        }),
        ("a where differing from a literal", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| entry["notEqual"].is_object())
        }),
        ("a where among literals", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| entry["in"].is_array())
        }),
        ("a where holding the writer", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| entry["contains"] == json!("$ownerId"))
        }),
        ("a where holding a property", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                entry["contains"]
                    .as_str()
                    .is_some_and(|name| name != "$ownerId")
            })
        }),
        ("a where holding every element", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| entry["containsAll"].is_string())
        }),
        ("a where greater than", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| !entry["greaterThan"].is_null())
        }),
        ("a where greater than or equal", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| !entry["greaterThanOrEqual"].is_null())
        }),
        ("a where less than", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| !entry["lessThan"].is_null())
        }),
        ("a where less than or equal", |schema| {
            where_entries_of(schema)
                .iter()
                .any(|entry| !entry["lessThanOrEqual"].is_null())
        }),
        ("a where ordered by a time of the document", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                ORDERINGS.iter().any(|ordering| {
                    entry[*ordering]
                        .as_str()
                        .is_some_and(|name| name.starts_with('$'))
                })
            })
        }),
        ("a where ordered by a property", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                ORDERINGS.iter().any(|ordering| {
                    entry[*ordering]
                        .as_str()
                        .is_some_and(|name| !name.starts_with('$'))
                })
            })
        }),
        ("a where ordered by a literal", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                ORDERINGS
                    .iter()
                    .any(|ordering| entry[*ordering]["const"].is_u64())
            })
        }),
        ("a where ordered by a negative literal", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                ORDERINGS.iter().any(|ordering| {
                    entry[*ordering]["const"]
                        .as_i64()
                        .is_some_and(|literal| literal < 0)
                })
            })
        }),
        ("a where ordered by a whole number", |schema| {
            where_entries_of(schema).iter().any(|entry| {
                ORDERINGS
                    .iter()
                    .any(|ordering| entry[*ordering]["const"].is_f64())
            })
        }),
        ("a document found by the owner", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["findBy"]
                    .as_object()
                    .is_some_and(|entries| entries.values().any(|source| source == "$ownerId"))
            })
        }),
        ("a document found by a property", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["findBy"].as_object().is_some_and(|entries| {
                    entries.values().any(|source| {
                        source
                            .as_str()
                            .is_some_and(|name| name != "." && !name.starts_with('$'))
                    })
                })
            })
        }),
        ("a document found by a computed key", |schema| {
            !find_by_functions_of(schema).is_empty()
        }),
        ("a key computed with a fixed text", |schema| {
            find_by_functions_of(schema).iter().any(|function| {
                function["params"]
                    .as_array()
                    .is_some_and(|params| params.iter().any(JsonValue::is_object))
            })
        }),
        ("a key computed with the writer", |schema| {
            find_by_functions_of(schema).iter().any(|function| {
                function["params"]
                    .as_array()
                    .is_some_and(|params| params.iter().any(|param| param == "$ownerId"))
            })
        }),
        ("a key computed with several values", |schema| {
            find_by_functions_of(schema).iter().any(|function| {
                function["params"]
                    .as_array()
                    .is_some_and(|params| params.len() > 1)
            })
        }),
        ("a document of a minimum age", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["constraints"]["minimumAgeBlocks"].is_u64())
        }),
        ("a document consumed", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["consume"] == json!(true))
        }),
        ("a document chosen first", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["constraints"]["chooseFirst"].is_object())
        }),
        ("a document chosen first in a descending order", |schema| {
            references_of(schema).iter().any(|reference| {
                reference["constraints"]["chooseFirst"]["by"]
                    .as_array()
                    .is_some_and(|by| {
                        by.iter().any(|order| {
                            order.as_object().is_some_and(|order| {
                                order.values().any(|direction| direction == "desc")
                            })
                        })
                    })
            })
        }),
        ("a list a value must be in", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["inList"].is_string())
        }),
        ("a key of an identity by its id property", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["keyIdProperty"].is_string())
        }),
        ("a key of a purpose", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["keyRequirements"]["purpose"].is_string())
        }),
        ("a key bound to a document type", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["keyRequirements"]["boundTo"].is_string())
        }),
        ("a key id of an identity property", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["identityProperty"].is_string())
        }),
        ("a reference to any of several", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["anyOf"].is_array())
        }),
        ("a reference to all of several", |schema| {
            references_of(schema)
                .iter()
                .any(|reference| reference["allOf"].is_array())
        }),
        ("a reference expression inside another", |schema| {
            references_of(schema).iter().any(|reference| {
                ["anyOf", "allOf"].iter().any(|combinator| {
                    reference[*combinator].as_array().is_some_and(|operands| {
                        operands.iter().any(|operand| {
                            operand["anyOf"].is_array() || operand["allOf"].is_array()
                        })
                    })
                })
            })
        }),
        ("a string that finds a document", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["type"] == json!("string")
                        && property["refersTo"]["findBy"].is_object()
                })
            })
        }),
        ("a byte array that finds a document", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties.values().any(|property| {
                    property["byteArray"] == json!(true)
                        && property["contentMediaType"].is_null()
                        && property["refersTo"]["findBy"].is_object()
                })
            })
        }),
        ("a reference on the elements of a typed array", |schema| {
            schema["properties"].as_object().is_some_and(|properties| {
                properties
                    .values()
                    .any(|property| property["items"]["refersTo"].is_object())
            })
        }),
    ];
    // The cases above made to be refused: one that builds says nothing of the refusal it was
    // made for
    let refused = [
        "with a security level",
        "a string encrypted",
        "an order of decimals above zero",
        "an order with generated elements",
        "said not rangeCountable",
        "said not rangeSummable",
        "with an empty averageable",
        "with an empty skipIfAbsent",
        "with an empty summableOffCountIndex",
        "said not countable",
        "maxBytes on the array",
        "distinctFrom on the array",
        "a rule nested past the limit",
    ];
    let mut refused_as_expected = vec![0usize; refused.len()];
    let mut declared_and_built = vec![0usize; typed.len()];
    let (mut read, mut built) = (0, 0);
    let mut differences = Vec::new();
    // The cases declaring a `$ref` that names no definition of the contract, by origin, with
    // whether they were registered under full validation and the refusal of their definition
    let mut refused_for_a_ref: Vec<(String, bool, ProtocolError)> = Vec::new();
    for case in &cases {
        let expected_refusal = refused
            .iter()
            .position(|what| case.origin.ends_with(&format!("({what})")));
        // A reference is held to its rules on every parse, validating or not, and registration
        // checks the schema before the parse, which would refuse most of these cases first:
        // the cases that change one reference are read as a contract holds them alone, where
        // the reader of the reference is what refuses
        let modes: &[bool] =
            if case.origin.contains(" (reference ") || case.origin == read_as_held_alone {
                &[false]
            } else {
                &[true, false]
            };
        for &full_validation in modes {
            // A `$ref` of a definition names a definition of the contract, and nothing else:
            // a case declaring another is refused from its definition, whatever its schema
            // does, and is not compared
            let names_no_definition = if full_validation {
                holds_a_ref_naming_no_definition(case)
            } else {
                reads_a_ref_naming_no_definition(case, false)
            };
            if names_no_definition {
                match refused_from_its_definition(case, full_validation) {
                    None => continue,
                    Some(Err(difference)) => {
                        read += 1;
                        differences.push(difference);
                        continue;
                    }
                    Some(Ok(refusal))
                        if refused_for_a_ref_naming_no_definition(&refusal, full_validation) =>
                    {
                        read += 1;
                        refused_for_a_ref.push((case.origin.clone(), full_validation, refusal));
                        continue;
                    }
                    // Refused by a rule that comes before the `$ref` is read: compared as
                    // every other case is, with the schema the definition writes back to
                    Some(Ok(_)) => {}
                }
            }
            let Some((both_built, difference)) = built_both_ways(case, full_validation) else {
                continue;
            };
            read += 1;
            match expected_refusal {
                Some(_) if both_built => differences.push(format!(
                    "{}: built, where it was made to be refused (full validation: \
                     {full_validation})",
                    case.origin
                )),
                Some(expected) => refused_as_expected[expected] += 1,
                None => {}
            }
            if both_built {
                built += 1;
                for (count, (_, declares)) in declared_and_built.iter_mut().zip(&typed) {
                    if declares(&case.schema) {
                        *count += 1;
                    }
                }
            }
            differences
                .extend(difference.map(|difference| {
                    format!("{difference} (full validation: {full_validation})")
                }));
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences over {read} schemas read as definitions:\n{}",
        differences.len(),
        differences
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    // Enough build for the comparison to mean something, and each typed keyword is among them
    assert!(built > written.len() + 300, "{built} of {read}");
    let never_built: Vec<&str> = declared_and_built
        .iter()
        .zip(&typed)
        .filter(|(count, _)| **count == 0)
        .map(|(_, (keyword, _))| *keyword)
        .collect();
    assert!(
        never_built.is_empty(),
        "no document type that builds declares {never_built:?}"
    );
    let never_refused: Vec<&str> = refused_as_expected
        .iter()
        .zip(&refused)
        .filter(|(count, _)| **count == 0)
        .map(|(_, what)| *what)
        .collect();
    assert!(
        never_refused.is_empty(),
        "no case read as a definition was made {never_refused:?}"
    );
    // The written document types that point a `$ref` elsewhere than at a definition of the
    // contract build from their schemas, and are refused from their definitions, at the `$ref`
    for origin in [
        "written profile (referring to definitions)",
        "written constrained (referring to a property)",
        "written profile (a ref into a const)",
    ] {
        let case = cases
            .iter()
            .find(|case| case.origin == origin)
            .unwrap_or_else(|| panic!("{origin} is not among the cases"));
        for full_validation in [true, false] {
            let from_schema = DocumentType::try_from_schema(
                case.contract_id,
                1,
                case.config.version(),
                &case.name,
                Value::from(case.schema.clone()),
                case.schema_defs()
                    .expect("expected the definitions of the case")
                    .as_ref(),
                &case.tokens,
                &case.config,
                full_validation,
                &mut vec![],
                PlatformVersion::latest(),
            );
            assert!(
                from_schema.is_ok(),
                "{origin}: refused from its schema: {:?} (full validation: {full_validation})",
                from_schema.err()
            );
            let refusal = refused_for_a_ref
                .iter()
                .find(|(seen, full, _)| seen == origin && *full == full_validation)
                .map(|(_, _, refusal)| refusal)
                .unwrap_or_else(|| {
                    panic!("{origin} was not read (full validation: {full_validation})")
                });
            assert!(
                refused_for_a_ref_naming_no_definition(refusal, full_validation),
                "{origin}: {refusal} (full validation: {full_validation})"
            );
        }
    }
}

/// What the validation schema builder of a typed definition made of a case, against the builder
/// of the schema the definition writes back to.
enum ValidationSchemaVerdict {
    /// Both built the same validation schema.
    Built,
    /// Both refused, with this refusal.
    Refused(String),
    /// The case declares a `$ref` that names no definition of the contract, and the typed
    /// builder refuses it: a definition may not hold one, so it is not compared.
    RefusedForItsRef,
    /// They differ, as this says.
    Differs(String),
}

/// The validation schema of `case` read as a definition, built from the definition and of the
/// schema registration builds it of today: the schema the definition writes back to, with the
/// `$defs` its definitions write back to and the base schema added. `None` for a case that does
/// not read as a definition, or whose definition does not write back.
fn validation_schema_both_ways(case: &Case) -> Option<ValidationSchemaVerdict> {
    // As a client of protocol version 16 writes it, each integer type named
    let case = &case.naming_integer_types();
    let platform_version = PlatformVersion::latest();
    let origin = &case.origin;
    let schema_defs = case.schema_defs()?;
    let definition = DocumentTypeDefinition::try_from_schema(
        &Value::from(case.schema.clone()),
        platform_version,
    )
    .ok()?;
    let definitions = match &schema_defs {
        Some(schema_defs) => {
            Some(SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version).ok()?)
        }
        None => None,
    };
    let schema = definition.to_schema(platform_version).ok()?;
    let written_defs = match &definitions {
        Some(definitions) => Some(definitions.to_schema_defs(platform_version).ok()?),
        None => None,
    };
    let root = match DocumentType::enrich_with_base_schema(
        schema,
        written_defs.map(Value::from),
        platform_version,
    ) {
        Ok(root) => root,
        Err(error) => {
            return Some(ValidationSchemaVerdict::Differs(format!(
                "{origin}: the base schema is not added to the written schema: {error}"
            )))
        }
    };
    let DocumentTypeDefinition::V0(definition) = &definition;
    let typed_definitions = definitions
        .as_ref()
        .map(|SchemaDefinitions::V0(definitions)| definitions);
    let typed = match ValidationSchema::try_from_definition(
        definition,
        typed_definitions,
        platform_version,
    ) {
        Ok(built) => Ok(built),
        Err(ProtocolError::DataContractError(refusal)) => Err(refusal.to_string()),
        Err(error) => {
            return Some(ValidationSchemaVerdict::Differs(format!(
                "{origin}: the typed builder fails with no refusal: {error}"
            )))
        }
    };
    if reads_a_ref_naming_no_definition(case, true) {
        match &typed {
            Err(refusal) if refusal.contains("does not name a definition of the contract") => {
                return Some(ValidationSchemaVerdict::RefusedForItsRef)
            }
            // Refused by a rule that comes before the `$ref` is read: compared as every other
            // case is, with the schema the definition writes back to
            Err(_) => {}
            Ok(_) => {
                return Some(ValidationSchemaVerdict::Differs(format!(
                    "{origin}: the typed builder builds a definition holding a `$ref` that names \
                     no definition of the contract"
                )))
            }
        }
    }
    let written = ValidationSchema::try_from_root(&root).map_err(|refusal| refusal.to_string());
    Some(match (typed, written) {
        (Ok(typed), Ok(written)) if typed == written => ValidationSchemaVerdict::Built,
        (Ok(typed), Ok(written)) => ValidationSchemaVerdict::Differs(format!(
            "{origin}: the typed builder builds\n{:#?}\n{:#?}\nwhere the written schema builds\n\
             {:#?}\n{:#?}",
            typed.root.to_value(),
            typed.references.keys().collect::<Vec<_>>(),
            written.root.to_value(),
            written.references.keys().collect::<Vec<_>>(),
        )),
        (Err(typed), Err(written)) if typed == written => ValidationSchemaVerdict::Refused(typed),
        (Err(typed), Err(written)) => ValidationSchemaVerdict::Differs(format!(
            "{origin}: the typed builder refuses with `{typed}` where the written schema is \
             refused with `{written}`"
        )),
        (Ok(_), Err(written)) => ValidationSchemaVerdict::Differs(format!(
            "{origin}: the typed builder builds where the written schema is refused with \
             `{written}`"
        )),
        (Err(typed), Ok(_)) => ValidationSchemaVerdict::Differs(format!(
            "{origin}: the typed builder refuses with `{typed}` where the written schema builds"
        )),
    })
}

/// A change made to one property of a document type, knowing its name and another property's.
type PropertyChange = (&'static str, fn(&mut JsonValue, &str, &str));

/// An `encryptedFor` that reads as a definition.
fn encrypted_for_declaration() -> JsonValue {
    json!({
        "recipient": "$ownerId",
        "recipientKey": "recipientKeyId",
        "senderKey": "senderKeyId",
        "scheme": "ecdh-secp256k1-aes256-cbc",
    })
}

/// Changes to one property that reach each keyword and each refusal of the validation schema's
/// builder: a keyword where consensus does not check it, a pattern that does not parse, a
/// `$ref` to each kind of place, an `$id`, a name listed twice.
fn validation_schema_property_changes() -> Vec<PropertyChange> {
    vec![
        ("an unparsed pattern", |property, _, _| {
            property["pattern"] = json!("(");
        }),
        ("a parsed pattern", |property, _, _| {
            property["pattern"] = json!("^\\d{2}[a-z]?\\cA$");
        }),
        ("maxBytes inside contains", |property, _, _| {
            property["contains"] = json!({ "maxBytes": 3 });
        }),
        ("byteArray inside contains", |property, _, _| {
            property["contains"] = json!({ "type": "array", "byteArray": true });
        }),
        ("encryptedFor inside contains", |property, _, _| {
            property["contains"] = json!({ "encryptedFor": encrypted_for_declaration() });
        }),
        ("a contains", |property, _, _| {
            property["contains"] = json!({
                "type": "string",
                "pattern": "^a",
                "contains": { "const": 1, "additionalProperties": true },
            });
        }),
        ("maxBytes on items", |property, _, _| {
            property["items"] = json!({ "type": "string", "maxBytes": 5 });
        }),
        ("encryptedFor on items", |property, _, _| {
            property["items"] = json!({
                "type": "array",
                "byteArray": true,
                "encryptedFor": encrypted_for_declaration(),
            });
        }),
        ("maxBytes on items of items", |property, _, _| {
            property["items"] = json!({
                "type": "array",
                "items": { "type": "string", "maxBytes": 2 },
            });
        }),
        ("maxBytes and encryptedFor on a member", |property, _, _| {
            property["properties"] = json!({
                "m": { "type": "string", "maxBytes": 4, "position": 0 },
                "n": {
                    "type": "array",
                    "byteArray": true,
                    "encryptedFor": encrypted_for_declaration(),
                    "position": 1,
                },
            });
        }),
        ("maxBytes beside a ref", |property, _, _| {
            property["$ref"] = json!("#/$defs/label");
            property["maxBytes"] = json!(3);
        }),
        ("a ref to a definition", |property, _, _| {
            *property = json!({
                "$ref": "#/$defs/label",
                "position": property["position"].clone(),
            });
        }),
        ("encryptedFor beside a ref", |property, _, _| {
            property["$ref"] = json!("#/$defs/label");
            property["encryptedFor"] = encrypted_for_declaration();
        }),
        ("a ref to another property", |property, _, other| {
            *property = json!({
                "$ref": format!("#/properties/{other}"),
                "position": property["position"].clone(),
            });
        }),
        ("a ref to the root", |property, _, _| {
            property["$ref"] = json!("#");
        }),
        ("a ref to its own type", |property, name, _| {
            property["type"] = json!("string");
            property["$ref"] = json!(format!("#/properties/{name}/type"));
        }),
        ("a ref to a member of its enum", |property, name, _| {
            property["enum"] = json!([{ "type": "string" }]);
            property["$ref"] = json!(format!("#/properties/{name}/enum/0"));
        }),
        (
            "a ref to a member of its enum as the parser writes it",
            |property, name, _| {
                property["enum"] = json!([{ "type": "string" }]);
                property["$ref"] = json!(format!("#/properties/{name}/enum[0]"));
            },
        ),
        ("a ref to its enum", |property, name, _| {
            property["enum"] = json!(["a"]);
            property["$ref"] = json!(format!("#/properties/{name}/enum"));
        }),
        ("a ref to the first required name", |property, _, _| {
            property["$ref"] = json!("#/required/0");
        }),
        (
            "a ref to the required names as the parser writes it",
            |property, _, _| {
                property["$ref"] = json!("#/required[0]");
            },
        ),
        ("a ref to a missing definition", |property, _, _| {
            property["$ref"] = json!("#/$defs/missing");
        }),
        ("a ref to the schema URI", |property, _, _| {
            property["$ref"] = json!("#/$schema");
        }),
        ("a ref to a schema in its const", |property, name, _| {
            property["const"] = json!({ "type": "string", "maxLength": 3, "maxBytes": 6 });
            property["$ref"] = json!(format!("#/properties/{name}/const"));
        }),
        (
            "a ref to a const another ref reaches",
            |property, name, other| {
                property["const"] = json!({
                    "type": "string",
                    "items": { "maxBytes": 6 },
                    "properties": { "x": { "maxBytes": 1, "encryptedFor": encrypted_for_declaration() } },
                });
                property["items"] = json!({ "$ref": format!("#/properties/{name}/const") });
                property["contains"] = json!({ "$ref": format!("#/properties/{other}") });
            },
        ),
        (
            "a ref to a const the validator refuses",
            |property, name, _| {
                property["const"] = json!({ "allOf": [], "type": "string" });
                property["$ref"] = json!(format!("#/properties/{name}/const"));
            },
        ),
        (
            "a ref to a const of the wrong shapes",
            |property, name, _| {
                property["const"] = json!({ "type": 5, "minLength": -1 });
                property["$ref"] = json!(format!("#/properties/{name}/const"));
            },
        ),
        ("a ref to a list in its const", |property, name, _| {
            property["const"] = json!([1, 2]);
            property["$ref"] = json!(format!("#/properties/{name}/const"));
        }),
        ("a ref to an example", |property, name, _| {
            property["examples"] = json!([{ "type": "integer", "maxBytes": 2 }]);
            property["$ref"] = json!(format!("#/properties/{name}/examples/0"));
        }),
        (
            "a ref in its const reached by a ref",
            |property, name, other| {
                property["const"] = json!({ "$ref": format!("#/properties/{other}") });
                property["items"] = json!({ "$ref": format!("#/properties/{name}/const") });
            },
        ),
        (
            "an identifier that is not a plain name",
            |property, _, _| {
                property["$id"] = json!("#x");
            },
        ),
        ("a plain identifier", |property, _, _| {
            property["$id"] = json!("x.y-z$_1");
        }),
        ("an example naming an identifier", |property, _, _| {
            property["examples"] = json!([{ "a": { "$id": "http://x/y" } }]);
        }),
        (
            "an example naming an identifier the validator skips",
            |property, _, _| {
                property["examples"] =
                    json!([{ "enum": { "$id": "#" }, "$id": 5, "const": ["#"] }]);
                property["enum"] = json!([{ "$id": "#" }]);
                property["const"] = json!({ "$id": "#" });
            },
        ),
        (
            "a name listed twice for dependentRequired",
            |property, _, _| {
                property["dependentRequired"] = json!({ "a": ["c"], "b": ["c", "c"] });
            },
        ),
        ("dependentRequired", |property, _, _| {
            property["dependentRequired"] = json!({ "a": ["b"], "c": [] });
        }),
        ("a list of types", |property, _, _| {
            property["type"] = json!(["string", "null", "string"]);
        }),
        ("bounds", |property, _, _| {
            property["minimum"] = json!(-1.5);
            property["maximum"] = json!(2);
            property["exclusiveMinimum"] = json!(-7);
            property["exclusiveMaximum"] = json!(1e300);
            property["multipleOf"] = json!(0.25);
        }),
        ("literals", |property, _, _| {
            property["enum"] =
                json!([1, -1, 1.5, 2.0, "a", null, true, [1, [2]], { "b": 1, "a": { "c": null } }]);
            property["const"] = json!({ "x": -0.0, "y": 18446744073709551615u64 });
        }),
        ("each format", |property, _, _| {
            property["format"] = json!("date-time");
        }),
        ("each object keyword", |property, _, _| {
            property["required"] = json!(["m", "m"]);
            property["minProperties"] = json!(1);
            property["maxProperties"] = json!(3);
            property["additionalProperties"] = json!(true);
            property["uniqueItems"] = json!(false);
            property["minItems"] = json!(0);
            property["minLength"] = json!(2);
        }),
        ("a pointer with an escape", |property, name, _| {
            property["$ref"] = json!(format!("#/properties/{name}~1x"));
        }),
        ("a pointer that is no plain URL", |property, _, _| {
            property["$ref"] = json!("#/properties/%61");
        }),
        ("a ref to another's encryptedFor", |property, _, other| {
            property["$ref"] = json!(format!("#/properties/{other}/encryptedFor"));
        }),
        ("a ref to its generatedFrom", |property, name, other| {
            property["generatedFrom"] =
                json!({ "function": "sys.stringTransformations.lowercase", "params": [other] });
            property["items"] = json!({ "$ref": format!("#/properties/{name}/generatedFrom") });
            property["contains"] =
                json!({ "$ref": format!("#/properties/{name}/generatedFrom/params/0") });
        }),
        ("a ref past a scalar", |property, name, _| {
            property["$ref"] = json!(format!("#/properties/{name}/position/x"));
        }),
        ("a ref to its items and contains", |property, name, _| {
            property["items"] = json!({ "type": "string", "maxBytes": 3 });
            property["contains"] = json!({ "type": "string", "pattern": "^b" });
            property["properties"] = json!({
                "i": { "$ref": format!("#/properties/{name}/items"), "position": 0 },
                "c": { "$ref": format!("#/properties/{name}/contains"), "position": 1 },
            });
        }),
    ]
}

/// Document types made to reach each keyword and each refusal of the validation schema's
/// builder that the other cases reach rarely or never: each change of
/// [`validation_schema_property_changes`] to each property of each written document type, then
/// whole document types for the document schema's own keywords, `$defs`, the readings a `$ref`
/// is built in and the `$id`s of references and rules.
fn validation_schema_cases(written: &[Case]) -> Vec<Case> {
    let mut cases = Vec::new();
    let changes = validation_schema_property_changes();
    for case in written {
        let names: Vec<String> = case.schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(|properties| properties.keys().cloned())
            .collect();
        for (position, name) in names.iter().enumerate() {
            let other = names
                .get((position + 1) % names.len())
                .cloned()
                .unwrap_or_default();
            for (what, change) in &changes {
                cases.push(changed(case, &format!("{name}: {what}"), |target| {
                    change(
                        &mut target["schema"]["properties"][name.as_str()],
                        name,
                        &other,
                    );
                }));
            }
        }
    }

    let base = written
        .iter()
        .find(|case| case.name == "profile")
        .expect("expected the written document type profile");
    let with = |what: &str, schema: JsonValue, defs: JsonValue| {
        changed(base, what, |target| {
            target["schema"] = schema;
            target["defs"] = defs;
        })
    };
    let document = |properties: JsonValue| {
        json!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
        })
    };
    let label = json!({ "type": "string", "maxLength": 63, "position": 0 });
    let mut keywords = document(json!({ "label": label }));
    keywords["description"] = json!("every keyword of the document schema");
    keywords["$comment"] = json!("and a comment");
    keywords["minProperties"] = json!(1);
    keywords["maxProperties"] = json!(2);
    keywords["dependentRequired"] = json!({ "label": ["other"] });
    keywords["required"] = json!(["label", "$createdAt", "$updatedAt"]);
    let mut listed_twice = keywords.clone();
    listed_twice["dependentRequired"] = json!({ "label": ["other", "other"] });
    let mut required_twice = keywords.clone();
    required_twice["required"] = json!(["label", "label"]);
    let mut system_twice = keywords.clone();
    system_twice["required"] = json!(["label", "$createdAt", "$createdAt"]);

    let reference = |extra: JsonValue| {
        let mut reference = json!({
            "type": "permanentDocument",
            "contractId": "6hVQW16jyvZyGSQk2YVty4ND6bgFXozizYWnPt753uW5",
            "documentType": "post",
        });
        if let (Some(reference), Some(extra)) = (reference.as_object_mut(), extra.as_object()) {
            reference.extend(extra.clone());
        }
        let mut post = identifier_property(1);
        post["refersTo"] = reference;
        document(json!({ "label": label, "post": post }))
    };
    let mut counted = document(json!({ "label": label }));
    counted["propertyConstraints"] = json!({
        "few": {
            "lessThan": [
                { "countOf": ["post", { "author": "$ownerId", "$id": "#not plain" }] },
                3,
            ],
        },
    });
    let mut counted_plain = counted.clone();
    counted_plain["propertyConstraints"]["few"]["lessThan"][0]["countOf"][1]["$id"] =
        json!("label");
    let mut retracted = counted.clone();
    retracted["retractedWhen"] = retracted["propertyConstraints"]["few"].clone();
    retracted["propertyConstraints"] = json!({ "const": { "present": "label" } });
    let mut summed_when = document(json!({ "label": label }));
    summed_when["immutable"] = json!([{
        "property": "label",
        "when": {
            "not": {
                "lessThan": [
                    { "add": [1, { "sumOf": ["post", "amount", { "$id": "a b" }] }] },
                    3,
                ],
            },
        },
    }]);

    // Definitions that refer to each other, in each reading a `$ref` is built in
    let definitions = json!({
        "a": { "$ref": "#/$defs/b" },
        "b": { "$ref": "#/$defs/a" },
        "object": {
            "type": "object",
            "properties": {
                "x": { "$ref": "#/$defs/bounded", "position": 0 },
                "y": { "type": "string", "maxBytes": 3, "position": 1 },
            },
            "additionalProperties": false,
        },
        "bounded": { "type": "string", "maxBytes": 3 },
        "list": { "type": "array", "items": { "$ref": "#/$defs/bounded" } },
        "plain": { "type": "string", "maxLength": 3 },
        "plainList": { "type": "array", "items": { "$ref": "#/$defs/plain" } },
        "contained": { "type": "array", "contains": { "$ref": "#/$defs/bounded" } },
        "missing": { "type": "array", "items": { "$ref": "#/$defs/nowhere" } },
    });
    // Definitions a `$ref` of which names no definition of the contract, each with the others
    let pointing_elsewhere = [
        (
            "root",
            json!({ "type": "object", "contains": { "$ref": "#" } }),
        ),
        ("uri", json!({ "items": { "$ref": "#/$schema" } })),
        ("deep", json!({ "$ref": "#/$defs/object/properties/x" })),
    ];
    let refer = |to: &str| json!({ "$ref": format!("#/$defs/{to}"), "position": 1 });
    let mut cases_of_definitions: Vec<Case> = [
        "a",
        "object",
        "bounded",
        "list",
        "plainList",
        "contained",
        "missing",
    ]
    .iter()
    .map(|to| {
        with(
            &format!("a ref to the definition {to}"),
            document(json!({ "label": label, "referring": refer(to) })),
            definitions.clone(),
        )
    })
    .collect();
    for (to, definition) in pointing_elsewhere {
        let mut definitions = definitions.clone();
        definitions[to] = definition;
        cases_of_definitions.push(with(
            &format!("a ref to the definition {to}"),
            document(json!({ "label": label, "referring": refer(to) })),
            definitions,
        ));
    }
    // A name with dots, which the parser reads as a path to another property
    cases_of_definitions.push(with(
        "a ref the parser reads through a name with dots",
        document(json!({
            "x.properties.y": { "type": "string", "maxLength": 3, "position": 0 },
            "x": {
                "type": "object",
                "properties": { "y": { "type": "integer", "position": 0 } },
                "additionalProperties": false,
                "position": 1,
            },
            "z": { "$ref": "#/properties/x.properties.y", "position": 2 },
            "w": { "$ref": "#/properties/x.y", "position": 3 },
        })),
        JsonValue::Null,
    ));
    // A literal a `$ref` reaches is read as a schema: each keyword of the wrong shape there,
    // and each the validator compiles only beside another
    for constant in [
        json!({ "type": 5 }),
        json!({ "type": ["string", 1] }),
        json!({ "type": "text" }),
        json!({ "enum": 1 }),
        json!({ "properties": 1 }),
        json!({ "additionalProperties": 1 }),
        json!({ "required": [1] }),
        json!({ "minLength": -1 }),
        json!({ "dependentRequired": 1 }),
        json!({ "dependentRequired": { "a": ["b", "b"] } }),
        json!({ "byteArray": false }),
        json!({ "pattern": "(" }),
        json!({ "format": "color" }),
        json!({ "minimum": "a" }),
        json!({ "$ref": 1 }),
        json!({ "encryptedFor": { "recipient": 1 } }),
        json!({ "encryptedFor": encrypted_for_declaration(), "maxBytes": 3 }),
        json!({ "items": 1 }),
        json!({ "then": {}, "minContains": 1, "additionalItems": false }),
        json!({ "if": {}, "then": {} }),
        json!({ "additionalItems": false, "items": [1] }),
        json!({ "$id": "#inside a literal" }),
        json!({ "properties": { "a": { "$ref": "#/properties/name" } } }),
    ] {
        let mut name = label.clone();
        name["const"] = constant.clone();
        let schema = document(json!({
            "name": name,
            "referring": { "$ref": "#/properties/name/const", "position": 1 },
            "listing": {
                "type": "array",
                "items": { "$ref": "#/properties/name/const" },
                "position": 2,
            },
        }));
        cases_of_definitions.push(with(
            &format!("a ref to the const {constant}"),
            schema,
            JsonValue::Null,
        ));
    }
    // Properties named as the keywords whose values the validator's resolver skips
    cases_of_definitions.push(with(
        "properties named enum and const",
        document(json!({
            "enum": { "type": "string", "$id": "#skipped", "position": 0 },
            "const": {
                "type": "object",
                "properties": { "$id": { "type": "string", "$id": "#also", "position": 0 } },
                "position": 1,
            },
        })),
        json!({ "enum": { "$id": "#skipped" } }),
    ));
    cases_of_definitions.push(with(
        "a definition with an identifier that is not a plain name",
        document(json!({ "label": label })),
        json!({ "named": { "type": "string", "$id": "#/x" } }),
    ));
    // An identifier below `items` and below `contains`
    cases_of_definitions.push(with(
        "an element with an identifier that is not a plain name",
        document(json!({
            "list": {
                "type": "array",
                "items": { "type": "string", "maxLength": 5, "$id": "#/x" },
                "maxItems": 3,
                "position": 0,
            },
        })),
        JsonValue::Null,
    ));
    cases_of_definitions.push(with(
        "a contained schema with an identifier that is not a plain name",
        document(json!({
            "list": {
                "type": "array",
                "byteArray": true,
                "maxItems": 8,
                "contains": { "$id": "#/x" },
                "position": 0,
            },
        })),
        JsonValue::Null,
    ));

    cases.extend([
        with(
            "every keyword of the document schema",
            keywords,
            JsonValue::Null,
        ),
        with(
            "dependentRequired listing a name twice",
            listed_twice,
            JsonValue::Null,
        ),
        with(
            "required listing a name twice",
            required_twice,
            JsonValue::Null,
        ),
        with(
            "required listing a system time twice",
            system_twice,
            JsonValue::Null,
        ),
        with(
            "a findBy naming an identifier",
            reference(json!({ "findBy": { "$id": "#not plain" } })),
            JsonValue::Null,
        ),
        with(
            "a where naming an identifier",
            reference(json!({
                "where": { "enum": "#skipped", "$id": "not plain" },
                "anyOf": [{ "type": "identity" }],
            })),
            JsonValue::Null,
        ),
        with(
            "a combined reference naming an identifier",
            reference(json!({
                "allOf": [{
                    "type": "permanentDocument",
                    "documentType": "post",
                    "findBy": { "$id": "label", "author": "$ownerId" },
                    "where": { "$id": "label" },
                }, {
                    "type": "permanentDocument",
                    "documentType": "post",
                    "findBy": { "$id": "#" },
                }],
            })),
            JsonValue::Null,
        ),
        with(
            "a count filter naming an identifier",
            counted,
            JsonValue::Null,
        ),
        with(
            "a count filter naming a plain identifier",
            counted_plain,
            JsonValue::Null,
        ),
        with(
            "a retraction naming an identifier",
            retracted,
            JsonValue::Null,
        ),
        with(
            "an immutable condition naming an identifier",
            summed_when,
            JsonValue::Null,
        ),
    ]);
    cases.extend(cases_of_definitions);
    cases
}

/// The validation schema of a document type built from its typed definition is the one built
/// of the schema the definition writes back to, with the base schema added, as registration
/// builds it today: the same schema, or the same refusal. On the written document types, the
/// corpus, schemas generated from both, the fixtures of the index, rule and reference keywords
/// and cases made for the builder's keywords and refusals.
#[test]
fn should_build_the_validation_schema_of_a_definition_as_of_the_schema_it_writes() {
    let values = generated_values();
    let written = written_cases();
    let mut rng = StdRng::seed_from_u64(61);
    let mut cases = written.clone();
    cases.extend(written.iter().flat_map(|case| {
        (0..300)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let corpus = corpus_cases();
    cases.extend(corpus.iter().cloned());
    cases.extend(corpus.iter().flat_map(|case| {
        (0..2)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    for (fixture, cases_of) in [
        (include_str!("index_keyword_cases.json"), "index keywords"),
        (
            include_str!("reference_keyword_cases.json"),
            "reference keywords",
        ),
    ] {
        let fixtures: Vec<JsonValue> =
            serde_json::from_str(fixture).expect("expected the fixture to parse");
        for (position, fixture) in fixtures.iter().enumerate() {
            let mut case = written[0].clone();
            case.name = fixture["name"]
                .as_str()
                .expect("expected a document type name")
                .to_string();
            case.origin = format!("{cases_of} {position} {}", case.name);
            case.defs = None;
            case.schema = fixture["schema"].clone();
            if fixture["moderated"] == json!(true) {
                case.config = moderated_config(PlatformVersion::latest());
            }
            cases.push(case);
        }
    }
    let rule_cases: JsonValue = serde_json::from_str(include_str!("rule_cases.json"))
        .expect("expected the rule cases to parse");
    let mut ruled = written[0].clone();
    ruled.origin = "ruled".to_string();
    ruled.defs = None;
    ruled.schema = rule_cases["schema"].clone();
    for (position, rule) in rule_cases["rules"]
        .as_array()
        .expect("expected a list of rules")
        .iter()
        .enumerate()
    {
        cases.push(changed(&ruled, &format!("rule {position}"), |target| {
            target["schema"]["propertyConstraints"] = json!({ "rule": rule });
            target["schema"]["immutable"] = json!([{ "property": "label", "when": rule }]);
        }));
    }
    cases.extend(validation_schema_cases(&written));

    let (mut compared, mut built, mut refused_for_its_ref) = (0, 0, 0);
    let mut refusals = Vec::new();
    let mut differences = Vec::new();
    for case in &cases {
        let Some(verdict) = validation_schema_both_ways(case) else {
            continue;
        };
        match verdict {
            ValidationSchemaVerdict::Built => built += 1,
            ValidationSchemaVerdict::Refused(refusal) => refusals.push(refusal),
            ValidationSchemaVerdict::RefusedForItsRef => {
                refused_for_its_ref += 1;
                continue;
            }
            ValidationSchemaVerdict::Differs(difference) => differences.push(difference),
        }
        compared += 1;
    }
    assert!(
        differences.is_empty(),
        "{} differences over {compared} definitions:\n{}",
        differences.len(),
        differences
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    // Enough build, enough are refused and enough declare a `$ref` naming no definition for
    // the comparison to mean something
    assert!(built > 2000, "{built} of {compared} built");
    assert!(
        refusals.len() > 300,
        "{} of {compared} refused",
        refusals.len()
    );
    assert!(
        refused_for_its_ref > 500,
        "{refused_for_its_ref} refused for a `$ref` naming no definition"
    );
    // Every refusal of the builder of a schema that a definition can meet is met both ways.
    // Those it cannot: a repeated key (a definition names none twice), the document schema's
    // `$id` (a definition has no such keyword at its root), a key that is not text, a value
    // JSON cannot hold, and the meta-schema's refusals of the root keys a definition writes
    // in one fixed form (`type`, the annotations) or does not write (`$id`, `examples`, ...).
    // Nor any refusal of a pointer other than `#/$defs/<name>`, or of a schema only such a
    // pointer reaches (a literal, a keyword's value): a definition holds no such `$ref`
    let never_met: Vec<&str> = [
        "does not resolve within the document schema",
        "is not a plain name",
        "is read beside a property's `$ref`",
        "is read where the document type parser does not read it",
        "is read inside `contains`",
        "lists a name twice",
        "compiles no `pattern`",
        "meta-schema refuses the document schema's `required`",
        "(reached through `$ref`",
    ]
    .into_iter()
    .filter(|met| !refusals.iter().any(|refusal| refusal.contains(met)))
    .collect();
    assert!(
        never_met.is_empty(),
        "no definition is refused with {never_met:?}"
    );
}

/// A `$ref` of a definition names a definition of the contract, `#/$defs/<name>`, and nothing
/// else. For each other place a schema's `$ref` may point at (a property, a member of a
/// definition, a literal, an index, a reference, a rule, a map of names), on a property and in a
/// `contains`, the schema registers or is refused as it is today, and the definition is refused
/// at registration with its own error at the `$ref`. A `$ref` naming a definition builds both
/// ways.
#[test]
fn should_refuse_a_definition_whose_ref_names_no_definition_of_the_contract() {
    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("expected a default config");
    let defs = json!({
        "label": { "type": "string", "maxLength": 10 },
        "box": {
            "type": "object",
            "properties": { "inner": { "type": "string", "maxLength": 10, "position": 0 } },
            "additionalProperties": false,
        },
    });
    let schema_with = |referring: JsonValue| {
        let mut post = identifier_property(1);
        post["refersTo"] = json!({ "type": "identity" });
        json!({
            "type": "object",
            "indices": [{ "name": "byLabel", "properties": [{ "label": "asc" }] }],
            "propertyConstraints": { "short": { "lessThan": [{ "length": "label" }, 10] } },
            "properties": {
                "label": { "type": "string", "maxLength": 63, "position": 0 },
                "post": post,
                "title": {
                    "type": "string",
                    "maxLength": 63,
                    "examples": [{ "type": "string", "maxLength": 5 }],
                    "position": 2,
                },
                "kind": {
                    "type": "object",
                    "properties": { "a": { "type": "string", "maxLength": 5, "position": 0 } },
                    "additionalProperties": false,
                    "const": { "type": "string", "maxLength": 5 },
                    "enum": [{ "type": "string", "maxLength": 5 }],
                    "position": 3,
                },
                "referring": referring,
            },
            "additionalProperties": false,
        })
    };
    let register = |schema: &JsonValue, from_definition: bool| {
        let schema = Value::from(schema.clone());
        let schema_defs: BTreeMap<String, Value> = Value::from(defs.clone())
            .into_btree_string_map()
            .expect("expected the definitions to be an object");
        if from_definition {
            let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
                .expect("expected the schema to read as a definition");
            let definitions =
                SchemaDefinitions::try_from_schema_defs(&schema_defs, platform_version)
                    .expect("expected the definitions to read");
            DocumentType::try_from_definition(
                Identifier::new([1; 32]),
                1,
                config.version(),
                "referring",
                &definition,
                Some(&definitions),
                &BTreeMap::new(),
                &config,
                true,
                ContestedPatterns::CompiledOnBuild,
                &mut vec![],
                platform_version,
            )
        } else {
            DocumentType::try_from_schema(
                Identifier::new([1; 32]),
                1,
                config.version(),
                "referring",
                schema,
                Some(&schema_defs),
                &BTreeMap::new(),
                &config,
                true,
                &mut vec![],
                platform_version,
            )
        }
    };
    let on_a_property = |referred: &str| json!({ "$ref": referred, "position": 4 });
    let in_a_contains = |referred: &str| {
        json!({
            "type": "array",
            "items": { "type": "string", "maxLength": 5 },
            "contains": { "$ref": referred },
            "maxItems": 3,
            "position": 4,
        })
    };

    // Whether the schema registers, with the `$ref` on a property and in a `contains`
    for (referred, registers_on_a_property, registers_in_a_contains) in [
        ("#/properties/label", true, true),
        ("#/$defs/box/properties/inner", true, true),
        ("#/properties/kind/const", true, true),
        ("#/properties/kind/enum/0", false, true),
        ("#/properties/title/examples/0", false, true),
        ("#/indices/0", false, false),
        ("#/properties/post/refersTo", false, false),
        ("#/propertyConstraints/short", false, true),
        ("#/properties", false, false),
        ("#/$defs", false, true),
        ("#", false, false),
    ] {
        for (placement, referring, registers) in [
            (
                "on a property",
                on_a_property(referred),
                registers_on_a_property,
            ),
            (
                "in a contains",
                in_a_contains(referred),
                registers_in_a_contains,
            ),
        ] {
            let schema = schema_with(referring);
            let from_schema = register(&schema, false);
            assert_eq!(
                from_schema.is_ok(),
                registers,
                "{referred} {placement}: {from_schema:?}"
            );
            let refusal = register(&schema, true)
                .expect_err("expected the definition to be refused for its `$ref`");
            // The depth check reads the written schema before the definition is checked, and
            // refuses a `$ref` that reaches the property holding it as a cycle, both ways alike
            let refused_alike_as_a_cycle = refusal.to_string().contains("contains cycles")
                && from_schema
                    .as_ref()
                    .err()
                    .is_some_and(|from_schema| from_schema.to_string() == refusal.to_string());
            assert!(
                refused_for_a_ref_naming_no_definition(&refusal, true) || refused_alike_as_a_cycle,
                "{referred} {placement}: {refusal}"
            );
        }
    }

    for referred in ["#/$defs/label", "#/$defs/box"] {
        let schema = schema_with(on_a_property(referred));
        let from_schema = register(&schema, false);
        let from_definition = register(&schema, true);
        assert!(
            from_schema.is_ok() && from_definition.is_ok(),
            "{referred}: {from_schema:?} {from_definition:?}"
        );
    }
}

/// A document schema with a value at every keyword that takes one of a few names or codes.
fn closed_keywords_schema() -> JsonValue {
    let mut contract = identifier_property(1);
    contract["refersTo"] = json!({
        "type": "contract",
        "contractRequirements": { "moderation": "elected", "owner": "self" },
    });
    let mut target = identifier_property(3);
    target["refersTo"] = json!({
        "type": "permanentDocument",
        "contractId": "$self.targetContract",
        "documentType": "$self.targetType",
        "documentTypeRequirements": {
            "properties": {
                "slot": {
                    "name": "title",
                    "type": "string",
                    "when": { "equal": ["$kind", { "const": "permanentDocument" }] },
                },
            },
            "when": {
                "allOf": [
                    { "in": ["$kind", ["permanentDocument", "moderatedDocument"]] },
                    { "contains": ["$electedAbilities", "$property"] },
                    { "present": "$moderatorAbilities.deleteWithin" },
                ],
            },
        },
    });
    let hash = json!({ "function": "sys.hash.sha256d", "params": ["."] });
    let mut found = identifier_property(6);
    found["refersTo"] = json!({
        "type": "deletableDocument",
        "documentType": "commitment",
        "findBy": { "hash": hash },
        "constraints": {
            "chooseFirst": {
                "among": "hash",
                "validWhen": { "hash": hash },
                "by": [{ "$createdAt": "asc" }],
            },
        },
    });
    json!({
        "type": "object",
        "canBeDeleted": true,
        "transferable": 0,
        "tradeMode": 0,
        "creationRestrictionMode": 0,
        "signatureSecurityLevelRequirement": 2,
        "requiresIdentityEncryptionBoundedKey": 0,
        "requiresIdentityDecryptionBoundedKey": 0,
        "actionFees": { "pricing": "fixed", "create": { "owner": 1 } },
        "tokenCost": {
            "create": { "tokenPosition": 0, "amount": 1, "effect": 0, "gasFeesPaidBy": 0 },
        },
        "indices": [{
            "name": "byLabel",
            "properties": [{ "label": "asc" }],
            "unique": true,
            "countable": "countable",
            "contested": {
                "resolution": 0,
                "fieldMatches": [{ "field": "label", "regexPattern": "^a$" }],
            },
        }],
        "properties": {
            "label": { "type": "string", "maxLength": 20, "position": 0 },
            "contract": contract,
            "key": {
                "type": "integer",
                "minimum": 0,
                "maximum": 4294967295_u64,
                "refersTo": {
                    "type": "identityPublicKey",
                    "identityProperty": "$ownerId",
                    "keyRequirements": { "purpose": "authentication" },
                },
                "position": 2,
            },
            "target": target,
            "secret": {
                "type": "array",
                "byteArray": true,
                "maxItems": 64,
                "encryptedFor": {
                    "recipient": "$ownerId",
                    "recipientKey": "key",
                    "senderKey": "key",
                    "scheme": "ecdh-secp256k1-aes256-cbc",
                },
                "position": 4,
            },
            "lower": {
                "type": "string",
                "maxLength": 20,
                "generatedFrom": {
                    "function": "sys.stringTransformations.lowercase",
                    "params": ["label"],
                },
                "position": 5,
            },
            "found": found,
        },
        "additionalProperties": false,
    })
}

/// A keyword that takes one of a few names or codes takes, as a typed definition, the ones the
/// schema check of registration takes there and no other. Each such keyword is tried with every
/// name and code any of them takes, and with values none takes: where the check admits the
/// schema the definition reads it, and where the definition reads it the check does not refuse
/// the value, at its place or at what holds it.
#[test]
fn should_take_for_each_closed_keyword_the_values_the_schema_check_takes() {
    let platform_version = PlatformVersion::latest();
    let mut case = written_cases().swap_remove(0);
    case.defs = None;
    case.schema = closed_keywords_schema();
    let verdicts = |case: &Case| {
        // As a client of protocol version 16 writes it, each integer type named
        let case = &case.naming_integer_types();
        let root = case
            .validating_root(platform_version)
            .expect("expected a root");
        let read = DocumentTypeDefinition::try_from_schema(
            &Value::from(case.schema.clone()),
            platform_version,
        );
        (native_refusal(&root), read)
    };
    let (refusal, read) = verdicts(&case);
    assert!(refusal.is_none(), "{refusal:?}");
    read.expect("expected the schema to read as a definition");

    let places = [
        "/canBeDeleted",
        "/transferable",
        "/tradeMode",
        "/creationRestrictionMode",
        "/signatureSecurityLevelRequirement",
        "/requiresIdentityEncryptionBoundedKey",
        "/requiresIdentityDecryptionBoundedKey",
        "/actionFees/pricing",
        "/tokenCost/create/effect",
        "/tokenCost/create/gasFeesPaidBy",
        "/indices/0/contested/resolution",
        "/indices/0/properties/0/label",
        "/indices/0/countable",
        "/properties/contract/refersTo/contractRequirements/moderation",
        "/properties/contract/refersTo/contractRequirements/owner",
        "/properties/key/refersTo/keyRequirements/purpose",
        "/properties/target/refersTo/documentTypeRequirements/properties/slot/type",
        "/properties/target/refersTo/documentTypeRequirements/properties/slot/when/equal/0",
        "/properties/target/refersTo/documentTypeRequirements/when/allOf/0/in/0",
        "/properties/target/refersTo/documentTypeRequirements/when/allOf/1/contains/0",
        "/properties/target/refersTo/documentTypeRequirements/when/allOf/2/present",
        "/properties/secret/encryptedFor/scheme",
        "/properties/lower/generatedFrom/function",
        "/properties/found/refersTo/findBy/hash/function",
        "/properties/found/refersTo/constraints/chooseFirst/by/0/$createdAt",
    ];
    let mut candidates: Vec<JsonValue> = (0..=4).map(|code| json!(code)).collect();
    candidates.extend([json!(255), json!(true), json!(false), json!(null)]);
    candidates.extend(
        [
            "",
            "asc",
            "desc",
            "sideways",
            "fixed",
            "feeMultiplier",
            "elected",
            "electionOpen",
            "self",
            "other",
            "authentication",
            "encryption",
            "decryption",
            "transfer",
            "voting",
            "owner",
            "system",
            "string",
            "identifier",
            "integer",
            "boolean",
            "array",
            "object",
            "$kind",
            "$property",
            "$id",
            "$moderatorAbilities.deleteKeepsFields",
            "$moderatorAbilities.changeFields",
            "$electedAbilities",
            "$moderatorAbilities.deleteWithin",
            "$moderatorAbilities.deleteSettled",
            "$moderatorAbilities.deleteSettled.approversPredateDocument",
            "$moderatorAbilities.delete",
            "ecdh-secp256k1-aes256-cbc",
            "sys.stringTransformations.camelCase",
            "sys.stringTransformations.capitalize",
            "sys.stringTransformations.homographSafeASCII",
            "sys.stringTransformations.lowercase",
            "sys.stringTransformations.snakeCase",
            "sys.stringTransformations.uppercase",
            "sys.tokens.decimals",
            "sys.hash.sha256d",
            "sys.hash.sha256",
            "notCountable",
            "countable",
            "countableAllowingOffset",
            "onlyWhenConsumed",
        ]
        .map(|name| json!(name)),
    );

    let mut taken = 0;
    for place in places {
        for candidate in &candidates {
            let mut changed = case.clone();
            *changed
                .schema
                .pointer_mut(place)
                .unwrap_or_else(|| panic!("expected a value at {place}")) = candidate.clone();
            let (refusal, read) = verdicts(&changed);
            match (&refusal, &read) {
                (None, Ok(_)) => taken += 1,
                (None, Err(error)) => {
                    panic!("{place}: the check takes {candidate}, the definition does not: {error}")
                }
                (Some(refusal), Ok(_)) => {
                    // Refused for something the value brings with it, somewhere else: the
                    // definition applies no such rule
                    let at = refusal.instance_path();
                    assert!(
                        at != place && !place.starts_with(&format!("{at}/")),
                        "{place}: the definition takes {candidate}, the check refuses it at `{at}` \
                         ({})",
                        refusal.keyword()
                    );
                }
                (Some(_), Err(_)) => {}
            }
        }
    }
    // Every place takes at least two values, and none takes them all
    assert!(taken >= places.len() * 2, "{taken}");
    assert!(taken < places.len() * 8, "{taken}");
}

/// The root of the `profile` document type with `change` applied.
fn profile_root_with(change: impl FnOnce(&mut JsonValue)) -> JsonValue {
    let case = written_cases()
        .into_iter()
        .find(|case| case.name == "profile")
        .expect("expected the profile case");
    let mut root = case
        .validating_root(PlatformVersion::latest())
        .expect("expected a root");
    change(&mut root);
    root
}

/// A change to a document schema's root.
type RootChange = Box<dyn FnOnce(&mut JsonValue)>;

#[test]
fn should_refuse_each_meta_schema_rule_with_a_json_schema_error() {
    let cases: Vec<(&str, RootChange)> = vec![
        (
            "a null flag",
            Box::new(|root| root["documentsMutable"] = json!(null)),
        ),
        (
            "an unknown root key",
            Box::new(|root| root["documentMutable"] = json!(true)),
        ),
        (
            "a MASTER security level",
            Box::new(|root| root["signatureSecurityLevelRequirement"] = json!(0)),
        ),
        (
            "a dotted summed property",
            Box::new(|root| root["documentsSummable"] = json!("a.b")),
        ),
        (
            "a hyphenated property name",
            Box::new(|root| {
                root["properties"]["a-b"] =
                    json!({ "type": "string", "maxLength": 1, "position": 9 })
            }),
        ),
        (
            "an unknown property keyword",
            Box::new(|root| root["properties"]["name"]["nullable"] = json!(true)),
        ),
        (
            "a pattern without maxLength",
            Box::new(|root| {
                root["properties"]["note"]["pattern"] = json!("^a");
                root["properties"]["note"]
                    .as_object_mut()
                    .map(|note| note.remove("maxLength"));
            }),
        ),
        (
            "an identifier of 20 bytes",
            Box::new(|root| root["properties"]["avatar"]["minItems"] = json!(20)),
        ),
        (
            "items beside byteArray",
            Box::new(|root| root["properties"]["avatar"]["items"] = json!({ "type": "integer" })),
        ),
        (
            "an element keyword elements do not take",
            Box::new(|root| root["properties"]["tags"]["items"]["const"] = json!("a")),
        ),
        (
            "a nested property without position",
            Box::new(|root| {
                root["properties"]["meta"]["properties"]["a"]
                    .as_object_mut()
                    .map(|a| a.remove("position"));
            }),
        ),
        (
            "a duplicate enum member",
            Box::new(|root| root["properties"]["kind"]["enum"] = json!(["a", "a"])),
        ),
        (
            "a descending index property",
            Box::new(|root| root["indices"][1]["properties"][0]["score"] = json!("desc")),
        ),
        (
            "an index without a name",
            Box::new(|root| {
                root["indices"][1]
                    .as_object_mut()
                    .map(|index| index.remove("name"));
            }),
        ),
        (
            "a non-boolean unique",
            Box::new(|root| root["indices"][0]["unique"] = json!("yes")),
        ),
        (
            "an unknown refersTo key",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({ "type": "identity", "extra": 1 })
            }),
        ),
        (
            "a contract id beside an identity reference",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({
                    "type": "identity",
                    "contractId": "6hVQW16jyvZyGSQk2YVty4ND6bgFXozizYWnPt753uW5",
                })
            }),
        ),
        (
            "an empty definitions map",
            Box::new(|root| root["$defs"] = json!({})),
        ),
        (
            "a token amount past 48 bits",
            Box::new(|root| {
                root["tokenCost"] =
                    json!({ "create": { "tokenPosition": 0, "amount": 281474976710656_u64 } })
            }),
        ),
        (
            "a where `in` of 31 values",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({
                    "type": "permanentDocument",
                    "documentType": "post",
                    "findBy": { "author": "$ownerId" },
                    "where": { "kind": { "in": (0..31).collect::<Vec<_>>() } },
                })
            }),
        ),
    ];
    for (case, change) in cases {
        let root = profile_root_with(change);
        assert!(
            meta_schema_refusal(&root).is_some(),
            "{case}: the meta-schema admits it"
        );
        let refusal = native_refusal(&root).unwrap_or_else(|| panic!("{case}: admitted"));
        assert!(!is_index_property_name_cap(&refusal), "{case}");
    }
}

#[test]
fn should_report_where_and_which_rule_a_schema_breaks() {
    let root = profile_root_with(|root| {
        root["properties"]["meta"]["properties"]["a"]["maxLength"] = json!(-1)
    });
    let refusal = native_refusal(&root).expect("expected a refusal");
    assert_eq!(
        refusal.instance_path(),
        "/properties/meta/properties/a/maxLength"
    );
    assert_eq!(refusal.keyword(), "minimum");

    let root = profile_root_with(|root| {
        root["properties"]["meta"]["properties"]["a"]
            .as_object_mut()
            .map(|a| a.remove("position"));
    });
    let refusal = native_refusal(&root).expect("expected a refusal");
    assert_eq!(refusal.instance_path(), "/properties/meta/properties/a");
    assert_eq!(refusal.keyword(), "required");

    let root = profile_root_with(|root| root["properties"]["name"]["position"] = json!(null));
    let refusal = native_refusal(&root).expect("expected a refusal");
    assert_eq!(refusal.instance_path(), "/properties/name/position");
    assert_eq!(refusal.keyword(), "type");
}

#[test]
fn should_hold_index_property_names_to_255_bytes() {
    // 128 two-byte characters: 256 bytes, which the meta-schema's 256 characters admitted
    let too_long = "é".repeat(128);
    let longest = format!("{}a", "é".repeat(127));
    assert_eq!(longest.len(), 255);
    for (name, admitted) in [(too_long, false), (longest, true)] {
        let root = profile_root_with(|root| {
            let mut property = serde_json::Map::new();
            property.insert(name.clone(), json!("asc"));
            root["indices"][1]["properties"] = json!([property]);
        });
        assert_eq!(meta_schema_refusal(&root), None, "{name}");
        match native_refusal(&root) {
            None => assert!(admitted, "{} bytes admitted", name.len()),
            Some(refusal) => {
                assert!(!admitted, "{} bytes refused: {refusal}", name.len());
                assert!(is_index_property_name_cap(&refusal), "{refusal}");
                assert_eq!(refusal.instance_path(), "/indices/1/properties/0");
            }
        }
    }
}

#[test]
fn should_take_the_last_entry_of_a_repeated_key_as_the_meta_schema_did() {
    // The meta-schema check read a repeated key's last entry: so do the native checks
    let platform_version = PlatformVersion::latest();
    let mut case = written_cases()
        .into_iter()
        .find(|case| case.name == "profile")
        .expect("expected the profile case");
    case.schema["documentsMutable"] = json!(true);
    let mut schema = Value::from(case.schema.clone());
    if let Value::Map(map) = &mut schema {
        map.push((Value::Text("documentsMutable".to_string()), Value::Null));
    }
    let root = DocumentType::enrich_with_base_schema(schema, None, platform_version)
        .expect("expected a root")
        .try_to_validating_json()
        .expect("expected JSON");
    assert_eq!(root["documentsMutable"], JsonValue::Null);
    assert!(meta_schema_refusal(&root).is_some());
    assert!(native_refusal(&root).is_some());
}

#[test]
fn should_name_the_document_schema_uri_the_base_schema_adds() {
    let root = profile_root_with(|_| {});
    assert_eq!(root["$schema"], json!(DOCUMENT_SCHEMA_URI));
}

/// The first error of the meta-schema check on `root`, as that check returned it.
fn meta_schema_error(root: &JsonValue) -> Option<JsonSchemaError> {
    let meta_schema = select_document_meta_schema(3, "native schema tests")
        .expect("expected the document meta-schema");
    let error = meta_schema
        .validate(root)
        .err()
        .and_then(|mut errors| errors.next())
        .map(JsonSchemaError::from);
    error
}

#[test]
fn should_refuse_with_the_keyword_location_and_parameters_of_the_meta_schema_check() {
    let cases: Vec<(&str, RootChange)> = vec![
        (
            "a null flag",
            Box::new(|root| root["documentsMutable"] = json!(null)),
        ),
        (
            "an unknown root key",
            Box::new(|root| root["documentMutable"] = json!(true)),
        ),
        (
            "a MASTER security level",
            Box::new(|root| root["signatureSecurityLevelRequirement"] = json!(0)),
        ),
        (
            "a dotted summed property",
            Box::new(|root| root["documentsSummable"] = json!("a.b")),
        ),
        (
            "a hyphenated property name",
            Box::new(|root| {
                root["properties"]["a-b"] =
                    json!({ "type": "string", "maxLength": 1, "position": 9 })
            }),
        ),
        (
            "an unknown property keyword",
            Box::new(|root| root["properties"]["name"]["nullable"] = json!(true)),
        ),
        (
            "a pattern without maxLength",
            Box::new(|root| root["properties"]["score"]["pattern"] = json!("^a")),
        ),
        (
            "an identifier of 20 bytes",
            Box::new(|root| root["properties"]["avatar"]["minItems"] = json!(20)),
        ),
        (
            "items beside byteArray",
            Box::new(|root| root["properties"]["avatar"]["items"] = json!({ "type": "integer" })),
        ),
        (
            "an element keyword elements do not take",
            Box::new(|root| root["properties"]["tags"]["items"]["const"] = json!("a")),
        ),
        (
            "a nested property without position",
            Box::new(|root| {
                root["properties"]["meta"]["properties"]["a"]
                    .as_object_mut()
                    .map(|a| a.remove("position"));
            }),
        ),
        (
            "a duplicate enum member",
            Box::new(|root| root["properties"]["kind"]["enum"] = json!(["a", "a"])),
        ),
        (
            "a descending index property",
            Box::new(|root| root["indices"][1]["properties"][0]["score"] = json!("desc")),
        ),
        (
            "an index without a name",
            Box::new(|root| {
                root["indices"][1]
                    .as_object_mut()
                    .map(|index| index.remove("name"));
            }),
        ),
        (
            "a non-boolean unique",
            Box::new(|root| root["indices"][0]["unique"] = json!("yes")),
        ),
        (
            "an unknown refersTo key",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({ "type": "identity", "extra": 1 })
            }),
        ),
        (
            "a contract id beside an identity reference",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({
                    "type": "identity",
                    "contractId": "6hVQW16jyvZyGSQk2YVty4ND6bgFXozizYWnPt753uW5",
                })
            }),
        ),
        (
            "an empty definitions map",
            Box::new(|root| root["$defs"] = json!({})),
        ),
        (
            "a token amount past 48 bits",
            Box::new(|root| {
                root["tokenCost"] =
                    json!({ "create": { "tokenPosition": 0, "amount": 281474976710656_u64 } })
            }),
        ),
        (
            "a negative maxLength",
            Box::new(|root| root["properties"]["meta"]["properties"]["a"]["maxLength"] = json!(-1)),
        ),
        (
            "a zero multipleOf",
            Box::new(|root| root["properties"]["score"]["multipleOf"] = json!(0)),
        ),
        (
            "an unknown countable mode",
            Box::new(|root| root["indices"][0]["countable"] = json!("sometimes")),
        ),
        (
            "an uncompilable pattern",
            Box::new(|root| root["properties"]["name"]["pattern"] = json!("[")),
        ),
        (
            "a repeated type",
            Box::new(|root| root["properties"]["name"]["type"] = json!(["string", "string"])),
        ),
        (
            "an identityPublicKey reference without a key property",
            Box::new(|root| {
                root["properties"]["score"]["refersTo"] = json!({ "type": "identityPublicKey" })
            }),
        ),
        (
            "an element reference to an identity public key",
            Box::new(|root| {
                root["properties"]["tags"]["items"] = json!({
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": IDENTIFIER_MEDIA_TYPE,
                    "refersTo": { "type": "identityPublicKey", "keyIdProperty": "score" },
                })
            }),
        ),
        (
            "generatedFrom beside a $ref",
            Box::new(|root| {
                root["properties"]["label"]["type"] = json!("string");
                root["properties"]["label"]["generatedFrom"] = json!({
                    "function": "sys.stringTransformations.lowercase",
                    "params": ["name"],
                });
            }),
        ),
        (
            "a where value of no kind",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({
                    "type": "permanentDocument",
                    "documentType": "post",
                    "findBy": { "author": "$ownerId" },
                    "where": { "kind": 5 },
                })
            }),
        ),
        (
            "a terminal beside summableOffCountIndex",
            Box::new(|root| {
                root["indices"][0] = json!({
                    "name": "i",
                    "summableOffCountIndex": "base",
                    "rangeSummable": true,
                    "terminal": "name",
                })
            }),
        ),
        (
            "a rule name with a hyphen",
            Box::new(|root| root["propertyConstraints"] = json!({ "a-b": { "present": "name" } })),
        ),
        (
            "an equality of three operands",
            Box::new(|root| {
                root["propertyConstraints"] = json!({ "r": { "equal": ["score", 1, 2] } })
            }),
        ),
        (
            "an ifThen of three conditions",
            Box::new(|root| {
                let condition = json!({ "present": "name" });
                root["propertyConstraints"] =
                    json!({ "r": { "ifThen": [condition, condition, condition] } })
            }),
        ),
        (
            "a summed path that is no path",
            Box::new(|root| {
                root["propertyConstraints"] =
                    json!({ "r": { "lessThan": [{ "sumOf": ["post", "a-b"] }, 5] } })
            }),
        ),
        (
            "a counted filter key that is no path",
            Box::new(|root| {
                root["propertyConstraints"] =
                    json!({ "r": { "lessThan": [{ "countOf": ["post", { "a-b": "name" }] }, 5] } })
            }),
        ),
        (
            "an operand of no expression type",
            Box::new(|root| root["propertyConstraints"] = json!({ "r": { "equal": [1.5, 1] } })),
        ),
        (
            "an empty findBy key",
            Box::new(|root| {
                root["properties"]["avatar"]["refersTo"] = json!({
                    "type": "permanentDocument",
                    "documentType": "post",
                    "findBy": { "": "." },
                })
            }),
        ),
        (
            "a token contract id byte past 255",
            Box::new(|root| {
                let mut contract_id = vec![json!(1); 32];
                contract_id[0] = json!(256);
                root["tokenCost"] = json!({
                    "create": { "contractId": contract_id, "tokenPosition": 0, "amount": 1 },
                })
            }),
        ),
    ];
    let mut differences = Vec::new();
    for (case, change) in cases {
        let root = profile_root_with(change);
        let expected =
            meta_schema_error(&root).unwrap_or_else(|| panic!("{case}: the meta-schema admits it"));
        let refusal = native_refusal(&root).unwrap_or_else(|| panic!("{case}: admitted"));
        let shape = |error: &JsonSchemaError| {
            // A property name's error nests the name's own error in its parameters, which the
            // native checks give but for its location in the meta-schema
            let mut params = error.params().clone();
            if let Value::Map(params) = &mut params {
                params.retain(|(key, _)| key.as_text() != Some("schemaPath"));
            }
            (
                error.keyword().to_string(),
                error.instance_path().to_string(),
                params,
                error.property_name().to_string(),
            )
        };
        if shape(&refusal) != shape(&expected) {
            differences.push(format!(
                "{case}:\n  native {:?}\n  meta   {:?}",
                shape(&refusal),
                shape(&expected)
            ));
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn should_refuse_a_type_whose_references_cycle_as_its_documents_would_be() {
    let defs = BTreeMap::from([
        ("a".to_string(), Value::from(json!({ "$ref": "#/$defs/b" }))),
        ("b".to_string(), Value::from(json!({ "$ref": "#/$defs/a" }))),
    ]);
    let schema = Value::from(json!({
        "type": "object",
        "properties": {
            "tags": {
                "type": "array",
                "position": 0,
                "maxItems": 4,
                "items": { "type": "integer" },
                "contains": { "$ref": "#/$defs/a" },
            },
        },
        "additionalProperties": false,
    }));
    let error = super::check_validation_schema(&schema, Some(&defs), PlatformVersion::latest())
        .expect_err("expected the type to be refused");
    assert!(
        matches!(
            &error,
            ProtocolError::ConsensusError(consensus) if matches!(
                consensus.as_ref(),
                ConsensusError::BasicError(BasicError::ContractError(
                    DataContractError::InvalidContractStructure(_)
                ))
            )
        ),
        "{error:?}"
    );
}

#[test]
fn should_compare_numbers_exactly_across_their_readings() {
    // Equal as f64, distinct as the meta-schema check compared them
    assert!(!super::equal_json(
        &json!(9007199254740993_u64),
        &json!(9007199254740992.0)
    ));
    assert!(super::equal_json(&json!(1_u64), &json!(1.0)));
    assert!(super::equal_json(&json!(-3_i64), &json!(-3.0)));
}

/// A `contains` that is not a schema, `"contains": 1`: the document meta-schema check does
/// not constrain `contains`, so the native checks admit it too. Registration still refuses
/// it under either check: when the JSON Schema validator compiles the schema, or when the
/// type's validation schema is built.
#[test]
fn should_admit_a_contains_that_is_no_schema_as_the_meta_schema_check_does() {
    let mut case = written_cases()
        .into_iter()
        .find(|case| case.name == "profile")
        .expect("expected the profile case");
    let position = case.schema["properties"]
        .as_object()
        .map_or(0, |properties| properties.len());
    case.schema["properties"]["tags"] = json!({
        "type": "array",
        "position": position,
        "maxItems": 2,
        "items": { "type": "integer" },
        "contains": 1,
    });
    let mut tally = Tally::default();
    let differences = compare(&case, &mut tally);
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    assert_eq!(tally.both_accept, 1, "{tally:?}");
    assert_eq!(tally.parse_refusals, 1, "{tally:?}");
}

/// A `pattern` the document meta-schema leaves unchecked, inside a `contains` or in a system
/// property's schema, that compiles under the `regex` crate's default size limit but not
/// under the 5 MiB one the JSON Schema validator compiled the whole schema under at
/// registration once the meta-schema check passed. Neither the meta-schema nor the
/// validation schema's builder refuses it alone; registration refuses it with the native
/// checks as it did with the meta-schema check, with the same error.
#[test]
fn should_refuse_an_unchecked_pattern_over_the_registration_size_limit_as_the_compile_did() {
    let pattern = "\\pL{200}";
    assert!(super::validator_regex_within(pattern, Some(5 * (1 << 20))).is_none());
    assert!(super::validator_regex_within(pattern, None).is_some());
    for (place, property, schema) in [
        (
            "inside `contains`",
            "tags",
            json!({
                "type": "array",
                "maxItems": 2,
                "items": { "type": "integer" },
                "contains": { "pattern": pattern },
            }),
        ),
        (
            "in a property nested inside `contains`",
            "tags",
            json!({
                "type": "array",
                "maxItems": 2,
                "items": { "type": "integer" },
                "contains": {
                    "type": "object",
                    "properties": { "name": { "type": "string", "pattern": pattern } },
                },
            }),
        ),
        (
            "in a system property's schema",
            "$createdAt",
            json!({ "type": "integer", "pattern": pattern }),
        ),
    ] {
        let mut case = written_cases()
            .into_iter()
            .find(|case| case.name == "profile")
            .expect("expected the profile case");
        let mut schema = schema;
        if !property.starts_with('$') {
            schema["position"] = json!(case.schema["properties"]
                .as_object()
                .map_or(0, |properties| properties.len()));
        }
        case.schema["properties"][property] = schema;
        let root = case
            .validating_root(PlatformVersion::latest())
            .expect("expected a root");
        assert_eq!(meta_schema_refusal(&root), None, "{place}: the meta-schema");
        assert!(!case.refused_by_the_builder(), "{place}: the builder");
        for native in [false, true] {
            let refusal = match case.parse(native).expect("expected definitions") {
                Ok(_) => panic!("{place}: registration admits it (native checks: {native})"),
                Err(refusal) => refusal,
            };
            let error = json_schema_error(&refusal).unwrap_or_else(|| {
                panic!("{place}: expected a JSON Schema error (native checks: {native}), got {refusal:?}")
            });
            assert_eq!(
                error.keyword(),
                "format",
                "{place} (native checks: {native})"
            );
        }
    }
}

/// What the document meta-schema leaves unchecked, the native checks leave too: the value of
/// a property's `const`, which the meta-schema reads through the schema `true`, and the
/// schema of a system property, whose name the meta-schema admits without checking what it
/// names.
#[test]
fn should_admit_any_const_and_any_system_property_schema_as_the_meta_schema_check_does() {
    for (case, change) in [
        (
            "a number const",
            Box::new(|root: &mut JsonValue| {
                root["properties"]["score"]["const"] = json!(10);
            }) as RootChange,
        ),
        (
            "an unknown keyword on a system property schema",
            Box::new(|root: &mut JsonValue| {
                root["properties"]["$createdAt"] =
                    json!({ "type": "integer", "unknownKeyword": 1 });
            }) as RootChange,
        ),
        (
            "a system property schema with a malformed bound",
            Box::new(|root: &mut JsonValue| {
                root["properties"]["$createdAt"] = json!({ "type": "integer", "minimum": "a" });
            }) as RootChange,
        ),
    ] {
        let root = profile_root_with(change);
        assert_eq!(
            meta_schema_refusal(&root),
            None,
            "{case}: the meta-schema check"
        );
        assert!(native_refusal(&root).is_none(), "{case}: the native checks");
    }
}

/// A `tokenCost` `contractId` holding a float with no fractional part: the meta-schema checks
/// the bytes with `byteArray`, which reads each as an unsigned integer and refuses a float, so
/// the native checks refuse it too.
#[test]
fn should_refuse_a_float_token_cost_contract_id_byte_as_the_meta_schema_check_does() {
    let contract_id = |first: JsonValue| {
        let mut bytes = vec![json!(0); 32];
        bytes[0] = first;
        JsonValue::Array(bytes)
    };
    for (first, refused) in [(json!(1), false), (json!(1.0), true), (json!(256), true)] {
        let root = profile_root_with(|root| {
            root["tokenCost"] = json!({
                "create": { "contractId": contract_id(first.clone()), "tokenPosition": 0, "amount": 1 }
            });
        });
        assert_eq!(
            meta_schema_refusal(&root).is_some(),
            refused,
            "{first}: the meta-schema check"
        );
        assert_eq!(
            native_refusal(&root).is_some(),
            refused,
            "{first}: the native checks"
        );
    }
}

/// A rule of protocol version 15: in a list that must be unique, such as an `enum`'s members,
/// `0.0` and `-0.0` are one value at every length, as the native document validator compares
/// them.
#[test]
fn should_hold_zero_and_negative_zero_as_one_enum_member_at_every_length() {
    // The two numbers given, then distinct integers up to `length` members
    let members = |length: usize, first: f64, second: f64| {
        let mut members = vec![json!(first), json!(second)];
        members.extend((1..=length - 2).map(|member| json!(member)));
        JsonValue::Array(members)
    };
    for length in [2, 15, 16, 17] {
        let root = profile_root_with(|root| {
            root["properties"]["score"]["enum"] = members(length, 0.0, -0.0);
        });
        assert_eq!(
            native_refusal(&root).map(|error| error.keyword().to_string()),
            Some("uniqueItems".to_string()),
            "{length} members holding 0.0 and -0.0"
        );
        let root = profile_root_with(|root| {
            root["properties"]["score"]["enum"] = members(length, 0.0, 0.5);
        });
        assert!(native_refusal(&root).is_none(), "{length} distinct members");
    }
}

#[test]
fn should_refuse_an_unknown_private_document_generation_in_the_native_check() {
    // This declaration also passes the original grammar. Falling back to it would
    // hide a generation the native checker does not understand.
    let root = profile_root_with(|root| {
        root["private"] = json!({ "entrySize": 704 });
    });
    let mut unknown = PlatformVersion::latest().clone();
    unknown
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .parse_private_document = Some(u16::MAX);
    let refusal = check_document_type_schema(&Value::from(root), &unknown)
        .expect_err("the native check must recognize the private declaration's generation");
    assert!(
        matches!(
            refusal,
            ProtocolError::UnknownVersionMismatch {
                received: u16::MAX,
                ..
            }
        ),
        "{refusal}"
    );
}

/// A rule of protocol version 15: a document schema may declare `private`, which the
/// meta-schema refused as an unknown key, holding exactly `entrySize`, an integer from 1. The
/// parse holds the rest of the type to what a private type may declare.
#[test]
fn should_admit_private_which_the_meta_schema_refuses() {
    let root = profile_root_with(|root| {
        root["private"] = json!({ "entrySize": 704 });
    });
    assert!(
        meta_schema_refusal(&root).is_some(),
        "the meta-schema refuses the key"
    );
    assert!(
        native_refusal(&root).is_none(),
        "the native checks admit it"
    );

    for (declaration, keyword, instance_path) in [
        (json!(704), "type", "/private"),
        (json!({}), "required", "/private"),
        (
            json!({ "entrySize": 704, "constraints": [] }),
            "additionalProperties",
            "/private",
        ),
        (json!({ "entrySize": 0 }), "minimum", "/private/entrySize"),
        (
            json!({ "entrySize": 4_294_967_296u64 }),
            "maximum",
            "/private/entrySize",
        ),
        (json!({ "entrySize": 704.5 }), "type", "/private/entrySize"),
    ] {
        let root = profile_root_with(|root| {
            root["private"] = declaration.clone();
        });
        let refusal =
            native_refusal(&root).unwrap_or_else(|| panic!("{declaration} must be refused"));
        assert_eq!(refusal.keyword(), keyword, "{declaration}: {refusal}");
        assert_eq!(
            refusal.instance_path(),
            instance_path,
            "{declaration}: {refusal}"
        );
    }
}

/// Every deployed contract and fixture stays updatable under the rule on an object's member order:
/// unchanged, none of its objects is judged by the positions a new object is held to. Read as a
/// new registration, only the testnet contracts known to list an object out of position order
/// would be refused.
#[test]
fn should_keep_every_deployed_contract_updatable_under_the_member_order_rule() {
    let census = BTreeSet::from([
        "5hr7uQGA8WQpQS1WzgBKg9vKHjsRxuTBzmP7xsPmnuPP".to_string(),
        "HnNVSS2byYwjH2BmoTLUJG94xtoDNihBBzWVvh8c5TGD".to_string(),
        "XJMWN5fHC8p2BjHbWJvyBegj575DNhQTGSghpN2ToFk".to_string(),
    ]);
    let mut unupdatable = Vec::new();
    let mut unregistrable = BTreeSet::new();
    for case in written_cases().into_iter().chain(corpus_cases()) {
        let defs = case.schema_defs().unwrap();
        let schema = Value::from(case.schema.clone());
        let judge =
            MemberPositionOrder::new(defs.as_ref(), defs.as_ref(), PlatformVersion::latest());
        if judge
            .first_error_of_document_type(Some(&schema), &schema)
            .is_some()
            || judge.first_error_of_definitions().is_some()
        {
            unupdatable.push(case.origin.clone());
        }
        if MemberPositionOrder::new(None, defs.as_ref(), PlatformVersion::latest())
            .first_error_of_registration([&schema])
            .is_some()
        {
            unregistrable.insert(case.contract_id.to_string(Encoding::Base58));
        }
    }
    assert!(unupdatable.is_empty(), "{unupdatable:#?}");
    assert!(
        unregistrable.is_subset(&census),
        "deployed contracts a registration from protocol version 15 would refuse: \
         {unregistrable:?}"
    );
}

/// Every deployed contract and fixture would register under the rule on what a contract gains,
/// judged as a new registration (each of its document types has `required` lists a document can
/// meet, and each member is required exactly when a list names it), except the testnet types
/// whose own `required` names a property they do not declare, beside `additionalProperties:
/// false`, so that no document of them could ever be stored.
#[test]
fn should_register_every_deployed_contract_under_the_rule_on_what_a_contract_gains() {
    let census = BTreeSet::from([
        "DNvyDvViBnGLaSvqm66EY7nKu3DjMLC2Eb79GAU7ZGuw inventory".to_string(),
        "E3AuocXg62ffTmu9g5JcfJ3Y9DF4iKyUWRUq94G44ym4 utxo".to_string(),
        "EiAokJHgvphQbP4BLjPELcVQXDrvFmU8t42jgiYwrS5Q ECDHxDoc".to_string(),
        "FSAvxP1uEUYpb6zMd913tNvRkQthzwSeG5gejYH9S7KK pool".to_string(),
        "GshTVGeRNjh62KpQqHrLJUSgofrjoE9MrxAZ2w3wkcgT longTermMemory".to_string(),
    ]);
    let latest = PlatformVersion::latest();
    let mut refused = Vec::new();
    for case in written_cases().into_iter().chain(corpus_cases()) {
        let defs = case.schema_defs().unwrap();
        let Ok(document_type) = DocumentType::try_from_schema(
            case.contract_id,
            1,
            case.config.version(),
            &case.name,
            Value::from(case.schema.clone()),
            defs.as_ref(),
            &case.tokens,
            &case.config,
            false,
            &mut vec![],
            latest,
        ) else {
            continue;
        };
        if let Some(details) = document_type.as_ref().first_unmeetable_gained_requirement(
            None,
            &DefinitionsRoot::new(defs.as_ref()),
            1,
            latest,
        ) {
            let place = format!(
                "{} {}",
                case.contract_id.to_string(Encoding::Base58),
                case.name
            );
            if !(census.contains(&place) && details.contains("which is not one of its properties"))
            {
                refused.push(format!("{}: {details}", case.origin));
            }
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
}

#[test]
fn should_compile_non_lifecycle_fixtures_identically_with_parsers_three_and_four() {
    use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
    use crate::serialization::PlatformSerializable;
    let latest = PlatformVersion::latest();
    let mut previous = latest.clone();
    previous
        .dpp
        .contract_versions
        .document_type_versions
        .class_method_versions
        .try_from_schema = 3;
    let mut count = 0;
    for case in written_cases().into_iter().chain(corpus_cases()) {
        if case.schema.get("canBeErased").is_some() {
            continue;
        }
        let defs = case.schema_defs().unwrap();
        let parse = |version| {
            DocumentType::try_from_schema(
                case.contract_id,
                1,
                case.config.version(),
                &case.name,
                Value::from(case.schema.clone()),
                defs.as_ref(),
                &case.tokens,
                &case.config,
                false,
                &mut vec![],
                version,
            )
        };
        match (parse(&previous), parse(latest)) {
            (Ok(old), Ok(current)) => {
                assert_eq!(old, current, "{}", case.origin);
                let compile = |ty: &DocumentType| {
                    DocumentTypeInSerializationFormat::try_from_document_type(
                        ty.as_ref(),
                        ContractSchemaDefinitions::of_schema_defs(defs.as_ref()),
                        latest,
                    )
                    .unwrap()
                    .serialize_to_bytes()
                    .unwrap()
                };
                assert_eq!(compile(&old), compile(&current), "{}", case.origin);
                count += 1;
            }
            (Err(_), Err(_)) => {}
            (old, current) => panic!("{}: parser mismatch: {old:?} vs {current:?}", case.origin),
        }
    }
    assert!(
        count > 100,
        "expected the fixture and deployed-contract corpus, got {count}"
    );
}

/// Parser generation 5 parses every fixture and deployed contract declaring no permissions as
/// generation 4 does, validating or not: the same document type, the same compiled form, the same
/// validation operations, or the same refusal. The latest protocol version is compared with its
/// own tables holding the generations before document permissions in the permission slots
/// alone, the schema check and the reference parse included, so this compares those
/// generations with their predecessors on what both read.
#[test]
fn should_compile_every_fixture_without_permissions_identically_with_parsers_four_and_five() {
    use crate::tests::fixtures::document_permissions::without_document_permissions;
    let latest = PlatformVersion::latest();
    let previous = without_document_permissions(latest);
    let parser = |version: &PlatformVersion| {
        version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .try_from_schema
    };
    assert_eq!((parser(&previous), parser(latest)), (4, 5));
    let mut compared = 0;
    for case in written_cases().into_iter().chain(corpus_cases()) {
        if case.schema.get("permissions").is_some() {
            continue;
        }
        let Some(defs) = case.schema_defs() else {
            continue;
        };
        for full_validation in [false, true] {
            let parse = |version: &PlatformVersion| {
                let mut operations: Vec<ProtocolValidationOperation> = vec![];
                let parsed = DocumentType::try_from_schema(
                    case.contract_id,
                    1,
                    case.config.version(),
                    &case.name,
                    Value::from(case.schema.clone()),
                    defs.as_ref(),
                    &case.tokens,
                    &case.config,
                    full_validation,
                    &mut operations,
                    version,
                );
                (parsed, operations)
            };
            let (at_previous, operations_previous) = parse(&previous);
            let (at_latest, operations_latest) = parse(latest);
            let origin = format!("{} (full validation {full_validation})", case.origin);
            match (at_previous, at_latest) {
                (Ok(old), Ok(new)) => {
                    assert_eq!(old, new, "{origin}");
                    let compile = |document_type: &DocumentType| {
                        DocumentTypeInSerializationFormat::try_from_document_type(
                            document_type.as_ref(),
                            ContractSchemaDefinitions::of_schema_defs(defs.as_ref()),
                            &previous,
                        )
                        .expect("the type compiles")
                        .serialize_to_bytes()
                        .expect("the compiled form serializes")
                    };
                    assert_eq!(compile(&old), compile(&new), "{origin}");
                    assert_eq!(operations_previous, operations_latest, "{origin}");
                    compared += 1;
                }
                (Err(old), Err(new)) => {
                    assert_eq!(old.to_string(), new.to_string(), "{origin}");
                    compared += 1;
                }
                (old, new) => panic!("{origin}: parser mismatch: {old:?} vs {new:?}"),
            }
        }
    }
    assert!(
        compared > 200,
        "expected the fixture and deployed-contract corpus, got {compared}"
    );
}

/// Schema compatibility generation 3 judges every change of a schema declaring no permissions as
/// generation 2 does: on each fixture and deployed contract, the schema against itself, with a
/// property added, without its first property, and with `documentsMutable` flipped, the two
/// give the same answer.
#[test]
fn should_diff_schemas_without_permissions_alike_in_generations_2_and_3() {
    use crate::data_contract::document_type::schema::validate_schema_compatibility;
    use crate::tests::fixtures::document_permissions::without_document_permissions;
    let latest = PlatformVersion::latest();
    let previous = without_document_permissions(latest);
    let generation = |version: &PlatformVersion| {
        version
            .dpp
            .contract_versions
            .document_type_versions
            .schema
            .validate_schema_compatibility
    };
    assert_eq!((generation(&previous), generation(latest)), (2, 3));
    let mut compared = 0;
    for case in written_cases().into_iter().chain(corpus_cases()) {
        let original = &case.schema;
        if original.get("permissions").is_some() {
            continue;
        }
        let Some(properties) = original.get("properties").and_then(JsonValue::as_object) else {
            continue;
        };
        let mut added = original.clone();
        added["properties"]["parityAdded"] =
            serde_json::json!({ "type": "string", "maxLength": 8, "position": properties.len() });
        let mut removed = original.clone();
        if let (Some(first), Some(members)) = (
            properties.keys().next().cloned(),
            removed["properties"].as_object_mut(),
        ) {
            members.remove(&first);
        }
        let mut flipped = original.clone();
        let mutable = original
            .get("documentsMutable")
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        flipped["documentsMutable"] = JsonValue::Bool(!mutable);
        for changed in [original.clone(), added, removed, flipped] {
            let judged = |version: &PlatformVersion| {
                validate_schema_compatibility(original, &changed, version)
                    .map(|result| format!("{:?}", result.errors))
                    .map_err(|error| error.to_string())
            };
            assert_eq!(judged(&previous), judged(latest), "{}", case.origin);
            compared += 1;
        }
    }
    assert!(compared > 400, "expected the corpus, got {compared}");
}

/// The readers of a contract that is not parsed yet (`requiredSince` at creation, moderator
/// abilities and the moderation declarations that read them, the action fees charging
/// moderators, member order, the registration cost and the pattern bound) answer a contract
/// holding the definition of a document type as they answer the schema it writes back to: on
/// the written document types, the corpus and the changes generated on both, wherever the
/// schema and its `$defs` read as definitions.
#[cfg(feature = "validation")]
#[test]
fn should_answer_the_readers_of_an_unparsed_contract_from_a_definition_as_from_its_schema() {
    use crate::data_contract::serialized_version::reader_parity::{answers, written_back};
    use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
    use crate::data_contract::serialized_version::DataContractInSerializationFormat;

    let platform_version = PlatformVersion::latest();
    let values = generated_values();
    let written = written_cases();
    let mut rng = StdRng::seed_from_u64(18);
    let mut cases = written.clone();
    cases.extend(written.iter().flat_map(|case| {
        (0..100)
            .map(|_| mutated(case, &mut rng, &values))
            .collect::<Vec<_>>()
    }));
    let corpus = corpus_cases();
    cases.extend(corpus.iter().cloned());
    cases.extend(corpus.iter().map(|case| mutated(case, &mut rng, &values)));

    let mut compared = 0;
    // How many cases each reader answered with something other than nothing
    let mut reached: BTreeMap<&str, usize> = BTreeMap::new();
    let mut differences: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for case in &cases {
        // As a client of protocol version 16 writes it, each integer type named
        let case = &case.naming_integer_types();
        let schema = Value::from(case.schema.clone());
        let Ok(definition) = DocumentTypeDefinition::try_from_schema(&schema, platform_version)
        else {
            continue;
        };
        let definitions = match case.schema_defs() {
            None => continue,
            Some(None) => None,
            Some(Some(defs)) => {
                match SchemaDefinitions::try_from_schema_defs(&defs, platform_version) {
                    Ok(definitions) => Some(definitions),
                    Err(_) => continue,
                }
            }
        };
        // What does not write back has no schema to compare with
        if definition.to_schema(platform_version).is_err()
            || definitions
                .as_ref()
                .is_some_and(|definitions| definitions.to_schema_defs(platform_version).is_err())
        {
            continue;
        }
        let format: DataContractInSerializationFormat = DataContractInSerializationFormatV3 {
            id: case.contract_id,
            config: case.config.clone(),
            version: 1,
            owner_id: Identifier::from([8; 32]),
            definitions,
            document_definitions: BTreeMap::from([(case.name.clone(), definition)]),
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: Default::default(),
            tokens: case.tokens.clone(),
            keywords: vec![],
            description: None,
        }
        .into();
        compared += 1;
        let from_definitions = answers(&format);
        let from_schemas = answers(&written_back(&format));
        for (reader, answered) in [
            ("requiredSince", from_definitions.required_since.is_some()),
            (
                "moderator abilities",
                from_definitions.has_document_type_with_moderator_abilities,
            ),
            (
                "charging moderators",
                from_definitions.charging_moderators.is_some(),
            ),
            (
                "member order",
                from_definitions.member_position_order.is_some(),
            ),
            (
                "pattern refusal",
                from_definitions
                    .patterns
                    .iter()
                    .any(|errors| !errors.is_empty()),
            ),
        ] {
            *reached.entry(reader).or_default() += usize::from(answered);
        }
        if from_definitions != from_schemas {
            let difference = format!("{from_definitions:?}\n  !=\n{from_schemas:?}");
            let entry = differences
                .entry(
                    case.origin
                        .split(' ')
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                )
                .or_insert((0, format!("{}: {difference}", case.origin)));
            entry.0 += 1;
        }
    }
    assert!(
        differences.is_empty(),
        "{} kinds of difference over {compared} cases:\n{}",
        differences.len(),
        differences
            .values()
            .map(|(count, first)| format!("{count} x {first}"))
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    assert!(compared > corpus.len() + written.len() + 300, "{compared}");
    // A generated case giving an integer property a bound that is no 64-bit integer is not
    // compared: such a property is given no type to name, and its schema reads as no definition
    assert_eq!(compared, 1864);
    assert_eq!(
        reached,
        BTreeMap::from([
            ("charging moderators", 5),
            ("member order", 3),
            ("moderator abilities", 11),
            ("pattern refusal", 1),
            ("requiredSince", 22),
        ]),
        "the answers reached over {compared} cases"
    );
}

/// A chain of `levels` objects, each holding the next as its one member, `n`.
fn nested_objects(levels: usize) -> JsonValue {
    let mut object = json!({ "type": "string", "maxLength": 5, "position": 0 });
    for _ in 0..levels {
        object = json!({
            "type": "object",
            "properties": { "n": object },
            "additionalProperties": false,
            "position": 0,
        });
    }
    object
}

/// Document types made for the depth, `$ref` cycle and reference walk: nested near and past the
/// most a schema registers, directly and through a definition, a `$ref` cycle, a `$ref` to a
/// definition the contract does not have, one definition reached twice or through another, and
/// `$ref` keys in literals and in a map of names, which the walk follows wherever it meets them.
fn depth_walk_cases(written: &[Case]) -> Vec<Case> {
    let base = written
        .iter()
        .find(|case| case.name == "profile")
        .expect("expected the written profile");
    let with = |what: &str, schema: JsonValue, defs: JsonValue| {
        changed(base, what, |target| {
            target["schema"] = schema;
            target["defs"] = defs;
        })
    };
    let one_property = |property: JsonValue| {
        json!({
            "type": "object",
            "properties": { "p": property },
            "additionalProperties": false,
        })
    };
    let string_definition = json!({ "s": { "type": "string", "maxLength": 5 } });
    let mut cases = Vec::new();
    for levels in [100, 120, 123, 124, 125, 126, 127] {
        cases.push(with(
            &format!("{levels} objects deep"),
            one_property(nested_objects(levels)),
            JsonValue::Null,
        ));
        let mut deep = nested_objects(levels);
        deep.as_object_mut()
            .expect("expected an object")
            .remove("position");
        cases.push(with(
            &format!("{levels} objects deep through a definition"),
            one_property(json!({ "$ref": "#/$defs/deep", "position": 0 })),
            json!({ "deep": deep }),
        ));
        cases.push(with(
            &format!("{levels} objects deep in an unread definition"),
            one_property(json!({ "type": "string", "maxLength": 5, "position": 0 })),
            json!({ "deep": deep }),
        ));
    }
    cases.extend([
        with(
            "a definition referring to itself",
            one_property(json!({ "$ref": "#/$defs/a", "position": 0 })),
            json!({ "a": {
                "type": "object",
                "properties": { "x": { "$ref": "#/$defs/a", "position": 0 } },
                "additionalProperties": false,
            } }),
        ),
        with(
            "a definition the contract does not have",
            one_property(json!({ "$ref": "#/$defs/missing", "position": 0 })),
            string_definition.clone(),
        ),
        with(
            "a definition and no definitions",
            one_property(json!({ "$ref": "#/$defs/missing", "position": 0 })),
            JsonValue::Null,
        ),
        with(
            "one definition referred to twice",
            json!({
                "type": "object",
                "properties": {
                    "a": { "$ref": "#/$defs/s", "position": 0 },
                    "b": { "$ref": "#/$defs/s", "position": 1 },
                },
                "additionalProperties": false,
            }),
            string_definition.clone(),
        ),
        with(
            "a definition reached through another",
            one_property(json!({ "$ref": "#/$defs/a", "position": 0 })),
            json!({
                "a": {
                    "type": "object",
                    "properties": { "x": { "$ref": "#/$defs/b", "position": 0 } },
                    "additionalProperties": false,
                },
                "b": { "type": "string", "maxLength": 5 },
            }),
        ),
        with(
            "a definition referred to once",
            one_property(json!({ "$ref": "#/$defs/s", "position": 0 })),
            string_definition.clone(),
        ),
    ]);
    // A `$ref` key in a literal or in a map of names an author writes
    for (what, literal) in [
        ("the properties", json!({ "$ref": "#/properties" })),
        ("the root", json!({ "$ref": "#" })),
        ("a name of required", json!({ "$ref": "#/required/0" })),
        ("past required", json!({ "$ref": "#/required/5" })),
        ("an escaped key", json!({ "$ref": "#/$defs/a~1b" })),
        ("the base schema", json!({ "$ref": "#/$schema" })),
        ("the definitions", json!({ "$ref": "#/$defs" })),
        ("a definition", json!({ "$ref": "#/$defs/s" })),
        ("its own literal", json!({ "$ref": "#/properties/p/const" })),
        ("no pointer", json!({ "$ref": "other.json" })),
        ("a leading zero", json!({ "$ref": "#/required/00" })),
        ("a text that is no pointer", json!({ "$ref": 5 })),
    ] {
        cases.push(with(
            &format!("a const referring to {what}"),
            json!({
                "type": "object",
                "properties": {
                    "p": { "type": "string", "maxLength": 5, "position": 0, "const": literal },
                },
                "required": ["p", "$createdAt"],
                "additionalProperties": false,
            }),
            string_definition.clone(),
        ));
        cases.push(with(
            &format!("an enum referring to {what}"),
            one_property(json!({
                "type": "string",
                "maxLength": 5,
                "position": 0,
                "enum": ["a", literal],
            })),
            string_definition.clone(),
        ));
    }
    // The walk of the properties: a `$ref` of another form, one reaching its own definition in
    // another spelling, a property without a position, and definitions nested through others
    let object_of = |member: JsonValue| {
        json!({
            "type": "object",
            "properties": { "x": member },
            "additionalProperties": false,
        })
    };
    cases.extend([
        with(
            "a ref read as an array",
            one_property(json!({ "$ref": "#/properties[0]", "position": 0 })),
            string_definition.clone(),
        ),
        with(
            "a ref reaching its definition in another spelling",
            one_property(json!({ "$ref": "#/$defs/a", "position": 0 })),
            json!({ "a": object_of(json!({ "$ref": "#/$defs.a", "position": 0 })) }),
        ),
        with(
            "a property without a position",
            json!({
                "type": "object",
                "properties": {
                    "a": { "type": "string", "maxLength": 5, "position": 0 },
                    "b": { "type": "string", "maxLength": 5 },
                },
                "additionalProperties": false,
            }),
            JsonValue::Null,
        ),
        with(
            "definitions nested through others",
            json!({
                "type": "object",
                "properties": {
                    "p": { "$ref": "#/$defs/a", "position": 0 },
                    "q": { "type": "string", "maxLength": 5, "position": 1 },
                },
                "required": ["p"],
                "additionalProperties": false,
            }),
            json!({
                "a": object_of(json!({ "$ref": "#/$defs/b", "position": 0 })),
                "b": object_of(json!({ "$ref": "#/$defs/c", "position": 0 })),
                "c": { "type": "integer", "minimum": 0, "maximum": 9 },
            }),
        ),
        with(
            "a definition referring to itself through a member",
            one_property(json!({ "$ref": "#/$defs/a", "position": 0 })),
            json!({ "a": object_of(object_of(json!({ "$ref": "#/$defs/a", "position": 0 }))) }),
        ),
    ]);
    cases.push(with(
        "a lookup keyed by a $ref",
        one_property(json!({
            "type": "array",
            "byteArray": true,
            "minItems": 32,
            "maxItems": 32,
            "contentMediaType": IDENTIFIER_MEDIA_TYPE,
            "position": 0,
            "refersTo": {
                "type": "permanentDocument",
                "documentType": "profile",
                "findBy": { "$ref": "#/$defs/s" },
            },
        })),
        string_definition,
    ));
    cases
}

/// Runs `checks` on a thread with the stack an unoptimized build needs to read, write and walk a
/// definition nested to its bound.
fn on_a_large_stack(checks: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(checks)
        .expect("expected the thread to start")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

/// The cases a build from a definition is held to the walk of the schema it writes back to on:
/// [`definition_cases`] and [`depth_walk_cases`].
fn written_back_cases() -> (Vec<Case>, String) {
    let DefinitionCases {
        mut cases,
        written,
        read_as_held_alone,
    } = definition_cases();
    cases.extend(depth_walk_cases(&written));
    cases.extend(
        post_core_reader_cases(&written)
            .into_iter()
            .map(|(_, case)| case),
    );
    (cases, read_as_held_alone)
}

/// The definition `case` reads as, and the contract's definitions: `None` where its schema does
/// not read as a definition.
fn read_as_definitions(case: &Case) -> Option<(DocumentTypeDefinition, Option<SchemaDefinitions>)> {
    // As a client of protocol version 16 writes it, each integer type named
    let case = &case.naming_integer_types();
    let platform_version = PlatformVersion::latest();
    let schema_defs = case.schema_defs()?;
    let definition = DocumentTypeDefinition::try_from_schema(
        &Value::from(case.schema.clone()),
        platform_version,
    )
    .ok()?;
    let definitions = match &schema_defs {
        Some(schema_defs) => {
            Some(SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version).ok()?)
        }
        None => None,
    };
    Some((definition, definitions))
}

/// How the depth walk refused, by the start of its error.
fn depth_walk_refusal(errors: &[ConsensusError]) -> &'static str {
    match errors.first() {
        None => "accepted",
        Some(ConsensusError::BasicError(BasicError::DataContractMaxDepthExceedError(_))) => {
            "too deep"
        }
        Some(error) if error.to_string().contains("contains cycles") => "a cycle",
        Some(error) if error.to_string().contains("does not resolve") => "unresolved",
        Some(error) if error.to_string().contains("is not a JSON pointer") => "no pointer",
        Some(_) => "another refusal",
    }
}

/// A protocol version whose generation of the walk walks no definition refuses the document
/// types of a contract with the error it refuses one definition with.
#[test]
fn should_refuse_a_contract_as_one_definition_where_no_generation_walks_a_definition() {
    let definition = DocumentTypeDefinition::try_from_schema(
        &Value::from(json!({
            "type": "object",
            "properties": { "a": { "type": "i64", "position": 0 } },
            "additionalProperties": false,
        })),
        PlatformVersion::latest(),
    )
    .expect("expected the schema to read as a definition");
    let DocumentTypeDefinition::V0(definition) = &definition;
    let before_definitions = PlatformVersion::get(14).expect("expected protocol version 14");
    let of_one = validate_definition_max_depth(Some(definition), None, before_definitions)
        .expect_err("expected no generation to walk a definition");
    let of_a_contract =
        first_definition_max_depth_error(std::iter::once(definition), None, before_definitions)
            .expect_err("expected no generation to walk a definition");
    assert!(matches!(
        of_one,
        ProtocolError::UnknownVersionMismatch { .. }
    ));
    assert_eq!(of_a_contract.to_string(), of_one.to_string());
}

/// The depth, `$ref` cycle and reference walk of a definition, read off its typed fields, gives
/// what the walk of the schema it writes back to gives, with the base schema and the `$defs` the
/// contract's definitions write back to: the same depth, size and first error. The shape it reads
/// off the definition is the schema written back, value for value, and so is the shape of the
/// schema a contract of tokens alone is walked in.
#[test]
fn should_walk_a_definition_as_the_schema_it_writes_back_to() {
    on_a_large_stack(walk_every_definition_as_the_schema_it_writes_back_to);
}

fn walk_every_definition_as_the_schema_it_writes_back_to() {
    let platform_version = PlatformVersion::latest();
    let (cases, _) = written_back_cases();
    let mut differences = Vec::new();
    let mut verdicts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut walked = 0;
    let mut walked_without_document_types = 0;
    let mut read_once = 0;
    for case in &cases {
        let Some((definition, definitions)) = read_as_definitions(case) else {
            continue;
        };
        let DocumentTypeDefinition::V0(definition_v0) = &definition;
        let definitions_v0 = definitions
            .as_ref()
            .map(|SchemaDefinitions::V0(definitions)| definitions);
        let Ok(schema) = definition.to_schema(platform_version) else {
            continue;
        };
        let Ok(schema_defs) = definitions
            .as_ref()
            .map(|definitions| definitions.to_schema_defs(platform_version))
            .transpose()
        else {
            continue;
        };
        let enriched = DocumentType::enrich_with_base_schema(
            schema,
            schema_defs.map(Value::from),
            platform_version,
        )
        .expect("expected the schema written back to take the base schema");
        walked += 1;
        if let Some(difference) = written_difference(
            Some(definition_v0),
            definitions_v0,
            &enriched,
            platform_version,
        ) {
            differences.push(format!(
                "{}: the shape differs at {difference}",
                case.origin
            ));
        }
        let typed =
            validate_definition_max_depth(Some(definition_v0), definitions_v0, platform_version)
                .expect("expected the walk to run");
        let written =
            validate_max_depth(&enriched, platform_version).expect("expected the walk to run");
        *verdicts
            .entry(depth_walk_refusal(&written.errors))
            .or_default() += 1;
        if typed.data != written.data
            || format!("{:?}", typed.errors) != format!("{:?}", written.errors)
        {
            differences.push(format!(
                "{}: walked to {:?} {:?}, where the schema written back walks to {:?} {:?}",
                case.origin, typed.data, typed.errors, written.data, written.errors
            ));
        }
        // As a document type of a contract, whose definitions are read once for all its
        // document types: the error the walk gives, from the walk, and no walk where the
        // definitions read show it accepts
        let walks = definition_walks();
        let first = first_definition_max_depth_error(
            std::iter::once(definition_v0),
            definitions_v0,
            platform_version,
        )
        .expect("expected the walk to run");
        let walked_for_it = definition_walks() - walks;
        if format!("{first:?}") != format!("{:?}", typed.errors.first()) {
            differences.push(format!(
                "{}: refused as one of a contract with {first:?}, where the walk gives {:?}",
                case.origin, typed.errors
            ));
        }
        let answered_without_a_walk = definitions_v0.is_some() && typed.errors.is_empty();
        if answered_without_a_walk {
            read_once += 1;
        }
        if walked_for_it != usize::from(!answered_without_a_walk) {
            differences.push(format!(
                "{}: walked {walked_for_it} times as one of a contract, the walk giving {:?}",
                case.origin, typed.errors
            ));
        }
        // The schema a contract of tokens alone with these definitions is walked in
        if let Some(definitions) = &definitions {
            let enriched = definitions
                .schema_for_depth_check_without_document_types(platform_version)
                .expect("expected the definitions to write back");
            walked_without_document_types += 1;
            if let Some(difference) =
                written_difference(None, definitions_v0, &enriched, platform_version)
            {
                differences.push(format!(
                    "{} (tokens alone): the shape differs at {difference}",
                    case.origin
                ));
            }
            let typed = validate_definition_max_depth(None, definitions_v0, platform_version)
                .expect("expected the walk to run");
            let written =
                validate_max_depth(&enriched, platform_version).expect("expected the walk to run");
            if typed.data != written.data
                || format!("{:?}", typed.errors) != format!("{:?}", written.errors)
            {
                differences.push(format!(
                    "{} (tokens alone): walked to {:?} {:?}, where the schema written back walks \
                     to {:?} {:?}",
                    case.origin, typed.data, typed.errors, written.data, written.errors
                ));
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences over {walked} definitions:\n{}",
        differences.len(),
        differences
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(walked > 1000, "{walked} walked");
    assert!(
        walked_without_document_types > 20,
        "{walked_without_document_types} walked as a contract of tokens alone"
    );
    assert!(
        read_once > 20,
        "{read_once} accepted from the contract's definitions read once"
    );
    for verdict in [
        "accepted",
        "too deep",
        "a cycle",
        "unresolved",
        "no pointer",
    ] {
        assert!(
            verdicts.get(verdict).is_some_and(|count| *count > 0),
            "no walk {verdict}: {verdicts:?}"
        );
    }
}

/// Without the rules of registration, the walk of the properties of a definition refuses a
/// `$ref` naming a definition (`#/$defs/<name>`) as the walk of the schema the definition writes
/// back to refuses it: a name the contract has no definition of, no definitions at all, and a
/// definition reached again on the way to it. It refuses a property without a position as that
/// walk does. A `$ref` of any other form is refused by its form, before anything is resolved,
/// where the walk of the schema resolves it in the schema and refuses what it finds there.
#[test]
fn should_refuse_a_ref_as_the_schema_written_back_does_or_by_its_form() {
    let platform_version = PlatformVersion::latest();
    let written = definition_cases().written;
    let cases = depth_walk_cases(&written);
    let refusal_of = |origin: &str| -> (String, String) {
        let case = cases
            .iter()
            .find(|case| case.origin.ends_with(&format!("({origin})")))
            .unwrap_or_else(|| panic!("expected the case {origin}"));
        let (definition, definitions) =
            read_as_definitions(case).unwrap_or_else(|| panic!("{origin} reads as definitions"));
        let (built, _) = built_from_definition(case, &definition, definitions.as_ref(), false);
        let from_definition = built.expect_err("expected the definition to be refused");
        let schema = definition
            .to_schema(platform_version)
            .expect("expected the definition to write back");
        let schema_defs = definitions
            .as_ref()
            .map(|definitions| definitions.to_schema_defs(platform_version))
            .transpose()
            .expect("expected the definitions to write back");
        let from_schema = DocumentType::try_from_schema(
            case.contract_id,
            1,
            case.config.version(),
            &case.name,
            schema,
            schema_defs.as_ref(),
            &case.tokens,
            &case.config,
            false,
            &mut vec![],
            platform_version,
        )
        .map(|_| ())
        .expect_err("expected the schema written back to be refused");
        (from_definition, format!("{from_schema:?}"))
    };
    for origin in [
        "a definition the contract does not have",
        "a definition and no definitions",
        "a definition referring to itself",
        "a definition referring to itself through a member",
        "a property without a position",
    ] {
        let (from_definition, from_schema) = refusal_of(origin);
        assert_eq!(from_definition, from_schema, "{origin}");
    }
    for origin in [
        "a ref read as an array",
        "a ref reaching its definition in another spelling",
    ] {
        let (from_definition, from_schema) = refusal_of(origin);
        assert!(
            from_definition.contains("does not name a definition of the contract"),
            "{origin}: {from_definition}"
        );
        assert!(
            !from_schema.contains("does not name a definition of the contract"),
            "{origin}: {from_schema}"
        );
    }
}

/// Document types made for the stages after the core parse that read a property's schema:
/// `dependentRequired` on a private type, `generatedFrom` under an object declared with a `$ref`
/// or declaring `const` or `enum`, and the key id properties of an `encryptedFor` declared with a
/// `$ref`, each made to build and to be refused.
fn post_core_reader_cases(written: &[Case]) -> Vec<(&'static str, Case)> {
    let named = |name: &str| {
        written
            .iter()
            .find(|case| case.name == name)
            .unwrap_or_else(|| panic!("expected a written document type {name}"))
    };
    let mut cases = Vec::new();
    let private = |dependent_required: JsonValue| {
        json!({
            "type": "object",
            "private": { "entrySize": 704 },
            "documentsMutable": false,
            "canBeDeleted": false,
            "properties": {
                "accountReference": {
                    "type": "integer", "minimum": 0, "maximum": 4_294_967_295u64, "position": 0,
                },
                "encryptedPublicKey": {
                    "type": "array", "byteArray": true, "minItems": 96, "maxItems": 96,
                    "position": 1,
                },
            },
            "dependentRequired": dependent_required,
            "additionalProperties": false,
        })
    };
    for (what, dependent_required) in [
        (
            "private dependentRequired",
            json!({ "accountReference": ["encryptedPublicKey"] }),
        ),
        (
            "private dependentRequired",
            json!({ "accountReference": ["$createdAt"] }),
        ),
        (
            "private dependentRequired",
            json!({ "$ownerId": ["accountReference"] }),
        ),
    ] {
        cases.push((
            what,
            changed(
                named("profile"),
                &format!("{what} {dependent_required}"),
                |target| {
                    target["defs"] = JsonValue::Null;
                    target["schema"] = private(dependent_required);
                },
            ),
        ));
    }
    let decimals = json!({
        "type": "integer",
        "minimum": 0,
        "maximum": 255,
        "generatedFrom": { "function": "sys.tokens.decimals", "params": ["wrap.tokenId"] },
        "position": 1,
    });
    let holder = |extra: Option<(&str, JsonValue)>| {
        let mut holder = json!({
            "type": "object",
            "properties": { "tokenId": identifier_property(0), "decimals": decimals.clone() },
            "required": ["tokenId"],
            "additionalProperties": false,
        });
        if let Some((keyword, value)) = extra {
            holder[keyword] = value;
        }
        holder
    };
    for (what, wrap, defs) in [
        ("generatedFrom in place", holder(None), JsonValue::Null),
        (
            "generatedFrom under a $ref",
            json!({ "$ref": "#/$defs/holder" }),
            json!({ "holder": holder(None) }),
        ),
        (
            "generatedFrom under a const",
            holder(Some(("const", json!({ "decimals": 2 })))),
            JsonValue::Null,
        ),
        (
            "generatedFrom under an enum",
            holder(Some(("enum", json!([{ "decimals": 2 }])))),
            JsonValue::Null,
        ),
    ] {
        let mut wrap = wrap;
        wrap["position"] = json!(1);
        cases.push((
            "generatedFrom",
            changed(named("profile"), what, |target| {
                target["defs"] = defs;
                target["schema"] = json!({
                    "type": "object",
                    "properties": {
                        "label": { "type": "string", "maxLength": 8, "position": 0 },
                        "wrap": wrap,
                    },
                    "additionalProperties": false,
                });
            }),
        ));
    }
    let encrypted = named("reference");
    let key_path = encrypted.schema["properties"]
        .as_object()
        .and_then(|properties| {
            properties
                .values()
                .find_map(|property| property["encryptedFor"]["recipientKey"].as_str())
        })
        .expect("expected a property encrypted for a recipient key")
        .to_string();
    for (what, key_id) in [
        (
            "a key id through a $ref",
            json!({ "type": "integer", "minimum": 0, "maximum": 4_294_967_295u64 }),
        ),
        (
            "a key id too wide through a $ref",
            json!({ "type": "integer", "minimum": 0, "maximum": 4_294_967_296u64 }),
        ),
        (
            "a key id of no single type through a $ref",
            json!({ "type": ["integer", "null"], "minimum": 0, "maximum": 5 }),
        ),
    ] {
        cases.push((
            "encryptedFor",
            changed(encrypted, what, |target| {
                if !target["defs"].is_object() {
                    target["defs"] = json!({});
                }
                target["defs"]["keyId"] = key_id;
                let position = target["schema"]["properties"][&key_path]["position"].clone();
                target["schema"]["properties"][&key_path] =
                    json!({ "$ref": "#/$defs/keyId", "position": position });
            }),
        ));
    }
    cases
}

/// The stages after the core parse that read a property's schema read it from the definition of
/// a type built from one, and give what they give on the schema it writes back to: each case of
/// [`post_core_reader_cases`] builds from its definition as from its schema, or is refused both
/// ways, under the rules of registration and without them, and each reader both admits and
/// refuses a case.
#[test]
fn should_read_a_property_after_the_core_parse_from_the_definition_as_from_the_schema() {
    let written = definition_cases().written;
    let mut differences = Vec::new();
    let mut verdicts: BTreeMap<(&str, bool), usize> = BTreeMap::new();
    for (reader, case) in post_core_reader_cases(&written) {
        for full_validation in [true, false] {
            let Some((built, difference)) = built_both_ways(&case, full_validation) else {
                differences.push(format!("{}: does not read as a definition", case.origin));
                continue;
            };
            differences.extend(difference);
            if full_validation {
                *verdicts.entry((reader, built)).or_default() += 1;
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    for reader in ["private dependentRequired", "generatedFrom", "encryptedFor"] {
        for built in [true, false] {
            assert!(
                verdicts
                    .get(&(reader, built))
                    .is_some_and(|count| *count > 0),
                "{reader}: no case {} ({verdicts:?})",
                if built { "built" } else { "refused" }
            );
        }
    }
}

/// What a build from a definition gives that a decoy must not change: the document type it
/// compiles to, or its refusal, and the operations it records.
type DefinitionBuild = (
    Result<DocumentTypeInSerializationFormat, String>,
    Vec<ProtocolValidationOperation>,
);

/// `case` built from `definition` and the contract's `definitions`.
fn built_from_definition(
    case: &Case,
    definition: &DocumentTypeDefinition,
    definitions: Option<&SchemaDefinitions>,
    full_validation: bool,
) -> DefinitionBuild {
    let platform_version = PlatformVersion::latest();
    let mut operations = Vec::new();
    let built = DocumentType::try_from_definition(
        case.contract_id,
        1,
        case.config.version(),
        &case.name,
        definition,
        definitions,
        &case.tokens,
        &case.config,
        full_validation,
        ContestedPatterns::CompiledOnBuild,
        &mut operations,
        platform_version,
    );
    let schema_defs = case.schema_defs().flatten();
    let compiled = match built {
        Ok(document_type) => Ok(DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            ContractSchemaDefinitions::of_schema_defs(schema_defs.as_ref()),
            platform_version,
        )
        .unwrap_or_else(|error| panic!("{} does not compile: {error}", case.origin))),
        Err(error) => Err(format!("{error:?}")),
    };
    (compiled, operations)
}

/// The decoys the stages that read a definition are handed for the schema and `$defs`: another
/// document schema that registers, with other definitions, and values that are no schema at all.
fn written_back_decoys(written: &[Case]) -> Vec<written_back_decoy::Decoy> {
    let other = written
        .iter()
        .find(|case| case.name == "constrained")
        .expect("expected the written constrained document type");
    vec![
        (
            Value::from(other.schema.clone()),
            Some(BTreeMap::from([(
                "decoy".to_string(),
                Value::from(json!({ "type": "integer", "minimum": 0 })),
            )])),
        ),
        (
            Value::Text("no schema".to_string()),
            Some(BTreeMap::from([("decoy".to_string(), Value::Null)])),
        ),
        (Value::from(json!({ "$schema": 1, "properties": [] })), None),
    ]
}

/// A document type built from its definition is built alike whatever its build is handed for the
/// schema and `$defs` the definitions write back to: every stage, from the repeated-key walk and
/// the core parse with its depth walk and its walk of the properties to the last check after it,
/// is handed a decoy in place of nothing, and the build gives the same document type, or the
/// same refusal, and records the same operations.
#[test]
fn should_build_a_definition_alike_whatever_its_core_parse_is_handed_for_a_schema() {
    on_a_large_stack(build_every_definition_alike_whatever_its_core_parse_is_handed);
}

fn build_every_definition_alike_whatever_its_core_parse_is_handed() {
    let (cases, read_as_held_alone) = written_back_cases();
    let written = definition_cases().written;
    let decoys = written_back_decoys(&written);
    let mut differences = Vec::new();
    let (mut built, mut refused) = (0, 0);
    let mut depth_refusals: BTreeMap<&str, usize> = BTreeMap::new();
    let mut checked_as_a_definition = 0;
    for case in &cases {
        let Some((definition, definitions)) = read_as_definitions(case) else {
            continue;
        };
        let modes: &[bool] =
            if case.origin.contains(" (reference ") || case.origin == read_as_held_alone {
                &[false]
            } else {
                &[true, false]
            };
        for &full_validation in modes {
            let without =
                built_from_definition(case, &definition, definitions.as_ref(), full_validation);
            match &without.0 {
                Ok(_) => built += 1,
                Err(refusal) => {
                    refused += 1;
                    if full_validation {
                        let walk = if refusal.contains("DataContractMaxDepthExceedError") {
                            "too deep"
                        } else if refusal.contains("contains cycles") {
                            "a cycle"
                        } else if refusal.contains("does not resolve") {
                            "unresolved"
                        } else {
                            "another refusal"
                        };
                        *depth_refusals.entry(walk).or_default() += 1;
                        if refusal.contains("InvalidDocumentTypeDefinitionError") {
                            checked_as_a_definition += 1;
                        }
                    }
                }
            }
            for decoy in &decoys {
                let with = written_back_decoy::with_decoy(decoy.clone(), || {
                    built_from_definition(case, &definition, definitions.as_ref(), full_validation)
                });
                if with != without {
                    differences.push(format!(
                        "{} (full validation: {full_validation}): with the decoy {:?} it gives \
                         {:?}, where it gives {:?}",
                        case.origin, decoy.0, with, without
                    ));
                }
            }
        }
    }
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(built > 1000, "{built} built, {refused} refused");
    assert!(refused > 100, "{built} built, {refused} refused");
    for walk in ["too deep", "a cycle", "unresolved"] {
        assert!(
            depth_refusals.get(walk).is_some_and(|count| *count > 0),
            "no registration refused {walk}: {depth_refusals:?}"
        );
    }
    assert!(
        checked_as_a_definition > 0,
        "no registration refused by the check of a definition"
    );
}

/// Whether a reference may name the writer `$actorId` is a constant of the generation of the
/// native check, set by its entry point, whatever reference parse the version selects:
/// generation 1 refuses it, generation 3 admits it wherever it admits `$ownerId`. Both admit
/// `$ownerId`.
#[test]
fn should_admit_the_actor_as_a_constant_of_the_check_generation() {
    use crate::data_contract::document_type::DocumentType;
    let reading = |writer: &str| {
        json!({
            "type": "object",
            "properties": {
                "label": { "type": "string", "maxLength": 20, "position": 0 },
                "r": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": IDENTIFIER_MEDIA_TYPE,
                    "position": 1,
                    "refersTo": {
                        "type": "permanentDocument",
                        "documentType": "a",
                        "findBy": { "a": writer }
                    }
                }
            },
            "additionalProperties": false
        })
    };
    let root = |schema: JsonValue, platform_version: &PlatformVersion| {
        DocumentType::enrich_with_base_schema(Value::from(schema), None, platform_version)
            .expect("expected the schema to enrich")
    };
    use crate::tests::fixtures::document_permissions::without_document_permissions;
    let latest = PlatformVersion::latest();
    let previous = without_document_permissions(latest);
    for platform_version in [&previous, latest] {
        let owner = root(reading("$ownerId"), platform_version);
        let actor = root(reading("$actorId"), platform_version);
        let protocol_version = platform_version.protocol_version;
        assert!(
            super::check_document_type_schema(&owner, platform_version).is_ok(),
            "protocol version {protocol_version}: generation 1 admits the owner"
        );
        assert!(
            super::check_document_type_schema(&actor, platform_version).is_err(),
            "protocol version {protocol_version}: generation 1 refuses the actor"
        );
        assert!(
            super::check_document_type_schema_admitting_permissions(&owner, platform_version)
                .is_ok(),
            "protocol version {protocol_version}: generation 3 admits the owner"
        );
        assert!(
            super::check_document_type_schema_admitting_permissions(&actor, platform_version)
                .is_ok(),
            "protocol version {protocol_version}: generation 3 admits the actor"
        );
    }
}

/// Whether a rule of `propertyConstraints` or `deleteConstraints` may read `$actorId` is a
/// constant of the generation of the native check, as for a reference: generation 1 refuses
/// it, generation 3 admits it, and neither admits it through `$old.`, which no stored version
/// holds.
#[test]
fn should_admit_the_actor_in_a_rule_as_a_constant_of_the_check_generation() {
    use crate::data_contract::document_type::DocumentType;
    use crate::tests::fixtures::document_permissions::without_document_permissions;
    let reading = |keyword: &str, read: &str| {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "a": { "type": "string", "maxLength": 20, "position": 0 }
            },
            "additionalProperties": false
        });
        schema[keyword] = json!({ "rule": { "notEqual": [read, "$ownerId"] } });
        schema
    };
    let root = |schema: JsonValue, platform_version: &PlatformVersion| {
        DocumentType::enrich_with_base_schema(Value::from(schema), None, platform_version)
            .expect("expected the schema to enrich")
    };
    let latest = PlatformVersion::latest();
    let previous = without_document_permissions(latest);
    for platform_version in [&previous, latest] {
        let protocol_version = platform_version.protocol_version;
        for keyword in ["propertyConstraints", "deleteConstraints"] {
            let actor = root(reading(keyword, "$actorId"), platform_version);
            let stored_actor = root(reading(keyword, "$old.$actorId"), platform_version);
            assert!(
                super::check_document_type_schema(&actor, platform_version).is_err(),
                "protocol version {protocol_version}: generation 1 refuses the actor in {keyword}"
            );
            assert!(
                super::check_document_type_schema_admitting_permissions(&actor, platform_version)
                    .is_ok(),
                "protocol version {protocol_version}: generation 3 admits the actor in {keyword}"
            );
            for check in [
                super::check_document_type_schema(&stored_actor, platform_version),
                super::check_document_type_schema_admitting_permissions(
                    &stored_actor,
                    platform_version,
                ),
            ] {
                assert!(
                    check.is_err(),
                    "protocol version {protocol_version}: no generation admits $old.$actorId"
                );
            }
        }
    }
}

/// A version whose references read the actor (`apply_property_reference` 2) checks schemas
/// with the generation of the native check admitting it (3), and only such a version selects
/// that generation: every protocol version and mock pairs the two.
#[test]
fn should_pair_the_reference_parse_reading_the_actor_with_the_check_admitting_it() {
    use platform_version::version::mocks::v2_test::TEST_PLATFORM_V2;
    use platform_version::version::mocks::v3_test::TEST_PLATFORM_V3;
    use platform_version::version::mocks::v4_test::TEST_PLATFORM_V4;
    use platform_version::version::PLATFORM_VERSIONS;
    let mocks = [TEST_PLATFORM_V2, TEST_PLATFORM_V3, TEST_PLATFORM_V4];
    let mut pairing = 0;
    for platform_version in PLATFORM_VERSIONS.iter().chain(mocks.iter()) {
        let schema = &platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .schema;
        let reads_the_actor = schema.apply_property_reference == Some(2);
        assert_eq!(
            reads_the_actor,
            schema.check_document_type_schema == 3,
            "protocol version {}: reference parse {:?} beside native check {}",
            platform_version.protocol_version,
            schema.apply_property_reference,
            schema.check_document_type_schema
        );
        pairing += usize::from(reads_the_actor);
    }
    assert!(
        pairing > 0,
        "no table selects the reference parse reading the actor"
    );
}

/// The check reads whether a `type` may name an integer type off the version table, and
/// refuses a generation of that selector it does not know: it never falls back to the rules
/// of a version without the names.
#[test]
fn should_refuse_a_generation_of_integer_type_names_the_check_does_not_know() {
    let mut unknown = PlatformVersion::latest().clone();
    unknown
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .integer_type_names = Some(1);
    let root = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    let refusal = Checker::new(SchemaRules::Protocol15, &unknown)
        .and_then(|checker| checker.root(&root))
        .expect_err("expected an unknown generation to be refused");
    assert!(
        matches!(
            refusal,
            ProtocolError::UnknownVersionMismatch { received: 1, .. }
        ),
        "{refusal}"
    );
}
