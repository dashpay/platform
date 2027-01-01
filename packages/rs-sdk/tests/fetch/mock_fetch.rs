//! Tests of mocked Fetch trait implementations.

use super::common::{bootstrap_mock_sdk_to_latest, mock_data_contract, mock_document_type};
use dash_sdk::{
    platform::{DocumentQuery, DocumentQuerySdk, Fetch, Query},
    Sdk, SdkBuilder,
};
use dpp::{
    data_contract::{
        accessors::v0::DataContractV0Getters,
        document_type::{
            accessors::DocumentTypeV0Getters, random_document::CreateRandomDocument, DocumentType,
        },
    },
    document::Document,
    identity::{accessors::IdentityGettersV0, IdentityV0},
    prelude::{DataContract, Identifier, Identity},
    version::PlatformVersion,
};

#[tokio::test]
/// Given some identity, when I fetch it using mock API, then I get the same identity
async fn test_mock_fetch_identity() {
    let mut sdk = Sdk::new_mock();

    let expected: Identity = Identity::from(IdentityV0::default());
    let query = expected.id();

    sdk.mock()
        .expect_fetch(query, Some(expected.clone()))
        .await
        .unwrap();

    let retrieved = Identity::fetch(&sdk, query)
        .await
        .unwrap()
        .expect("object should exist");

    assert_eq!(retrieved, expected);
}

#[tokio::test]
/// When I define mock expectation twice for the same request, second call ends with error
async fn test_mock_fetch_duplicate_expectation() {
    let mut sdk = Sdk::new_mock();

    let expected: Identity = Identity::from(IdentityV0::default());
    let expected2 =
        Identity::random_identity(3, Some(2), PlatformVersion::latest()).expect("random identity");

    let query = expected.id();

    sdk.mock()
        .expect_fetch(query, Some(expected.clone()))
        .await
        .expect("first expectation should be added correctly");

    sdk.mock()
        .expect_fetch(query, Some(expected2))
        .await
        .expect_err("conflicting expectation should fail");

    let retrieved = Identity::fetch(&sdk, query)
        .await
        .unwrap()
        .expect("object should exist");

    assert_eq!(retrieved, expected);
}

#[tokio::test]
/// Given some random identity ID, when I fetch it using mock API, then I get None
async fn test_mock_fetch_identity_not_found() {
    let mut sdk = Sdk::new_mock();

    let id = Identifier::random();

    sdk.mock()
        .expect_fetch(id, None as Option<Identity>)
        .await
        .unwrap();

    let retrieved = Identity::fetch(&sdk, id)
        .await
        .expect("fetch should succeed");

    assert!(retrieved.is_none());
}

/// Given some data contract, when I fetch it by ID, I get it.
#[tokio::test]
async fn test_mock_fetch_data_contract() {
    // `mock_data_contract` builds V2 document types that only decode at the latest
    // protocol version; the unpinned default floor would downgrade the type and
    // mismatch. A proven `fetch_current` bootstrap ratchets the auto-detect SDK up
    // to the network's latest version before the data contract round-trips, exactly
    // as production converges.
    let mut sdk = SdkBuilder::new_mock()
        .build()
        .expect("mock Sdk should be created");
    bootstrap_mock_sdk_to_latest(&mut sdk).await;

    let document_type: DocumentType = mock_document_type();
    let expected = mock_data_contract(Some(&document_type));
    let id = expected.id();

    sdk.mock()
        .expect_fetch(id, Some(expected.clone()))
        .await
        .unwrap();

    let retrieved = DataContract::fetch(&sdk, id)
        .await
        .unwrap()
        .expect("object should exist");
    assert_eq!(retrieved, expected);
}

/// Given some data contract, document type name and document, when I fetch expected document using mock Sdk, I get it.
#[tokio::test]
async fn test_mock_fetch_document() {
    use dpp::document::DocumentV0Getters;

    let mut sdk = Sdk::new_mock();
    let document_type: DocumentType = mock_document_type();
    let data_contract = mock_data_contract(Some(&document_type));

    let expected = document_type
        .random_document(None, sdk.version())
        .expect("document should be created");
    let document_id = expected.id();
    let document_type_name = document_type.name();

    // [DocumentQuery::new_with_data_contract_id] will fetch the data contract first, so we need to define an expectation for it.
    sdk.mock()
        .expect_fetch(data_contract.id(), Some(data_contract.clone()))
        .await
        .unwrap();

    let query =
        DocumentQuery::new_with_data_contract_id(&sdk, data_contract.id(), document_type_name)
            .await
            .expect("create document query")
            .with_document_id(&document_id);

    sdk.mock()
        .expect_fetch(query.clone(), Some(expected.clone()))
        .await
        .unwrap();

    let retrieved = Document::fetch(&sdk, query)
        .await
        .unwrap()
        .expect("identity should exist");

    assert_eq!(retrieved, expected);
}

