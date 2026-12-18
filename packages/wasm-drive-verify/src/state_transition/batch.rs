//! The standalone verifier returns DPP JSON payloads. Preserve its lossless
//! integer encoding, including decimal strings for amounts beyond JS precision.

use dpp::state_transition::proof_result::{
    BatchItemKind, CellState, StateCell, StateKey, StateValue, VerifiedBatchFinalState,
};
use serde::Serialize;
use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(typescript_custom_section)]
const BATCH_TYPES: &str = r#"
/** A snapshot under the computed root. The caller must authenticate the root and height. */
export interface VerifiedBatchFinalState {
    type: 'VerifiedBatchFinalState';
    items: { itemIndex: number; kind: BatchItemKind; cells: StateCell[] }[];
    batchCells: StateCell[];
}
export type BatchItemKind =
    | { type: 'DocumentCreate' | 'DocumentReplace' | 'DocumentDelete' | 'DocumentTransfer'
        | 'DocumentUpdatePrice' | 'DocumentPurchase' | 'DocumentIndexOnlyDelete' | 'DocumentErase'
        | 'TokenBurn' | 'TokenMint' | 'TokenTransfer' | 'TokenFreeze' | 'TokenUnfreeze'
        | 'TokenDestroyFrozenFunds' | 'TokenClaim' | 'TokenEmergencyAction' | 'TokenConfigUpdate'
        | 'TokenDirectPurchase' | 'TokenSetPriceForDirectPurchase' | 'TokenShield' | 'TokenUnshield'
        | 'TokenShieldedTransfer' | 'TokenMintToPool' | 'TokenBurnFromPool' | 'TokenClaimToPool'
        | 'TokenDirectPurchaseToPool' }
    | { type: 'other'; tag: number | string };
export interface StateCell { key: StateKey; state: CellState }
export type StateKey =
    | { type: 'Document'; contract_id: string; document_type: string; document_id: string; contested: boolean }
    | { type: 'IndexOnly'; contract_id: string; document_type: string; path: number[][]; key: number[] }
    | { type: 'TokenBalance' | 'TokenInfo'; token_id: string; identity_id: string }
    | { type: 'TokenHistoryDocument'; token_id: string; document_type: string; document_id: string }
    | { type: 'TokenDirectPurchasePrice' | 'TokenPoolState'; token_id: string }
    | { type: 'TokenPoolNullifier'; token_id: string; nullifier: number[] }
    | { type: 'GroupActionSigner'; contract_id: string; group_position: number; action_id: string; signer_id: string; status: string }
    | { type: 'GroupActionStatus'; contract_id: string; group_position: number; action_id: string }
    | { type: 'IdentityCreditBalance'; identity_id: string }
    | { type: 'other'; path: number[][]; key: number[] }
    | { type: 'other'; tag: string; bytes: number[] };
export type CellState =
    | { type: 'present'; value: StateValue }
    | { type: 'absent' }
    | { type: 'commitment'; stored: number[]; matchesItem: boolean }
    | { type: 'other'; bytes: number[] };
export type StateValue =
    | { type: 'Credits' | 'TokenAmount'; value: number | string }
    | { type: 'Document' | 'TokenInfo' | 'TokenPricingSchedule'; value: object }
    | { type: 'GroupSignerPower'; value: { member_power: number; total_power: number | null } }
    | { type: 'GroupActionStatus'; value: string }
    | { type: 'RawBytes'; value: number[] }
    | { type: 'other'; tag: number | string; bytes: number[] };
"#;

fn variant(value: &impl Serialize) -> Result<(String, Value), serde_json::Error> {
    let tagged = serde_json::to_value(value)?;
    Ok(match tagged {
        Value::Object(fields) => fields.into_iter().next().unwrap_or_default(),
        Value::String(name) => (name, Value::Null),
        other => ("other".into(), other),
    })
}

