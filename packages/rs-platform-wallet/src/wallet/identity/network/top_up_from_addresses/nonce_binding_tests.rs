use super::*;
use crate::broadcast_outcome::track_broadcast;
use crate::error::PaymentDelivery;
use dash_sdk::dapi_client::{transport::TransportError, DapiClientError};
use dash_sdk::dapi_grpc::tonic::Status;
use dpp::{
    consensus::{
        state::{address_funds::AddressInvalidNonceError, state_error::StateError},
        ConsensusError,
    },
    state_transition::{
        address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0, StateTransition,
    },
};
use std::assert_matches;

const FIRST: PlatformAddress = PlatformAddress::P2pkh([1; 20]);
const SECOND: PlatformAddress = PlatformAddress::P2pkh([2; 20]);

fn proved(nonces: &[(PlatformAddress, Option<AddressNonce>)]) -> AddressInfos {
    AddressInfos::from_iter(nonces.iter().map(|(address, nonce)| {
        (
            *address,
            nonce.map(|nonce| AddressInfo {
                address: *address,
                nonce,
                balance: 5,
            }),
        )
    }))
}

const BALANCE_BEFORE: Credits = 700;

fn bind_with_balance(
    proved_nonces: &[(PlatformAddress, Option<AddressNonce>)],
    proved_balance: Credits,
) -> Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError> {
    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    bind_to_submitted_nonces(
        &submitted,
        BALANCE_BEFORE,
        (
            proved(proved_nonces),
            proved_balance,
            ResponseMetadata::default(),
        ),
    )
}

fn bind(
    proved_nonces: &[(PlatformAddress, Option<AddressNonce>)],
) -> Result<(AddressInfos, Credits, ResponseMetadata), PlatformWalletError> {
    bind_with_balance(proved_nonces, 777)
}

#[test]
fn should_report_a_snapshot_before_the_submitted_nonces_as_unconfirmed() {
    for proved_nonces in [
        [(FIRST, Some(3)), (SECOND, Some(8))],
        [(FIRST, Some(4)), (SECOND, Some(8))],
        [(FIRST, Some(4)), (SECOND, None)],
    ] {
        let result = bind(&proved_nonces);
        assert_matches!(
                &result,
                Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed(),
            "{proved_nonces:?}: {result:?}");
    }
}

#[test]
fn should_keep_a_result_whose_proof_shows_the_submitted_nonces_used() {
    for proved_nonces in [
        [(FIRST, Some(4)), (SECOND, Some(9))],
        [(FIRST, Some(5)), (SECOND, Some(9))],
    ] {
        let (_, balance, _) = bind(&proved_nonces).unwrap();
        assert_eq!(balance, 777);
    }
}

#[test]
fn should_report_used_nonces_without_a_higher_identity_balance_as_unconfirmed() {
    for proved_balance in [BALANCE_BEFORE, BALANCE_BEFORE - 1] {
        let result = bind_with_balance(&[(FIRST, Some(4)), (SECOND, Some(9))], proved_balance);
        assert_matches!(
                &result,
                Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed(),
            "{proved_balance}: {result:?}");
    }
}

#[test]
fn should_keep_growth_over_platforms_balance_that_a_stale_cache_hides() {
    const STALE_CACHE: Credits = 800;
    const PROVED: Credits = 750;
    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    let proof = || {
        (
            proved(&[(FIRST, Some(4)), (SECOND, Some(9))]),
            PROVED,
            ResponseMetadata::default(),
        )
    };

    let (_, balance, _) = bind_to_submitted_nonces(&submitted, BALANCE_BEFORE, proof()).unwrap();
    assert_eq!(balance, PROVED);
    let against_cache = bind_to_submitted_nonces(&submitted, STALE_CACHE, proof());
    assert_matches!(
            &against_cache,
            Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed());
}

fn spend() -> StateTransition {
    AddressFundsTransferTransitionV0 {
        inputs: BTreeMap::from([(FIRST, (4, 1_000)), (SECOND, (9, 1_000))]),
        ..Default::default()
    }
    .into()
}