#[tokio::test]
/// Given the fee pots of a contract, when I fetch them by the contract id using mock API, then
/// I get the same pots, a pot paid out in epoch 0 apart from one that never was
async fn should_fetch_mocked_contract_fee_pots_by_contract_id() {
    use dash_sdk::platform::contract_fee_pots::{
        ContractFeePotLastClaim, ContractFeePotState, ContractFeePots, ContractFeePotsQuery,
    };

    let mut sdk = Sdk::new_mock();

    let contract_id = Identifier::from([7u8; 32]);
    let expected = ContractFeePots {
        owner: ContractFeePotState {
            credits: 10_000_000,
            last_claim: None,
        },
        moderators: ContractFeePotState {
            credits: u64::MAX,
            last_claim: Some(ContractFeePotLastClaim {
                epoch_index: 0,
                time_ms: 1_700_000_000_000,
                claimant_id: Identifier::from([9u8; 32]),
            }),
        },
    };

    sdk.mock()
        .expect_fetch(contract_id, Some(expected))
        .await
        .unwrap();

    // The contract id and the named query build the same request, so either finds the pots.
    let by_id = ContractFeePots::fetch(&sdk, contract_id)
        .await
        .unwrap()
        .expect("pots should exist");
    let by_query = ContractFeePots::fetch(&sdk, ContractFeePotsQuery { contract_id })
        .await
        .unwrap()
        .expect("pots should exist");

    assert_eq!(by_id, expected);
    assert_eq!(by_query, expected);
}

#[tokio::test]
/// Given what an identity holds of a contract's fee shares, when I fetch it using mock API, then
/// I get the same answer, a holder with nothing settled apart from an identity that holds none,
/// and a contract without fee shares apart from both
async fn should_fetch_mocked_contract_fee_share_holdings() {
    use dash_sdk::platform::contract_fee_shares::{
        ContractFeeShareHolding, ContractFeeShareHoldingQuery, ContractFeeShareHoldingState,
    };

    let mut sdk = Sdk::new_mock();

    let contract_id = Identifier::from([7u8; 32]);
    let query = |seed: u8| ContractFeeShareHoldingQuery {
        contract_id,
        identity_id: Identifier::from([seed; 32]),
    };
    let answers = [
        ContractFeeShareHoldingState {
            contract_id,
            holding: Some(ContractFeeShareHolding {
                shares: 600_000,
                settled_index: 12,
                unclaimed: u64::MAX,
            }),
            pot_credits: 5_145_000,
            paid_out: Some(7_200_000),
        },
        ContractFeeShareHoldingState {
            contract_id,
            holding: Some(ContractFeeShareHolding::new_allocated(1)),
            pot_credits: 0,
            paid_out: Some(0),
        },
        ContractFeeShareHoldingState {
            contract_id,
            holding: None,
            pot_credits: 700,
            paid_out: Some(0),
        },
        ContractFeeShareHoldingState {
            contract_id,
            holding: None,
            pot_credits: 700,
            paid_out: None,
        },
        // A pot that took in more over its life than 64 bits hold.
        ContractFeeShareHoldingState {
            contract_id,
            holding: Some(ContractFeeShareHolding {
                shares: 1,
                settled_index: u128::from(u64::MAX) + 1,
                unclaimed: 0,
            }),
            pot_credits: 3,
            paid_out: Some(u128::MAX),
        },
    ];
    for (seed, answer) in (1u8..).zip(answers) {
        sdk.mock()
            .expect_fetch(query(seed), Some(answer))
            .await
            .unwrap();
    }
    for (seed, answer) in (1u8..).zip(answers) {
        let fetched = ContractFeeShareHoldingState::fetch(&sdk, query(seed))
            .await
            .unwrap();
        assert_eq!(fetched, Some(answer));
    }
}

#[tokio::test]
/// Given the moderation action counts of an elected contract, when I fetch them by the contract
/// id or the named query using mock API, then I get the same counts back
async fn should_fetch_mocked_moderation_action_counts_by_contract_id() {
    use dash_sdk::platform::contract_moderation::{
        ContractModerationActionCounts, ContractModerationActionCountsQuery,
    };
    use std::collections::BTreeMap;

    let mut sdk = Sdk::new_mock();

    let contract_id = Identifier::from([7u8; 32]);
    let expected = ContractModerationActionCounts(BTreeMap::from([
        (Identifier::from([1u8; 32]), 3),
        (Identifier::from([2u8; 32]), u32::MAX),
    ]));

    sdk.mock()
        .expect_fetch(contract_id, Some(expected.clone()))
        .await
        .unwrap();

    let by_id = ContractModerationActionCounts::fetch(&sdk, contract_id)
        .await
        .unwrap()
        .expect("counts should exist");
    let by_query = ContractModerationActionCounts::fetch(
        &sdk,
        ContractModerationActionCountsQuery { contract_id },
    )
    .await
    .unwrap()
    .expect("counts should exist");

    assert_eq!(by_id, expected);
    assert_eq!(by_query, expected);
}

