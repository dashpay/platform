//! End-to-end coverage for **composite document queries**: a page of
//! posts plus everything a feed card renders for it — like and repost
//! counts, the quoted posts, the reposts, the authors' profiles (in
//! another contract), the quoted authors' profiles (derived from a
//! sub-query rather than the page), and the viewer's own likes — as ONE
//! merged proof against the `yappr-feed` fixture.
//!
//! Pinned here: no-proof/proof parity (the verifier's composed result
//! equals the server's materialized result), the empty-page shape, the
//! validation rejections, the fail-closed behaviour on a page-only proof
//! (what a node ignoring the sub-queries would serve), the dangling
//! reference refusal, and by-id routing when the page and a join share
//! the primary tree.

use super::chained_query_e2e_tests::{removal_of, remove_post, with_moderated_posts};
use super::index_only_e2e_tests::assert_live_root_hash;
use crate::drive::contract::moderation::types::ContractDocumentRemovalEntry;
use crate::drive::document::query::QueryDocumentsOutcomeV0Methods;
use crate::error::proof::ProofError;
use crate::error::query::QuerySyntaxError;
use crate::error::Error;
use crate::query::moderated_join::removals_path_query;
use crate::query::{
    BindingSource, DriveDocumentQuery, DriveSubQuery, InternalClauses, OrderClause,
    SubQueryBinding, SubQueryKind, SubQueryResult, WhereClause, WhereOperator, MAX_SUB_QUERIES,
};
use crate::util::object_size_info::DocumentInfo::DocumentRefInfo;
use crate::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
use crate::util::storage_flags::StorageFlags;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
use dpp::data_contract::document_type::random_document::CreateRandomDocument;
use dpp::data_contract::DataContractFactory;
use dpp::data_contracts::SystemDataContract;
use dpp::document::{Document, DocumentV0, DocumentV0Getters, DocumentV0Setters};
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::{platform_value, Identifier, Value};
use dpp::prelude::DataContract;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::tests::json_document::json_document_to_contract;
use dpp::version::PlatformVersion;
use std::collections::BTreeMap;

const FEED_CONTRACT: &str = "tests/supporting_files/contract/yappr-feed/yappr-feed-contract.json";
/// The feed contract with `post` deletable and every reference to it a
/// `refersTo: deletableDocument` one.
const DELETABLE_POSTS_FEED_CONTRACT: &str =
    "tests/supporting_files/contract/yappr-feed/yappr-feed-deletable-posts-contract.json";
const DASHPAY_CONTRACT: &str = "tests/supporting_files/contract/dashpay/dashpay-contract.json";

const POST_A: [u8; 32] = [0xA1; 32];
const POST_B: [u8; 32] = [0xB2; 32];
const POST_C: [u8; 32] = [0xC3; 32];
const POST_D: [u8; 32] = [0xD4; 32];
const MISSING_POST: [u8; 32] = [0xE5; 32];
const OWNER_1: [u8; 32] = [0x11; 32];
const OWNER_2: [u8; 32] = [0x22; 32];
const OWNER_3: [u8; 32] = [0x33; 32];

fn platform_version() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

/// The last protocol version that holds every sub-query to the page's direction.
fn before_own_directions() -> &'static PlatformVersion {
    PlatformVersion::get(15).expect("protocol version 15")
}

/// A drive with the feed contract and the dashpay contract (whose
/// `profile` type, keyed by `$ownerId`, plays the cross-contract lookup).
fn setup() -> (crate::drive::Drive, DataContract, DataContract) {
    setup_with_feed(FEED_CONTRACT)
}

fn setup_with_feed(feed_contract: &str) -> (crate::drive::Drive, DataContract, DataContract) {
    let drive = setup_drive_with_initial_state_structure(None);
    let pv = platform_version();
    let mut contracts = Vec::new();
    for path in [feed_contract, DASHPAY_CONTRACT] {
        let contract =
            json_document_to_contract(path, false, pv).expect("expected to parse the contract");
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                pv,
            )
            .expect("expected to apply the contract");
        contracts.push(contract);
    }
    let dashpay = contracts.pop().expect("dashpay");
    let feed = contracts.pop().expect("feed");
    (drive, feed, dashpay)
}

fn insert(drive: &crate::drive::Drive, contract: &DataContract, type_name: &str, doc: &Document) {
    let document_type = contract
        .document_type_for_name(type_name)
        .expect("doctype exists");
    drive
        .add_document_for_contract(
            DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentRefInfo((doc, None)),
                    owner_id: None,
                },
                contract,
                document_type,
            },
            false,
            BlockInfo::default(),
            true,
            None,
            platform_version(),
        )
        .expect("insert document");
}

fn build(contract: &DataContract, type_name: &str, seed: u64) -> Document {
    contract
        .document_type_for_name(type_name)
        .expect("doctype exists")
        .random_document(Some(seed), platform_version())
        .expect("random document")
}

fn insert_post(
    drive: &crate::drive::Drive,
    contract: &DataContract,
    id: [u8; 32],
    owner: [u8; 32],
    hashtag: &str,
    quoted: Option<[u8; 32]>,
    seed: u64,
) {
    let mut doc = build(contract, "post", seed);
    let mut props = BTreeMap::new();
    props.insert("hashtag".to_string(), Value::Text(hashtag.to_string()));
    props.insert("message".to_string(), Value::Text(format!("post {seed}")));
    if let Some(quoted) = quoted {
        props.insert("quotedPostId".to_string(), Value::Identifier(quoted));
    }
    doc.set_properties(props);
    doc.set_id(Identifier::from(id));
    doc.set_owner_id(Identifier::from(owner));
    // Posts carry a creation time in seed order, so the
    // `byHashtagCreated` timeline reads newest-first as C, B, A.
    doc.set_created_at(Some(seed * 1_000));
    insert(drive, contract, "post", &doc);
}

fn insert_like(
    drive: &crate::drive::Drive,
    contract: &DataContract,
    owner: [u8; 32],
    post: [u8; 32],
    hashtag: &str,
    seed: u64,
) {
    let mut doc = build(contract, "like", seed);
    let mut props = BTreeMap::new();
    props.insert("hashtag".to_string(), Value::Text(hashtag.to_string()));
    props.insert("postId".to_string(), Value::Identifier(post));
    doc.set_properties(props);
    doc.set_owner_id(Identifier::from(owner));
    insert(drive, contract, "like", &doc);
}

fn insert_repost(
    drive: &crate::drive::Drive,
    contract: &DataContract,
    owner: [u8; 32],
    post: [u8; 32],
    seed: u64,
) {
    let mut doc = build(contract, "repost", seed);
    let mut props = BTreeMap::new();
    props.insert("postId".to_string(), Value::Identifier(post));
    doc.set_properties(props);
    doc.set_owner_id(Identifier::from(owner));
    insert(drive, contract, "repost", &doc);
}

fn insert_profile(
    drive: &crate::drive::Drive,
    dashpay: &DataContract,
    owner: [u8; 32],
    display_name: &str,
    seed: u64,
) {
    let mut doc = build(dashpay, "profile", seed);
    let mut props = BTreeMap::new();
    props.insert(
        "displayName".to_string(),
        Value::Text(display_name.to_string()),
    );
    doc.set_properties(props);
    doc.set_owner_id(Identifier::from(owner));
    insert(drive, dashpay, "profile", &doc);
}

/// The feed fixture: three `dash` posts (the page), one `btc` post two
/// of them quote, likes, reposts and two profiles.
///
/// | post | owner | tag  | quotes | likes by      | reposts by     |
/// |------|-------|------|--------|---------------|----------------|
/// | A    | 1     | dash | D      | 1, 2          | 2              |
/// | B    | 2     | dash | —      | 1             | 1, 3           |
/// | C    | 3     | dash | D      | —             | —              |
/// | D    | 3     | btc  | —      | 3             | —              |
///
/// Profiles exist for owners 1 and 3 only.
fn seed_feed(drive: &crate::drive::Drive, feed: &DataContract, dashpay: &DataContract) {
    insert_post(drive, feed, POST_D, OWNER_3, "btc", None, 4);
    insert_post(drive, feed, POST_A, OWNER_1, "dash", Some(POST_D), 1);
    insert_post(drive, feed, POST_B, OWNER_2, "dash", None, 2);
    insert_post(drive, feed, POST_C, OWNER_3, "dash", Some(POST_D), 3);
    insert_like(drive, feed, OWNER_1, POST_A, "dash", 10);
    insert_like(drive, feed, OWNER_2, POST_A, "dash", 11);
    insert_like(drive, feed, OWNER_1, POST_B, "dash", 12);
    insert_like(drive, feed, OWNER_3, POST_D, "btc", 13);
    insert_repost(drive, feed, OWNER_2, POST_A, 20);
    insert_repost(drive, feed, OWNER_1, POST_B, 21);
    insert_repost(drive, feed, OWNER_3, POST_B, 22);
    insert_profile(drive, dashpay, OWNER_1, "one", 30);
    insert_profile(drive, dashpay, OWNER_3, "three", 31);
}

fn page_by_hashtag<'a>(
    contract: &'a DataContract,
    hashtag: &str,
    limit: Option<u16>,
) -> DriveDocumentQuery<'a> {
    DriveDocumentQuery {
        contract,
        document_type: contract.document_type_for_name("post").expect("post"),
        internal_clauses: InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "hashtag".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text(hashtag.to_string()),
            }],
            platform_version(),
        )
        .expect("clauses extract"),
        offset: None,
        limit,
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    }
}

/// The feed's timeline page (issue #4728's shape): `hashtag == <tag>`
/// and `$createdAt > 0` on the `byHashtagCreated` index, ordered by the
/// index's properties with the newest post first.
fn timeline_page<'a>(
    contract: &'a DataContract,
    hashtag: &str,
    limit: u16,
) -> DriveDocumentQuery<'a> {
    let mut page = page_by_hashtag(contract, hashtag, Some(limit));
    page.internal_clauses = InternalClauses::extract_from_clauses(
        vec![
            WhereClause {
                field: "hashtag".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text(hashtag.to_string()),
            },
            WhereClause {
                field: "$createdAt".to_string(),
                operator: WhereOperator::GreaterThan,
                value: Value::U64(0),
            },
        ],
        platform_version(),
    )
    .expect("timeline page");
    page.order_by.insert(
        "hashtag".to_string(),
        OrderClause {
            field: "hashtag".to_string(),
            ascending: true,
        },
    );
    page.order_by.insert(
        "$createdAt".to_string(),
        OrderClause {
            field: "$createdAt".to_string(),
            ascending: false,
        },
    );
    page
}

fn bound<'a>(
    contract: &'a DataContract,
    type_name: &str,
    kind: SubQueryKind,
    source: BindingSource,
    source_property: &str,
    field: &str,
    limit: Option<u16>,
) -> DriveSubQuery<'a> {
    DriveSubQuery {
        contract,
        document_type: contract.document_type_for_name(type_name).expect("doctype"),
        kind,
        where_clauses: vec![],
        order_by: vec![],
        limit,
        binding: Some(SubQueryBinding {
            source,
            source_property: source_property.to_string(),
            field: field.to_string(),
        }),
    }
}

/// Sub-query positions in [`feed_query`].
const LIKE_COUNTS: usize = 0;
const QUOTED_POSTS: usize = 1;
const REPOSTS: usize = 2;
const AUTHOR_PROFILES: usize = 3;
const QUOTED_AUTHOR_PROFILES: usize = 4;
const VIEWER_LIKES: usize = 5;

/// The whole feed composition: like counts, the quoted posts, the
/// reposts themselves (their count is a client-side length; a count on
/// the same `byPost` index would read the value trees the documents
/// lookup descends past), the authors' profiles, the quoted authors'
/// profiles. `viewer` adds the "which of these did I like" lookup on
/// the indexOnly `like` type — proof-path only, since its `byLiker`
/// projection does not cover every property and so cannot be
/// materialized into a non-proof response.
fn feed_query<'a>(
    feed: &'a DataContract,
    dashpay: &'a DataContract,
    viewer: Option<[u8; 32]>,
) -> DriveDocumentQuery<'a> {
    let mut sub_queries = vec![
        bound(
            feed,
            "like",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        ),
        bound(
            feed,
            "post",
            SubQueryKind::Documents,
            BindingSource::Page,
            "quotedPostId",
            "$id",
            None,
        ),
        bound(
            feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            Some(50),
        ),
        // Profiles are unique per owner: value-bounded, so no limit.
        bound(
            dashpay,
            "profile",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$ownerId",
            "$ownerId",
            None,
        ),
        bound(
            dashpay,
            "profile",
            SubQueryKind::Documents,
            BindingSource::SubQuery(QUOTED_POSTS),
            "$ownerId",
            "$ownerId",
            None,
        ),
    ];
    if let Some(viewer) = viewer {
        // `byLiker` is `[$ownerId] → postId`: with the owner fixed, the
        // terminal postId is unique per value — value-bounded, no limit.
        let mut marks = bound(
            feed,
            "like",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        );
        marks.where_clauses = vec![WhereClause {
            field: "$ownerId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(viewer),
        }];
        sub_queries.push(marks);
    }
    page_by_hashtag(feed, "dash", Some(10)).with_sub_queries(sub_queries)
}

fn ids(documents: &[Document]) -> Vec<[u8; 32]> {
    documents.iter().map(|d| d.id().to_buffer()).collect()
}

fn counts(result: &SubQueryResult) -> BTreeMap<[u8; 32], u64> {
    result
        .counts()
        .iter()
        .map(|entry| {
            let key: [u8; 32] = entry.key.as_slice().try_into().expect("identifier key");
            (key, entry.count.expect("present count"))
        })
        .collect()
}

fn post_ids_of(result: &SubQueryResult, property: &str) -> Vec<[u8; 32]> {
    result
        .documents()
        .iter()
        .map(|d| {
            d.properties()
                .get(property)
                .expect("property present")
                .to_identifier()
                .expect("identifier")
                .to_buffer()
        })
        .collect()
}

fn owner_ids(documents: &[Document]) -> Vec<[u8; 32]> {
    documents.iter().map(|d| d.owner_id().to_buffer()).collect()
}

#[test]
fn should_preserve_join_order_before_deriving_later_bindings() {
    let (drive, feed, dashpay) = setup();
    insert_post(&drive, &feed, POST_C, OWNER_1, "btc", None, 3);
    insert_post(&drive, &feed, POST_D, OWNER_3, "btc", None, 4);
    insert_post(&drive, &feed, POST_A, OWNER_1, "dash", Some(POST_D), 1);
    insert_post(&drive, &feed, POST_B, OWNER_2, "dash", Some(POST_C), 2);
    insert_profile(&drive, &dashpay, OWNER_1, "one", 30);
    insert_profile(&drive, &dashpay, OWNER_3, "three", 31);
    let query = feed_query(&feed, &dashpay, None);
    let pv = platform_version();
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    assert_eq!(
        ids(materialized.sub_results[QUOTED_POSTS].documents()),
        vec![POST_D, POST_C],
        "the page references quoted posts in the opposite order to their ids"
    );
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("a feed with two quoted authors verifies");
    assert_eq!(verified.sub_results, materialized.sub_results);
}

