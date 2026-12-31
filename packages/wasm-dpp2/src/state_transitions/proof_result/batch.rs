//! A snapshot of the affected keys, including absence and index commitments.
//! Keep the typed cases stable across an SDK major version.

use super::helpers::{action_status_to_string, doc_to_wasm};
use crate::data_contract::{
    ContractFeeShareHoldingJs, ContractFeeShareOfferJs, fee_share_holding_to_js,
    fee_share_offer_to_js,
};
use crate::error::{WasmDppError, WasmDppResult};
use crate::platform_address::PlatformAddressWasm;
use crate::state_transitions::batch::token_pricing_schedule::TokenPricingScheduleWasm;
use crate::tokens::info::IdentityTokenInfoWasm;
use crate::{DocumentWasm, IdentifierWasm, impl_wasm_type_info};
use dpp::state_transition::proof_result::{
    BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey,
    StateTransitionProofGuarantee, StateValue, VerifiedBatchFinalState,
};
use js_sys::Uint8Array;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = ProofGuarantee)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofGuaranteeWasm {
    ExecutionProved = "ExecutionProved",
    AffectedState = "AffectedState",
}

impl From<StateTransitionProofGuarantee> for ProofGuaranteeWasm {
    fn from(value: StateTransitionProofGuarantee) -> Self {
        match value {
            StateTransitionProofGuarantee::ExecutionProved => Self::ExecutionProved,
            StateTransitionProofGuarantee::AffectedState => Self::AffectedState,
        }
    }
}

impl TryFrom<ProofGuaranteeWasm> for StateTransitionProofGuarantee {
    type Error = WasmDppError;

    fn try_from(value: ProofGuaranteeWasm) -> Result<Self, Self::Error> {
        match value {
            ProofGuaranteeWasm::ExecutionProved => Ok(Self::ExecutionProved),
            ProofGuaranteeWasm::AffectedState => Ok(Self::AffectedState),
            ProofGuaranteeWasm::__Invalid => Err(Self::Error::invalid_argument(
                "unknown state transition proof guarantee",
            )),
        }
    }
}

#[wasm_bindgen(js_name = VerifiedBatchFinalState, getter_with_clone)]
#[derive(Clone)]
pub struct VerifiedBatchFinalStateWasm {
    #[wasm_bindgen(readonly)]
    pub items: Vec<BatchItemResultWasm>,
    #[wasm_bindgen(readonly, js_name = batchEntries)]
    pub batch_entries: Vec<StateEntryWasm>,
}

impl From<VerifiedBatchFinalState> for VerifiedBatchFinalStateWasm {
    fn from(value: VerifiedBatchFinalState) -> Self {
        Self {
            items: value.items.into_iter().map(Into::into).collect(),
            batch_entries: value.batch_entries.into_iter().map(Into::into).collect(),
        }
    }
}

impl_wasm_type_info!(VerifiedBatchFinalStateWasm, VerifiedBatchFinalState);

/// The state of the keys a state transition's proof names, each as a value or as absent.
#[wasm_bindgen(js_name = VerifiedStateEntries, getter_with_clone)]
#[derive(Clone)]
pub struct VerifiedStateEntriesWasm {
    #[wasm_bindgen(readonly)]
    pub entries: Vec<StateEntryWasm>,
}

impl From<Vec<StateEntry>> for VerifiedStateEntriesWasm {
    fn from(entries: Vec<StateEntry>) -> Self {
        Self {
            entries: entries.into_iter().map(Into::into).collect(),
        }
    }
}

impl_wasm_type_info!(VerifiedStateEntriesWasm, VerifiedStateEntries);

#[wasm_bindgen(js_name = BatchItemResult, getter_with_clone)]
#[derive(Clone)]
pub struct BatchItemResultWasm {
    #[wasm_bindgen(readonly, js_name = itemIndex)]
    pub item_index: u16,
    #[wasm_bindgen(readonly)]
    pub kind: BatchItemKindWasm,
    #[wasm_bindgen(readonly)]
    pub entries: Vec<StateEntryWasm>,
}

impl From<BatchItemResult> for BatchItemResultWasm {
    fn from(value: BatchItemResult) -> Self {
        Self {
            item_index: value.item_index,
            kind: BatchItemKindWasm(value.kind),
            entries: value.entries.into_iter().map(Into::into).collect(),
        }
    }
}

