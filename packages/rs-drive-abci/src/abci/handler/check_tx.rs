use crate::abci::handler::error::consensus::AbciResponseInfoGetter;
use crate::abci::handler::error::HandlerError;
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::check_tx::{CheckTxInput, CheckTxResult};
use crate::execution::engine::order_rules::{Length, Standing};
use crate::metrics::{
    abci_request_duration, check_tx_proof_admission_refused, HistogramTiming,
    LABEL_ABCI_RESPONSE_CODE, LABEL_CHECK_TX_MODE, LABEL_STATE_TRANSITION_NAME,
};
use crate::platform_types::platform::{CommittedStateWait, Platform, PlatformRef};
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::CoreRPCLike;
use dpp::consensus::basic::state_transition::{
    StateTransitionMaxExpiringTreesExceededError, StateTransitionMaxExpiringWeightExceededError,
    StateTransitionTakesTooLongError,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::state::identity::IdentityInsufficientBalanceError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::ConsensusError;
use dpp::fee::SignedCredits;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::util::hash::hash_single;
use metrics::Label;
use std::time::Duration;
use tenderdash_abci::proto::abci as proto;

/// The priority of transactions that nobody might pay for. The others have none so low.
const AFTER_ALL_OTHERS: i64 = i64::MIN;

/// The priority of those that few orders have room for, however long they are waited for. It is just
/// above the one of those that nobody might pay for.
const FOR_FEW_ORDERS: i64 = i64::MIN + 1;

/// How long a check waits for the platform state and the committed Drive state to be of the same
/// block: a quarter of a second over all its runs, without the time of the runs.
const COMMITTED_STATE_WAIT: CommittedStateWait = CommittedStateWait {
    interval: Duration::from_millis(1),
    max_waits: 250,
};

/// Checks a transaction with the state of one committed block, as queries read it. A node that has
/// no such state in time answers with an error and not with a refusal, so that the transaction can
/// be sent again.
pub fn check_tx<C>(
    platform: &Platform<C>,
    core_rpc: &C,
    request: proto::RequestCheckTx,
) -> Result<proto::ResponseCheckTx, Error>
where
    C: CoreRPCLike,
{
    let mut timer = abci_request_duration("check_tx");

    let proto::RequestCheckTx {
        tx,
        r#type,
        witness,
    } = request;

    let raw = RawStateTransition {
        transaction: tx,
        witness: Some(witness),
    };

    let checked = with_committed_state(platform, |platform_state| {
        check_tx_with_state(platform, platform_state, core_rpc, &raw, r#type)
    })?;
    checked.report(r#type, &mut timer);
    Ok(checked.response)
}

/// What one run of a check answers. Only the last run is the answer to the request, so the request
/// reports it and not the run.
#[derive(Clone)]
struct Checked {
    response: proto::ResponseCheckTx,
    /// The result and the first error. There is none when the check itself failed.
    found: Option<(CheckTxResult, Option<ConsensusError>)>,
}

impl Checked {
    fn report(&self, r#type: i32, timer: &mut HistogramTiming) {
        let Some((check_tx_result, error)) = &self.found else {
            return;
        };
        let code = self.response.code;
        let state_transition_name = check_tx_result
            .state_transition_name
            .clone()
            .unwrap_or_else(|| "Unknown".to_string());

        if tracing::enabled!(tracing::Level::TRACE) {
            let message = match (r#type, error) {
                (0, None) => "added to mempool".to_string(),
                (_, None) => "kept in mempool after re-check".to_string(),
                (0, Some(error)) => format!("rejected with code {code} due to error: {error}"),
                (_, Some(error)) => format!(
                    "removed from mempool with code {code} after re-check due to error: {error}"
                ),
            };
            let st_hash = check_tx_result
                .state_transition_hash
                .map(hex::encode)
                .unwrap_or_default();

            tracing::trace!(
                ?check_tx_result,
                ?error,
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
    }
}

fn with_committed_state<C>(
    platform: &Platform<C>,
    mut check: impl FnMut(&PlatformState) -> Result<Checked, Error>,
) -> Result<Checked, Error> {
    let invalid_proof = invalid_shielded_proof_code();
    let mut refusal: Option<Checked> = None;
    platform
        .read_committed_state(COMMITTED_STATE_WAIT, |platform_state| {
            let checked = check(platform_state);
            match (&checked, &refusal) {
                // No proof for the same identity nonce is verified again for a while, so the run that
                // found it invalid has the answer. A pool that held too little has the same code,
                // and meets this only after another transaction with the same nonce.
                (
                    Err(Error::Execution(ExecutionError::CheckTxIdentityNonceCooldown { .. })),
                    Some(refusal),
                ) => Ok(refusal.clone()),
                (Ok(found), _) => {
                    refusal = (found.response.code == invalid_proof).then(|| found.clone());
                    checked
                }
                _ => checked,
            }
        })
        .map_err(|error| {
            tracing::debug!(
                ?error,
                "check tx found no platform state of the committed block"
            );
            Error::Execution(ExecutionError::CheckTxStateNotCommitted)
        })?
}

fn invalid_shielded_proof_code() -> u32 {
    ConsensusError::from(InvalidShieldedProofError::new(String::new())).code()
}

fn check_tx_with_state<C>(
    platform: &Platform<C>,
    platform_state: &PlatformState,
    core_rpc: &C,
    raw: &RawStateTransition,
    r#type: i32,
) -> Result<Checked, Error>
where
    C: CoreRPCLike,
{
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: platform_state,
        config: &platform.config,
        core_rpc,
    };

    let platform_version = platform_state.current_platform_version()?;

    let validation_result = platform.check_tx(
        CheckTxInput::Pair(raw),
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
                    Some(_) => platform.length(raw, platform_version)?,
                    None => Length::Usual,
                };
                if let Some(bill) = &mut bill {
                    if let Length::Long { has_many_trees, .. } = length {
                        bill.is_long = true;
                        bill.has_many_trees = has_many_trees;
                    }
                }
                let height = platform_state.last_committed_block_height();
                let standing =
                    platform.standing(&raw.transaction, bill, height, platform_version)?;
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
                    (
                        Length::Long {
                            cost_us, usual_us, ..
                        },
                        Standing::Refused(None),
                    ) => {
                        errors.push(StateTransitionTakesTooLongError::new(cost_us, usual_us).into())
                    }
                    // Found long at an earlier check.
                    (Length::Usual, Standing::Refused(None)) => priority = AFTER_ALL_OTHERS,
                    (_, Standing::Funded) => {}
                    (_, Standing::Long) => priority = FOR_FEW_ORDERS,
                    (_, Standing::Doubtful) => priority = AFTER_ALL_OTHERS,
                }
            }

            let first_consensus_error = errors.into_iter().next();

            let (code, info) = if let Some(consensus_error) = &first_consensus_error {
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

            Ok(Checked {
                response: proto::ResponseCheckTx {
                    code,
                    data: vec![],
                    info,
                    gas_wanted: gas_wanted as SignedCredits,
                    codespace: "".to_string(),
                    sender: first_unique_identifier,
                    priority,
                },
                found: Some((check_tx_result, first_consensus_error)),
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

            Ok(Checked {
                response: proto::ResponseCheckTx {
                    code: handler_error.code(),
                    data: vec![],
                    info: handler_error.response_info()?,
                    gas_wanted: 0 as SignedCredits,
                    codespace: "".to_string(),
                    sender: "".to_string(),
                    priority: 0,
                },
                found: None,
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
    use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::dash_to_credits;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::document::{Document, DocumentV0};
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::Value;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::BatchTransition;
    use dpp::state_transition::shield_from_identity_transition::methods::ShieldFromIdentityTransitionMethodsV0;
    use dpp::state_transition::shield_from_identity_transition::ShieldFromIdentityTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::state_transition::StateTransition;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use metrics_exporter_prometheus::PrometheusBuilder;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use simple_signer::signer::SimpleSigner;
    use std::collections::{BTreeMap, HashMap};
    use std::sync::atomic::Ordering;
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

    /// An `indexOnly` type stores no document to read by id, and up to protocol version 15 the
    /// replace of one fails on that read. Clients tell this failure from a refusal by the code,
    /// the missing consensus error and the message in `info`, so all three are pinned.
    #[tokio::test]
    async fn should_answer_a_replace_of_an_index_only_document_with_code_13_at_protocol_version_15()
    {
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .set_genesis_state();
        let mut rng = StdRng::seed_from_u64(1515);
        let (key, private_key) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key_with_rng(
                0,
                &mut rng,
                platform_version,
            )
            .expect("critical key");
        let mut signer = SimpleSigner::default();
        signer.add_identity_public_key(key.clone(), private_key);
        let identity: Identity = IdentityV0 {
            id: [92u8; 32].into(),
            revision: 0,
            balance: dash_to_credits!(1.0),
            public_keys: BTreeMap::from([(key.id(), key.clone())]),
        }
        .into();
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

        let contract = load_system_data_contract(SystemDataContract::AppConnect, platform_version)
            .expect("app-connect contract");
        let response = Document::V0(DocumentV0 {
            id: [93u8; 32].into(),
            owner_id: identity.id(),
            properties: BTreeMap::from([
                (
                    "appEphemeralPubKeyHash".to_string(),
                    Value::Bytes(vec![0x5A; 20]),
                ),
                (
                    "walletEphemeralPubKey".to_string(),
                    Value::Bytes(vec![0x7E; 33]),
                ),
                ("encryptedPayload".to_string(), Value::Bytes(vec![0xC7; 92])),
            ]),
            revision: Some(2),
            ..Default::default()
        });
        let tx = BatchTransition::new_document_replacement_transition_from_document(
            response,
            contract
                .document_type_for_name("loginKeyResponse")
                .expect("loginKeyResponse type"),
            &key,
            1,
            0,
            None,
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("replace transition")
        .serialize_to_bytes()
        .expect("serialize transition");

        for check_tx_type in [0, 1] {
            let response = check_tx(
                &platform.platform,
                &MockCoreRPCLike::new(),
                proto::RequestCheckTx {
                    tx: tx.clone(),
                    r#type: check_tx_type,
                    witness: vec![],
                },
            )
            .expect("the failure is answered with a response");
            assert_eq!(response.code, 13);
            assert!(response.data.is_empty());
            // CBOR of {"message": "storage: query: unsupported error: indexOnly documents cannot
            // be fetched by id: there is no primary-key tree; query through one of the type's
            // indexes"}
            assert_eq!(
                response.info,
                "oWdtZXNzYWdleJVzdG9yYWdlOiBxdWVyeTogdW5zdXBwb3J0ZWQgZXJyb3I6IGluZGV4T25seSBkb2N1\
                 bWVudHMgY2Fubm90IGJlIGZldGNoZWQgYnkgaWQ6IHRoZXJlIGlzIG5vIHByaW1hcnkta2V5IHRyZWU7\
                 IHF1ZXJ5IHRocm91Z2ggb25lIG9mIHRoZSB0eXBlJ3MgaW5kZXhlcw=="
            );
        }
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
    fn should_refuse_an_invalid_proof_when_a_block_is_committed_during_its_verification() {
        let mut platform = setup_platform();
        let raw = RawStateTransition {
            transaction: build_dummy_shield_from_identity_tx(
                &mut platform,
                PlatformVersion::latest(),
            ),
            witness: None,
        };
        let core_rpc = MockCoreRPCLike::new();
        let mut checks = 0;

        let checked = with_committed_state(&platform.platform, |platform_state| {
            checks += 1;
            let checked =
                check_tx_with_state(&platform.platform, platform_state, &core_rpc, &raw, 0);
            if checks == 1 {
                let height = platform_state.last_committed_block_height() + 1;
                fast_forward_to_block(&platform, 1_000, height, 42, 0, false);
            }
            checked
        })
        .expect("a refusal");

        assert_eq!(checked.response.code, invalid_shielded_proof_code());
        assert_eq!(checks, 2);
    }

    /// A pool that holds too little is refused with the code of an invalid proof.
    #[test]
    fn should_check_again_what_a_block_may_have_made_valid() {
        let platform = setup_platform();
        // Each run but the last ends after another block
        let answer = |runs: Vec<Result<u32, ExecutionError>>| {
            let mut runs = runs.into_iter();
            let checked = with_committed_state(&platform.platform, |platform_state| {
                let run = runs.next().expect("another run");
                if runs.len() > 0 {
                    let height = platform_state.last_committed_block_height() + 1;
                    fast_forward_to_block(&platform, 1_000, height, 42, 0, false);
                }
                let response = |code| proto::ResponseCheckTx {
                    code,
                    ..Default::default()
                };
                run.map_err(Error::Execution).map(|code| Checked {
                    response: response(code),
                    found: None,
                })
            });
            checked.map(|checked| checked.response.code)
        };
        let invalid = invalid_shielded_proof_code();
        let busy = || Err(ExecutionError::CheckTxProofVerificationBusy);
        let cooldown = || {
            Err(ExecutionError::CheckTxIdentityNonceCooldown {
                retry_after_secs: 60,
                started: 1,
                previously_verified: false,
            })
        };
        let is_busy = |answer| {
            matches!(
                answer,
                Err(Error::Execution(
                    ExecutionError::CheckTxProofVerificationBusy
                ))
            )
        };

        assert!(matches!(answer(vec![Ok(invalid), Ok(0)]), Ok(0)));
        assert!(is_busy(answer(vec![Ok(invalid), busy()])));
        assert!(matches!(answer(vec![Ok(invalid), cooldown()]), Ok(code) if code == invalid));
        assert!(answer(vec![Ok(invalid), Ok(0), cooldown()]).is_err());
    }

    #[test]
    fn should_time_a_request_once_and_with_its_wait() {
        let platform = setup_platform();
        let request = || proto::RequestCheckTx {
            tx: vec![0xFF],
            r#type: 0,
            witness: vec![],
        };
        let timed = |is_committed: bool| {
            let height = platform.state.load().last_committed_block_height() + 1;
            fast_forward_to_block(&platform, 1_000, height, 42, 0, false);
            if !is_committed {
                platform
                    .committed_block_height_guard
                    .store(height - 1, Ordering::Relaxed);
            }
            let recorder = PrometheusBuilder::new().build_recorder();
            let answer = metrics::with_local_recorder(&recorder, || {
                check_tx(&platform.platform, &platform.core_rpc, request())
            });
            (answer, recorder.handle().render())
        };
        let value = |rendered: &str, name: &str| -> f64 {
            let lines: Vec<_> = rendered
                .lines()
                .filter(|line| line.starts_with(name))
                .collect();
            let [line] = lines[..] else {
                panic!("not one series: {lines:?}");
            };
            let (_, value) = line.rsplit_once(' ').expect("a value");
            value.parse().expect("a number")
        };

        let (answer, rendered) = timed(true);
        let code = answer.expect("a refusal").code;
        assert_eq!(value(&rendered, "abci_request_duration_seconds_count"), 1.0);
        assert!(rendered.contains(&format!("\"{code}\"")), "{rendered}");

        let (answer, rendered) = timed(false);
        answer.expect_err("the block is not committed");
        assert_eq!(value(&rendered, "abci_request_duration_seconds_count"), 1.0);
        assert!(value(&rendered, "abci_request_duration_seconds_sum") >= 0.25);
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
