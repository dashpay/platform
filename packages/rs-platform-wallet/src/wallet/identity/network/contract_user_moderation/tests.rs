use super::super::decision_proposal::tests::{owner, proposals_sdk, FixedSignatureSigner};
use super::super::signing_key::tests::{lock_checking_signer, wallet_with_signing_keys_on};
use super::*;
use crate::wallet::persister::NoPlatformPersistence;
use dash_sdk::dapi_grpc::platform::v0::{BroadcastStateTransitionRequest, GetDocumentsRequest};
use dash_sdk::error::StateTransitionBroadcastError;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::Query;
use dash_sdk::query_types::IdentityContractNonceFetcher;
use dash_sdk::Sdk;
use dpp::consensus::state::contract_moderation::ContractUserAlreadyBannedError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::config::moderation::elected::InterimModerators;
use dpp::data_contract::config::moderation::ContractModerators;
use dpp::data_contract::config::DataContractConfig;
use dpp::data_contract::DataContractFactory;
use dpp::document::DocumentV0;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::platform_value::platform_value;
use dpp::platform_value::string_encoding::Encoding;
use dpp::state_transition::contract_user_moderation_transition::methods::ContractUserModerationTransitionMethodsV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
use dpp::version::PlatformVersion;

const STORED_NONCE: u64 = 9;
const OWNER: u8 = 0x0A;

fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

fn ids(bytes: &[u8]) -> BTreeSet<Identifier> {
    bytes.iter().copied().map(id).collect()
}

/// A `post` its moderators delete within a day, whose `flag` only they write; a `note`
/// they have no ability on.
fn schemas() -> Value {
    platform_value!({
        "post": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
                "flag": { "type": "string", "maxLength": 20, "position": 1 },
            },
            "additionalProperties": false,
            "required": ["$createdAt", "$updatedAt"],
            "moderatorAbilities": {
                "delete": true,
                "deleteWithin": 86400,
                "changeFields": ["flag"],
            },
        },
        "note": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
            },
            "additionalProperties": false,
        },
    })
}

/// [`schemas`] with `post`'s settled documents deleted by the seated team, its leader
/// alone meeting the rule.
fn settled_schemas() -> Value {
    platform_value!({
        "post": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
                "flag": { "type": "string", "maxLength": 20, "position": 1 },
            },
            "additionalProperties": false,
            "required": ["$createdAt", "$updatedAt"],
            "moderatorAbilities": {
                "delete": true,
                "deleteWithin": 86400,
                "changeFields": ["flag"],
                "deleteSettled": { "leader": true, "approvals": 1 },
            },
        },
        "note": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
            },
            "additionalProperties": false,
        },
    })
}

/// A `post` whose moderators change its `flag` text, its `curator` identifier and its
/// `digest` bytes.
fn changeable_schemas() -> Value {
    platform_value!({
        "post": {
            "type": "object",
            "properties": {
                "text": { "type": "string", "maxLength": 50, "position": 0 },
                "flag": { "type": "string", "maxLength": 20, "position": 1 },
                "curator": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 32,
                    "maxItems": 32,
                    "contentMediaType": "application/x.dash.dpp.identifier",
                    "position": 2,
                },
                "digest": {
                    "type": "array",
                    "byteArray": true,
                    "minItems": 4,
                    "maxItems": 4,
                    "position": 3,
                },
            },
            "additionalProperties": false,
            "required": ["$createdAt", "$updatedAt"],
            "moderatorAbilities": {
                "delete": true,
                "changeFields": ["flag", "curator", "digest"],
            },
        },
    })
}

/// A contract of `owner` declaring `moderation` over `schemas`.
fn contract_of(
    owner: Identifier,
    moderation: Option<ContractModerationConfig>,
    schemas: Value,
) -> DataContract {
    let platform_version = PlatformVersion::latest();
    let config = DataContractConfig::default_for_version(platform_version)
        .expect("a default config")
        .with_moderation(moderation);
    DataContractFactory::new(platform_version.protocol_version)
        .expect("a factory")
        .create(owner, 1, schemas, Some(config), None)
        .expect("the contract")
        .data_contract_owned()
}

fn lists(moderators: ContractModerators) -> ContractModerationConfig {
    ContractModerationConfig {
        banlist: true,
        suspensions: true,
        moderators,
        warnings: false,
    }
}

/// An elected declaration over `post` with `abilities`, `interim` until a team is seated.
fn elected(
    interim: InterimModerators,
    abilities: &[ModerationAbility],
) -> ContractModerationConfig {
    lists(ContractModerators::Elected(Box::new(ElectedModerators {
        join_window: 0,
        vote_window: 0,
        challenge_cool_down: None,
        election_delay: None,
        max_added_moderators: 0,
        moderated_document_types: BTreeMap::from([(
            "post".to_string(),
            abilities.iter().copied().collect(),
        )]),
        interim,
        owner_protected: false,
    })))
}

