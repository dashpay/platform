//! A verified state transition wait and the errors a batch intent can report.

use crate::{ResponseMetadataWasm, WasmSdkError};
use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofResult;
use dash_sdk::platform::transition::batch::{BatchError, VerifiedTransactionReceipt};
use dash_sdk::platform::transition::broadcast::{
    RefusalStateAroundBlock, StateBeforeBlock, StateBeforeBlockVerification,
    StateTransitionWaitResult, TypedWaitResult,
};
use std::sync::Arc;
use wasm_bindgen::prelude::*;
use wasm_dpp2::consensus_error::{BatchErrorCodeWasm, ConsensusErrorWasm};
use wasm_dpp2::state_transitions::proof_result::{
    convert_proof_result, ProofGuaranteeWasm, StateTransitionProofResultTypeJs,
};

#[wasm_bindgen(js_name = VerifiedTransactionReceipt)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerifiedTransactionReceiptWasm {
    #[wasm_bindgen(readonly, js_name = blockHeight)]
    pub block_height: u64,
    #[wasm_bindgen(readonly)]
    pub code: u32,
    #[wasm_bindgen(readonly, js_name = gasUsed)]
    pub gas_used: i64,
}

impl From<VerifiedTransactionReceipt> for VerifiedTransactionReceiptWasm {
    fn from(value: VerifiedTransactionReceipt) -> Self {
        Self {
            block_height: value.block_height,
            code: value.code,
            gas_used: value.gas_used,
        }
    }
}

/// Verified state at metadata.height and optional inclusion at receipt.blockHeight.
#[wasm_bindgen(js_name = StateTransitionWaitResult, getter_with_clone)]
pub struct StateTransitionWaitResultWasm {
    #[wasm_bindgen(readonly)]
    pub result: StateTransitionProofResultTypeJs,
    #[wasm_bindgen(readonly)]
    pub guarantee: ProofGuaranteeWasm,
    #[wasm_bindgen(readonly, js_name = ownerBalance)]
    pub owner_balance: Option<u64>,
    #[wasm_bindgen(readonly)]
    pub metadata: ResponseMetadataWasm,
    #[wasm_bindgen(readonly)]
    pub receipt: Option<VerifiedTransactionReceiptWasm>,
    /// Includes execution proved by a receipt even when the state proof is a snapshot.
    #[wasm_bindgen(readonly, js_name = executionProved)]
    pub execution_proved: bool,
    /// The state of the transition's keys at the block before the one that executed it, when
    /// the node proved it. Often absent: a node proves it only when the wait reached it before
    /// that block was finalized, and sends it only beside the transition's receipt in that
    /// block, so `receipt` is set whenever this is not `notInResponse`. One that was carried
    /// and did not verify fails the wait.
    #[wasm_bindgen(readonly, js_name = stateBeforeBlock)]
    pub state_before_block: StateBeforeBlockVerificationWasm,
}

impl TryFrom<StateTransitionWaitResult> for StateTransitionWaitResultWasm {
    type Error = WasmSdkError;

    fn try_from(wait: StateTransitionWaitResult) -> Result<Self, Self::Error> {
        let execution_proved = wait.is_execution_proved();
        let (guarantee, result, owner_balance) = wait.outcome.into_parts();
        Ok(Self {
            result: convert_proof_result(result)?,
            guarantee: guarantee.into(),
            owner_balance,
            metadata: wait.metadata.into(),
            receipt: wait.receipt.map(Into::into),
            execution_proved,
            state_before_block: wait.state_before_block.try_into()?,
        })
    }
}

impl StateTransitionWaitResultWasm {
    /// What the wait of a typed write established, as the wait of the transition itself
    /// gives it: the guarantee, the owner's balance, the metadata, the receipt and the state
    /// before the block are the wait's own, and `result` is the write's value as the proof
    /// result `proof_result` says it is.
    pub(crate) fn from_typed<T>(
        waited: TypedWaitResult<T>,
        proof_result: impl FnOnce(T) -> StateTransitionProofResult,
    ) -> Result<Self, WasmSdkError> {
        let execution_proved = waited.is_execution_proved();
        Ok(Self {
            result: convert_proof_result(proof_result(waited.value))?,
            guarantee: waited.guarantee.into(),
            owner_balance: waited.owner_balance,
            metadata: waited.metadata.into(),
            receipt: waited.receipt.map(Into::into),
            execution_proved,
            state_before_block: waited.state_before_block.try_into()?,
        })
    }
}

