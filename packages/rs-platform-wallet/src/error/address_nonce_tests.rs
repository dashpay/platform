use super::*;
use dash_sdk::error::StateTransitionBroadcastError;

const ADDR_BYTES: [u8; 20] = [7u8; 20];

/// An `AddressInvalidNonceError` wrapped as a `ConsensusError`, plus the
/// address it names, for asserting round-trip field fidelity.
fn nonce_consensus_error(
    provided: AddressNonce,
    expected: AddressNonce,
) -> (PlatformAddress, dpp::consensus::ConsensusError) {
    let address = PlatformAddress::P2pkh(ADDR_BYTES);
    let err = AddressInvalidNonceError::new(address, provided, expected);
    (address, err.into())
}

/// `Protocol(ConsensusError)` — the CheckTx-rejection shape.
fn protocol_shape(provided: AddressNonce, expected: AddressNonce) -> dash_sdk::Error {
    let (_, cause) = nonce_consensus_error(provided, expected);
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause)))
}

/// `StateTransitionBroadcastError` — the wait-stream-rejection shape.
fn broadcast_shape(provided: AddressNonce, expected: AddressNonce) -> dash_sdk::Error {
    let (_, cause) = nonce_consensus_error(provided, expected);
    dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 40603,
        message: "invalid address nonce".to_string(),
        cause: Some(cause),
    })
}

#[test]
fn extracts_nonce_error_from_protocol_shape() {
    let err = protocol_shape(1, 2);
    let got = as_address_invalid_nonce(&err).expect("protocol shape must match");
    assert_eq!(*got.address(), PlatformAddress::P2pkh(ADDR_BYTES));
    assert_eq!(got.provided_nonce(), 1);
    assert_eq!(got.expected_nonce(), 2);
}

#[test]
fn extracts_nonce_error_from_broadcast_shape() {
    let err = broadcast_shape(5, 6);
    let got = as_address_invalid_nonce(&err).expect("broadcast shape must match");
    assert_eq!(*got.address(), PlatformAddress::P2pkh(ADDR_BYTES));
    assert_eq!(got.provided_nonce(), 5);
    assert_eq!(got.expected_nonce(), 6);
}

#[test]
fn ignores_unrelated_and_causeless_errors() {
    // A plainly unrelated SDK error.
    assert!(as_address_invalid_nonce(&dash_sdk::Error::Generic("boom".to_string())).is_none());
    // The DAPI wait-timeout shape: a broadcast error with no consensus
    // cause must NOT be misread as a nonce rejection.
    let causeless = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 0,
        message: "timeout".to_string(),
        cause: None,
    });
    assert!(as_address_invalid_nonce(&causeless).is_none());
}

#[test]
fn promotes_both_shapes_to_typed_variant() {
    for err in [protocol_shape(1, 2), broadcast_shape(1, 2)] {
        match promote_address_nonce_error(&err) {
            Some(PlatformWalletError::AddressNonceMismatch {
                address,
                provided_nonce,
                expected_nonce,
            }) => {
                assert_eq!(address, PlatformAddress::P2pkh(ADDR_BYTES));
                assert_eq!(provided_nonce, 1);
                assert_eq!(expected_nonce, 2);
            }
            other => panic!("expected AddressNonceMismatch, got {other:?}"),
        }
    }
}

#[test]
fn promotion_leaves_unrelated_errors_for_the_fallback() {
    assert!(promote_address_nonce_error(&dash_sdk::Error::Generic("boom".to_string())).is_none());
}

#[test]
fn promote_or_sdk_promotes_a_matching_nonce_error() {
    // The transfer / withdrawal call sites route their SDK error through
    // this helper; a nonce rejection must surface as the typed variant.
    for err in [protocol_shape(3, 4), broadcast_shape(3, 4)] {
        match promote_address_nonce_error_or_sdk(err) {
            PlatformWalletError::AddressNonceMismatch {
                address,
                provided_nonce,
                expected_nonce,
            } => {
                assert_eq!(address, PlatformAddress::P2pkh(ADDR_BYTES));
                assert_eq!(provided_nonce, 3);
                assert_eq!(expected_nonce, 4);
            }
            other => panic!("expected AddressNonceMismatch, got {other:?}"),
        }
    }
}

#[test]
fn promote_or_sdk_falls_back_to_sdk_for_unrelated_errors() {
    // A non-nonce error must be preserved verbatim under `Sdk`, not
    // flattened — this is the fallback the transfer / withdrawal sites keep.
    match promote_address_nonce_error_or_sdk(dash_sdk::Error::Generic("boom".to_string())) {
        PlatformWalletError::Sdk(dash_sdk::Error::Generic(msg)) => assert_eq!(msg, "boom"),
        other => panic!("expected Sdk(Generic), got {other:?}"),
    }
}

#[test]
fn promote_or_sdk_promotes_through_the_retry_envelope() {
    // A nonce rejection wrapped in the dapi-client's retry envelope must
    // still promote (the helper recurses via `as_address_invalid_nonce`).
    let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(protocol_shape(11, 12)));
    match promote_address_nonce_error_or_sdk(wrapped) {
        PlatformWalletError::AddressNonceMismatch {
            provided_nonce,
            expected_nonce,
            ..
        } => {
            assert_eq!(provided_nonce, 11);
            assert_eq!(expected_nonce, 12);
        }
        other => panic!("expected AddressNonceMismatch, got {other:?}"),
    }
}

#[test]
fn extracts_nonce_error_wrapped_in_no_available_addresses_to_retry() {
    // The dapi-client wraps the last rejection in `NoAvailableAddressesToRetry`
    // when every address is exhausted mid-retry; the extractor must recurse
    // into it (lockstep with `carries_consensus_rejection`).
    let inner = Box::new(protocol_shape(9, 10));
    let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(inner);
    let got = as_address_invalid_nonce(&wrapped).expect("must unwrap the retry envelope");
    assert_eq!(got.provided_nonce(), 9);
    assert_eq!(got.expected_nonce(), 10);
}

/// The tx-height rejection is still recognised when the dapi-client wraps
/// it in the exhausted-retry envelope.
#[test]
fn transaction_height_rejection_is_recognised_through_the_retry_envelope() {
    use dpp::consensus::basic::identity::InvalidAssetLockProofTransactionHeightError;

    let inner = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        dpp::consensus::ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(
            100, None,
        )),
    )));
    let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(inner));
    assert!(is_asset_lock_proof_transaction_height_invalid(&wrapped));
    assert!(!is_instant_lock_proof_invalid(&wrapped));
}

/// The InstantSend-signature rejection is still recognised when the
/// dapi-client wraps it in the exhausted-retry envelope.
#[test]
fn instant_proof_rejection_is_recognised_through_the_retry_envelope() {
    use dpp::consensus::basic::identity::InvalidInstantAssetLockProofSignatureError;

    let inner = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        dpp::consensus::ConsensusError::from(InvalidInstantAssetLockProofSignatureError::new()),
    )));
    let wrapped = dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(inner));
    assert!(is_instant_lock_proof_invalid(&wrapped));
    assert!(!is_asset_lock_proof_transaction_height_invalid(&wrapped));
}
