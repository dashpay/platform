//! Real DAPI and SDK retry loops over an in-memory transport, without sockets.

use super::super::broadcast_request::BroadcastRequestForStateTransition;
#[cfg(feature = "mocks")]
use super::tests::document_create;
use super::*;
use crate::error::test_statuses::failed_check_tx;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
#[cfg(feature = "mocks")]
use crate::SdkBuilder;
use dapi_grpc::mock::Mockable;
#[cfg(feature = "mocks")]
use dapi_grpc::platform::v0::wait_for_state_transition_result_request::{
    Version, WaitForStateTransitionResultRequestV0, WaitForStateTransitionResultRequestV1,
};
#[cfg(feature = "mocks")]
use dapi_grpc::platform::v0::WaitForStateTransitionResultRequest;
use dapi_grpc::tonic::metadata::MetadataValue;
use dapi_grpc::tonic::{Code, ConnectError, Status};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness, PlatformAddress};
use dpp::consensus::basic::document::DuplicateDocumentTransitionsWithIdsError;
use dpp::consensus::basic::identity::DuplicatedIdentityPublicKeyIdBasicError;
use dpp::consensus::signature::{IdentityNotFoundError, SignatureError};
use dpp::consensus::ConsensusError;
use dpp::dashcore::signer;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformSerializableWithPlatformVersion;
use dpp::serialization::Signable;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::util::hash::{hash_single, ripemd160_sha256};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use rs_dapi_client::transport::{
    AppliedRequestSettings, BoxFuture, TransportClient, TransportError, TransportRequest,
};
use rs_dapi_client::DapiRequestExecutor;
#[cfg(feature = "mocks")]
use rs_dapi_client::ExecutionResponse;
use rs_dapi_client::{ConnectionPool, DapiClient, DapiClientError, Uri};
use secp256k1::{PublicKey, SecretKey};
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::io;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

const DAPI_PROCESSING_REJECTION: &str = "State Transition processing error. Please report faulty state transition and try to create a new state transition with different hash as a workaround.";

#[derive(Debug)]
pub(in crate::platform::transition) enum Attempt {
    Error(Status),
    Success,
    Stall,
}

struct MemoryClient;

impl TransportClient for MemoryClient {
    fn with_uri(_uri: Uri, _pool: &ConnectionPool) -> Result<Self, TransportError> {
        Ok(Self)
    }

    fn with_uri_and_settings(
        uri: Uri,
        _settings: &AppliedRequestSettings,
        pool: &ConnectionPool,
    ) -> Result<Self, TransportError> {
        Self::with_uri(uri, pool)
    }
}

#[derive(Clone, Debug)]
struct MemoryBroadcast {
    request: BroadcastStateTransitionRequest,
    attempts: Arc<Mutex<VecDeque<Attempt>>>,
    sent: Arc<Mutex<Vec<BroadcastStateTransitionRequest>>>,
}

impl Mockable for MemoryBroadcast {}

impl TransportRequest for MemoryBroadcast {
    type Client = MemoryClient;
    type Response = BroadcastStateTransitionResponse;

    const SETTINGS_OVERRIDES: RequestSettings = RequestSettings::default();

    fn method_name(&self) -> &'static str {
        "broadcastStateTransition"
    }

    fn classify_error(
        &self,
        error: &TransportError,
    ) -> rs_dapi_client::transport::RequestErrorClassification {
        self.request.classify_error(error)
    }

    fn execute_transport<'c>(
        self,
        _client: &'c mut Self::Client,
        _settings: &AppliedRequestSettings,
    ) -> BoxFuture<'c, Result<Self::Response, TransportError>> {
        self.sent.lock().unwrap().push(self.request);
        match self.attempts.lock().unwrap().pop_front().expect("attempt") {
            Attempt::Error(status) => Box::pin(async { Err(TransportError::Grpc(status)) }),
            Attempt::Success => Box::pin(async { Ok(BroadcastStateTransitionResponse {}) }),
            Attempt::Stall => Box::pin(futures::future::pending()),
        }
    }
}

/// Exercises production DAPI and SDK retry loops with only the transport replaced.
pub(in crate::platform::transition) async fn retrying_broadcast(
    transition: &StateTransition,
    attempts: Vec<Attempt>,
    retries: usize,
) -> (Result<(), Error>, Vec<Vec<u8>>, usize) {
    let submission = TransitionSubmission::for_legacy_wait(transition).unwrap();
    let (outcome, sent, executions) = retrying_submission(&submission, attempts, retries).await;
    let expected = transition.broadcast_request_for_state_transition().unwrap();
    assert!(sent.iter().all(|bytes| bytes == &expected.state_transition));
    (outcome, sent, executions)
}

async fn retrying_submission(
    submission: &TransitionSubmission<'_>,
    attempts: Vec<Attempt>,
    retries: usize,
) -> (Result<(), Error>, Vec<Vec<u8>>, usize) {
    retrying_submission_with_banning(submission, attempts, retries, None).await
}