#[test]
fn should_route_counts_by_complete_positions_including_overlapping_queries() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let mut sub_queries: Vec<_> = [OWNER_1, OWNER_2, OWNER_3]
        .into_iter()
        .map(|owner| {
            let mut count = bound(
                &feed,
                "repost",
                SubQueryKind::Count,
                BindingSource::Page,
                "$id",
                "postId",
                None,
            );
            count.where_clauses.push(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(owner),
            });
            count
        })
        .collect();
    // This count has a deeper base path, but shares terminals with the
    // first and third counts. Both shallower selections still own them.
    let mut owners_of_b = bound(
        &feed,
        "repost",
        SubQueryKind::Count,
        BindingSource::Page,
        "$ownerId",
        "$ownerId",
        None,
    );
    owners_of_b.where_clauses.push(WhereClause {
        field: "postId".into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(POST_B),
    });
    sub_queries.push(owners_of_b);
    let query = page_by_hashtag(&feed, "dash", Some(10)).with_sub_queries(sub_queries);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    for result in [&materialized, &verified] {
        for (index, post) in [POST_B, POST_A, POST_B].into_iter().enumerate() {
            assert_eq!(result.sub_results[index].counts().len(), 1);
            assert_eq!(
                counts(&result.sub_results[index]),
                BTreeMap::from([(post, 1)])
            );
        }
        assert_eq!(result.sub_results[3].counts().len(), 2);
        assert_eq!(
            counts(&result.sub_results[3]),
            BTreeMap::from([(OWNER_1, 1), (OWNER_3, 1)])
        );
    }
    assert_eq!(verified.sub_results, materialized.sub_results);
}

#[test]
fn should_reject_conflicting_directions_before_version_16_even_when_the_page_is_empty() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = before_own_directions();
    let mut lookup = bound(
        &feed,
        "repost",
        SubQueryKind::Documents,
        BindingSource::Page,
        "$id",
        "postId",
        Some(1),
    );
    lookup.order_by.push(OrderClause {
        field: "postId".into(),
        ascending: false,
    });
    let mut profiles = bound(
        &dashpay,
        "profile",
        SubQueryKind::Documents,
        BindingSource::Page,
        "$ownerId",
        "$ownerId",
        None,
    );
    profiles.order_by.push(OrderClause {
        field: "$ownerId".into(),
        ascending: false,
    });
    let sibling = DriveSubQuery {
        contract: &feed,
        document_type: feed.document_type_for_name("post").expect("post"),
        kind: SubQueryKind::Documents,
        where_clauses: vec![],
        order_by: vec![OrderClause {
            field: "$id".into(),
            ascending: false,
        }],
        limit: Some(1),
        binding: None,
    };
    for sub_query in [lookup, profiles, sibling] {
        for hashtag in ["dash", "empty"] {
            let query =
                page_by_hashtag(&feed, hashtag, Some(10)).with_sub_queries(vec![sub_query.clone()]);
            for result in [
                drive
                    .query_composite_documents(&query, None, None, pv)
                    .map(|_| ()),
                drive
                    .query_composite_documents_with_proof(&query, pv)
                    .map(|_| ()),
                query.verify_composite_documents_proof(&[], pv).map(|_| ()),
            ] {
                assert!(matches!(result, Err(Error::Query(_))), "{result:?}");
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("must be ascending"));
            }
        }
    }
}

#[test]
fn should_reject_count_tree_descents_but_allow_disjoint_count_selections() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    insert_repost(&drive, &feed, OWNER_3, POST_D, 23);
    let pv = platform_version();
    let total = bound(
        &feed,
        "repost",
        SubQueryKind::Count,
        BindingSource::Page,
        "$id",
        "postId",
        None,
    );
    let mut per_owner = total.clone();
    per_owner.where_clauses.push(WhereClause {
        field: "$ownerId".into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(OWNER_1),
    });
    let mut query =
        page_by_hashtag(&feed, "dash", Some(10)).with_sub_queries(vec![total, per_owner]);
    for result in [
        drive
            .query_composite_documents(&query, None, None, pv)
            .map(|_| ()),
        drive
            .query_composite_documents_with_proof(&query, pv)
            .map(|_| ()),
    ] {
        assert!(matches!(result, Err(Error::Query(_))), "{result:?}");
        let error = result.unwrap_err().to_string();
        assert!(error.contains("another component descends"), "{error}");
    }

    // The total now selects D's count tree, while the per-owner query
    // descends through A/B/C. Their actual selections do not overlap.
    query.sub_queries[0]
        .binding
        .as_mut()
        .expect("bound")
        .source_property = "quotedPostId".into();
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("disjoint counts materialize")
        .result;
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("disjoint counts prove");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("disjoint counts verify");
    assert_eq!(
        counts(&verified.sub_results[0]),
        BTreeMap::from([(POST_D, 1)])
    );
    assert_eq!(
        counts(&verified.sub_results[1]),
        BTreeMap::from([(POST_B, 1)])
    );
    assert_eq!(verified.sub_results, materialized.sub_results);
}

#[test]
fn should_preserve_descending_documents_and_key_ordered_counts() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let mut page = page_by_hashtag(&feed, "dash", Some(3));
    page.internal_clauses = InternalClauses::extract_from_clauses(
        vec![WhereClause {
            field: "$id".into(),
            operator: WhereOperator::In,
            value: Value::Array(vec![
                Value::Identifier(POST_A),
                Value::Identifier(POST_B),
                Value::Identifier(POST_C),
            ]),
        }],
        pv,
    )
    .expect("by-id page");
    page.order_by.insert(
        "$id".into(),
        OrderClause {
            field: "$id".into(),
            ascending: false,
        },
    );
    // Keep the sibling on another type's primary tree so its limited
    // branch cannot overlap the page or the by-id join.
    let sibling = DriveSubQuery {
        contract: &feed,
        document_type: feed.document_type_for_name("repost").expect("repost"),
        kind: SubQueryKind::Documents,
        where_clauses: vec![],
        order_by: vec![OrderClause {
            field: "$id".into(),
            ascending: false,
        }],
        limit: Some(1),
        binding: None,
    };
    let mut sub_queries = vec![
        bound(
            &feed,
            "post",
            SubQueryKind::Documents,
            BindingSource::Page,
            "quotedPostId",
            "$id",
            None,
        ),
        bound(
            &feed,
            "like",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        ),
        sibling,
    ];
    // A later count also verifies that a descending sibling is a valid
    // binding source and its limit is applied before deriving values.
    sub_queries.push(bound(
        &feed,
        "like",
        SubQueryKind::Count,
        BindingSource::SubQuery(2),
        "postId",
        "postId",
        None,
    ));
    let query = page.with_sub_queries(sub_queries);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    assert_eq!(
        ids(&materialized.page_documents),
        vec![POST_C, POST_B, POST_A]
    );
    assert_eq!(materialized.sub_results[2].documents().len(), 1);
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
    // The count bound to the sibling derived exactly the one post the
    // sibling's limit left it: A carries two likes, B one.
    let sibling_posts = post_ids_of(&verified.sub_results[2], "postId");
    assert_eq!(sibling_posts.len(), 1);
    let expected_likes = if sibling_posts[0] == POST_A { 2 } else { 1 };
    assert_eq!(
        counts(&verified.sub_results[3]),
        BTreeMap::from([(sibling_posts[0], expected_likes)]),
        "the sibling-bound count covers the sibling's single derived post"
    );
}

/// Documents of a `documentsSummable` type are stored as items carrying a
/// sum: the composite verifier from version 1 (protocol version 14) reads them
/// as documents, page and sub-query alike, against the live root, where
/// version 0, as released, reads them as counts no component selected and
/// refuses the proof. Version 0 is reached through the dispatcher on a
/// version table selecting it: protocol version 13's grovedb serves no
/// per-instance limit, so a composite with a bounded sub-query proves only
/// from 14.
#[test]
fn should_verify_a_composition_over_documents_that_carry_a_sum() {
    let drive = setup_drive_with_initial_state_structure(None);
    let pv = platform_version();
    let contract = json_document_to_contract(
        "tests/supporting_files/contract/tip-jar/tip-jar-contract.json",
        false,
        pv,
    )
    .expect("expected to parse the tip jar contract");
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            pv,
        )
        .expect("expected to apply the contract");
    let mut tip_ids = Vec::new();
    for (seed, amount) in [(1u64, 5u64), (2, 7)] {
        let mut tip = build(&contract, "tip", seed);
        tip.set("recipient", Value::Identifier(OWNER_1));
        tip.set("amount", Value::U64(amount));
        tip.set("sentAt", Value::U64(seed));
        tip_ids.push(tip.id().to_buffer());
        insert(&drive, &contract, "tip", &tip);
    }

    let page = DriveDocumentQuery {
        contract: &contract,
        document_type: contract.document_type_for_name("tip").expect("tip"),
        internal_clauses: InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::In,
                value: Value::Array(tip_ids.iter().copied().map(Value::Identifier).collect()),
            }],
            pv,
        )
        .expect("by-id page"),
        offset: None,
        limit: Some(2),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };
    let query = page.with_sub_queries(vec![bound(
        &contract,
        "tip",
        SubQueryKind::Documents,
        BindingSource::Page,
        "recipient",
        "recipient",
        Some(10),
    )]);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    assert_eq!(materialized.page_documents.len(), 2);
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (root_hash, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("a composition over sum-carrying documents verifies");
    assert_live_root_hash(&drive, root_hash);
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);

    let mut version_0 = pv.clone();
    version_0
        .drive
        .methods
        .verify
        .composite_document
        .verify_composite_documents_proof = 0;
    assert!(
        query
            .verify_composite_documents_proof(&proof, &version_0)
            .is_err(),
        "the composite verifier's version 0 refuses the sum-carrying documents"
    );
}

/// The full round trip: the server's materialized result and the
/// verifier's composed result agree component for component.
#[test]
fn should_answer_the_feed_composition_with_proof_parity() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let query = feed_query(&feed, &dashpay, None);

    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("no-proof composite executes")
        .result;
    let (proof, page) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("composite proves");
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("the merged proof verifies");
    // The composite verifier's version 0, as released, classifies the feed's
    // items as version 1 does: none of them carries a sum
    let mut version_0 = pv.clone();
    version_0
        .drive
        .methods
        .verify
        .composite_document
        .verify_composite_documents_proof = 0;
    let (_root, verified_by_version_0) = query
        .verify_composite_documents_proof(&proof, &version_0)
        .expect("version 0 verifies the merged proof");
    assert_eq!(
        verified_by_version_0.page_documents,
        verified.page_documents
    );
    assert_eq!(verified_by_version_0.sub_results, verified.sub_results);

    // The page: the three `dash` posts, in index order.
    assert_eq!(
        ids(&materialized.page_documents),
        vec![POST_A, POST_B, POST_C]
    );
    assert_eq!(ids(&page), vec![POST_A, POST_B, POST_C]);
    assert_eq!(verified.page_documents, materialized.page_documents);

    for result in [&materialized, &verified] {
        assert_eq!(
            counts(&result.sub_results[LIKE_COUNTS]),
            BTreeMap::from([(POST_A, 2), (POST_B, 1)]),
            "C has no like tree and D is off the page"
        );
        assert_eq!(
            ids(result.sub_results[QUOTED_POSTS].documents()),
            vec![POST_D],
            "A and C both quote D: one derived id, one document"
        );
        assert_eq!(
            post_ids_of(&result.sub_results[REPOSTS], "postId"),
            vec![POST_A, POST_B, POST_B]
        );
        assert_eq!(
            owner_ids(result.sub_results[AUTHOR_PROFILES].documents()),
            vec![OWNER_1, OWNER_3],
            "owner 2 has no profile: a proven absence, not an error"
        );
        assert_eq!(
            owner_ids(result.sub_results[QUOTED_AUTHOR_PROFILES].documents()),
            vec![OWNER_3],
            "derived from the quoted-posts sub-query, not the page"
        );
    }
    assert_eq!(verified.sub_results, materialized.sub_results);
    for result in [&materialized, &verified] {
        assert!(result.sub_result_missing_ids.iter().all(Vec::is_empty));
    }
}

/// The viewer's own likes ride the same proof as an indexOnly lookup
/// pinned on `$ownerId`: the synthesized projections carry the post ids
/// the viewer liked among the page.
#[test]
fn should_prove_the_viewers_marks_as_an_index_only_lookup() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let query = feed_query(&feed, &dashpay, Some(OWNER_1));

    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("composite proves");
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("the merged proof verifies");

    assert_eq!(
        post_ids_of(&verified.sub_results[VIEWER_LIKES], "postId"),
        vec![POST_A, POST_B]
    );
    assert!(verified.sub_results[VIEWER_LIKES]
        .documents()
        .iter()
        .all(|like| like.owner_id().to_buffer() == OWNER_1));

    let query = feed_query(&feed, &dashpay, Some(OWNER_2));
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("composite proves");
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert_eq!(
        post_ids_of(&verified.sub_results[VIEWER_LIKES], "postId"),
        vec![POST_A]
    );
}

/// An empty page derives nothing: every sub-query is empty and the proof
/// is the page's alone. Without a proof the viewer's composition is refused
/// before any read, empty page or not: the viewer's likes are read through
/// `byLiker`, which lacks the like's hashtag, as a documents query through
/// that index is; the composition without them reads an empty page.
#[test]
fn should_prove_an_empty_page_alone() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let mut query = feed_query(&feed, &dashpay, Some(OWNER_1));
    let sub_queries = std::mem::take(&mut query.sub_queries);
    query = page_by_hashtag(&feed, "nothing", Some(10)).with_sub_queries(sub_queries);

    let refused = drive.query_composite_documents(&query, None, None, pv);
    assert!(
        matches!(refused, Err(Error::Query(QuerySyntaxError::Unsupported(_)))),
        "got {refused:?}"
    );

    // Without the viewer's likes the composition reads without a proof, and
    // the empty page derives nothing for any sub-query, the count included
    let mut anonymous = feed_query(&feed, &dashpay, None);
    let anonymous_sub_queries = std::mem::take(&mut anonymous.sub_queries);
    anonymous = page_by_hashtag(&feed, "nothing", Some(10)).with_sub_queries(anonymous_sub_queries);
    let materialized = drive
        .query_composite_documents(&anonymous, None, None, pv)
        .expect("executes")
        .result;
    assert!(materialized.page_documents.is_empty());
    assert!(materialized
        .sub_results
        .iter()
        .all(|result| result.documents().is_empty() && result.counts().is_empty()));

    let (proof, page) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    assert!(page.is_empty());
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert!(verified.page_documents.is_empty());
    assert_eq!(verified.sub_results.len(), query.sub_queries.len());
}

