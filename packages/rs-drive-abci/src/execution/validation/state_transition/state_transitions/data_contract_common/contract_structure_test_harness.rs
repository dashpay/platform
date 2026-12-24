//! Runs a data contract create or update carrying a document type that breaks a structural rule
//! of the document type parser through `check_tx` and block processing.
//!
//! From protocol version 14 such a rule is a consensus error: `check_tx` refuses the transition
//! with it, and a block charges the owner and bumps its nonce. At protocol version 13 some of
//! these rules are reported as an error of the parser's own: `check_tx` fails, and a block records
//! an internal error, which leaves the owner untouched and keeps the transition out of any block.

use crate::execution::check_tx::CheckTxLevel;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::bincode;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_configuration_convention::accessors::v0::TokenConfigurationConventionV0Getters;
use dpp::data_contract::associated_token::token_configuration_localization::v0::TokenConfigurationLocalizationV0;
use dpp::data_contract::associated_token::token_configuration_localization::TokenConfigurationLocalization;
use dpp::data_contract::associated_token::token_marketplace_rules::accessors::v0::TokenMarketplaceRulesV0Setters;
use dpp::data_contract::associated_token::token_marketplace_rules::v0::TokenTradeMode;
use dpp::data_contract::config::v1::DataContractConfigGettersV1;
use dpp::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use dpp::data_contract::document_type::DocumentType;
use dpp::data_contract::errors::DataContractError;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::{IdentityPublicKey, SecurityLevel};
use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
use dpp::platform_value::{platform_value, Value};
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;
use platform_version::version::{PlatformVersion, ProtocolVersion};
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;

/// The fragment of the parser's message for a summed property that parses as `u64`.
pub(in crate::execution) const SUMMED_U64_MESSAGE: &str =
    "must be an integer type whose values fit in i64";

/// A document type summing `amount`, which has a `minimum` and no `maximum`, so it parses as an
/// unsigned 64-bit integer, which a sum tree cannot hold. The rule is shared with protocol
/// versions 12 and 13.
pub(in crate::execution) fn summed_u64_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsSummable": "amount",
        "properties": {
            "amount": {
                "type": "integer",
                "minimum": 1,
                "position": 0,
            },
        },
        "required": ["amount"],
        "additionalProperties": false,
    })
}

/// What registration refuses a private type declaring entries larger than
/// `max_private_document_entry_size` with.
pub(in crate::execution) const PRIVATE_ENTRY_SIZE_OVER_CAP_MESSAGE: &str =
    "above the largest entry a private document type may declare";

/// The largest entry a private document type may declare at `protocol_version`.
pub(in crate::execution) fn max_private_entry_size(protocol_version: ProtocolVersion) -> u64 {
    u64::from(
        PlatformVersion::get(protocol_version)
            .expect("a known protocol version")
            .system_limits
            .max_private_document_entry_size
            .expect("private document types exist from protocol version 15"),
    )
}

/// What registration refuses a private type declaring more buckets than
/// `max_private_document_buckets` with.
pub(in crate::execution) const PRIVATE_BUCKETS_OVER_CAP_MESSAGE: &str =
    "above the most buckets a private document type may declare";

/// [`private_schema`] of 585-byte entries spread over `buckets` (protocol version 16).
pub(in crate::execution) fn private_schema_in_buckets(buckets: u64) -> Value {
    let mut schema = private_schema(585);
    if let Value::Map(entries) = &mut schema {
        for (key, value) in entries.iter_mut() {
            if key.as_text() == Some("private") {
                *value = platform_value!({ "entrySize": 585u64, "buckets": buckets });
            }
        }
    }
    schema
}

/// A private document type (protocol version 15) whose entries take `entry_size` bytes.
pub(in crate::execution) fn private_schema(entry_size: u64) -> Value {
    platform_value!({
        "type": "object",
        "private": { "entrySize": entry_size },
        "documentsMutable": false,
        "canBeDeleted": false,
        "properties": {
            "note": { "type": "string", "maxLength": 63, "position": 0 },
        },
        "additionalProperties": false,
    })
}

