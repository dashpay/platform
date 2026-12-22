//! A verified state transition wait and the errors a batch intent can report.

use crate::{ResponseMetadataWasm, WasmSdkError};
use dash_sdk::platform::transition::batch::{BatchError, VerifiedTransactionReceipt};
use dash_sdk::platform::transition::broadcast::StateTransitionWaitResult;
use std::sync::Arc;
use wasm_bindgen::prelude::*;
use wasm_dpp2::consensus_error::{BatchErrorCodeWasm, ConsensusErrorWasm};
use wasm_dpp2::state_transitions::proof_result::{
    convert_proof_result, ProofGuaranteeWasm, StateTransitionProofResultTypeJs,
};

#[wasm_bindgen(js_name = VerifiedTransactionReceipt)]
#[derive(Clone, Copy)]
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
        match self.0.as_ref() {
            BatchError::InsufficientBalance { required, .. } => Some(*required),
            _ => None,
        }
    }

    #[wasm_bindgen(getter)]
    pub fn found(&self) -> Option<u64> {
        match self.0.as_ref() {
            BatchError::InsufficientBalance { found, .. } => Some(*found),
            _ => None,
        }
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
/// The node's consensusError, missingDetail and itemIndex are unverified.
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
    use dash_sdk::dpp::prelude::Identifier;
    use dash_sdk::dpp::state_transition::proof_result::{
        StateTransitionProofOutcome, StateTransitionProofResult,
    };
    use dash_sdk::error::StateTransitionBroadcastError;
    use dash_sdk::platform::proto::ResponseMetadata;
    use dash_sdk::platform::transition::batch::{
        BatchItemKind, BatchItemResult, BatchRefusal, EntryState, StateEntry, StateKey, StateValue,
        VerifiedBatchFinalState,
    };
    use dash_sdk::platform::transition::broadcast::StateBeforeBlockVerification;
    use dash_sdk::Error as SdkError;
    use wasm_dpp2::state_transitions::proof_result::BatchItemResultWasm;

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
                })),
                None => BatchError::MissingDetail {
                    code: 10,
                    message: "node hint".into(),
                    item_index: Some(4),
                    receipt,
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
        let reserve = BatchErrorWasm::from(BatchError::InsufficientBalance {
            required: 42,
            found: 7,
        });
        assert_eq!(reserve.kind(), "InsufficientBalance");
        assert_eq!((reserve.required(), reserve.found()), (Some(42), Some(7)));
    }
}
