use super::common::{mock_data_contract, mock_document_type};
use dapi_grpc::platform::v0::{
    get_contested_resource_identity_votes_request as identity_request,
    get_vote_polls_by_end_date_request as polls_request, GetContestedResourceIdentityVotesRequest,
    GetVotePollsByEndDateRequest,
};
use dash_sdk::{
    platform::{DocumentQuery, FetchMany, Query},
    Error, Sdk,
};
use dpp::{
    data_contract::{
        accessors::v0::DataContractV0Getters,
        document_type::{
            accessors::DocumentTypeV0Getters, random_document::CreateRandomDocument, DocumentType,
        },
    },
    document::{Document, DocumentV0Getters},
};
use dpp::{
    platform_value::Value,
    prelude::Identifier,
    version::PlatformVersion,
    voting::{
        vote_choices::resource_vote_choice::ResourceVoteChoice,
        vote_polls::{
            contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll, VotePoll,
        },
        votes::resource_vote::{v0::ResourceVoteV0, ResourceVote},
    },
};
use drive::query::{
    contested_resource_votes_given_by_identity_query::ContestedResourceVotesGivenByIdentityQuery,
    VotePollsByEndDateDriveQuery,
};
use drive_proof_verifier::types::{
    Documents, ResourceVoteWithCount, ResourceVotesByIdentity, VotePollsGroupedByTimestamp,
};

/// Given some data contract, document type and 1 document of this type, when I request multiple documents, I get that
/// document.
#[tokio::test]
async fn test_mock_document_fetch_many() {
    let mut sdk = Sdk::new_mock();
    let document_type: DocumentType = mock_document_type();
    let data_contract = mock_data_contract(Some(&document_type));

    let expected_doc = document_type
        .random_document(None, sdk.version())
        .expect("document should be created");
    let expected = Documents::from([(expected_doc.id(), Some(expected_doc.clone()))]);

    // document that should not be returned, as it will be defined as a duplicate
    let not_expected_doc = document_type
        .random_document(None, sdk.version())
        .expect("document 2 should be created");
    let not_expected = Documents::from([(not_expected_doc.id(), Some(not_expected_doc))]);

    let document_type_name = document_type.name();

    // [DocumentQuery::new_with_document_id] will fetch the data contract first, so we need to define an expectation for it.
    sdk.mock()
        .expect_fetch(data_contract.id(), Some(data_contract.clone()))
        .await
        .unwrap();

    let query =
        DocumentQuery::new(data_contract, document_type_name).expect("create document query");
    sdk.mock()
        .expect_fetch_many(query.clone(), Some(expected.clone()))
        .await
        .unwrap();

    sdk.mock()
        .expect_fetch_many(query.clone(), Some(not_expected))
        .await
        .expect_err("duplicate expectations are not allowed");

    let retrieved = Document::fetch_many(&sdk, query).await.unwrap();

    assert!(!retrieved.is_empty());
    assert_eq!(retrieved, expected);
}

fn mock_vote_poll() -> VotePoll {
    ContestedDocumentResourceVotePoll {
        contract_id: Identifier::from([5; 32]),
        document_type_name: "domain".into(),
        index_name: "parentNameAndLabel".into(),
        index_values: vec![Value::Text("dash".into()), Value::Text("alice".into())],
    }
    .into()
}

#[tokio::test]
async fn should_match_public_mock_poll_expectations_with_effective_query_limits() {
    let expected = VotePollsGroupedByTimestamp(vec![(42, vec![mock_vote_poll()])]);
    for (prove, limit) in [
        (true, None),
        (true, Some(0)),
        (true, Some(7)),
        (false, None),
    ] {
        let mut sdk = Sdk::new_mock();
        let query = VotePollsByEndDateDriveQuery {
            start_time: Some((40, true)),
            end_time: Some((50, false)),
            limit,
            offset: None,
            order_ascending: false,
        };
        let mut raw: GetVotePollsByEndDateRequest = query.query(&sdk.query_settings()).unwrap();
        let Some(polls_request::Version::V0(v0)) = raw.version.as_mut() else {
            panic!("V0 poll request")
        };
        v0.prove = prove;
        if prove {
            sdk.mock()
                .expect_fetch_many::<_, VotePoll, _, VotePollsGroupedByTimestamp>(
                    query.clone(),
                    Some(expected.clone()),
                )
                .await
                .unwrap();
            assert_eq!(
                VotePoll::fetch_many(&sdk, query).await.unwrap().0,
                expected.0
            );
        } else {
            // A proved fetch of a request that asks for no proof is refused, also by a mock
            // that holds an answer to it: no node could give one it can be read from.
            sdk.mock()
                .expect_fetch_many::<_, VotePoll, _, VotePollsGroupedByTimestamp>(
                    raw,
                    Some(expected.clone()),
                )
                .await
                .unwrap();
            let refused = VotePoll::fetch_many(&sdk, raw).await;
            assert!(matches!(refused, Err(Error::Config(_))), "{refused:?}");
            continue;
        }
        assert_eq!(VotePoll::fetch_many(&sdk, raw).await.unwrap().0, expected.0);
    }
}

