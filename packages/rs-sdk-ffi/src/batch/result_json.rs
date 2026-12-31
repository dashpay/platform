//! A batch's verified outcome as the JSON a host decodes.
//!
//! Every enum value is an object with a `type` (snake case) and a `tag`, a number fixed for
//! that type: tags are only ever added, never reused or renumbered. A type the host's SDK
//! does not model is still delivered with its tag and its data, for the host to keep as
//! `other`. A value this build of the FFI has no type for arrives as `other` with its
//! debug form. Identifiers are base58 strings and byte strings hex; numbers are JSON
//! numbers.
//!
//! The outcome has two parts that are never folded into one: the final state the merged
//! proof shows at `metadata.height` (`items`, `batch_entries`, `guarantee`, `owner_balance`),
//! and the execution, proved by `receipt` when the node sent one. Beside them,
//! `state_before_block` says what the batch's keys held at the block before, when the node
//! proved it.
//!
//! The pieces that are not batch-specific (keys, values, metadata, receipt, guarantee and the
//! state before the block) are also the evidence every typed write returns
//! ([`crate::wait_result`]).

use super::intent_json::{signed_batch_to_json, SignedBatch};
use crate::document::document_to_json;
use crate::FFIError;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::dpp::document::Document;
use dash_sdk::dpp::group::group_action_status::GroupActionStatus;
use dash_sdk::dpp::identity::PartialIdentity;
use dash_sdk::dpp::platform_value::string_encoding::Encoding;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofResult;
use dash_sdk::dpp::tokens::info::v0::IdentityTokenInfoV0Accessors;
use dash_sdk::dpp::tokens::token_pricing_schedule::TokenPricingSchedule;
use dash_sdk::platform::transition::batch::{
    BatchItemKind, BatchItemResult, EntryState, ProofGuarantee, StateEntry, StateKey, StateValue,
    VerifiedBatchFinalState, VerifiedTransactionReceipt,
};
use dash_sdk::platform::transition::broadcast::{
    RefusalStateAroundBlock, StateBeforeBlock, StateBeforeBlockVerification,
    StateTransitionWaitResult,
};
use dash_sdk::Error;
use serde_json::{json, Map, Value};

fn id(identifier: &Identifier) -> Value {
    Value::String(identifier.to_string(Encoding::Base58))
}

fn path(path: &[Vec<u8>]) -> Value {
    Value::Array(
        path.iter()
            .map(|segment| hex::encode(segment).into())
            .collect(),
    )
}

/// An enum value: its `type`, its `tag` and its fields.
fn tagged(name: &str, tag: u16, fields: Value) -> Value {
    let mut object = Map::new();
    object.insert("type".into(), name.into());
    object.insert("tag".into(), tag.into());
    if let Value::Object(fields) = fields {
        object.extend(fields);
    }
    Value::Object(object)
}

/// The `type` and `tag` of a batch item's kind.
pub fn batch_item_kind_to_json(kind: &BatchItemKind) -> Value {
    let (name, tag) = match kind {
        BatchItemKind::DocumentCreate => ("document_create", 0),
        BatchItemKind::DocumentReplace => ("document_replace", 1),
        BatchItemKind::DocumentDelete => ("document_delete", 2),
        BatchItemKind::DocumentTransfer => ("document_transfer", 3),
        BatchItemKind::DocumentUpdatePrice => ("document_update_price", 4),
        BatchItemKind::DocumentPurchase => ("document_purchase", 5),
        BatchItemKind::DocumentIndexOnlyDelete => ("document_index_only_delete", 6),
        BatchItemKind::DocumentErase => ("document_erase", 7),
        BatchItemKind::TokenBurn => ("token_burn", 8),
        BatchItemKind::TokenMint => ("token_mint", 9),
        BatchItemKind::TokenTransfer => ("token_transfer", 10),
        BatchItemKind::TokenFreeze => ("token_freeze", 11),
        BatchItemKind::TokenUnfreeze => ("token_unfreeze", 12),
        BatchItemKind::TokenDestroyFrozenFunds => ("token_destroy_frozen_funds", 13),
        BatchItemKind::TokenClaim => ("token_claim", 14),
        BatchItemKind::TokenEmergencyAction => ("token_emergency_action", 15),
        BatchItemKind::TokenConfigUpdate => ("token_config_update", 16),
        BatchItemKind::TokenDirectPurchase => ("token_direct_purchase", 17),
        BatchItemKind::TokenSetPriceForDirectPurchase => {
            ("token_set_price_for_direct_purchase", 18)
        }
        BatchItemKind::TokenShield => ("token_shield", 19),
        BatchItemKind::TokenUnshield => ("token_unshield", 20),
        BatchItemKind::TokenShieldedTransfer => ("token_shielded_transfer", 21),
        BatchItemKind::TokenMintToPool => ("token_mint_to_pool", 22),
        BatchItemKind::TokenBurnFromPool => ("token_burn_from_pool", 23),
        BatchItemKind::TokenClaimToPool => ("token_claim_to_pool", 24),
        BatchItemKind::TokenDirectPurchaseToPool => ("token_direct_purchase_to_pool", 25),
        BatchItemKind::Other(wire_tag) => {
            return tagged(OTHER, OTHER_ITEM_KIND_TAG, json!({ "wire_tag": wire_tag }));
        }
        other => return unknown(OTHER_ITEM_KIND_TAG, other),
    };
    tagged(name, tag, json!({}))
}

