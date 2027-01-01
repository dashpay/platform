use super::super::dpns_marketplace::tests::mock_sdk_answering_dpns_domain_query;
use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{wallet_with_signing_keys_on, KeyFilter};
use crate::wallet::identity::crypto::auto_accept::{
    encode_auto_accept_key_blob, encode_dashpay_contact_uri,
};
use crate::wallet::identity::network::SeedCryptoProvider;
use crate::PaymentDelivery;
use dash_sdk::query_types::Documents;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::document::{Document, DocumentV0};
use dpp::platform_value::Value;
use platform_encryption::AutoAcceptKey;

const USERNAME: &str = "recipient";

fn contact_qr() -> String {
    let key = EcdsaSecretKey::from_bytes(&[7; 32]).unwrap();
    encode_dashpay_contact_uri(USERNAME, &encode_auto_accept_key_blob(&key, u32::MAX))
}

/// The answer to a lookup of a name that points at `owner`.
fn name_of(owner: Identifier) -> Documents {
    let id = Identifier::from([0xD0; 32]);
    let records = vec![(
        Value::Text("identity".to_string()),
        Value::Identifier(owner.to_buffer()),
    )];
    let domain = Document::V0(DocumentV0 {
        id,
        owner_id: owner,
        properties: BTreeMap::from([("records".to_string(), Value::Map(records))]),
        revision: Some(1),
        ..Default::default()
    });
    Documents::from_iter([(id, Some(domain))])
}

/// The error of a send from the QR `uri`, by a wallet whose network answers as `sdk` does.
async fn refusal_of(sdk: dash_sdk::Sdk, uri: &str) -> PlatformWalletError {
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let crypto = SeedCryptoProvider::from_seed([7; 64], Network::Testnet);
    wallet
        .test_dashpay()
        .send_contact_request_from_qr(
            &Identifier::default(),
            uri,
            ContactRequestIntent::First,
            crate::ShieldedAddressChoice::Give,
            &KeyFilter(|_| true),
            &crypto,
        )
        .await
        .unwrap_err()
}

fn assert_not_sent(error: &PlatformWalletError, reason: &str) {
    assert_matches!(error.dispatched_source(), PlatformWalletError::InvalidIdentityData(message)
        if message.contains(reason), "{error:?}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
}

#[tokio::test]
async fn should_report_a_code_that_is_no_contact_qr_as_not_sent() {
    let error = refusal_of(mock_testnet(), "https://example.org").await;
    assert_not_sent(&error, "not a dash: URI");
}

#[tokio::test]
async fn should_report_a_qr_that_names_no_identity_as_not_sent() {
    let sdk = mock_sdk_answering_dpns_domain_query(USERNAME, Documents::new()).await;
    let error = refusal_of(sdk, &contact_qr()).await;
    assert_not_sent(&error, "did not resolve to an identity");
}

/// The lookup itself fails, so whether the name exists stays unknown.
#[tokio::test]
async fn should_report_a_qr_whose_name_could_not_be_looked_up_as_not_sent() {
    let error = refusal_of(mock_testnet(), &contact_qr()).await;
    assert_not_sent(&error, "Failed to resolve DPNS name");
}

#[tokio::test]
async fn should_report_a_qr_with_an_unreadable_key_as_not_sent() {
    let owner = Identifier::from([0xBB; 32]);
    let sdk = mock_sdk_answering_dpns_domain_query(USERNAME, name_of(owner)).await;
    let error = refusal_of(sdk, &encode_dashpay_contact_uri(USERNAME, &[0; 5])).await;
    assert_not_sent(&error, "auto-accept key blob must be");
}

/// Whichever kind of key a code holds, an older request may be sent from it where the route names
/// one: with a proof from a key for the older types, and without from one for key exchanges. The
/// send of the other kind is refused there, with nothing sent.
#[tokio::test]
async fn should_send_the_kind_the_route_names_from_either_kind_of_code() {
    let owner = Identifier::from([0xBB; 32]);
    let new_key = AutoAcceptKey::derive(&[7; 32], owner.as_bytes()).to_code(u32::MAX);
    for (code, proved) in [
        (contact_qr(), true),
        (encode_dashpay_contact_uri(USERNAME, &*new_key), false),
    ] {
        let sdk = mock_sdk_answering_dpns_domain_query(USERNAME, name_of(owner)).await;
        sdk.mock_verified_protocol_version(15).unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let (view, sender) = (wallet.test_dashpay(), Identifier::default());
        let read = |asked_for| view.read_scanned_code(&sender, &code, asked_for, Some(&owner));

        let (recipient, key) = read(ContactRequestRoute::Classical).await.unwrap();
        assert_eq!(recipient, owner);
        assert_eq!(
            matches!(older_proof(key), AutoAcceptProofSource::SignWithKey { .. }),
            proved
        );
        let refused = read(ContactRequestRoute::KeyExchange).await;
        assert_matches!(refused.err(), Some(PlatformWalletError::InvalidParameter(message))
            if message.contains("nothing was sent") && message.contains("older types"));
    }
}

/// The username of a code belongs to another identity than the one the caller asked its user about.
/// That is refused whichever way the request would go, before the route to the other one is asked.
#[tokio::test]
async fn should_refuse_a_code_whose_name_belongs_to_another_identity_than_expected() {
    let (expected, owner) = (Identifier::from([0xBA; 32]), Identifier::from([0xBB; 32]));
    for asked_for in [
        ContactRequestRoute::Classical,
        ContactRequestRoute::KeyExchange,
    ] {
        let sdk = mock_sdk_answering_dpns_domain_query(USERNAME, name_of(owner)).await;
        sdk.mock_verified_protocol_version(15).unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let (view, sender) = (wallet.test_dashpay(), Identifier::default());
        let refused = view
            .read_scanned_code(&sender, &contact_qr(), asked_for, Some(&expected))
            .await;
        let refused = refused.err().expect("refused").before_dispatch();
        assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
        assert!(!refused.is_retryable());
        assert_matches!(
            refused.dispatched_source(),
            PlatformWalletError::ContactCodeRecipientMismatch { expected: e, resolved: r }
                if (*e, *r) == (expected, owner)
        );
    }
}

/// Only the send of the kind the route names goes on. What the route says is missing is told.
#[test]
fn should_refuse_a_scan_that_has_to_go_another_way() {
    use ContactRequestRoute::{
        Classical, ClassicalKeysMissing, KeyExchange, KeyExchangeKeysMissing,
    };
    let (sender, recipient) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
    for (route, says) in [
        (Classical, "is sent with one of DashPay's older types"),
        (KeyExchange, "paid from shielded funds"),
        (KeyExchangeKeysMissing, "add its keys for those first"),
        (ClassicalKeysMissing, "add its keys for those first"),
    ] {
        for asked_for in [Classical, KeyExchange] {
            match refuse_another_route(route, asked_for, &sender, &recipient) {
                Ok(()) => assert_eq!(route, asked_for),
                Err(error) => {
                    assert_ne!(route, asked_for);
                    assert!(error.to_string().contains(says), "{route:?}: {error}");
                }
            }
        }
    }
}
