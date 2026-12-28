use crate::abci::handler::error::consensus::AbciResponseInfoGetter;
use crate::abci::handler::error::HandlerError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::check_tx::CheckTxInput;
use crate::execution::engine::order_rules::{Length, Standing};
use crate::metrics::{
    check_tx_proof_admission_refused, LABEL_ABCI_RESPONSE_CODE, LABEL_CHECK_TX_MODE,
    LABEL_STATE_TRANSITION_NAME,
};
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::basic::state_transition::{
    StateTransitionMaxExpiringTreesExceededError, StateTransitionMaxExpiringWeightExceededError,
    StateTransitionTakesTooLongError,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::fee::SignedCredits;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::util::hash::hash_single;
use metrics::Label;
use tenderdash_abci::proto::abci as proto;

/// The priority of transactions that nobody might pay for. The others have none so low.
const AFTER_ALL_OTHERS: i64 = i64::MIN;

/// The priority of those that few orders have room for, however long they are waited for. It is just
/// above the one of those that nobody might pay for.
const FOR_FEW_ORDERS: i64 = i64::MIN + 1;

pub fn check_tx<C>(
    platform: &Platform<C>,
    core_rpc: &C,
    request: proto::RequestCheckTx,
) -> Result<proto::ResponseCheckTx, Error>
where
    C: CoreRPCLike,
{
    let mut timer = crate::metrics::abci_request_duration("check_tx");

    let platform_state = platform.state.load();

    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &platform_state,
        config: &platform.config,
        core_rpc,
    };

    let platform_version = platform_state.current_platform_version()?;

    let proto::RequestCheckTx {
        tx,
        r#type,
        witness,
    } = request;

    let raw = RawStateTransition {
        transaction: tx,
        witness: Some(witness),
    };
    let validation_result = platform.check_tx(
        CheckTxInput::Pair(&raw),
        r#type.try_into()?,
        &platform_ref,
        platform_version,
    );

    validation_result
        .and_then(|validation_result| {
            let (mut check_tx_result, mut errors) =
                validation_result.into_data_and_errors().map_err(|_| {
                    Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "validation result should contain check tx result",
                    ))
                })?;

            let mut priority = check_tx_result.priority;
            if errors.is_empty() {
                let mut bill = check_tx_result.bill.take();
                let length = match bill {
                    Some(_) => platform.length(&raw, platform_version)?,
                    None => Length::Usual,
                };
                if let Some(bill) = &mut bill {
                    bill.is_long = matches!(length, Length::Long { .. });
                }
                let standing = platform.standing(&raw.transaction, bill, platform_version)?;
                match (length, standing) {
                    (
                        Length::TooLong {
                            cost_us,
                            longest_us,
                        },
                        _,
                    ) => errors
                        .push(StateTransitionTakesTooLongError::new(cost_us, longest_us).into()),
                    (Length::TooManyTrees { trees, most }, _) => errors.push(
                        StateTransitionMaxExpiringTreesExceededError::new(trees, most).into(),
                    ),
                    (Length::TooMuchWeight { weight, most }, _) => errors.push(
                        StateTransitionMaxExpiringWeightExceededError::new(weight, most).into(),
                    ),
                    (_, Standing::Refused(Some(missing))) => errors.push(
                        IdentityInsufficientBalanceError::new(
                            missing.payer.into(),
                            missing.balance,
                            missing.needs,
                        )
                        .into(),
                    ),
                    (Length::Long { cost_us, usual_us }, Standing::Refused(None)) => {
                        errors.push(StateTransitionTakesTooLongError::new(cost_us, usual_us).into())
                    }
                    // Found long at an earlier check.
                    (Length::Usual, Standing::Refused(None)) => priority = AFTER_ALL_OTHERS,
                    (_, Standing::Funded) => {}
                    (_, Standing::Long) => priority = FOR_FEW_ORDERS,
                    (_, Standing::Doubtful) => priority = AFTER_ALL_OTHERS,
                }
            }

            let first_consensus_error = errors.first();

            let (code, info) = if let Some(consensus_error) = first_consensus_error {
                (
                    consensus_error.code(),
                    consensus_error.response_info_with_item_index(
                        check_tx_result.item_index,
                        platform_version,
                    )?,
                )
            } else {
                // If there are no execution errors the code will be 0
                (0, "".to_string())
            };

            let gas_wanted = check_tx_result.gas_wanted;

            // Todo: IMPORTANT We need tenderdash to support multiple senders
            let first_unique_identifier = check_tx_result
                .unique_identifiers
                .first()
                .cloned()
                .unwrap_or_default();

            let state_transition_name = check_tx_result
                .state_transition_name
                .clone()
                .unwrap_or_else(|| "Unknown".to_string());

            if tracing::enabled!(tracing::Level::TRACE) {
                let message = match (r#type, code) {
                    (0, 0) => "added to mempool".to_string(),
                    (1, 0) => "kept in mempool after re-check".to_string(),
                    (0, _) => format!(
                        "rejected with code {code} due to error: {}",
                        first_consensus_error.ok_or_else(|| Error::Execution(
                            ExecutionError::CorruptedCodeExecution(
                                "consensus error must be present with non-zero error code"
                            )
                        ))?
                    ),
                    (1, _) => format!(
                        "removed from mempool with code {code} after re-check due to error: {}",
                        first_consensus_error.ok_or_else(|| Error::Execution(
                            ExecutionError::CorruptedCodeExecution(
                                "consensus error must be present with non-zero error code"
                            )
                        ))?
                    ),
                    _ => {
                        return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                            "we have only 2 modes of check tx",
                        )))
                    }
                };

                let state_transition_hash =
                    check_tx_result.state_transition_hash.ok_or_else(|| {
                        Error::Execution(ExecutionError::CorruptedCodeExecution(
                            "state transition hash must be present if trace level is enabled",
                        ))
                    })?;

                let st_hash = hex::encode(state_transition_hash);

                tracing::trace!(
                    ?check_tx_result,
                    error = ?first_consensus_error,
                    st_hash,
                    "{} state transition ({}) {}",
                    state_transition_name,
                    st_hash,
                    message
                );
            }

            timer.add_label(Label::new(
                LABEL_STATE_TRANSITION_NAME,
                state_transition_name,
            ));
            timer.add_label(Label::new(LABEL_CHECK_TX_MODE, r#type.to_string()));
            timer.add_label(Label::new(LABEL_ABCI_RESPONSE_CODE, code.to_string()));

            Ok(proto::ResponseCheckTx {
                code,
                data: vec![],
                info,
                gas_wanted: gas_wanted as SignedCredits,
                codespace: "".to_string(),
                sender: first_unique_identifier,
                priority,
            })
        })
        .or_else(|error| {
            match &error {
                Error::Execution(ExecutionError::CheckTxProofVerificationBusy) => {
                    check_tx_proof_admission_refused("busy");
                    if tracing::enabled!(tracing::Level::DEBUG) {
                        let st_hash = hex::encode(hash_single(&raw.transaction));
                        tracing::debug!(
                            st_hash,
                            check_tx_mode = r#type,
                            reason = "busy",
                            "Refused CheckTx proof admission ({}): busy",
                            st_hash
                        );
                    }
                    return Err(error);
                }
                Error::Execution(ExecutionError::CheckTxIdentityNonceCooldown {
                    retry_after_secs,
                    started,
                    previously_verified,
                }) => {
                    check_tx_proof_admission_refused("cooldown");
                    if tracing::enabled!(tracing::Level::DEBUG) {
                        let st_hash = hex::encode(hash_single(&raw.transaction));
                        tracing::debug!(
                            st_hash,
                            check_tx_mode = r#type,
                            reason = "cooldown",
                            retry_after_secs,
                            started,
                            previously_verified,
                            "Refused CheckTx proof admission ({}): cooldown",
                            st_hash
                        );
                    }
                    return Err(error);
                }
                _ => {}
            }

            let handler_error = HandlerError::Internal(error.to_string());

            if tracing::enabled!(tracing::Level::ERROR) {
                let st_hash = hex::encode(hash_single(&raw.transaction));

                tracing::error!(
                    ?error,
                    st = hex::encode(&raw.transaction),
                    st_hash,
                    check_tx_mode = r#type,
                    "Failed to check state transition ({}): {}",
                    st_hash,
                    error
                );
            }

            Ok(proto::ResponseCheckTx {
                code: handler_error.code(),
                data: vec![],
                info: handler_error.response_info()?,
                gas_wanted: 0 as SignedCredits,
                codespace: "".to_string(),
                sender: "".to_string(),
                priority: 0,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abci::app::error_into_status;
    use crate::execution::validation::state_transition::test_helpers::{
        create_dummy_serialized_action, dummy_transfer_fee, insert_anchor_into_state,
        set_pool_total_balance, setup_platform,
    };
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::dash_to_credits;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
    use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::state_transition::StateTransition;
    use dpp::version::PlatformVersion;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::{Arc, Mutex};
    use tenderdash_abci::proto::tonic;

    /// Exercises the early-return path in `check_tx` where `r#type.try_into()?`
    /// propagates a `BadRequest` error before the validation result pipeline is
    /// reached. Unlike the `.or_else` branch which converts errors into responses,
    /// this error path propagates out of the handler entirely.
    #[test]
    fn check_tx_invalid_check_tx_type_propagates_bad_request_error() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let core_rpc = MockCoreRPCLike::new();

        let request = proto::RequestCheckTx {
            witness: vec![],
            tx: vec![1, 2, 3],
            // Only 0 (New) and 1 (Recheck) are valid. 2 is rejected by TryFrom.
            r#type: 2,
        };

        let result = check_tx(&platform.platform, &core_rpc, request);

        assert!(result.is_err());
        let err = result.unwrap_err();
        let err_str = err.to_string();
        assert!(
            err_str.contains("CheckTxLevel") || err_str.contains("2"),
            "expected BadRequest about CheckTxLevel, got: {}",
            err_str
        );
    }

    /// Exercises the error-path of the main `and_then` branch where the
    /// `check_tx_v0` code produces a `ValidationResult` with a consensus error
    /// (`InvalidEncoding` from `decode_raw_state_transitions`) for garbage bytes.
    /// Covers the code/info propagation via `response_info_for_version`.
    #[test]
    fn check_tx_garbage_bytes_returns_nonzero_consensus_code() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let core_rpc = MockCoreRPCLike::new();

        // Random garbage is guaranteed to fail state transition deserialization.
        let request = proto::RequestCheckTx {
            witness: vec![],
            tx: vec![0xFF, 0xFE, 0xFD, 0xFC, 0xFB, 0xFA],
            r#type: 0,
        };

        let response = check_tx(&platform.platform, &core_rpc, request)
            .expect("handler should return Ok with a consensus error code in the response");

        // Rejected, non-zero code and non-empty info (base64-encoded consensus info).
        assert_ne!(response.code, 0);
        assert!(
            !response.info.is_empty(),
            "expected non-empty response info for consensus error"
        );
        assert_eq!(response.gas_wanted, 0);
    }

    /// Recheck mode (type = 1) should take the same code paths as new, but with
    /// the different label; here we confirm the handler also returns a response
    /// (not an error) for garbage bytes in Recheck mode.
    #[test]
    fn check_tx_garbage_bytes_recheck_returns_response() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let core_rpc = MockCoreRPCLike::new();

        let request = proto::RequestCheckTx {
            witness: vec![],
            tx: vec![0x00, 0x01, 0x02, 0x03],
            r#type: 1, // Recheck
        };

        let response = check_tx(&platform.platform, &core_rpc, request)
            .expect("recheck with garbage bytes should not produce an Err");

        assert_ne!(response.code, 0);
    }

    /// An empty body is a boundary case: depending on decoding, it produces an
    /// `InvalidEncoding` error. The handler should still return Ok with a
    /// rejection code - not propagate an error.
    #[test]
    fn check_tx_empty_tx_body_returns_rejection_code() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        let core_rpc = MockCoreRPCLike::new();

        let request = proto::RequestCheckTx {
            witness: vec![],
            tx: vec![],
            r#type: 0,
        };

        let response = check_tx(&platform.platform, &core_rpc, request)
            .expect("empty tx should not propagate an Err");

        assert_ne!(response.code, 0);
    }

    #[test]
    fn occupied_proof_capacity_reaches_resource_exhausted_status() {
        let platform_version = PlatformVersion::latest();
        let platform = setup_platform();
        set_pool_total_balance(&platform, 1_000_000_000);
        let anchor = [42; 32];
        insert_anchor_into_state(&platform, &anchor);

        let fee = dummy_transfer_fee(1, platform_version);
        let transition = StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
            ShieldedTransferTransitionV0 {
                actions: vec![create_dummy_serialized_action()],
                value_balance: fee,
                anchor,
                proof: vec![0; 100],
                binding_signature: [0; 64],
            },
        ));
        let tx = transition
            .serialize_to_bytes()
            .expect("serialize transition");

        let _held_permit = platform
            .check_tx_proof_verifier
            .try_acquire(usize::MAX)
            .expect("occupy proof capacity");
        let error = check_tx(
            &platform.platform,
            &MockCoreRPCLike::new(),
            proto::RequestCheckTx {
                tx,
                r#type: 0,
                witness: vec![],
            },
        )
        .expect_err("handler must propagate retryable proof backpressure");
        let status = error_into_status(error);

        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
    }

    fn build_dummy_shield_from_identity_tx(
        platform: &mut TempPlatform<MockCoreRPCLike>,
        platform_version: &PlatformVersion,
    ) -> Vec<u8> {
        let mut rng = StdRng::seed_from_u64(6991);
        let mut signer = SimpleSigner::default();
        let (auth_key, auth_priv) =
            IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                0,
                &mut rng,
                platform_version,
            )
            .expect("auth key");
        let (transfer_key, transfer_priv) = IdentityPublicKey::random_key_with_known_attributes(
            1,
            &mut rng,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
            None,
            platform_version,
        )
        .expect("transfer key");
        signer.add_identity_public_key(auth_key.clone(), auth_priv);
        signer.add_identity_public_key(transfer_key.clone(), transfer_priv);
        let mut public_keys = BTreeMap::new();
        public_keys.insert(auth_key.id(), auth_key);
        public_keys.insert(transfer_key.id(), transfer_key);

        let identity: Identity = IdentityV0 {
            id: [91u8; 32].into(),
            revision: 0,
            balance: dash_to_credits!(1.0),
            public_keys,
        }
        .into();

        platform
            .drive
            .add_to_system_credits(identity.balance(), None, platform_version)
            .expect("system credits");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("add identity");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let transition = runtime
            .block_on(
                ShieldFromIdentityTransition::try_from_bundle_with_identity_signer(
                    &identity,
                    1_000,
                    vec![create_dummy_serialized_action()],
                    [42u8; 32],
                    vec![7u8; 100],
                    [0u8; 64],
                    0,
                    &signer,
                    None,
                    1,
                    platform_version,
                ),
            )
            .expect("signed shield from identity transition");
        transition
            .serialize_to_bytes()
            .expect("serialize transition")
    }

    #[test]
    fn should_return_a_cooldown_as_a_status_and_never_a_response_code() {
        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        let tx = build_dummy_shield_from_identity_tx(&mut platform, platform_version);
        let core_rpc = MockCoreRPCLike::new();

        let first = check_tx(
            &platform.platform,
            &core_rpc,
            proto::RequestCheckTx {
                tx: tx.clone(),
                r#type: 0,
                witness: vec![],
            },
        )
        .expect("first check_tx produces consensus error response");
        assert_eq!(first.code, 40902);

        let error = check_tx(
            &platform.platform,
            &core_rpc,
            proto::RequestCheckTx {
                tx,
                r#type: 0,
                witness: vec![],
            },
        )
        .expect_err(
            "cooldown refusal must propagate as Err and never become a ResponseCheckTx code",
        );
        assert!(matches!(
            error,
            Error::Execution(ExecutionError::CheckTxIdentityNonceCooldown { .. })
        ));

        let status = error_into_status(error);
        assert_eq!(status.code(), tonic::Code::ResourceExhausted);
        assert!(
            status.message().contains("retry_after_secs="),
            "expected retry_after_secs in status message, got: {}",
            status.message()
        );
        assert!(
            !status.message().contains("proof"),
            "status message must not contain 'proof', got: {}",
            status.message()
        );
    }

    #[test]
    fn should_count_proof_admission_refusals_by_reason() {
        #[derive(Default)]
        struct TestCounterRecorder {
            counts: Mutex<HashMap<(String, Vec<(String, String)>), u64>>,
        }

        struct TestCounter {
            key: (String, Vec<(String, String)>),
            recorder: Arc<TestCounterRecorder>,
        }

        impl metrics::CounterFn for TestCounter {
            fn increment(&self, value: u64) {
                let mut counts = self.recorder.counts.lock().expect("counts lock");
                *counts.entry(self.key.clone()).or_insert(0) += value;
            }

            fn absolute(&self, value: u64) {
                let mut counts = self.recorder.counts.lock().expect("counts lock");
                counts.insert(self.key.clone(), value);
            }
        }

        struct RecorderHandle(Arc<TestCounterRecorder>);

        impl metrics::Recorder for RecorderHandle {
            fn describe_counter(
                &self,
                _key: metrics::KeyName,
                _unit: Option<metrics::Unit>,
                _description: metrics::SharedString,
            ) {
            }

            fn describe_gauge(
                &self,
                _key: metrics::KeyName,
                _unit: Option<metrics::Unit>,
                _description: metrics::SharedString,
            ) {
            }

            fn describe_histogram(
                &self,
                _key: metrics::KeyName,
                _unit: Option<metrics::Unit>,
                _description: metrics::SharedString,
            ) {
            }

            fn register_counter(
                &self,
                key: &metrics::Key,
                _metadata: &metrics::Metadata<'_>,
            ) -> metrics::Counter {
                let labels = key
                    .labels()
                    .map(|label| (label.key().to_string(), label.value().to_string()))
                    .collect();
                metrics::Counter::from_arc(Arc::new(TestCounter {
                    key: (key.name().to_string(), labels),
                    recorder: Arc::clone(&self.0),
                }))
            }

            fn register_gauge(
                &self,
                _key: &metrics::Key,
                _metadata: &metrics::Metadata<'_>,
            ) -> metrics::Gauge {
                metrics::Gauge::noop()
            }

            fn register_histogram(
                &self,
                _key: &metrics::Key,
                _metadata: &metrics::Metadata<'_>,
            ) -> metrics::Histogram {
                metrics::Histogram::noop()
            }
        }

        let platform_version = PlatformVersion::latest();
        let mut platform = setup_platform();
        set_pool_total_balance(&platform, 1_000_000_000);
        let anchor = [42; 32];
        insert_anchor_into_state(&platform, &anchor);
        let shield_tx = build_dummy_shield_from_identity_tx(&mut platform, platform_version);

        let fee = dummy_transfer_fee(1, platform_version);
        let transfer_tx = StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
            ShieldedTransferTransitionV0 {
                actions: vec![create_dummy_serialized_action()],
                value_balance: fee,
                anchor,
                proof: vec![0; 100],
                binding_signature: [0; 64],
            },
        ))
        .serialize_to_bytes()
        .expect("serialize transfer");

        let core_rpc = MockCoreRPCLike::new();
        let state = Arc::new(TestCounterRecorder::default());
        let recorder = RecorderHandle(Arc::clone(&state));

        metrics::with_local_recorder(&recorder, || {
            // Trigger busy refusal by occupying all proof verification capacity.
            let held = platform
                .check_tx_proof_verifier
                .try_acquire(usize::MAX)
                .expect("occupy capacity");
            let _ = check_tx(
                &platform.platform,
                &core_rpc,
                proto::RequestCheckTx {
                    tx: transfer_tx,
                    r#type: 0,
                    witness: vec![],
                },
            )
            .expect_err("busy refusal");
            drop(held);

            // Trigger cooldown refusal via repeated ShieldFromIdentity at the same nonce.
            let first = check_tx(
                &platform.platform,
                &core_rpc,
                proto::RequestCheckTx {
                    tx: shield_tx.clone(),
                    r#type: 0,
                    witness: vec![],
                },
            )
            .expect("first attempt produces consensus error");
            assert_eq!(first.code, 40902);
            let _ = check_tx(
                &platform.platform,
                &core_rpc,
                proto::RequestCheckTx {
                    tx: shield_tx,
                    r#type: 0,
                    witness: vec![],
                },
            )
            .expect_err("cooldown refusal");
        });

        let counts = state.counts.lock().expect("counts lock");
        let busy_key = (
            "check_tx_proof_admission_refusals_total".to_string(),
            vec![("reason".to_string(), "busy".to_string())],
        );
        let cooldown_key = (
            "check_tx_proof_admission_refusals_total".to_string(),
            vec![("reason".to_string(), "cooldown".to_string())],
        );
        assert_eq!(counts.get(&busy_key).copied(), Some(1));
        assert_eq!(counts.get(&cooldown_key).copied(), Some(1));
    }
}