/// A proof covering only the page — what a node that ignores the
/// sub-queries would serve — cannot satisfy the merged query.
#[test]
fn should_refuse_a_page_only_proof() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let query = feed_query(&feed, &dashpay, None);

    let mut page_alone = query.clone();
    page_alone.sub_queries = vec![];
    let (page_only_proof, _cost) = page_alone
        .execute_with_proof(&drive, None, None, pv)
        .expect("the page alone proves");
    assert!(
        query
            .verify_composite_documents_proof(&page_only_proof, pv)
            .is_err(),
        "a page-only proof must fail the composite verification"
    );
}

/// The plain (page-only) surfaces refuse a query carrying sub-queries
/// instead of silently proving or verifying the page alone — on the
/// verify side that silence would report the whole composition verified.
#[test]
fn should_refuse_composite_queries_on_plain_surfaces() {
    let (drive, feed, dashpay) = setup();
    let pv = platform_version();
    let query = feed_query(&feed, &dashpay, None);

    let refused = drive
        .query_documents(query.clone(), None, false, None, None)
        .expect_err("plain query_documents must refuse sub-queries");
    assert!(
        refused.to_string().contains("would silently ignore"),
        "{refused}"
    );
    let refused = query
        .clone()
        .execute_with_proof(&drive, None, None, pv)
        .expect_err("the plain proof surface must refuse sub-queries");
    assert!(
        refused.to_string().contains("would silently ignore"),
        "{refused}"
    );
    let refused = query
        .verify_proof(&[], pv)
        .expect_err("the plain verifier must refuse sub-queries");
    assert!(
        refused.to_string().contains("would silently ignore"),
        "{refused}"
    );
}

/// A by-id join whose derived id has no document is an invalid proof
/// (and corrupted state on the server): a permanentDocument reference
/// cannot dangle.
#[test]
fn should_refuse_a_dangling_reference() {
    let (drive, feed, _dashpay) = setup();
    insert_post(
        &drive,
        &feed,
        POST_A,
        OWNER_1,
        "dash",
        Some(MISSING_POST),
        1,
    );
    let pv = platform_version();
    let query = page_by_hashtag(&feed, "dash", Some(10)).with_sub_queries(vec![bound(
        &feed,
        "post",
        SubQueryKind::Documents,
        BindingSource::Page,
        "quotedPostId",
        "$id",
        None,
    )]);

    let refused = drive.query_composite_documents(&query, None, None, pv);
    assert!(
        matches!(refused, Err(Error::Proof(_))),
        "expected the missing-document refusal, got {refused:?}"
    );
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("the proof itself generates");
    assert!(
        query.verify_composite_documents_proof(&proof, pv).is_err(),
        "the verifier must refuse a dangling reference"
    );
}

/// When the page is itself a by-ids fetch and a join targets the same
/// type, both land in the primary tree: the page keeps its own ids, the
/// join keeps the derived ones.
#[test]
fn should_tell_a_by_ids_page_from_a_join_on_the_same_type() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let post_type = feed.document_type_for_name("post").expect("post");
    let page = DriveDocumentQuery {
        contract: &feed,
        document_type: post_type,
        internal_clauses: InternalClauses {
            primary_key_in_clause: Some(WhereClause {
                field: "$id".to_string(),
                operator: WhereOperator::In,
                value: Value::Array(vec![Value::Identifier(POST_A), Value::Identifier(POST_B)]),
            }),
            primary_key_equal_clause: None,
            in_clauses: vec![],
            range_clause: None,
            equal_clauses: Default::default(),
        },
        offset: None,
        limit: Some(2),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };
    let query = page.with_sub_queries(vec![bound(
        &feed,
        "post",
        SubQueryKind::Documents,
        BindingSource::Page,
        "quotedPostId",
        "$id",
        None,
    )]);

    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("executes")
        .result;
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    for result in [&materialized, &verified] {
        assert_eq!(ids(&result.page_documents), vec![POST_A, POST_B]);
        assert_eq!(ids(result.sub_results[0].documents()), vec![POST_D]);
    }
}

#[test]
fn should_reject_invalid_composite_shapes() {
    let (drive, feed, dashpay) = setup();
    let pv = platform_version();
    let base = feed_query(&feed, &dashpay, Some(OWNER_1));
    let expect_unsupported = |query: DriveDocumentQuery, what: &str| {
        let result = drive.query_composite_documents(&query, None, None, pv);
        assert!(
            matches!(result, Err(Error::Query(_))),
            "{what}: expected a query rejection, got {result:?}"
        );
    };

    let mut no_limit = base.clone();
    no_limit.limit = None;
    expect_unsupported(no_limit, "page without a limit");

    let mut oversized = base.clone();
    oversized.limit = Some(101);
    expect_unsupported(oversized, "page limit above the bound-value cap");

    let mut none = base.clone();
    none.sub_queries.clear();
    expect_unsupported(none, "no sub-queries");

    let mut too_many = base.clone();
    let extra = too_many.sub_queries[LIKE_COUNTS].clone();
    while too_many.sub_queries.len() <= MAX_SUB_QUERIES {
        too_many.sub_queries.push(extra.clone());
    }
    expect_unsupported(too_many, "more sub-queries than the cap");

    let mut counted_with_limit = base.clone();
    counted_with_limit.sub_queries[LIKE_COUNTS].limit = Some(5);
    expect_unsupported(counted_with_limit, "count with a limit");

    let mut unbound_count = base.clone();
    unbound_count.sub_queries[LIKE_COUNTS].binding = None;
    expect_unsupported(unbound_count, "unbound count");

    let mut join_without_reference = base.clone();
    join_without_reference.sub_queries[QUOTED_POSTS]
        .binding
        .as_mut()
        .expect("bound")
        .source_property = "$ownerId".to_string();
    expect_unsupported(
        join_without_reference,
        "by-id join from a non-refersTo source",
    );

    let mut join_with_limit = base.clone();
    join_with_limit.sub_queries[QUOTED_POSTS].limit = Some(5);
    expect_unsupported(join_with_limit, "by-id join with a limit");

    let mut filtered_join = base.clone();
    filtered_join.sub_queries[QUOTED_POSTS]
        .where_clauses
        .push(WhereClause {
            field: "hashtag".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Text("dash".to_string()),
        });
    for result in [
        filtered_join
            .sub_query_document_query(
                &filtered_join.sub_queries[QUOTED_POSTS],
                &[Identifier::from(POST_D)],
                pv,
            )
            .map(|_| ()),
        drive
            .query_composite_documents(&filtered_join, None, None, pv)
            .map(|_| ()),
        drive
            .query_composite_documents_with_proof(&filtered_join, pv)
            .map(|_| ()),
        filtered_join
            .verify_composite_documents_proof(&[], pv)
            .map(|_| ()),
    ] {
        assert!(matches!(result, Err(Error::Query(_))), "{result:?}");
        assert!(result.unwrap_err().to_string().contains("no fixed clauses"));
    }

    let mut lookup_without_limit = base.clone();
    lookup_without_limit.sub_queries[REPOSTS].limit = None;
    expect_unsupported(lookup_without_limit, "non-unique lookup without a limit");

    let mut bounded_lookup_with_limit = base.clone();
    bounded_lookup_with_limit.sub_queries[AUTHOR_PROFILES].limit = Some(20);
    expect_unsupported(
        bounded_lookup_with_limit,
        "value-bounded lookup with a limit",
    );

    let mut forward_binding = base.clone();
    forward_binding.sub_queries[LIKE_COUNTS]
        .binding
        .as_mut()
        .expect("bound")
        .source = BindingSource::SubQuery(QUOTED_POSTS);
    expect_unsupported(forward_binding, "binding to a later sub-query");

    let mut bound_to_a_count = base.clone();
    bound_to_a_count.sub_queries[QUOTED_AUTHOR_PROFILES]
        .binding
        .as_mut()
        .expect("bound")
        .source = BindingSource::SubQuery(LIKE_COUNTS);
    expect_unsupported(bound_to_a_count, "binding to a count sub-query");

    let mut fixed_on_bound_field = base.clone();
    fixed_on_bound_field.sub_queries[REPOSTS]
        .where_clauses
        .push(WhereClause {
            field: "postId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(POST_A),
        });
    expect_unsupported(fixed_on_bound_field, "fixed clause on the bound field");

    let mut unknown_property = base.clone();
    unknown_property.sub_queries[LIKE_COUNTS]
        .binding
        .as_mut()
        .expect("bound")
        .source_property = "nope".to_string();
    expect_unsupported(unknown_property, "unknown source property");

    let mut non_identifier_property = base.clone();
    non_identifier_property.sub_queries[LIKE_COUNTS]
        .binding
        .as_mut()
        .expect("bound")
        .source_property = "hashtag".to_string();
    expect_unsupported(non_identifier_property, "non-identifier source property");

    let mut ordered_join = base.clone();
    ordered_join.sub_queries[QUOTED_POSTS].order_by = vec![OrderClause {
        field: "hashtag".to_string(),
        ascending: true,
    }];
    expect_unsupported(ordered_join, "ordered by-id join");

    let mut count_on_a_looked_up_index = base.clone();
    count_on_a_looked_up_index.sub_queries.push(bound(
        &feed,
        "repost",
        SubQueryKind::Count,
        BindingSource::Page,
        "$id",
        "postId",
        None,
    ));
    expect_unsupported(
        count_on_a_looked_up_index,
        "count on the index a documents lookup reads through",
    );
}

#[test]
fn should_check_count_and_document_descents_against_the_actual_bound_values() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    insert_repost(&drive, &feed, OWNER_3, POST_D, 23);
    let pv = platform_version();
    let mut query = page_by_hashtag(&feed, "dash", Some(10)).with_sub_queries(vec![
        bound(
            &feed,
            "repost",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        ),
        DriveSubQuery {
            contract: &feed,
            document_type: feed.document_type_for_name("repost").expect("repost"),
            kind: SubQueryKind::Documents,
            where_clauses: vec![WhereClause {
                field: "postId".into(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(POST_B),
            }],
            order_by: vec![],
            limit: None,
            binding: Some(SubQueryBinding {
                source: BindingSource::Page,
                source_property: "$ownerId".into(),
                field: "$ownerId".into(),
            }),
        },
    ]);
    for result in [
        drive
            .query_composite_documents(&query, None, None, pv)
            .map(|_| ()),
        drive
            .query_composite_documents_with_proof(&query, pv)
            .map(|_| ()),
    ] {
        assert!(matches!(result, Err(Error::Query(_))), "{result:?}");
        let error = result.unwrap_err().to_string();
        assert!(error.contains("another component descends"), "{error}");
    }

    // Moving the document selection to D leaves the A/B/C count trees
    // untouched, although the base paths still nest on the same index.
    query.sub_queries[1].where_clauses[0].value = Value::Identifier(POST_D);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("disjoint counts and documents materialize")
        .result;
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("disjoint counts and documents prove");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("disjoint counts and documents verify");
    assert_eq!(
        counts(&verified.sub_results[0]),
        BTreeMap::from([(POST_A, 1), (POST_B, 2)])
    );
    assert_eq!(
        post_ids_of(&verified.sub_results[1], "postId"),
        vec![POST_D]
    );
    assert_eq!(verified.sub_results, materialized.sub_results);
}

/// What a composite page's direction is before protocol version 16, for the page
/// of a feed ordered newest first. The direction is the one its proof walks the page's outermost index
/// level in, not the page's `orderBy`: with equality clauses only, that level is
/// the last equality's, which is walked ascending, and a range clause (the cursor
/// of the next page) makes it the range's own, walked as ordered. The merged proof
/// is built in that direction, so changing it for a protocol version that serves
/// composite queries breaks proofs between releases; this pins it, with what it
/// means for a lookup and a sibling.
#[test]
fn should_walk_a_page_with_only_equalities_ascending_before_version_16() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = before_own_directions();
    let next_page = || timeline_page(&feed, "dash", 10);
    let first_page = || {
        let mut page = next_page();
        page.internal_clauses.range_clause = None;
        page
    };
    let order = |field: &str, ascending: bool| OrderClause {
        field: field.into(),
        ascending,
    };
    let lookup = |ascending: Option<bool>| {
        let mut lookup = bound(
            &feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            Some(1),
        );
        lookup.order_by = ascending
            .map(|ascending| order("postId", ascending))
            .into_iter()
            .collect();
        lookup
    };
    // Owner 1's reposts, of which there is one: post B's.
    let sibling = |ascending: bool| DriveSubQuery {
        contract: &feed,
        document_type: feed.document_type_for_name("repost").expect("repost"),
        kind: SubQueryKind::Documents,
        where_clauses: vec![WhereClause {
            field: "$ownerId".into(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(OWNER_1),
        }],
        order_by: vec![order("$ownerId", true), order("postId", ascending)],
        limit: Some(5),
        binding: None,
    };
    let verified = |query: &DriveDocumentQuery| {
        let (proof, _) = drive.query_composite_documents_with_proof(query, pv)?;
        let (_, result) = query.verify_composite_documents_proof(&proof, pv)?;
        assert_eq!(
            ids(&result.page_documents),
            vec![POST_C, POST_B, POST_A],
            "both pages are newest first"
        );
        Ok::<_, Error>(result)
    };
    let refusal = |query: DriveDocumentQuery| {
        let Err(Error::Query(error)) = verified(&query) else {
            panic!("the ordering is refused");
        };
        error.to_string()
    };

    for (page, ascending, reposted) in [(first_page(), true, POST_A), (next_page(), false, POST_B)]
    {
        assert_eq!(
            page.construct_path_query(None, pv)
                .expect("the page lowers")
                .query
                .query
                .left_to_right,
            ascending
        );
        // A lookup left unordered walks as one ordered in the direction, which
        // decides the rows its limit keeps.
        for order_by in [None, Some(ascending)] {
            let result = verified(&page.clone().with_sub_queries(vec![lookup(order_by)]))
                .expect("a lookup in the page's direction verifies");
            assert_eq!(
                post_ids_of(&result.sub_results[0], "postId"),
                vec![reposted]
            );
        }
        // The other direction is refused, naming the one to use.
        let expected = if ascending {
            "must be ascending"
        } else {
            "must be descending"
        };
        let message = refusal(
            page.clone()
                .with_sub_queries(vec![lookup(Some(!ascending))]),
        );
        assert!(message.contains(expected), "{message}");

        // A sibling is held to its own outermost level too, so with equality
        // clauses only it fits the first page alone, however it is ordered.
        for sibling_ascending in [true, false] {
            let query = page
                .clone()
                .with_sub_queries(vec![sibling(sibling_ascending)]);
            if ascending {
                let result = verified(&query).expect("the sibling verifies");
                assert_eq!(post_ids_of(&result.sub_results[0], "postId"), vec![POST_B]);
            } else {
                let message = refusal(query);
                assert!(message.contains(expected), "{message}");
            }
        }
        // A range clause on its ordering property makes it follow its `orderBy`.
        let mut ranged = sibling(ascending);
        ranged.where_clauses.push(WhereClause {
            field: "postId".into(),
            operator: WhereOperator::GreaterThan,
            value: Value::Identifier([0; 32]),
        });
        let result = verified(&page.with_sub_queries(vec![ranged]))
            .expect("a sibling ranged on its ordering verifies");
        assert_eq!(post_ids_of(&result.sub_results[0], "postId"), vec![POST_B]);
    }
}