/// The fragment of the parser's message for a contested type summing a property whose values
/// are not bounded within ±2^27.
pub(in crate::execution) const CONTESTED_UNBOUNDED_SUM_MESSAGE: &str =
    "awarding a contest adds the winner's value to the type's sums";

/// An immutable document type with a contested unique index on `label` that sums `amount`, an
/// integer with no bounds. Protocol version 14 refuses it at registration: awarding a contest
/// writes the winner into the type's sum with no transition to refuse, so its values must be
/// small enough that the sum stays in `i64`.
pub(in crate::execution) fn contested_unbounded_sum_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": false,
        "canBeDeleted": false,
        "documentsSummable": "amount",
        "properties": {
            "label": { "type": "string", "maxLength": 20, "position": 0 },
            "amount": { "type": "integer", "position": 1 },
        },
        "required": ["label", "amount"],
        "indices": [
            {
                "name": "byLabel",
                "properties": [{ "label": "asc" }],
                "unique": true,
                "contested": {
                    "fieldMatches": [{ "field": "label", "regexPattern": "^[a-z]{3,5}$" }],
                    "resolution": 0,
                },
            },
        ],
        "additionalProperties": false,
    })
}

/// The fragment of the parser's message for a type with a `ttl` summing a property whose values
/// may be negative and are not bounded within ±2^27.
pub(in crate::execution) const EXPIRING_UNBOUNDED_SUM_MESSAGE: &str =
    "deleting an expired document takes its value out of the type's sums";

/// A document type with a `ttl` that sums `amount`, an integer with no bounds. Protocol version
/// 14 refuses it at registration: deleting an expired document takes its value out of the type's
/// sum with no transition to refuse, and the sum a negative value leaves behind may not fit an
/// `i64`.
pub(in crate::execution) fn expiring_unbounded_sum_schema() -> Value {
    expiring_summed_schema(platform_value!({ "type": "integer", "position": 0 }))
}

/// A document type with a `ttl` of a day that sums `amount`, whose schema is `amount`.
pub(in crate::execution) fn expiring_summed_schema(amount: Value) -> Value {
    platform_value!({
        "type": "object",
        "ttl": 86400,
        "documentsSummable": "amount",
        "properties": { "amount": amount },
        "required": ["$createdAt", "amount"],
        "additionalProperties": false,
    })
}

/// The fragment of the parser's message for a summed property the type lists as transient.
pub(in crate::execution) const TRANSIENT_SUMMED_MESSAGE: &str = "which it lists as transient";

/// A document type that sums `amount`, an integer between 0 and 1000 it lists as transient.
/// Protocol version 15 refuses it at registration: a transient value is never stored, and the
/// type's sums read the value of every document.
pub(in crate::execution) fn transient_summed_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsSummable": "amount",
        "properties": {
            "amount": { "type": "integer", "minimum": 0, "maximum": 1000, "position": 0 },
        },
        "required": ["amount"],
        "transient": ["amount"],
        "additionalProperties": false,
    })
}

/// A document type whose object requires a name the object does not have, so no document of
/// the type could be stored. Protocol version 15 refuses it at registration.
pub(in crate::execution) fn unmeetable_required_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "meta": {
                "type": "object",
                "position": 0,
                "properties": { "y": { "type": "boolean", "position": 0 } },
                "required": ["w"],
                "additionalProperties": false,
            },
        },
        "additionalProperties": false,
    })
}

/// The fragment of the parser's message for a `terminal` outside an indexOnly type.
pub(in crate::execution) const TERMINAL_WITHOUT_INDEX_ONLY_MESSAGE: &str =
    "which is only allowed on indexOnly document types";

/// A document type that is not indexOnly but gives an index a `terminal`, one of the indexOnly
/// rules only protocol version 14 has.
pub(in crate::execution) fn terminal_without_index_only_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "label": {
                "type": "string",
                "maxLength": 20,
                "position": 0,
            },
        },
        "required": ["label"],
        "indices": [
            {"name": "byLabel", "properties": [{"label": "asc"}], "terminal": "$ownerId"},
        ],
        "additionalProperties": false,
    })
}

