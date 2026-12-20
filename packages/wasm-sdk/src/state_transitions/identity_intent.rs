use super::wait_result::StateTransitionWaitResultWasm;
use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::settings::{parse_put_settings, PutSettingsJs};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::platform::transition::identity_intent::IdentityTransitionIntent;
use dash_sdk::Error;
use js_sys::{Function, Promise};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_dpp2::state_transitions::proof_result::ProofGuaranteeWasm;
use wasm_dpp2::{
    IdentityPublicKeyWasm, IdentitySignerWasm, RawStateTransitionWasm, StateTransitionWasm,
};

#[wasm_bindgen(typescript_custom_section)]
const BEFORE_FALLBACK_SEND_TS: &str = r#"
export type BeforeFallbackSend = (attempt: RawStateTransition) => void | Promise<void>;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "BeforeFallbackSend")]
    pub type BeforeFallbackSendJs;
}

/// A signed transition with one identity signature. Keep the attempt across retries.
#[wasm_bindgen(js_name = IdentityTransitionIntent)]
pub struct IdentityTransitionIntentWasm {
    intent: IdentityTransitionIntent,
    sdk: WasmSdk,
    unsigned: StateTransition,
}

#[wasm_bindgen(js_class = IdentityTransitionIntent)]
impl IdentityTransitionIntentWasm {
    /// The original pair to persist before submission.
    #[wasm_bindgen(getter = firstAttempt)]
    pub fn first_attempt(&self) -> RawStateTransitionWasm {
        self.intent.first_attempt().clone().into()
    }

    /// The exact bytes for the next send, including a retained legacy attempt.
    #[wasm_bindgen(getter = currentAttempt)]
    pub fn current_attempt(&self) -> RawStateTransitionWasm {
        self.intent.current_attempt().clone().into()
    }

    /// Submit and verify the outcome. Persist the callback's attempt before resolving
    /// its promise. A throw or rejection prevents Rust from sending that attempt.
    /// The next submission retries the persistence callback for the retained attempt.
    /// Use the attempt passed to the callback while submission holds the intent.
    #[wasm_bindgen(js_name = submitWithBeforeFallbackSend)]
    pub async fn submit_with_before_fallback_send(
        &mut self,
        signer: &IdentitySignerWasm,
        #[wasm_bindgen(js_name = beforeFallbackSend)] before_fallback_send: BeforeFallbackSendJs,
        guarantee: Option<ProofGuaranteeWasm>,
        settings: Option<PutSettingsJs>,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let settings = parse_put_settings(settings)?;
        let guarantee = guarantee
            .unwrap_or(ProofGuaranteeWasm::ExecutionProved)
            .try_into()?;
        self.sdk
            .prepare_state_transition_context(&self.unsigned)
            .await?;
        let callback: Function = before_fallback_send.unchecked_into();
        let mut persistence_failed = false;
        self.intent
            .submit_with_before_fallback_send(
                self.sdk.as_ref(),
                signer,
                guarantee,
                settings,
                |attempt| {
                    let attempt = attempt.clone().into();
                    let persistence_failed = &mut persistence_failed;
                    async move {
                        persist_fallback(callback, attempt)
                            .await
                            .inspect_err(|_| *persistence_failed = true)
                            .map_err(fallback_persistence_error)
                    }
                },
            )
            .await
            .map_err(|error| {
                if persistence_failed {
                    WasmSdkError::from(error)
                } else {
                    WasmSdkError::broadcast_and_wait(error)
                }
            })?
            .try_into()
    }
}

async fn persist_fallback(
    callback: Function,
    attempt: RawStateTransitionWasm,
) -> Result<(), JsValue> {
    let pending = callback.call1(&JsValue::UNDEFINED, &attempt.into())?;
    JsFuture::from(Promise::resolve(&pending)).await?;
    Ok(())
}

fn fallback_persistence_error(error: JsValue) -> Error {
    let message = error
        .dyn_ref::<js_sys::Error>()
        .map(|error| String::from(error.message()))
        .or_else(|| error.as_string());
    Error::Generic(match message {
        Some(message) => format!("Failed to persist fallback attempt: {message}"),
        None => "Failed to persist fallback attempt".into(),
    })
}

#[wasm_bindgen]
impl WasmSdk {
    /// Sign a transition authorized by one identity key. Supply a witness limit
    /// only when it has been verified for this network.
    #[wasm_bindgen(js_name = signIdentityTransition)]
    pub async fn sign_identity_transition(
        &self,
        transition: &StateTransitionWasm,
        key: &IdentityPublicKeyWasm,
        signer: &IdentitySignerWasm,
        #[wasm_bindgen(js_name = verifiedMaxWitnessBytes)] verified_max_witness_bytes: Option<u64>,
    ) -> Result<IdentityTransitionIntentWasm, WasmSdkError> {
        let unsigned: StateTransition = transition.into();
        let intent = IdentityTransitionIntent::sign(
            unsigned.clone(),
            &key.clone().into(),
            signer,
            verified_max_witness_bytes,
            self.as_ref().version(),
        )
        .await?;
        Ok(IdentityTransitionIntentWasm {
            intent,
            sdk: self.clone(),
            unsigned,
        })
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use wasm_bindgen_test::wasm_bindgen_test;

    async fn persist_with_failing_callback(body: &str) -> String {
        let callback = Function::new_with_args(
            "attempt",
            &format!(
                "if (attempt.__type !== 'RawStateTransition' || attempt.transaction[0] !== 42 ||
                     attempt.witness !== undefined) throw new Error('wrong attempt');
                 {body}"
            ),
        );
        let attempt = RawStateTransitionWasm::new(vec![42], None);
        let error = persist_fallback(callback, attempt).await.unwrap_err();
        WasmSdkError::from(fallback_persistence_error(error)).message()
    }

    #[wasm_bindgen_test]
    async fn should_map_a_synchronous_callback_throw_to_a_persistence_error() {
        assert_eq!(
            persist_with_failing_callback("throw new Error('storage unavailable');").await,
            "Failed to persist fallback attempt: storage unavailable"
        );
    }

    #[wasm_bindgen_test]
    async fn should_map_a_rejected_callback_promise_to_a_persistence_error() {
        assert_eq!(
            persist_with_failing_callback("return Promise.reject('storage rejected');").await,
            "Failed to persist fallback attempt: storage rejected"
        );
    }
}
