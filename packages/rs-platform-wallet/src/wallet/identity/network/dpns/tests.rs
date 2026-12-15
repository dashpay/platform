use super::*;
use crate::PaymentDelivery;
use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;

fn key_unavailable() -> dash_sdk::Error {
    dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
        "{}no key for the domain",
        crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
    )))
}

/// The signer refusing before the preorder went out sent nothing; after
/// the preorder it refuses the domain of a registration already under
/// way, so the failure is not `NotSent`. Either way the error keeps the
/// key-unavailable diagnostic under `Sdk` (FFI code 31).
#[test]
fn should_class_a_domain_refusal_after_the_preorder_as_dispatched() {
    let before = dpns_registration_failure(key_unavailable(), "alice", false);
    assert_eq!(before.payment_delivery(), PaymentDelivery::NotSent);

    let after = dpns_registration_failure(key_unavailable(), "alice", true);
    assert_eq!(after.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!after.is_retryable());
    assert!(matches!(
        after.dispatched_source(),
        PlatformWalletError::Sdk(_)
    ));
    assert_eq!(after.to_string(), before.to_string());

    let transport =
        dpns_registration_failure(dash_sdk::Error::Generic("transport".into()), "alice", false);
    assert!(matches!(
        transport,
        PlatformWalletError::InvalidIdentityData(_)
    ));
}

/// A signer with no key for anything it is asked to sign: the SDK's
/// "key unavailable" refusal, `NotSent` on its own.
#[derive(Debug)]
struct KeylessSigner;

#[async_trait]
impl Signer<IdentityPublicKey> for KeylessSigner {
    async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic(format!(
            "{}no key for the domain",
            crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
        )))
    }
    async fn sign_create_witness(
        &self,
        _: &IdentityPublicKey,
        _: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        unreachable!("a DPNS registration signs no witness")
    }
    fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
        true
    }
}

/// A mock SDK for registering `abc2025` (not contested: it holds a digit other than 0 and
/// 1) as the identity `wallet_with_signing_keys_on` registers (`Identifier::default()`).
/// It answers the DPNS contract, the query for that identity's pending preorder of the
/// name (holding one, paid for earlier, when `pending_preorder`), and the identity
/// contract nonce the next transition is built at. It answers no broadcast.
async fn registration_sdk(pending_preorder: bool) -> dash_sdk::Sdk {
    use dash_sdk::drive::query::{SelectProjection, WhereClause, WhereOperator};
    use dash_sdk::platform::documents::document_query::DocumentQuery;
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dashcore::hashes::sha256d;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::SystemDataContract;
    use dpp::document::DocumentV0;
    use dpp::document::DocumentV0Getters;
    use dpp::platform_value::Value;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;

    let contract = load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
        .expect("the DPNS contract loads");
    let mut sdk = dash_sdk::SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .expect("the mock SDK builds");
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("the DPNS fetch is expected");

    let owner = Identifier::default();
    let name_hash = Value::Bytes32(sha256d::Hash::hash(b"abc2025.dash").to_byte_array());
    let mut documents = dash_sdk::query_types::Documents::new();
    if pending_preorder {
        let pending = dpp::document::Document::V0(DocumentV0 {
            id: Identifier::new([7u8; 32]),
            owner_id: owner,
            properties: BTreeMap::from([("nameHash".to_string(), name_hash.clone())]),
            ..Default::default()
        });
        documents.insert(pending.id(), Some(pending));
    }
    let dpns_id = contract.id();
    let query = DocumentQuery {
        select: SelectProjection::documents(),
        data_contract: Arc::new(contract),
        document_type_name: "preorder".to_string(),
        where_clauses: vec![
            WhereClause {
                field: "$ownerId".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(owner.to_buffer()),
            },
            WhereClause {
                field: "nameHash".to_string(),
                operator: WhereOperator::Equal,
                value: name_hash,
            },
        ],
        time_range_clauses: vec![],
        integer_range_clauses: vec![],
        sub_queries: vec![],
        group_by: vec![],
        having: vec![],
        order_by_clauses: vec![],
        limit: 1,
        offset: None,
        start: None,
    };
    sdk.mock()
        .expect_fetch_many::<Identifier, dpp::document::Document, _, dash_sdk::query_types::Documents>(
            query,
            Some(documents),
        )
        .await
        .expect("the pending-preorder query is expected");
    // A transition is built at the next identity contract nonce, then signed.
    sdk.mock()
        .expect_fetch((owner, dpns_id), Some(IdentityContractNonceFetcher(1)))
        .await
        .expect("the nonce read is expected");
    sdk
}

