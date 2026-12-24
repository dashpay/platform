use super::fallback_persistence::{persist_fallback, BeforeFallbackSendJs};
use super::wait_result::StateTransitionWaitResultWasm;
use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::settings::{parse_put_settings, PutSettingsJs};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::platform::transition::identity_intent::IdentityTransitionIntent;
use futures::lock::Mutex;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_dpp2::state_transitions::proof_result::ProofGuaranteeWasm;
use wasm_dpp2::utils::try_to_u64;
use wasm_dpp2::{
    IdentityPublicKeyWasm, IdentitySignerWasm, RawStateTransitionWasm, StateTransitionWasm,
};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "bigint")]
    pub type VerifiedMaxWitnessBytesJs;
}

/// A signed transition with one identity signature. Keep the attempt across retries.
#[wasm_bindgen(js_name = IdentityTransitionIntent)]
pub struct IdentityTransitionIntentWasm {
    intent: Mutex<IdentityTransitionIntent>,
    first: RawStateTransitionWasm,
    current: RefCell<RawStateTransitionWasm>,
    sdk: WasmSdk,
    unsigned: StateTransition,
}

#[wasm_bindgen(js_class = IdentityTransitionIntent)]
impl IdentityTransitionIntentWasm {
    /// The original pair to persist before submission.
    #[wasm_bindgen(getter = firstAttempt)]
    pub fn first_attempt(&self) -> RawStateTransitionWasm {
        self.first.clone()
    }

    /// The exact bytes for the next send, including a retained legacy attempt.
    #[wasm_bindgen(getter = currentAttempt)]
    pub fn current_attempt(&self) -> RawStateTransitionWasm {
        self.current.borrow().clone()
    }