/// A proof and its verification, and the read without a proof when the types allow one: both
/// must agree. An error is a refusal to answer: a proof that was made verifies.
fn answer(
    drive: &crate::drive::Drive,
    query: &DriveDocumentQuery,
    pv: &PlatformVersion,
) -> Result<(Vec<Document>, Vec<SubQueryResult>), Error> {
    let (proof, _) = drive.query_composite_documents_with_proof(query, pv)?;
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("a proof that was made verifies");
    match drive.query_composite_documents(query, None, None, pv) {
        Ok(materialized) => {
            let materialized = materialized.result;
            assert_eq!(verified.page_documents, materialized.page_documents);
            assert_eq!(verified.sub_results, materialized.sub_results);
        }
        // An indexOnly projection missing a property is served proved only.
        Err(Error::Query(QuerySyntaxError::Unsupported(message))) => {
            assert!(message.contains("indexOnly"), "{message}")
        }
        Err(error) => panic!("proved, but refused without a proof: {error}"),
    }
    Ok((verified.page_documents, verified.sub_results))
}

fn order(field: &str, ascending: bool) -> OrderClause {
    OrderClause {
        field: field.into(),
        ascending,
    }
}

/// From protocol version 16 the first page of a feed, which has equality clauses only, and the
/// next one, which adds a range clause as its cursor, treat a sub-query alike: one that is
/// ordered walks as ordered, and a lookup that is not follows the page's `orderBy`.
#[test]
fn should_walk_each_sub_query_its_own_way_on_every_page() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let page = |newest_first: bool, cursor: bool| {
        let mut page = timeline_page(&feed, "dash", 10);
        page.order_by["$createdAt"].ascending = !newest_first;
        if !cursor {
            page.internal_clauses.range_clause = None;
        }
        page
    };
    let lookup = |ascending: Option<bool>| {
        let mut lookup = bound(
            &feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            Some(1),
        );
        lookup.order_by = ascending
            .map(|ascending| order("postId", ascending))
            .into_iter()
            .collect();
        lookup
    };
    // The posts owner 1 likes, all of whose clauses are equalities.
    let sibling = |ascending: bool| DriveSubQuery {
        contract: &feed,
        document_type: feed.document_type_for_name("like").expect("like"),
        kind: SubQueryKind::Documents,
        where_clauses: vec![WhereClause {
            field: "$ownerId".into(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(OWNER_1),
        }],
        order_by: vec![order("postId", ascending)],
        limit: Some(5),
        binding: None,
    };
    let kept_by_the_limit = |ascending: bool| if ascending { POST_A } else { POST_B };

    for newest_first in [true, false] {
        for cursor in [false, true] {
            for lookup_order in [None, Some(true), Some(false)] {
                for sibling_order in [true, false] {
                    let query = page(newest_first, cursor)
                        .with_sub_queries(vec![lookup(lookup_order), sibling(sibling_order)]);
                    let (page, results) =
                        answer(&drive, &query, pv).expect("every ordering is served");
                    let mut posts = vec![POST_A, POST_B, POST_C];
                    if newest_first {
                        posts.reverse();
                    }
                    assert_eq!(ids(&page), posts);
                    assert_eq!(
                        post_ids_of(&results[0], "postId"),
                        vec![kept_by_the_limit(lookup_order.unwrap_or(!newest_first))],
                        "newest first {newest_first}, cursor {cursor}, lookup {lookup_order:?}"
                    );
                    let mut liked = vec![POST_A, POST_B];
                    if !sibling_order {
                        liked.reverse();
                    }
                    assert_eq!(post_ids_of(&results[1], "postId"), liked);
                }
            }
        }
    }
}

/// An unordered lookup follows the page's `orderBy` also when an equality fixes the field it
/// names, as it does under the `in` clause of the same one value.
#[test]
fn should_follow_an_order_by_on_a_field_an_equality_fixes() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    for (field, value, single) in [
        ("$id", Value::Identifier(POST_A), true),
        ("$id", Value::Identifier(POST_A), false),
        ("hashtag", Value::Text("dash".into()), true),
    ] {
        for (ascending, reposted) in [(true, POST_A), (false, POST_B)] {
            let mut page = page_by_hashtag(&feed, "dash", Some(10));
            page.internal_clauses = InternalClauses::extract_from_clauses(
                vec![WhereClause {
                    field: field.into(),
                    operator: if single {
                        WhereOperator::Equal
                    } else {
                        WhereOperator::In
                    },
                    value: if single {
                        value.clone()
                    } else {
                        Value::Array(vec![value.clone()])
                    },
                }],
                pv,
            )
            .expect("page clauses");
            page.order_by.insert(field.into(), order(field, ascending));
            // The posts owner 1 likes, A and B, and the first repost of them.
            let query = page.with_sub_queries(vec![
                DriveSubQuery {
                    contract: &feed,
                    document_type: feed.document_type_for_name("like").expect("like"),
                    kind: SubQueryKind::Documents,
                    where_clauses: vec![WhereClause {
                        field: "$ownerId".into(),
                        operator: WhereOperator::Equal,
                        value: Value::Identifier(OWNER_1),
                    }],
                    order_by: vec![order("postId", true)],
                    limit: Some(5),
                    binding: None,
                },
                bound(
                    &feed,
                    "repost",
                    SubQueryKind::Documents,
                    BindingSource::SubQuery(0),
                    "postId",
                    "postId",
                    Some(1),
                ),
            ]);
            let (_, results) = answer(&drive, &query, pv).expect("served");
            assert_eq!(
                post_ids_of(&results[1], "postId"),
                vec![reposted],
                "{field}, single {single}, ascending {ascending}"
            );
        }
    }
}

/// A client released before protocol version 16 still verifies a page with the counts and the
/// joined documents of a feed: neither has a direction of its own, so the query the proof covers
/// is the same under both rules.
#[test]
fn should_keep_the_merged_query_of_a_page_with_counts_and_joins() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    for ranged in [true, false] {
        let mut page = timeline_page(&feed, "dash", 10);
        if !ranged {
            page.internal_clauses.range_clause = None;
        }
        let sub_queries = feed_query(&feed, &dashpay, None).sub_queries;
        let query = page.with_sub_queries(sub_queries[..=QUOTED_POSTS].to_vec());
        let [before, from_16] = [before_own_directions(), platform_version()].map(|pv| {
            let (page, _) = answer(&drive, &query, pv).expect("served");
            let derived = query.derive_all(&page, |_| None).expect("derives");
            let (page, sub_queries, removals) =
                query.proof_path_queries(&derived, pv).expect("components");
            DriveDocumentQuery::merged_path_query(&page, &sub_queries, &removals, pv)
                .expect("merges")
        });
        assert_eq!(before, from_16);
    }
}

/// The one refusal of an ordering left from protocol version 16: two lookups that read the same
/// index path in opposite orders, refused before any data is read. In the same order they share
/// it, whichever way the page walks.
#[test]
fn should_refuse_only_opposite_orders_on_one_index_path() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let profiles = |source: BindingSource, ascending: bool| {
        let mut profiles = bound(
            &dashpay,
            "profile",
            SubQueryKind::Documents,
            source,
            "$ownerId",
            "$ownerId",
            None,
        );
        profiles.order_by.push(order("$ownerId", ascending));
        profiles
    };
    let query = |hashtag: &str, authors: bool, quoted_authors: bool| {
        page_by_hashtag(&feed, hashtag, Some(10)).with_sub_queries(vec![
            bound(
                &feed,
                "post",
                SubQueryKind::Documents,
                BindingSource::Page,
                "quotedPostId",
                "$id",
                None,
            ),
            profiles(BindingSource::Page, authors),
            profiles(BindingSource::SubQuery(0), quoted_authors),
        ])
    };
    for ascending in [true, false] {
        let (_, results) = answer(&drive, &query("dash", ascending, ascending), pv)
            .expect("one order on the shared path is served");
        let mut authors = vec![OWNER_1, OWNER_3];
        if !ascending {
            authors.reverse();
        }
        assert_eq!(owner_ids(results[1].documents()), authors);
        assert_eq!(owner_ids(results[2].documents()), vec![OWNER_3]);

        for hashtag in ["dash", "empty"] {
            let query = query(hashtag, ascending, !ascending);
            for result in [
                drive
                    .query_composite_documents(&query, None, None, pv)
                    .map(|_| ()),
                drive
                    .query_composite_documents_with_proof(&query, pv)
                    .map(|_| ()),
                query.verify_composite_documents_proof(&[], pv).map(|_| ()),
            ] {
                let Err(Error::Query(error)) = result else {
                    panic!("opposite orders are refused, got {result:?}");
                };
                assert!(error.to_string().contains("opposite orders"), "{error}");
            }
        }
    }
}

/// Every pair of the sub-queries a feed asks for, in every order, on every kind of page: what is
/// served holds the documents each lookup and sibling returns as a query of its own, proved and
/// not, and nothing served before protocol version 16 is refused from it but opposite orders on
/// one index path.
#[test]
fn should_answer_every_pair_of_sub_queries_as_each_would_be_alone() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();

    let mut pages = Vec::new();
    for ascending in [true, false] {
        for cursor in [true, false] {
            let mut page = timeline_page(&feed, "dash", 3);
            page.order_by["$createdAt"].ascending = ascending;
            if !cursor {
                page.internal_clauses.range_clause = None;
            }
            pages.push(page);
        }
        let mut by_ids = page_by_hashtag(&feed, "dash", Some(3));
        by_ids.internal_clauses = InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "$id".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![
                    Value::Identifier(POST_A),
                    Value::Identifier(POST_B),
                    Value::Identifier(POST_C),
                ]),
            }],
            pv,
        )
        .expect("by-ids page");
        by_ids
            .order_by
            .insert("$id".into(), order("$id", ascending));
        pages.push(by_ids);
    }

    let equal = |field: &str, value: [u8; 32]| WhereClause {
        field: field.into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(value),
    };
    let documents = SubQueryKind::Documents;
    let sibling = |type_name: &str, where_clauses, order_by| DriveSubQuery {
        contract: &feed,
        document_type: feed.document_type_for_name(type_name).expect("type"),
        kind: documents,
        where_clauses,
        order_by,
        limit: Some(2),
        binding: None,
    };
    let mut sub_queries = vec![
        bound(
            &feed,
            "like",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        ),
        bound(
            &feed,
            "post",
            documents,
            BindingSource::Page,
            "quotedPostId",
            "$id",
            None,
        ),
    ];
    for owner in [OWNER_1, OWNER_3] {
        let mut reposts_by = bound(
            &feed,
            "repost",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        );
        reposts_by.where_clauses.push(equal("$ownerId", owner));
        sub_queries.push(reposts_by);
    }
    for ascending in [None, Some(true), Some(false)] {
        for (contract, type_name, source_property, field, limit, fixed) in [
            (&feed, "repost", "$id", "postId", Some(1), None),
            (&feed, "repost", "$id", "postId", Some(3), None),
            (&feed, "repost", "$id", "postId", None, Some(OWNER_1)),
            (&dashpay, "profile", "$ownerId", "$ownerId", None, None),
        ] {
            let mut lookup = bound(
                contract,
                type_name,
                documents,
                BindingSource::Page,
                source_property,
                field,
                limit,
            );
            lookup.where_clauses = fixed
                .map(|owner| equal("$ownerId", owner))
                .into_iter()
                .collect();
            lookup.order_by = ascending
                .map(|ascending| order(field, ascending))
                .into_iter()
                .collect();
            sub_queries.push(lookup);
        }
        let Some(ascending) = ascending else {
            continue;
        };
        sub_queries.push(sibling("repost", vec![], vec![order("$id", ascending)]));
        sub_queries.push(sibling(
            "repost",
            vec![equal("postId", POST_B)],
            vec![order("$ownerId", ascending)],
        ));
    }

    let (mut served, mut served_before) = (0, 0);
    for page in &pages {
        for first in &sub_queries {
            for second in &sub_queries {
                let query = page
                    .clone()
                    .with_sub_queries(vec![first.clone(), second.clone()]);
                let before = answer(&drive, &query, before_own_directions());
                let answered = match answer(&drive, &query, pv) {
                    Ok(answered) => answered,
                    Err(Error::Query(error)) => {
                        // An unordered lookup follows the page's `orderBy` now, which can
                        // set it against one ordered on the same path.
                        assert!(
                            before.is_err() || error.to_string().contains("opposite orders"),
                            "refused only from version 16: {error}"
                        );
                        continue;
                    }
                    Err(error) => panic!("neither served nor refused: {error}"),
                };
                served += 1;
                served_before += usize::from(before.is_ok());
                for (sub_query, result) in [first, second].into_iter().zip(&answered.1) {
                    if sub_query.kind == SubQueryKind::Count
                        || sub_query
                            .binding
                            .as_ref()
                            .is_some_and(|binding| binding.field == "$id")
                    {
                        continue;
                    }
                    let values = match &sub_query.binding {
                        Some(binding) => query
                            .derive_values(binding, &answered.0)
                            .expect("the page's values"),
                        None => vec![],
                    };
                    let alone = query
                        .sub_query_document_query(sub_query, &values, pv)
                        .expect("a documents query");
                    if let Some(clause) = sub_query.order_by.first() {
                        assert_eq!(&alone.order_by[&clause.field], clause);
                    }
                    let expected = drive
                        .query_documents(alone, None, false, None, None)
                        .expect("the query alone");
                    assert_eq!(result.documents(), expected.documents());
                }
            }
        }
    }
    assert!(
        served_before > 100 && served > served_before,
        "{served_before} pairs were served, and now {served}"
    );
}

/// The exception to the rule above: the page of an indexOnly type whose equalities fix the
/// index's prefix is rooted at the terminal level, so it follows the terminal's ordering.
#[test]
fn should_walk_an_index_only_page_with_only_equalities_as_its_terminal_is_ordered() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    for (ascending, liked, reposted) in [
        (true, vec![POST_A, POST_B], POST_A),
        (false, vec![POST_B, POST_A], POST_B),
    ] {
        // The posts owner 1 likes, in the order of their ids, with one repost of them.
        let mut page = page_by_hashtag(&feed, "dash", Some(10));
        page.document_type = feed.document_type_for_name("like").expect("like");
        page.internal_clauses = InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(OWNER_1),
            }],
            pv,
        )
        .expect("likes of an owner");
        page.order_by.insert(
            "postId".into(),
            OrderClause {
                field: "postId".into(),
                ascending,
            },
        );
        let query = page.with_sub_queries(vec![bound(
            &feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "postId",
            "postId",
            Some(1),
        )]);
        let (proof, _) = drive
            .query_composite_documents_with_proof(&query, pv)
            .expect("proves");
        let (_, result) = query
            .verify_composite_documents_proof(&proof, pv)
            .expect("verifies");
        let page = SubQueryResult::Documents(result.page_documents);
        assert_eq!(post_ids_of(&page, "postId"), liked);
        assert_eq!(
            post_ids_of(&result.sub_results[0], "postId"),
            vec![reposted]
        );
    }
}