const OTHER: &str = "other";
/// The tag of `other` for each enum. It stays fixed when typed tags are added.
pub const OTHER_ITEM_KIND_TAG: u16 = 255;
pub const OTHER_STATE_KEY_TAG: u16 = 255;
pub const OTHER_ENTRY_STATE_TAG: u16 = 255;
pub const OTHER_STATE_VALUE_TAG: u16 = 255;
pub const OTHER_STATE_BEFORE_BLOCK_TAG: u16 = 255;

/// A value of a type this build has no mapping for: `other`, with its debug form.
fn unknown(tag: u16, value: &impl std::fmt::Debug) -> Value {
    tagged(OTHER, tag, json!({ "debug": format!("{value:?}") }))
}

fn group_action_status(status: &GroupActionStatus) -> Value {
    match status {
        GroupActionStatus::ActionActive => tagged("active", 0, json!({})),
        GroupActionStatus::ActionClosed => tagged("closed", 1, json!({})),
    }
}

/// What an entry's key is, in domain terms.
pub fn state_key_to_json(key: &StateKey) -> Value {
    match key {
        StateKey::Document {
            contract_id,
            document_type,
            document_id,
            contested,
        } => tagged(
            "document",
            0,
            json!({
                "contract_id": id(contract_id),
                "document_type": document_type,
                "document_id": id(document_id),
                "contested": contested,
            }),
        ),
        StateKey::IndexOnly {
            contract_id,
            document_type,
            path: index_path,
            key,
        } => tagged(
            "index_only",
            1,
            json!({
                "contract_id": id(contract_id),
                "document_type": document_type,
                "path": path(index_path),
                "key": hex::encode(key),
            }),
        ),
        StateKey::TokenBalance {
            token_id,
            identity_id,
        } => tagged(
            "token_balance",
            2,
            json!({ "token_id": id(token_id), "identity_id": id(identity_id) }),
        ),
        StateKey::TokenInfo {
            token_id,
            identity_id,
        } => tagged(
            "token_info",
            3,
            json!({ "token_id": id(token_id), "identity_id": id(identity_id) }),
        ),
        StateKey::TokenHistoryDocument {
            token_id,
            document_type,
            document_id,
        } => tagged(
            "token_history_document",
            4,
            json!({
                "token_id": id(token_id),
                "document_type": document_type,
                "document_id": id(document_id),
            }),
        ),
        StateKey::TokenDirectPurchasePrice { token_id } => tagged(
            "token_direct_purchase_price",
            5,
            json!({ "token_id": id(token_id) }),
        ),
        StateKey::TokenPoolNullifier {
            token_id,
            nullifier,
        } => tagged(
            "token_pool_nullifier",
            6,
            json!({ "token_id": id(token_id), "nullifier": hex::encode(nullifier) }),
        ),
        StateKey::TokenPoolState { token_id } => {
            tagged("token_pool_state", 7, json!({ "token_id": id(token_id) }))
        }
        StateKey::GroupActionSigner {
            contract_id,
            group_position,
            action_id,
            status,
            signer_id,
        } => tagged(
            "group_action_signer",
            8,
            json!({
                "contract_id": id(contract_id),
                "group_position": group_position,
                "action_id": id(action_id),
                "status": group_action_status(status),
                "signer_id": id(signer_id),
            }),
        ),
        StateKey::GroupActionStatus {
            contract_id,
            group_position,
            action_id,
        } => tagged(
            "group_action_status",
            9,
            json!({
                "contract_id": id(contract_id),
                "group_position": group_position,
                "action_id": id(action_id),
            }),
        ),
        StateKey::IdentityCreditBalance { identity_id } => tagged(
            "identity_credit_balance",
            10,
            json!({ "identity_id": id(identity_id) }),
        ),
        StateKey::IdentityRevision { identity_id } => tagged(
            "identity_revision",
            11,
            json!({ "identity_id": id(identity_id) }),
        ),
        // The address in its storage form, as `PlatformAddress::to_bytes` writes it: the type
        // byte, then the hash. Every address input of this FFI takes the same form.
        StateKey::AddressBalance { address } => tagged(
            "address_balance",
            12,
            json!({ "address": hex::encode(address.to_bytes()) }),
        ),
        StateKey::CreditPoolNullifier { nullifier } => tagged(
            "credit_pool_nullifier",
            13,
            json!({ "nullifier": hex::encode(nullifier) }),
        ),
        StateKey::Other {
            path: raw_path,
            key,
        } => tagged(
            OTHER,
            OTHER_STATE_KEY_TAG,
            json!({ "path": path(raw_path), "key": hex::encode(key) }),
        ),
        other => unknown(OTHER_STATE_KEY_TAG, other),
    }
}