#[tokio::test]
async fn should_match_public_mock_identity_vote_expectations_with_effective_query_limits() {
    let poll = mock_vote_poll();
    let expected: ResourceVotesByIdentity = [(
        poll.unique_id(PlatformVersion::latest()).unwrap(),
        Some(ResourceVoteWithCount {
            resource_vote: ResourceVote::V0(ResourceVoteV0 {
                vote_poll: poll,
                resource_vote_choice: ResourceVoteChoice::Abstain,
            }),
            vote_count: 1,
        }),
    )]
    .into_iter()
    .collect();
    for (prove, limit) in [
        (true, None),
        (true, Some(0)),
        (true, Some(7)),
        (false, None),
    ] {
        let mut sdk = Sdk::new_mock();
        let query = ContestedResourceVotesGivenByIdentityQuery {
            identity_id: Identifier::from([4; 32]),
            limit,
            offset: None,
            start_at: None,
            order_ascending: false,
        };
        let mut raw: GetContestedResourceIdentityVotesRequest =
            query.query(&sdk.query_settings()).unwrap();
        let Some(identity_request::Version::V0(v0)) = raw.version.as_mut() else {
            panic!("V0 identity-votes request")
        };
        v0.prove = prove;
        if prove {
            sdk.mock()
                .expect_fetch_many::<_, ResourceVoteWithCount, _, ResourceVotesByIdentity>(
                    query.clone(),
                    Some(expected.clone()),
                )
                .await
                .unwrap();
            assert_eq!(
                ResourceVoteWithCount::fetch_many(&sdk, query)
                    .await
                    .unwrap(),
                expected
            );
        } else {
            sdk.mock()
                .expect_fetch_many::<_, ResourceVoteWithCount, _, ResourceVotesByIdentity>(
                    raw.clone(),
                    Some(expected.clone()),
                )
                .await
                .unwrap();
            let refused = ResourceVoteWithCount::fetch_many(&sdk, raw).await;
            assert!(matches!(refused, Err(Error::Config(_))), "{refused:?}");
            continue;
        }
        assert_eq!(
            ResourceVoteWithCount::fetch_many(&sdk, raw.clone())
                .await
                .unwrap(),
            expected
        );
    }
}

/// Both queries are always proved, and a query with an offset can not be: the SDK refuses to
/// build the request, so no caller may be offered one.
#[test]
fn should_refuse_a_vote_query_with_an_offset() {
    let sdk = Sdk::new_mock();
    let polls = VotePollsByEndDateDriveQuery {
        start_time: None,
        end_time: None,
        limit: Some(5),
        offset: Some(1),
        order_ascending: true,
    };
    let votes = ContestedResourceVotesGivenByIdentityQuery {
        identity_id: Identifier::from([4; 32]),
        limit: Some(5),
        offset: Some(1),
        start_at: None,
        order_ascending: true,
    };
    let refusals = [
        polls.query(&sdk.query_settings()).map(|_| ()),
        votes.query(&sdk.query_settings()).map(|_| ()),
    ];
    for refusal in refusals {
        let error = refusal.expect_err("an offset is refused").to_string();
        assert!(error.contains("offset"), "{error}");
    }
}

/// Given two pages of the holders of a contract's fee shares, when I fetch page after page using
/// mock API, then I get every holder once, in order, and the short page ends the paging
#[tokio::test]
async fn should_page_over_mocked_contract_fee_share_holders() {
    use dash_sdk::platform::contract_fee_shares::{
        ContractFeeShareHolders, ContractFeeShareHoldersPageQuery, ContractFeeShareHolding,
    };

    let mut sdk = Sdk::new_mock();
    let contract_id = Identifier::from([7u8; 32]);
    let page = |seeds: &[u8]| -> ContractFeeShareHolders {
        seeds
            .iter()
            .map(|seed| {
                (
                    Identifier::from([*seed; 32]),
                    Some(ContractFeeShareHolding {
                        shares: u32::from(*seed),
                        settled_index: 3,
                        unclaimed: 4,
                    }),
                )
            })
            .collect()
    };

    let first = ContractFeeShareHoldersPageQuery::new(contract_id, sdk.version()).with_limit(2);
    let second = first.with_start_after(Identifier::from([5u8; 32]));
    for (query, holders) in [(first, page(&[3, 5])), (second, page(&[9]))] {
        sdk.mock()
            .expect_fetch_many(query, Some(holders))
            .await
            .unwrap();
    }

    let mut found = vec![];
    let mut next = Some(first);
    while let Some(query) = next {
        let holders = ContractFeeShareHolding::fetch_many(&sdk, query)
            .await
            .unwrap();
        next = query.after(&holders);
        found.extend(holders);
    }
    assert_eq!(found, page(&[3, 5, 9]).into_iter().collect::<Vec<_>>());

    // A full page may be the last one: the page after it is then empty, and ends the paging.
    let third = second.with_start_after(Identifier::from([9u8; 32]));
    assert_eq!(second.after(&page(&[6, 9])), Some(third));
    assert_eq!(third.after(&page(&[])), None);
}