/// Edits the document schemas and `$defs` of the contract a transition carries, whatever format
/// it carries them in. Format versions 0 and 1 hold schemas, edited in place. Format version 3,
/// which a transition carries from protocol version 16, holds typed definitions: they are written
/// back to schemas, edited, and read again as definitions, the translation a client does
/// (`DocumentTypeDefinition::try_from_schema`), each integer property an edit adds naming the
/// type its bounds give (`DocumentType::schema_naming_integer_types`). Panics where an edited
/// schema does not read as a definition, as no transition carries such a schema from protocol
/// version 16.
pub(in crate::execution) fn edit_carried_schemas(
    contract: &mut DataContractInSerializationFormat,
    edit: impl FnOnce(&mut BTreeMap<String, Value>, &mut Option<BTreeMap<String, Value>>),
    platform_version: &PlatformVersion,
) {
    match contract {
        DataContractInSerializationFormat::V0(v0) => {
            edit(&mut v0.document_schemas, &mut v0.schema_defs)
        }
        DataContractInSerializationFormat::V1(v1) => {
            edit(&mut v1.document_schemas, &mut v1.schema_defs)
        }
        DataContractInSerializationFormat::V2(_) => {
            panic!("a state transition never carries the stored contract format")
        }
        DataContractInSerializationFormat::V3(v3) => {
            let mut schemas = v3
                .document_definitions
                .iter()
                .map(|(name, definition)| {
                    let schema = definition
                        .to_schema(platform_version)
                        .unwrap_or_else(|error| panic!("`{name}` does not write back: {error}"));
                    (name.clone(), schema)
                })
                .collect();
            let mut schema_defs = v3.definitions.as_ref().map(|definitions| {
                definitions
                    .to_schema_defs(platform_version)
                    .unwrap_or_else(|error| panic!("the `$defs` do not write back: {error}"))
            });
            edit(&mut schemas, &mut schema_defs);
            // The edits are written once for every protocol version, and say `"type":
            // "integer"` as the ones below 16 read it. A definition names the type each
            // integer property is stored as: the type the bounds give under the contract's
            // config, as a client names those of a contract written before
            let sized_integer_types = v3.config.sized_integer_types();
            let schemas: BTreeMap<String, Value> = schemas
                .into_iter()
                .map(|(name, schema)| {
                    let named = DocumentType::schema_naming_integer_types(
                        &schema,
                        schema_defs.as_ref(),
                        sized_integer_types,
                        platform_version,
                    )
                    .unwrap_or_else(|error| {
                        panic!("the schema of `{name}` names no integer types: {error}")
                    })
                    .unwrap_or(schema);
                    (name, named)
                })
                .collect();
            let schema_defs = schema_defs.map(|schema_defs| {
                DocumentType::schema_defs_naming_integer_types(
                    &schema_defs,
                    sized_integer_types,
                    platform_version,
                )
                .unwrap_or_else(|error| panic!("the `$defs` name no integer types: {error}"))
                .unwrap_or(schema_defs)
            });
            v3.document_definitions = schemas
                .iter()
                .map(|(name, schema)| {
                    let definition =
                        DocumentTypeDefinition::try_from_schema(schema, platform_version)
                            .unwrap_or_else(|error| {
                                panic!(
                            "the schema of `{name}` does not read as a typed definition, so no \
                             transition carries it from protocol version 16: {error}"
                        )
                            });
                    (name.clone(), definition)
                })
                .collect();
            v3.definitions = schema_defs.as_ref().map(|schema_defs| {
                SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version)
                    .unwrap_or_else(|error| {
                        panic!(
                            "the `$defs` do not read as typed definitions, so no transition \
                             carries them from protocol version 16: {error}"
                        )
                    })
            });
        }
    }
}