#[wasm_bindgen(js_name = BatchItemKind)]
#[derive(Clone)]
pub struct BatchItemKindWasm(BatchItemKind);

#[wasm_bindgen(js_class = BatchItemKind)]
impl BatchItemKindWasm {
    #[wasm_bindgen(getter = type, unchecked_return_type = "'documentCreate' | 'documentReplace' | 'documentDelete' | 'documentTransfer' | 'documentUpdatePrice' | 'documentPurchase' | 'documentIndexOnlyDelete' | 'documentErase' | 'tokenBurn' | 'tokenMint' | 'tokenTransfer' | 'tokenFreeze' | 'tokenUnfreeze' | 'tokenDestroyFrozenFunds' | 'tokenClaim' | 'tokenEmergencyAction' | 'tokenConfigUpdate' | 'tokenDirectPurchase' | 'tokenSetPriceForDirectPurchase' | 'tokenShield' | 'tokenUnshield' | 'tokenShieldedTransfer' | 'tokenMintToPool' | 'tokenBurnFromPool' | 'tokenClaimToPool' | 'tokenDirectPurchaseToPool' | 'shareTransfer' | 'shareSetPrice' | 'sharePurchase' | 'other'")]
    pub fn kind(&self) -> String {
        match self.0 {
            BatchItemKind::DocumentCreate => "documentCreate",
            BatchItemKind::DocumentReplace => "documentReplace",
            BatchItemKind::DocumentDelete => "documentDelete",
            BatchItemKind::DocumentTransfer => "documentTransfer",
            BatchItemKind::DocumentUpdatePrice => "documentUpdatePrice",
            BatchItemKind::DocumentPurchase => "documentPurchase",
            BatchItemKind::DocumentIndexOnlyDelete => "documentIndexOnlyDelete",
            BatchItemKind::DocumentErase => "documentErase",
            BatchItemKind::TokenBurn => "tokenBurn",
            BatchItemKind::TokenMint => "tokenMint",
            BatchItemKind::TokenTransfer => "tokenTransfer",
            BatchItemKind::TokenFreeze => "tokenFreeze",
            BatchItemKind::TokenUnfreeze => "tokenUnfreeze",
            BatchItemKind::TokenDestroyFrozenFunds => "tokenDestroyFrozenFunds",
            BatchItemKind::TokenClaim => "tokenClaim",
            BatchItemKind::TokenEmergencyAction => "tokenEmergencyAction",
            BatchItemKind::TokenConfigUpdate => "tokenConfigUpdate",
            BatchItemKind::TokenDirectPurchase => "tokenDirectPurchase",
            BatchItemKind::TokenSetPriceForDirectPurchase => "tokenSetPriceForDirectPurchase",
            BatchItemKind::TokenShield => "tokenShield",
            BatchItemKind::TokenUnshield => "tokenUnshield",
            BatchItemKind::TokenShieldedTransfer => "tokenShieldedTransfer",
            BatchItemKind::TokenMintToPool => "tokenMintToPool",
            BatchItemKind::TokenBurnFromPool => "tokenBurnFromPool",
            BatchItemKind::TokenClaimToPool => "tokenClaimToPool",
            BatchItemKind::TokenDirectPurchaseToPool => "tokenDirectPurchaseToPool",
            BatchItemKind::ShareTransfer => "shareTransfer",
            BatchItemKind::ShareSetPrice => "shareSetPrice",
            BatchItemKind::SharePurchase => "sharePurchase",
            _ => "other",
        }
        .into()
    }

    #[wasm_bindgen(getter)]
    pub fn tag(&self) -> Option<u8> {
        match self.0 {
            BatchItemKind::Other(tag) => Some(tag),
            _ => None,
        }
    }
}

#[wasm_bindgen(js_name = StateEntry, getter_with_clone)]
#[derive(Clone)]
pub struct StateEntryWasm {
    #[wasm_bindgen(readonly)]
    pub key: StateKeyWasm,
    #[wasm_bindgen(readonly)]
    pub state: EntryStateWasm,
}

impl From<StateEntry> for StateEntryWasm {
    fn from(value: StateEntry) -> Self {
        Self {
            key: StateKeyWasm(Rc::new(value.key)),
            state: value.state.into(),
        }
    }
}