#[tokio::test]
/// Given a page of team actions, when I fetch it using mock API, then every action comes back
/// with its approval count
async fn should_fetch_mocked_team_actions_with_their_approval_counts() {
    use dash_sdk::platform::contract_moderation::{
        ContractTeamAction, ContractTeamActionEntry, ContractTeamActionEvent, ContractTeamActions,
        ContractTeamActionsPageQuery, GroupActionStatus,
    };
    use dpp::data_contract::config::moderation::ContractModerationReason;

    let mut sdk = Sdk::new_mock();

    let query = ContractTeamActionsPageQuery::new(
        Identifier::from([7u8; 32]),
        GroupActionStatus::ActionActive,
        PlatformVersion::latest(),
    );
    let entry = |seed: u8, approval_count: u32| ContractTeamActionEntry {
        action_id: Identifier::from([seed; 32]),
        action: ContractTeamAction {
            proposer_id: Identifier::from([seed.wrapping_add(1); 32]),
            proposed_at: 1_700_000_000_000,
            event: ContractTeamActionEvent::DeleteSettledDocument {
                document_type_name: "post".to_string(),
                document_id: Identifier::from([seed.wrapping_add(2); 32]),
                document_last_modified_at: 1_600_000_000_000,
                document_revision: Some(2),
                reason: ContractModerationReason::from_text("doxxing"),
            },
        },
        approval_count,
    };
    let expected = ContractTeamActions(vec![entry(1, 1), entry(3, 4)]);

    sdk.mock()
        .expect_fetch(query.clone(), Some(expected.clone()))
        .await
        .unwrap();

    let fetched = ContractTeamActions::fetch(&sdk, query)
        .await
        .unwrap()
        .expect("actions should exist");

    assert_eq!(fetched, expected);
}

/// A mock contract declaring `moderation`, or unmoderated for `None`.
fn mock_contract_with_moderation(
    moderation: Option<dpp::data_contract::config::moderation::ContractModerationConfig>,
) -> DataContract {
    use dpp::data_contract::accessors::v0::DataContractV0Setters;

    let mut contract = mock_data_contract(Some(&mock_document_type()));
    let config = contract.config().clone().with_moderation(moderation);
    contract.set_config(config);
    contract
}

#[tokio::test]
/// Given only the id of a moderated contract, when I build an identity's status query from it,
/// then the query names every list the contract keeps and no other
async fn should_build_a_moderation_status_query_over_the_lists_a_contract_keeps() {
    use dash_sdk::platform::contract_moderation::{
        ContractModerationList, ContractModerationStatusQuery,
    };
    use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;

    let contract = mock_contract_with_moderation(Some(ContractModerationConfig {
        banlist: true,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: true,
    }));
    let contract_id = contract.id();
    let identity_id = Identifier::from([3u8; 32]);
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();

    let query = ContractModerationStatusQuery::for_contract_id(&sdk, contract_id, identity_id)
        .await
        .expect("a moderated contract has a status query");

    assert_eq!(
        query,
        ContractModerationStatusQuery {
            contract_id,
            identity_id,
            lists: vec![
                ContractModerationList::Banlist,
                ContractModerationList::Warnings
            ],
        }
    );
}

#[tokio::test]
/// Given the id of a contract with no list to read (not moderated, moderated without a list, or
/// absent), when I build a status query from it, then it is refused before any status request
async fn should_refuse_a_moderation_status_query_for_a_contract_without_lists() {
    use dash_sdk::platform::contract_moderation::ContractModerationStatusQuery;
    use dash_sdk::Error;
    use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;
    let identity_id = Identifier::from([3u8; 32]);

    let unmoderated = mock_contract_with_moderation(None);
    let unmoderated_id = unmoderated.id();
    sdk.mock()
        .expect_fetch(unmoderated_id, Some(unmoderated))
        .await
        .unwrap();
    let refused = ContractModerationStatusQuery::for_contract_id(&sdk, unmoderated_id, identity_id)
        .await
        .expect_err("an unmoderated contract has no status to read");
    assert!(
        matches!(&refused, Error::InvalidRequest(reason) if reason.contains("is not moderated")),
        "{refused}"
    );

    let listless = mock_contract_with_moderation(Some(ContractModerationConfig {
        banlist: false,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: false,
    }));
    let listless_id = listless.id();
    sdk.mock()
        .expect_fetch(listless_id, Some(listless))
        .await
        .unwrap();
    let refused = ContractModerationStatusQuery::for_contract_id(&sdk, listless_id, identity_id)
        .await
        .expect_err("a contract that keeps no list has no status to read");
    assert!(
        matches!(&refused, Error::InvalidRequest(reason) if reason.contains("keeps no moderation list")),
        "{refused}"
    );

    let absent_id = Identifier::from([9u8; 32]);
    sdk.mock()
        .expect_fetch(absent_id, None as Option<DataContract>)
        .await
        .unwrap();
    let refused = ContractModerationStatusQuery::for_contract_id(&sdk, absent_id, identity_id)
        .await
        .expect_err("a contract the network does not hold has no status to read");
    assert!(
        matches!(&refused, Error::MissingDependency(what, _) if what == "DataContract"),
        "{refused}"
    );
}