/// A minimal request never conflicts with the page's direction: a
/// documents sub-query the caller left unordered on its bound field walks
/// the page's way, so a descending page with default lookups merges and
/// verifies, while an explicit ordering that disagrees is refused before
/// protocol version 16.
#[test]
fn should_inherit_the_page_direction_for_unordered_lookups() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let descending_page = || {
        let mut page = page_by_hashtag(&feed, "dash", Some(3));
        page.internal_clauses = InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "$id".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![
                    Value::Identifier(POST_A),
                    Value::Identifier(POST_B),
                    Value::Identifier(POST_C),
                ]),
            }],
            pv,
        )
        .expect("by-id page");
        page.order_by.insert(
            "$id".into(),
            OrderClause {
                field: "$id".into(),
                ascending: false,
            },
        );
        page
    };
    let like_counts = || {
        bound(
            &feed,
            "like",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        )
    };
    let round_trip = |query: &DriveDocumentQuery, what: &str| {
        let materialized = drive
            .query_composite_documents(query, None, None, pv)
            .unwrap_or_else(|e| panic!("{what} materializes: {e}"))
            .result;
        assert_eq!(
            ids(&materialized.page_documents),
            vec![POST_C, POST_B, POST_A]
        );
        let (proof, _) = drive
            .query_composite_documents_with_proof(query, pv)
            .unwrap_or_else(|e| panic!("{what} proves: {e}"));
        let (_, verified) = query
            .verify_composite_documents_proof(&proof, pv)
            .unwrap_or_else(|e| panic!("{what} verifies: {e}"));
        assert_eq!(verified.page_documents, materialized.page_documents);
        assert_eq!(verified.sub_results, materialized.sub_results);
        materialized
    };

    // The feed shape: cross-contract profiles, the viewer's marks (both
    // value-bounded) and a count, none of them ordered by the caller.
    let mut viewer_likes = bound(
        &feed,
        "like",
        SubQueryKind::Documents,
        BindingSource::Page,
        "$id",
        "postId",
        None,
    );
    viewer_likes.where_clauses = vec![WhereClause {
        field: "$ownerId".into(),
        operator: WhereOperator::Equal,
        value: Value::Identifier(OWNER_1),
    }];
    let feed_shape = descending_page().with_sub_queries(vec![
        bound(
            &dashpay,
            "profile",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$ownerId",
            "$ownerId",
            None,
        ),
        viewer_likes,
        like_counts(),
    ]);
    // The viewer's likes are read through `byLiker`, which lacks the like's
    // required hashtag: refused without a proof, so this shape is read proved.
    assert!(matches!(
        drive.query_composite_documents(&feed_shape, None, None, pv),
        Err(Error::Query(QuerySyntaxError::Unsupported(_)))
    ));
    let (proof, _) = drive
        .query_composite_documents_with_proof(&feed_shape, pv)
        .expect("the descending feed shape proves");
    let (_, result) = feed_shape
        .verify_composite_documents_proof(&proof, pv)
        .expect("the descending feed shape verifies");
    assert_eq!(ids(&result.page_documents), vec![POST_C, POST_B, POST_A]);
    // The lookups inherited the page's direction: descending by their
    // bound field.
    assert_eq!(
        owner_ids(result.sub_results[0].documents()),
        vec![OWNER_3, OWNER_1],
        "profiles walk owners descending"
    );
    assert_eq!(
        post_ids_of(&result.sub_results[1], "postId"),
        vec![POST_B, POST_A],
        "the viewer's likes, posts descending"
    );
    assert_eq!(
        counts(&result.sub_results[2]),
        BTreeMap::from([(POST_A, 2), (POST_B, 1)])
    );

    // A limited lookup under the page's own contract. Its limit caps the
    // rows it returns in total, in walk order, like an ordinary `IN`
    // query's: walking posts descending, the one row is B's.
    let limited_lookup = descending_page().with_sub_queries(vec![
        bound(
            &feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            Some(1),
        ),
        like_counts(),
    ]);
    let result = round_trip(&limited_lookup, "the limited lookup");
    assert_eq!(
        post_ids_of(&result.sub_results[0], "postId"),
        vec![POST_B],
        "the single repost row comes from the highest post id"
    );

    // Both at once: the cross-contract lookup lifts the merged root to the
    // tree root, so the page's contract becomes a synthesized split that
    // the limited lookup descends into. grovedb #851 gives that split the
    // inputs' direction; before it, this descending composition was
    // refused while its ascending twin merged.
    let combined = descending_page().with_sub_queries(vec![
        bound(
            &dashpay,
            "profile",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$ownerId",
            "$ownerId",
            None,
        ),
        bound(
            &feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            Some(1),
        ),
        like_counts(),
    ]);
    let result = round_trip(&combined, "the cross-contract shape with a limited lookup");
    assert_eq!(
        owner_ids(result.sub_results[0].documents()),
        vec![OWNER_3, OWNER_1]
    );
    assert_eq!(post_ids_of(&result.sub_results[1], "postId"), vec![POST_B]);

    // Before protocol version 16 an explicit ordering that disagrees with
    // the page is refused, on every entry point.
    let pv = before_own_directions();
    let mut conflicting = limited_lookup.clone();
    conflicting.sub_queries[0].order_by.push(OrderClause {
        field: "postId".into(),
        ascending: true,
    });
    for result in [
        drive
            .query_composite_documents(&conflicting, None, None, pv)
            .map(|_| ()),
        drive
            .query_composite_documents_with_proof(&conflicting, pv)
            .map(|_| ()),
        conflicting
            .verify_composite_documents_proof(&[], pv)
            .map(|_| ()),
    ] {
        assert!(matches!(result, Err(Error::Query(_))), "{result:?}");
        assert!(result.unwrap_err().to_string().contains("outer ordering"));
    }
}

#[test]
fn should_reject_zero_limits() {
    let (drive, feed, dashpay) = setup();
    let pv = platform_version();
    let base = feed_query(&feed, &dashpay, None);

    let mut zero_page = base.clone();
    zero_page.limit = Some(0);
    let refused = zero_page
        .validate_composite(pv)
        .expect_err("a zero page limit is refused");
    assert!(refused.to_string().contains("at least 1"), "{refused}");

    let mut zero_lookup = base.clone();
    zero_lookup.sub_queries[REPOSTS].limit = Some(0);
    let refused = zero_lookup
        .validate_composite(pv)
        .expect_err("a zero lookup limit is refused");
    assert!(refused.to_string().contains("at least 1"), "{refused}");

    let mut zero_sibling = base;
    zero_sibling.sub_queries.push(DriveSubQuery {
        contract: &feed,
        document_type: feed.document_type_for_name("repost").expect("repost"),
        kind: SubQueryKind::Documents,
        where_clauses: vec![],
        order_by: vec![],
        limit: Some(0),
        binding: None,
    });
    let refused = zero_sibling
        .validate_composite(pv)
        .expect_err("a zero sibling limit is refused");
    assert!(refused.to_string().contains("at least 1"), "{refused}");
    drop(drive);
}

#[test]
fn should_reject_a_bound_field_that_is_not_identifier_typed() {
    let (drive, feed, dashpay) = setup();
    let pv = platform_version();
    let mut query = feed_query(&feed, &dashpay, None);
    // `hashtag` is a string: no derived identifier could ever match it.
    query.sub_queries.push(bound(
        &feed,
        "post",
        SubQueryKind::Documents,
        BindingSource::Page,
        "$id",
        "hashtag",
        Some(5),
    ));
    let refused = query
        .validate_composite(pv)
        .expect_err("a string bound field is refused");
    assert!(
        refused.to_string().contains("not identifier-typed"),
        "{refused}"
    );
    drop(drive);
}

/// A bound sub-query that derives nothing contributes no branch, so the
/// merged root is decided by the components that are always present.
/// A limited page with a sub-query below its own path would land at the
/// root on any page where the other bound sub-queries derive nothing;
/// that is refused up front rather than failing on such a page.
#[test]
fn should_reject_a_limited_page_a_sub_query_below_it_could_leave_at_the_merged_root() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    // The page walks `like` through [hashtag, postId] with the hashtag
    // fixed; the lookup fixes the postId too and binds the terminal, so
    // its path extends the page's.
    let like_type = feed.document_type_for_name("like").expect("like");
    let page = DriveDocumentQuery {
        contract: &feed,
        document_type: like_type,
        internal_clauses: InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "hashtag".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text("dash".to_string()),
            }],
            pv,
        )
        .expect("clauses extract"),
        offset: None,
        limit: Some(10),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };
    let mut below_the_page = bound(
        &feed,
        "like",
        SubQueryKind::Documents,
        BindingSource::Page,
        "$ownerId",
        "$ownerId",
        None,
    );
    below_the_page.where_clauses = vec![
        WhereClause {
            field: "hashtag".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Text("dash".to_string()),
        },
        WhereClause {
            field: "postId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(POST_A),
        },
    ];
    let query = page.with_sub_queries(vec![
        below_the_page,
        // A bound sub-query elsewhere: present on some pages, absent
        // on others, so the merged root moves with the data.
        bound(
            &feed,
            "post",
            SubQueryKind::Documents,
            BindingSource::Page,
            "postId",
            "$id",
            None,
        ),
    ]);
    let refused = query
        .validate_composite(pv)
        .expect_err("a limited page above a sub-query is refused");
    assert!(
        refused.to_string().contains("lands at the merged root"),
        "{refused}"
    );
}

/// A `$id ==` page lowers with a limit of one whatever its limit says;
/// the proof query drops it like a `$id IN` page's, so the page and a
/// join on its type share the primary tree without a budget to lift.
#[test]
fn should_prove_a_single_id_page_with_a_join_on_the_same_type() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let mut page = page_by_hashtag(&feed, "dash", Some(1));
    page.internal_clauses = InternalClauses::extract_from_clauses(
        vec![WhereClause {
            field: "$id".into(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(POST_A),
        }],
        pv,
    )
    .expect("by-id page");
    let query = page.with_sub_queries(vec![bound(
        &feed,
        "post",
        SubQueryKind::Documents,
        BindingSource::Page,
        "quotedPostId",
        "$id",
        None,
    )]);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    assert_eq!(ids(&materialized.page_documents), vec![POST_A]);
    assert_eq!(ids(materialized.sub_results[0].documents()), vec![POST_D]);
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
}

#[test]
fn should_reject_two_limited_lookups_on_one_index_path() {
    let (drive, feed, dashpay) = setup();
    let pv = platform_version();
    let mut query = feed_query(&feed, &dashpay, None);
    // A second limited repost lookup on `byPost`, bound to the quoted
    // posts: budgets never blend, so the two could never be merged.
    query.sub_queries.push(bound(
        &feed,
        "repost",
        SubQueryKind::Documents,
        BindingSource::SubQuery(QUOTED_POSTS),
        "$id",
        "postId",
        Some(20),
    ));
    let refused = query
        .validate_composite(pv)
        .expect_err("two limited lookups on one index path are refused");
    assert!(refused.to_string().contains("carries a limit"), "{refused}");
    drop(drive);
}

/// A feed page selected from the `[hashtag, $createdAt]` timeline index
/// with an explicit range and a descending order, plus a like count
/// bound to it, is ONE merged proof (issue #4728: on dev.9 the merged
/// proof of this shape failed to verify with "more data than limit"
/// whenever the timeline held more keys than the page's limit).
#[test]
fn should_prove_an_ordered_timeline_page_with_a_bound_count() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let like_counts = || {
        bound(
            &feed,
            "like",
            SubQueryKind::Count,
            BindingSource::Page,
            "$id",
            "postId",
            None,
        )
    };
    let round_trip = |query: &DriveDocumentQuery, expected: Vec<[u8; 32]>, what: &str| {
        let materialized = drive
            .query_composite_documents(query, None, None, pv)
            .unwrap_or_else(|e| panic!("{what} materializes: {e}"))
            .result;
        assert_eq!(ids(&materialized.page_documents), expected, "{what}");
        let (proof, _) = drive
            .query_composite_documents_with_proof(query, pv)
            .unwrap_or_else(|e| panic!("{what} proves: {e}"));
        let (_, verified) = query
            .verify_composite_documents_proof(&proof, pv)
            .unwrap_or_else(|e| panic!("{what} verifies: {e}"));
        assert_eq!(verified.page_documents, materialized.page_documents);
        assert_eq!(verified.sub_results, materialized.sub_results);
        materialized
    };

    // A limit the page does not fill: the whole timeline comes back.
    let full = timeline_page(&feed, "dash", 20).with_sub_queries(vec![like_counts()]);
    let result = round_trip(
        &full,
        vec![POST_C, POST_B, POST_A],
        "the unfilled timeline page",
    );
    assert_eq!(
        counts(&result.sub_results[0]),
        BTreeMap::from([(POST_A, 2), (POST_B, 1)])
    );

    // A limit the page fills: the newest two, and only their counts.
    let cut = timeline_page(&feed, "dash", 2).with_sub_queries(vec![like_counts()]);
    let result = round_trip(&cut, vec![POST_C, POST_B], "the filled timeline page");
    assert_eq!(
        counts(&result.sub_results[0]),
        BTreeMap::from([(POST_B, 1)])
    );
}

/// A timeline page whose only bound sub-query derives nothing is a proof
/// of the page alone; it is built and read in the same lifted-limit form
/// as a merged one, so the page's proof shape does not depend on what
/// its sub-queries derived.
#[test]
fn should_prove_a_timeline_page_alone_in_the_merged_limit_form() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    // Two more `btc` posts quoting nothing: the timeline holds three
    // keys, the page takes the newest two, and the quoted-post join
    // derives no value.
    const POST_E: [u8; 32] = [0xF6; 32];
    const POST_F: [u8; 32] = [0xF7; 32];
    insert_post(&drive, &feed, POST_E, OWNER_1, "btc", None, 5);
    insert_post(&drive, &feed, POST_F, OWNER_2, "btc", None, 6);
    let query = timeline_page(&feed, "btc", 2).with_sub_queries(vec![bound(
        &feed,
        "post",
        SubQueryKind::Documents,
        BindingSource::Page,
        "quotedPostId",
        "$id",
        None,
    )]);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    assert_eq!(ids(&materialized.page_documents), vec![POST_F, POST_E]);
    assert!(materialized.sub_results[0].documents().is_empty());
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
}

