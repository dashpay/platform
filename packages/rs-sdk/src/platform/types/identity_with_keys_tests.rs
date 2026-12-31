use super::identity_with_keys::{
    fetch_large_identity, fetch_whole_identity_within, IdentityKeysPageQuery,
    IdentityWithKeysQuery, WHOLE_IDENTITY_MAX_KEYS,
};
use crate::platform::proved_identity::fetch_proved_identity;
use crate::platform::types::identity::{IdentityRequest, PublicKeyHash};
use crate::platform::{Fetch, Query};
use crate::{Error, Sdk, SdkBuilder};
use dapi_grpc::platform::v0::get_identity_by_public_key_hash_request::Version as UniqueRequestVersion;
use dapi_grpc::platform::v0::get_identity_request::{
    GetIdentityRequestV0, Version as IdentityRequestVersion,
};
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
async fn should_not_put_together_pages_of_different_blocks() {
    // The second page is answered at a later block than the first every time. Its revision
    // is the first page's: a key's limits can change without the revision changing, so only
    // the block tells that the two pages are of one set of keys.
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |_| 5).await;
    sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
        IdentityKeysPageQuery {
            identity_id: identity.id(),
            start_after: Some(99),
        },
        1,
    );

    // One answer cannot hold this identity either: nothing is registered for that request.
    // The failure of that read comes back as it is, so that a caller can still tell a
    // failure worth another try from one that is not.
    let error = Identity::fetch(&sdk, identity.id())
        .await
        .expect_err("pages of different blocks are not one identity");
    assert!(
        matches!(
            &error,
            Error::DapiClientError(rs_dapi_client::DapiClientError::Mock(
                rs_dapi_client::mock::MockError::MockExpectationNotFound(_)
            ))
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_read_an_identity_in_one_answer_when_its_pages_are_never_of_one_block() {
    // An identity of many pages on a chain whose blocks come faster than its pages are read:
    // no attempt gets every page at one block. One answer still holds the identity, as it did
    // before pages existed, so it is read that way and stays readable.
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |_| 5).await;
    sdk.mock().set_response_height_for::<IdentityKeysPage, _>(
        IdentityKeysPageQuery {
            identity_id: identity.id(),
            start_after: Some(99),
        },
        1,
    );
    let in_one_answer = IdentityRequest::GetIdentity(
        GetIdentityRequestV0 {
            id: identity.id().to_vec(),
            prove: true,
        }
        .into(),
    );
    sdk.mock()
        .expect_fetch(in_one_answer, Some(identity.clone()))
        .await
        .expect("expected to register the identity");

    assert_eq!(
        Identity::fetch(&sdk, identity.id())
            .await
            .expect("expected the fetch to succeed"),
        Some(identity.clone())
    );
    // The budget holds for an identity read in one answer too.
    let error = fetch_whole_identity_within(&sdk, identity.id(), 249, None)
        .await
        .expect_err("an identity over the budget is refused however it is read");
    assert!(
        matches!(&error, Error::InvalidRequest(message) if message.contains("holds more than")),
        "{error:?}"
    );
}

#[tokio::test]
async fn should_hold_an_identity_read_in_one_answer_to_the_budget() {
    // A network that serves no pages answers with the whole identity. It is received and
    // verified first, then refused when it holds more keys than the caller reads up to.
    let identity = identity_of(3);
    let mut sdk = sdk_on(Some(15));
    sdk.mock()
        .expect_fetch(identity.id(), Some(identity.clone()))
        .await
        .expect("expected to register the identity");

    let error = fetch_whole_identity_within(&sdk, identity.id(), 2, None)
        .await
        .expect_err("an identity over the budget is refused");
    assert!(
        matches!(&error, Error::InvalidRequest(message) if message.contains("holds more than")),
        "{error:?}"
    );
    let (fetched, _) = fetch_whole_identity_within(&sdk, identity.id(), 3, None)
        .await
        .expect("an identity within the budget is read");
    assert_eq!(fetched, Some(identity));
}

#[tokio::test]
async fn should_refuse_an_identity_of_more_keys_than_the_budget_and_not_cut_it() {
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |_| 5).await;

    for budget in [99, 100, 199, 249] {
        let error = fetch_whole_identity_within(&sdk, identity.id(), budget, None)
            .await
            .expect_err("an identity over the budget is refused");
        assert!(
            matches!(&error, Error::InvalidRequest(message) if message.contains("holds more than")),
            "budget {budget}: {error:?}"
        );
    }
    let (fetched, _) = fetch_whole_identity_within(&sdk, identity.id(), 250, None)
        .await
        .expect("an identity within the budget is read");
    assert_eq!(fetched, Some(identity));
}

#[tokio::test]
async fn should_fetch_a_whole_identity_of_as_many_keys_as_one_answer_holds_and_no_more() {
    // A network that pages could serve more, but the plain fetch reads the same identities
    // whole on every network: a caller that means to read a larger one says so.
    let most_keys = WHOLE_IDENTITY_MAX_KEYS as KeyID;
    let largest = identity_of(most_keys);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &largest, |_| 5).await;
    assert_eq!(
        Identity::fetch(&sdk, largest.id())
            .await
            .expect("an identity of the most keys is read"),
        Some(largest)
    );

    let too_large = identity_of(most_keys + 1);
    register_pages(&mut sdk, &too_large, |_| 5).await;
    let error = Identity::fetch(&sdk, too_large.id())
        .await
        .expect_err("an identity of more keys is refused");
    assert!(
        matches!(&error, Error::InvalidRequest(message) if message.contains("holds more than")),
        "{error:?}"
    );
    let (fetched, _) = fetch_large_identity(&sdk, too_large.id(), None)
        .await
        .expect("the larger budget reads it in pages");
    assert_eq!(fetched, Some(too_large));
}