/// An unmodeled key is identified by its complete raw path and key.
/// DPP supplies no separate numeric discriminant for these locations.
#[wasm_bindgen(js_name = StateKey)]
#[derive(Clone)]
pub struct StateKeyWasm(Rc<StateKey>);

#[wasm_bindgen(js_class = StateKey)]
impl StateKeyWasm {
    #[wasm_bindgen(getter = type, unchecked_return_type = "'document' | 'indexOnly' | 'tokenBalance' | 'tokenInfo' | 'tokenHistoryDocument' | 'tokenDirectPurchasePrice' | 'tokenPoolNullifier' | 'tokenPoolState' | 'groupActionSigner' | 'groupActionStatus' | 'identityCreditBalance' | 'identityRevision' | 'addressBalance' | 'creditPoolNullifier' | 'feeShareHolding' | 'feeShareOffer' | 'other'")]
    pub fn kind(&self) -> String {
        match self.0.as_ref() {
            StateKey::Document { .. } => "document",
            StateKey::IndexOnly { .. } => "indexOnly",
            StateKey::TokenBalance { .. } => "tokenBalance",
            StateKey::TokenInfo { .. } => "tokenInfo",
            StateKey::TokenHistoryDocument { .. } => "tokenHistoryDocument",
            StateKey::TokenDirectPurchasePrice { .. } => "tokenDirectPurchasePrice",
            StateKey::TokenPoolNullifier { .. } => "tokenPoolNullifier",
            StateKey::TokenPoolState { .. } => "tokenPoolState",
            StateKey::GroupActionSigner { .. } => "groupActionSigner",
            StateKey::GroupActionStatus { .. } => "groupActionStatus",
            StateKey::IdentityCreditBalance { .. } => "identityCreditBalance",
            StateKey::IdentityRevision { .. } => "identityRevision",
            StateKey::AddressBalance { .. } => "addressBalance",
            StateKey::CreditPoolNullifier { .. } => "creditPoolNullifier",
            StateKey::FeeShareHolding { .. } => "feeShareHolding",
            StateKey::FeeShareOffer { .. } => "feeShareOffer",
            _ => "other",
        }
        .into()
    }