/// Adds a document type `item` whose property `p` is a `$ref` to `d0`, and adds to the
/// contract's `$defs` each `d<i>` below `levels`, an object with two members that both `$ref`
/// `d<i+1>`, and an integer `d<levels>`: an acyclic graph the non-validating parse would expand
/// into 2^`levels` properties. Also adds `item_summed_u64`, which that parse refuses and the depth
/// check accepts, so `check_tx` refusing the graph shows the check runs before the parse. Edits
/// schemas or typed definitions alike ([`edit_carried_schemas`]).
pub(in crate::execution) fn add_ref_dag_document_type(
    contract: &mut DataContractInSerializationFormat,
    levels: usize,
    platform_version: &PlatformVersion,
) {
    edit_carried_schemas(
        contract,
        |schemas, schema_defs| {
            let defs = schema_defs.get_or_insert_with(BTreeMap::new);
            for i in 0..levels {
                let next = format!("#/$defs/d{}", i + 1);
                defs.insert(
                    format!("d{i}"),
                    platform_value!({
                        "type": "object",
                        "properties": {
                            "b": { "$ref": next.clone(), "position": 0 },
                            "c": { "$ref": next, "position": 1 },
                        },
                        "additionalProperties": false,
                    }),
                );
            }
            // A leaf that parses, so the non-validating parse would not stop at the first one.
            defs.insert(format!("d{levels}"), platform_value!({ "type": "integer" }));
            schemas.insert(
                "item".to_string(),
                platform_value!({
                    "type": "object",
                    "properties": { "p": { "$ref": "#/$defs/d0", "position": 0 } },
                    "additionalProperties": false,
                }),
            );
            // Sorts after `item`, so the block's parse meets the graph first.
            schemas.insert("item_summed_u64".to_string(), summed_u64_schema());
        },
        platform_version,
    );
}

/// The fragment of the pattern bound's message for a contract holding too many patterns.
pub(in crate::execution) const TOO_MANY_PATTERNS_MESSAGE: &str = "patterns (`pattern` and";

/// The fragment of the pattern bound's message for a pattern that compiles to too much.
pub(in crate::execution) const PATTERN_TOO_LARGE_MESSAGE: &str =
    "is not a regular expression that compiles within";

/// The fragment of the pattern bound's message for a pattern longer than a pattern may be.
pub(in crate::execution) const PATTERN_TOO_LONG_MESSAGE: &str = "bytes long";

/// The fragment of the pattern bound's message for a pattern folding more code points than a
/// pattern may.
pub(in crate::execution) const PATTERN_FOLDS_TOO_MUCH_MESSAGE: &str = "may fold more than";

/// A bracketed class of `count` `\P{Any}` under `(?i)`: each item folds every code point
/// before it is negated to nothing, so the class compiles to almost nothing however long
/// translating it takes.
pub(in crate::execution) fn folding_every_code_point(count: usize) -> String {
    format!("(?i)[{}]", r"\P{Any}".repeat(count))
}

/// A pattern any limit admits.
pub(in crate::execution) const SMALL_PATTERN: &str = "^[a-z]{1,20}$";

/// One pattern more than a contract may hold.
pub(in crate::execution) fn one_pattern_too_many() -> usize {
    usize::from(
        PlatformVersion::latest()
            .system_limits
            .max_contract_schema_patterns,
    ) + 1
}

/// A document type of `count` string properties, each with `pattern`.
pub(in crate::execution) fn patterned_schema(count: usize, pattern: &str) -> Value {
    let properties: Vec<(Value, Value)> = (0..count)
        .map(|position| {
            (
                Value::Text(format!("p{position}")),
                platform_value!({
                    "type": "string",
                    "pattern": pattern,
                    "maxLength": 63,
                    "position": position as u64,
                }),
            )
        })
        .collect();
    platform_value!({
        "type": "object",
        "properties": Value::Map(properties),
        "additionalProperties": false,
    })
}

/// A document type whose one index lists `count` contested field matches of `pattern`, then a
/// key no index has: the non-validating parse compiles every one of them before it refuses the
/// key, with an error of its own.
pub(in crate::execution) fn field_matches_before_an_unknown_index_key_schema(
    count: usize,
    pattern: &str,
) -> Value {
    let field_matches: Vec<Value> = (0..count)
        .map(|_| platform_value!({ "field": "label", "regexPattern": pattern }))
        .collect();
    platform_value!({
        "type": "object",
        "properties": {
            "label": { "type": "string", "maxLength": 63, "position": 0 },
        },
        "indices": [{
            "contested": { "fieldMatches": field_matches },
            "notAnIndexKey": 1,
        }],
        "additionalProperties": false,
    })
}

/// A document type with one `format: regex` string property.
pub(in crate::execution) fn regex_format_schema() -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "expression": {
                "type": "string",
                "format": "regex",
                "maxLength": 63,
                "position": 0,
            },
        },
        "additionalProperties": false,
    })
}