/// A removal record of document `[seed; 32]` keeping `kept_fields`.
fn mock_removal_entry(
    seed: u8,
    kept_fields: Vec<u8>,
) -> dash_sdk::platform::contract_moderation::ContractDocumentRemovalEntry {
    use dash_sdk::platform::contract_moderation::{
        ContractDocumentRemoval, ContractDocumentRemovalEntry,
    };
    use dpp::data_contract::config::moderation::ContractModerationReason;

    ContractDocumentRemovalEntry {
        document_id: Identifier::from([seed; 32]),
        removal: ContractDocumentRemoval {
            document_owner_id: Identifier::from([20u8; 32]),
            moderator_id: Identifier::from([21u8; 32]),
            reason: ContractModerationReason::from_text("off topic"),
            removed_at: 1_700_000_000_000,
            document_hash: [0xab; 32],
            restoration: None,
            kept_fields,
        },
    }
}

#[tokio::test]
/// Given removal records that keep no values, when I read them with their kept values, then
/// each reads as no values and the contract is never fetched (the mock holds no contract)
async fn should_read_removals_keeping_no_values_without_fetching_the_contract() {
    use dash_sdk::platform::contract_moderation::{
        ContractDocumentRemovals, ContractDocumentRemovalsPageQuery,
    };
    use std::collections::BTreeMap;

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;

    let query = ContractDocumentRemovalsPageQuery::new(
        Identifier::from([1u8; 32]),
        "post".to_string(),
        sdk.version(),
    );
    let page = ContractDocumentRemovals(vec![mock_removal_entry(3, vec![])]);
    sdk.mock()
        .expect_fetch(query.clone(), Some(page.clone()))
        .await
        .unwrap();

    let read = query
        .fetch_with_kept_values(&sdk)
        .await
        .expect("records keeping nothing need no contract")
        .expect("the records are there");

    assert_eq!(read.removals, vec![(page.0[0].clone(), BTreeMap::new())]);
    assert_eq!(read.next, None);
}