fn nonce_refusal(expected: AddressNonce) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::StateError(StateError::AddressInvalidNonceError(
            AddressInvalidNonceError::new(FIRST, 4, expected),
        )),
    )))
}

/// A nonce refusal is never an invitation to sign again. From the first node reached, with
/// nothing sent before it, it is the top-up's answer and comes back at once, classed as
/// possibly sent. From nodes behind on the nonce, which the dispatches ask past, it is not the
/// reason the send ended, so the result is waited for.
#[tokio::test]
async fn should_not_report_a_nonce_refusal_of_the_first_broadcast_as_safe_to_retry() {
    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    let transition = spend();
    for (expected, is_the_reason) in [(5, true), (3, false)] {
        let broadcast = || {
            track_broadcast(&transition, 2, || {
                std::future::ready(Err(nonce_refusal(expected)))
            })
        };

        let mut waited = false;
        let failed_wait: WalletResult<(AddressInfos, Credits, ResponseMetadata)> =
            settle_top_up(&submitted, BALANCE_BEFORE, broadcast().await, || {
                waited = true;
                std::future::ready(Err(nonce_refusal(expected)))
            })
            .await;
        assert_eq!(waited, !is_the_reason, "{expected}: the result wait");
        let error = failed_wait.unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::MaybeSent,
            "{expected}"
        );
        assert!(!error.is_retryable(), "{expected}: {error:?}");
        assert_eq!(error.is_platform_refusal(), is_the_reason, "{expected}");
        assert_matches!(
                &error,
                PlatformWalletError::Sdk(e)
                    if e.is_state_transition_result_unconfirmed() != is_the_reason,
            "{expected}: {error:?}");

        let proved = settle_top_up(&submitted, BALANCE_BEFORE, broadcast().await, || {
            std::future::ready(Ok((
                proved(&[(FIRST, Some(4)), (SECOND, Some(9))]),
                777,
                ResponseMetadata::default(),
            )))
        })
        .await;
        if is_the_reason {
            assert_matches!(&proved, Err(error) if error.is_platform_refusal(),
                "{expected}: {proved:?}");
        } else {
            assert_matches!(&proved, Ok((_, 777, _)), "{expected}: {proved:?}");
        }
    }
}

/// A refusal that follows a dispatch that may have been delivered can be that dispatch's
/// effect (the nonce it used), so it is not the top-up's answer: the result is waited for, and
/// a proved result stands.
#[tokio::test]
async fn should_wait_for_the_result_when_a_refusal_follows_a_dispatch_that_may_have_been_delivered()
{
    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    let transition = spend();
    let mut dispatched = 0;
    let broadcast = track_broadcast(&transition, 2, || {
        dispatched += 1;
        std::future::ready(Err(match dispatched {
            1 => dash_sdk::Error::DapiClientError(DapiClientError::Transport(
                TransportError::Grpc(Status::deadline_exceeded("no answer in time")),
            )),
            _ => nonce_refusal(5),
        }))
    })
    .await;
    // The last error alone reads as a definite refusal.
    assert_matches!(
        &broadcast.delivery,
        BroadcastDelivery::MaybeDelivered(e) if e.is_definite_consensus_refusal()
    );

    let mut waited = false;
    let result = settle_top_up(&submitted, BALANCE_BEFORE, broadcast, || {
        waited = true;
        std::future::ready(Ok((
            proved(&[(FIRST, Some(4)), (SECOND, Some(9))]),
            777,
            ResponseMetadata::default(),
        )))
    })
    .await;

    assert!(waited, "the result wait must run");
    assert_matches!(&result, Ok((_, 777, _)), "{result:?}");
}

#[tokio::test]
async fn should_report_a_top_up_refused_before_sending_without_waiting() {
    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    let result = settle_top_up(
        &submitted,
        BALANCE_BEFORE,
        BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
            DapiClientError::NoAvailableAddresses,
        ))
        .into(),
        || -> std::future::Ready<Result<(_, _, ResponseMetadata), dash_sdk::Error>> {
            panic!("a top-up that was never sent must not wait")
        },
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(e) if !e.is_state_transition_result_unconfirmed());
}