/// A property's comment survives the typed format and does not affect compatibility.
pub(in crate::execution) fn pad_contract(
    contract: &mut DataContractInSerializationFormat,
    target: usize,
    version: &PlatformVersion,
) {
    let add = |contract: &mut DataContractInSerializationFormat, length| {
        let DataContractInSerializationFormat::V3(v3) = contract else {
            panic!("typed contract")
        };
        let comment = "x".repeat(length);
        v3.document_definitions.insert(
            "extra".into(),
            DocumentTypeDefinition::try_from_schema(
                &platform_value!({
                    "type": "object",
                    "properties": {"p": {"type": "string", "position": 0, "$comment": comment}},
                    "additionalProperties": false
                }),
                version,
            )
            .unwrap(),
        );
    };
    add(contract, target);
    let overhead = bincode::encode_to_vec(&*contract, PLATFORM_BINCODE_CONFIG)
        .unwrap()
        .len()
        - target;
    add(contract, target - overhead);
    assert_eq!(
        bincode::encode_to_vec(&*contract, PLATFORM_BINCODE_CONFIG)
            .unwrap()
            .len(),
        target
    );
}

/// What `check_tx` and one block made of a transition.
pub(in crate::execution) struct Outcome {
    /// The consensus errors `check_tx` refused the transition with, or its own error.
    pub check_tx: Result<Vec<ConsensusError>, String>,
    pub block: StateTransitionExecutionResult,
    pub nonce_before: Option<u64>,
    pub nonce_after: Option<u64>,
    pub balance_before: Option<u64>,
    pub balance_after: Option<u64>,
}

/// Edits the serialized contract a create or update transition carries and signs the transition
/// again. A rule the parser enforces cannot be broken by a contract built in memory, so the edit
/// goes into the serialized contract instead.
pub(in crate::execution) async fn resign_with_contract(
    state_transition: &mut StateTransition,
    edit_contract: impl FnOnce(&mut DataContractInSerializationFormat),
    key: &IdentityPublicKey,
    signer: &SimpleSigner,
) -> Vec<u8> {
    match state_transition {
        StateTransition::DataContractCreate(create) => {
            let mut serialized_contract = create.data_contract().clone();
            edit_contract(&mut serialized_contract);
            create.set_data_contract(serialized_contract);
        }
        StateTransition::DataContractUpdate(update) => {
            let mut serialized_contract = update.data_contract().clone();
            edit_contract(&mut serialized_contract);
            update.set_data_contract(serialized_contract);
        }
        _ => panic!("expected a data contract create or update transition"),
    }
    state_transition
        .sign_external(
            key,
            signer,
            None::<fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>>,
        )
        .await
        .expect("expected to sign the transition again");
    state_transition
        .serialize_to_bytes()
        .expect("expected to serialize the transition")
}

/// Runs the transition through `check_tx`, then through one block, reading the nonce with
/// `fetch_nonce` and the owner's balance before and after the block.
pub(in crate::execution) fn check_and_process(
    platform: &TempPlatform<MockCoreRPCLike>,
    owner_id: Identifier,
    transition_bytes: Vec<u8>,
    fetch_nonce: impl Fn(&TempPlatform<MockCoreRPCLike>) -> Option<u64>,
    platform_version: &PlatformVersion,
) -> Outcome {
    check_and_process_at(
        platform,
        owner_id,
        transition_bytes,
        fetch_nonce,
        &BlockInfo::default(),
        platform_version,
    )
}