/// A document in the canonical query-side JSON every other document read returns
/// ([`document_to_json`]: identifiers, properties typed as identifiers included, base58).
fn document(document: &Document) -> Value {
    match document_to_json(document) {
        Ok(value) => value,
        Err(_) => unknown(OTHER_STATE_VALUE_TAG, document),
    }
}

fn pricing(schedule: &TokenPricingSchedule) -> Value {
    match schedule {
        TokenPricingSchedule::SinglePrice(price) => {
            tagged("single_price", 0, json!({ "price": price }))
        }
        TokenPricingSchedule::SetPrices(prices) => tagged(
            "set_prices",
            1,
            json!({
                "prices": prices
                    .iter()
                    .map(|(amount, price)| json!({ "amount": amount, "price": price }))
                    .collect::<Vec<_>>(),
            }),
        ),
    }
}

/// A value read from the proof.
pub fn state_value_to_json(value: &StateValue) -> Value {
    match value {
        StateValue::Document(stored) => {
            tagged("document", 0, json!({ "document": document(stored) }))
        }
        StateValue::Credits(credits) => tagged("credits", 1, json!({ "credits": credits })),
        StateValue::TokenAmount(amount) => tagged("token_amount", 2, json!({ "amount": amount })),
        StateValue::TokenInfo(info) => tagged("token_info", 3, json!({ "frozen": info.frozen() })),
        StateValue::TokenPricingSchedule(schedule) => tagged(
            "token_pricing_schedule",
            4,
            json!({ "pricing": pricing(schedule) }),
        ),
        StateValue::GroupSignerPower {
            member_power,
            total_power,
        } => tagged(
            "group_signer_power",
            5,
            json!({ "member_power": member_power, "total_power": total_power }),
        ),
        StateValue::GroupActionStatus(status) => tagged(
            "group_action_status",
            6,
            json!({ "status": group_action_status(status) }),
        ),
        StateValue::RawBytes(bytes) => {
            tagged("raw_bytes", 7, json!({ "bytes": hex::encode(bytes) }))
        }
        StateValue::Revision(revision) => tagged("revision", 8, json!({ "revision": revision })),
        StateValue::AddressFunds { nonce, balance } => tagged(
            "address_funds",
            9,
            json!({ "nonce": nonce, "balance": balance }),
        ),
        StateValue::Other { tag, bytes } => tagged(
            OTHER,
            OTHER_STATE_VALUE_TAG,
            json!({ "wire_tag": tag, "bytes": hex::encode(bytes) }),
        ),
        other => unknown(OTHER_STATE_VALUE_TAG, other),
    }
}

