//! What a shield from Platform addresses is priced at, and what refuses it for its price.

use std::assert_matches;
use std::collections::BTreeSet;

use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::AddressWitness;
use dpp::identity::KeyType;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::util::ml_dsa_65;

use super::*;
use crate::error::PaymentDelivery;

const POST_QUANTUM: PlatformAddress = PlatformAddress::P2pqkh([1; 32]);
const PRINCIPAL: Credits = 1_000_000;

fn inputs() -> BTreeMap<PlatformAddress, Credits> {
    BTreeMap::from([(POST_QUANTUM, PRINCIPAL)])
}

fn mock_sdk() -> dash_sdk::Sdk {
    dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap()
}

/// Platform proves `balance` of the address.
async fn proving(balance: Credits) -> Arc<dash_sdk::Sdk> {
    let mut sdk = mock_sdk();
    let info = AddressInfo {
        address: POST_QUANTUM,
        nonce: 6,
        balance,
    };
    sdk.mock()
        .expect_fetch_many::<PlatformAddress, AddressInfo, _, AddressInfos>(
            BTreeSet::from([POST_QUANTUM]),
            Some(AddressInfos::from_iter([(POST_QUANTUM, Some(info))])),
        )
        .await
        .unwrap();
    Arc::new(sdk)
}

/// A shield of `inputs` with the witness of a post-quantum key.
fn signed(inputs: NoncedShieldInputs) -> StateTransition {
    ShieldTransitionV0 {
        inputs,
        actions: vec![],
        amount: PRINCIPAL,
        anchor: [7; 32],
        proof: vec![8; 7_000],
        binding_signature: [9; 64],
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        user_fee_increase: 0,
        input_witnesses: vec![AddressWitness::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            public_key: vec![2; ml_dsa_65::PUBLIC_KEY_SIZE].into(),
            signature: vec![3; ml_dsa_65::SIGNATURE_SIZE].into(),
            store_public_key: false,
        }],
    }
    .into()
}

/// A shield is priced at the version its inputs were chosen at. When the network applies another
/// one, as with an SDK pinned to an older version, it is refused before anything is read.
#[tokio::test]
async fn should_refuse_a_shield_priced_at_a_version_the_network_does_not_run() {
    let older = PlatformVersion::get(15).unwrap();
    let pinned = dash_sdk::SdkBuilder::new_mock()
        .with_version(older)
        .build()
        .unwrap();
    pinned
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let sdk = Arc::new(pinned);

    let refused = PricedShieldInputs::new(&sdk, inputs(), older)
        .err()
        .unwrap();

    assert_matches!(refused, PlatformWalletError::ShieldedBuildError(_));
}

/// The network moves to another version between the pricing and the signature: the shield is not
/// sent at a price that network does not charge.
#[tokio::test]
async fn should_refuse_a_signed_shield_when_the_network_moved_from_its_version() {
    let sdk = proving(Credits::MAX).await;
    let version = PlatformVersion::latest();
    let priced = PricedShieldInputs::new(&sdk, inputs(), version).unwrap();
    let signed = signed(priced.with_next_nonces(&sdk).await.unwrap());
    priced.ensure_cover(&sdk, &signed).await.unwrap();

    sdk.mock_verified_protocol_version(version.protocol_version - 1)
        .unwrap();

    assert_matches!(
        priced.ensure_cover(&sdk, &signed).await,
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
}

/// The first input is claimed with the fee on top, over the next nonce of its address.
#[tokio::test]
async fn should_claim_the_fee_on_the_first_input_over_its_next_nonce() {
    let sdk = proving(Credits::MAX).await;
    let version = PlatformVersion::latest();
    let priced = PricedShieldInputs::new(&sdk, inputs(), version).unwrap();

    let nonced = priced.with_next_nonces(&sdk).await.unwrap();

    let least = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, version).unwrap();
    assert_eq!(
        nonced,
        BTreeMap::from([(POST_QUANTUM, (7, PRINCIPAL + least))])
    );
}

/// Only the signer knows the witness of a post-quantum address, so the archive fee of its bytes is
/// known once it is signed. An address that holds the claim and not that fee is refused, unsent.
#[tokio::test]
async fn should_check_the_first_input_covers_the_fee_of_the_signed_bytes() {
    let version = PlatformVersion::latest();
    let least = compute_minimum_shielded_fee(SHIELD_NUM_ACTIONS, version).unwrap();
    let needed = |signed: &StateTransition| {
        PRINCIPAL + signed_shield_fee(signed, version).expect("the fee of the signed bytes")
    };
    let bytes = signed(BTreeMap::from([(POST_QUANTUM, (7, PRINCIPAL + least))]));
    let needed = needed(&bytes);
    assert!(needed > PRINCIPAL + least);

    for (balance, covers) in [(needed, true), (needed - 1, false)] {
        let sdk = proving(balance).await;
        let priced = PricedShieldInputs::new(&sdk, inputs(), version).unwrap();
        let signed = signed(priced.with_next_nonces(&sdk).await.unwrap());

        let checked = priced.ensure_cover(&sdk, &signed).await;

        if covers {
            checked.unwrap();
            continue;
        }
        let refused = checked.unwrap_err();
        assert_matches!(
            refused,
            PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
                if available == balance && required == needed
        );
        assert_eq!(
            refused.before_dispatch().payment_delivery(),
            PaymentDelivery::NotSent
        );
    }
}
