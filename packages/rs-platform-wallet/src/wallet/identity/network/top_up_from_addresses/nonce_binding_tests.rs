use super::*;
use crate::broadcast_outcome::track_delivery;
use dpp::consensus::state::address_funds::AddressInvalidNonceError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::StateTransition;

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
        std::assert_matches!(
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
        std::assert_matches!(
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

    let (_, balance, _) = bind_to_submitted_nonces(&submitted, BALANCE_BEFORE, proof())
        .expect("growth over Platform's balance stands");
    assert_eq!(balance, PROVED);
    let against_cache = bind_to_submitted_nonces(&submitted, STALE_CACHE, proof());
    std::assert_matches!(
            &against_cache,
            Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed());
}

/// The submitted nonces as [`bind`] signs them, as the inputs of a
/// signed address spend.
fn spend() -> StateTransition {
    AddressFundsTransferTransitionV0 {
        inputs: BTreeMap::from([(FIRST, (4, 1_000)), (SECOND, (9, 1_000))]),
        ..Default::default()
    }
    .into()
}

/// An endpoint's refusal of `FIRST` at the submitted nonce 4, expecting
/// `expected`.
fn nonce_refusal(expected: AddressNonce) -> dash_sdk::Error {
    dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
        ConsensusError::StateError(StateError::AddressInvalidNonceError(
            AddressInvalidNonceError::new(FIRST, 4, expected),
        )),
    )))
}

#[tokio::test]
async fn should_not_report_a_nonce_refusal_of_the_first_broadcast_as_safe_to_retry() {
    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    let transition = spend();
    for expected in [5, 3] {
        let delivery = || {
            track_delivery(&transition, 2, || {
                std::future::ready(Err(nonce_refusal(expected)))
            })
        };

        let mut waited = false;
        let failed_wait = settle_top_up(&submitted, BALANCE_BEFORE, delivery().await, || {
            waited = true;
            std::future::ready(Err(nonce_refusal(expected)))
        })
        .await;
        assert!(waited, "{expected}: the result wait must run");
        std::assert_matches!(
                &failed_wait,
                Err(PlatformWalletError::Sdk(e)) if e.is_state_transition_result_unconfirmed(),
            "{expected}: {failed_wait:?}");

        let proved = settle_top_up(&submitted, BALANCE_BEFORE, delivery().await, || {
            std::future::ready(Ok((
                proved(&[(FIRST, Some(4)), (SECOND, Some(9))]),
                777,
                ResponseMetadata::default(),
            )))
        })
        .await;
        std::assert_matches!(&proved, Ok((_, 777, _)), "{expected}: {proved:?}");
    }
}

#[tokio::test]
async fn should_report_a_top_up_refused_before_sending_without_waiting() {
    use dash_sdk::dapi_client::DapiClientError;

    let submitted = BTreeMap::from([(FIRST, 4), (SECOND, 9)]);
    let result = settle_top_up(
        &submitted,
        BALANCE_BEFORE,
        BroadcastDelivery::NeverDelivered(dash_sdk::Error::DapiClientError(
            DapiClientError::NoAvailableAddresses,
        )),
        || -> std::future::Ready<Result<_, dash_sdk::Error>> {
            panic!("a top-up that was never sent must not wait")
        },
    )
    .await;
    let error = result.unwrap_err();
    // The SDK error alone would read as possibly sent; the emitter knows
    // nothing left, so the host is told so instead of waiting.
    assert_eq!(
        error.payment_delivery(),
        crate::error::PaymentDelivery::NotSent,
        "{error:?}"
    );
    std::assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(e) if !e.is_state_transition_result_unconfirmed());
}
