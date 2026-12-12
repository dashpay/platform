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

#[test]
fn should_read_a_wait_stage_consensus_verdict_as_unconfirmed() {
    let cause = ConsensusError::BasicError(BasicError::ProtocolVersionParsingError(
        ProtocolVersionParsingError::new("bad version".to_string()),
    ));
    let err = classify_spend_wait_failure("unshield", &broadcast_err(Some(cause)));
    std::assert_matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. });
}

#[test]
fn causeless_broadcast_error_is_ambiguous() {
    // DAPI maps its own wait failures (e.g. `DapiError::Timeout`) to a
    // `StateTransitionBroadcastError` with EMPTY consensus data, which the
    // SDK decodes as `cause: None`. The spend may still execute after the
    // wait gave up, so this must NOT release the note reservations.
    let err = classify_spend_wait_failure("unshield", &broadcast_err(None));
    std::assert_matches!(
        err,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "unshield",
            ..
        },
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
    std::assert_matches!(
        err,
        PlatformWalletError::ShieldedSpendUnconfirmed {
            operation: "withdraw",
            ..
        }
    );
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

#[test]
fn should_read_a_consensus_rejection_as_a_refusal_and_never_as_a_failed_spend() {
    assert!(broadcast_was_refused(&consensus_metadata_rejection()));
    let err = classify_spend_wait_failure("transfer", &consensus_metadata_rejection());
    std::assert_matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. });
}

fn grpc_err(code: dash_sdk::dapi_grpc::tonic::Code) -> dash_sdk::Error {
    use dash_sdk::dapi_client::transport::TransportError;
    use dash_sdk::dapi_client::DapiClientError;
    dash_sdk::Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(
        dash_sdk::dapi_grpc::tonic::Status::new(code, "boom"),
    )))
}

#[test]
fn should_read_connection_failures_and_rejections_of_a_broadcast_as_refusals() {
    use dash_sdk::dapi_grpc::tonic::Code;
    assert!(broadcast_was_refused(&grpc_err(Code::Unavailable)));
    // Mempool full / malformed request: server verdicts refusing admission.
    assert!(broadcast_was_refused(&grpc_err(Code::ResourceExhausted)));
    assert!(broadcast_was_refused(&grpc_err(Code::InvalidArgument)));
}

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

#[test]
fn broadcast_already_exists_is_in_flight() {
    assert!(!broadcast_was_refused(&dash_sdk::Error::AlreadyExists(
        "state transition already in mempool".to_string()
    )));
}

#[test]
fn wrapped_consensus_rejection_is_a_rejection() {
    let wrapped =
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(consensus_metadata_rejection()));
    assert!(carries_consensus_rejection(&wrapped));
}

#[test]
fn wrapped_transport_error_is_not_a_rejection() {
    use dash_sdk::dapi_grpc::tonic::Code;
    let wrapped =
        dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(grpc_err(Code::DeadlineExceeded)));
    assert!(!carries_consensus_rejection(&wrapped));
}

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
    std::assert_matches!(err, PlatformWalletError::ShieldedSpendUnconfirmed { .. });
}