/// A limited lookup that feeds a later binding is itself bootstrapped
/// out of the merged proof. Its index level holds one key per bound
/// value, more than its limit, so it too must be read under the cap the
/// merge lifted its limit into.
#[test]
fn should_bootstrap_a_limited_lookup_that_feeds_a_later_binding() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let query = timeline_page(&feed, "dash", 20).with_sub_queries(vec![
        // One repost across the page's three posts (A and B have some).
        bound(
            &feed,
            "repost",
            SubQueryKind::Documents,
            BindingSource::Page,
            "$id",
            "postId",
            Some(1),
        ),
        // The likes of whichever post that repost points at.
        bound(
            &feed,
            "like",
            SubQueryKind::Count,
            BindingSource::SubQuery(0),
            "postId",
            "postId",
            None,
        ),
    ]);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    assert_eq!(
        ids(&materialized.page_documents),
        vec![POST_C, POST_B, POST_A]
    );
    let reposted = post_ids_of(&materialized.sub_results[0], "postId");
    assert_eq!(reposted.len(), 1, "the lookup's limit holds");
    let expected_likes = if reposted[0] == POST_A { 2 } else { 1 };
    assert_eq!(
        counts(&materialized.sub_results[1]),
        BTreeMap::from([(reposted[0], expected_likes)])
    );
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
}

/// An empty index branch on the page's walk. The fixture preallocates
/// `like.byHashtagPost` buckets when a post is inserted, so post C,
/// which nobody liked, holds an empty bucket the newest-first walk
/// visits before B's and A's. Grovedb charges that bucket against a
/// global limit but not against the per-instance cap the proof carries,
/// so a page materialized through the plain lowering would stop one row
/// short of the proven page, and the counts derived from it would leave
/// the proof missing a branch. Materialization runs the proof's own
/// query, so both sides agree.
#[test]
fn should_materialize_the_page_under_the_proofs_budget_past_an_empty_index_branch() {
    let (drive, feed, dashpay) = setup();
    seed_feed(&drive, &feed, &dashpay);
    let pv = platform_version();
    let mut page = DriveDocumentQuery {
        contract: &feed,
        document_type: feed.document_type_for_name("like").expect("like"),
        internal_clauses: InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "hashtag".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text("dash".to_string()),
            }],
            pv,
        )
        .expect("clauses extract"),
        offset: None,
        limit: Some(2),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    };
    page.order_by.insert(
        "postId".to_string(),
        OrderClause {
            field: "postId".to_string(),
            ascending: false,
        },
    );
    let query = page.with_sub_queries(vec![bound(
        &feed,
        "repost",
        SubQueryKind::Count,
        BindingSource::Page,
        "postId",
        "postId",
        None,
    )]);
    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("materializes")
        .result;
    // Past C's empty bucket: B's one like, then the first of A's two.
    let liked: Vec<[u8; 32]> = materialized
        .page_documents
        .iter()
        .map(|d| {
            d.properties()
                .get("postId")
                .expect("postId present")
                .to_identifier()
                .expect("identifier")
                .to_buffer()
        })
        .collect();
    assert_eq!(liked, vec![POST_B, POST_A]);
    assert_eq!(
        counts(&materialized.sub_results[0]),
        BTreeMap::from([(POST_A, 1), (POST_B, 2)])
    );
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("proves");
    let (_, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("verifies");
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
}

/// Five quoted posts in key order (tagged "btc", so they stay off the
/// "dash" page) and the five page posts quoting them.
const QUOTED: [[u8; 32]; 5] = [[0x10; 32], [0x20; 32], [0x30; 32], [0x40; 32], [0x50; 32]];
const QUOTING: [[u8; 32]; 5] = [[0x91; 32], [0x92; 32], [0x93; 32], [0x94; 32], [0x95; 32]];

/// Inserts every quoted post except `missing`, and every quoting post.
fn setup_quoting_page(missing: &[[u8; 32]]) -> (crate::drive::Drive, DataContract) {
    let (drive, feed, _dashpay) = setup();
    for (i, quoted) in QUOTED.iter().enumerate() {
        if !missing.contains(quoted) {
            insert_post(&drive, &feed, *quoted, OWNER_2, "btc", None, 1 + i as u64);
        }
        insert_post(
            &drive,
            &feed,
            QUOTING[i],
            OWNER_1,
            "dash",
            Some(*quoted),
            10 + i as u64,
        );
    }
    (drive, feed)
}

fn quoted_posts_join(feed: &DataContract) -> DriveDocumentQuery<'_> {
    page_by_hashtag(feed, "dash", Some(10)).with_sub_queries(vec![bound(
        feed,
        "post",
        SubQueryKind::Documents,
        BindingSource::Page,
        "quotedPostId",
        "$id",
        None,
    )])
}

/// The by-id join's counterpart of the chained soundness pair, half
/// one: with a quoted post NOT in state, the honest merged proof still
/// satisfies grovedb's verification of the full derived query, so the
/// absence is proven and only the assembly refuses the result today.
#[test]
fn should_prove_the_absence_of_a_missing_joined_document() {
    let pv = platform_version();
    let mut cases: Vec<Vec<[u8; 32]>> = QUOTED.iter().map(|post| vec![*post]).collect();
    cases.push(vec![QUOTED[1], QUOTED[2]]);
    cases.push(QUOTED.to_vec());

    for missing in cases {
        let (drive, feed) = setup_quoting_page(&missing);
        let query = quoted_posts_join(&feed);
        let (proof, page_documents) = drive
            .query_composite_documents_with_proof(&query, pv)
            .expect("the proof generates whether or not the quoted posts exist");
        let derived = query
            .derive_all(&page_documents, |_| None)
            .expect("derived values");
        assert_eq!(derived[0].len(), QUOTED.len());

        let (page, sub_path_queries, removal_path_queries) = query
            .proof_path_queries(&derived, pv)
            .expect("path queries");
        let merged = DriveDocumentQuery::merged_path_query(
            &page,
            &sub_path_queries,
            &removal_path_queries,
            pv,
        )
        .expect("merged query");
        let (_root, trios) =
            grovedb::GroveDb::verify_query(&proof, &merged, &pv.drive.grove_version)
                .expect("grovedb verifies the merged query with the missing ids in it");
        let proved_quoted: Vec<([u8; 32], bool)> = trios
            .into_iter()
            .filter_map(|(_, key, element)| {
                let id: [u8; 32] = key.as_slice().try_into().ok()?;
                QUOTED.contains(&id).then_some((id, element.is_some()))
            })
            .collect();
        let present: Vec<[u8; 32]> = proved_quoted
            .iter()
            .filter(|(_, is_present)| *is_present)
            .map(|(id, _)| *id)
            .collect();
        let expected: Vec<[u8; 32]> = QUOTED
            .iter()
            .filter(|post| !missing.contains(post))
            .copied()
            .collect();
        assert_eq!(present, expected, "missing {missing:?}");

        let refused = query.verify_composite_documents_proof(&proof, pv);
        assert!(
            matches!(refused, Err(Error::Proof(_))),
            "the assembly is what refuses a dangling join today, got {refused:?}"
        );
    }
}

/// Half two: withholding an EXISTING quoted post's id from the join
/// component leaves the proof without coverage for a key the verifier's
/// re-derived query demands; grovedb refuses it before any assembly
/// rule.
#[test]
fn should_reject_a_proof_withholding_an_existing_joined_document() {
    let pv = platform_version();
    let (drive, feed) = setup_quoting_page(&[]);
    let query = quoted_posts_join(&feed);
    let (_honest_proof, page_documents) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("the honest proof generates");
    let honest = query
        .derive_all(&page_documents, |_| None)
        .expect("derived values");

    let mut cases: Vec<Vec<[u8; 32]>> = QUOTED.iter().map(|post| vec![*post]).collect();
    cases.push(vec![QUOTED[1], QUOTED[2]]);
    cases.push(vec![QUOTED[0], QUOTED[4]]);

    for withheld in cases {
        let mut served = honest.clone();
        served[0].retain(|id| !withheld.contains(&id.to_buffer()));
        let (page, sub_path_queries, removal_path_queries) =
            query.proof_path_queries(&served, pv).expect("path queries");
        let merged = DriveDocumentQuery::merged_path_query(
            &page,
            &sub_path_queries,
            &removal_path_queries,
            pv,
        )
        .expect("merged query");
        let dishonest_proof = drive
            .grove
            .prove_query(&merged, None, &pv.drive.grove_version)
            .unwrap()
            .expect("the dishonest proof generates");

        let refused = query.verify_composite_documents_proof(&dishonest_proof, pv);
        assert!(
            matches!(refused, Err(Error::GroveDB(_))),
            "withholding {:?} must be refused by grovedb, got {refused:?}",
            withheld.iter().map(|id| id[0]).collect::<Vec<_>>()
        );
    }
}

fn delete_post(drive: &crate::drive::Drive, contract: &DataContract, id: [u8; 32]) {
    drive
        .delete_document_for_contract(
            Identifier::from(id),
            contract,
            "post",
            BlockInfo::default(),
            true,
            None,
            platform_version(),
        )
        .expect("expected to delete the post");
}

/// A by-id join off a `deletableDocument` property leaves a deleted
/// quoted post out instead of failing the composition, and a later
/// binding derives from the quoted posts that are still there. The same
/// state under a `permanentDocument` join is refused
/// (`should_refuse_a_dangling_reference`).
#[test]
fn should_leave_out_a_deleted_document_of_a_deletable_document_join() {
    let (drive, feed, dashpay) = setup_with_feed(DELETABLE_POSTS_FEED_CONTRACT);
    seed_feed(&drive, &feed, &dashpay);
    // A fourth `dash` post quoting A, so the join derives [D, A].
    insert_post(&drive, &feed, [0xF6; 32], OWNER_2, "dash", Some(POST_A), 5);
    delete_post(&drive, &feed, POST_D);
    let pv = platform_version();
    let query = feed_query(&feed, &dashpay, None);

    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("a deleted quoted post does not fail a deletableDocument join")
        .result;
    let (proof, _page) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("composite proves");
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("the proof verifies with the deleted quoted post proven absent");

    assert_eq!(
        ids(&materialized.page_documents),
        vec![POST_A, POST_B, POST_C, [0xF6; 32]]
    );
    assert_eq!(
        ids(materialized.sub_results[QUOTED_POSTS].documents()),
        vec![POST_A],
        "D was deleted, A is still there"
    );
    assert_eq!(
        owner_ids(materialized.sub_results[QUOTED_AUTHOR_PROFILES].documents()),
        vec![OWNER_1],
        "derived from the quoted posts that are still in state"
    );
    let mut expected_missing = vec![Vec::new(); query.sub_queries.len()];
    expected_missing[QUOTED_POSTS] = vec![Identifier::from(POST_D)];
    assert_eq!(
        materialized.sub_result_missing_ids, expected_missing,
        "only the by-id join reports, and it reports the deleted post"
    );
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
    assert_eq!(
        verified.sub_result_missing_ids,
        materialized.sub_result_missing_ids
    );
}

/// What makes leaving a deleted document out safe, on the composite
/// surface: a prover still cannot pass an EXISTING quoted post off as
/// deleted. No assembly rule stands behind this one, only grovedb.
#[test]
fn should_reject_a_proof_withholding_an_existing_document_of_a_deletable_document_join() {
    let pv = platform_version();
    let (drive, feed, _dashpay) = setup_with_feed(DELETABLE_POSTS_FEED_CONTRACT);
    for (i, quoted) in QUOTED.iter().enumerate() {
        insert_post(&drive, &feed, *quoted, OWNER_2, "btc", None, 1 + i as u64);
        insert_post(
            &drive,
            &feed,
            QUOTING[i],
            OWNER_1,
            "dash",
            Some(*quoted),
            10 + i as u64,
        );
    }
    // One quoted post really is deleted, so honest holes and withheld
    // posts mix.
    delete_post(&drive, &feed, QUOTED[3]);
    let query = quoted_posts_join(&feed);
    let (honest_proof, page_documents) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("the honest proof generates");
    let honest = query
        .derive_all(&page_documents, |_| None)
        .expect("derived values");
    assert_eq!(honest[0].len(), QUOTED.len());

    let existing: Vec<[u8; 32]> = QUOTED
        .iter()
        .filter(|post| **post != QUOTED[3])
        .copied()
        .collect();
    let mut cases: Vec<Vec<[u8; 32]>> = existing.iter().map(|post| vec![*post]).collect();
    cases.push(vec![QUOTED[2], QUOTED[4]]);

    for withheld in cases {
        let mut served = honest.clone();
        served[0].retain(|id| !withheld.contains(&id.to_buffer()));
        let (page, sub_path_queries, removal_path_queries) =
            query.proof_path_queries(&served, pv).expect("path queries");
        let merged = DriveDocumentQuery::merged_path_query(
            &page,
            &sub_path_queries,
            &removal_path_queries,
            pv,
        )
        .expect("merged query");
        let dishonest_proof = drive
            .grove
            .prove_query(&merged, None, &pv.drive.grove_version)
            .unwrap()
            .expect("the dishonest proof generates");

        let refused = query.verify_composite_documents_proof(&dishonest_proof, pv);
        assert!(
            matches!(refused, Err(Error::GroveDB(_))),
            "withholding {:?} must be refused by grovedb, got {refused:?}",
            withheld.iter().map(|id| id[0]).collect::<Vec<_>>()
        );
    }

    // The honest proof of the same state verifies, one quoted post short.
    let (_root, verified) = query
        .verify_composite_documents_proof(&honest_proof, pv)
        .expect("the honest proof verifies");
    assert_eq!(ids(verified.sub_results[0].documents()), existing);
    assert_eq!(
        verified.sub_result_missing_ids,
        vec![vec![Identifier::from(QUOTED[3])]]
    );
}

/// The feed contract with `post` removed by its moderators only, on the record, and every
/// reference to it a `refersTo: moderatedDocument` one, applied beside dashpay.
fn setup_with_moderated_posts() -> (crate::drive::Drive, DataContract) {
    let drive = setup_drive_with_initial_state_structure(None);
    let pv = platform_version();
    let feed = with_moderated_posts(
        json_document_to_contract(FEED_CONTRACT, false, pv).expect("expected the feed contract"),
    );
    drive
        .apply_contract(
            &feed,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            pv,
        )
        .expect("expected to apply the moderated feed contract");
    for (i, quoted) in QUOTED.iter().enumerate() {
        insert_post(&drive, &feed, *quoted, OWNER_2, "btc", None, 1 + i as u64);
        insert_post(
            &drive,
            &feed,
            QUOTING[i],
            OWNER_1,
            "dash",
            Some(*quoted),
            10 + i as u64,
        );
    }
    (drive, feed)
}

