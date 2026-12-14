use super::*;
use dash_sdk::error::StateTransitionBroadcastError;
use dpp::consensus::basic::decode::ProtocolVersionParsingError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;

fn broadcast_err(cause: Option<ConsensusError>) -> dash_sdk::Error {
    dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 13,
        message: "context deadline exceeded".to_string(),
        cause,
    })
}

/// A broadcast error carrying a consensus cause comes from an
/// unauthenticated endpoint, with no proof behind it: the spend stays
/// unconfirmed and its reservation stays.
#[test]
fn should_read_a_wait_stage_consensus_verdict_as_unconfirmed() {
    let cause = ConsensusError::BasicError(BasicError::ProtocolVersionParsingError(
        ProtocolVersionParsingError::new("bad version".to_string()),
    ));
    let err = classify_spend_wait_failure("unshield", &broadcast_err(Some(cause)));
    assert!(
        matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. }),
        "{err:?}"
    );
}

#[test]
fn causeless_broadcast_error_is_ambiguous() {
    // DAPI maps its own wait failures (e.g. `DapiError::Timeout`) to a
    // `StateTransitionBroadcastError` with EMPTY consensus data, which the
    // SDK decodes as `cause: None`. The spend may still execute after the
    // wait gave up, so this must NOT release the note reservations.
    let err = classify_spend_wait_failure("unshield", &broadcast_err(None));
    assert!(
        matches!(
            err,
            PlatformWalletError::ShieldedSpendUnconfirmed {
                operation: "unshield",
                ..
            }
        ),
        "got {err:?}"
    );
}

#[test]
fn transport_errors_are_ambiguous() {
    let err = classify_spend_wait_failure(
        "withdraw",
        &dash_sdk::Error::TimeoutReached(
            std::time::Duration::from_secs(80),
            "waiting for response".to_string(),
        ),
    );
    assert!(matches!(
        err,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "withdraw",
            ..
        }
    ));
}

/// The shape a CheckTx rejection takes when it reaches the SDK from
/// `broadcast()`: DAPI re-attaches the serialized consensus error as
/// gRPC metadata and the dapi-client decodes it into
/// `Error::Protocol(ConsensusError)`.
fn consensus_metadata_rejection() -> dash_sdk::Error {
    let cause = ConsensusError::BasicError(BasicError::ProtocolVersionParsingError(
        ProtocolVersionParsingError::new("bad version".to_string()),
    ));
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause)))
}

/// A consensus rejection surfacing from `broadcast()` reads as a refusal
/// (`broadcast_was_refused`), which proves nothing: the one flow that
/// reads it, the shield from an identity, reports unconfirmed either
/// way. On a note spend's wait the same verdict reads as unconfirmed:
/// no proof backs it.
#[test]
fn should_read_a_consensus_rejection_as_a_refusal_and_never_as_a_failed_spend() {
    assert!(broadcast_was_refused(&consensus_metadata_rejection()));
    let err = classify_spend_wait_failure("transfer", &consensus_metadata_rejection());
    assert!(
        matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. }),
        "{err:?}"
    );
}

fn grpc_err(code: dash_sdk::dapi_grpc::tonic::Code) -> dash_sdk::Error {
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        dash_sdk::dapi_grpc::tonic::Status::new(code, "boom"),
    )))
}

/// Connection-establishment failures and non-consensus server
/// rejections of `broadcast()` read as refusals: the shield from an
/// identity then skips its result wait for a proven nonce read. None of
/// them proves the transition was left out of every mempool.
#[test]
fn should_read_connection_failures_and_rejections_of_a_broadcast_as_refusals() {
    use dash_sdk::dapi_grpc::tonic::Code;
    assert!(broadcast_was_refused(&grpc_err(Code::Unavailable)));
    // Mempool full / malformed request: server verdicts refusing admission.
    assert!(broadcast_was_refused(&grpc_err(Code::ResourceExhausted)));
    assert!(broadcast_was_refused(&grpc_err(Code::InvalidArgument)));
}

/// No-response shapes of the `broadcast()` call itself are not
/// refusals: the dapi-client retries across addresses, so the request
/// may have been delivered to a node whose ACK was lost. The caller
/// falls through to the result wait.
#[test]
fn broadcast_no_response_shapes_are_inconclusive() {
    use dash_sdk::dapi_grpc::tonic::Code;
    assert!(!broadcast_was_refused(&grpc_err(Code::DeadlineExceeded)));
    // DAPI maps its own tenderdash-side failures (which can postdate
    // delivery) to Internal.
    assert!(!broadcast_was_refused(&grpc_err(Code::Internal)));
    assert!(!broadcast_was_refused(&dash_sdk::Error::TimeoutReached(
        std::time::Duration::from_secs(30),
        "broadcast".to_string(),
    )));
    assert!(!broadcast_was_refused(&dash_sdk::Error::Generic(
        "transport error: connection reset".to_string()
    )));
    // …including as the terminal error of an exhausted retry loop.
    assert!(!broadcast_was_refused(
        &dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(grpc_err(Code::DeadlineExceeded)))
    ));
}

/// `AlreadyExists` from `broadcast()` proves the transition IS already
/// in the mempool or on chain (e.g. an internal dapi-client retry after
/// an ambiguous first delivery), so it must NOT be treated as a failure
/// — the spend is in flight and the result wait will confirm it.
#[test]
fn broadcast_already_exists_is_in_flight() {
    assert!(!broadcast_was_refused(&dash_sdk::Error::AlreadyExists(
        "state transition already in mempool".to_string()
    )));
}

/// A consensus verdict wrapped in the dapi-client's `NoAvailableAddressesToRetry`
/// retry envelope must still count as a rejection — `carries_consensus_rejection`
/// recurses through the envelope, in lockstep with `as_address_invalid_nonce`.
#[test]
fn wrapped_consensus_rejection_is_a_rejection() {
    let wrapped =
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(consensus_metadata_rejection()));
    assert!(carries_consensus_rejection(&wrapped));
}

/// A transport error wrapped in the retry envelope carries no consensus
/// verdict, so it remains ambiguous — the recursion must not misread it.
#[test]
fn wrapped_transport_error_is_not_a_rejection() {
    use dash_sdk::dapi_grpc::tonic::Code;
    let wrapped =
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(grpc_err(Code::DeadlineExceeded)));
    assert!(!carries_consensus_rejection(&wrapped));
}

/// A nonce rejection on a note spend's wait, wrapped in the retry
/// envelope, is an unauthenticated verdict too: unconfirmed, the notes
/// kept, never a typed refusal a host could retry on.
#[test]
fn should_read_a_wrapped_nonce_rejection_on_the_wait_as_unconfirmed() {
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::state::address_funds::AddressInvalidNonceError;
    use dpp::consensus::state::state_error::StateError;

    let address = PlatformAddress::P2pkh([9u8; 20]);
    let cause = ConsensusError::StateError(StateError::AddressInvalidNonceError(
        AddressInvalidNonceError::new(address, 7, 8),
    ));
    let inner = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause)));
    let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(inner));

    let err = classify_spend_wait_failure("withdraw", &wrapped);
    assert!(
        matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. }),
        "{err:?}"
    );
}
