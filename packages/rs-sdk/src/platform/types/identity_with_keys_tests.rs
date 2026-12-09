use super::identity_with_keys::{
    IdentityKeysPageQuery, IdentityWithKeysQuery, DASHPAY_CONTRACT_ID,
};
use crate::platform::types::identity::{IdentityRequest, PublicKeyHash};
use crate::platform::{Fetch, Query};
use crate::{Error, Sdk, SdkBuilder};
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::Version as UniqueRequestVersion;
use dapi_grpc::platform::v0::get_identity_request::Version as IdentityRequestVersion;
use dapi_grpc::platform::v0::identity_key_selection::Selection;
use dapi_grpc::platform::v0::{GetIdentityByPublicKeyHashRequest, GetIdentityRequest};
use dpp::dashcore::Network;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{
    Identity, IdentityPublicKey, IdentityV0, KeyID, KeyType, Purpose, SecurityLevel,
};
use dpp::prelude::Identifier;
use dpp::system_data_contracts::SystemDataContract;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::{
    IdentityKeyKind, IdentityKeySelection, IdentityKeysPage, IdentityLookup, IdentityWithKeys,
};
use std::collections::BTreeMap;

const PAGE: usize = 100;

/// A mock SDK on a network that a verified answer showed at `network`, or that no verified
/// answer has shown anything of.
fn sdk_on(network: Option<u32>) -> Sdk {
    let sdk = SdkBuilder::new_mock()
        .with_network(Network::Devnet)
        .with_version(PlatformVersion::latest())
        .build()
        .expect("expected a mock SDK");
    if let Some(network) = network {
        sdk.mock_verified_protocol_version(network)
            .expect("expected a mock SDK");
    }
    sdk
}

fn identity_of(key_count: u32) -> Identity {
    let public_keys = (0..key_count)
        .map(|id| {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ECDSA_SECP256K1,
                read_only: false,
                data: [id.to_be_bytes().as_slice(), &[3; 29]].concat().into(),
                disabled_at: None,
            }
            .into();
            (id, key)
        })
        .collect();
    IdentityV0 {
        id: Identifier::new([key_count as u8; 32]),
        public_keys,
        balance: 77,
        revision: 5,
    }
    .into()
}

fn keys_of(identity: &Identity, ids: std::ops::Range<KeyID>) -> BTreeMap<KeyID, IdentityPublicKey> {
    ids.map(|id| (id, identity.public_keys()[&id].clone()))
        .collect()
}

/// Registers the answers a node gives for `identity` page by page, page `n` read at
/// `revision_of_page(n)`: the first page with the identity's balance, then the page after
/// each full page.
async fn register_pages(sdk: &mut Sdk, identity: &Identity, revision_of_page: fn(u64) -> u64) {
    let key_count = identity.public_keys().len() as KeyID;
    let page_size = PAGE as KeyID;
    let mut start = 0;
    let mut number = 0;
    loop {
        let end = key_count.min(start + page_size);
        let next_start_after = (end - start == page_size).then(|| end - 1);
        let public_keys = keys_of(identity, start..end);
        let revision = revision_of_page(number);
        if number == 0 {
            sdk.mock()
                .expect_fetch(
                    identity.id(),
                    Some(IdentityWithKeys {
                        id: identity.id(),
                        balance: Some(identity.balance()),
                        revision,
                        public_keys,
                        next_start_after,
                    }),
                )
                .await
                .expect("expected to register the first page");
        } else {
            sdk.mock()
                .expect_fetch(
                    IdentityKeysPageQuery {
                        identity_id: identity.id(),
                        start_after: Some(start - 1),
                    },
                    Some(IdentityKeysPage {
                        identity_id: identity.id(),
                        revision,
                        public_keys,
                        next_start_after,
                    }),
                )
                .await
                .expect("expected to register a page");
        }
        if next_start_after.is_none() {
            break;
        }
        start = end;
        number += 1;
    }
}

#[tokio::test]
async fn should_put_together_a_250_key_identity_from_pages() {
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |_| 5).await;

    let fetched = Identity::fetch(&sdk, identity.id())
        .await
        .expect("expected the fetch to succeed")
        .expect("expected the identity");
    assert_eq!(fetched.public_keys().len(), 250);
    assert_eq!(fetched, identity);
}

#[tokio::test]
async fn should_read_the_page_after_a_full_last_page() {
    // An identity of exactly one page: the page is full, so only the page after it, which is
    // empty, shows that it was the last.
    let identity = identity_of(100);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |_| 5).await;

    let fetched = Identity::fetch(&sdk, identity.id())
        .await
        .expect("expected the fetch to succeed")
        .expect("expected the identity");
    assert_eq!(fetched, identity);
}