async fn retrying_submission_with_banning(
    submission: &TransitionSubmission<'_>,
    attempts: Vec<Attempt>,
    retries: usize,
    ban_failed_address: Option<bool>,
) -> (Result<(), Error>, Vec<Vec<u8>>, usize) {
    let addresses =
        "http://127.0.0.1:3001,http://127.0.0.1:3002,http://127.0.0.1:3003,http://127.0.0.1:3004"
            .parse::<AddressList>()
            .unwrap();
    let client = DapiClient::new(addresses.clone(), RequestSettings::default());
    let attempts = Arc::new(Mutex::new(VecDeque::from(attempts)));
    let sent = Arc::new(Mutex::new(Vec::new()));
    let mut executions = 0;
    let outcome = broadcast_with_retries(
        submission,
        &addresses,
        RequestSettings {
            retries: Some(retries),
            timeout: Some(Duration::from_millis(1)),
            ban_failed_address,
            ..Default::default()
        },
        |request, settings| {
            executions += 1;
            let request = MemoryBroadcast {
                request,
                attempts: Arc::clone(&attempts),
                sent: Arc::clone(&sent),
            };
            let client = &client;
            async move {
                client
                    .execute(request, settings)
                    .await
                    .map_err(|error| error.inner_into())
            }
        },
    )
    .await;
    assert!(
        attempts.lock().unwrap().is_empty(),
        "all expected sends happened"
    );
    let sent = sent.lock().unwrap();
    assert!(sent.iter().all(|request| request == submission.request()));
    let sent = sent
        .iter()
        .map(|request| request.state_transition.clone())
        .collect();
    (finish_broadcast(outcome), sent, executions)
}

fn signed_transition() -> StateTransition {
    StateTransition::IdentityCreate(
        IdentityCreateTransitionV0 {
            signature: vec![7; 65].into(),
            ..Default::default()
        }
        .into(),
    )
}

fn refusal() -> Attempt {
    Attempt::Error(mempool_full())
}

fn mempool_full() -> Status {
    Status::resource_exhausted("mempool is full")
}

#[tokio::test(start_paused = true)]
async fn should_preserve_earlier_ambiguity_through_a_final_transport_refusal() {
    for ambiguous in [
        Attempt::Error(Status::unavailable("acknowledgement lost")),
        Attempt::Error(Status::resource_exhausted(
            "broadcasting state transition is timed out",
        )),
        Attempt::Stall,
    ] {
        let (outcome, sent, executions) =
            retrying_broadcast(&signed_transition(), vec![ambiguous, refusal()], 1).await;
        // Keep the existing final broadcast-only error, but wait on the exact
        // signed transition because an earlier node may have accepted it.
        assert!(outcome
            .as_ref()
            .unwrap_err()
            .to_string()
            .contains("mempool is full"));
        assert_eq!(sent.len(), 2);
        assert_eq!(executions, 1, "one inner retrying DAPI execution");
        assert_eq!(
            wait_after_broadcast(outcome, async { Ok(42) })
                .await
                .unwrap(),
            42
        );
    }
}

#[tokio::test(start_paused = true)]
async fn should_not_wait_when_every_transport_attempt_definitely_refused() {
    let (outcome, sent, executions) =
        retrying_broadcast(&signed_transition(), vec![refusal(), refusal()], 1).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(executions, 1);
    let final_error = outcome.as_ref().unwrap_err().to_string();
    let result: Result<(), Error> = wait_after_broadcast(outcome, async {
        panic!("definite refusals must not poll a wait")
    })
    .await;
    assert_eq!(result.unwrap_err().to_string(), final_error);
}

#[tokio::test(start_paused = true)]
async fn should_keep_eventual_success_and_verified_wait_failures_unchanged() {
    let (success, sent, _) = retrying_broadcast(
        &signed_transition(),
        vec![
            Attempt::Error(Status::unavailable("lost")),
            Attempt::Success,
        ],
        1,
    )
    .await;
    assert!(success.is_ok());
    assert_eq!(sent.len(), 2);
    assert_eq!(
        wait_after_broadcast(success, async { Ok(42) })
            .await
            .unwrap(),
        42
    );

    let (ambiguous, _, _) = retrying_broadcast(
        &signed_transition(),
        vec![Attempt::Error(Status::unavailable("lost")), refusal()],
        1,
    )
    .await;
    let result: Result<(), Error> = wait_after_broadcast(ambiguous, async {
        Err(Error::InvalidProvedResponse("proof rejected".into()))
    })
    .await;
    assert!(
        matches!(result, Err(Error::StateTransitionResultUnconfirmed(cause)) if matches!(*cause, Error::InvalidProvedResponse(_)))
    );
}

