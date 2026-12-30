use crate::error::{WasmSdkError, WasmSdkErrorKind};
use crate::sdk::WasmSdk;
use dapi_grpc::platform::v0::{
    get_recent_state_transition_status_request::{
        GetRecentStateTransitionStatusRequestV0, Version as StatusRequestVersion,
    },
    get_recent_state_transition_status_response::{
        get_recent_state_transition_status_response_v0::{Pending, Status as NodeStatus},
        GetRecentStateTransitionStatusResponseV0, Version as StatusResponseVersion,
    },
    wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::Result as WaitResult, Version,
    },
    BroadcastStateTransitionRequest, BroadcastStateTransitionResponse,
    GetRecentStateTransitionStatusRequest, GetRecentStateTransitionStatusResponse, Proof,
    WaitForStateTransitionResultRequest, WaitForStateTransitionResultResponse,
};
use dapi_grpc::tonic::metadata::MetadataValue;
use dapi_grpc::tonic::{Code, Status};
use dapi_grpc::Message;
use dash_sdk::dpp::block::extended_epoch_info::{v0::ExtendedEpochInfoV0, ExtendedEpochInfo};
use dash_sdk::dpp::dashcore::Network;
use dash_sdk::dpp::data_contract::{DataContract, TokenConfiguration};
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::platform_value::string_encoding::{encode, Encoding};
use dash_sdk::dpp::platform_value::{platform_value, Identifier, Value};
use dash_sdk::dpp::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted;
use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dash_sdk::dpp::state_transition::proof_result::{
    EntryState, StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::transition::broadcast::{default_wait_request, BroadcastStateTransition};
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::transition::identity_intent::IdentityTransitionIntent;
use dash_sdk::platform::types::epoch::EpochQuery;
use dash_sdk::platform::ContextProvider;
use dash_sdk::platform::LimitQuery;
use dash_sdk::{error::ContextProviderError, Error as SdkError, SdkBuilder};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use rs_dapi_client::mock::MockResult;
use rs_dapi_client::transport::{TransportError, TransportRequest};
use rs_dapi_client::{
    DapiClientError, DumpData, ExecutionError, ExecutionResponse, RequestSettings,
};
use secp256k1::{PublicKey, SecretKey};
use std::path::Path;
use std::sync::Arc;
use wasm_dpp2::state_transitions::proof_result::ProofGuaranteeWasm;
use wasm_dpp2::{
    IdentityPublicKeyWasm, IdentitySignerWasm, RawStateTransitionWasm, StateTransitionWasm,
};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Vectors {
    fixture_format_version: u32,
    protocol_version: u32,
    generator: String,
    inputs: Inputs,
    quorum_public_key: Vec<u8>,
    contract_bytes: Vec<u8>,
    snapshot: Case,
    execution: Case,
    pair: PairCase,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    height: u64,
    time_ms: u64,
    core_chain_locked_height: u32,
}

#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    transition_bytes: Vec<u8>,
    broadcast_request_bytes: Vec<u8>,
    wait_request_bytes: Vec<u8>,
    response: WaitForStateTransitionResultResponse,
    response_bytes: Vec<u8>,
    state_root: Vec<u8>,
}

/// The document create of `execution`, answered with the state of its keys at the block
/// before the one that ran it, and once with that state signed over a root its proof does not
/// have.
#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PairCase {
    transition_bytes: Vec<u8>,
    broadcast_request_bytes: Vec<u8>,
    wait_request_bytes: Vec<u8>,
    response: WaitForStateTransitionResultResponse,
    response_bytes: Vec<u8>,
    state_root: Vec<u8>,
    state_root_before: Vec<u8>,
    tampered_response_bytes: Vec<u8>,
}

/// Which recorded answer a fixture replays.
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    /// An unban whose proof shows only the affected state.
    Snapshot,
    /// A document create whose proof shows it executed.
    Execution,
    /// The document create with the verified state before its block.
    Pair,
    /// The document create with a state before its block that does not verify.
    TamperedPair,
}