/// A by-id join off a `moderatedDocument` property reports a quoted post a moderator removed
/// by its removal record, proven beside the join, and leaves nothing missing; the server and
/// the verifier agree. A quoted post gone without a record is refused by both.
#[test]
fn should_report_a_removed_document_of_a_moderated_document_join_by_its_record() {
    let pv = platform_version();
    let (drive, feed) = setup_with_moderated_posts();
    remove_post(&drive, &feed, QUOTED[1], Some(removal_of(QUOTED[1])));
    remove_post(&drive, &feed, QUOTED[3], Some(removal_of(QUOTED[3])));
    let query = quoted_posts_join(&feed);

    let materialized = drive
        .query_composite_documents(&query, None, None, pv)
        .expect("a removed quoted post does not fail a moderatedDocument join")
        .result;
    let (proof, _page) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("composite proves");
    let (_root, verified) = query
        .verify_composite_documents_proof(&proof, pv)
        .expect("the proof verifies with the removed posts' records proven");

    // The page lists the quoting posts newest first, so the join derives the quoted posts in
    // that order, and reports the removed ones in it
    let derived = query
        .derive_all(&materialized.page_documents, |_| None)
        .expect("derived values");
    let kept: Vec<[u8; 32]> = derived[0]
        .iter()
        .map(|id| id.to_buffer())
        .filter(|id| *id != QUOTED[1] && *id != QUOTED[3])
        .collect();
    let removed: Vec<ContractDocumentRemovalEntry> = derived[0]
        .iter()
        .map(|id| id.to_buffer())
        .filter(|id| *id == QUOTED[1] || *id == QUOTED[3])
        .map(|id| ContractDocumentRemovalEntry {
            document_id: Identifier::from(id),
            removal: removal_of(id),
        })
        .collect();
    assert_eq!(ids(materialized.sub_results[0].documents()), kept);
    assert_eq!(
        materialized.sub_result_missing_ids,
        vec![Vec::<Identifier>::new()]
    );
    assert_eq!(materialized.sub_result_removals, vec![removed]);
    assert_eq!(verified.page_documents, materialized.page_documents);
    assert_eq!(verified.sub_results, materialized.sub_results);
    assert_eq!(
        verified.sub_result_missing_ids,
        materialized.sub_result_missing_ids
    );
    assert_eq!(
        verified.sub_result_removals,
        materialized.sub_result_removals
    );

    // Gone without a record: refused on both sides
    remove_post(&drive, &feed, QUOTED[4], None);
    let refused = drive.query_composite_documents(&query, None, None, pv);
    assert!(
        matches!(refused, Err(Error::Proof(_))),
        "the server refuses the unrecorded removal, got {refused:?}"
    );
    let (proof, _page) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("the proof generates: only its assembly refuses");
    let refused = query.verify_composite_documents_proof(&proof, pv);
    assert!(
        matches!(refused, Err(Error::Proof(_))),
        "the verifier refuses the unrecorded removal, got {refused:?}"
    );
}

/// Withholding the records component, or one record from it, leaves the proof without
/// coverage for a key the verifier's re-derived query demands: grovedb refuses it, so a prover
/// can not pass a removed post off as silently missing.
#[test]
fn should_reject_a_proof_withholding_a_removal_record_of_a_moderated_document_join() {
    let pv = platform_version();
    let (drive, feed) = setup_with_moderated_posts();
    remove_post(&drive, &feed, QUOTED[2], Some(removal_of(QUOTED[2])));
    let query = quoted_posts_join(&feed);
    let (_honest_proof, page_documents) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("the honest proof generates");
    let derived = query
        .derive_all(&page_documents, |_| None)
        .expect("derived values");
    let (page, sub_path_queries, removal_path_queries) = query
        .proof_path_queries(&derived, pv)
        .expect("path queries");
    assert_eq!(
        removal_path_queries.len(),
        1,
        "one records component per type"
    );

    let without_one = vec![removals_path_query(
        feed.id(),
        "post",
        &derived[0]
            .iter()
            .filter(|id| id.to_buffer() != QUOTED[2])
            .copied()
            .collect::<Vec<_>>(),
        removal_path_queries[0].query.query.left_to_right,
    )];
    for (case, removals) in [
        ("one record withheld", without_one),
        ("every record withheld", Vec::new()),
    ] {
        let merged = DriveDocumentQuery::merged_path_query(&page, &sub_path_queries, &removals, pv)
            .expect("merged query");
        let dishonest_proof = drive
            .grove
            .prove_query(&merged, None, &pv.drive.grove_version)
            .unwrap()
            .expect("the dishonest proof generates");
        let refused = query.verify_composite_documents_proof(&dishonest_proof, pv);
        assert!(
            matches!(refused, Err(Error::GroveDB(_))),
            "{case}: must be refused by grovedb, got {refused:?}"
        );
    }
}

/// Composite proof verification enforces per-document encoded-size-proportional decode budgets
/// (rejecting zero-width expansion bombs immediately while allowing legitimate large pages) and
/// bounds retained clones produced when multiple overlapping joins reference the same documents.
#[test]
fn should_enforce_proportional_decode_and_clone_budgets_on_composite_joins() {
    let pv14 = PlatformVersion::get(14).expect("PV14 exists");
    let pv = platform_version();
    let drive = setup_drive_with_initial_state_structure(None);

    // Each PV14 zero-width `payload` document decodes 60 × 1024 = 61,440 array elements from a
    // few hundred encoded bytes, exceeding its encoded-size-proportional decode budget.
    let field_count = 60usize;
    let mut payload_props = Vec::with_capacity(field_count);
    let mut payload_doc_props = BTreeMap::new();
    for i in 0..field_count {
        let name = format!("f{i:02}");
        payload_props.push((
            Value::Text(name.clone()),
            platform_value!({
                "type": "array",
                "maxItems": 1024,
                "items": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 0,
                    "maxItems": 0,
                },
                "position": i as u32,
            }),
        ));
        payload_doc_props.insert(name, Value::Array(vec![Value::Bytes(vec![]); 1024]));
    }
    let contract = DataContract::from_value(
        platform_value!({
            "$formatVersion": "1",
            "id": Identifier::new([0x61; 32]),
            "version": 1u32,
            "ownerId": Identifier::new([0x62; 32]),
            "config": {
                "$formatVersion": "1",
                "canBeDeleted": false,
                "readonly": false,
                "keepsHistory": false,
                "documentsKeepHistoryContractDefault": false,
                "documentsMutableContractDefault": false,
                "documentsCanBeDeletedContractDefault": false,
                "requiresIdentityEncryptionBoundedKey": Value::Null,
                "requiresIdentityDecryptionBoundedKey": Value::Null,
                "sizedIntegerTypes": true,
            },
            "documentSchemas": {
                "payload": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": Value::Map(payload_props),
                    "additionalProperties": false,
                },
                "card": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "indices": [
                        {
                            "name": "byBucket",
                            "properties": [
                                { "bucket": "asc" },
                                { "seq": "asc" }
                            ]
                        }
                    ],
                    "properties": {
                        "bucket": { "type": "string", "minLength": 1, "maxLength": 16, "position": 0 },
                        "seq": { "type": "integer", "minimum": 0, "maximum": 1000, "position": 1 },
                        "left": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 2
                        },
                        "right": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 3
                        }
                    },
                    "required": ["bucket", "seq", "left", "right"],
                    "additionalProperties": false,
                }
            }
        }),
        true,
        pv14,
    )
    .expect("PV14 composite overlap contract validates");

    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            pv,
        )
        .expect("apply contract");

    let owner = Identifier::new([0x63; 32]);
    for i in 1u8..=3 {
        let payload_id = Identifier::new([0x70 + i; 32]);
        let payload = Document::V0(DocumentV0 {
            id: payload_id,
            owner_id: owner,
            properties: payload_doc_props.clone(),
            ..Default::default()
        });
        insert(&drive, &contract, "payload", &payload);

        let card = Document::V0(DocumentV0 {
            id: Identifier::new([0x80 + i; 32]),
            owner_id: owner,
            properties: BTreeMap::from([
                ("bucket".to_string(), Value::Text("all".to_string())),
                ("seq".to_string(), Value::U16(i as u16)),
                (
                    "left".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
                (
                    "right".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
            ]),
            ..Default::default()
        });
        insert(&drive, &contract, "card", &card);
    }

    let card_type = contract.document_type_for_name("card").expect("card type");
    let payload_type = contract
        .document_type_for_name("payload")
        .expect("payload type");
    let make_join = |source_field: &str| DriveSubQuery {
        contract: &contract,
        document_type: payload_type,
        kind: SubQueryKind::Documents,
        where_clauses: Vec::new(),
        order_by: Default::default(),
        limit: None,
        binding: Some(SubQueryBinding {
            source: BindingSource::Page,
            source_property: source_field.to_string(),
            field: "$id".to_string(),
        }),
    };
    let make_query = |sub_queries| DriveDocumentQuery {
        contract: &contract,
        document_type: card_type,
        internal_clauses: InternalClauses {
            equal_clauses: BTreeMap::from([(
                "bucket".to_string(),
                WhereClause {
                    field: "bucket".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Text("all".to_string()),
                },
            )]),
            ..Default::default()
        },
        offset: None,
        limit: Some(3),
        order_by: [(
            "seq".to_string(),
            OrderClause {
                field: "seq".to_string(),
                ascending: true,
            },
        )]
        .into_iter()
        .collect(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: Vec::new(),
        sub_queries,
    };

    let expected_root = drive
        .grove
        .root_hash(None, &pv.drive.grove_version)
        .value
        .expect("root hash");

    // Under encoded-size-proportional budgeting, even a single join referencing PV14 zero-width
    // bomb payloads fails immediately at decode time with the reconstructed root hash so callers
    // can authenticate it as an honest refusal.
    let single_join_query = make_query(vec![make_join("left")]);
    let (single_proof, _) = drive
        .query_composite_documents_with_proof(&single_join_query, pv)
        .expect("single-join proof generates");
    let single_error = single_join_query
        .verify_composite_documents_proof(&single_proof, pv)
        .expect_err("zero-width bomb payload must exceed proportional decode budget");
    assert!(
        matches!(
            single_error,
            Error::Proof(ProofError::DecodedValueBudgetExceeded { root_hash, .. })
                if root_hash == expected_root
        ),
        "expected ProofError::DecodedValueBudgetExceeded with matching root, got: {single_error:?}"
    );

    // Two overlapping joins referencing those same zero-width bomb payloads also fail with
    // the reconstructed root hash.
    let overlapping_query = make_query(vec![make_join("left"), make_join("right")]);
    let (overlapping_proof, _) = drive
        .query_composite_documents_with_proof(&overlapping_query, pv)
        .expect("overlapping-join proof generates");
    let error = overlapping_query
        .verify_composite_documents_proof(&overlapping_proof, pv)
        .expect_err("overlapping join over zero-width bomb payloads must fail");
    assert!(
        matches!(
            error,
            Error::Proof(ProofError::DecodedValueBudgetExceeded { root_hash, .. })
                if root_hash == expected_root
        ),
        "expected ProofError::DecodedValueBudgetExceeded with matching root, got: {error:?}"
    );

    // Meanwhile, overlapping joins over legitimate non-zero-width u8 typed-array documents
    // totaling > 262,144 retained values across page/sub-queries succeed cleanly.
    let honest_contract = DataContract::from_value(
        platform_value!({
            "$formatVersion": "1",
            "id": Identifier::new([0x64; 32]),
            "version": 1u32,
            "ownerId": Identifier::new([0x65; 32]),
            "config": {
                "$formatVersion": "1",
                "canBeDeleted": false,
                "readonly": false,
                "keepsHistory": false,
                "documentsKeepHistoryContractDefault": false,
                "documentsMutableContractDefault": false,
                "documentsCanBeDeletedContractDefault": false,
                "requiresIdentityEncryptionBoundedKey": Value::Null,
                "requiresIdentityDecryptionBoundedKey": Value::Null,
                "sizedIntegerTypes": true,
            },
            "documentSchemas": {
                "payload": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "properties": {
                        "a": { "type": "array", "maxItems": 1024, "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "position": 0u32 },
                        "b": { "type": "array", "maxItems": 1024, "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "position": 1u32 },
                        "c": { "type": "array", "maxItems": 1024, "items": { "type": "integer", "minimum": 0, "maximum": 255 }, "position": 2u32 },
                    },
                    "required": ["a", "b", "c"],
                    "additionalProperties": false,
                },
                "card": {
                    "type": "object",
                    "documentsMutable": false,
                    "canBeDeleted": false,
                    "indices": [
                        {
                            "name": "byBucket",
                            "properties": [
                                { "bucket": "asc" },
                                { "seq": "asc" }
                            ]
                        }
                    ],
                    "properties": {
                        "bucket": { "type": "string", "minLength": 1, "maxLength": 16, "position": 0u32 },
                        "seq": { "type": "integer", "minimum": 0, "maximum": 1000, "position": 1u32 },
                        "left": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 2u32
                        },
                        "right": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 3u32
                        },
                        "third": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 4u32
                        },
                        "fourth": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 5u32
                        },
                        "fifth": {
                            "type": "array",
                            "byteArray": true,
                            "minItems": 32,
                            "maxItems": 32,
                            "contentMediaType": "application/x.dash.dpp.identifier",
                            "refersTo": {
                                "type": "permanentDocument",
                                "documentType": "payload"
                            },
                            "position": 6u32
                        }
                    },
                    "required": ["bucket", "seq", "left", "right", "third", "fourth", "fifth"],
                    "additionalProperties": false,
                }
            }
        }),
        true,
        pv,
    )
    .expect("honest composite contract validates");
    drive
        .apply_contract(
            &honest_contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            pv,
        )
        .expect("apply honest contract");
    let honest_props = BTreeMap::from([
        ("a".to_string(), Value::Array(vec![Value::U8(1); 1024])),
        ("b".to_string(), Value::Array(vec![Value::U8(2); 1024])),
        ("c".to_string(), Value::Array(vec![Value::U8(3); 1024])),
    ]);
    // 50 payloads × 2 overlapping joins = 100 retained payload documents × 3,075 values = 307,500
    // retained decoded values (> old 262,144 fixed cap), with 153,750 extra cloned values
    // (<= MAX_COMPOSITE_CLONED_DECODED_VALUES = 524,288).
    // 50 payloads × 5 overlapping joins produces 4 × 153,750 = 615,000 extra cloned values
    // (> 524,288), which must be refused before cloning with the reconstructed root hash.
    for i in 1u8..=50 {
        let payload_id = Identifier::new([0xa0u8.wrapping_add(i); 32]);
        let payload = Document::V0(DocumentV0 {
            id: payload_id,
            owner_id: owner,
            properties: honest_props.clone(),
            ..Default::default()
        });
        insert(&drive, &honest_contract, "payload", &payload);

        let card = Document::V0(DocumentV0 {
            id: Identifier::new([0xd0u8.wrapping_add(i); 32]),
            owner_id: owner,
            properties: BTreeMap::from([
                ("bucket".to_string(), Value::Text("all".to_string())),
                ("seq".to_string(), Value::U16(i as u16)),
                (
                    "left".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
                (
                    "right".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
                (
                    "third".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
                (
                    "fourth".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
                (
                    "fifth".to_string(),
                    Value::Identifier(payload_id.to_buffer()),
                ),
            ]),
            ..Default::default()
        });
        insert(&drive, &honest_contract, "card", &card);
    }
    let honest_card_type = honest_contract
        .document_type_for_name("card")
        .expect("honest card type");
    let honest_payload_type = honest_contract
        .document_type_for_name("payload")
        .expect("honest payload type");
    let make_honest_join = |source_field: &str| DriveSubQuery {
        contract: &honest_contract,
        document_type: honest_payload_type,
        kind: SubQueryKind::Documents,
        where_clauses: Vec::new(),
        order_by: Default::default(),
        limit: None,
        binding: Some(SubQueryBinding {
            source: BindingSource::Page,
            source_property: source_field.to_string(),
            field: "$id".to_string(),
        }),
    };
    let make_honest_query = |sub_queries| DriveDocumentQuery {
        contract: &honest_contract,
        document_type: honest_card_type,
        internal_clauses: InternalClauses {
            equal_clauses: BTreeMap::from([(
                "bucket".to_string(),
                WhereClause {
                    field: "bucket".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Text("all".to_string()),
                },
            )]),
            ..Default::default()
        },
        offset: None,
        limit: Some(50),
        order_by: [(
            "seq".to_string(),
            OrderClause {
                field: "seq".to_string(),
                ascending: true,
            },
        )]
        .into_iter()
        .collect(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: Vec::new(),
        sub_queries,
    };

    let honest_overlapping_query =
        make_honest_query(vec![make_honest_join("left"), make_honest_join("right")]);
    let (honest_proof, _) = drive
        .query_composite_documents_with_proof(&honest_overlapping_query, pv)
        .expect("honest overlapping-join proof generates");
    let (_, verified_honest) = honest_overlapping_query
        .verify_composite_documents_proof(&honest_proof, pv)
        .expect("honest overlapping joins exceeding 262k retained values must verify cleanly");
    assert_eq!(verified_honest.page_documents.len(), 50);
    assert_eq!(verified_honest.sub_results[0].documents().len(), 50);
    assert_eq!(verified_honest.sub_results[1].documents().len(), 50);

    let honest_root = drive
        .grove
        .root_hash(None, &pv.drive.grove_version)
        .value
        .expect("honest root hash");
    let excessive_overlap_query = make_honest_query(vec![
        make_honest_join("left"),
        make_honest_join("right"),
        make_honest_join("third"),
        make_honest_join("fourth"),
        make_honest_join("fifth"),
    ]);
    let (excessive_proof, _) = drive
        .query_composite_documents_with_proof(&excessive_overlap_query, pv)
        .expect("5-way overlapping-join proof generates");
    let excessive_error = excessive_overlap_query
        .verify_composite_documents_proof(&excessive_proof, pv)
        .expect_err("5-way overlapping joins must exceed retained-clone budget");
    assert!(
        matches!(
            excessive_error,
            Error::Proof(ProofError::DecodedValueBudgetExceeded { root_hash, .. })
                if root_hash == honest_root
        ),
        "expected ProofError::DecodedValueBudgetExceeded with matching root, got: {excessive_error:?}"
    );
}

/// Two contracts with the search entries a page of cards refers to, one card for each, and the
/// first contract updated to list neither its keyword nor its description. Returns the drive,
/// the contract of the cards, the search contract and the two entries the cards refer to.
fn setup_cards_of_search_entries(
    entry_type: &str,
    kind: &str,
    pv: &'static PlatformVersion,
) -> (
    crate::drive::Drive,
    DataContract,
    DataContract,
    Vec<Identifier>,
) {
    let drive = setup_drive_with_initial_state_structure(Some(pv));
    let search = load_system_data_contract(SystemDataContract::KeywordSearch, pv)
        .expect("load the keyword search contract");
    let apply = |contract: &DataContract| {
        drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                None,
                pv,
            )
            .expect("expected to apply the contract");
    };
    apply(&search);
    let contract_of = |owner: [u8; 32], schemas: Value| {
        DataContractFactory::new(pv.protocol_version)
            .expect("the contract factory")
            .create_with_value_config(Identifier::from(owner), 1, schemas, None, None)
            .expect("the contract is built")
            .data_contract_owned()
    };
    let note = platform_value!({
        "note": {
            "type": "object",
            "properties": { "text": { "type": "string", "position": 0, "maxLength": 20 } },
            "additionalProperties": false
        }
    });
    let mut listed: Vec<DataContract> = [(OWNER_1, "alpha"), (OWNER_2, "bravo")]
        .into_iter()
        .map(|(owner, keyword)| {
            let mut contract = contract_of(owner, note.clone());
            contract.set_keywords(vec![keyword.to_string(), format!("{keyword}2")]);
            contract.set_description(Some(format!("about {keyword}")));
            apply(&contract);
            contract
        })
        .collect();
    let cards = contract_of(
        OWNER_3,
        platform_value!({
            "card": {
                "type": "object",
                "indices": [
                    { "name": "byTopic", "properties": [{ "topic": "asc" }] }
                ],
                "properties": {
                    "topic": { "type": "string", "position": 0, "maxLength": 20 },
                    "entryId": {
                        "type": "array",
                        "byteArray": true,
                        "minItems": 32,
                        "maxItems": 32,
                        "contentMediaType": "application/x.dash.dpp.identifier",
                        "position": 1,
                        "refersTo": {
                            "type": kind,
                            "contractId": search.id().to_string(Encoding::Base58),
                            "documentType": entry_type
                        }
                    }
                },
                "required": ["topic", "entryId"],
                "additionalProperties": false
            }
        }),
    );
    apply(&cards);

    let entries = |contract: &DataContract| {
        let mut query = DriveDocumentQuery::all_items_query(
            &search,
            search.document_type_for_name(entry_type).expect("doctype"),
            None,
        );
        query.internal_clauses.equal_clauses.insert(
            "contractId".to_string(),
            WhereClause {
                field: "contractId".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(contract.id().to_buffer()),
            },
        );
        drive
            .query_documents(query, None, false, None, Some(pv.protocol_version))
            .expect("the entries are read")
            .documents_owned()
    };
    let referred: Vec<Identifier> = listed
        .iter()
        .map(|contract| entries(contract).first().expect("an entry").id())
        .collect();
    for (seed, entry) in (1..).zip(&referred) {
        let mut card = cards
            .document_type_for_name("card")
            .expect("doctype exists")
            .random_document(Some(seed), pv)
            .expect("random document");
        card.set_properties(BTreeMap::from([
            ("topic".to_string(), Value::Text("dash".to_string())),
            ("entryId".to_string(), Value::Identifier(entry.to_buffer())),
        ]));
        drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentRefInfo((&card, None)),
                        owner_id: None,
                    },
                    contract: &cards,
                    document_type: cards.document_type_for_name("card").expect("doctype"),
                },
                false,
                BlockInfo::default(),
                true,
                None,
                pv,
            )
            .expect("insert the card");
    }

    // What the first contract still lists is not what its card refers to. Through protocol
    // version 15 only a keyword another one replaces is deleted
    let kept: Vec<String> = if pv.protocol_version < 16 {
        vec!["other".to_string()]
    } else {
        vec![]
    };
    listed[0].set_keywords(kept);
    listed[0].set_description(None);
    listed[0].increment_version();
    apply(&listed[0]);
    assert!(!entries(&listed[0])
        .iter()
        .any(|entry| entry.id() == referred[0]));
    (drive, cards, search, referred)
}