fn seated(leader: u8, members: &[u8]) -> ModerationTeam {
    ModerationTeam {
        elected_charter_id: id(0xC1),
        submitted_charter_id: id(0xC2),
        leader_id: id(leader),
        members: members.iter().copied().map(id).collect(),
        elected_members: members.iter().copied().map(id).collect(),
    }
}

fn offered(offer: &ContractModerationOffer) -> BTreeSet<Identifier> {
    offer.identities.iter().map(|i| i.identity_id).collect()
}

fn of(offer: &ContractModerationOffer, byte: u8) -> &IdentityModerationOffer {
    offer
        .identities
        .iter()
        .find(|i| i.identity_id == id(byte))
        .expect("the identity is offered")
}

#[test]
fn should_offer_nothing_on_a_contract_without_moderation() {
    let contract = contract_of(
        id(OWNER),
        None,
        platform_value!({
            "note": {
                "type": "object",
                "properties": { "text": { "type": "string", "maxLength": 5, "position": 0 } },
                "additionalProperties": false,
            },
        }),
    );
    let offer = contract_moderation_offer(&contract, None, [id(OWNER), id(2)]);
    assert_eq!(offer.moderators, ModeratorsPotTeam::NoModeration);
    assert!(offer.identities.is_empty());
    assert_eq!(offer.contract_id, contract.id());
}

/// The owner and the appointed set moderate, each with the actions of the lists the
/// contract keeps, and every ability the document types grant.
#[test]
fn should_offer_the_owner_and_the_appointed_moderators_the_kept_lists_and_type_abilities() {
    let contract = contract_of(
        id(OWNER),
        Some(lists(ContractModerators::AppointedModerators(ids(&[2])))),
        schemas(),
    );
    let offer = contract_moderation_offer(&contract, None, [id(OWNER), id(2), id(3)]);
    assert_eq!(offer.moderators, ModeratorsPotTeam::Declared);
    assert_eq!(offered(&offer), ids(&[OWNER, 2]));
    assert_eq!(of(&offer, OWNER).role, ContractModeratorRole::Owner);
    let appointed = of(&offer, 2);
    assert_eq!(appointed.role, ContractModeratorRole::AppointedModerator);
    // The banlist and the suspension list are kept, the warning list is not
    assert_eq!(
        appointed.user_actions,
        BTreeSet::from([
            ContractUserModerationKind::Ban,
            ContractUserModerationKind::Unban,
            ContractUserModerationKind::Suspend,
            ContractUserModerationKind::Unsuspend,
        ])
    );
    assert!(!appointed.approve_team_actions);

    let post_type = contract.document_type_for_name("post").expect("post");
    let post = appointed.document_types.get("post").expect("post offered");
    assert!(post.delete);
    assert_eq!(post.delete_within_seconds, Some(86400));
    assert_eq!(post.restore, post_type.moderator_deletions_keep_records());
    assert_eq!(post.changeable_fields, BTreeSet::from(["flag".to_string()]));
    assert_eq!(post.settled_deletion, None);
    // No ability on `note`, so it is left out
    assert!(!appointed.document_types.contains_key("note"));
}

#[test]
fn should_offer_the_interim_moderators_until_a_team_is_seated() {
    let contract = contract_of(
        id(OWNER),
        Some(elected(
            InterimModerators::AppointedModerators(ids(&[2])),
            &[ModerationAbility::DeleteDocuments],
        )),
        settled_schemas(),
    );
    let offer = contract_moderation_offer(&contract, None, [id(OWNER), id(2), id(5)]);
    assert_eq!(offer.moderators, ModeratorsPotTeam::ElectedInterim);
    assert_eq!(offered(&offer), ids(&[OWNER, 2]));
    let interim = of(&offer, 2);
    assert_eq!(interim.role, ContractModeratorRole::InterimModerator);
    // The interim moderates as the declared kinds do: every list kept, every type ability,
    // and no settled deletion, which only a seated team proposes
    assert_eq!(interim.user_actions.len(), 4);
    let post = interim.document_types.get("post").expect("post");
    assert!(post.delete);
    assert_eq!(post.changeable_fields, BTreeSet::from(["flag".to_string()]));
    assert_eq!(post.settled_deletion, None);
    assert!(!interim.approve_team_actions);

    let nobody = contract_of(
        id(OWNER),
        Some(elected(
            InterimModerators::NoModeration,
            &[ModerationAbility::DeleteDocuments],
        )),
        settled_schemas(),
    );
    assert!(contract_moderation_offer(&nobody, None, [id(OWNER)])
        .identities
        .is_empty());
}