fn vectors() -> Vectors {
    let vectors: Vectors = serde_json::from_str(include_str!(
        "../../tests/fixtures/state-transition-waits/signed-responses.json"
    ))
    .expect("signed wait vectors");
    assert_eq!(vectors.fixture_format_version, 2);
    assert_eq!(
        vectors.protocol_version,
        PlatformVersion::latest().protocol_version
    );
    assert_eq!(
        vectors.generator,
        "packages/rs-drive-abci/examples/generate_wasm_state_transition_wait_vectors.rs"
    );
    vectors
}

struct Provider {
    contract: Arc<DataContract>,
    quorum_key: [u8; 48],
}

impl ContextProvider for Provider {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok((*id == Identifier::new([0x41; 32])).then(|| self.contract.clone()))
    }

    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        quorum_type: u32,
        quorum_hash: [u8; 32],
        core_chain_locked_height: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        assert_eq!(quorum_type, 106);
        assert_eq!(quorum_hash, [0x46; 32]);
        assert_eq!(core_chain_locked_height, 1);
        Ok(self.quorum_key)
    }

    fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
        Ok(1)
    }
}

enum Failure {
    None,
    Broadcast,
    Wait,
}

struct Setup {
    sdk: WasmSdk,
    transition: StateTransition,
    broadcast: BroadcastStateTransitionRequest,
    wait: WaitForStateTransitionResultRequest,
    _directory: tempfile::TempDir,
}

fn dump<R: TransportRequest>(directory: &Path, request: &R, result: MockResult<R>) {
    let data = DumpData::new(request, &result);
    data.save(&directory.join(data.filename().expect("request filename")))
        .expect("raw transport expectation");
}

fn transport_failure() -> ExecutionError<DapiClientError> {
    ExecutionError {
        possibly_accepted: false,
        inner: DapiClientError::Transport(TransportError::Grpc(Status::new(
            Code::InvalidArgument,
            "request refused",
        ))),
        retries: 0,
        address: Some("http://127.0.0.1:9000".parse().expect("transport address")),
    }
}

fn transfer_fixture() -> (StateTransition, IdentityPublicKeyWasm, IdentitySignerWasm) {
    let secret = [43; 32];
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: 17,
        purpose: Purpose::TRANSFER,
        security_level: SecurityLevel::CRITICAL,
        contract_bounds: None,
        key_type: KeyType::ECDSA_SECP256K1,
        read_only: false,
        data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(secret).unwrap())
            .serialize()
            .to_vec()
            .into(),
        disabled_at: None,
    }
    .into();
    let key = IdentityPublicKeyWasm::from(key);
    let mut signer = IdentitySignerWasm::default();
    signer.add_identity_key(&key, secret.to_vec()).unwrap();
    let transition = IdentityCreditTransferTransitionV0 {
        identity_id: Identifier::new([2; 32]),
        recipient_id: Identifier::new([4; 32]),
        nonce: 1,
        amount: 1_000_000,
        ..Default::default()
    }
    .into();
    (transition, key, signer)
}

/// DAPI's answer when Drive failed to evaluate the CheckTx of the bytes just sent.
fn failed_check_tx(text: &str) -> Status {
    let cbor = |value: Value| value.to_cbor_buffer().expect("encode CBOR");
    let info = encode(
        &cbor(platform_value!({ "message": text })),
        Encoding::Base64,
    );
    let mut status = Status::internal("drive failed");
    status
        .metadata_mut()
        .insert("code", "13".parse().expect("header value"));
    status.metadata_mut().insert_bin(
        "drive-error-data-bin",
        MetadataValue::from_bytes(&cbor(platform_value!({ "code": 13, "message": info }))),
    );
    status
}

