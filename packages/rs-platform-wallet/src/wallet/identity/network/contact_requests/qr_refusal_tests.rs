use super::super::dpns_marketplace::tests::mock_sdk_answering_dpns_domain_query;
use super::*;
use crate::test_support::prelude::*;
use crate::test_support::signing::{wallet_with_signing_keys_on, KeyFilter};
use crate::wallet::identity::crypto::auto_accept::{
    encode_auto_accept_key_blob, encode_dashpay_contact_uri,
};
use crate::PaymentDelivery;
use dash_sdk::query_types::Documents;
use dpp::document::DocumentV0;
use dpp::platform_value::Value;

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
    let crypto = SeedCryptoProvider::from_seed([7; 64].into(), Network::Testnet);
    wallet
        .test_dashpay()
        .send_contact_request_from_qr(&Identifier::default(), uri, &KeyFilter(|_| true), &crypto)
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