/// Once a team is seated, its leader and active members moderate with the abilities the
/// declaration gives the team, the interim (the owner among it) no longer.
#[test]
fn should_offer_the_seated_team_only_the_abilities_the_declaration_gives_it() {
    let contract = contract_of(
        id(OWNER),
        Some(elected(
            InterimModerators::ContractOwner,
            &[ModerationAbility::DeleteDocuments, ModerationAbility::Ban],
        )),
        settled_schemas(),
    );
    let team = seated(5, &[6]);
    let offer = contract_moderation_offer(&contract, Some(&team), [id(OWNER), id(5), id(6), id(7)]);
    assert_eq!(offer.moderators, ModeratorsPotTeam::ElectedSeated);
    assert_eq!(offered(&offer), ids(&[5, 6]));
    assert_eq!(of(&offer, 5).role, ContractModeratorRole::TeamLeader);
    let member = of(&offer, 6);
    assert_eq!(member.role, ContractModeratorRole::TeamMember);
    // Ban but not Suspend: the team holds the banlist's ability only
    assert_eq!(
        member.user_actions,
        BTreeSet::from([
            ContractUserModerationKind::Ban,
            ContractUserModerationKind::Unban
        ])
    );
    let post = member.document_types.get("post").expect("post");
    assert!(post.delete);
    // No changeDocumentFields on the type
    assert!(post.changeable_fields.is_empty());
    assert_eq!(
        post.settled_deletion,
        contract
            .document_type_for_name("post")
            .expect("post")
            .moderator_settled_deletion()
    );
    assert!(post.settled_deletion.is_some());
    assert!(member.approve_team_actions);
}

/// A seated team that may change a type's fields but not delete its documents is offered
/// no deletion window: the window bounds a deletion it can not make.
#[test]
fn should_offer_no_deletion_window_to_a_team_that_may_not_delete() {
    let contract = contract_of(
        id(OWNER),
        Some(elected(
            InterimModerators::ContractOwner,
            &[ModerationAbility::ChangeDocumentFields],
        )),
        settled_schemas(),
    );
    // `post` has a window, and its moderators may delete within it
    assert_eq!(
        contract
            .document_type_for_name("post")
            .expect("post")
            .documents_can_be_deleted_by_moderators_for(),
        Some(86400)
    );
    let team = seated(5, &[6]);
    let offer = contract_moderation_offer(&contract, Some(&team), [id(6)]);
    let post = of(&offer, 6).document_types.get("post").expect("post");
    assert!(!post.delete);
    assert_eq!(post.delete_within_seconds, None);
    assert!(!post.restore);
    assert_eq!(post.settled_deletion, None);
    assert_eq!(post.changeable_fields, BTreeSet::from(["flag".to_string()]));
}

/// A seated team passed for a contract that is not elected is not read.
#[test]
fn should_ignore_a_seated_team_for_a_contract_that_is_not_elected() {
    let contract = contract_of(
        id(OWNER),
        Some(lists(ContractModerators::ContractOwner)),
        schemas(),
    );
    let team = seated(5, &[6]);
    let offer = contract_moderation_offer(&contract, Some(&team), [id(OWNER), id(5)]);
    assert_eq!(offer.moderators, ModeratorsPotTeam::Declared);
    assert_eq!(offered(&offer), ids(&[OWNER]));
}

#[test]
fn should_build_each_user_moderation_and_refuse_a_suspension_without_an_end() {
    let reason = ContractModerationReason::from_text("spam");
    assert_eq!(
        ContractUserModerationKind::Suspend
            .action(id(2), Some(1_000), reason.clone())
            .expect("a suspension"),
        ContractUserModerationAction::Suspend {
            identity_id: id(2),
            until: 1_000,
            reason: reason.clone(),
        }
    );
    assert!(matches!(
        ContractUserModerationKind::Suspend.action(id(2), None, reason.clone()),
        Err(PlatformWalletError::InvalidParameter(_))
    ));
    assert_eq!(
        ContractUserModerationKind::ClearWarnings
            .action(id(2), Some(1_000), reason.clone())
            .expect("a clearing"),
        ContractUserModerationAction::ClearWarnings { identity_id: id(2) }
    );
    for kind in ContractUserModerationKind::ALL {
        let ability = kind.ability();
        match kind.list() {
            ContractModerationList::Banlist => assert_eq!(ability, ModerationAbility::Ban),
            ContractModerationList::Suspensions => {
                assert_eq!(ability, ModerationAbility::Suspend)
            }
            ContractModerationList::Warnings => assert_eq!(ability, ModerationAbility::Warn),
        }
    }
}