#[tokio::test(start_paused = true)]
async fn should_keep_concurrent_broadcast_observations_separate() {
    let transition = signed_transition();
    let (ambiguous, refused) = futures::join!(
        retrying_broadcast(
            &transition,
            vec![Attempt::Error(Status::unavailable("lost")), refusal()],
            1
        ),
        retrying_broadcast(&transition, vec![refusal(), refusal()], 1),
    );
    assert!(ambiguous
        .0
        .as_ref()
        .unwrap_err()
        .is_state_transition_result_unconfirmed());
    assert!(!refused
        .0
        .as_ref()
        .unwrap_err()
        .is_state_transition_result_unconfirmed());
}

fn consensus_refusal() -> Status {
    let consensus: ConsensusError = IdentityNotFoundError::new(Identifier::from([1; 32])).into();
    let bytes = consensus
        .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
        .unwrap();
    let mut status = Status::invalid_argument("owner unavailable on this node");
    status.metadata_mut().insert_bin(
        "dash-serialized-consensus-error-bin",
        MetadataValue::from_bytes(&bytes),
    );
    status
}

/// The status of an attempt that never connected to its node. tonic wraps failures from
/// its connector before mapping them to Unavailable.
fn connect_failure() -> Status {
    connect_failure_to("a node")
}

/// A [`connect_failure`] whose text names the node, to tell one attempt's from another's.
fn connect_failure_to(node: &str) -> Status {
    let status = Status::from_error(Box::new(ConnectError(Box::new(io::Error::new(
        io::ErrorKind::NetworkUnreachable,
        format!("Network is unreachable ({node})"),
    )))));
    assert_eq!(status.code(), Code::Unavailable);
    status
}

#[tokio::test(start_paused = true)]
async fn should_return_consensus_rejection_after_connection_establishment_fails() {
    // Preserve the connector's source through real inner retries and SDK error conversion.
    let (outcome, sent, executions) = retrying_broadcast(
        &signed_transition(),
        vec![
            Attempt::Error(connect_failure()),
            Attempt::Error(consensus_refusal()),
        ],
        1,
    )
    .await;
    assert_eq!(sent.len(), 2);
    assert_eq!(executions, 1);
    let result: Result<(), Error> = wait_after_broadcast(outcome, async {
        panic!("a connection failure never submitted the first request")
    })
    .await;
    assert!(matches!(
        result,
        Err(Error::Protocol(ProtocolError::ConsensusError(error)))
            if matches!(*error, ConsensusError::SignatureError(SignatureError::IdentityNotFoundError(_)))
    ));
}

/// No attempt connected, so no node saw the transition: a plain failure the caller may
/// retry, and nothing to wait for.
#[tokio::test(start_paused = true)]
async fn should_fail_plainly_when_every_attempt_fails_to_connect() {
    let (outcome, sent, executions) = retrying_broadcast(
        &signed_transition(),
        (0..4).map(|_| Attempt::Error(connect_failure())).collect(),
        3,
    )
    .await;
    assert_eq!(sent.len(), 4);
    assert_eq!(executions, 1);
    let error = outcome.as_ref().unwrap_err();
    assert!(!error.is_state_transition_result_unconfirmed());
    assert!(error.to_string().contains("Network is unreachable"));
    let result: Result<(), Error> = wait_after_broadcast(outcome, async {
        panic!("no attempt connected, so there is no submission to check")
    })
    .await;
    assert!(matches!(
        result,
        Err(Error::DapiClientError(DapiClientError::Transport(_)))
    ));
}

/// A transfer sent on an open connection that then broke, with every later node
/// unreachable (the palmatum upgrade rehearsal, dashpay/platform#6020 item 7). The first
/// node may have received the transition, so the outcome is unconfirmed. The error still
/// ends on the last failure, a failure to connect, so its text says a node may have
/// received the transition and marks that failure as the last error: on its own it reads
/// as if nothing had been sent.
///
/// The result check that follows is not replayed: its error is given, as the bare
/// transport error it ended on in the rehearsal, to show how it is wrapped.
#[tokio::test(start_paused = true)]
async fn should_say_a_node_may_have_received_a_transition_whose_last_error_is_a_connect_failure() {
    const UNCONFIRMED: &str = "state transition outcome is unconfirmed: a node accepted it or may have received it; reconcile the original operation before submitting a replacement; last error: ";
    let transport =
        |status| Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status)));
    let (outcome, sent, executions) = retrying_broadcast(
        &signed_transition(),
        vec![
            Attempt::Error(Status::unknown("transport error")),
            Attempt::Error(connect_failure_to("second node")),
            Attempt::Error(connect_failure_to("third node")),
            Attempt::Error(connect_failure_to("fourth node")),
        ],
        3,
    )
    .await;
    assert_eq!(sent.len(), 4);
    assert_eq!(executions, 1);
    let broadcast_error = outcome.as_ref().unwrap_err();
    assert!(broadcast_error.is_state_transition_result_unconfirmed());
    assert_eq!(
        broadcast_error.to_string(),
        format!(
            "{UNCONFIRMED}{}",
            transport(connect_failure_to("fourth node"))
        )
    );

    let wait_error = transport(connect_failure_to("result check"));
    let expected = format!("{UNCONFIRMED}{wait_error}");
    let result: Result<(), Error> = wait_after_broadcast(outcome, async { Err(wait_error) }).await;
    let error = result.unwrap_err();
    assert!(error.is_state_transition_result_unconfirmed());
    assert_eq!(error.to_string(), expected);
}