/// The verified state of a transition's keys at the block before the one that executed it.
#[wasm_bindgen(js_name = StateBeforeBlock, getter_with_clone)]
#[derive(Clone)]
pub struct StateBeforeBlockWasm {
    /// The state of the keys in that block, in the classes of the wait's own `result`: a
    /// `VerifiedBalanceTransfer` for a credit transfer, a `VerifiedPartialIdentity` for a top-up
    /// or a credit withdrawal, a `VerifiedBatchFinalState` for a batch and `VerifiedStateEntries`
    /// for the other kinds.
    #[wasm_bindgen(readonly)]
    pub result: StateTransitionProofResultTypeJs,
    /// The owner's credit balance in that block, for the kinds whose proof carries it beside
    /// their own keys (a batch, a contract create or update, an identity update, a key limits
    /// update and a contract moderation). Undefined when the owner had no balance yet, and
    /// always for the other kinds.
    #[wasm_bindgen(readonly, js_name = ownerBalance)]
    pub owner_balance: Option<u64>,
    /// The block the state is of: the one right before the wait's `metadata.height`.
    #[wasm_bindgen(readonly)]
    pub metadata: ResponseMetadataWasm,
}

#[derive(Clone)]
enum StateBeforeBlockCase {
    NotInResponse,
    NotReadable,
    Verified(StateBeforeBlockWasm),
}

/// What a wait's answer says about the state before the transition's block.
#[wasm_bindgen(js_name = StateBeforeBlockVerification)]
#[derive(Clone)]
pub struct StateBeforeBlockVerificationWasm(StateBeforeBlockCase);

#[wasm_bindgen(js_class = StateBeforeBlockVerification)]
impl StateBeforeBlockVerificationWasm {
    /// `verified`: read `verified`. `notInResponse`: the answer does not carry it (the wait
    /// reached the node after the block was finalized, the node was at its limits or could not
    /// build the receipt it goes with, the network runs a protocol version before 16, or the
    /// settings said `proveStateBeforeBlock: false`).
    /// `notReadable`: the answer carries it, but this SDK has no reader for that kind of
    /// transition or for the protocol version of the node that proved it. Both are ordinary
    /// results.
    #[wasm_bindgen(
        getter = type,
        unchecked_return_type = "'notInResponse' | 'notReadable' | 'verified'"
    )]
    pub fn kind(&self) -> String {
        match &self.0 {
            StateBeforeBlockCase::NotInResponse => "notInResponse",
            StateBeforeBlockCase::NotReadable => "notReadable",
            StateBeforeBlockCase::Verified(_) => "verified",
        }
        .into()
    }

    /// The verified state before the block. Undefined unless `type` is `verified`.
    #[wasm_bindgen(getter)]
    pub fn verified(&self) -> Option<StateBeforeBlockWasm> {
        match &self.0 {
            StateBeforeBlockCase::Verified(state) => Some(state.clone()),
            StateBeforeBlockCase::NotInResponse | StateBeforeBlockCase::NotReadable => None,
        }
    }
}

impl TryFrom<StateBeforeBlockVerification> for StateBeforeBlockVerificationWasm {
    type Error = WasmSdkError;

    fn try_from(value: StateBeforeBlockVerification) -> Result<Self, Self::Error> {
        Ok(Self(match value {
            StateBeforeBlockVerification::NotInResponse => StateBeforeBlockCase::NotInResponse,
            StateBeforeBlockVerification::NotReadable => StateBeforeBlockCase::NotReadable,
            StateBeforeBlockVerification::Verified(state) => {
                StateBeforeBlockCase::Verified((*state).try_into()?)
            }
        }))
    }
}

impl TryFrom<StateBeforeBlock> for StateBeforeBlockWasm {
    type Error = WasmSdkError;