    #[wasm_bindgen(getter = contractId)]
    pub fn contract_id(&self) -> Option<IdentifierWasm> {
        match self.0.as_ref() {
            StateKey::Document { contract_id, .. }
            | StateKey::IndexOnly { contract_id, .. }
            | StateKey::GroupActionSigner { contract_id, .. }
            | StateKey::GroupActionStatus { contract_id, .. }
            | StateKey::FeeShareHolding { contract_id, .. }
            | StateKey::FeeShareOffer { contract_id, .. } => Some((*contract_id).into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = documentType)]
    pub fn document_type(&self) -> Option<String> {
        match self.0.as_ref() {
            StateKey::Document { document_type, .. }
            | StateKey::IndexOnly { document_type, .. }
            | StateKey::TokenHistoryDocument { document_type, .. } => Some(document_type.clone()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = documentId)]
    pub fn document_id(&self) -> Option<IdentifierWasm> {
        match self.0.as_ref() {
            StateKey::Document { document_id, .. }
            | StateKey::TokenHistoryDocument { document_id, .. } => Some((*document_id).into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn contested(&self) -> Option<bool> {
        match self.0.as_ref() {
            StateKey::Document { contested, .. } => Some(*contested),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn path(&self) -> Option<Vec<Uint8Array>> {
        match self.0.as_ref() {
            StateKey::IndexOnly { path, .. } | StateKey::Other { path, .. } => Some(
                path.iter()
                    .map(|p| Uint8Array::from(p.as_slice()))
                    .collect(),
            ),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn key(&self) -> Option<Vec<u8>> {
        match self.0.as_ref() {
            StateKey::IndexOnly { key, .. } | StateKey::Other { key, .. } => Some(key.clone()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = tokenId)]
    pub fn token_id(&self) -> Option<IdentifierWasm> {
        match self.0.as_ref() {
            StateKey::TokenBalance { token_id, .. }
            | StateKey::TokenInfo { token_id, .. }
            | StateKey::TokenHistoryDocument { token_id, .. }
            | StateKey::TokenDirectPurchasePrice { token_id }
            | StateKey::TokenPoolNullifier { token_id, .. }
            | StateKey::TokenPoolState { token_id } => Some((*token_id).into()),
            _ => None,
        }
    }

    /// The identity the key is of: the holder of a token balance or of a holding of fee
    /// shares, the seller of an offer of fee shares, the identity of a balance or a revision.
    #[wasm_bindgen(getter = identityId)]
    pub fn identity_id(&self) -> Option<IdentifierWasm> {
        match self.0.as_ref() {
            StateKey::TokenBalance { identity_id, .. }
            | StateKey::TokenInfo { identity_id, .. }
            | StateKey::IdentityCreditBalance { identity_id }
            | StateKey::IdentityRevision { identity_id }
            | StateKey::FeeShareHolding { identity_id, .. }
            | StateKey::FeeShareOffer { identity_id, .. } => Some((*identity_id).into()),
            _ => None,
        }
    }

    /// The platform address whose funds the key holds.
    #[wasm_bindgen(getter)]
    pub fn address(&self) -> Option<PlatformAddressWasm> {
        match self.0.as_ref() {
            StateKey::AddressBalance { address } => Some((*address).into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn nullifier(&self) -> Option<Vec<u8>> {
        match self.0.as_ref() {
            StateKey::TokenPoolNullifier { nullifier, .. }
            | StateKey::CreditPoolNullifier { nullifier } => Some(nullifier.to_vec()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = groupPosition)]
    pub fn group_position(&self) -> Option<u16> {
        match self.0.as_ref() {
            StateKey::GroupActionSigner { group_position, .. }
            | StateKey::GroupActionStatus { group_position, .. } => Some(*group_position),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = actionId)]
    pub fn action_id(&self) -> Option<IdentifierWasm> {
        match self.0.as_ref() {
            StateKey::GroupActionSigner { action_id, .. }
            | StateKey::GroupActionStatus { action_id, .. } => Some((*action_id).into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = signerId)]
    pub fn signer_id(&self) -> Option<IdentifierWasm> {
        match self.0.as_ref() {
            StateKey::GroupActionSigner { signer_id, .. } => Some((*signer_id).into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn status(&self) -> Option<String> {
        match self.0.as_ref() {
            StateKey::GroupActionSigner { status, .. } => Some(action_status_to_string(*status)),
            _ => None,
        }
    }
}

#[wasm_bindgen(js_name = EntryState, getter_with_clone)]
#[derive(Clone, Default)]
pub struct EntryStateWasm {
    kind: &'static str,
    #[wasm_bindgen(readonly)]
    pub value: Option<StateValueWasm>,
    #[wasm_bindgen(readonly)]
    pub stored: Option<Vec<u8>>,
    #[wasm_bindgen(readonly, js_name = matchesItem)]
    pub matches_item: Option<bool>,
    #[wasm_bindgen(readonly)]
    pub bytes: Option<Vec<u8>>,
}

impl EntryStateWasm {
    fn unmodeled(state: &EntryState) -> Self {
        let bytes = serde_json::to_vec(state).unwrap_or_else(|_| format!("{state:?}").into_bytes());
        Self {
            kind: "other",
            bytes: Some(bytes),
            ..Default::default()
        }
    }
}

impl From<EntryState> for EntryStateWasm {
    fn from(state: EntryState) -> Self {
        match state {
            EntryState::Value(value) => Self {
                kind: "present",
                value: Some(StateValueWasm(Rc::new(value))),
                ..Default::default()
            },
            EntryState::Absent => Self {
                kind: "absent",
                ..Default::default()
            },
            EntryState::Commitment {
                stored,
                matches_item,
            } => Self {
                kind: "commitment",
                stored: Some(stored.to_vec()),
                matches_item: Some(matches_item),
                ..Default::default()
            },
            EntryState::Other(bytes) => Self {
                kind: "other",
                bytes: Some(bytes),
                ..Default::default()
            },
            other => Self::unmodeled(&other),
        }
    }
}

#[wasm_bindgen(js_class = EntryState)]
impl EntryStateWasm {
    #[wasm_bindgen(getter = type, unchecked_return_type = "'present' | 'absent' | 'commitment' | 'other'")]
    pub fn kind(&self) -> String {
        self.kind.into()
    }
}

#[wasm_bindgen(js_name = StateValue)]
#[derive(Clone)]
pub struct StateValueWasm(Rc<StateValue>);

#[wasm_bindgen(js_class = StateValue)]
impl StateValueWasm {
    #[wasm_bindgen(getter = type, unchecked_return_type = "'document' | 'credits' | 'tokenAmount' | 'tokenInfo' | 'tokenPricingSchedule' | 'groupSignerPower' | 'groupActionStatus' | 'revision' | 'addressFunds' | 'rawBytes' | 'feeShareHolding' | 'feeShareOffer' | 'other'")]
    pub fn kind(&self) -> String {
        match self.0.as_ref() {
            StateValue::Document(_) => "document",
            StateValue::Credits(_) => "credits",
            StateValue::TokenAmount(_) => "tokenAmount",
            StateValue::TokenInfo(_) => "tokenInfo",
            StateValue::TokenPricingSchedule(_) => "tokenPricingSchedule",
            StateValue::GroupSignerPower { .. } => "groupSignerPower",
            StateValue::GroupActionStatus(_) => "groupActionStatus",
            StateValue::Revision(_) => "revision",
            StateValue::AddressFunds { .. } => "addressFunds",
            StateValue::RawBytes(_) => "rawBytes",
            StateValue::FeeShareHolding(_) => "feeShareHolding",
            StateValue::FeeShareOffer(_) => "feeShareOffer",
            _ => "other",
        }
        .into()
    }

    #[wasm_bindgen(getter)]
    pub fn tag(&self) -> Option<u8> {
        match self.0.as_ref() {
            StateValue::Other { tag, .. } => Some(*tag),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn bytes(&self) -> Option<Vec<u8>> {
        match self.0.as_ref() {
            StateValue::RawBytes(bytes) | StateValue::Other { bytes, .. } => Some(bytes.clone()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn amount(&self) -> Option<u64> {
        match self.0.as_ref() {
            StateValue::Credits(n) | StateValue::TokenAmount(n) => Some(*n),
            StateValue::AddressFunds { balance, .. } => Some(*balance),
            _ => None,
        }
    }

    /// An identity's revision.
    #[wasm_bindgen(getter)]
    pub fn revision(&self) -> Option<u64> {
        match self.0.as_ref() {
            StateValue::Revision(revision) => Some(*revision),
            _ => None,
        }
    }

    /// The nonce of a platform address's last spend.
    #[wasm_bindgen(getter)]
    pub fn nonce(&self) -> Option<u32> {
        match self.0.as_ref() {
            StateValue::AddressFunds { nonce, .. } => Some(*nonce),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn document(&self) -> Option<DocumentWasm> {
        match self.0.as_ref() {
            StateValue::Document(doc) => Some(doc_to_wasm(*doc.clone())),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = tokenInfo)]
    pub fn token_info(&self) -> Option<IdentityTokenInfoWasm> {
        match self.0.as_ref() {
            StateValue::TokenInfo(info) => Some(info.clone().into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = tokenPricingSchedule)]
    pub fn token_pricing_schedule(&self) -> Option<TokenPricingScheduleWasm> {
        match self.0.as_ref() {
            StateValue::TokenPricingSchedule(schedule) => Some(schedule.clone().into()),
            _ => None,
        }
    }

    /// A holding of a contract's fee shares: its shares, the index it is settled at and what
    /// it has unclaimed.
    #[wasm_bindgen(getter = feeShareHolding)]
    pub fn fee_share_holding(&self) -> WasmDppResult<Option<ContractFeeShareHoldingJs>> {
        match self.0.as_ref() {
            StateValue::FeeShareHolding(holding) => fee_share_holding_to_js(holding).map(Some),
            _ => Ok(None),
        }
    }

    /// An offer of a contract's fee shares for sale: how many shares and the price of each.
    #[wasm_bindgen(getter = feeShareOffer)]
    pub fn fee_share_offer(&self) -> WasmDppResult<Option<ContractFeeShareOfferJs>> {
        match self.0.as_ref() {
            StateValue::FeeShareOffer(offer) => fee_share_offer_to_js(offer).map(Some),
            _ => Ok(None),
        }
    }

    #[wasm_bindgen(getter = memberPower)]
    pub fn member_power(&self) -> Option<u32> {
        match self.0.as_ref() {
            StateValue::GroupSignerPower { member_power, .. } => Some(*member_power),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = totalPower)]
    pub fn total_power(&self) -> Option<u32> {
        match self.0.as_ref() {
            StateValue::GroupSignerPower { total_power, .. } => *total_power,
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn status(&self) -> Option<String> {
        match self.0.as_ref() {
            StateValue::GroupActionStatus(status) => Some(action_status_to_string(*status)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::data_contract::config::fee_shares::{ContractFeeShareHolding, ContractFeeShareOffer};
    use dpp::prelude::Identifier;

    #[test]
    fn should_preserve_unmodeled_entry_payloads() {
        let raw = EntryStateWasm::from(EntryState::Other(vec![0, 255, 42]));
        assert_eq!(raw.kind(), "other");
        assert_eq!(raw.bytes.as_deref(), Some(&[0, 255, 42][..]));

        // Exercise the fallback with a serializable state that carries a payload.
        let state = EntryState::Commitment {
            stored: [7; 32],
            matches_item: true,
        };
        let fallback = EntryStateWasm::unmodeled(&state);
        assert_eq!(fallback.kind(), "other");
        assert_eq!(fallback.bytes.unwrap(), serde_json::to_vec(&state).unwrap());
    }

    #[test]
    fn should_name_the_fee_share_items_keys_and_values() {
        let contract_id = Identifier::new([1; 32]);
        let identity_id = Identifier::new([2; 32]);
        for (kind, name) in [
            (BatchItemKind::ShareTransfer, "shareTransfer"),
            (BatchItemKind::ShareSetPrice, "shareSetPrice"),
            (BatchItemKind::SharePurchase, "sharePurchase"),
        ] {
            let kind = BatchItemKindWasm(kind);
            assert_eq!(kind.kind(), name);
            assert_eq!(kind.tag(), None);
        }
        for (key, name) in [
            (
                StateKey::FeeShareHolding {
                    contract_id,
                    identity_id,
                },
                "feeShareHolding",
            ),
            (
                StateKey::FeeShareOffer {
                    contract_id,
                    identity_id,
                },
                "feeShareOffer",
            ),
        ] {
            let key = StateKeyWasm(Rc::new(key));
            assert_eq!(key.kind(), name);
            // Both name the contract and the identity, and nothing of an unmodeled key.
            assert_eq!(
                key.contract_id().map(Identifier::from),
                Some(contract_id),
                "{name}"
            );
            assert_eq!(
                key.identity_id().map(Identifier::from),
                Some(identity_id),
                "{name}"
            );
            assert!(key.path().is_none() && key.key().is_none());
        }
        for (value, name) in [
            (
                StateValue::FeeShareHolding(ContractFeeShareHolding {
                    shares: 600_000,
                    settled_index: 12,
                    unclaimed: 7,
                }),
                "feeShareHolding",
            ),
            (
                StateValue::FeeShareOffer(ContractFeeShareOffer {
                    shares: 200_000,
                    price_per_share: 1_000,
                }),
                "feeShareOffer",
            ),
        ] {
            let value = StateValueWasm(Rc::new(value));
            assert_eq!(value.kind(), name);
            assert_eq!(value.tag(), None);
            assert_eq!(value.bytes(), None);
            assert_eq!(value.amount(), None);
        }
    }

    #[test]
    fn should_deliver_a_kind_the_sdk_does_not_model_as_other() {
        let item = BatchItemResultWasm::from(BatchItemResult {
            item_index: 7,
            kind: BatchItemKind::Other(233),
            entries: vec![StateEntry {
                key: StateKey::Other {
                    path: vec![vec![1]],
                    key: vec![2],
                },
                state: EntryState::Value(StateValue::Other {
                    tag: 234,
                    bytes: vec![3],
                }),
            }],
        });
        assert_eq!(item.kind.kind(), "other");
        assert_eq!(item.kind.tag(), Some(233));
        let entry = &item.entries[0];
        assert_eq!(entry.key.kind(), "other");
        assert_eq!(entry.key.key(), Some(vec![2]));
        let value = entry.state.value.as_ref().unwrap();
        assert_eq!(value.kind(), "other");
        assert_eq!(value.tag(), Some(234));
        assert_eq!(value.bytes(), Some(vec![3]));
    }
}