fn cell(cell: &StateCell) -> Result<Value, serde_json::Error> {
    let (name, mut key) = variant(&cell.key)?;
    match &cell.key {
        StateKey::Other { .. } => key["type"] = "other".into(),
        StateKey::Document { .. }
        | StateKey::IndexOnly { .. }
        | StateKey::TokenBalance { .. }
        | StateKey::TokenInfo { .. }
        | StateKey::TokenHistoryDocument { .. }
        | StateKey::TokenDirectPurchasePrice { .. }
        | StateKey::TokenPoolNullifier { .. }
        | StateKey::TokenPoolState { .. }
        | StateKey::GroupActionSigner { .. }
        | StateKey::GroupActionStatus { .. }
        | StateKey::IdentityCreditBalance { .. } => key["type"] = name.into(),
        other => key = json!({"type": "other", "tag": name, "bytes": serde_json::to_vec(other)?}),
    }
    let state = match &cell.state {
        CellState::Absent => json!({"type": "absent"}),
        CellState::Commitment {
            stored,
            matches_item,
        } => json!({"type": "commitment", "stored": stored, "matchesItem": matches_item}),
        CellState::Value(value) => {
            let value = match value {
                StateValue::Other { tag, bytes } => {
                    json!({"type": "other", "tag": tag, "bytes": bytes})
                }
                StateValue::Credits(_)
                | StateValue::TokenAmount(_)
                | StateValue::Document(_)
                | StateValue::TokenInfo(_)
                | StateValue::TokenPricingSchedule(_)
                | StateValue::GroupSignerPower { .. }
                | StateValue::GroupActionStatus(_)
                | StateValue::RawBytes(_) => {
                    let (name, payload) = variant(value)?;
                    json!({"type": name, "value": payload})
                }
                other => {
                    json!({"type": "other", "tag": variant(other)?.0, "bytes": serde_json::to_vec(other)?})
                }
            };
            json!({"type": "present", "value": value})
        }
        CellState::Other(bytes) => json!({"type": "other", "bytes": bytes}),
        other => json!({"type": "other", "bytes": serde_json::to_vec(other)?}),
    };
    Ok(json!({"key": key, "state": state}))
}

pub(super) fn snapshot(state: &VerifiedBatchFinalState) -> Result<Value, serde_json::Error> {
    let mut items = Vec::with_capacity(state.items.len());
    for item in &state.items {
        let kind = match item.kind {
            BatchItemKind::Other(tag) => json!({"type": "other", "tag": tag}),
            BatchItemKind::DocumentCreate
            | BatchItemKind::DocumentReplace
            | BatchItemKind::DocumentDelete
            | BatchItemKind::DocumentTransfer
            | BatchItemKind::DocumentUpdatePrice
            | BatchItemKind::DocumentPurchase
            | BatchItemKind::DocumentIndexOnlyDelete
            | BatchItemKind::DocumentErase
            | BatchItemKind::TokenBurn
            | BatchItemKind::TokenMint
            | BatchItemKind::TokenTransfer
            | BatchItemKind::TokenFreeze
            | BatchItemKind::TokenUnfreeze
            | BatchItemKind::TokenDestroyFrozenFunds
            | BatchItemKind::TokenClaim
            | BatchItemKind::TokenEmergencyAction
            | BatchItemKind::TokenConfigUpdate
            | BatchItemKind::TokenDirectPurchase
            | BatchItemKind::TokenSetPriceForDirectPurchase
            | BatchItemKind::TokenShield
            | BatchItemKind::TokenUnshield
            | BatchItemKind::TokenShieldedTransfer
            | BatchItemKind::TokenMintToPool
            | BatchItemKind::TokenBurnFromPool
            | BatchItemKind::TokenClaimToPool
            | BatchItemKind::TokenDirectPurchaseToPool => json!({"type": item.kind}),
            other => json!({"type": "other", "tag": variant(&other)?.0}),
        };
        let cells = item.cells.iter().map(cell).collect::<Result<Vec<_>, _>>()?;
        items.push(json!({"itemIndex": item.item_index, "kind": kind, "cells": cells}));
    }
    let batch_cells = state
        .batch_cells
        .iter()
        .map(cell)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({"type": "VerifiedBatchFinalState", "items": items, "batchCells": batch_cells}))
}
