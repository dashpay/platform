use super::wait_result::{StateTransitionWaitResultWasm, VerifiedTransactionReceiptWasm};
use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::settings::{
    parse_put_settings, parse_request_settings, PutSettingsJs, RequestSettingsJs,
};
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::broadcast_request::decode_submission;
use wasm_bindgen::prelude::*;
use wasm_dpp2::state_transitions::proof_result::ProofGuaranteeWasm;
use wasm_dpp2::RawStateTransitionWasm;

#[wasm_bindgen]
impl WasmSdk {
    /// Broadcast the exact transaction and witness bytes.
    #[wasm_bindgen(js_name = broadcastRawStateTransition)]
    pub async fn broadcast_raw_state_transition(
        &self,
        raw: &RawStateTransitionWasm,
        settings: Option<PutSettingsJs>,
    ) -> Result<(), WasmSdkError> {
        raw.as_ref()
            .broadcast(self.as_ref(), parse_put_settings(settings)?)
            .await
            .map_err(|e| WasmSdkError::with_context("Failed to broadcast", e))
    }

    /// Verify the outcome for a previously broadcast pair. Defaults to execution proof. A
    /// refusal is settled as `broadcastRawStateTransitionAndWait` settles it (see
    /// `WasmSdkError.isResultUnconfirmed`), and reaches JavaScript as the same error, with the
    /// refusal's own kind and code; only the message differs, as this call did not broadcast.
    /// One case differs in `isResultUnconfirmed`: from protocol version 16, a refusal no receipt
    /// proves ends a wait that asks for proved execution with `ExecutionNotProved` and code -1,
    /// as it ends the call that broadcasts and waits, but with `isResultUnconfirmed` false here
    /// and true there. Treat `ExecutionNotProved` as an unknown outcome in both.
    #[wasm_bindgen(js_name = waitForRawStateTransition)]
    pub async fn wait_for_raw_state_transition(
        &self,
        raw: &RawStateTransitionWasm,
        guarantee: Option<ProofGuaranteeWasm>,
        settings: Option<PutSettingsJs>,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let raw = raw.as_ref();
        let settings = parse_put_settings(settings)?;
        let guarantee = guarantee
            .unwrap_or(ProofGuaranteeWasm::ExecutionProved)
            .try_into()?;
        let sdk = self.as_ref();
        let version = sdk.retained_submission_version(raw, settings).await?;
        let transition = decode_submission(raw, version)?;
        self.prepare_state_transition_context(transition.transition())
            .await?;
        sdk.wait_for_raw_outcome_in_version(raw, guarantee, settings, version)
            .await
            .map_err(WasmSdkError::wait_after_send)?
            .try_into()
    }

    /// Broadcast the exact pair and verify its outcome. Defaults to execution proof.
    #[wasm_bindgen(js_name = broadcastRawStateTransitionAndWait)]
    pub async fn broadcast_raw_state_transition_and_wait(
        &self,
        raw: &RawStateTransitionWasm,
        guarantee: Option<ProofGuaranteeWasm>,
        settings: Option<PutSettingsJs>,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let raw = raw.as_ref();
        let settings = parse_put_settings(settings)?;
        let guarantee = guarantee
            .unwrap_or(ProofGuaranteeWasm::ExecutionProved)
            .try_into()?;
        let sdk = self.as_ref();
        let version = sdk.retained_submission_version(raw, settings).await?;
        let transition = decode_submission(raw, version)?;
        self.prepare_state_transition_context(transition.transition())
            .await?;
        sdk.broadcast_and_wait_raw_in_version(raw, guarantee, settings, version)
            .await
            .map_err(WasmSdkError::broadcast_and_wait)?
            .try_into()
    }

    /// Verify inclusion and the result for the exact transaction bytes. The witness can be omitted.
    #[wasm_bindgen(js_name = verifiedTransitionReceipt)]
    pub async fn verified_transition_receipt(
        &self,
        raw: &RawStateTransitionWasm,
        settings: Option<RequestSettingsJs>,
    ) -> Result<Option<VerifiedTransactionReceiptWasm>, WasmSdkError> {
        let settings = parse_request_settings(settings)?;
        Ok(self
            .as_ref()
            .verified_transition_receipt(raw.as_ref(), settings)
            .await?
            .map(Into::into))
    }
}