fn cards_with_their_entries<'a>(
    cards: &'a DataContract,
    search: &'a DataContract,
    entry_type: &str,
    pv: &PlatformVersion,
) -> DriveDocumentQuery<'a> {
    DriveDocumentQuery {
        contract: cards,
        document_type: cards.document_type_for_name("card").expect("card"),
        internal_clauses: InternalClauses::extract_from_clauses(
            vec![WhereClause {
                field: "topic".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Text("dash".to_string()),
            }],
            pv,
        )
        .expect("clauses extract"),
        offset: None,
        limit: Some(10),
        order_by: Default::default(),
        start_at: None,
        start_at_included: false,
        block_time_ms: None,
        resolved_time_ranges: vec![],
        sub_queries: vec![],
    }
    .with_sub_queries(vec![bound(
        search,
        entry_type,
        SubQueryKind::Documents,
        BindingSource::Page,
        "entryId",
        "$id",
        None,
    )])
}

/// A search entry leaves state when its contract stops listing it. From protocol version 16 a
/// reference to one is a `deletableDocument` reference, so a page joined with the entries it
/// refers to keeps every row and leaves the removed entry out, proven absent.
#[test]
fn should_leave_a_removed_search_entry_out_of_a_join() {
    let pv = PlatformVersion::get(16).expect("protocol version 16");
    for entry_type in ["contractKeywords", "shortDescription", "fullDescription"] {
        let (drive, cards, search, referred) =
            setup_cards_of_search_entries(entry_type, "deletableDocument", pv);
        let query = cards_with_their_entries(&cards, &search, entry_type, pv);

        let materialized = drive
            .query_composite_documents(&query, None, None, pv)
            .expect("the join answers without a proof")
            .result;
        let (proof, _) = drive
            .query_composite_documents_with_proof(&query, pv)
            .expect("the join is proved");
        let (_root, verified) = query
            .verify_composite_documents_proof(&proof, pv)
            .expect("the proof verifies");

        for result in [&materialized, &verified] {
            assert_eq!(result.page_documents.len(), 2, "{entry_type}");
            assert_eq!(
                ids(result.sub_results[0].documents()),
                vec![referred[1].to_buffer()],
                "{entry_type}"
            );
            assert_eq!(
                result.sub_result_missing_ids,
                vec![vec![referred[0]]],
                "{entry_type}"
            );
        }
        assert_eq!(verified.sub_results, materialized.sub_results);
    }
}

/// What the references of protocol version 15 come to: a dropped keyword leaves a
/// `permanentDocument` reference pointing at nothing, and the join of the whole page fails.
#[test]
fn should_fail_the_join_of_a_dropped_keyword_before_version_16() {
    let pv = PlatformVersion::get(15).expect("protocol version 15");
    let (drive, cards, search, _) =
        setup_cards_of_search_entries("contractKeywords", "permanentDocument", pv);
    let query = cards_with_their_entries(&cards, &search, "contractKeywords", pv);

    let refused = drive.query_composite_documents(&query, None, None, pv);
    assert!(matches!(refused, Err(Error::Proof(_))), "got {refused:?}");
    let (proof, _) = drive
        .query_composite_documents_with_proof(&query, pv)
        .expect("the proof itself generates");
    assert!(query.verify_composite_documents_proof(&proof, pv).is_err());
}

/// A sub-query that returns the documents or the count at a key, and a lookup that reads the index
/// below that key, cannot share a proof, which holds one selection under a key. From protocol
/// version 16 they are refused, whichever way each walks, with and without a proof. Off that key
/// both are answered.
#[test]
fn should_refuse_a_lookup_below_a_key_another_sub_query_returns() {
    let pv = platform_version();
    let drive = setup_drive_with_initial_state_structure(None);
    let reference = platform_value!({
        "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
        "contentMediaType": "application/x.dash.dpp.identifier", "position": 0
    });
    let schemas = platform_value!({
        "post": {
            "type": "object",
            "properties": {"hashtag": {"type": "string", "maxLength": 20, "position": 0}},
            "required": ["hashtag"],
            "indices": [{"name": "byHashtag", "properties": [{"hashtag": "asc"}]}],
            "additionalProperties": false
        },
        "note": {
            "type": "object",
            "properties": {"postId": reference},
            "required": ["postId"],
            "indices": [
                {"name": "byPost", "properties": [{"postId": "asc"}], "unique": true},
                {
                    "name": "byPostAndOwner",
                    "properties": [{"postId": "asc"}, {"$ownerId": "asc"}],
                    "unique": true,
                    "countable": "countable"
                }
            ],
            "additionalProperties": false
        }
    });
    let contract = DataContractFactory::new(pv.protocol_version)
        .expect("factory")
        .create_with_value_config(Identifier::from([7; 32]), 0, schemas, None, None)
        .expect("contract")
        .data_contract_owned();
    drive
        .apply_contract(
            &contract,
            BlockInfo::default(),
            true,
            StorageFlags::optional_default_as_cow(),
            None,
            pv,
        )
        .expect("apply contract");
    for (id, owner, noted_by) in [(POST_A, OWNER_1, OWNER_3), (POST_B, OWNER_2, OWNER_2)] {
        let mut post = build(&contract, "post", id[0].into());
        post.set_id(id.into());
        post.set_owner_id(owner.into());
        post.set_properties(BTreeMap::from([(
            "hashtag".to_string(),
            Value::Text("dash".to_string()),
        )]));
        insert(&drive, &contract, "post", &post);
        let mut note = build(&contract, "note", owner[0].into());
        note.set_owner_id(noted_by.into());
        note.set_properties(BTreeMap::from([(
            "postId".to_string(),
            Value::Identifier(id),
        )]));
        insert(&drive, &contract, "note", &note);
    }

    let lookup = |source_property: &str, field: &str, ascending: bool| {
        let mut lookup = bound(
            &contract,
            "note",
            SubQueryKind::Documents,
            BindingSource::Page,
            source_property,
            field,
            None,
        );
        lookup.order_by.push(order(field, ascending));
        lookup
    };
    for ascending in [true, false] {
        for below_ascending in [true, false] {
            let of_the_posts = lookup("$id", "postId", ascending);
            // The notes of owner 3 on each post: one, on post A. Owner 3 wrote no post, so the
            // lookup below that key does not read theirs.
            let mut counted = bound(
                &contract,
                "note",
                SubQueryKind::Count,
                BindingSource::Page,
                "$id",
                "postId",
                None,
            );
            counted.where_clauses = vec![WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(OWNER_3),
            }];
            let below = |post: [u8; 32]| {
                let mut below = lookup("$ownerId", "$ownerId", below_ascending);
                below.where_clauses = vec![WhereClause {
                    field: "postId".into(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(post),
                }];
                below
            };
            for sub_queries in [
                vec![of_the_posts.clone(), below(POST_B)],
                vec![below(POST_B), of_the_posts.clone()],
                vec![counted.clone(), below(POST_A)],
                vec![below(POST_A), counted.clone()],
            ] {
                let query =
                    page_by_hashtag(&contract, "dash", Some(10)).with_sub_queries(sub_queries);
                for result in [
                    drive
                        .query_composite_documents(&query, None, None, pv)
                        .map(|_| ()),
                    drive
                        .query_composite_documents_with_proof(&query, pv)
                        .map(|_| ()),
                ] {
                    let Err(Error::Query(error)) = result else {
                        panic!("the two are refused, got {result:?}");
                    };
                    assert!(error.to_string().contains("below a key"), "{error}");
                }
            }

            let query = page_by_hashtag(&contract, "dash", Some(10))
                .with_sub_queries(vec![of_the_posts, below(MISSING_POST)]);
            let (_, results) = answer(&drive, &query, pv).expect("disjoint keys are served");
            let mut posts = vec![POST_A, POST_B];
            if !ascending {
                posts.reverse();
            }
            assert_eq!(post_ids_of(&results[0], "postId"), posts);
            assert!(results[1].documents().is_empty());
            let query = page_by_hashtag(&contract, "dash", Some(10))
                .with_sub_queries(vec![counted, below(MISSING_POST)]);
            let (_, results) = answer(&drive, &query, pv).expect("disjoint keys are served");
            assert_eq!(counts(&results[0]), BTreeMap::from([(POST_A, 1)]));
        }
    }
}
