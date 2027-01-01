//! What refuses a shield from an identity before it is signed, and its activity row.

use std::assert_matches;

use dpp::version::feature_initial_protocol_versions::SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION;

use super::*;
use crate::error::PaymentDelivery;
use crate::test_support::fixtures::{self, identifier};
use crate::wallet::shielded::operations::expect_epoch_refresh;
use crate::wallet::shielded::InMemoryShieldedStore;

const AMOUNT: Credits = 1_000_000;

fn identity_id() -> Identifier {
    identifier(0x71)
}

fn least_fee() -> Credits {
    compute_shielded_identity_balance_write_fee(SPEND_MIN_ACTIONS, PlatformVersion::latest())
        .unwrap()
}

fn sdk_at(version: &'static PlatformVersion) -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .unwrap()
}

/// Platform proves `balance` of the identity, or that it holds none.
async fn proving(mut sdk: dash_sdk::Sdk, balance: Option<Credits>) -> dash_sdk::Sdk {
    sdk.mock()
        .expect_fetch::<IdentityBalance, Identifier>(identity_id(), balance)
        .await
        .unwrap();
    sdk
}

#[track_caller]
fn assert_insufficient(error: &PlatformWalletError, required: Credits, available: Credits) {
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::InsufficientIdentityCredits {
            identity_id: of,
            required: needs,
            available: has,
        } if *of == identity_id() && *needs == required && *has == available
    );
}

#[tokio::test]
async fn should_take_a_proved_balance_that_covers_the_amount_and_the_least_fee_and_no_less() {
    let required = AMOUNT + least_fee();

    let covers = proving(fixtures::latest_sdk(), Some(required)).await;
    let short = proving(fixtures::latest_sdk(), Some(required - 1)).await;

    let available = identity_credits_covering_shield(&covers, identity_id(), AMOUNT).await;
    assert_eq!(available.unwrap(), required);
    let error = identity_credits_covering_shield(&short, identity_id(), AMOUNT)
        .await
        .unwrap_err();
    assert_insufficient(&error, required, required - 1);
}

/// The fee floor leaves out what the signed bytes add, so a balance between the two passes the
/// first check and is refused once they are known.
#[test]
fn should_refuse_a_signed_shield_whose_bytes_cost_more_than_is_left() {
    let version = PlatformVersion::latest();
    let signed_len = 3_000;
    let required = AMOUNT + with_archive(least_fee(), signed_len, version).unwrap();
    assert!(required > AMOUNT + least_fee());
    let check = |available| {
        ensure_credits_cover_signed_shield(identity_id(), AMOUNT, available, signed_len, version)
    };

    check(required).unwrap();
    assert_insufficient(&check(required - 1).unwrap_err(), required, required - 1);
}

#[tokio::test]
async fn should_refuse_an_identity_shield_below_its_activation_version() {
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1).unwrap();

    let refused = identity_credits_covering_shield(&sdk_at(below), identity_id(), AMOUNT).await;

    assert_matches!(
        refused,
        Err(PlatformWalletError::Sdk(
            dash_sdk::Error::ProtocolVersionNotActive {
                required: SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION,
                pinned: true,
                ..
            }
        ))
    );
}

#[tokio::test]
async fn should_let_an_unpinned_sdk_seeded_below_activation_learn_the_network_s_version() {
    let below = PlatformVersion::get(SHIELD_FROM_IDENTITY_INITIAL_PROTOCOL_VERSION - 1).unwrap();
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_initial_version(below)
        .build()
        .unwrap();
    expect_epoch_refresh(&mut sdk).await;
    let required = AMOUNT + least_fee();
    let sdk = proving(sdk, Some(required)).await;

    let available = identity_credits_covering_shield(&sdk, identity_id(), AMOUNT).await;

    assert_eq!(available.unwrap(), required);
}

#[tokio::test]
async fn should_tell_an_identity_with_no_balance_on_platform_from_a_read_that_failed() {
    let none = proving(fixtures::latest_sdk(), None).await;
    let unread = fixtures::latest_sdk();

    let absent = identity_credits_covering_shield(&none, identity_id(), AMOUNT).await;
    assert_matches!(
        absent,
        Err(PlatformWalletError::IdentityBalanceUnavailable(of)) if of == identity_id()
    );
    let failed = identity_credits_covering_shield(&unread, identity_id(), AMOUNT).await;
    assert_matches!(
        failed,
        Err(PlatformWalletError::Sdk(error))
            if error.to_string().contains("mock expectation not found")
    );
}

/// A bundle none of whose outputs the account sees would leave the shield without a row: it is
/// refused before it is recorded as sent.
#[tokio::test]
async fn should_refuse_a_shield_whose_bundle_shows_the_account_no_output() {
    let id = SubwalletId::new([4; 32], 0);
    let store = Arc::new(RwLock::new(InMemoryShieldedStore::new()));
    let keys = fixtures::orchard_keys(&[0x42; 32], 0).viewing_keys();
    let own_kind = ShieldedActivityKind::ShieldFromIdentity {
        identity_id: identity_id().to_buffer(),
    };
    let output = ShieldOutput::new(id, keys, None, own_kind, AMOUNT, [0; 36]).unwrap();

    let refused = output
        .stage_row(
            &store,
            &redrive_tests::identity_shield_transition(identity_id().to_buffer(), 1),
        )
        .await;

    assert_matches!(
        refused.err(),
        Some(PlatformWalletError::ShieldedBuildError(_))
    );
    assert!(store.read().await.get_activity_ids(id).unwrap().is_empty());
}