/// Run the mempool and block checks with a specific inclusion time and height.
pub(in crate::execution) fn check_and_process_at(
    platform: &TempPlatform<MockCoreRPCLike>,
    owner_id: Identifier,
    transition_bytes: Vec<u8>,
    fetch_nonce: impl Fn(&TempPlatform<MockCoreRPCLike>) -> Option<u64>,
    block_info: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Outcome {
    let platform_state = platform.state.load();
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &platform_state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let check_tx = platform
        .check_tx(
            &transition_bytes,
            CheckTxLevel::FirstTimeCheck,
            &platform_ref,
            platform_version,
        )
        .map(|result| result.errors)
        .map_err(|error| error.to_string());

    let fetch_balance = || {
        platform
            .drive
            .fetch_identity_balance(owner_id.to_buffer(), None, platform_version)
            .expect("expected to fetch the owner's balance")
    };
    let nonce_before = fetch_nonce(platform);
    let balance_before = fetch_balance();

    let transaction = platform.drive.grove.start_transaction();
    let processing_result = platform
        .platform
        .process_raw_state_transitions(
            &[transition_bytes],
            &platform_state,
            block_info,
            &transaction,
            platform_version,
            false,
            None,
        )
        .expect("block processing must return a result for the transition");
    platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit the transaction");

    Outcome {
        check_tx,
        block: processing_result
            .execution_results()
            .first()
            .expect("expected one execution result")
            .clone(),
        nonce_before,
        nonce_after: fetch_nonce(platform),
        balance_before,
        balance_after: fetch_balance(),
    }
}

/// A paid rejection: `check_tx` refuses the transition with the parser's
/// `InvalidContractStructure`, and the block charges the owner for it and bumps the nonce to
/// `bumped_nonce`, the nonce the transition was signed with.
pub(in crate::execution) fn assert_paid_contract_structure_error(
    outcome: &Outcome,
    needle: &str,
    bumped_nonce: u64,
) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(message)
        ))]) if message.contains(needle),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError { error: ConsensusError::BasicError(
            BasicError::ContractError(DataContractError::InvalidContractStructure(message))
        ), .. } if message.contains(needle),
        "block: {:?}",
        outcome.block
    );
    // The stored nonce keeps the nonces skipped below it in its high bits.
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(bumped_nonce),
        "the rejection bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the rejection is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

/// A paid rejection of a rule checked under full validation only: `check_tx`, which parses
/// the contract without it, admits the transition, and the block refuses it with the
/// parser's `InvalidContractStructure`, charging the owner and bumping the nonce to
/// `bumped_nonce`.
pub(in crate::execution) fn assert_paid_contract_structure_error_in_block(
    outcome: &Outcome,
    needle: &str,
    bumped_nonce: u64,
) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError { error: ConsensusError::BasicError(
            BasicError::ContractError(DataContractError::InvalidContractStructure(message))
        ), .. } if message.contains(needle),
        "block: {:?}",
        outcome.block
    );
    // The stored nonce keeps the nonces skipped below it in its high bits.
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(bumped_nonce),
        "the rejection bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the rejection is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

/// A paid rejection by the check of a typed definition (protocol version 16), a rule checked under
/// full validation only: `check_tx`, which parses the contract without it, admits the transition,
/// and the block refuses it with `InvalidDocumentTypeDefinitionError` at `path` of the document
/// type `item`, charging the owner and bumping its nonce to 1.
pub(in crate::execution) fn assert_paid_document_type_definition_error_in_block(
    outcome: &Outcome,
    path: &str,
) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([]),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError { error: ConsensusError::BasicError(
            BasicError::InvalidDocumentTypeDefinitionError(error)
        ), .. } if error.document_type_name() == "item" && error.path() == path,
        "block: {:?}",
        outcome.block
    );
    // The stored nonce keeps the nonces skipped below it in its high bits.
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(1),
        "the rejection bumps the nonce"
    );
    assert!(
        outcome.balance_after < outcome.balance_before,
        "the rejection is charged: {:?} -> {:?}",
        outcome.balance_before,
        outcome.balance_after
    );
}

/// A contract mempool policy keeps out and consensus still admits: `check_tx` refuses the
/// transition with the pattern bound's `InvalidContractStructure`, and a block that holds it
/// all the same executes it.
pub(in crate::execution) fn assert_kept_out_of_the_mempool_and_executed_in_block(
    outcome: &Outcome,
    needle: &str,
) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::ContractError(
            DataContractError::InvalidContractStructure(message)
        ))]) if message.contains(needle),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "block: {:?}",
        outcome.block
    );
}