/// What the proof shows at an entry's key.
pub fn entry_state_to_json(state: &EntryState) -> Value {
    match state {
        EntryState::Value(value) => {
            tagged("value", 0, json!({ "value": state_value_to_json(value) }))
        }
        EntryState::Absent => tagged("absent", 1, json!({})),
        EntryState::Commitment {
            stored,
            matches_item,
        } => tagged(
            "commitment",
            2,
            json!({ "stored": hex::encode(stored), "matches_item": matches_item }),
        ),
        EntryState::Other(bytes) => tagged(
            OTHER,
            OTHER_ENTRY_STATE_TAG,
            json!({ "bytes": hex::encode(bytes) }),
        ),
        other => unknown(OTHER_ENTRY_STATE_TAG, other),
    }
}

/// One key the merged proof names, and what it holds.
pub fn state_entry_to_json(entry: &StateEntry) -> Value {
    json!({
        "key": state_key_to_json(&entry.key),
        "state": entry_state_to_json(&entry.state),
    })
}

fn item_to_json(item: &BatchItemResult) -> Value {
    json!({
        "item_index": item.item_index,
        "kind": batch_item_kind_to_json(&item.kind),
        "entries": item.entries.iter().map(state_entry_to_json).collect::<Vec<_>>(),
    })
}

/// The receipt that proves a block holds the transaction, with its result code and gas.
pub fn receipt_to_json(receipt: &Option<VerifiedTransactionReceipt>) -> Value {
    match receipt {
        Some(receipt) => json!({
            "block_height": receipt.block_height,
            "code": receipt.code,
            "gas_used": receipt.gas_used,
        }),
        None => Value::Null,
    }
}

/// The response metadata of a proof. The quorum signature binds its height, time, protocol
/// version, Core chain locked height and chain id; `epoch` is what the node reports, not
/// signed.
pub fn metadata_to_json(metadata: &ResponseMetadata) -> Value {
    json!({
        "height": metadata.height,
        "core_chain_locked_height": metadata.core_chain_locked_height,
        "epoch": metadata.epoch,
        "time_ms": metadata.time_ms,
        "protocol_version": metadata.protocol_version,
        "chain_id": metadata.chain_id,
    })
}

/// What a state proof establishes: `execution_proved` (tag 0) or `affected_state` (tag 1).
pub fn proof_guarantee_to_json(guarantee: ProofGuarantee) -> Value {
    match guarantee {
        ProofGuarantee::ExecutionProved => tagged("execution_proved", 0, json!({})),
        ProofGuarantee::AffectedState => tagged("affected_state", 1, json!({})),
    }
}

pub(super) fn merged_batch_state(
    wait: &StateTransitionWaitResult,
) -> Result<&VerifiedBatchFinalState, Error> {
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = wait.outcome.result() else {
        return Err(Error::InvalidProvedResponse(
            "expected merged batch state".into(),
        ));
    };
    Ok(state)
}

fn items_to_json(state: &VerifiedBatchFinalState) -> Value {
    state.items.iter().map(item_to_json).collect()
}

fn batch_entries_to_json(state: &VerifiedBatchFinalState) -> Value {
    state
        .batch_entries
        .iter()
        .map(state_entry_to_json)
        .collect()
}

/// An identity's balance and revision at the block before, as the state before a credit
/// transfer, a top-up or a credit withdrawal holds them. `None` when the identity had no
/// balance yet, or the kind does not read its revision. The reader of these kinds loads no
/// keys, so an identity carrying keys is a shape this build has no mapping for.
fn partial_identity_to_json(identity: &PartialIdentity) -> Option<Value> {
    if !identity.loaded_public_keys.is_empty() || !identity.not_found_public_keys.is_empty() {
        return None;
    }
    Some(json!({
        "identity_id": id(&identity.id),
        "balance": identity.balance,
        "revision": identity.revision,
    }))
}

