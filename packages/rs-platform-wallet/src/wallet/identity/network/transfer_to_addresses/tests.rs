use super::super::signing_key::tests::{wallet_with_transfer_keys, MismatchedStoredKeys};
use crate::error::PlatformWalletError;
use crate::PaymentDelivery;
use dpp::address_funds::PlatformAddress;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::prelude::Identifier;
use dpp::version::PlatformVersion;
use std::assert_matches;

async fn transfer_to(
    recipient: PlatformAddress,
    network: Option<u32>,
) -> (PlatformWalletError, MismatchedStoredKeys) {
    let wallet = wallet_with_transfer_keys(network).await;
    let signer = MismatchedStoredKeys::new(&[3]);
    let error = wallet
        .identity()
        .transfer_credits_to_addresses_with_external_signer(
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