    fn try_from(state: StateBeforeBlock) -> Result<Self, Self::Error> {
        // The proof stays in Rust, as the proof of the wait's own block does
        let StateBeforeBlock {
            state,
            owner_balance,
            metadata,
            proof: _,
        } = state;
        Ok(Self {
            result: convert_proof_result(state)?,
            owner_balance,
            metadata: metadata.into(),
        })
    }
}

/// The verified state of a refused transition's keys around the block that refused it after
/// its signer paid, as the SDK read it beside the refusal's receipt
/// (`WasmSdkError.refusalStateAroundBlock`).
#[wasm_bindgen(js_name = RefusalStateAroundBlock, getter_with_clone)]
#[derive(Clone)]
pub struct RefusalStateAroundBlockWasm {
    /// What the transition's keys held at the block before the receipt's block, in the shape of
    /// a wait's `stateBeforeBlock.verified`, with that block's `metadata`.
    #[wasm_bindgen(readonly)]
    pub before: StateBeforeBlockWasm,
    /// What the same keys held at the receipt's block, the block that refused the transition, in
    /// the same shape, with that block's `metadata`. The two sides differ by what the block
    /// changed in those keys: the fee the refusal cost its signer and whatever the other
    /// transitions of the block did to them. The cost of the refusal alone is the receipt's
    /// `gasUsed`.
    #[wasm_bindgen(readonly)]
    pub after: StateBeforeBlockWasm,
}

impl TryFrom<RefusalStateAroundBlock> for RefusalStateAroundBlockWasm {
    type Error = WasmSdkError;

    fn try_from(state: RefusalStateAroundBlock) -> Result<Self, Self::Error> {
        Ok(Self {
            before: state.before.try_into()?,
            after: state.after.try_into()?,
        })
    }
}

#[wasm_bindgen(js_name = BatchError)]
#[derive(Debug, Clone)]
pub struct BatchErrorWasm(Arc<BatchError>);

impl From<BatchError> for BatchErrorWasm {
    fn from(error: BatchError) -> Self {
        Self(Arc::new(error))
    }
}

#[wasm_bindgen(js_class = BatchError)]
impl BatchErrorWasm {
    #[wasm_bindgen(
        getter,
        unchecked_return_type = "'InsufficientBalance' | 'Refused' | 'MissingDetail' | 'Sdk' | 'other'"
    )]
    pub fn kind(&self) -> String {
        match self.0.as_ref() {
            BatchError::InsufficientBalance { .. } => "InsufficientBalance",
            BatchError::Refused(_) => "Refused",
            BatchError::MissingDetail { .. } => "MissingDetail",
            BatchError::Sdk(_) => "Sdk",
            _ => "other",
        }
        .into()
    }

    #[wasm_bindgen(getter)]
    pub fn message(&self) -> String {
        self.0.to_string()
    }

    #[wasm_bindgen(getter)]
    pub fn required(&self) -> Option<u64> {
        self.0
            .insufficient_balance_amounts()
            .map(|amounts| amounts.required)
    }

    #[wasm_bindgen(getter)]
    pub fn found(&self) -> Option<u64> {
        self.0
            .insufficient_balance_amounts()
            .map(|amounts| amounts.found)
    }

    #[wasm_bindgen(getter)]
    pub fn refusal(&self) -> Option<BatchRefusalWasm> {
        match self.0.as_ref() {
            BatchError::Refused(_) | BatchError::MissingDetail { .. } => {
                Some(BatchRefusalWasm(self.0.clone()))
            }
            _ => None,
        }
    }

    #[wasm_bindgen(getter = batchErrorCode)]
    pub fn batch_error_code(&self) -> Option<BatchErrorCodeWasm> {
        self.refusal()?.consensus_error()?.batch_error_code()
    }
}

/// Only receipt.code and receipt.gasUsed at receipt.blockHeight are proved.
/// Local preflight reads itemIndex from the DPP consensusError. For a remote
/// refusal, consensusError, missingDetail and itemIndex are unverified node hints.
#[wasm_bindgen(js_name = BatchRefusal)]
pub struct BatchRefusalWasm(Arc<BatchError>);