/// The wallet's registration watches the SDK's preorder callback: here
/// the SDK finds the identity's pending preorder of the name (on Platform,
/// paid for earlier) and reveals it, then the signer refuses the domain.
/// That refusal ends a registration already under way, so it is not
/// `NotSent`; a registration that stopped watching the callback would
/// report the bare signer refusal as `NotSent`.
#[tokio::test]
async fn should_class_a_domain_refusal_after_a_revealed_preorder_as_dispatched() {
    use super::super::signing_key::tests::wallet_with_signing_keys_on;
    use crate::wallet::persister::NoPlatformPersistence;

    let owner = Identifier::default();
    let wallet = wallet_with_signing_keys_on(
        registration_sdk(true).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;

    let error = wallet
        .identity()
        .register_name_with_external_signer(&owner, "abc2025", None, &KeylessSigner)
        .await
        .expect_err("the signer refuses the domain");

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(m)))
                if m.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
        ),
        "{error:?}"
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());
}

/// A registration whose first signing key the host reports unavailable when asked to sign
/// its preorder is submitted with the next eligible key (#6588): one preorder is signed,
/// with the second key, so one is sent (see `assert_sent_once_with_the_next_key`), and the
/// mock's refusal of that broadcast ends the registration before its domain.
#[tokio::test]
async fn should_register_with_the_next_key_the_signer_holds() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;

    // No preorder of the name is pending, so the registration preorders it.
    let owner = Identifier::default();
    let wallet = wallet_with_signing_keys_on(
        registration_sdk(false).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[1]);

    let error = wallet
        .identity()
        .register_name_with_external_signer(&owner, "abc2025", None, &signer)
        .await
        .expect_err("the mock answers no broadcast");

    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
}

/// The next key is chosen from the identity as the wallet holds it then: key 2, disabled
/// while the host refused key 1 for the preorder, is not asked, and key 3 signs the one
/// preorder sent.
#[tokio::test]
async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
    use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;

    let owner = Identifier::default();
    let (wallet, signer) = wallet_and_signer_disabling_key_2(registration_sdk(false).await).await;

    let error = wallet
        .identity()
        .register_name_with_external_signer(&owner, "abc2025", None, &signer)
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {error:?}"
    );
}

/// A preorder revealed from an earlier registration takes no signature, so a domain whose
/// first key the host reports unavailable is signed with the next key (#6588): the one
/// transition sent creates the domain, signed with key 2, and it ends a registration
/// already under way (not `NotSent`).
#[tokio::test]
async fn should_reveal_a_pending_preorder_with_the_next_key_the_signer_holds() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, wallet_with_signing_keys_on, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;

    let wallet = wallet_with_signing_keys_on(
        registration_sdk(true).await,
        Arc::new(NoPlatformPersistence),
    )
    .await;
    let signer = MismatchedStoredKeys::new(&[1]);

    let error = wallet
        .identity()
        .register_name_with_external_signer(&Identifier::default(), "abc2025", None, &signer)
        .await
        .expect_err("the mock answers no broadcast");

    assert_sent_once_with_the_next_key(&signer, &[1], 2, &error);
    // The one transition the mock was sent names the domain document type, not the
    // preorder one: no preorder was signed.
    let listed = |word: &[u8]| {
        word.iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let sent = format!("{error:?}");
    assert!(sent.contains(&listed(b"domain")), "{sent}");
    assert!(!sent.contains(&listed(b"preorder")), "{sent}");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}