/// What the answer says of the state the transition's keys held at the block before the one
/// `metadata` names. Every verified shape carries the `owner_balance` and the `metadata` of
/// that block, the one right before the outcome's:
/// - `not_in_response` (tag 0): the node did not prove it (the wait reached it after the
///   block was finalized, it was at its limits, the caller did not ask, or the protocol
///   version is before 16). An ordinary result.
/// - `not_readable` (tag 1): the answer carried a proof this build has no reader for. An
///   ordinary result; nothing of that proof was verified.
/// - `verified` (tag 2): a batch of document and token items, in the shape of the batch
///   outcome's final state: `items` (one result per item in wire order) and `batch_entries`.
/// - `verified_balance_transfer` (tag 3): a credit transfer between identities: `sender` and
///   `recipient`, each `{identity_id, balance, revision}`.
/// - `verified_identity` (tag 4): a top-up or a credit withdrawal of an identity: `identity`,
///   `{identity_id, balance, revision}`.
/// - `verified_entries` (tag 5): every other kind read, one entry per key the proof names:
///   `entries`, each `{key, state}` as in a batch.
///
/// Each verified shape is verified against its own block's quorum signature. A verified
/// state of a shape this build has no mapping for arrives as `other`
/// ([`OTHER_STATE_BEFORE_BLOCK_TAG`]) with its debug form.
pub fn state_before_block_to_json(before: &StateBeforeBlockVerification) -> Value {
    match before {
        StateBeforeBlockVerification::NotInResponse => tagged("not_in_response", 0, json!({})),
        StateBeforeBlockVerification::NotReadable => tagged("not_readable", 1, json!({})),
        StateBeforeBlockVerification::Verified(before) => verified_state_to_json(before),
    }
}

/// The state of a refused transition's keys around the block that refused it, as the object
/// `{"before": ..., "after": ...}`: `before` at the block before the refusal's block, `after`
/// at that block, each in one of the verified shapes of [`state_before_block_to_json`] (tag 2
/// to 5, or `other`) with the `owner_balance` and `metadata` of its own block. The pair shows
/// what the block changed in those keys, other transitions of the block included; the fee of
/// the refusal alone is its receipt's `gas_used`.
pub fn refusal_state_around_block_to_json(state: &RefusalStateAroundBlock) -> Value {
    json!({
        "before": verified_state_to_json(&state.before),
        "after": verified_state_to_json(&state.after),
    })
}

/// A verified state of a transition's keys at one block, in the verified shapes
/// [`state_before_block_to_json`] lists.
fn verified_state_to_json(before: &StateBeforeBlock) -> Value {
    let shape = match &before.state {
        StateTransitionProofResult::VerifiedBatchFinalState(state) => Some((
            "verified",
            2,
            json!({
                "items": items_to_json(state),
                "batch_entries": batch_entries_to_json(state),
            }),
        )),
        StateTransitionProofResult::VerifiedBalanceTransfer(sender, recipient) => {
            partial_identity_to_json(sender)
                .zip(partial_identity_to_json(recipient))
                .map(|(sender, recipient)| {
                    (
                        "verified_balance_transfer",
                        3,
                        json!({ "sender": sender, "recipient": recipient }),
                    )
                })
        }
        StateTransitionProofResult::VerifiedPartialIdentity(identity) => {
            partial_identity_to_json(identity)
                .map(|identity| ("verified_identity", 4, json!({ "identity": identity })))
        }
        StateTransitionProofResult::VerifiedStateEntries(entries) => Some((
            "verified_entries",
            5,
            json!({
                "entries": entries.iter().map(state_entry_to_json).collect::<Vec<_>>(),
            }),
        )),
        _ => None,
    };
    let Some((name, tag, Value::Object(mut fields))) = shape else {
        return unknown(OTHER_STATE_BEFORE_BLOCK_TAG, &before.state);
    };
    fields.insert("owner_balance".into(), json!(before.owner_balance));
    fields.insert("metadata".into(), metadata_to_json(&before.metadata));
    tagged(name, tag, Value::Object(fields))
}

/// The whole outcome of a batch, in its two parts, with the state before its block.
pub fn batch_result_to_json(wait: &StateTransitionWaitResult) -> Result<Value, FFIError> {
    let state = merged_batch_state(wait)?;
    Ok(json!({
        "items": items_to_json(state),
        "batch_entries": batch_entries_to_json(state),
        "guarantee": proof_guarantee_to_json(wait.outcome.guarantee()),
        "owner_balance": wait.outcome.owner_balance(),
        "metadata": metadata_to_json(&wait.metadata),
        "receipt": receipt_to_json(&wait.receipt),
        "state_before_block": state_before_block_to_json(&wait.state_before_block),
    }))
}

/// Keep the SDK outcome flat for existing clients, with the signed attempts alongside it.
pub(super) fn signed_batch_result_to_json(
    wait: &StateTransitionWaitResult,
    intent: &SignedBatch,
) -> Result<Value, FFIError> {
    let mut result = batch_result_to_json(wait)?;
    result["intent"] = signed_batch_to_json(intent);
    Ok(result)
}