#[tokio::test]
async fn should_not_put_together_pages_read_at_different_revisions() {
    // The identity changes between the first page and the second every time it is read.
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |page| 5 + page).await;

    let error = Identity::fetch(&sdk, identity.id())
        .await
        .expect_err("pages of different revisions are not one identity");
    assert!(
        matches!(&error, Error::Generic(message) if message.contains("kept changing")),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_answer_an_identity_that_does_not_exist_with_none() {
    let mut sdk = sdk_on(Some(16));
    let absent = Identifier::new([9; 32]);
    sdk.mock()
        .expect_fetch::<IdentityWithKeys, _>(absent, None)
        .await
        .expect("expected to register the answer");
    assert_eq!(
        Identity::fetch(&sdk, absent)
            .await
            .expect("expected the fetch to succeed"),
        None
    );
}

#[tokio::test]
async fn should_read_an_identity_whole_until_the_network_is_proven_at_protocol_16() {
    for network in [None, Some(14), Some(15)] {
        let identity = identity_of(3);
        let mut sdk = sdk_on(network);
        // Only the request answered with the whole identity is registered: the fetch fails
        // if it sends any other.
        sdk.mock()
            .expect_fetch(identity.id(), Some(identity.clone()))
            .await
            .expect("expected to register the identity");
        let request: IdentityRequest = identity
            .id()
            .query(&sdk.query_settings())
            .expect("expected a request");
        assert!(
            matches!(
                request,
                IdentityRequest::GetIdentity(GetIdentityRequest {
                    version: Some(IdentityRequestVersion::V0(_))
                })
            ),
            "network {network:?}"
        );
        assert_eq!(
            Identity::fetch(&sdk, identity.id())
                .await
                .expect("expected the fetch to succeed"),
            Some(identity),
            "network {network:?}"
        );
    }
}

/// Tests across the workspace register a whole identity for an identity fetch. They must
/// read it back on a mock SDK of any network version, the ones that page included.
#[tokio::test]
async fn should_read_back_a_whole_identity_a_test_registered_on_a_network_that_pages() {
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    sdk.mock()
        .expect_fetch(identity.id(), Some(identity.clone()))
        .await
        .expect("expected to register the identity");
    assert_eq!(
        Identity::fetch(&sdk, identity.id())
            .await
            .expect("expected the fetch to succeed"),
        Some(identity)
    );
}

#[test]
fn should_ask_for_the_first_page_of_all_keys_once_the_network_is_proven_at_protocol_16() {
    let sdk = sdk_on(Some(16));
    let by_id: IdentityRequest = Identifier::new([1; 32])
        .query(&sdk.query_settings())
        .expect("expected a request");
    assert!(matches!(
        by_id,
        IdentityRequest::GetIdentity(GetIdentityRequest {
            version: Some(IdentityRequestVersion::V1(v1))
        }) if v1.keys.is_none() && v1.prove
    ));
    let by_hash: IdentityRequest = PublicKeyHash([2; 20])
        .query(&sdk.query_settings())
        .expect("expected a request");
    assert!(matches!(
        by_hash,
        IdentityRequest::GetIdentityByPublicKeyHash(GetIdentityByPublicKeyHashRequest {
            version: Some(UniqueRequestVersion::V1(v1))
        }) if v1.keys.is_none()
    ));
}

#[tokio::test]
async fn should_fetch_an_identity_with_the_default_keys() {
    let identity = identity_of(3);
    let mut sdk = sdk_on(Some(16));
    let query = IdentityWithKeysQuery::by_id(identity.id());
    let answer = IdentityWithKeys {
        id: identity.id(),
        balance: Some(identity.balance()),
        revision: identity.revision(),
        public_keys: keys_of(&identity, 2..3),
        next_start_after: None,
    };
    sdk.mock()
        .expect_fetch(query.clone(), Some(answer.clone()))
        .await
        .expect("expected to register the answer");

    assert_eq!(
        IdentityWithKeys::fetch(&sdk, query.clone())
            .await
            .expect("expected the fetch to succeed"),
        Some(answer)
    );

    // The request names the last key of the six kinds the key index holds, and DashPay's
    // two contact request keys.
    let IdentityRequest::GetIdentity(GetIdentityRequest {
        version: Some(IdentityRequestVersion::V1(request)),
    }) = query
        .query(&sdk.query_settings())
        .expect("expected a request")
    else {
        panic!("expected a request that selects keys");
    };
    let Some(Selection::SelectedKeys(selected)) = request.keys.and_then(|keys| keys.selection)
    else {
        panic!("expected keys named one by one");
    };
    assert!(selected.key_ids.is_empty());
    assert_eq!(selected.last_of_kinds.len(), IdentityKeyKind::every().len());
    assert_eq!(selected.last_of_kinds.len(), 6);
    assert_eq!(selected.current_contract_bound.len(), 2);
    for bound in &selected.current_contract_bound {
        assert_eq!(bound.contract_id, DASHPAY_CONTRACT_ID.to_vec());
        assert_eq!(bound.document_type_name.as_deref(), Some("contactRequest"));
    }
    assert_eq!(
        DASHPAY_CONTRACT_ID,
        SystemDataContract::Dashpay.id().to_buffer()
    );
}

#[test]
fn should_refuse_a_page_after_a_key_in_an_identity_request() {
    let sdk = sdk_on(Some(16));
    let query = IdentityWithKeysQuery::new(IdentityLookup::Id([1; 32])).with_keys(
        IdentityKeySelection::AllKeys {
            start_after: Some(99),
        },
    );
    let error = query
        .query(&sdk.query_settings())
        .expect_err("the pages after the first are read with the keys request");
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
}