/// The wallet's signing identity (the `owner()` the fixture holds) is offered moderation
/// of a contract it owns, read once through the SDK; a contract that is not elected reads
/// no charter (the mock answers nothing else).
#[tokio::test]
async fn should_offer_the_wallet_identity_that_owns_the_contract() {
    let contract = contract_of(
        owner(),
        Some(lists(ContractModerators::ContractOwner)),
        schemas(),
    );
    let contract_id = contract.id();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .expect("expects the contract read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let offer = wallet
        .identity()
        .contract_moderation_offer(&contract_id)
        .await
        .expect("reads");
    assert_eq!(offer.contract_id, contract_id);
    assert_eq!(offered(&offer), BTreeSet::from([owner()]));
    assert_eq!(offer.identities[0].role, ContractModeratorRole::Owner);
}

#[tokio::test]
async fn should_report_a_contract_platform_does_not_hold() {
    let contract_id = id(0xEE);
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, None::<DataContract>)
        .await
        .expect("expects the contract read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .contract_moderation_offer(&contract_id)
        .await
        .expect_err("no such contract");
    assert!(
        matches!(error, PlatformWalletError::ContractNotFound { contract_id: missing }
            if missing == contract_id),
        "{error:?}"
    );
}

/// A moderator the wallet does not hold is refused before anything is read or signed, for
/// every operation.
#[tokio::test]
async fn should_refuse_a_moderator_the_wallet_does_not_hold() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let identity = wallet.identity();
    let stranger = id(5);
    let contract_id = id(0xEE);
    let reason = || ContractModerationReason::from_text("spam");
    let errors = [
        identity
            .moderate_contract_user_with_signer(
                &stranger,
                &contract_id,
                &id(2),
                ContractUserModerationKind::Ban,
                None,
                reason(),
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .delete_contract_document_with_signer(
                &stranger,
                &contract_id,
                "post",
                &id(3),
                reason(),
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .restore_contract_document_with_signer(
                &stranger,
                &contract_id,
                "post",
                &[1, 2, 3],
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .change_contract_document_fields_with_signer(
                &stranger,
                &contract_id,
                "post",
                &id(3),
                "{\"flag\": null}",
                reason(),
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .propose_settled_contract_document_deletion_with_signer(
                &stranger,
                &contract_id,
                "post",
                &id(3),
                reason(),
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
        identity
            .approve_contract_team_action_with_signer(
                &stranger,
                &contract_id,
                &id(4),
                &FixedSignatureSigner,
            )
            .await
            .map(|_| ()),
    ];
    for error in errors {
        assert!(
            matches!(error, Err(PlatformWalletError::IdentityNotFound(missing)) if missing == stranger),
            "{error:?}"
        );
    }
}

/// Fields that are not a JSON object are refused before anything else.
#[tokio::test]
async fn should_refuse_fields_that_are_not_a_json_object() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    for fields in ["[1, 2]", "not json", "\"flag\""] {
        let error = wallet
            .identity()
            .change_contract_document_fields_with_signer(
                &owner(),
                &id(0xEE),
                "post",
                &id(3),
                fields,
                ContractModerationReason::default(),
                &FixedSignatureSigner,
            )
            .await
            .expect_err("not an object");
        assert!(
            matches!(error, PlatformWalletError::InvalidParameter(_)),
            "{fields}: {error:?}"
        );
    }
}

/// rs-sdk asks the signer for a key with the wallet manager lock released; a signer holding
/// no CRITICAL key of the moderator stops the moderation before any request.
#[tokio::test]
async fn should_ask_the_signer_for_a_key_with_the_wallet_lock_released() {
    let wallet =
        wallet_with_signing_keys_on(proposals_sdk(), Arc::new(NoPlatformPersistence)).await;
    let signer = lock_checking_signer(wallet.identity());
    let error = wallet
        .identity()
        .approve_contract_team_action_with_signer(&owner(), &id(0xEE), &id(4), &signer)
        .await
        .expect_err("no key available");
    assert!(
        matches!(error, PlatformWalletError::Sdk(dash_sdk::Error::Generic(ref message))
            if message.contains("CRITICAL authentication key")),
        "{error:?}"
    );
}

/// The broadcast of `action` on `contract_id` as rs-sdk builds it for the wallet's
/// signing identity (`owner()`): signed with its first CRITICAL key at the nonce after
/// [`STORED_NONCE`].
async fn moderation_broadcast(
    identity: &IdentityWallet,
    contract_id: Identifier,
    action: ContractUserModerationAction,
) -> BroadcastStateTransitionRequest {
    let moderator = identity
        .wallet_signing_identity(&owner())
        .await
        .expect("the moderator");
    let first_key_id = *moderator
        .public_keys()
        .keys()
        .next()
        .expect("the moderator's first key");
    ContractUserModerationTransition::try_from_identity_with_signer(
        &moderator,
        &first_key_id,
        contract_id,
        action,
        STORED_NONCE + 1,
        0,
        &FixedSignatureSigner,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("the moderation")
    .broadcast_request_for_state_transition()
    .expect("serializes")
}

/// [`proposals_sdk`] answering a read of `contract` when given, and of the moderator's
/// contract nonce on `contract_id` with [`STORED_NONCE`]. It answers no broadcast.
async fn moderation_sdk(contract_id: Identifier, contract: Option<DataContract>) -> Sdk {
    let mut sdk = proposals_sdk();
    if let Some(contract) = contract {
        sdk.mock()
            .expect_fetch(contract_id, Some(contract))
            .await
            .expect("expects the contract read");
    }
    sdk.mock()
        .expect_fetch(
            (owner(), contract_id),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .expect("expects the nonce read");
    sdk
}

/// The moderator-owned contract over [`schemas`].
fn owned_contract() -> DataContract {
    contract_of(
        owner(),
        Some(lists(ContractModerators::ContractOwner)),
        schemas(),
    )
}

/// A `post` as it stands on Platform, owned by someone else.
fn stored_post() -> Document {
    DocumentV0 {
        id: id(3),
        owner_id: id(2),
        properties: BTreeMap::from([("text".to_string(), Value::Text("hello".to_string()))]),
        revision: Some(1),
        created_at: Some(1_700_000_000_000),
        updated_at: Some(1_700_000_000_000),
        ..Default::default()
    }
    .into()
}

/// The query a deletion reads the `post` [`stored_post`] names with.
fn post_query(contract: &DataContract) -> DocumentQuery {
    DocumentQuery::new(Arc::new(contract.clone()), "post")
        .expect("the post type")
        .with_document_id(&id(3))
}

/// A ban reads the moderator's next contract nonce (the contract is resolved first for
/// the proof) and broadcasts the ban signed with the moderator's first CRITICAL key. The
/// mock answers no broadcast, so the ban fails after sending it.
#[tokio::test]
async fn should_broadcast_the_ban_signed_by_the_moderator() {
    let contract = owned_contract();
    let contract_id = contract.id();
    let mut sdk = moderation_sdk(contract_id, Some(contract)).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
    let reason = ContractModerationReason::from_text("spam");

    let error = wallet
        .identity()
        .moderate_contract_user_with_signer(
            &owner(),
            &contract_id,
            &id(2),
            ContractUserModerationKind::Ban,
            None,
            reason.clone(),
            &FixedSignatureSigner,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");

    let broadcast = moderation_broadcast(
        wallet.identity(),
        contract_id,
        ContractUserModerationAction::Ban {
            identity_id: id(2),
            reason,
        },
    )
    .await;
    assert!(
        sdk.mock().request_count(&broadcast).await > 0,
        "the ban must be broadcast at nonce {}",
        STORED_NONCE + 1
    );
}

/// A deletion reads the contract and the document as it stands (kept for a restore), then
/// reads the moderator's nonce and broadcasts the deletion. The mock answers no broadcast.
#[tokio::test]
async fn should_read_the_document_before_deleting_it() {
    let contract = owned_contract();
    let contract_id = contract.id();
    let document_query = post_query(&contract);
    let mut sdk = moderation_sdk(contract_id, Some(contract)).await;
    sdk.mock()
        .expect_fetch(document_query.clone(), Some(stored_post()))
        .await
        .expect("expects the document read");
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
    let reason = ContractModerationReason::from_text("spam");

    let error = wallet
        .identity()
        .delete_contract_document_with_signer(
            &owner(),
            &contract_id,
            "post",
            &id(3),
            reason.clone(),
            &FixedSignatureSigner,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");
    let request: GetDocumentsRequest =
        Query::<GetDocumentsRequest>::query(&document_query, &sdk.query_settings())
            .expect("encodes");
    assert_eq!(sdk.mock().request_count(&request).await, 1);

    let broadcast = moderation_broadcast(
        wallet.identity(),
        contract_id,
        ContractUserModerationAction::DeleteDocument {
            document_type_name: "post".to_string(),
            document_id: id(3),
            reason,
        },
    )
    .await;
    assert!(sdk.mock().request_count(&broadcast).await > 0);
}

/// A document the read proves absent is refused before the nonce is read or anything is
/// signed: sent, the deletion would only be a paid refusal. The mock answers no nonce
/// read, so reaching it would fail with an SDK error instead.
#[tokio::test]
async fn should_refuse_to_delete_a_document_the_read_proves_absent() {
    let contract = owned_contract();
    let contract_id = contract.id();
    let document_query = post_query(&contract);
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .expect("expects the contract read");
    sdk.mock()
        .expect_fetch(document_query, None::<Document>)
        .await
        .expect("expects the document read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .delete_contract_document_with_signer(
            &owner(),
            &contract_id,
            "post",
            &id(3),
            ContractModerationReason::from_text("spam"),
            &FixedSignatureSigner,
        )
        .await
        .expect_err("no such document");
    assert!(
        matches!(
            error,
            PlatformWalletError::DocumentNotFound {
                contract_id: missing_contract,
                ref document_type_name,
                document_id,
            } if missing_contract == contract_id
                && document_type_name == "post"
                && document_id == id(3)
        ),
        "{error:?}"
    );
}

/// A field change reads its fields as a document create reads its properties, under the
/// document type of the contract it reads: a base58 identifier and a hex byte array are
/// coerced, a `null` kept as the removal of the field, and each value signed in its
/// canonical form. The mock answers no broadcast.
#[tokio::test]
async fn should_broadcast_the_field_change_with_its_fields_read_under_the_type() {
    let contract = contract_of(
        owner(),
        Some(lists(ContractModerators::ContractOwner)),
        changeable_schemas(),
    );
    let contract_id = contract.id();
    let mut sdk = moderation_sdk(contract_id, Some(contract)).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
    let reason = ContractModerationReason::from_text("mislabelled");
    let fields_json = format!(
        "{{\"curator\": \"{}\", \"digest\": \"deadbeef\", \"flag\": null}}",
        id(7).to_string(Encoding::Base58)
    );

    let error = wallet
        .identity()
        .change_contract_document_fields_with_signer(
            &owner(),
            &contract_id,
            "post",
            &id(3),
            &fields_json,
            reason.clone(),
            &FixedSignatureSigner,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");

    let fields = BTreeMap::from([
        ("curator".to_string(), Value::Identifier(id(7).to_buffer())),
        (
            "digest".to_string(),
            Value::Bytes(vec![0xde, 0xad, 0xbe, 0xef]),
        ),
        ("flag".to_string(), Value::Null),
    ])
    .into_iter()
    .map(|(name, value)| {
        (
            name,
            ContractUserModerationAction::canonical_field_value(value),
        )
    })
    .collect();
    let broadcast = moderation_broadcast(
        wallet.identity(),
        contract_id,
        ContractUserModerationAction::ChangeDocumentFields {
            document_type_name: "post".to_string(),
            document_id: id(3),
            fields,
            reason,
        },
    )
    .await;
    assert!(
        sdk.mock().request_count(&broadcast).await > 0,
        "the change must be broadcast with the coerced fields"
    );
}

/// A restore decodes the kept bytes under the document type of the contract it reads and
/// broadcasts them, byte for byte, as the restored document. The mock answers no
/// broadcast.
#[tokio::test]
async fn should_broadcast_the_restore_of_the_kept_document() {
    let contract = owned_contract();
    let contract_id = contract.id();
    let document_bytes = stored_post()
        .serialize(
            contract.document_type_for_name("post").expect("post"),
            &contract,
            PlatformVersion::latest(),
        )
        .expect("serializes");
    let mut sdk = moderation_sdk(contract_id, Some(contract)).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .restore_contract_document_with_signer(
            &owner(),
            &contract_id,
            "post",
            &document_bytes,
            &FixedSignatureSigner,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");

    let broadcast = moderation_broadcast(
        wallet.identity(),
        contract_id,
        ContractUserModerationAction::RestoreDocument {
            document_type_name: "post".to_string(),
            document: document_bytes.into(),
        },
    )
    .await;
    assert!(sdk.mock().request_count(&broadcast).await > 0);
}

/// A settled deletion's proposal is verified by the signer's approval of the team action,
/// so it reads no contract: only the moderator's nonce, then the broadcast. The mock
/// answers no broadcast.
#[tokio::test]
async fn should_broadcast_the_proposal_of_a_settled_deletion() {
    let contract_id = id(0xEE);
    let mut sdk = moderation_sdk(contract_id, None).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;
    let reason = ContractModerationReason::from_text("spam").with_reason_document(id(8));

    let error = wallet
        .identity()
        .propose_settled_contract_document_deletion_with_signer(
            &owner(),
            &contract_id,
            "post",
            &id(3),
            reason.clone(),
            &FixedSignatureSigner,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");

    let broadcast = moderation_broadcast(
        wallet.identity(),
        contract_id,
        ContractUserModerationAction::DeleteSettledDocument {
            document_type_name: "post".to_string(),
            document_id: id(3),
            reason,
        },
    )
    .await;
    assert!(sdk.mock().request_count(&broadcast).await > 0);
}

/// An approval reads no contract either: only the moderator's nonce, then the broadcast.
/// The mock answers no broadcast.
#[tokio::test]
async fn should_broadcast_the_approval_of_a_team_action() {
    let contract_id = id(0xEE);
    let mut sdk = moderation_sdk(contract_id, None).await;
    let wallet = wallet_with_signing_keys_on(sdk.clone(), Arc::new(NoPlatformPersistence)).await;

    let error = wallet
        .identity()
        .approve_contract_team_action_with_signer(
            &owner(),
            &contract_id,
            &id(4),
            &FixedSignatureSigner,
        )
        .await
        .expect_err("the mock answers no broadcast");
    assert!(matches!(error, PlatformWalletError::Sdk(_)), "{error:?}");

    let broadcast = moderation_broadcast(
        wallet.identity(),
        contract_id,
        ContractUserModerationAction::ApproveTeamAction { action_id: id(4) },
    )
    .await;
    assert!(sdk.mock().request_count(&broadcast).await > 0);
}

/// A type the contract does not have is refused before anything is signed.
#[tokio::test]
async fn should_refuse_a_document_type_the_contract_does_not_have() {
    let contract = contract_of(
        owner(),
        Some(lists(ContractModerators::ContractOwner)),
        schemas(),
    );
    let contract_id = contract.id();
    let mut sdk = proposals_sdk();
    sdk.mock()
        .expect_fetch(contract_id, Some(contract))
        .await
        .expect("expects the contract read");
    let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
    let error = wallet
        .identity()
        .restore_contract_document_with_signer(
            &owner(),
            &contract_id,
            "comment",
            &[0; 64],
            &FixedSignatureSigner,
        )
        .await
        .expect_err("no such type");
    assert!(
        matches!(error, PlatformWalletError::InvalidParameter(_)),
        "{error:?}"
    );
}

/// Platform's refusal of a ban of an identity already banned keeps its consensus error, so
/// the FFI hands the host its code.
#[test]
fn should_keep_platforms_refusal_of_a_ban_of_a_banned_identity() {
    let cause = ConsensusError::StateError(StateError::ContractUserAlreadyBannedError(
        ContractUserAlreadyBannedError::new(id(0xEE), id(2)),
    ));
    let refusal = dash_sdk::Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
        code: 41103,
        message: cause.to_string(),
        cause: Some(cause),
    });
    let error = PlatformWalletError::from(refusal);
    assert!(
        matches!(
            error.consensus_error(),
            Some(ConsensusError::StateError(
                StateError::ContractUserAlreadyBannedError(_)
            ))
        ),
        "{error:?}"
    );
}

/// Each moderation write whose first signing key the host reports unavailable when asked
/// to sign is signed with the next key the SDK's rule chooses (#6588): one transition is
/// signed, so one is sent (see `assert_sent_once_with_the_next_key`).
#[tokio::test]
async fn should_sign_each_moderation_with_the_next_key_the_signer_holds() {
    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, MismatchedStoredKeys,
    };

    /// The six moderation writes, matched exhaustively below so that each is driven.
    #[derive(Debug, Clone, Copy)]
    enum Write {
        Ban,
        Delete,
        Restore,
        ChangeFields,
        ProposeSettledDeletion,
        ApproveTeamAction,
    }

    for write in [
        Write::Ban,
        Write::Delete,
        Write::Restore,
        Write::ChangeFields,
        Write::ProposeSettledDeletion,
        Write::ApproveTeamAction,
    ] {
        let signer = MismatchedStoredKeys::new(&[1]);
        let reason = ContractModerationReason::from_text("spam");
        // A write on a stored post reads the contract and the post first; a team proposal
        // or approval reads neither.
        let (sdk, contract_id, document_bytes) = match write {
            Write::Ban | Write::Delete | Write::Restore | Write::ChangeFields => {
                let contract = if matches!(write, Write::ChangeFields) {
                    contract_of(
                        owner(),
                        Some(lists(ContractModerators::ContractOwner)),
                        changeable_schemas(),
                    )
                } else {
                    owned_contract()
                };
                let contract_id = contract.id();
                let document_query = post_query(&contract);
                let document_bytes = stored_post()
                    .serialize(
                        contract.document_type_for_name("post").expect("post"),
                        &contract,
                        PlatformVersion::latest(),
                    )
                    .expect("serializes");
                let mut sdk = moderation_sdk(contract_id, Some(contract)).await;
                sdk.mock()
                    .expect_fetch(document_query, Some(stored_post()))
                    .await
                    .expect("expects the document read");
                (sdk, contract_id, document_bytes)
            }
            Write::ProposeSettledDeletion | Write::ApproveTeamAction => {
                let contract_id = id(0xEE);
                (
                    moderation_sdk(contract_id, None).await,
                    contract_id,
                    Vec::new(),
                )
            }
        };
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let identity = wallet.identity();
        let error = match write {
            Write::Ban => identity
                .moderate_contract_user_with_signer(
                    &owner(),
                    &contract_id,
                    &id(2),
                    ContractUserModerationKind::Ban,
                    None,
                    reason,
                    &signer,
                )
                .await
                .map(|_| ()),
            Write::Delete => identity
                .delete_contract_document_with_signer(
                    &owner(),
                    &contract_id,
                    "post",
                    &id(3),
                    reason,
                    &signer,
                )
                .await
                .map(|_| ()),
            Write::Restore => identity
                .restore_contract_document_with_signer(
                    &owner(),
                    &contract_id,
                    "post",
                    &document_bytes,
                    &signer,
                )
                .await
                .map(|_| ()),
            Write::ChangeFields => identity
                .change_contract_document_fields_with_signer(
                    &owner(),
                    &contract_id,
                    "post",
                    &id(3),
                    "{\"digest\": \"deadbeef\"}",
                    reason,
                    &signer,
                )
                .await
                .map(|_| ()),
            Write::ProposeSettledDeletion => identity
                .propose_settled_contract_document_deletion_with_signer(
                    &owner(),
                    &contract_id,
                    "post",
                    &id(3),
                    reason.with_reason_document(id(8)),
                    &signer,
                )
                .await
                .map(|_| ()),
            Write::ApproveTeamAction => identity
                .approve_contract_team_action_with_signer(&owner(), &contract_id, &id(4), &signer)
                .await
                .map(|_| ()),
        }
        .expect_err("the mock answers no broadcast");

        assert_sent_once_with_the_next_key(&signer, &[1], 2, &(write, error));
    }
}

/// The next key is chosen from the moderator's identity as the wallet holds it then: key
/// 2, disabled while the host refused key 1, is not asked, and key 3 signs the one ban sent.
/// Every moderation and the fee claim choose through the same helper.
#[tokio::test]
async fn should_not_choose_a_key_disabled_while_the_first_was_refused() {
    use super::super::signing_key::tests::wallet_and_signer_disabling_key_2;

    let contract = owned_contract();
    let contract_id = contract.id();
    let sdk = moderation_sdk(contract_id, Some(contract)).await;
    let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;

    let error = wallet
        .identity()
        .moderate_contract_user_with_signer(
            &owner(),
            &contract_id,
            &id(2),
            ContractUserModerationKind::Ban,
            None,
            ContractModerationReason::from_text("spam"),
            &signer,
        )
        .await
        .expect_err("the mock answers no broadcast");

    assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
    assert!(
        format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "expected the mock's refusal of the one broadcast, got {error:?}"
    );
}

/// The next key is chosen only from the wallet generation the write started on: the wallet,
/// removed and imported again while the host refused key 1, supplies no key, so key 2 is
/// never asked and nothing is sent. Every moderation and the fee claim choose through the
/// same helper.
#[tokio::test]
async fn should_not_choose_a_key_of_a_wallet_imported_again_while_the_first_was_refused() {
    use super::super::signing_key::tests::wallet_and_signer_replacing_the_wallet;

    let contract = owned_contract();
    let contract_id = contract.id();
    let sdk = moderation_sdk(contract_id, Some(contract)).await;
    let (wallet, signer) = wallet_and_signer_replacing_the_wallet(sdk).await;

    let error = wallet
        .identity()
        .moderate_contract_user_with_signer(
            &owner(),
            &contract_id,
            &id(2),
            ContractUserModerationKind::Ban,
            None,
            ContractModerationReason::from_text("spam"),
            &signer,
        )
        .await
        .expect_err("the wallet was imported again");

    assert_eq!(*signer.asked.lock().unwrap(), vec![1], "{error:?}");
    assert!(
        !format!("{error:?}").contains("BroadcastStateTransitionRequest"),
        "nothing is sent: {error:?}"
    );
}