#[tokio::test]
/// Given a removal record keeping a value of its document, when I read it with its kept values,
/// then the value reads under the document's type, and the page's cursor is rs-sdk's
async fn should_read_the_values_a_removal_record_keeps_under_its_document_type() {
    use dash_sdk::platform::contract_moderation::{
        ContractDocumentRemovals, ContractDocumentRemovalsPageQuery,
    };
    use dpp::data_contract::config::moderation::{
        encode_kept_fields, ContractModerationConfig, ContractModerators,
    };
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::document_type::DocumentType;
    use dpp::document::DocumentV0;
    use dpp::platform_value::{platform_value, Value};
    use std::collections::BTreeMap;

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;
    let platform_version = PlatformVersion::latest();

    let moderation = ContractModerationConfig {
        banlist: false,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: false,
    };
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("a default config")
        .with_moderation(Some(moderation.clone()));
    let mut contract = mock_contract_with_moderation(Some(moderation));
    let post = DocumentType::try_from_schema(
        contract.id(),
        1,
        config.version(),
        "post",
        platform_value!({
            "type": "object",
            "properties": {
                "hashtag": { "type": "string", "maxLength": 61, "position": 0 },
            },
            "additionalProperties": false,
            "moderatorAbilities": {
                "delete": true,
                "deleteKeepsFields": ["hashtag"],
            },
        }),
        None,
        &BTreeMap::new(),
        &config,
        true,
        &mut vec![],
        platform_version,
    )
    .expect("a post type keeping its hashtag");
    let kept_fields = encode_kept_fields(
        &Document::V0(DocumentV0 {
            id: Identifier::from([3u8; 32]),
            properties: BTreeMap::from([("hashtag".to_string(), Value::Text("dash".into()))]),
            ..Default::default()
        }),
        post.as_ref(),
    )
    .expect("encodes");
    contract
        .document_types_mut()
        .insert("post".to_string(), post);
    let contract_id = contract.id();

    let query =
        ContractDocumentRemovalsPageQuery::new(contract_id, "post".to_string(), sdk.version())
            .with_limit(1);
    let page = ContractDocumentRemovals(vec![mock_removal_entry(3, kept_fields)]);
    sdk.mock()
        .expect_fetch(query.clone(), Some(page.clone()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();

    let read = query
        .fetch_with_kept_values(&sdk)
        .await
        .expect("reads")
        .expect("the records are there");

    assert_eq!(
        read.removals,
        vec![(
            page.0[0].clone(),
            BTreeMap::from([("hashtag".to_string(), Value::Text("dash".into()))])
        )]
    );
    // A full page has a page after it, the one rs-sdk's `after` gives
    assert_eq!(read.next, query.after(&page));
    assert!(read.next.is_some());
}

#[tokio::test]
/// Given an explicit empty list selection, when I resolve the status query, then it is sent as
/// given for the node to judge, without a contract request (the mock holds no contract)
async fn should_pass_an_empty_list_selection_through_unchanged() {
    use dash_sdk::platform::contract_moderation::ContractModerationStatusQuery;

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;
    let contract_id = Identifier::from([1u8; 32]);
    let identity_id = Identifier::from([2u8; 32]);

    let query =
        ContractModerationStatusQuery::resolve(&sdk, contract_id, identity_id, Some(vec![]))
            .await
            .expect("an explicit selection needs no contract");

    assert_eq!(
        query,
        ContractModerationStatusQuery {
            contract_id,
            identity_id,
            lists: vec![],
        }
    );
}

/// A moderated contract whose `post` type keeps `kept` of `properties` when a moderator
/// deletes a post, at contract version `version`.
fn mock_contract_keeping(
    properties: dpp::platform_value::Value,
    kept: &[&str],
    version: u32,
) -> DataContract {
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
    use dpp::data_contract::config::DataContractConfig;
    use dpp::platform_value::platform_value;
    use std::collections::BTreeMap;

    let platform_version = PlatformVersion::latest();
    let moderation = ContractModerationConfig {
        banlist: false,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: false,
    };
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("a default config")
        .with_moderation(Some(moderation.clone()));
    let mut contract = mock_contract_with_moderation(Some(moderation));
    contract.set_id(Identifier::from([1u8; 32]));
    contract.set_version(version);
    let post = DocumentType::try_from_schema(
        contract.id(),
        1,
        config.version(),
        "post",
        platform_value!({
            "type": "object",
            "properties": properties,
            "additionalProperties": false,
            "moderatorAbilities": {
                "delete": true,
                "deleteKeepsFields": kept,
            },
        }),
        None,
        &BTreeMap::new(),
        &config,
        true,
        &mut vec![],
        platform_version,
    )
    .expect("a post type keeping fields");
    contract
        .document_types_mut()
        .insert("post".to_string(), post);
    contract
}

/// The `meta` object a post keeps, declaring `tags` alone, or also `note` as a later
/// compatible version of the contract adds it.
fn meta_schema(with_note: bool) -> dpp::platform_value::Value {
    use dpp::platform_value::platform_value;

    let mut meta = platform_value!({
        "type": "object",
        "position": 0,
        "properties": {
            "tags": { "type": "string", "maxLength": 20, "position": 0 },
        },
        "additionalProperties": false,
    });
    if with_note {
        meta = platform_value!({
            "type": "object",
            "position": 0,
            "properties": {
                "tags": { "type": "string", "maxLength": 20, "position": 0 },
                "note": { "type": "string", "maxLength": 20, "position": 1 },
            },
            "additionalProperties": false,
        });
    }
    platform_value!({ "meta": meta })
}

/// The kept fields of a post whose `meta` holds a tag and a note, encoded under `contract`.
fn kept_meta_under(contract: &DataContract) -> Vec<u8> {
    use dpp::data_contract::config::moderation::encode_kept_fields;
    use dpp::document::DocumentV0;
    use dpp::platform_value::Value;
    use std::collections::BTreeMap;

    let meta = Value::Map(vec![
        (Value::Text("tags".into()), Value::Text("privacy".into())),
        (Value::Text("note".into()), Value::Text("n".into())),
    ]);
    encode_kept_fields(
        &Document::V0(DocumentV0 {
            id: Identifier::from([3u8; 32]),
            properties: BTreeMap::from([("meta".to_string(), meta)]),
            ..Default::default()
        }),
        contract
            .document_type_for_name("post")
            .expect("the post type"),
    )
    .expect("encodes")
}

#[test]
/// Given a removal record encoded after a compatible update added a member to a kept object,
/// when its values are read under the contract from before the update, then the member is
/// dropped without an error: why the contract must be answered no older than the records
fn should_drop_a_kept_member_read_under_an_older_contract() {
    use dash_sdk::platform::contract_moderation::ContractDocumentRemoval;
    use dpp::platform_value::Value;

    let older = mock_contract_keeping(meta_schema(false), &["meta"], 1);
    let newer = mock_contract_keeping(meta_schema(true), &["meta"], 2);
    let removal = ContractDocumentRemoval {
        kept_fields: kept_meta_under(&newer),
        ..Default::default()
    };
    let member = |contract: &DataContract, name: &str| {
        removal
            .kept_values(
                contract
                    .document_type_for_name("post")
                    .expect("the post type"),
            )
            .expect("reads")
            .get("meta")
            .and_then(|meta| meta.get_optional_value(name).ok().flatten().cloned())
    };

    assert_eq!(member(&newer, "note"), Some(Value::Text("n".into())));
    assert_eq!(member(&older, "note"), None);
    // The older layout still reads `meta` as an object holding the member it declares, so
    // only the member it does not declare is lost
    assert_eq!(member(&older, "tags"), Some(Value::Text("privacy".into())));
}

#[tokio::test]
/// Given records proved at a block newer than every contract answer, when I read their kept
/// values, then the read is refused as stale rather than read under an older contract
async fn should_refuse_kept_values_when_every_contract_answer_is_older_than_the_records() {
    use dash_sdk::error::StaleNodeError;
    use dash_sdk::platform::contract_moderation::{
        ContractDocumentRemovals, ContractDocumentRemovalsPageQuery,
    };
    use dash_sdk::Error;

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;
    let contract = mock_contract_keeping(meta_schema(true), &["meta"], 2);
    let contract_id = contract.id();
    let query =
        ContractDocumentRemovalsPageQuery::new(contract_id, "post".to_string(), sdk.version());
    let page = ContractDocumentRemovals(vec![mock_removal_entry(3, kept_meta_under(&contract))]);
    sdk.mock()
        .expect_fetch(query.clone(), Some(page))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    sdk.mock()
        .set_response_height_of::<ContractDocumentRemovals>(10)
        .set_response_height_of::<DataContract>(9);

    let refused = query
        .fetch_with_kept_values(&sdk)
        .await
        .expect_err("a contract older than the records cannot read their values");

    // The first contract request and two more, every answer older than the records
    let contract_request: dapi_grpc::platform::v0::GetDataContractRequest = contract_id
        .query(&sdk.query_settings())
        .expect("the contract request");
    assert_eq!(sdk.mock().request_count(&contract_request).await, 3);

    assert!(
        matches!(
            refused,
            Error::StaleNode(StaleNodeError::Height {
                expected_height: 10,
                received_height: 9,
                tolerance_blocks: 0,
            })
        ),
        "{refused:?}"
    );
}

#[tokio::test]
/// Given records proved at a block newer than every answer that the contract is absent, when I
/// read their kept values, then the read is refused as stale: an old absence does not show the
/// contract is gone
async fn should_refuse_kept_values_as_stale_when_every_contract_absence_is_older_than_the_records()
{
    use dash_sdk::error::StaleNodeError;
    use dash_sdk::platform::contract_moderation::{
        ContractDocumentRemovals, ContractDocumentRemovalsPageQuery,
    };
    use dash_sdk::Error;

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;
    let contract = mock_contract_keeping(meta_schema(true), &["meta"], 2);
    let contract_id = contract.id();
    let query =
        ContractDocumentRemovalsPageQuery::new(contract_id, "post".to_string(), sdk.version());
    let page = ContractDocumentRemovals(vec![mock_removal_entry(3, kept_meta_under(&contract))]);
    sdk.mock()
        .expect_fetch(query.clone(), Some(page))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(contract_id, None as Option<DataContract>)
        .await
        .unwrap();
    sdk.mock()
        .set_response_height_of::<ContractDocumentRemovals>(10)
        .set_response_height_of::<DataContract>(9);

    let refused = query
        .fetch_with_kept_values(&sdk)
        .await
        .expect_err("an absence older than the records does not show the contract gone");

    // The first contract request and two more, every answer older than the records
    let contract_request: dapi_grpc::platform::v0::GetDataContractRequest = contract_id
        .query(&sdk.query_settings())
        .expect("the contract request");
    assert_eq!(sdk.mock().request_count(&contract_request).await, 3);

    assert!(
        matches!(
            refused,
            Error::StaleNode(StaleNodeError::Height {
                expected_height: 10,
                received_height: 9,
                tolerance_blocks: 0,
            })
        ),
        "{refused:?}"
    );
}

#[tokio::test]
/// Given a removal page holding large legitimate non-zero-width typed arrays (past 300k decoded
/// values) and a PV14 zero-width typed-array bomb removal record, when I read each with
/// `fetch_with_kept_values`, then the legitimate page succeeds under proportional budgeting
/// while the zero-width bomb fails immediately with `DecodedValueBudgetExceeded`.
async fn should_enforce_proportional_decoded_value_budget_in_fetch_with_kept_values() {
    use dash_sdk::platform::contract_moderation::{
        ContractDocumentRemovals, ContractDocumentRemovalsPageQuery,
    };
    use dash_sdk::Error;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::moderation::{
        encode_kept_fields, ContractModerationConfig, ContractModerators,
    };
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::document_type::DocumentType;
    use dpp::data_contract::errors::DataContractError;
    use dpp::document::DocumentV0;
    use dpp::platform_value::{platform_value, Value};
    use dpp::ProtocolError;
    use std::collections::BTreeMap;

    let pv = PlatformVersion::latest();
    let pv14 = PlatformVersion::get(14).expect("PV14 exists");
    let moderation = ContractModerationConfig {
        banlist: false,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: false,
    };
    let config = DataContractConfig::default_for_version(pv)
        .expect("default config")
        .with_moderation(Some(moderation.clone()));

    // 3 kept objects × 50 typed boolean arrays × (1 array + 1024 bools) = 153,753 values per record.
    // 2 legitimate records total 307,506 decoded values (above the old 262,144 fixed cap) and must
    // succeed under encoded-size-proportional budgeting.
    let groups = 3usize;
    let arrays_per_group = 50usize;
    let mut properties = Vec::with_capacity(groups);
    let mut kept_names = Vec::with_capacity(groups);
    let mut doc_props = BTreeMap::new();
    for g in 0..groups {
        let group_name = format!("g{g}");
        let mut inner_schema = Vec::with_capacity(arrays_per_group);
        let mut inner_values = Vec::with_capacity(arrays_per_group);
        for i in 0..arrays_per_group {
            let field_name = format!("f{i:02}");
            inner_schema.push((
                Value::Text(field_name.clone()),
                platform_value!({
                    "type": "array",
                    "maxItems": 1024,
                    "items": { "type": "boolean" },
                    "position": i as u32,
                }),
            ));
            inner_values.push((
                Value::Text(field_name),
                Value::Array(vec![Value::Bool(true); 1024]),
            ));
        }
        properties.push((
            Value::Text(group_name.clone()),
            platform_value!({
                "type": "object",
                "properties": Value::Map(inner_schema),
                "additionalProperties": false,
                "position": g as u32,
            }),
        ));
        kept_names.push(Value::Text(group_name.clone()));
        doc_props.insert(group_name, Value::Map(inner_values));
    }

    let mut contract = mock_contract_with_moderation(Some(moderation.clone()));
    contract.set_id(Identifier::from([7u8; 32]));
    let post = DocumentType::try_from_schema(
        contract.id(),
        1,
        config.version(),
        "post",
        platform_value!({
            "type": "object",
            "properties": Value::Map(properties),
            "additionalProperties": false,
            "moderatorAbilities": {
                "delete": true,
                "deleteKeepsFields": Value::Array(kept_names),
            },
        }),
        None,
        &BTreeMap::new(),
        &config,
        true,
        &mut vec![],
        pv,
    )
    .expect("post type parses");
    let kept_fields = encode_kept_fields(
        &Document::V0(DocumentV0 {
            id: Identifier::from([3u8; 32]),
            properties: doc_props,
            ..Default::default()
        }),
        post.as_ref(),
    )
    .expect("encodes");
    contract
        .document_types_mut()
        .insert("post".to_string(), post);
    let contract_id = contract.id();

    // 2 legitimate records (307,506 decoded values) succeed under proportional budgeting.
    let mut sdk_pair = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk_pair).await;
    let query_pair =
        ContractDocumentRemovalsPageQuery::new(contract_id, "post".to_string(), sdk_pair.version());
    sdk_pair
        .mock()
        .expect_fetch(
            query_pair.clone(),
            Some(ContractDocumentRemovals(vec![
                mock_removal_entry(3, kept_fields.clone()),
                mock_removal_entry(4, kept_fields),
            ])),
        )
        .await
        .unwrap();
    sdk_pair
        .mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    let legitimate_page = query_pair
        .fetch_with_kept_values(&sdk_pair)
        .await
        .expect("legitimate non-zero-width records exceeding 262k values must succeed")
        .expect("page present");
    assert_eq!(legitimate_page.removals.len(), 2);
    assert_eq!(legitimate_page.removals[0].1.len(), groups);
    assert_eq!(legitimate_page.removals[1].1.len(), groups);

    // A PV14 zero-width typed-array bomb removal record (~200 bytes claiming 61,500 values)
    // fails immediately with DecodedValueBudgetExceeded.
    let bomb_arrays = 60usize;
    let mut bomb_inner_schema = Vec::with_capacity(bomb_arrays);
    let mut bomb_inner_values = Vec::with_capacity(bomb_arrays);
    for i in 0..bomb_arrays {
        let field_name = format!("z{i:02}");
        bomb_inner_schema.push((
            Value::Text(field_name.clone()),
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
        bomb_inner_values.push((
            Value::Text(field_name),
            Value::Array(vec![Value::Bytes(vec![]); 1024]),
        ));
    }
    let bomb_config = DataContractConfig::default_for_version(pv14)
        .expect("pv14 config")
        .with_moderation(Some(moderation.clone()));
    let mut bomb_contract = mock_contract_with_moderation(Some(moderation));
    bomb_contract.set_id(Identifier::from([8u8; 32]));
    let bomb_post = DocumentType::try_from_schema(
        bomb_contract.id(),
        1,
        bomb_config.version(),
        "post",
        platform_value!({
            "type": "object",
            "properties": {
                "bag": {
                    "type": "object",
                    "properties": Value::Map(bomb_inner_schema),
                    "additionalProperties": false,
                    "position": 0u32,
                }
            },
            "additionalProperties": false,
            "moderatorAbilities": {
                "delete": true,
                "deleteKeepsFields": ["bag"],
            },
        }),
        None,
        &BTreeMap::new(),
        &bomb_config,
        true,
        &mut vec![],
        pv14,
    )
    .expect("PV14 zero-width post type parses");
    let bomb_kept_fields = encode_kept_fields(
        &Document::V0(DocumentV0 {
            id: Identifier::from([5u8; 32]),
            properties: BTreeMap::from([("bag".to_string(), Value::Map(bomb_inner_values))]),
            ..Default::default()
        }),
        bomb_post.as_ref(),
    )
    .expect("encodes bomb");
    bomb_contract
        .document_types_mut()
        .insert("post".to_string(), bomb_post);
    let bomb_contract_id = bomb_contract.id();

    let mut sdk_bomb = SdkBuilder::new_mock()
        .with_version(pv14)
        .build()
        .expect("mock SDK at PV14");
    let query_bomb = ContractDocumentRemovalsPageQuery::new(
        bomb_contract_id,
        "post".to_string(),
        sdk_bomb.version(),
    );
    sdk_bomb
        .mock()
        .expect_fetch(
            query_bomb.clone(),
            Some(ContractDocumentRemovals(vec![mock_removal_entry(
                5,
                bomb_kept_fields,
            )])),
        )
        .await
        .unwrap();
    sdk_bomb
        .mock()
        .expect_fetch(bomb_contract_id, Some(bomb_contract))
        .await
        .unwrap();
    let refused = query_bomb
        .fetch_with_kept_values(&sdk_bomb)
        .await
        .expect_err("zero-width bomb removal record must fail proportional decode budget");
    assert!(
        matches!(
            refused,
            Error::Protocol(ProtocolError::DataContractError(
                DataContractError::DecodedValueBudgetExceeded(_)
            ))
        ),
        "expected DecodedValueBudgetExceeded, got: {refused:?}"
    );
}

#[tokio::test]
/// Given a moderated contract and an identity's status on the lists it keeps, when I fetch the
/// identity's status without naming lists, then rs-sdk resolves the lists from the
/// contract and fetches the status over them; naming lists sends them as they are
async fn should_fetch_an_identitys_moderation_status_over_the_lists_resolved_or_named() {
    use dash_sdk::platform::contract_moderation::{
        ContractModerationList, ContractModerationListStatus, ContractModerationListStatuses,
        ContractModerationStatusQuery,
    };
    use dpp::data_contract::config::moderation::{
        ContractBan, ContractModerationConfig, ContractModerationReason, ContractModerators,
    };

    let mut sdk = Sdk::new_mock();
    bootstrap_mock_sdk_to_latest(&mut sdk).await;
    let contract = mock_contract_with_moderation(Some(ContractModerationConfig {
        banlist: true,
        suspensions: false,
        moderators: ContractModerators::ContractOwner,
        warnings: true,
    }));
    let contract_id = contract.id();
    let identity_id = Identifier::from([3u8; 32]);
    let every_list = ContractModerationStatusQuery {
        contract_id,
        identity_id,
        lists: vec![
            ContractModerationList::Banlist,
            ContractModerationList::Warnings,
        ],
    };
    let resolved = ContractModerationListStatuses(vec![
        ContractModerationListStatus::Banlist {
            ban: Some(ContractBan {
                reason: ContractModerationReason::from_text("spam"),
            }),
        },
        ContractModerationListStatus::Warnings { warnings: vec![] },
    ]);
    let named = ContractModerationStatusQuery {
        contract_id,
        identity_id,
        lists: vec![ContractModerationList::Warnings],
    };
    let named_statuses =
        ContractModerationListStatuses(vec![ContractModerationListStatus::Warnings {
            warnings: vec![],
        }]);
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(every_list, Some(resolved.clone()))
        .await
        .unwrap();
    sdk.mock()
        .expect_fetch(named, Some(named_statuses.clone()))
        .await
        .unwrap();

    let fetched = sdk
        .fetch_contract_moderation_status(contract_id, identity_id, None)
        .await
        .expect("fetches over every list the contract keeps");
    assert_eq!(fetched, Some(resolved));

    let fetched = sdk
        .fetch_contract_moderation_status(
            contract_id,
            identity_id,
            Some(vec![ContractModerationList::Warnings]),
        )
        .await
        .expect("fetches over the lists named");
    assert_eq!(fetched, Some(named_statuses));
}
