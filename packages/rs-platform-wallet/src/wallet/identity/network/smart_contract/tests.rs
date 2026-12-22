use super::super::decision_proposal::tests::{owner, proposals_sdk, FixedSignatureSigner};
use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{
    identity, lock_checking_signer, wallet_with_identity_on, CancelledPrompt,
};
use crate::PaymentDelivery;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::smart_contract::action::ContractDeposit;
use dpp::smart_contract::asset::{ContractAmount, ContractAsset};
use dpp::state_transition::smart_contract_transition::methods::SmartContractTransitionMethodsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;

const STORED_NONCE: u64 = 9;
const CONTRACT_ID: Identifier = Identifier::new([0xEE; 32]);
const HIGH_KEY_ID: u32 = 3;

/// An identity with the critical keys 1 and 2, and one of the high level.
fn signing_identity() -> Identity {
    let mut identity = identity(
        Purpose::AUTHENTICATION,
        SecurityLevel::CRITICAL,
        KeyType::ECDSA_SECP256K1,
    );
    identity.add_public_key(
        IdentityPublicKeyV0 {
            id: HIGH_KEY_ID,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ECDSA_SECP256K1,
            data: vec![3; 33].into(),
            ..Default::default()
        }
        .into(),
    );
    identity
}

fn call() -> ContractCall {
    ContractCall::new("count.add", vec![], 1_000_000)
}

fn deposit() -> SmartContractAction {
    SmartContractAction::Deposit(ContractDeposit {
        bucket: "pot".to_string(),
        amounts: vec![ContractAmount {
            asset: ContractAsset::Credits,
            amount: 5,
        }],
    })
}

async fn sdk_answering_the_nonce() -> dash_sdk::Sdk {
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(
            (owner(), CONTRACT_ID),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    sdk
}

async fn assert_broadcast_with_key(action: SmartContractAction, key_id: u32) {
    let mut sdk = sdk_answering_the_nonce().await;
    let signing_identity = signing_identity();
    let wallet = wallet_with_identity_on(sdk.clone(), signing_identity.clone()).await;

    let error = wallet
        .identity()
        .act_on_smart_contract_with_signer(
            &owner(),
            &CONTRACT_ID,
            action.clone(),
            &FixedSignatureSigner,
        )
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::Sdk(_));
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);

    let expected = SmartContractTransition::try_from_identity_with_signer(
        &signing_identity,
        &key_id,
        CONTRACT_ID,
        action,
        STORED_NONCE + 1,
        0,
        &FixedSignatureSigner,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    let broadcast = expected.broadcast_request_for_state_transition().unwrap();
    assert!(sdk.mock().request_count(&broadcast).await > 0);
}

#[tokio::test]
async fn should_sign_a_call_that_moves_nothing_with_a_high_key() {
    let action = call().into_action(PlatformVersion::latest()).unwrap();
    assert_broadcast_with_key(action, HIGH_KEY_ID).await;
}

#[tokio::test]
async fn should_sign_an_action_that_moves_value_with_a_critical_key() {
    assert_broadcast_with_key(deposit(), 1).await;
}

#[tokio::test]
async fn should_refuse_an_identity_the_wallet_does_not_hold() {
    let wallet = wallet_with_identity_on(proposals_sdk(), signing_identity()).await;
    let stranger = Identifier::new([5; 32]);
    let error = wallet
        .identity()
        .call_smart_contract_with_signer(&stranger, &CONTRACT_ID, call(), &FixedSignatureSigner)
        .await
        .unwrap_err();
    assert_matches!(error, PlatformWalletError::IdentityNotFound(missing) if missing == stranger);
}

#[tokio::test]
async fn should_ask_the_signer_for_a_key_with_the_wallet_lock_released() {
    let wallet = wallet_with_identity_on(proposals_sdk(), signing_identity()).await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .call_smart_contract_with_signer(&owner(), &CONTRACT_ID, call(), &signer)
        .await
        .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_report_a_call_whose_signature_was_cancelled_as_not_sent() {
    let sdk = sdk_answering_the_nonce().await;
    let wallet = wallet_with_identity_on(sdk, signing_identity()).await;
    let signer = CancelledPrompt::default();
    let error = wallet
        .identity()
        .call_smart_contract_with_signer(&owner(), &CONTRACT_ID, call(), &signer)
        .await
        .unwrap_err();
    assert_eq!(signer.times_asked(), 1, "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}