/// A paid rejection of a `$defs` graph reaching one definition along two paths: `check_tx`
/// refuses it with the schema depth check's cycle error before its non-validating parse would
/// expand the graph, and the block charges the owner for the same error and bumps the nonce to
/// `bumped_nonce`.
pub(in crate::execution) fn assert_paid_ref_cycle_error(outcome: &Outcome, bumped_nonce: u64) {
    let is_cycle_error = |error: &ConsensusError| {
        matches!(
            error,
            ConsensusError::BasicError(BasicError::InvalidJsonSchemaRefError(e))
                if e.to_string().contains("contains cycles")
        )
    };
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([error]) if is_cycle_error(error),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::PaidConsensusError { error, .. } if is_cycle_error(error),
        "block: {:?}",
        outcome.block
    );
    assert_eq!(
        outcome
            .nonce_after
            .map(|nonce| nonce & IDENTITY_NONCE_VALUE_FILTER),
        Some(bumped_nonce),
        "the rejection bumps the nonce"
    );
    let balance_before = outcome
        .balance_before
        .expect("the owner has a balance before the rejection");
    let balance_after = outcome
        .balance_after
        .expect("the owner keeps a balance after the rejection");
    assert!(
        balance_after < balance_before,
        "the rejection is charged: {balance_before} -> {balance_after}"
    );
}

/// An unpaid refusal: `check_tx` fails with the parser's own error, and the block records an
/// internal error and leaves the owner untouched.
pub(in crate::execution) fn assert_unpaid_internal_error(outcome: &Outcome, needle: &str) {
    assert_matches!(
        &outcome.check_tx,
        Err(message) if message.contains(needle),
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::InternalError(message) if message.contains(needle),
        "block: {:?}",
        outcome.block
    );
    assert_eq!(outcome.nonce_after, outcome.nonce_before);
    assert_eq!(outcome.balance_after, outcome.balance_before);
}

/// Gives the contract a token at position 0, in configuration format version 0: the most
/// restrictive configuration with an English name and `trade_mode`, the one part of it the frozen
/// contract basic structure generations of protocol versions 9 to 13 never read.
pub(in crate::execution) fn add_token_with_trade_mode(
    contract: &mut DataContractInSerializationFormat,
    trade_mode: TokenTradeMode,
) {
    let DataContractInSerializationFormat::V1(contract) = contract else {
        panic!("expected a contract serialization format that carries tokens");
    };
    let mut configuration = TokenConfigurationV0::default_most_restrictive();
    configuration.marketplace_rules.set_trade_mode(trade_mode);
    let mut configuration = TokenConfiguration::V0(configuration);
    configuration.conventions_mut().localizations_mut().insert(
        "en".to_string(),
        TokenConfigurationLocalization::V0(TokenConfigurationLocalizationV0 {
            should_capitalize: true,
            singular_form: "test".to_string(),
            plural_form: "tests".to_string(),
        }),
    );
    contract.tokens.insert(0, configuration);
}

/// An unpaid refusal as not active: `check_tx` and the block refuse the transition with
/// `StateTransitionNotActiveError` under `state_transition_type`, and the owner's nonce and
/// balance stay as they were.
pub(in crate::execution) fn assert_refused_unpaid_as_not_active(
    outcome: &Outcome,
    state_transition_type: &str,
) {
    assert_matches!(
        outcome.check_tx.as_deref(),
        Ok([ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))])
            if error.state_transition_type() == state_transition_type,
        "check_tx: {:?}",
        outcome.check_tx
    );
    assert_matches!(
        &outcome.block,
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::StateTransitionNotActiveError(error)
        )) if error.state_transition_type() == state_transition_type,
        "block: {:?}",
        outcome.block
    );
    assert_eq!(outcome.nonce_after, outcome.nonce_before);
    assert_eq!(outcome.balance_after, outcome.balance_before);
}

/// A unique index on the given sequence of string properties.
pub(in crate::execution) fn indexed_pair_schema(properties: Value) -> Value {
    platform_value!({
        "type": "object",
        "properties": {
            "a": {"type": "string", "maxLength": 20, "position": 0},
            "b": {"type": "string", "maxLength": 20, "position": 1},
            "label": {"type": "string", "maxLength": 20, "position": 2}
        },
        "required": ["a", "b"],
        "indices": [{"name": "pair", "properties": properties, "unique": true}],
        "additionalProperties": false
    })
}