/// Every call reports a failed CheckTx as the same kind, the ones that put and wait included:
/// they convert the SDK error as it is.
#[test]
fn should_report_a_failed_check_tx_as_a_drive_internal_error_from_any_call() {
    let text = "storage: identity: critical balance overflow error";
    let failure = SdkError::from(DapiClientError::Transport(TransportError::Grpc(
        failed_check_tx(text),
    )));

    let error = WasmSdkError::from(failure);

    assert_eq!(error.kind(), WasmSdkErrorKind::DriveInternalError);
    assert!(
        error.message().contains("reconcile the original operation"),
        "{}",
        error.message()
    );
    assert!(error.message().ends_with(text), "{}", error.message());
    assert!(!error.is_retriable());
}

/// A failed CheckTx ends the call with Drive's error and asks for no result. It is one node's
/// word, so the error says the outcome is unconfirmed.
#[tokio::test(flavor = "multi_thread")]
async fn should_return_a_failed_check_tx_without_sending_a_wait() {
    let text = "storage: identity: critical balance overflow error";
    let (transition, key, signer) = transfer_fixture();
    let version = PlatformVersion::latest();
    let intent = IdentityTransitionIntent::sign(transition, &key.into(), &signer, None, version)
        .await
        .unwrap();
    let raw = intent.first_attempt();
    let broadcast = raw.broadcast_request_for_state_transition().unwrap();
    let wait = default_wait_request(raw.id(), version);
    let address = "http://127.0.0.1:9000"
        .parse::<rs_dapi_client::Address>()
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    // The mock runs no retry loop, so the transport's reading of this one answer is the
    // history of the call.
    let failure = TransportError::Grpc(failed_check_tx(text));
    dump(
        directory.path(),
        &broadcast,
        Err(ExecutionError {
            possibly_accepted: broadcast.classify_error(&failure).possibly_accepted,
            inner: DapiClientError::Transport(failure),
            retries: 0,
            address: Some(address.clone()),
        }),
    );
    dump(
        directory.path(),
        &wait,
        Ok(ExecutionResponse {
            inner: WaitForStateTransitionResultResponse::default(),
            retries: 0,
            address,
        }),
    );
    let mut inner = SdkBuilder::new_mock()
        .with_version(version)
        .with_dump_dir(directory.path())
        .build()
        .unwrap();
    let client = WasmSdk::new_for_testing(inner.clone(), None);

    let error = client
        .broadcast_raw_state_transition_and_wait(
            &RawStateTransitionWasm::from(raw.clone()),
            Some(ProofGuaranteeWasm::AffectedState),
            None,
        )
        .await
        .err()
        .expect("the broadcast fails");

    assert_eq!(error.kind(), WasmSdkErrorKind::DriveInternalError);
    assert!(
        error.message().contains("reconcile it before submitting"),
        "{}",
        error.message()
    );
    assert!(error.message().ends_with(text), "{}", error.message());
    assert!(!error.is_retriable());
    assert_eq!(inner.mock().request_count(&broadcast).await, 1);
    assert_eq!(inner.mock().request_count(&wait).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_discover_split_codec_before_preparing_a_raw_wait() {
    let (transition, key, signer) = transfer_fixture();
    let discovered = PlatformVersion::latest();
    let intent = IdentityTransitionIntent::sign(transition, &key.into(), &signer, None, discovered)
        .await
        .unwrap();
    let raw = intent.first_attempt();
    let broadcast = raw.broadcast_request_for_state_transition().unwrap();
    // The wait the SDK sends once it has discovered the version
    let wait = default_wait_request(raw.id(), discovered);
    let directory = tempfile::tempdir().unwrap();
    let address = "http://127.0.0.1:9000"
        .parse::<rs_dapi_client::Address>()
        .unwrap();
    dump(
        directory.path(),
        &broadcast,
        Ok(ExecutionResponse {
            inner: BroadcastStateTransitionResponse::default(),
            retries: 0,
            address: address.clone(),
        }),
    );
    dump(
        directory.path(),
        &wait,
        Ok(ExecutionResponse {
            inner: WaitForStateTransitionResultResponse::default(),
            retries: 0,
            address,
        }),
    );
    let raw = RawStateTransitionWasm::from(raw.clone());
    for combined in [false, true] {
        let mut inner = SdkBuilder::new_mock()
            .with_initial_version(PlatformVersion::get(15).unwrap())
            .with_dump_dir(directory.path())
            .build()
            .unwrap();
        assert!(inner
            .version()
            .dpp
            .state_transition_serialization_versions
            .split_form
            .is_none());
        let protocol_version = discovered.protocol_version;
        inner.mock().set_response_protocol_version(protocol_version);
        inner
            .mock()
            .expect_fetch(
                LimitQuery {
                    query: EpochQuery::genesis(),
                    limit: Some(1),
                    start_info: None,
                },
                Some(ExtendedEpochInfo::from(ExtendedEpochInfoV0 {
                    index: 0,
                    first_block_time: 0,
                    first_block_height: 0,
                    first_core_block_height: 0,
                    fee_multiplier_permille: 0,
                    protocol_version,
                })),
            )
            .await
            .unwrap();
        let client = WasmSdk::new_for_testing(inner.clone(), None);
        let guarantee = Some(ProofGuaranteeWasm::AffectedState);
        let result = if combined {
            client
                .broadcast_raw_state_transition_and_wait(&raw, guarantee, None)
                .await
        } else {
            client
                .wait_for_raw_state_transition(&raw, guarantee, None)
                .await
        };
        // The empty wait response fails after discovery and dispatch.
        assert!(result.is_err());
        assert_eq!(inner.protocol_version_number(), protocol_version);
        assert_eq!(inner.mock().request_count(&wait).await, 1);
        assert_eq!(
            inner.mock().request_count(&broadcast).await,
            usize::from(combined)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_broadcast_the_retained_pair_and_look_up_receipts_by_transaction_id() {
    let version = &TEST_PLATFORM_V8;
    let (transition, key, signer) = transfer_fixture();
    let directory = tempfile::tempdir().unwrap();
    for (limit, has_witness) in [(0, false), (1024, true)] {
        let expected = IdentityTransitionIntent::sign(
            transition.clone(),
            &key.clone().into(),
            &signer,
            Some(limit),
            version,
        )
        .await
        .unwrap();
        let expected = expected.first_attempt();
        assert_eq!(expected.witness.is_some(), has_witness);
        let broadcast = BroadcastStateTransitionRequest {
            state_transition: expected.transaction.clone(),
            witness: expected.witness.clone().unwrap_or_default(),
        };
        dump(
            directory.path(),
            &broadcast,
            Ok(ExecutionResponse {
                inner: BroadcastStateTransitionResponse::default(),
                address: "http://127.0.0.1:9000".parse().unwrap(),
                retries: 0,
            }),
        );
        let status = GetRecentStateTransitionStatusRequest {
            version: Some(StatusRequestVersion::V0(
                GetRecentStateTransitionStatusRequestV0 {
                    state_transition_hash: expected.id().to_vec(),
                },
            )),
        };
        dump(
            directory.path(),
            &status,
            Ok(ExecutionResponse {
                inner: GetRecentStateTransitionStatusResponse {
                    version: Some(StatusResponseVersion::V0(
                        GetRecentStateTransitionStatusResponseV0 {
                            status: Some(NodeStatus::Pending(Pending {})),
                            metadata: None,
                        },
                    )),
                },
                address: "http://127.0.0.1:9000".parse().unwrap(),
                retries: 0,
            }),
        );
        let inner = SdkBuilder::new_mock()
            .with_version(version)
            .with_dump_dir(directory.path())
            .build()
            .unwrap();
        let sdk = WasmSdk::new_for_testing(inner, None);
        let intent = sdk
            .sign_identity_transition(&transition.clone().into(), &key, &signer, Some(limit))
            .await
            .unwrap();
        let raw = intent.first_attempt();
        assert_eq!(raw.as_ref(), expected);
        assert_eq!(intent.current_attempt().as_ref(), expected);
        sdk.broadcast_raw_state_transition(&raw, None)
            .await
            .unwrap();
        let transaction_only = RawStateTransitionWasm::new(raw.transaction(), None);
        assert!(sdk
            .verified_transition_receipt(&transaction_only, None)
            .await
            .unwrap()
            .is_none());
        let mut inner = sdk.as_ref().clone();
        let mock = inner.mock();
        assert_eq!(mock.request_count(&broadcast).await, 1);
        assert_eq!(mock.request_count(&status).await, 1);
    }
}

fn fixture(execution_proved: bool, failure: Failure, mutate: impl FnOnce(&mut Proof)) -> Setup {
    let answer = if execution_proved {
        Answer::Execution
    } else {
        Answer::Snapshot
    };
    fixture_of(answer, failure, mutate)
}

fn fixture_of(answer: Answer, failure: Failure, mutate: impl FnOnce(&mut Proof)) -> Setup {
    let vectors = vectors();
    let pv = PlatformVersion::latest();
    let contract =
        DataContract::versioned_deserialize_untrusted(&vectors.contract_bytes, false, pv)
            .expect("fixture contract");
    let mut inner = SdkBuilder::new_mock()
        .with_version(pv)
        .with_network(Network::Testnet)
        .with_context_provider(Provider {
            contract: Arc::new(contract),
            quorum_key: vectors
                .quorum_public_key
                .try_into()
                .expect("quorum public key"),
        })
        .with_time_tolerance(None)
        .with_settings(RequestSettings {
            retries: Some(0),
            ..Default::default()
        })
        .build()
        .expect("mock SDK");
    let case = match answer {
        Answer::Snapshot => vectors.snapshot,
        Answer::Execution => vectors.execution,
        Answer::Pair | Answer::TamperedPair => {
            let pair = vectors.pair;
            assert_eq!(pair.response.encode_to_vec(), pair.response_bytes);
            assert_eq!(pair.transition_bytes, vectors.execution.transition_bytes);
            assert_eq!(pair.state_root_before.len(), 32);
            assert_ne!(pair.state_root_before, pair.state_root);
            let response = if answer == Answer::TamperedPair {
                WaitForStateTransitionResultResponse::decode(
                    pair.tampered_response_bytes.as_slice(),
                )
                .expect("tampered pair response")
            } else {
                pair.response
            };
            Case {
                transition_bytes: pair.transition_bytes,
                broadcast_request_bytes: pair.broadcast_request_bytes,
                wait_request_bytes: pair.wait_request_bytes,
                response_bytes: response.encode_to_vec(),
                response,
                state_root: pair.state_root,
            }
        }
    };
    assert_eq!(case.state_root.len(), 32);
    assert_eq!(case.response.encode_to_vec(), case.response_bytes);
    let transition = StateTransition::deserialize_from_bytes_untrusted_exact_in_version(
        &case.transition_bytes,
        pv,
    )
    .expect("signed fixture transition");
    let broadcast = transition
        .broadcast_request_for_state_transition()
        .expect("broadcast request");
    // The recorded wait is the one the SDK sends from protocol version 16: version 1, asking
    // for the state before the block
    let wait = default_wait_request(transition.transaction_id().expect("transaction id"), pv);
    assert_eq!(broadcast.encode_to_vec(), case.broadcast_request_bytes);
    assert_eq!(wait.encode_to_vec(), case.wait_request_bytes);
    let mut response = case.response;
    mutate(proof(&mut response));
    let directory = tempfile::TempDir::new().expect("transport fixture directory");
    let broadcast_result: MockResult<BroadcastStateTransitionRequest> = match failure {
        Failure::Broadcast => Err(transport_failure()),
        _ => Ok(ExecutionResponse {
            inner: BroadcastStateTransitionResponse::default(),
            retries: 0,
            address: "http://127.0.0.1:9000".parse().expect("transport address"),
        }),
    };
    dump(directory.path(), &broadcast, broadcast_result);
    let wait_result: MockResult<WaitForStateTransitionResultRequest> = match failure {
        Failure::Wait => Err(transport_failure()),
        _ => Ok(ExecutionResponse {
            inner: response,
            retries: 0,
            address: "http://127.0.0.1:9000".parse().expect("transport address"),
        }),
    };
    dump(directory.path(), &wait, wait_result);
    inner
        .mock()
        .load_expectations_sync(directory.path())
        .expect("raw broadcast and wait responses");
    Setup {
        sdk: WasmSdk::new_for_testing(inner, None),
        transition,
        broadcast,
        wait,
        _directory: directory,
    }
}

fn proof(response: &mut WaitForStateTransitionResultResponse) -> &mut Proof {
    let Version::V1(response) = response.version.as_mut().expect("response version") else {
        panic!("fixture must use V1 wait response");
    };
    match response.result.as_mut().expect("wait result") {
        WaitResult::Proof(proof) => proof,
        _ => panic!("fixture must carry a proof"),
    }
}

async fn assert_counts(setup: &Setup, broadcasts: usize, waits: usize) {
    assert_eq!(
        setup
            .sdk
            .inner_sdk()
            .clone()
            .mock()
            .request_count(&setup.broadcast)
            .await,
        broadcasts
    );
    assert_eq!(
        setup
            .sdk
            .inner_sdk()
            .clone()
            .mock()
            .request_count(&setup.wait)
            .await,
        waits
    );
}

#[tokio::test]
async fn should_authenticate_wait_vectors_before_applying_a_guarantee_policy() {
    for execution in [false, true] {
        let setup = fixture(execution, Failure::None, |_| {});
        let wait = setup
            .transition
            .wait_for_outcome(
                setup.sdk.inner_sdk(),
                StateTransitionProofGuarantee::AffectedState,
                None,
            )
            .await
            .expect("GroveDB proof and quorum signature must authenticate");
        assert_eq!(
            wait.outcome.guarantee(),
            if execution {
                StateTransitionProofGuarantee::ExecutionProved
            } else {
                StateTransitionProofGuarantee::AffectedState
            }
        );
        let metadata = wait.metadata;
        assert_eq!(metadata.height, 100);
        assert_eq!(metadata.height, vectors().inputs.height);
        assert_eq!(metadata.time_ms, vectors().inputs.time_ms);
        assert_eq!(
            metadata.core_chain_locked_height,
            vectors().inputs.core_chain_locked_height
        );
        assert_counts(&setup, 0, 1).await;
    }
}

#[tokio::test]
async fn should_report_execution_not_proved_for_both_strict_snapshot_waits() {
    for combined in [false, true] {
        let setup = fixture(false, Failure::None, |_| {});
        let transition = StateTransitionWasm::from(setup.transition.clone());
        let result = if combined {
            setup.sdk.broadcast_and_wait(&transition, None).await
        } else {
            setup.sdk.wait_for_response(&transition, None).await
        };
        let error = result
            .err()
            .expect("strict wait must refuse an authenticated snapshot");
        assert_eq!(error.kind(), WasmSdkErrorKind::ExecutionNotProved);
        assert_eq!(error.code(), -1);
        assert!(!error.is_retriable());
        assert!(error.message().contains("waitForAffectedState"));
        assert_counts(&setup, usize::from(combined), 1).await;
        assert!(
            !error.message().contains("Failed to broadcast"),
            "a snapshot must not be labelled a broadcast failure: {}",
            error.message()
        );
    }
}

#[tokio::test]
async fn should_preserve_strict_and_affected_state_rust_waits() {
    for execution in [false, true] {
        for combined in [false, true] {
            let setup = fixture(execution, Failure::None, |_| {});
            let strict = if combined {
                setup
                    .transition
                    .broadcast_and_wait::<StateTransitionProofResult>(setup.sdk.inner_sdk(), None)
                    .await
            } else {
                setup
                    .transition
                    .wait_for_response::<StateTransitionProofResult>(setup.sdk.inner_sdk(), None)
                    .await
            };
            if execution {
                strict.expect("execution proof must satisfy a strict wait");
            } else if combined {
                assert!(matches!(
                    strict,
                    Err(SdkError::StateTransitionResultUnconfirmed(cause))
                        if matches!(*cause, SdkError::ExecutionNotProved(_))
                ));
            } else {
                assert!(matches!(strict, Err(SdkError::ExecutionNotProved(_))));
            }
            let setup = fixture(execution, Failure::None, |_| {});
            let affected = if combined {
                setup.transition
                    .broadcast_and_wait_for_affected_state_with_metadata::<StateTransitionProofResult>(setup.sdk.inner_sdk(), None)
                    .await
            } else {
                setup
                    .transition
                    .wait_for_affected_state_with_metadata::<StateTransitionProofResult>(
                        setup.sdk.inner_sdk(),
                        None,
                    )
                    .await
            };
            let (_, metadata) =
                affected.expect("affected-state policy must accept both authenticated guarantees");
            assert_eq!(metadata.height, 100);
            assert_counts(&setup, usize::from(combined), 1).await;
        }
    }
}

#[tokio::test]
async fn should_keep_actual_broadcast_refusals_in_the_broadcast_phase() {
    let setup = fixture(false, Failure::Broadcast, |_| {});
    let error = setup
        .sdk
        .broadcast_and_wait(&StateTransitionWasm::from(setup.transition.clone()), None)
        .await
        .err()
        .expect("broadcast must fail");
    assert_eq!(error.kind(), WasmSdkErrorKind::DapiClientError);
    assert_eq!(error.code(), -1);
    assert!(!error.is_retriable());
    assert!(error.message().starts_with("Failed to broadcast:"));
    assert_counts(&setup, 1, 0).await;
}

async fn assert_wait_failure_phase(affected: bool) {
    let setup = fixture(false, Failure::Wait, |_| {});
    let transition = StateTransitionWasm::from(setup.transition.clone());
    let result = if affected {
        setup
            .sdk
            .broadcast_and_wait_for_affected_state(&transition, None)
            .await
    } else {
        setup.sdk.broadcast_and_wait(&transition, None).await
    };
    let error = result.err().expect("post-send transport must fail");
    assert_eq!(error.kind(), WasmSdkErrorKind::DapiClientError);
    assert_eq!(error.code(), -1);
    assert!(!error.is_retriable());
    assert_counts(&setup, 1, 1).await;
    assert!(
        error
            .message()
            .starts_with("Failed to wait for state transition result:"),
        "post-send failure must identify its wait phase: {}",
        error.message()
    );
}

#[tokio::test]
async fn should_report_strict_wait_failures_after_broadcast() {
    assert_wait_failure_phase(false).await;
}

#[tokio::test]
async fn should_report_affected_state_wait_failures_after_broadcast() {
    assert_wait_failure_phase(true).await;
}

#[tokio::test]
async fn should_reject_invalid_signature_and_structural_proofs_under_both_policies() {
    for invalid_signature in [false, true] {
        for affected in [false, true] {
            let setup = fixture(false, Failure::None, |p| {
                if invalid_signature {
                    let mut other = vectors().execution.response;
                    p.signature = proof(&mut other).signature.clone();
                } else {
                    p.grovedb_proof = vec![0xff];
                }
            });
            let result = if affected {
                setup
                    .transition
                    .wait_for_affected_state::<StateTransitionProofResult>(
                        setup.sdk.inner_sdk(),
                        None,
                    )
                    .await
            } else {
                setup
                    .transition
                    .wait_for_response::<StateTransitionProofResult>(setup.sdk.inner_sdk(), None)
                    .await
            };
            assert!(
                result.is_err(),
                "both policies must require authenticated proofs"
            );
            assert!(
                !matches!(result, Err(SdkError::ExecutionNotProved(_))),
                "invalid proofs must not be relabelled as a guarantee refusal"
            );
            assert_counts(&setup, 0, 1).await;
        }
    }
}

/// A node asked in time answers with the state of the create's keys at block 99 beside the
/// state at block 100, and the receipt of the create in block 100, whose block id the proof of
/// block 100 is signed under and whose header follows the block the other proof names. All
/// three are verified and come back from the wait: the document is absent before its block and
/// present after it.
#[tokio::test]
async fn should_return_the_verified_state_before_the_block_of_a_signed_pair() {
    for require in [
        StateTransitionProofGuarantee::AffectedState,
        StateTransitionProofGuarantee::ExecutionProved,
    ] {
        let setup = fixture_of(Answer::Pair, Failure::None, |_| {});
        let wait = setup
            .transition
            .wait_for_outcome(setup.sdk.inner_sdk(), require, None)
            .await
            .expect("both proofs and both signatures must authenticate");

        assert_eq!(
            wait.outcome.guarantee(),
            StateTransitionProofGuarantee::ExecutionProved
        );
        assert_eq!(wait.metadata.height, 100);
        let receipt = wait
            .receipt
            .expect("the pair comes with the create's receipt");
        assert_eq!((receipt.block_height, receipt.code), (100, 0));
        let StateTransitionProofResult::VerifiedDocuments(after) = wait.outcome.result() else {
            panic!(
                "expected the created document, got {}",
                wait.outcome.result()
            );
        };
        assert!(after.values().all(Option::is_some), "{after:?}");
        let before = wait
            .verified_state_before_block()
            .expect("the answer carries the state before the block");
        assert_eq!(before.metadata.height, 99);
        assert_eq!(before.metadata.chain_id, wait.metadata.chain_id);
        // The owner already held its balance in block 99
        assert_eq!(before.owner_balance, Some(1_000_000));
        let StateTransitionProofResult::VerifiedBatchFinalState(state) = &before.state else {
            panic!(
                "expected the batch's state before its block, got {}",
                before.state
            );
        };
        assert_eq!(state.items.len(), 1);
        assert!(
            state.items[0]
                .entries
                .iter()
                .all(|entry| entry.state == EntryState::Absent),
            "the document is absent before the block that created it: {:?}",
            state.items[0].entries
        );
        assert_counts(&setup, 0, 1).await;
    }
}

/// A state before the block that does not verify, here signed over a root its proof does not
/// have, fails the whole wait under either policy: the verified state after the block is not
/// returned on its own. Its receipt and block ids are an honest node's, so its signature is
/// what fails.
#[tokio::test]
async fn should_fail_the_whole_wait_when_the_state_before_the_block_does_not_verify() {
    for require in [
        StateTransitionProofGuarantee::AffectedState,
        StateTransitionProofGuarantee::ExecutionProved,
    ] {
        let setup = fixture_of(Answer::TamperedPair, Failure::None, |_| {});
        let error = setup
            .transition
            .wait_for_outcome(setup.sdk.inner_sdk(), require, None)
            .await
            .expect_err("a state before the block that does not verify fails the wait");

        let error = match error {
            SdkError::NoAvailableAddressesToRetry(inner) => *inner,
            error => error,
        };
        assert!(
            matches!(
                error,
                SdkError::Proof(
                    drive_proof_verifier::Error::InvalidSignature { .. }
                        | drive_proof_verifier::Error::SignatureVerificationError { .. }
                )
            ),
            "{error:?}"
        );
        assert_counts(&setup, 0, 1).await;
    }
}