    /// Submit and verify the outcome. Persist the callback's attempt before resolving
    /// its promise. A throw or rejection prevents Rust from sending that attempt.
    /// The next submission retries the persistence callback for the retained attempt.
    /// Submissions are serialized. Finish the callback before awaiting a queued submission.
    #[wasm_bindgen(js_name = submitWithBeforeFallbackSend)]
    pub async fn submit_with_before_fallback_send(
        &self,
        signer: &IdentitySignerWasm,
        #[wasm_bindgen(js_name = beforeFallbackSend)] before_fallback_send: BeforeFallbackSendJs,
        guarantee: Option<ProofGuaranteeWasm>,
        settings: Option<PutSettingsJs>,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let settings = parse_put_settings(settings)?;
        let guarantee = guarantee
            .unwrap_or(ProofGuaranteeWasm::ExecutionProved)
            .try_into()?;
        let mut intent = self.intent.lock().await;
        self.sdk
            .prepare_state_transition_context(&self.unsigned)
            .await?;
        let mut failure = None;
        let result = intent
            .submit_with_before_fallback_send(
                self.sdk.as_ref(),
                signer,
                guarantee,
                settings,
                |attempt| {
                    let attempt = RawStateTransitionWasm::from(attempt.clone());
                    self.current.replace(attempt.clone());
                    let failure = &mut failure;
                    async move {
                        persist_fallback(before_fallback_send.unchecked_into(), attempt, failure)
                            .await
                            .map_err(|error| *error)
                    }
                },
            )
            .await;
        if let Some(error) = failure {
            return Err(error);
        }
        result.map_err(WasmSdkError::broadcast_and_wait)?.try_into()
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Sign a transition authorized by one identity key. Supply a witness limit
    /// only when it has been verified for this network.
    #[wasm_bindgen(js_name = signIdentityTransition)]
    pub async fn sign_identity_transition_js(
        &self,
        transition: &StateTransitionWasm,
        key: &IdentityPublicKeyWasm,
        signer: &IdentitySignerWasm,
        #[wasm_bindgen(js_name = verifiedMaxWitnessBytes)] verified_max_witness_bytes: Option<
            VerifiedMaxWitnessBytesJs,
        >,
    ) -> Result<IdentityTransitionIntentWasm, WasmSdkError> {
        let limit = verified_max_witness_bytes
            .map(|value| {
                let value = JsValue::from(value);
                if !value.is_bigint() {
                    return Err(WasmSdkError::invalid_argument(
                        "verifiedMaxWitnessBytes must be a bigint",
                    ));
                }
                Ok::<_, WasmSdkError>(try_to_u64(&value, "verifiedMaxWitnessBytes")?)
            })
            .transpose()?;
        self.sign_identity_transition(transition, key, signer, limit)
            .await
    }
}

impl WasmSdk {
    pub async fn sign_identity_transition(
        &self,
        transition: &StateTransitionWasm,
        key: &IdentityPublicKeyWasm,
        signer: &IdentitySignerWasm,
        verified_max_witness_bytes: Option<u64>,
    ) -> Result<IdentityTransitionIntentWasm, WasmSdkError> {
        let unsigned: StateTransition = transition.into();
        self.as_ref()
            .ensure_valid_state_transition(&unsigned, None)
            .await?;
        let intent = IdentityTransitionIntent::sign(
            unsigned.clone(),
            &key.clone().into(),
            signer,
            verified_max_witness_bytes,
            self.as_ref().version(),
        )
        .await?;
        let first = RawStateTransitionWasm::from(intent.first_attempt().clone());
        Ok(IdentityTransitionIntentWasm {
            intent: Mutex::new(intent),
            current: RefCell::new(first.clone()),
            first,
            sdk: self.clone(),
            unsigned,
        })
    }
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {
    use super::*;
    use crate::context_provider::WasmContext;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dash_sdk::dpp::platform_value::Identifier;
    use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dash_sdk::SdkBuilder;
    use js_sys::{Function, Promise};
    use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
    use rs_dapi_client::{AddressList, RequestSettings};
    use secp256k1::{PublicKey, SecretKey};
    use wasm_bindgen_futures::JsFuture;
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
        let mut failure = None;
        assert!(persist_fallback(callback, attempt, &mut failure)
            .await
            .is_err());
        let error = failure.unwrap();
        assert!(error.is_retriable());
        error.message()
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

    #[wasm_bindgen_test]
    async fn should_keep_attempts_readable_and_queue_submissions_during_the_fallback_callback() {
        let sdk = SdkBuilder::new(AddressList::from_iter(["https://dapi.test:1443"
            .parse()
            .unwrap()]))
        .with_version(&TEST_PLATFORM_V8)
        .with_proofs(false)
        .with_context_provider(WasmContext {})
        .with_settings(RequestSettings {
            retries: Some(0),
            ban_failed_address: Some(false),
            ..Default::default()
        })
        .build()
        .unwrap();
        let client = WasmSdk::new_for_testing(sdk, None);
        let secret = [43; 32];
        let key: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 17,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_SECP256K1,
            data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(secret).unwrap())
                .serialize()
                .to_vec()
                .into(),
            ..Default::default()
        }
        .into();
        let key = key.into();
        let mut signer = IdentitySignerWasm::default();
        signer.add_identity_key(&key, secret.to_vec()).unwrap();
        let transition: StateTransition = IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::new([2; 32]),
            recipient_id: Identifier::new([4; 32]),
            nonce: 1,
            amount: 1_000_000,
            ..Default::default()
        }
        .into();
        let intent = client
            .sign_identity_transition(&transition.into(), &key, &signer, None)
            .await
            .unwrap();
        let script = Function::new_with_args(
            "intent, signer",
            r#"
            return (async () => {
                const fetch = globalThis.fetch;
                let broadcasts = 0;
                globalThis.fetch = async (request) => {
                    const url = request instanceof Request ? request.url : String(request);
                    if (!url.endsWith('/broadcastStateTransition')) {
                        throw new Error('Unexpected RPC: ' + url);
                    }
                    const refusal = ++broadcasts === 1;
                    const trailer = new TextEncoder().encode(refusal
                        ? 'grpc-status:9\r\ngrpc-message:WitnessesForbidden\r\ncode:-32008\r\n'
                        : 'grpc-status:3\r\ngrpc-message:LegacyDispatched\r\n');
                    const frame = new Uint8Array(5 + trailer.length);
                    frame[0] = 0x80;
                    new DataView(frame.buffer).setUint32(1, trailer.length);
                    frame.set(trailer, 5);
                    const response = new Response(frame, {
                        headers: { 'content-type': 'application/grpc-web+proto' },
                    });
                    Object.defineProperty(response, 'url', { value: url });
                    return response;
                };
                const check = (condition, message) => { if (!condition) throw new Error(message); };
                try {
                    let queued;
                    const first = await intent.submitWithBeforeFallbackSend(signer, async (raw) => {
                        check(intent.firstAttempt.witness.length > 0, 'original attempt missing');
                        check(intent.currentAttempt.id().toString() === raw.id().toString(),
                            'current attempt must match callback');
                        queued = intent.submitWithBeforeFallbackSend(signer, (retry) => {
                            check(retry.id().toString() === raw.id().toString(), 'retry signed again');
                            check(broadcasts === 1, 'legacy bytes sent before persistence');
                        }, 'AffectedState').catch((error) => error);
                        await Promise.resolve();
                        check(broadcasts === 1, 'queued submission escaped the callback');
                        throw new Error('storage unavailable');
                    }, 'AffectedState').catch((error) => error);
                    check(first.isRetriable === true && first.message.includes('storage unavailable'),
                        'expected retriable persistence error after ' + broadcasts
                        + ' broadcasts, got ' + first.message);
                    check(queued, 'submission was not queued');
                    const legacy = await queued;
                    check(broadcasts === 2 && legacy.message.includes('LegacyDispatched'),
                        'expected legacy broadcast, got ' + legacy.message);
                } finally {
                    globalThis.fetch = fetch;
                }
            })();
        "#,
        );
        let completed = script
            .call2(&JsValue::UNDEFINED, &intent.into(), &signer.into())
            .unwrap();
        JsFuture::from(Promise::resolve(&completed)).await.unwrap();
    }
}