#[tokio::test(start_paused = true)]
async fn should_keep_real_ambiguity_despite_a_later_state_dependent_consensus_rejection() {
    let (outcome, sent, executions) = retrying_broadcast(
        &signed_transition(),
        vec![
            Attempt::Error(Status::unavailable("acknowledgement lost")),
            Attempt::Error(consensus_refusal()),
        ],
        1,
    )
    .await;
    assert_eq!(sent.len(), 2);
    assert_eq!(executions, 1);
    assert_eq!(
        wait_after_broadcast(outcome, async { Ok(42) })
            .await
            .unwrap(),
        42
    );
}

#[tokio::test(start_paused = true)]
async fn should_check_original_transition_after_dapi_cache_processing_fallback() {
    let transition = signed_address_transfer();
    for rejection in [
        DAPI_PROCESSING_REJECTION.to_owned(),
        format!("Internal error: {DAPI_PROCESSING_REJECTION}"),
    ] {
        let (refused, sent, executions) = retrying_broadcast(
            &transition,
            vec![Attempt::Error(Status::internal(&rejection))],
            1,
        )
        .await;
        assert_eq!(sent.len(), 1);
        assert_eq!(executions, 1);
        assert!(refused
            .as_ref()
            .unwrap_err()
            .is_state_transition_result_unconfirmed());
        assert_eq!(
            wait_after_broadcast(refused, async { Ok(42) })
                .await
                .unwrap(),
            42
        );

        let (unconfirmed, _, _) = retrying_broadcast(
            &transition,
            vec![Attempt::Error(Status::internal(&rejection))],
            1,
        )
        .await;
        let result: Result<(), Error> = wait_after_broadcast(unconfirmed, async {
            Err(Error::TimeoutReached(
                Duration::from_secs(1),
                "wait timed out".into(),
            ))
        })
        .await;
        assert!(
            matches!(result, Err(Error::StateTransitionResultUnconfirmed(cause))
            if matches!(*cause, Error::TimeoutReached(..)))
        );

        for ambiguous in [
            Status::unavailable("acknowledgement lost"),
            Status::internal("Failed checking state transition: connection reset"),
        ] {
            let (outcome, sent, executions) = retrying_broadcast(
                &transition,
                vec![
                    Attempt::Error(ambiguous),
                    Attempt::Error(Status::internal(&rejection)),
                ],
                1,
            )
            .await;
            assert_eq!(sent.len(), 2);
            assert_eq!(executions, 1);
            assert_eq!(
                wait_after_broadcast(outcome, async { Ok(42) })
                    .await
                    .unwrap(),
                42
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_retry_raw_cache_but_stop_on_confirmed_presence() {
    let (outcome, sent, _) = retrying_broadcast(
        &signed_transition(),
        vec![
            Attempt::Error(Status::already_exists("tx already exists in cache")),
            Attempt::Success,
        ],
        1,
    )
    .await;
    assert!(outcome.is_ok());
    assert_eq!(sent.len(), 2);
    for message in [
        "state transition already in mempool",
        "state transition already in chain",
    ] {
        let (outcome, sent, _) = retrying_broadcast(
            &signed_transition(),
            vec![Attempt::Error(Status::already_exists(message))],
            3,
        )
        .await;
        assert_eq!(sent.len(), 1);
        assert!(outcome
            .as_ref()
            .unwrap_err()
            .is_state_transition_result_unconfirmed());
        assert_eq!(
            wait_after_broadcast(outcome, async { Ok(7) })
                .await
                .unwrap(),
            7
        );
    }
}

#[tokio::test(start_paused = true)]
async fn should_prioritize_structured_refusal_without_erasing_earlier_delivery() {
    for earlier in [false, true] {
        let refusal = consensus_refusal();
        let mut unusual = Status::unknown("Drive refused this attempt");
        *unusual.metadata_mut() = refusal.metadata().clone();
        let mut attempts = vec![];
        if earlier {
            attempts.push(Attempt::Error(Status::unavailable("lost")));
        }
        attempts.push(Attempt::Error(unusual));
        let (outcome, sent, _) = retrying_broadcast(&signed_transition(), attempts, 3).await;
        assert_eq!(sent.len(), if earlier { 2 } else { 1 });
        assert_eq!(
            outcome
                .as_ref()
                .unwrap_err()
                .is_state_transition_result_unconfirmed(),
            earlier
        );
        if earlier {
            assert_eq!(
                wait_after_broadcast(outcome, async { Ok(9) })
                    .await
                    .unwrap(),
                9
            );
        } else {
            assert!(matches!(
                outcome,
                Err(Error::Protocol(ProtocolError::ConsensusError(_)))
            ));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn should_retain_uncertainty_when_addresses_are_exhausted() {
    let (result, sent, _) = retrying_broadcast(
        &signed_transition(),
        (0..4)
            .map(|_| Attempt::Error(Status::unavailable("lost")))
            .collect(),
        6,
    )
    .await;
    assert_eq!(sent.len(), 4);
    let error = result.unwrap_err();
    assert!(error.is_state_transition_result_unconfirmed());
    assert!(error.to_string().contains("lost"));
}

#[test]
fn should_keep_read_classification_independent_from_broadcast() {
    let read = dapi_grpc::platform::v0::GetStatusRequest::default();
    for status in [
        Status::unavailable("lost"),
        Status::already_exists("tx already exists in cache"),
    ] {
        let error = TransportError::Grpc(status);
        let classification = read.classify_error(&error);
        assert!(!classification.possibly_accepted);
        assert_eq!(classification.retry, error.can_retry());
    }
}

/// A real signed transfer with no identity keys or document transitions to duplicate.
fn signed_address_transfer() -> StateTransition {
    let private_key = [7; 32];
    let secret = SecretKey::from_secret_bytes(private_key).unwrap();
    let public_key = PublicKey::from_secret_key(&secret);
    let input = PlatformAddress::P2pkh(ripemd160_sha256(&public_key.serialize()));
    let mut transfer = AddressFundsTransferTransitionV0 {
        inputs: BTreeMap::from([(input, (1, 1_000_000_000))]),
        outputs: BTreeMap::from([(PlatformAddress::P2pqkh([8; 32]), 1_000_000_000)]),
        fee_strategy: vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
        user_fee_increase: 0,
        input_witnesses: vec![],
    };
    let unsigned: StateTransition = transfer.clone().into();
    let bytes = unsigned.signable_bytes().unwrap();
    let witness = AddressWitness::P2pkh {
        signature: signer::sign(&bytes, &private_key).unwrap().to_vec().into(),
    };
    input
        .verify_bytes_against_witness(&witness, None, &bytes, PlatformVersion::latest())
        .unwrap();
    transfer.input_witnesses.push(witness);
    let transition = transfer.into();
    ensure_valid_state_transition_structure(&transition, PlatformVersion::latest()).unwrap();
    transition
}

#[tokio::test(start_paused = true)]
async fn should_check_original_transfer_after_ambiguous_send_and_reported_invalidity() {
    let transition = signed_address_transfer();
    let reported_errors: [ConsensusError; 2] = [
        DuplicatedIdentityPublicKeyIdBasicError::new(vec![1, 1]).into(),
        DuplicateDocumentTransitionsWithIdsError::new(vec![("note".into(), [1; 32])]).into(),
    ];
    for reported in reported_errors {
        for earlier_uncertainty in [false, true] {
            let bytes = reported
                .serialize_to_bytes_with_platform_version(PlatformVersion::latest())
                .unwrap();
            let mut refusal = Status::invalid_argument("reported invalidity");
            refusal.metadata_mut().insert_bin(
                "dash-serialized-consensus-error-bin",
                MetadataValue::from_bytes(&bytes),
            );
            let mut attempts = vec![];
            if earlier_uncertainty {
                attempts.push(Attempt::Error(Status::unavailable("acknowledgement lost")));
            }
            attempts.push(Attempt::Error(refusal));
            let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
            let (broadcast, sent, _) = retrying_submission(&submission, attempts, 3).await;
            assert_eq!(sent.len(), if earlier_uncertainty { 2 } else { 1 });
            assert_eq!(
                broadcast
                    .as_ref()
                    .unwrap_err()
                    .is_state_transition_result_unconfirmed(),
                earlier_uncertainty,
            );
            let mut waited = false;
            let result = wait_after_broadcast(broadcast, async {
                waited = true;
                assert_eq!(submission.id(), hash_single(&sent[0]));
                Ok(())
            })
            .await;
            assert_eq!(waited, earlier_uncertainty);
            if earlier_uncertainty {
                result.expect("the original transfer's outcome must be checked");
            } else {
                assert!(matches!(result,
                    Err(Error::Protocol(ProtocolError::ConsensusError(error)))
                        if *error == reported
                ));
            }
        }
    }
}

/// Register the wait independently of the SDK's request builder. The mock
/// counts only the request whose id matches the hash of the submitted bytes.
#[cfg(feature = "mocks")]
async fn expect_wait_for_bytes(
    sdk: &Sdk,
    sent_bytes: &[u8],
) -> WaitForStateTransitionResultRequest {
    let state_transition_hash = hash_single(sent_bytes).to_vec();
    // From protocol version 16 every wait is version 1 and asks for the state before the block
    let wait = if sdk.version().protocol_version >= 16 {
        WaitForStateTransitionResultRequest {
            version: Some(Version::V1(WaitForStateTransitionResultRequestV1 {
                state_transition_hash,
                prove: true,
                request_user_balance: false,
                prove_state_before_block: true,
            })),
        }
    } else {
        WaitForStateTransitionResultRequest {
            version: Some(Version::V0(WaitForStateTransitionResultRequestV0 {
                state_transition_hash,
                prove: true,
                request_user_balance: false,
                prove_state_before_block: false,
            })),
        }
    };
    sdk.mock_dapi()
        .lock()
        .await
        .expect(
            &wait,
            &Ok(ExecutionResponse {
                inner: WaitForStateTransitionResultResponse::default(),
                address: "http://127.0.0.1:3001".parse().unwrap(),
                retries: 0,
            }),
        )
        .unwrap();
    wait
}

#[cfg(feature = "mocks")]
#[test_case::test_case(false, None; "separate broadcast and wait")]
#[test_case::test_case(true, None; "combined broadcast and wait")]
#[test_case::test_case(true, Some(Status::deadline_exceeded("relay timed out")); "wait after an uncertain broadcast")]
#[tokio::test]
async fn should_wait_for_the_hash_of_the_broadcast_bytes(
    combined: bool,
    relay_error: Option<Status>,
) {
    let sdk = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    let transition = signed_address_transfer();
    let request = transition.broadcast_request_for_state_transition().unwrap();
    let address = "http://127.0.0.1:3001".parse().unwrap();
    let relay_result = match relay_error {
        Some(status) => Err(ExecutionError {
            possibly_accepted: true,
            inner: DapiClientError::Transport(TransportError::Grpc(status)),
            address: Some(address),
            retries: 0,
        }),
        None => Ok(ExecutionResponse {
            inner: BroadcastStateTransitionResponse {},
            address,
            retries: 0,
        }),
    };
    sdk.mock_dapi()
        .lock()
        .await
        .expect(&request, &relay_result)
        .unwrap();
    let wait = expect_wait_for_bytes(&sdk, &request.state_transition).await;
    let settings = Some(PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..Default::default()
        },
        ..Default::default()
    });

    let result = if combined {
        transition
            .broadcast_and_wait::<StateTransitionProofResult>(&sdk, settings)
            .await
    } else {
        transition.broadcast(&sdk, settings).await.unwrap();
        transition
            .wait_for_response::<StateTransitionProofResult>(&sdk, settings)
            .await
    };

    assert!(result.is_err(), "the mock returned no proof");
    let dapi = sdk.mock_dapi().lock().await;
    assert_eq!(dapi.request_count(&request), 1);
    assert_eq!(dapi.request_count(&wait), 1);
}

#[cfg(feature = "mocks")]
#[tokio::test(start_paused = true)]
async fn should_wait_for_the_hash_of_every_dpns_retry() {
    let transition = document_create(SystemDataContract::DPNS.id(), "preorder");
    // Exercise the request as the source of truth even when the signed bytes differ
    // from a fresh serialization of the transition used for dispatch metadata.
    let mut signed = transition.clone();
    assert!(signed.set_signature(vec![7; 65].into()));
    let request = signed.broadcast_request_for_state_transition().unwrap();
    let original = transition.broadcast_request_for_state_transition().unwrap();
    assert_ne!(
        hash_single(&request.state_transition),
        hash_single(&original.state_transition)
    );
    let submission = TransitionSubmission::from_request(&transition, request);
    let (broadcast, sent, _) = retrying_submission(
        &submission,
        vec![
            Attempt::Error(Status::unavailable("relay disconnected")),
            Attempt::Success,
        ],
        2,
    )
    .await;
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert!(broadcast.is_ok(), "{broadcast:?}");

    let sdk = Sdk::new_mock();
    let wait = expect_wait_for_bytes(&sdk, &sent[1]).await;
    let settings = Some(PutSettings {
        request_settings: RequestSettings {
            retries: Some(0),
            ..Default::default()
        },
        ..Default::default()
    });
    let result = wait_after_broadcast(
        broadcast,
        submission.wait_for_outcome(&sdk, StateTransitionProofGuarantee::AffectedState, settings),
    )
    .await;

    assert!(result.is_err(), "the mock returned no proof");
    assert_eq!(sdk.mock_dapi().lock().await.request_count(&wait), 1);
}

#[tokio::test]
async fn should_keep_unsigned_wait_errors_unconfirmed_without_double_wrapping() {
    for broadcast in [
        Ok(()),
        Err(Error::Generic("lost acknowledgement".into()).into_unconfirmed()),
    ] {
        let result: Result<(), Error> = wait_after_broadcast(broadcast, async {
            Err(Error::StateTransitionBroadcastError(
                StateTransitionBroadcastError {
                    code: 20000,
                    message: "owner missing".into(),
                    cause: Some(IdentityNotFoundError::new(Identifier::from([1; 32])).into()),
                    receipt: None,
                    state_around_block: None,
                },
            ))
        })
        .await;
        assert!(matches!(result,
            Err(Error::StateTransitionResultUnconfirmed(cause))
                if matches!(*cause, Error::StateTransitionBroadcastError(_))
        ));
    }
    let result: Result<(), Error> = wait_after_broadcast(Ok(()), async {
        Err(Error::InvalidProvedResponse("bad proof".into()).into_unconfirmed())
    })
    .await;
    assert!(matches!(result,
        Err(Error::StateTransitionResultUnconfirmed(cause))
            if matches!(*cause, Error::InvalidProvedResponse(_))
    ));
}

#[tokio::test(start_paused = true)]
async fn should_retry_a_cache_hit_with_the_same_witness_and_stop_on_typed_refusals() {
    let transition = signed_transition();
    let request = BroadcastStateTransitionRequest {
        state_transition: vec![ENVELOPE_MARKER, 0, 1],
        witness: vec![7; 65],
    };
    let submission = TransitionSubmission::from_request(&transition, request);
    let refusal = |code: TenderdashErrorCode| {
        let mut status = Status::new(code.grpc_code(), "node hint");
        status
            .metadata_mut()
            .insert("code", (code as i32).to_string().parse().unwrap());
        Attempt::Error(status)
    };
    let (outcome, sent, _) = retrying_submission(
        &submission,
        vec![
            refusal(TenderdashErrorCode::TxAlreadyExists),
            Attempt::Success,
        ],
        2,
    )
    .await;
    assert!(outcome.is_ok());
    assert_eq!(sent.len(), 2);
    for code in [
        TenderdashErrorCode::WitnessesForbidden,
        TenderdashErrorCode::TxMalformed,
        TenderdashErrorCode::TxAlreadyCommitted,
    ] {
        let (outcome, sent, _) = retrying_submission(&submission, vec![refusal(code)], 2).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(
            check_broadcast_for_wait(outcome).is_ok(),
            code == TenderdashErrorCode::TxAlreadyCommitted
        );
    }
    let (outcome, _, _) = retrying_submission(
        &submission,
        vec![
            Attempt::Stall,
            refusal(TenderdashErrorCode::WitnessesForbidden),
        ],
        1,
    )
    .await;
    assert!(!outcome.as_ref().unwrap_err().is_witnesses_forbidden());
    check_broadcast_for_wait(outcome).unwrap();
}

#[test]
fn should_preserve_committed_for_a_non_batch_broadcast() {
    let mut status = Status::already_exists("no proof");
    status
        .metadata_mut()
        .insert("code", "-32006".parse().unwrap());
    let error = broadcast_error(DapiClientError::Transport(TransportError::Grpc(status)));
    assert_eq!(
        error.tenderdash_code(),
        Some(TenderdashErrorCode::TxAlreadyCommitted)
    );
    check_broadcast_for_wait(Err(error)).unwrap();
}

const DRIVE_ERROR: &str = "storage: identity: critical balance overflow error";

fn failed_check_tx_attempt() -> Attempt {
    Attempt::Error(failed_check_tx(DRIVE_ERROR))
}

/// The error of a broadcast every node answered with a failed CheckTx: one node's word does not
/// show the transition was refused, so it is unconfirmed, and it names Drive's failure.
fn assert_unconfirmed_with_drive_error(error: &Error) {
    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
    let message = error.to_string();
    assert!(
        message.contains("reconcile the original operation"),
        "{message}"
    );
    assert!(
        message.ends_with(&format!("Drive internal error: {DRIVE_ERROR}")),
        "{message}"
    );
}

/// Run the wait that follows `outcome` and require that it asks no node for a result.
async fn error_without_waiting(outcome: Result<(), Error>) -> Error {
    wait_after_broadcast::<()>(outcome, async {
        panic!("a failed CheckTx leaves no result to wait for")
    })
    .await
    .expect_err("the broadcast fails")
}

#[tokio::test(start_paused = true)]
async fn should_return_a_failed_check_tx_as_unconfirmed_without_waiting() {
    let (outcome, sent, _) =
        retrying_broadcast(&signed_transition(), vec![failed_check_tx_attempt()], 0).await;
    assert_eq!(sent.len(), 1);
    assert_unconfirmed_with_drive_error(&error_without_waiting(outcome).await);
}

/// A node that never got the request adds nothing to wait for.
#[tokio::test(start_paused = true)]
async fn should_not_wait_when_only_a_connection_failure_precedes_a_failed_check_tx() {
    let (outcome, sent, _) = retrying_broadcast(
        &signed_transition(),
        vec![Attempt::Error(connect_failure()), failed_check_tx_attempt()],
        1,
    )
    .await;
    assert_eq!(sent.len(), 2);
    assert_unconfirmed_with_drive_error(&error_without_waiting(outcome).await);
}

/// What a later attempt ends in does not take back a failed CheckTx: the node that answered it
/// may have kept the transition, and the later answer may be the effect of its execution.
#[tokio::test(start_paused = true)]
async fn should_wait_when_a_failed_check_tx_is_followed_by_another_answer() {
    for other in [consensus_refusal(), connect_failure(), mempool_full()] {
        let (outcome, sent, _) = retrying_broadcast(
            &signed_transition(),
            vec![failed_check_tx_attempt(), Attempt::Error(other)],
            1,
        )
        .await;
        assert_eq!(sent.len(), 2);
        let error = outcome.as_ref().unwrap_err();
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(
            wait_after_broadcast(outcome, async { Ok(42) })
                .await
                .unwrap(),
            42
        );
    }
}

/// A later failed CheckTx does not put away a different answer that came between.
#[tokio::test(start_paused = true)]
async fn should_wait_when_another_answer_came_between_failed_check_txs() {
    for other in [connect_failure(), mempool_full()] {
        let (outcome, sent, _) = retrying_broadcast(
            &signed_transition(),
            vec![
                failed_check_tx_attempt(),
                Attempt::Error(other),
                failed_check_tx_attempt(),
            ],
            2,
        )
        .await;
        assert_eq!(sent.len(), 3);
        let error = outcome.as_ref().unwrap_err();
        assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
        assert_eq!(
            wait_after_broadcast(outcome, async { Ok(42) })
                .await
                .unwrap(),
            42
        );
    }
}

/// A custom relay may hand back the transport status itself, without the DAPI client's history.
#[tokio::test]
async fn should_keep_a_relayed_failed_check_tx_admitted() {
    let mut possibly_admitted = false;
    let result: Result<(), Error> = track_admission(&mut possibly_admitted, async {
        Err(Error::DapiClientError(DapiClientError::Transport(
            TransportError::Grpc(failed_check_tx(DRIVE_ERROR)),
        )))
    })
    .await;
    assert!(possibly_admitted);
    let error = result.unwrap_err();
    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
}

/// A batch keeps the raw status for its item index; a failed CheckTx is not such a refusal.
#[test]
fn should_keep_a_failed_check_tx_with_an_item_index_unconfirmed_for_a_batch() {
    let mut status = failed_check_tx(DRIVE_ERROR);
    status
        .metadata_mut()
        .insert("dash-batch-item-index", "0".parse().unwrap());
    let error = batch_broadcast_error(DapiClientError::Transport(TransportError::Grpc(status)));
    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
}

#[tokio::test(start_paused = true)]
async fn should_wait_when_an_attempt_before_or_after_a_failed_check_tx_was_uncertain() {
    for attempts in [
        vec![Attempt::Stall, failed_check_tx_attempt()],
        vec![failed_check_tx_attempt(), Attempt::Stall],
    ] {
        let (outcome, sent, _) = retrying_broadcast(&signed_transition(), attempts, 1).await;
        assert_eq!(sent.len(), 2);
        assert!(outcome
            .as_ref()
            .unwrap_err()
            .is_state_transition_result_unconfirmed());
        assert_eq!(
            wait_after_broadcast(outcome, async { Ok(42) })
                .await
                .unwrap(),
            42
        );
    }
}

#[tokio::test(start_paused = true)]
async fn should_succeed_when_another_node_accepts_after_a_failed_check_tx() {
    let (outcome, sent, _) = retrying_broadcast(
        &signed_transition(),
        vec![failed_check_tx_attempt(), Attempt::Success],
        1,
    )
    .await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
}

/// With banning, the four nodes of the fixture run out before the retries do. Either way the
/// error says what the nodes answered.
#[test_case::test_case(true, 4; "the nodes run out")]
#[test_case::test_case(false, 6; "the retries run out")]
#[tokio::test(start_paused = true)]
async fn should_return_without_waiting_when_failed_check_txs_exhaust_the_nodes(
    banning: bool,
    sends: usize,
) {
    let transition = signed_transition();
    let submission = TransitionSubmission::for_legacy_wait(&transition).unwrap();
    let (outcome, sent, _) = retrying_submission_with_banning(
        &submission,
        (0..sends).map(|_| failed_check_tx_attempt()).collect(),
        5,
        Some(banning),
    )
    .await;
    assert_eq!(sent.len(), sends);
    assert_unconfirmed_with_drive_error(&error_without_waiting(outcome).await);
}