#[wasm_bindgen(js_class = BatchRefusal)]
impl BatchRefusalWasm {
    #[wasm_bindgen(getter = consensusError)]
    pub fn consensus_error(&self) -> Option<ConsensusErrorWasm> {
        match self.0.as_ref() {
            BatchError::Refused(refusal) => Some(refusal.error.clone().into()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = missingDetail)]
    pub fn missing_detail(&self) -> Option<String> {
        match self.0.as_ref() {
            BatchError::MissingDetail { message, .. } => Some(message.clone()),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = nodeCode)]
    pub fn node_code(&self) -> Option<u32> {
        match self.0.as_ref() {
            BatchError::MissingDetail { code, .. } => Some(*code),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = itemIndex)]
    pub fn item_index(&self) -> Option<u32> {
        match self.0.as_ref() {
            BatchError::Refused(refusal) => refusal.item_index,
            BatchError::MissingDetail { item_index, .. } => *item_index,
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn receipt(&self) -> Option<VerifiedTransactionReceiptWasm> {
        match self.0.as_ref() {
            BatchError::Refused(refusal) => refusal.receipt,
            BatchError::MissingDetail { receipt, .. } => *receipt,
            _ => None,
        }
        .map(Into::into)
    }

    /// The verified state of the batch's keys around the block of `receipt`, when the wait's
    /// answer carried it beside that receipt: `before` at the block before and `after` at that
    /// block, each in the shape of a wait's `stateBeforeBlock.verified`, as
    /// `WasmSdkError.refusalStateAroundBlock` is for any other refusal. It shows what the block
    /// changed in those keys, the other transitions of that block included; the cost of the
    /// batch alone is `receipt.gasUsed`. `undefined` without a receipt and when the answer
    /// carried no pair. Converted for JavaScript when read.
    #[wasm_bindgen(getter = stateAroundBlock)]
    pub fn state_around_block(&self) -> Result<Option<RefusalStateAroundBlockWasm>, WasmSdkError> {
        self.state_around_block_as_returned()
            .cloned()
            .map(RefusalStateAroundBlockWasm::try_from)
            .transpose()
    }

    /// The state around the block as the SDK returned it with the refusal.
    pub(crate) fn state_around_block_as_returned(&self) -> Option<&RefusalStateAroundBlock> {
        match self.0.as_ref() {
            BatchError::Refused(refusal) => refusal.state_around_block.as_deref(),
            BatchError::MissingDetail {
                state_around_block, ..
            } => state_around_block.as_deref(),
            _ => None,
        }
    }

    #[wasm_bindgen(getter = provedIncludedPaid)]
    pub fn proved_included_paid(&self) -> bool {
        match self.0.as_ref() {
            BatchError::Refused(refusal) => refusal.proved_included_paid(),
            BatchError::MissingDetail { receipt, .. } => {
                receipt.is_some_and(|r| r.proved_included_paid())
            }
            _ => false,
        }
    }
}

impl From<BatchError> for WasmSdkError {
    fn from(error: BatchError) -> Self {
        match error {
            BatchError::Sdk(error) => Self::from(*error),
            error => Self::batch(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::WasmSdkErrorKind;
    use dash_sdk::dpp::consensus::basic::document::BatchDocumentEraseError;
    use dash_sdk::dpp::consensus::state::identity::IdentityInsufficientBalanceError;
    use dash_sdk::dpp::prelude::Identifier;
    use dash_sdk::dpp::state_transition::proof_result::{
        StateTransitionProofOutcome, StateTransitionProofResult,
    };
    use dash_sdk::error::StateTransitionBroadcastError;
    #[cfg(target_arch = "wasm32")]
    use dash_sdk::platform::proto::Proof;
    use dash_sdk::platform::proto::ResponseMetadata;
    use dash_sdk::platform::transition::batch::{
        BatchItemKind, BatchItemResult, BatchRefusal, EntryState, StateEntry, StateKey, StateValue,
        VerifiedBatchFinalState,
    };
    use dash_sdk::Error as SdkError;
    use wasm_dpp2::state_transitions::proof_result::BatchItemResultWasm;

    /// A batch's state at block 41, the block before the one [`batch_wait`] is of.
    #[cfg(target_arch = "wasm32")]
    fn verified_before_block(owner_balance: Option<u64>) -> StateBeforeBlockVerification {
        StateBeforeBlockVerification::Verified(Box::new(StateBeforeBlock {
            state: StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
                items: vec![BatchItemResult {
                    item_index: 0,
                    kind: BatchItemKind::DocumentCreate,
                    entries: vec![StateEntry {
                        key: StateKey::Other {
                            path: vec![vec![4]],
                            key: vec![5],
                        },
                        state: EntryState::Absent,
                    }],
                }],
                batch_entries: vec![],
            }),
            owner_balance,
            metadata: ResponseMetadata {
                height: 41,
                time_ms: 1_700_000_000_000,
                ..Default::default()
            },
            proof: Proof {
                grovedb_proof: vec![1, 2, 3],
                ..Default::default()
            },
        }))
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_report_a_state_before_the_block_that_was_not_proved_or_cannot_be_read() {
        for kind in ["notInResponse", "notReadable"] {
            let case = || match kind {
                "notInResponse" => StateBeforeBlockVerification::NotInResponse,
                _ => StateBeforeBlockVerification::NotReadable,
            };
            let verification = StateBeforeBlockVerificationWasm::try_from(case()).unwrap();
            assert_eq!(verification.kind(), kind);
            assert!(verification.verified().is_none());
            #[cfg(target_arch = "wasm32")]
            {
                let mut wait = batch_wait(Some(receipt(0)));
                wait.state_before_block = case();
                let js = JsValue::from(StateTransitionWaitResultWasm::try_from(wait).unwrap());
                let before = js_sys::Reflect::get(&js, &"stateBeforeBlock".into()).unwrap();
                assert_eq!(js_sys::Reflect::get(&before, &"type".into()).unwrap(), kind);
                assert!(js_sys::Reflect::get(&before, &"verified".into())
                    .unwrap()
                    .is_undefined());
                // The after side is unchanged
                assert_eq!(
                    js_sys::Reflect::get(&js, &"ownerBalance".into()).unwrap(),
                    JsValue::from(u64::MAX)
                );
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen_test::wasm_bindgen_test]
    fn should_return_the_verified_state_owner_balance_and_block_before_the_wait_block() {
        for owner_balance in [Some(400), None] {
            let mut wait = batch_wait(Some(receipt(0)));
            wait.state_before_block = verified_before_block(owner_balance);
            let result = StateTransitionWaitResultWasm::try_from(wait).unwrap();
            assert_eq!(result.metadata.height(), 42);
            assert_eq!(result.owner_balance, Some(u64::MAX));
            assert_eq!(result.state_before_block.kind(), "verified");
            let before = result.state_before_block.verified().unwrap();
            assert_eq!(before.owner_balance, owner_balance);
            assert_eq!(before.metadata.height(), 41);
            assert_eq!(before.metadata.time_ms(), 1_700_000_000_000);
            let items = js_sys::Reflect::get(&before.result, &"items".into()).unwrap();
            assert_eq!(js_sys::Array::from(&items).length(), 1);

            let js = JsValue::from(result);
            let get =
                |value: &JsValue, name: &str| js_sys::Reflect::get(value, &name.into()).unwrap();
            let state = get(&js, "stateBeforeBlock");
            assert_eq!(get(&state, "type"), "verified");
            let verified = get(&state, "verified");
            assert_eq!(
                get(&verified, "ownerBalance"),
                owner_balance.map_or(JsValue::UNDEFINED, JsValue::from)
            );
            assert_eq!(
                get(&get(&verified, "metadata"), "height"),
                JsValue::from(41u64)
            );
            assert!(get(&verified, "result").is_object());
            // The raw proof is not handed out, as the after side's is not
            assert!(get(&verified, "proof").is_undefined());
            assert!(get(&js, "proof").is_undefined());
        }
    }

    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen_test::wasm_bindgen_test]
    fn should_keep_a_single_item_proof_and_its_receipt() {
        let wait = StateTransitionWaitResult {
            outcome: StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::default()),
            )
            .with_owner_balance(Some(57)),
            metadata: ResponseMetadata {
                height: 42,
                ..Default::default()
            },
            receipt: Some(receipt(0)),
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        };
        let js = JsValue::from(StateTransitionWaitResultWasm::try_from(wait).unwrap());
        assert_eq!(
            js_sys::Reflect::get(&js, &"executionProved".into()).unwrap(),
            true
        );
        let get = |name: &str| js_sys::Reflect::get(&js, &name.into()).unwrap();
        assert_eq!(get("guarantee"), "AffectedState");
        assert_eq!(get("ownerBalance"), JsValue::from(57u64));
        assert!(get("result").is_object());
        assert_eq!(
            js_sys::Reflect::get(&get("receipt"), &"blockHeight".into()).unwrap(),
            JsValue::from(41u64)
        );
    }

    fn receipt(code: u32) -> VerifiedTransactionReceipt {
        VerifiedTransactionReceipt {
            block_height: 41,
            code,
            gas_used: 362,
        }
    }

    fn batch_wait(evidence: Option<VerifiedTransactionReceipt>) -> StateTransitionWaitResult {
        let state = VerifiedBatchFinalState {
            items: [BatchItemKind::DocumentCreate, BatchItemKind::TokenTransfer]
                .into_iter()
                .enumerate()
                .map(|(i, kind)| BatchItemResult {
                    item_index: i as u16,
                    kind,
                    entries: vec![StateEntry {
                        key: StateKey::Other {
                            path: vec![vec![4]],
                            key: vec![5],
                        },
                        state: EntryState::Absent,
                    }],
                })
                .collect(),
            batch_entries: vec![StateEntry {
                key: StateKey::IdentityCreditBalance {
                    identity_id: Identifier::default(),
                },
                state: EntryState::Value(StateValue::Credits(u64::MAX)),
            }],
        };
        StateTransitionWaitResult {
            outcome: StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedBatchFinalState(state),
            )
            .with_owner_balance(Some(u64::MAX)),
            metadata: ResponseMetadata {
                height: 42,
                ..Default::default()
            },
            receipt: evidence,
            state_before_block: StateBeforeBlockVerification::NotInResponse,
        }
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_the_snapshot_and_success_receipt_on_strict_waits() {
        let wait = batch_wait(Some(receipt(0)))
            .require_execution_proved()
            .unwrap();
        assert!(!wait.outcome.is_execution_proved());
        assert_eq!(wait.metadata.height, 42);
        assert_eq!(wait.receipt, Some(receipt(0)));
        #[cfg(target_arch = "wasm32")]
        {
            let result = StateTransitionWaitResultWasm::try_from(wait).unwrap();
            assert!(result.execution_proved);
            assert_eq!(result.guarantee, ProofGuaranteeWasm::AffectedState);
            assert_eq!(result.owner_balance, Some(u64::MAX));
            assert_eq!(result.metadata.height(), 42);
            assert_eq!(result.receipt.unwrap().block_height, 41);
            let entries = js_sys::Reflect::get(&result.result, &"batchEntries".into()).unwrap();
            assert_eq!(js_sys::Array::from(&entries).length(), 1);
        }
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_strict_wait_errors_typed_after_broadcast() {
        for evidence in [None, Some(receipt(10431))] {
            let error = batch_wait(evidence).require_execution_proved().unwrap_err();
            let error = WasmSdkError::broadcast_and_wait(
                SdkError::StateTransitionResultUnconfirmed(Box::new(error)),
            );
            assert!(error
                .message()
                .starts_with("Failed to wait for state transition result:"));
            assert_eq!(error.kind(), WasmSdkErrorKind::ExecutionNotProved);
            assert_eq!(error.code(), -1);
            assert!(!error.is_retriable());
        }
        let error = WasmSdkError::broadcast_and_wait(
            StateTransitionBroadcastError {
                cause: Some(BatchDocumentEraseError::new(1).into()),
                receipt: None,
                state_around_block: None,
                code: 10431,
                message: "node hint".into(),
            }
            .into(),
        );
        assert_eq!(
            error.kind(),
            WasmSdkErrorKind::StateTransitionBroadcastError
        );
        assert_eq!(error.code(), 10431);
        assert!(error
            .message()
            .contains("Failed to wait for state transition result"));
        assert!(!error.is_retriable());
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_return_the_outcome_in_two_parts() {
        for evidence in [Some(receipt(0)), None] {
            let wait = batch_wait(evidence);
            assert_eq!(wait.is_execution_proved(), evidence.is_some());
            assert_eq!(wait.metadata.height, 42);
            assert_eq!(wait.outcome.owner_balance(), Some(u64::MAX));
            #[cfg(target_arch = "wasm32")]
            {
                let result = StateTransitionWaitResultWasm::try_from(wait).unwrap();
                assert_eq!(result.guarantee, ProofGuaranteeWasm::AffectedState);
                assert_eq!(result.execution_proved, evidence.is_some());
                let items = js_sys::Reflect::get(&result.result, &"items".into()).unwrap();
                assert_eq!(js_sys::Array::from(&items).length(), 2);
                assert_eq!(
                    result.receipt.map(|r| (r.block_height, r.code, r.gas_used)),
                    evidence.map(|r| (r.block_height, r.code, r.gas_used))
                );
            }
        }
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_deliver_a_kind_the_sdk_does_not_model_as_other() {
        let item = BatchItemResultWasm::from(BatchItemResult {
            kind: BatchItemKind::Other(201),
            item_index: 1,
            entries: vec![StateEntry {
                key: StateKey::Other {
                    path: vec![vec![3]],
                    key: vec![4],
                },
                state: EntryState::Value(StateValue::Other {
                    tag: 202,
                    bytes: vec![5],
                }),
            }],
        });
        assert_eq!(item.kind.kind(), "other");
        assert_eq!(item.kind.tag(), Some(201));
        let entry = &item.entries[0];
        assert_eq!(entry.key.kind(), "other");
        assert_eq!(entry.state.value.as_ref().unwrap().tag(), Some(202));
        #[cfg(target_arch = "wasm32")]
        {
            let js = JsValue::from(item);
            let kind = js_sys::Reflect::get(&js, &"kind".into()).unwrap();
            assert_eq!(
                js_sys::Reflect::get(&kind, &"type".into()).unwrap(),
                "other"
            );
            assert_eq!(js_sys::Reflect::get(&kind, &"tag".into()).unwrap(), 201);
        }
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_node_hints_separate_from_proved_refusal_and_map_reserve_errors() {
        let refusal = |cause, receipt| {
            BatchErrorWasm::from(match cause {
                Some(error) => BatchError::Refused(Box::new(BatchRefusal {
                    error,
                    item_index: Some(4),
                    receipt,
                    state_around_block: None,
                })),
                None => BatchError::MissingDetail {
                    code: 10,
                    message: "node hint".into(),
                    item_index: Some(4),
                    receipt,
                    state_around_block: None,
                },
            })
        };
        for (evidence, paid) in [
            (None, false),
            (Some(receipt(0)), false),
            (Some(receipt(9)), true),
        ] {
            for cause in [None, Some(BatchDocumentEraseError::new(1).into())] {
                assert_eq!(
                    refusal(cause, evidence)
                        .refusal()
                        .unwrap()
                        .proved_included_paid(),
                    paid
                );
            }
        }
        let missing = refusal(None, Some(receipt(9))).refusal().unwrap();
        assert!(missing.proved_included_paid());
        assert_eq!(missing.node_code(), Some(10));
        assert_eq!(missing.receipt().unwrap().code, 9);
        assert_eq!(missing.missing_detail().as_deref(), Some("node hint"));
        let unproved = refusal(Some(BatchDocumentEraseError::new(1).into()), None);
        assert_eq!(
            unproved.batch_error_code(),
            Some(BatchErrorCodeWasm::DocumentErase)
        );
        let detail = unproved.refusal().unwrap();
        assert_eq!(detail.item_index(), Some(4));
        assert!(!detail.proved_included_paid());
        let indexed = refusal(
            Some(IdentityInsufficientBalanceError::new(Identifier::from([2; 32]), 60, 100).into()),
            None,
        );
        assert_eq!(indexed.kind(), "Refused");
        assert_eq!(indexed.refusal().unwrap().item_index(), Some(4));
        assert_eq!((indexed.required(), indexed.found()), (Some(100), Some(60)));
        let reserve = BatchErrorWasm::from(BatchError::InsufficientBalance {
            required: 42,
            found: 7,
        });
        assert_eq!(reserve.kind(), "InsufficientBalance");
        assert_eq!((reserve.required(), reserve.found()), (Some(42), Some(7)));
    }

    /// A refused batch's keys at block `height`, as one side of its pair is read.
    fn batch_side_at(height: u64) -> StateBeforeBlock {
        StateBeforeBlock {
            state: StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
                items: vec![],
                batch_entries: vec![],
            }),
            owner_balance: Some(height * 100),
            metadata: ResponseMetadata {
                height,
                ..Default::default()
            },
            proof: Default::default(),
        }
    }

    fn batch_pair() -> RefusalStateAroundBlock {
        RefusalStateAroundBlock {
            before: batch_side_at(41),
            after: batch_side_at(42),
        }
    }

    /// A refused batch's error keeps the state around its receipt's block, in both refusal
    /// forms, as the SDK returned it; a refusal without one has none.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), test)]
    fn should_keep_the_state_around_a_refused_batchs_block_beside_its_receipt() {
        let with_pair = |cause: Option<_>, pair: Option<RefusalStateAroundBlock>| {
            let state_around_block = pair.map(Box::new);
            BatchErrorWasm::from(match cause {
                Some(error) => BatchError::Refused(Box::new(BatchRefusal {
                    error,
                    item_index: None,
                    receipt: Some(receipt(9)),
                    state_around_block,
                })),
                None => BatchError::MissingDetail {
                    code: 9,
                    message: "node hint".into(),
                    item_index: None,
                    receipt: Some(receipt(9)),
                    state_around_block,
                },
            })
        };
        for cause in [None, Some(BatchDocumentEraseError::new(1).into())] {
            let refusal = with_pair(cause.clone(), Some(batch_pair()))
                .refusal()
                .unwrap();
            assert_eq!(
                refusal.state_around_block_as_returned(),
                Some(&batch_pair())
            );
            assert_eq!(refusal.receipt().unwrap().code, 9);

            let without = with_pair(cause, None).refusal().unwrap();
            assert!(without.state_around_block_as_returned().is_none());
            assert!(without.state_around_block().unwrap().is_none());
        }
        // The error JavaScript gets keeps the batch error that holds it
        let error = WasmSdkError::from(BatchError::Refused(Box::new(BatchRefusal {
            error: BatchDocumentEraseError::new(1).into(),
            item_index: None,
            receipt: Some(receipt(9)),
            state_around_block: Some(Box::new(batch_pair())),
        })));
        let refusal = error.batch_error().unwrap().refusal().unwrap();
        assert_eq!(
            refusal.state_around_block_as_returned(),
            Some(&batch_pair())
        );
    }

    /// Read from JavaScript, a refused batch's pair has both sides with their blocks.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen_test::wasm_bindgen_test]
    fn should_hand_javascript_both_sides_of_a_refused_batchs_block() {
        let get = |value: &JsValue, name: &str| js_sys::Reflect::get(value, &name.into()).unwrap();
        let refused = |state_around_block| {
            JsValue::from(WasmSdkError::from(BatchError::Refused(Box::new(
                BatchRefusal {
                    error: BatchDocumentEraseError::new(1).into(),
                    item_index: None,
                    receipt: Some(receipt(9)),
                    state_around_block,
                },
            ))))
        };
        let refusal_of = |js: &JsValue| get(&get(js, "batchError"), "refusal");

        // The nested exported properties, read as JavaScript reads them
        let refusal = refusal_of(&refused(Some(Box::new(batch_pair()))));
        let state = get(&refusal, "stateAroundBlock");
        for (side, height) in [("before", 41u64), ("after", 42)] {
            let side = get(&state, side);
            assert_eq!(
                get(&get(&side, "metadata"), "height"),
                JsValue::from(height)
            );
            assert!(get(&side, "result").is_object());
        }
        assert_eq!(get(&get(&refusal, "receipt"), "code"), JsValue::from(9u32));

        // A refused batch without a pair has none
        assert!(get(&refusal_of(&refused(None)), "stateAroundBlock").is_undefined());
    }
}