/// Given two pages of the open offers of a contract's fee shares, when I fetch page after page
/// using mock API, then I get every offer once, in seller order whatever the prices are, and
/// the short page ends the paging
#[tokio::test]
async fn should_page_over_mocked_contract_fee_share_offers() {
    use dash_sdk::platform::contract_fee_shares::{
        ContractFeeShareOffer, ContractFeeShareOffers, ContractFeeShareOffersPageQuery,
    };

    let mut sdk = Sdk::new_mock();
    let contract_id = Identifier::from([7u8; 32]);
    // The price falls as the seller's id rises, up to the last value 64 bits hold.
    let offer = |seed: u8| ContractFeeShareOffer {
        shares: u32::from(seed),
        price_per_share: u64::MAX - u64::from(seed),
    };
    let page = |seeds: &[u8]| -> ContractFeeShareOffers {
        seeds
            .iter()
            .map(|seed| (Identifier::from([*seed; 32]), Some(offer(*seed))))
            .collect()
    };

    let first = ContractFeeShareOffersPageQuery::new(contract_id, sdk.version()).with_limit(2);
    let second = first.with_start_after(Identifier::from([5u8; 32]));
    for (query, offers) in [(first, page(&[3, 5])), (second, page(&[9]))] {
        sdk.mock()
            .expect_fetch_many(query, Some(offers))
            .await
            .unwrap();
    }

    let mut found = vec![];
    let mut next = Some(first);
    while let Some(query) = next {
        let offers = ContractFeeShareOffer::fetch_many(&sdk, query)
            .await
            .unwrap();
        next = query.after(&offers);
        found.extend(offers);
    }
    assert_eq!(found, page(&[3, 5, 9]).into_iter().collect::<Vec<_>>());
    // Seller order, not price order: the dearest offer came first.
    assert_eq!(found[0].1, Some(offer(3)));

    // A full page may be the last one: the page after it is then empty, and ends the paging.
    let third = second.with_start_after(Identifier::from([9u8; 32]));
    assert_eq!(second.after(&page(&[6, 9])), Some(third));
    assert_eq!(third.after(&page(&[])), None);
}

/// Given the page of one a seller's offer is read through, when I ask for that seller's offer
/// using mock API, then I get its own offer and never the offer of a later seller
#[tokio::test]
async fn should_fetch_one_sellers_mocked_contract_fee_share_offer() {
    use dash_sdk::platform::contract_fee_shares::{
        ContractFeeShareOffer, ContractFeeShareOffers, ContractFeeShareOffersPageQuery,
    };

    let mut sdk = Sdk::new_mock();
    let contract_id = Identifier::from([7u8; 32]);
    let id = |seed: u8| Identifier::from([seed; 32]);
    let offer = ContractFeeShareOffer {
        shares: 200_000,
        price_per_share: 1_000,
    };
    let page = |seller: Option<u8>| -> ContractFeeShareOffers {
        seller
            .map(|seed| (id(seed), Some(offer)))
            .into_iter()
            .collect()
    };
    // The seller 5 has an offer. Nobody at or after 6 but 9 has one. Nobody after 9 has one.
    for (seller, answer) in [(5, Some(5)), (6, Some(9)), (10, None)] {
        let query = ContractFeeShareOffersPageQuery::of_seller(contract_id, id(seller));
        assert_eq!(query.query.limit, 1);
        assert!(query
            .query
            .start_after
            .is_some_and(|cursor| cursor < id(seller)));
        sdk.mock()
            .expect_fetch_many(query, Some(page(answer)))
            .await
            .unwrap();
    }

    let fetched = |seller: u8| {
        let sdk = &sdk;
        async move {
            sdk.fetch_contract_fee_share_offer(contract_id, id(seller))
                .await
                .unwrap()
        }
    };
    assert_eq!(fetched(5).await, Some(offer));
    assert_eq!(fetched(6).await, None);
    assert_eq!(fetched(10).await, None);
}
