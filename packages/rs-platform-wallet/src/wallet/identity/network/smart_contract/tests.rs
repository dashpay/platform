use super::super::decision_proposal::tests::{owner, proposals_sdk, FixedSignatureSigner};
use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{
    identity, lock_checking_signer, wallet_with_identity_on, CancelledPrompt,
};
use crate::PaymentDelivery;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::smart_contract::action::ContractDeposit;
use dpp::smart_contract::asset::{ContractAmount, ContractAsset};
use dpp::state_transition::smart_contract_transition::methods::SmartContractTransitionMethodsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use std::collections::BTreeMap;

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
    assert_broadcast_by(signing_identity(), action, key_id).await;
}

async fn assert_broadcast_by(signing_identity: Identity, action: SmartContractAction, key_id: u32) {
    let mut sdk = sdk_answering_the_nonce().await;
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

/// An identity whose only authentication key, of the critical level, is bound to `contract_id`.
fn identity_bound_to(contract_id: Identifier) -> Identity {
    let mut identity = signing_identity();
    identity.set_public_keys(BTreeMap::new());
    identity.add_public_key(
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::CRITICAL,
            key_type: KeyType::ECDSA_SECP256K1,
            data: vec![3; 33].into(),
            contract_bounds: Some(ContractBounds::SingleContract { id: contract_id }),
            ..Default::default()
        }
        .into(),
    );
    identity
}

#[tokio::test]
async fn should_sign_a_call_with_a_key_bound_to_the_contract() {
    let call = ContractCall {
        deposits: vec![ContractAmount {
            asset: ContractAsset::Credits,
            amount: 5,
        }],
        ..call()
    };
    let action = call.into_action(PlatformVersion::latest()).unwrap();
    assert_broadcast_by(identity_bound_to(CONTRACT_ID), action, 1).await;
}

#[tokio::test]
async fn should_not_choose_a_bound_key_for_what_it_may_not_sign() {
    let call = |deposits| {
        let call = ContractCall { deposits, ..call() };
        call.into_action(PlatformVersion::latest()).unwrap()
    };
    let token = ContractAmount {
        asset: ContractAsset::Token {
            token_id: Identifier::new([4; 32]),
        },
        amount: 5,
    };
    let elsewhere = Identifier::new([0xEF; 32]);
    for (bound_to, action) in [
        (elsewhere, call(vec![])),
        (CONTRACT_ID, call(vec![token])),
        (CONTRACT_ID, deposit()),
    ] {
        let wallet = wallet_with_identity_on(proposals_sdk(), identity_bound_to(bound_to)).await;
        let error = wallet
            .identity()
            .act_on_smart_contract_with_signer(
                &owner(),
                &CONTRACT_ID,
                action,
                &FixedSignatureSigner,
            )
            .await
            .unwrap_err();
        assert_matches!(error, PlatformWalletError::NoUsableSigningKey { .. });
    }
}

/// Platform refuses a change of a contract's code by a key with a budget or an expiry, so the
/// wallet takes none for it, even when the identity has no other. The same key signs a deposit.
#[tokio::test]
async fn should_not_change_the_code_of_a_contract_with_a_key_with_limits() {
    let with_only = |budget, expires_at| {
        let mut identity = signing_identity();
        let key = identity.public_keys()[&1].clone();
        identity.set_public_keys(BTreeMap::new());
        identity.add_public_key(key.with_limits(budget, expires_at));
        identity
    };
    for limited in [
        with_only(Some(1_000), None),
        with_only(None, Some(u64::MAX)),
    ] {
        let wallet = wallet_with_identity_on(proposals_sdk(), limited.clone()).await;
        let error = wallet
            .identity()
            .act_on_smart_contract_with_signer(
                &owner(),
                &CONTRACT_ID,
                SmartContractAction::CancelPendingVersion { version: 2 },
                &FixedSignatureSigner,
            )
            .await
            .unwrap_err();
        assert_matches!(&error, PlatformWalletError::NoUsableSigningKey { .. });
        assert!(error.to_string().contains("budget"), "{error}");
        assert_broadcast_by(limited, deposit(), 1).await;
    }
    let unlimited = SmartContractAction::CancelPendingVersion { version: 2 };
    assert_broadcast_with_key(unlimited, 1).await;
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