/// The number the plain fetch is held to is the one the nodes of the latest version answer with.
#[test]
fn should_hold_the_plain_fetch_to_the_keys_one_answer_holds() {
    let one_answer = PlatformVersion::latest()
        .drive_abci
        .query
        .max_whole_identity_keys
        .expect("the latest version sets the number");
    assert_eq!(WHOLE_IDENTITY_MAX_KEYS, usize::from(one_answer));
}

#[tokio::test]
async fn should_read_the_identity_an_entry_is_checked_against_past_the_plain_budget() {
    // The sender of one entry of a page must not hold up the others with its keys.
    let identity = identity_of(WHOLE_IDENTITY_MAX_KEYS as KeyID + 1);
    let mut sdk = sdk_on(Some(16));
    register_pages(&mut sdk, &identity, |_| 5).await;
    let proved = fetch_proved_identity(&sdk, identity.id(), None)
        .await
        .expect("the identity is read in pages");
    assert_eq!(proved.identity, Some(identity));
}

#[tokio::test]
async fn should_fetch_an_identity_with_its_proof_in_one_answer_on_a_network_that_pages() {
    // One proof holds a whole identity only when one answer holds every key. So the fetch
    // that returns the proof sends the request answered with every key, as it did before
    // pages existed, and never returns a page's proof for the identity.
    let identity = identity_of(250);
    let mut sdk = sdk_on(Some(16));
    let in_one_answer = IdentityRequest::GetIdentity(
        GetIdentityRequestV0 {
            id: identity.id().to_vec(),
            prove: true,
        }
        .into(),
    );
    sdk.mock()
        .expect_fetch(in_one_answer, Some(identity.clone()))
        .await
        .expect("expected to register the identity");

    let (fetched, _, _) = Identity::fetch_with_metadata_and_proof(&sdk, identity.id(), None)
        .await
        .expect("expected the identity with its proof");
    assert_eq!(fetched, Some(identity));
}

#[tokio::test]
async fn should_refuse_before_sending_a_request_the_result_cannot_be_read_from() {
    // An identifier alone encodes the requests answered with a whole identity, or with every
    // key. Sent for a page or for selected keys, a node would answer and the answer could not
    // be read, which would count against the node: they are refused here instead.
    let sdk = sdk_on(None);
    let id = Identifier::new([4; 32]);
    let error = IdentityWithKeys::fetch(&sdk, id)
        .await
        .expect_err("a whole identity request is not sent for selected keys");
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
    let error = IdentityKeysPage::fetch(&sdk, id)
        .await
        .expect_err("a request for every key is not sent for a page");
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
}

#[tokio::test]
async fn should_fetch_by_identifier_with_the_request_the_result_is_read_from() {
    let identity = identity_of(3);
    let mut sdk = sdk_on(Some(16));
    let with_keys = IdentityWithKeys {
        id: identity.id(),
        balance: Some(identity.balance()),
        revision: identity.revision(),
        public_keys: keys_of(&identity, 0..1),
        next_start_after: None,
    };
    sdk.mock()
        .expect_fetch(
            IdentityWithKeysQuery::by_id(identity.id()),
            Some(with_keys.clone()),
        )
        .await
        .expect("expected to register the answer");
    assert_eq!(
        IdentityWithKeys::fetch_by_identifier(&sdk, identity.id())
            .await
            .expect("expected the fetch to succeed"),
        Some(with_keys)
    );

    let page = IdentityKeysPage {
        identity_id: identity.id(),
        revision: identity.revision(),
        public_keys: keys_of(&identity, 0..3),
        next_start_after: None,
    };
    sdk.mock()
        .expect_fetch(
            IdentityKeysPageQuery {
                identity_id: identity.id(),
                start_after: None,
            },
            Some(page.clone()),
        )
        .await
        .expect("expected to register the page");
    assert_eq!(
        IdentityKeysPage::fetch_by_identifier(&sdk, identity.id())
            .await
            .expect("expected the fetch to succeed"),
        Some(page)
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
/// read it back on a mock SDK of any network version, the ones that page included. The mock
/// answers as a node would: an identity of a page or more needs its other pages registered.
#[tokio::test]
async fn should_read_back_a_whole_identity_a_test_registered_on_a_network_that_pages() {
    let small = identity_of(99);
    let mut sdk = sdk_on(Some(16));
    sdk.mock()
        .expect_fetch(small.id(), Some(small.clone()))
        .await
        .expect("expected to register the identity");
    assert_eq!(
        Identity::fetch(&sdk, small.id())
            .await
            .expect("expected the fetch to succeed"),
        Some(small)
    );

    for key_count in [100, 250] {
        let large = identity_of(key_count);
        let mut sdk = sdk_on(Some(16));
        sdk.mock()
            .expect_fetch(large.id(), Some(large.clone()))
            .await
            .expect("expected to register the identity");
        Identity::fetch(&sdk, large.id())
            .await
            .expect_err("the page after a full first page was not registered");
    }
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
        assert_eq!(bound.contract_id, SystemDataContract::Dashpay.id().to_vec());
        assert_eq!(bound.document_type_name.as_deref(), Some("contactRequest"));
    }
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
