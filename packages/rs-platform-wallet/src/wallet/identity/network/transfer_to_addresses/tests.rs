use crate::error::PlatformWalletError;
use crate::outbox::kind::IdentityCreditTransferToAddresses;
use crate::test_support::cold_mock_sdk_on_network_at;
use crate::test_support::prelude::*;
use crate::test_support::signing::{
    wallet_with_signing_keys_on, wallet_with_transfer_keys, MismatchedStoredKeys,
};
use crate::wallet::identity::network::CreditSpend;
use crate::wallet::platform_addresses::p2pqkh::p2pqkh_addresses_since;
use crate::PaymentDelivery;
use dash_sdk::error::StateTransitionBroadcastError;
use dpp::address_funds::PlatformAddress;
use dpp::consensus::basic::state_transition::DeprecatedPlatformAddressTypeError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::codes::ErrorWithCode;
use dpp::consensus::ConsensusError;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use std::assert_matches;

/// The error a transfer to addresses the SDK failed ends with.
fn failure(error: dash_sdk::Error) -> PlatformWalletError {
    CreditSpend::TransferToAddresses(IdentityCreditTransferToAddresses {
        identity_id: Identifier::default(),
    })
    .failure(error)
}

async fn transfer_to(
    recipient: PlatformAddress,
    network: Option<u32>,
) -> (PlatformWalletError, MismatchedStoredKeys) {
    let wallet = wallet_with_transfer_keys(network).await;
    let signer = MismatchedStoredKeys::new(&[3]);
    let error = wallet
        .transfer_identity_credits_to_addresses(
            &Identifier::default(),
            [(recipient, 1_000_000)].into(),
            &signer,
            None,
        )
        .await
        .unwrap_err();
    (error, signer)
}

#[tokio::test]
async fn should_refuse_a_recipient_type_no_longer_credited_before_asking_the_signer() {
    let latest = PlatformVersion::latest().protocol_version;
    for recipient in [
        PlatformAddress::P2pkh([1; 20]),
        PlatformAddress::P2sh([2; 20]),
    ] {
        let (error, signer) = transfer_to(recipient, Some(latest)).await;

        assert_matches!(
            error.consensus_error(),
            Some(ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(refused)
            )) if refused.address() == &recipient,
            "{recipient}: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{recipient}"
        );
        assert!(signer.asked().is_empty(), "{recipient}: nothing was signed");
    }
}

#[tokio::test]
async fn should_refuse_a_transfer_as_not_sent_when_the_network_version_cannot_be_proved() {
    let (error, signer) = transfer_to(PlatformAddress::P2pqkh([8; 32]), None).await;

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::Sdk(dash_sdk::Error::Config(_)),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(signer.asked().is_empty(), "nothing was signed");
}

#[tokio::test]
async fn should_let_a_transfer_to_a_credited_recipient_type_reach_the_signer() {
    let latest = PlatformVersion::latest().protocol_version;
    for recipient in [
        PlatformAddress::P2pqkh([8; 32]),
        PlatformAddress::P2pqsh([9; 32]),
    ] {
        let (error, signer) = transfer_to(recipient, Some(latest)).await;

        assert!(!signer.asked().is_empty(), "{recipient}: {error:?}");
    }
}

#[tokio::test]
async fn should_refuse_a_post_quantum_recipient_as_not_active_on_a_network_without_them() {
    let since = p2pqkh_addresses_since();
    for recipient in [
        PlatformAddress::P2pqkh([8; 32]),
        PlatformAddress::P2pqsh([9; 32]),
    ] {
        let wallet = wallet_with_signing_keys_on(
            cold_mock_sdk_on_network_at(since - 1),
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let signer = MismatchedStoredKeys::new(&[3]);

        let error = wallet
            .transfer_identity_credits_to_addresses(
                &Identifier::default(),
                [(recipient, 1_000_000)].into(),
                &signer,
                None,
            )
            .await
            .unwrap_err();

        assert_matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required,
                pinned: false,
                ..
            }) if *required == since,
            "{recipient}: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{recipient}"
        );
        assert!(signer.asked().is_empty(), "{recipient}: nothing was signed");
    }
}

#[test]
fn should_keep_platform_s_verdict_of_a_refused_transfer() {
    let cause = ConsensusError::from(DeprecatedPlatformAddressTypeError::new(
        PlatformAddress::P2pkh([1; 20]),
    ));
    let refusals = [
        dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: cause.code(),
            message: cause.to_string(),
            cause: Some(cause.clone()),
            receipt: None,
            state_around_block: None,
        }),
        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(cause.clone()))),
    ];
    for refusal in refusals {
        let error = failure(refusal);

        assert_matches!(&error, PlatformWalletError::Sdk(_), "{error:?}");
        assert_eq!(error.consensus_error(), Some(&cause));
        assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    }
}

#[test]
fn should_keep_the_context_of_a_failed_transfer_without_a_verdict() {
    let error = failure(dash_sdk::Error::Generic("no node answered".into()));

    assert_matches!(&error, PlatformWalletError::InvalidIdentityData(message)
        if message == "Failed to transfer credits to addresses: SDK error: no node answered");
}
