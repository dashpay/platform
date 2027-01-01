//! Fields only a contract's moderators write (`moderatorAbilities.changeFields`, protocol
//! version 14): a moderator's change through the moderation transition, and the gate on the
//! creates and replaces of a document's own owner.

use super::*;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::batch::{
    read_property_constraint_aggregates_for_moderator_change,
    read_property_constraint_aggregates_for_restore,
};
use dpp::data_contract::config::v0::{DataContractConfigGettersV0, DataContractConfigSettersV0};
use dpp::data_contract::config::DataContractConfig;
use dpp::fee::fee_result::FeeResult;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::version::DefaultForPlatformVersion;
use drive::config::DriveConfig;

const REPORT: &str = "report";
const TICKET: &str = "ticket";
const DOCUMENT_FIELD_NOT_CHANGEABLE_BY_MODERATORS: u32 = 41123;
const DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE: u32 = 41124;
const INVALID_CONTRACT_MODERATION_DOCUMENT_FIELDS: u32 = 10905;
const DOCUMENT_NOT_FOUND: u32 = 40101;
const INVALID_DOCUMENT_REVISION: u32 = 40106;
const JSON_SCHEMA: u32 = 10101;
const DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED: u32 = 10422;
const NOTICE: &str = "notice";
const CARD: &str = "card";
const BADGE: &str = "badge";

/// A report of a post, which its author can not replace, which moderators may delete, and
/// whose `status` and `resolution` only they write, queried by who handled it last and when.
/// Its `postId` refers to a post that may be deleted.
fn report_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": false,
        "moderatorAbilities": { "delete": true, "changeFields": ["status", "resolution"] },
        "indices": [
            { "name": "byStatus", "properties": [{ "status": "asc" }, { "$createdAt": "asc" }] },
            { "name": "byModeratedAt", "properties": [{ "$moderatedAt": "asc" }] },
            {
                "name": "byModerator",
                "properties": [{ "$moderatedBy": "asc" }, { "$moderatedAt": "asc" }],
            },
        ],
        "properties": {
            "postId": {
                "type": "array",
                "byteArray": true,
                "minItems": 32,
                "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": 0,
                "refersTo": { "type": "deletableDocument", "documentType": POST },
            },
            "reason": { "type": "integer", "minimum": 0, "maximum": 8, "position": 1 },
            "status": { "type": "integer", "minimum": 1, "maximum": 3, "position": 2 },
            "resolution": { "type": "string", "minLength": 1, "maxLength": 100, "position": 3 },
        },
        "required": ["$createdAt", "postId", "reason"],
        "additionalProperties": false,
    })
}

/// A ticket its author may replace, whose `slot` and `weight` only moderators write, no two
/// tickets holding the same slot
fn ticket_schema() -> Value {
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "changeFields": ["slot", "weight"] },
        "indices": [
            { "name": "bySlot", "properties": [{ "slot": "asc" }], "unique": true },
        ],
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "slot": { "type": "integer", "minimum": 0, "maximum": 100, "position": 1 },
            "weight": { "type": "number", "minimum": 0, "position": 2 },
        },
        "required": ["title"],
        "additionalProperties": false,
    })
}

/// A notice that expires an hour after its creation, whose `status` only moderators write and
/// may never set to 3
fn notice_schema() -> Value {
    platform_value!({
        "type": "object",
        "ttl": 3600,
        "moderatorAbilities": { "changeFields": ["status"] },
        "properties": {
            "text": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "status": { "type": "integer", "minimum": 1, "maximum": 3, "position": 1 },
        },
        "propertyConstraints": {
            "neverThree": { "anyOf": [{ "absent": "status" }, { "notEqual": ["status", 3] }] },
        },
        "required": ["$createdAt", "text"],
        "additionalProperties": false,
    })
}

/// A card its owner may give away, whose `grade` only moderators write
fn card_schema() -> Value {
    platform_value!({
        "type": "object",
        "transferable": 1,
        "moderatorAbilities": { "changeFields": ["grade"] },
        "properties": {
            "name": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "grade": { "type": "integer", "minimum": 0, "maximum": 10, "position": 1 },
        },
        "required": ["name"],
        "additionalProperties": false,
    })
}

/// A badge its owner retitles on every replace, whose `level` only moderators write and never
/// lower, written at most four times
fn badge_schema() -> Value {
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "changeFields": ["level"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "level": { "type": "integer", "minimum": 0, "maximum": 10, "position": 1 },
        },
        "required": ["title"],
        "propertyConstraints": {
            "atMostFourWrites": { "lessThanOrEqual": ["$revision", 4] },
            "levelNeverDrops": {
                "greaterThanOrEqual": [
                    { "ifAbsent": ["level", 0] },
                    { "ifAbsent": ["$old.level", 0] }
                ]
            },
            "titleChangesOnEveryEdit": { "notEqual": ["title", "$old.title"] },
        },
        "additionalProperties": false,
    })
}

/// A contract whose owner and named moderator moderate posts, reports, tickets, notices and
/// cards
async fn setup() -> Setup {
    setup_where(|_| {}).await
}

/// The same contract, with `modify_config` applied to its config first
async fn setup_where(modify_config: impl FnOnce(&mut DataContractConfig)) -> Setup {
    Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::latest(),
        |contract| {
            let mut config = contract.config().clone();
            modify_config(&mut config);
            contract.set_config(config);
            add_document_type(contract, POST, post_schema(true));
            add_document_type(contract, REPORT, report_schema());
            add_document_type(contract, TICKET, ticket_schema());
            add_document_type(contract, NOTICE, notice_schema());
            add_document_type(contract, CARD, card_schema());
        },
    )
    .await
}

/// A notice by `actor`, without the status only moderators write
async fn create_notice(setup: &Setup, actor: &Actor) -> (Document, StateTransition) {
    setup
        .create_document_of_type_with(actor, NOTICE, |document| {
            let properties = document.properties_mut();
            properties.remove("status");
            properties.insert(
                "text".to_string(),
                Value::Text("closed on monday".to_string()),
            );
        })
        .await
}

fn change_action(
    document_type_name: &str,
    document_id: Identifier,
    fields: Value,
) -> ContractUserModerationAction {
    ContractUserModerationAction::ChangeDocumentFields {
        document_type_name: document_type_name.to_string(),
        document_id,
        fields: fields
            .into_btree_string_map()
            .expect("expected a map of fields"),
        reason: ContractModerationReason::from_text("handled"),
    }
}

/// A report by `actor` of the post `post_id`, with `fields` set beside its own
async fn create_report(
    setup: &Setup,
    actor: &Actor,
    post_id: Identifier,
    fields: Value,
) -> (Document, StateTransition) {
    setup
        .create_document_of_type_with(actor, REPORT, |document| {
            let properties = document.properties_mut();
            // The random document fills every optional field; a report starts without the
            // moderators' ones.
            properties.remove("status");
            properties.remove("resolution");
            properties.insert("postId".to_string(), Value::Identifier(post_id.to_buffer()));
            properties.insert("reason".to_string(), Value::U64(1));
            properties.extend(
                fields
                    .into_btree_string_map()
                    .expect("expected a map of fields"),
            );
        })
        .await
}

/// A ticket by `actor` titled `title`, with `fields` set beside it
async fn create_ticket(
    setup: &Setup,
    actor: &Actor,
    title: &str,
    fields: Value,
) -> (Document, StateTransition) {
    setup
        .create_document_of_type_with(actor, TICKET, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text(title.to_string()));
            properties.extend(
                fields
                    .into_btree_string_map()
                    .expect("expected a map of fields"),
            );
        })
        .await
}

/// A replacement of `document`, of the type `document_type_name`, by `actor`, its owner
async fn replacement_of(
    setup: &Setup,
    actor: &Actor,
    document_type_name: &str,
    document: Document,
) -> StateTransition {
    BatchTransition::new_document_replacement_transition_from_document(
        document,
        setup
            .contract
            .document_type_for_name(document_type_name)
            .expect("expected the document type"),
        &actor.key,
        actor.contract_nonce(),
        0,
        None,
        &actor.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .expect("expected to build the replacement")
}

impl Setup {
    /// The ids of the reports `query` (a where and order-by query) returns
    fn query_reports(&self, query: Value, transaction: Option<&Transaction>) -> Vec<Identifier> {
        let platform_version = PlatformVersion::latest();
        let document_type = self
            .contract
            .document_type_for_name(REPORT)
            .expect("expected the report type");
        let query = DriveDocumentQuery::from_value(
            query,
            &self.contract,
            document_type,
            &DriveConfig::default(),
            platform_version,
        )
        .expect("expected a valid query");
        self.platform
            .drive
            .query_documents(query, None, false, transaction, None)
            .expect("expected to query the reports")
            .documents_owned()
            .iter()
            .map(|document| document.id())
            .collect()
    }

    /// Proves the committed state for a document field change and returns the document the
    /// proof shows
    fn assert_change_proved(&self, transition: &StateTransition) -> Document {
        let platform_version = PlatformVersion::latest();
        let proof = self
            .platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove the state transition")
            .into_data()
            .expect("expected proof bytes");
        let known_contracts: BTreeMap<Identifier, DataContract> =
            BTreeMap::from([(self.contract.id(), self.contract.clone())]);
        let (_, outcome) = Drive::verify_state_transition_was_executed_with_proof(
            transition,
            &BlockInfo::default(),
            &proof,
            &|id| Ok(known_contracts.get(id).cloned().map(std::sync::Arc::new)),
            platform_version,
        )
        .expect("expected the proof to verify");
        assert!(
            !outcome.is_execution_proved(),
            "expected AffectedState, got {:?}",
            outcome
        );
        match outcome.into_result() {
            StateTransitionProofResult::VerifiedDocuments(mut documents) => {
                assert_eq!(documents.len(), 1);
                documents
                    .pop_first()
                    .and_then(|(_, document)| document)
                    .expect("expected the changed document")
            }
            other => panic!("expected the changed document, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn should_let_a_moderator_change_the_fields_only_moderators_write() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create_report) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_report, &transaction));
    let reported = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report to be stored");
    // Its author can not replace a report, and still it carries a revision: a moderator's
    // change is stored as an update.
    assert_eq!(reported.revision(), Some(1));
    assert_eq!(reported.get("status"), None);
    setup.commit(transaction);

    let moderator_balance = setup.balance(setup.moderator.id(), None);
    let author_balance = setup.balance(setup.stranger.id(), None);
    let transaction = setup.platform.drive.grove.start_transaction();
    let change = setup
        .moderate(
            &setup.moderator,
            change_action(
                REPORT,
                report.id(),
                platform_value!({ "status": 2u64, "resolution": "the post was removed" }),
            ),
        )
        .await;
    assert_success(&setup.process_at(&change, BLOCK_TIME_MS + 5_000, &transaction));
    let changed = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report to stay");
    assert!(changed
        .get("status")
        .is_some_and(|status| status.equal_underlying_data(&Value::U64(2))));
    assert_eq!(
        changed.get("resolution"),
        Some(&Value::Text("the post was removed".to_string()))
    );
    // Everything else is as its author wrote it: the moderator's change is no modification of
    // theirs, so no clock moved.
    assert_eq!(changed.revision(), Some(2));
    assert_eq!(changed.owner_id(), reported.owner_id());
    assert_eq!(changed.created_at(), reported.created_at());
    assert_eq!(changed.updated_at(), reported.updated_at());
    assert_eq!(changed.get("postId"), reported.get("postId"));
    assert_eq!(changed.get("reason"), reported.get("reason"));
    setup.commit(transaction);
    // The moderator paid for it, and the author did not: what the change removed of the bytes
    // the author paid for (the report's entry under an absent status) is refunded to them.
    assert!(setup.balance(setup.moderator.id(), None) < moderator_balance);
    assert!(setup.balance(setup.stranger.id(), None) >= author_balance);

    let proved = setup.assert_change_proved(&change);
    assert_eq!(proved.id(), report.id());
    assert_eq!(proved.revision(), Some(2));

    // A `null` removes a field, and the contract owner moderates too.
    let transaction = setup.platform.drive.grove.start_transaction();
    let clear = setup
        .moderate(
            &setup.owner,
            change_action(REPORT, report.id(), platform_value!({ "resolution": null })),
        )
        .await;
    assert_success(&setup.process(&clear, &transaction));
    let cleared = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report to stay");
    assert_eq!(cleared.get("resolution"), None);
    assert!(cleared.get("status").is_some());
    assert_eq!(cleared.revision(), Some(3));
    setup.commit(transaction);
    assert_eq!(setup.assert_change_proved(&clear).get("resolution"), None);
}

#[tokio::test]
async fn should_resolve_a_report_whose_post_a_moderator_deleted() {
    // A replace checks every deletableDocument reference again, and would refuse a report
    // whose post is gone; a moderator's change leaves the references as they were checked.
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create_report) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_report, &transaction));

    let delete_post = setup
        .moderate(&setup.moderator, delete_action(POST, post.id()))
        .await;
    assert_success(&setup.process(&delete_post, &transaction));
    assert!(setup
        .stored_document(POST, post.id(), Some(&transaction))
        .is_none());

    let resolve = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": 3u64 })),
        )
        .await;
    assert_success(&setup.process(&resolve, &transaction));
    assert!(setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .and_then(|report| report.get("status").cloned())
        .is_some_and(|status| status.equal_underlying_data(&Value::U64(3))));
}

#[tokio::test]
async fn should_refuse_a_field_change_that_breaks_a_rule() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create_report) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_report, &transaction));

    // A field the type does not keep for its moderators, and a type that keeps none.
    let not_listed = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "reason": 1u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&not_listed, &transaction),
        DOCUMENT_FIELD_NOT_CHANGEABLE_BY_MODERATORS,
    );
    // The mempool refuses it with the same code as a block
    assert!(setup
        .check_tx(&not_listed)
        .iter()
        .any(|error| error.code() == DOCUMENT_FIELD_NOT_CHANGEABLE_BY_MODERATORS));
    let not_kept = setup
        .moderate(
            &setup.moderator,
            change_action(POST, post.id(), platform_value!({ "text": "edited" })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&not_kept, &transaction),
        DOCUMENT_FIELD_NOT_CHANGEABLE_BY_MODERATORS,
    );

    // Only a moderator changes them: not the author of the report, not anyone else.
    for actor in [&setup.stranger, &setup.user] {
        let by_a_user = setup
            .moderate(
                actor,
                change_action(REPORT, report.id(), platform_value!({ "status": 2u64 })),
            )
            .await;
        assert_paid_with_code(
            &setup.process(&by_a_user, &transaction),
            IDENTITY_NOT_CONTRACT_MODERATOR,
        );
    }

    // A value the schema refuses.
    let out_of_range = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": 9u64 })),
        )
        .await;
    assert_paid_with_code(&setup.process(&out_of_range, &transaction), JSON_SCHEMA);

    // A document or a type that does not exist.
    let missing = setup
        .moderate(
            &setup.moderator,
            change_action(
                REPORT,
                Identifier::from([0xEE; 32]),
                platform_value!({ "status": 2u64 }),
            ),
        )
        .await;
    assert_paid_with_code(&setup.process(&missing, &transaction), DOCUMENT_NOT_FOUND);
    let unknown_type = setup
        .moderate(
            &setup.moderator,
            change_action("nothing", report.id(), platform_value!({ "status": 2u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&unknown_type, &transaction),
        INVALID_DOCUMENT_TYPE,
    );

    // No field at all, or a system one, is refused before any state is read.
    for fields in [platform_value!({}), platform_value!({ "$updatedAt": 5u64 })] {
        let malformed = setup
            .moderate(&setup.moderator, change_action(REPORT, report.id(), fields))
            .await;
        assert_unpaid_with_code(
            &setup.process(&malformed, &transaction),
            INVALID_CONTRACT_MODERATION_DOCUMENT_FIELDS,
        );
    }

    // Nothing was changed by any of it.
    let stored = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report");
    assert_eq!(stored.revision(), Some(1));
    assert_eq!(stored.get("status"), None);
}

#[tokio::test]
async fn should_let_only_moderators_write_those_fields_in_their_own_documents() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));

    // A user can not file a report already marked handled.
    let (_, preset) = create_report(
        &setup,
        &setup.stranger,
        post.id(),
        platform_value!({ "status": 3u64 }),
    )
    .await;
    assert_paid_with_code(
        &setup.process(&preset, &transaction),
        DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE,
    );
    // The mempool refuses it too: the transformer judges it, not the block's state validation.
    assert!(setup
        .check_tx(&preset)
        .iter()
        .any(|error| error.code() == DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE));

    // A moderator, and the contract owner, who moderates too, may.
    for actor in [&setup.moderator, &setup.owner] {
        let (_, by_a_moderator) = create_report(
            &setup,
            actor,
            post.id(),
            platform_value!({ "status": 1u64 }),
        )
        .await;
        assert_success(&setup.process(&by_a_moderator, &transaction));
    }

    // A ticket's author may replace it, but not its slot: neither setting it, changing it nor
    // removing it.
    let (mut ticket, create_ticket) =
        create_ticket(&setup, &setup.user, "printer", platform_value!({})).await;
    assert_success(&setup.process(&create_ticket, &transaction));
    ticket.set("slot", Value::U64(4));
    ticket.increment_revision().expect("expected a revision");
    let sets_the_slot = replacement_of(&setup, &setup.user, TICKET, ticket.clone()).await;
    assert_paid_with_code(
        &setup.process(&sets_the_slot, &transaction),
        DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE,
    );

    let assign = setup
        .moderate(
            &setup.moderator,
            change_action(TICKET, ticket.id(), platform_value!({ "slot": 4u64 })),
        )
        .await;
    assert_success(&setup.process(&assign, &transaction));
    let assigned = setup
        .stored_document(TICKET, ticket.id(), Some(&transaction))
        .expect("expected the ticket");
    assert_eq!(assigned.revision(), Some(2));

    // A replace built on the revision before the moderator's change is refused: the author
    // rereads the ticket rather than writing over the change.
    let mut stale = ticket.clone();
    stale.set("title", Value::Text("scanner".to_string()));
    stale.properties_mut().remove("slot");
    let stale_replace = replacement_of(&setup, &setup.user, TICKET, stale).await;
    assert_paid_with_code(
        &setup.process(&stale_replace, &transaction),
        INVALID_DOCUMENT_REVISION,
    );

    // Built on the ticket as it now stands, a replace that keeps the slot passes, and one that
    // changes or drops it does not.
    let mut changes_the_slot = assigned.clone();
    changes_the_slot.set("slot", Value::U64(5));
    changes_the_slot
        .increment_revision()
        .expect("expected a revision");
    let replace = replacement_of(&setup, &setup.user, TICKET, changes_the_slot).await;
    assert_paid_with_code(
        &setup.process(&replace, &transaction),
        DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE,
    );
    let mut drops_the_slot = assigned.clone();
    drops_the_slot.properties_mut().remove("slot");
    drops_the_slot
        .increment_revision()
        .expect("expected a revision");
    let replace = replacement_of(&setup, &setup.user, TICKET, drops_the_slot).await;
    assert_paid_with_code(
        &setup.process(&replace, &transaction),
        DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE,
    );
    let mut keeps_the_slot = assigned.clone();
    keeps_the_slot.set("title", Value::Text("scanner".to_string()));
    keeps_the_slot
        .increment_revision()
        .expect("expected a revision");
    let replace = replacement_of(&setup, &setup.user, TICKET, keeps_the_slot).await;
    assert_success(&setup.process(&replace, &transaction));
    let replaced = setup
        .stored_document(TICKET, ticket.id(), Some(&transaction))
        .expect("expected the ticket");
    assert_eq!(
        replaced.get("title"),
        Some(&Value::Text("scanner".to_string()))
    );
    assert!(replaced
        .get("slot")
        .is_some_and(|slot| slot.equal_underlying_data(&Value::U64(4))));
}

#[tokio::test]
async fn should_keep_the_unique_indexes_over_fields_moderators_write() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (first, create_first) =
        create_ticket(&setup, &setup.user, "printer", platform_value!({})).await;
    assert_success(&setup.process(&create_first, &transaction));
    let (second, create_second) =
        create_ticket(&setup, &setup.stranger, "scanner", platform_value!({})).await;
    assert_success(&setup.process(&create_second, &transaction));

    let assign = |ticket: Identifier, slot: u64| {
        setup.moderate(
            &setup.moderator,
            change_action(TICKET, ticket, platform_value!({ "slot": slot })),
        )
    };
    assert_success(&setup.process(&assign(first.id(), 1).await, &transaction));
    // Another ticket can not take the slot the first holds.
    assert_paid_with_code(
        &setup.process(&assign(second.id(), 1).await, &transaction),
        DUPLICATE_UNIQUE_INDEX,
    );
    // Giving the first the slot it already holds changes nothing: refused rather than written.
    assert_paid_with_code(
        &setup.process(&assign(first.id(), 1).await, &transaction),
        INVALID_CONTRACT_MODERATION_DOCUMENT_FIELDS,
    );
    // Once the first gives the slot up, the second can take it.
    let release = setup
        .moderate(
            &setup.moderator,
            change_action(TICKET, first.id(), platform_value!({ "slot": null })),
        )
        .await;
    assert_success(&setup.process(&release, &transaction));
    assert_success(&setup.process(&assign(second.id(), 1).await, &transaction));
}

#[tokio::test]
async fn should_tie_the_fields_to_the_moderation_declaration() {
    // No moderation, no fields only moderators write: there would be nobody to write them.
    let error = {
        let mut contract =
            get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
                .data_contract_owned();
        contract
            .set_document_schema(
                REPORT,
                ticket_schema(),
                true,
                &mut vec![],
                PlatformVersion::latest(),
            )
            .expect_err("expected the keyword to be refused without moderation")
    };
    assert!(
        format!("{error:?}").contains("moderatorAbilities"),
        "expected the refusal to name the keyword, got {error:?}"
    );

    // A document type an update adds may keep fields for its moderators; an existing one can
    // not start or stop keeping them.
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let mut flipped = setup.contract.clone();
    flipped.increment_version();
    let mut schema = flipped
        .document_type_for_name(TICKET)
        .expect("expected the ticket type")
        .schema()
        .clone();
    if let Value::Map(map) = &mut schema {
        map.retain(|(key, _)| key != &Value::Text("moderatorAbilities".to_string()));
    }
    add_document_type(&mut flipped, TICKET, schema);
    let update = setup.contract_update(flipped).await;
    assert_paid_with_code(&setup.process(&update, &transaction), DOCUMENT_TYPE_UPDATE);

    // A type the update adds may keep them.
    let mut added = setup.contract.clone();
    added.increment_version();
    add_document_type(&mut added, "queue", ticket_schema());
    let update = setup.contract_update(added).await;
    assert_success(&setup.process(&update, &transaction));
}

#[tokio::test]
async fn should_refuse_a_change_that_changes_nothing() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create_report) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_report, &transaction));

    // Removing a field the report does not hold, and setting one to the value it holds.
    let remove_absent = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": null })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&remove_absent, &transaction),
        INVALID_CONTRACT_MODERATION_DOCUMENT_FIELDS,
    );
    let set = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": 2u64 })),
        )
        .await;
    assert_success(&setup.process(&set, &transaction));
    let set_again = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": 2u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&set_again, &transaction),
        INVALID_CONTRACT_MODERATION_DOCUMENT_FIELDS,
    );
    // Neither bumped the revision.
    assert_eq!(
        setup
            .stored_document(REPORT, report.id(), Some(&transaction))
            .and_then(|report| report.revision()),
        Some(2)
    );
}

#[tokio::test]
async fn should_refuse_a_change_its_type_rules_or_its_expiry_forbid() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (notice, create) = create_notice(&setup, &setup.user).await;
    assert_success(&setup.process(&create, &transaction));

    // The type's `propertyConstraints` judge the changed document as they judge a replace.
    let three = setup
        .moderate(
            &setup.moderator,
            change_action(NOTICE, notice.id(), platform_value!({ "status": 3u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&three, &transaction),
        DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED,
    );
    let two = setup
        .moderate(
            &setup.moderator,
            change_action(NOTICE, notice.id(), platform_value!({ "status": 2u64 })),
        )
        .await;
    assert_success(&setup.process(&two, &transaction));

    // Once its time to live has passed, nobody writes it any more.
    let expired_at = BLOCK_TIME_MS + 3_600_000 + 1;
    let after_expiry = setup
        .moderate(
            &setup.moderator,
            change_action(NOTICE, notice.id(), platform_value!({ "status": 1u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process_at(&after_expiry, expired_at, &transaction),
        DOCUMENT_EXPIRED,
    );
}

#[tokio::test]
async fn should_change_and_delete_documents_of_a_contract_that_can_not_be_deleted() {
    // Yappr's shape: the contract itself can not be deleted and its reports are immutable, so
    // their index entries are stored without storage flags. A moderator's change moves the
    // report's `byStatus` entry twice, and its deletion removes what the changes wrote.
    let setup = setup_where(|config| config.set_can_be_deleted(false)).await;
    assert!(!setup.contract.config().can_be_deleted());
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create_report) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_report, &transaction));
    setup.commit(transaction);

    for status in [2u64, 3] {
        let transaction = setup.platform.drive.grove.start_transaction();
        let change = setup
            .moderate(
                &setup.moderator,
                change_action(REPORT, report.id(), platform_value!({ "status": status })),
            )
            .await;
        assert_success(&setup.process(&change, &transaction));
        setup.commit(transaction);
        assert!(setup
            .assert_change_proved(&change)
            .get("status")
            .is_some_and(|stored| stored.equal_underlying_data(&Value::U64(status))));
    }

    let transaction = setup.platform.drive.grove.start_transaction();
    let delete = setup
        .moderate(&setup.moderator, delete_action(REPORT, report.id()))
        .await;
    assert_success(&setup.process(&delete, &transaction));
    setup.commit(transaction);
    assert_eq!(setup.stored_document(REPORT, report.id(), None), None);
}

#[tokio::test]
async fn should_stamp_the_moderator_who_last_wrote_the_fields() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create, &transaction));
    let (untouched, create_untouched) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_untouched, &transaction));
    // A report nobody moderated carries no stamp.
    let filed = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report");
    assert_eq!(filed.moderated_at(), None);
    assert_eq!(filed.moderated_by(), None);
    setup.commit(transaction);

    let handled_at = BLOCK_TIME_MS + 5_000;
    let transaction = setup.platform.drive.grove.start_transaction();
    let handle = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": 2u64 })),
        )
        .await;
    assert_success(&setup.process_at(&handle, handled_at, &transaction));
    let handled = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report");
    assert_eq!(handled.moderated_at(), Some(handled_at));
    assert_eq!(handled.moderated_by(), Some(setup.moderator.id()));
    // Its own clocks stay as its author left them.
    assert_eq!(handled.updated_at(), filed.updated_at());
    setup.commit(transaction);
    let proved = setup.assert_change_proved(&handle);
    assert_eq!(proved.moderated_by(), Some(setup.moderator.id()));
    assert_eq!(proved.moderated_at(), Some(handled_at));

    // The reports are queried by who handled them and when; the one nobody touched is in
    // neither.
    let moderator_id = Value::Identifier(setup.moderator.id().to_buffer());
    assert_eq!(
        setup.query_reports(
            platform_value!({
                "where": [["$moderatedBy", "==", moderator_id.clone()]],
                "orderBy": [["$moderatedAt", "asc"]],
            }),
            None,
        ),
        vec![report.id()]
    );
    assert_eq!(
        setup.query_reports(
            platform_value!({
                "where": [["$moderatedAt", ">", BLOCK_TIME_MS]],
                "orderBy": [["$moderatedAt", "asc"]],
            }),
            None,
        ),
        vec![report.id()]
    );

    // The last moderator to write the fields is the one stamped: the contract owner, later,
    // takes over the stamp and the entries of both indexes.
    let resolved_at = BLOCK_TIME_MS + 9_000;
    let transaction = setup.platform.drive.grove.start_transaction();
    let resolve = setup
        .moderate(
            &setup.owner,
            change_action(
                REPORT,
                report.id(),
                platform_value!({ "resolution": "the post was removed" }),
            ),
        )
        .await;
    assert_success(&setup.process_at(&resolve, resolved_at, &transaction));
    setup.commit(transaction);
    let resolved = setup
        .stored_document(REPORT, report.id(), None)
        .expect("expected the report");
    assert_eq!(resolved.moderated_at(), Some(resolved_at));
    assert_eq!(resolved.moderated_by(), Some(setup.owner.id()));
    assert!(setup
        .query_reports(
            platform_value!({
                "where": [["$moderatedBy", "==", moderator_id]],
                "orderBy": [["$moderatedAt", "asc"]],
            }),
            None,
        )
        .is_empty());
    assert_eq!(
        setup.query_reports(
            platform_value!({
                "where": [["$moderatedBy", "==", Value::Identifier(setup.owner.id().to_buffer())]],
                "orderBy": [["$moderatedAt", "asc"]],
            }),
            None,
        ),
        vec![report.id()]
    );
    assert_eq!(
        setup.query_reports(
            platform_value!({
                "where": [["$moderatedAt", ">", handled_at]],
                "orderBy": [["$moderatedAt", "asc"]],
            }),
            None,
        ),
        vec![report.id()]
    );
    // The report nobody moderated still carries no stamp.
    let untouched = setup
        .stored_document(REPORT, untouched.id(), None)
        .expect("expected the untouched report");
    assert_eq!(untouched.moderated_at(), None);
    assert_eq!(untouched.moderated_by(), None);
}

#[tokio::test]
async fn should_stamp_a_moderator_who_writes_the_fields_in_their_own_documents() {
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));

    // A moderator filing a report already marked handled is stamped as its moderator, at the
    // block's time.
    let (report, create) = create_report(
        &setup,
        &setup.moderator,
        post.id(),
        platform_value!({ "status": 1u64 }),
    )
    .await;
    assert_success(&setup.process_at(&create, BLOCK_TIME_MS + 1_000, &transaction));
    let filed = setup
        .stored_document(REPORT, report.id(), Some(&transaction))
        .expect("expected the report");
    assert_eq!(filed.moderated_at(), Some(BLOCK_TIME_MS + 1_000));
    assert_eq!(filed.moderated_by(), Some(setup.moderator.id()));
    // One filed without the moderators' fields is not, even by a moderator.
    let (plain, create_plain) =
        create_report(&setup, &setup.moderator, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create_plain, &transaction));
    let plain = setup
        .stored_document(REPORT, plain.id(), Some(&transaction))
        .expect("expected the report");
    assert_eq!(plain.moderated_by(), None);

    // A ticket's author who does not moderate keeps the stamp a moderator's change left when
    // replacing the rest.
    let (ticket, create_the_ticket) =
        create_ticket(&setup, &setup.user, "printer", platform_value!({})).await;
    assert_success(&setup.process(&create_the_ticket, &transaction));
    let assign = setup
        .moderate(
            &setup.moderator,
            change_action(TICKET, ticket.id(), platform_value!({ "slot": 4u64 })),
        )
        .await;
    assert_success(&setup.process_at(&assign, BLOCK_TIME_MS + 2_000, &transaction));
    let mut renamed = setup
        .stored_document(TICKET, ticket.id(), Some(&transaction))
        .expect("expected the ticket");
    renamed.set("title", Value::Text("scanner".to_string()));
    renamed.increment_revision().expect("expected a revision");
    let replace = replacement_of(&setup, &setup.user, TICKET, renamed).await;
    assert_success(&setup.process_at(&replace, BLOCK_TIME_MS + 3_000, &transaction));
    let replaced = setup
        .stored_document(TICKET, ticket.id(), Some(&transaction))
        .expect("expected the ticket");
    assert_eq!(
        replaced.get("title"),
        Some(&Value::Text("scanner".to_string()))
    );
    assert_eq!(replaced.moderated_at(), Some(BLOCK_TIME_MS + 2_000));
    assert_eq!(replaced.moderated_by(), Some(setup.moderator.id()));

    // A moderator replacing their own ticket's slot is stamped; replacing only its title
    // leaves the stamp as it was.
    let (own, create_own) =
        create_ticket(&setup, &setup.moderator, "desk", platform_value!({})).await;
    assert_success(&setup.process(&create_own, &transaction));
    let mut reslotted = setup
        .stored_document(TICKET, own.id(), Some(&transaction))
        .expect("expected the ticket");
    reslotted.set("slot", Value::U64(7));
    reslotted.increment_revision().expect("expected a revision");
    let replace = replacement_of(&setup, &setup.moderator, TICKET, reslotted).await;
    assert_success(&setup.process_at(&replace, BLOCK_TIME_MS + 4_000, &transaction));
    let mut retitled = setup
        .stored_document(TICKET, own.id(), Some(&transaction))
        .expect("expected the ticket");
    assert_eq!(retitled.moderated_at(), Some(BLOCK_TIME_MS + 4_000));
    assert_eq!(retitled.moderated_by(), Some(setup.moderator.id()));
    retitled.set("title", Value::Text("chair".to_string()));
    retitled.increment_revision().expect("expected a revision");
    let replace = replacement_of(&setup, &setup.moderator, TICKET, retitled).await;
    assert_success(&setup.process_at(&replace, BLOCK_TIME_MS + 6_000, &transaction));
    let kept = setup
        .stored_document(TICKET, own.id(), Some(&transaction))
        .expect("expected the ticket");
    assert_eq!(kept.moderated_at(), Some(BLOCK_TIME_MS + 4_000));
}

#[tokio::test]
async fn should_keep_the_stamp_through_a_transfer_and_a_restore() {
    let setup = setup().await;
    let platform_version = PlatformVersion::latest();
    let stamped_at = BLOCK_TIME_MS + 2_000;

    // A card a moderator graded, given away by its owner: the new owner holds it with the
    // stamp as the moderator left it.
    let transaction = setup.platform.drive.grove.start_transaction();
    let (card, create_card) = setup
        .create_document_of_type_with(&setup.user, CARD, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("name".to_string(), Value::Text("ace".to_string()));
        })
        .await;
    assert_success(&setup.process(&create_card, &transaction));
    let grade = setup
        .moderate(
            &setup.moderator,
            change_action(CARD, card.id(), platform_value!({ "grade": 7u64 })),
        )
        .await;
    assert_success(&setup.process_at(&grade, stamped_at, &transaction));
    let mut graded = setup
        .stored_document(CARD, card.id(), Some(&transaction))
        .expect("expected the card");
    graded.increment_revision().expect("expected a revision");
    let transfer = BatchTransition::new_document_transfer_transition_from_document(
        graded,
        setup
            .contract
            .document_type_for_name(CARD)
            .expect("expected the card type"),
        setup.stranger.id(),
        &setup.user.key,
        setup.user.contract_nonce(),
        0,
        None,
        &setup.user.signer,
        platform_version,
        None,
    )
    .await
    .expect("expected the transfer");
    assert_success(&setup.process_at(&transfer, BLOCK_TIME_MS + 3_000, &transaction));
    let given = setup
        .stored_document(CARD, card.id(), Some(&transaction))
        .expect("expected the card");
    assert_eq!(given.owner_id(), setup.stranger.id());
    assert_eq!(given.moderated_at(), Some(stamped_at));
    assert_eq!(given.moderated_by(), Some(setup.moderator.id()));

    // A handled report a moderator deletes and the contract owner restores comes back with the
    // stamp, which its bytes carry.
    let (post, create_post) = setup.create_document_of_type(&setup.user, POST).await;
    assert_success(&setup.process(&create_post, &transaction));
    let (report, create) =
        create_report(&setup, &setup.stranger, post.id(), platform_value!({})).await;
    assert_success(&setup.process(&create, &transaction));
    let handle = setup
        .moderate(
            &setup.moderator,
            change_action(REPORT, report.id(), platform_value!({ "status": 2u64 })),
        )
        .await;
    assert_success(&setup.process_at(&handle, stamped_at, &transaction));
    setup.commit(transaction);
    let handled = setup
        .stored_document(REPORT, report.id(), None)
        .expect("expected the report");
    assert_eq!(handled.moderated_by(), Some(setup.moderator.id()));
    let bytes = setup.document_bytes(REPORT, &handled);

    let transaction = setup.platform.drive.grove.start_transaction();
    let delete = setup
        .moderate(&setup.moderator, delete_action(REPORT, report.id()))
        .await;
    assert_success(&setup.process_at(&delete, BLOCK_TIME_MS + 4_000, &transaction));
    let restore = setup
        .moderate(&setup.owner, restore_action(REPORT, bytes))
        .await;
    assert_success(&setup.process_at(&restore, BLOCK_TIME_MS + 5_000, &transaction));
    setup.commit(transaction);
    assert_eq!(
        setup.stored_document(REPORT, report.id(), None),
        Some(handled)
    );
}

#[tokio::test]
async fn should_prove_a_whole_number_set_on_a_number_field() {
    // The transition carries the integer a client sends for a whole number; the document stores
    // the `number` property as a float. The proof still shows the change.
    let setup = setup().await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (ticket, create) = create_ticket(&setup, &setup.user, "printer", platform_value!({})).await;
    assert_success(&setup.process(&create, &transaction));
    let weigh = setup
        .moderate(
            &setup.moderator,
            change_action(TICKET, ticket.id(), platform_value!({ "weight": 2u64 })),
        )
        .await;
    assert_success(&setup.process(&weigh, &transaction));
    setup.commit(transaction);
    let proved = setup.assert_change_proved(&weigh);
    assert_eq!(proved.get("weight"), Some(&Value::Float(2.0)));
}

/// A moderator's change of fields is judged only against the rules reading a field it changes,
/// of the document or of the stored version under `$old.`, `$revision`, which it moves, or a
/// total. `titleChangesOnEveryEdit` judges the owner's replaces and leaves the moderator's
/// changes alone, though they keep the title.
#[tokio::test]
async fn should_judge_a_field_change_by_the_rules_reading_what_it_changes() {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::latest(),
        |contract| {
            add_document_type(contract, POST, post_schema(true));
            add_document_type(contract, BADGE, badge_schema());
        },
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (badge, create) = setup
        .create_document_of_type_with(&setup.user, BADGE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));
    let change_level =
        |level: u64| change_action(BADGE, badge.id(), platform_value!({ "level": level }));

    let raise = setup.moderate(&setup.moderator, change_level(2)).await;
    assert_success(&setup.process(&raise, &transaction));
    let lower = setup.moderate(&setup.moderator, change_level(1)).await;
    assert_paid_with_code(
        &setup.process(&lower, &transaction),
        DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED,
    );
    let raise_again = setup.moderate(&setup.moderator, change_level(5)).await;
    assert_success(&setup.process(&raise_again, &transaction));

    // The owner's replace is judged against every rule: one keeping the title is refused
    let stored = setup
        .stored_document(BADGE, badge.id(), Some(&transaction))
        .expect("expected the badge");
    assert_eq!(stored.revision(), Some(3));
    let mut kept = stored.clone();
    kept.increment_revision().unwrap();
    let keeps_title = replacement_of(&setup, &setup.user, BADGE, kept).await;
    assert_paid_with_code(
        &setup.process(&keeps_title, &transaction),
        DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED,
    );
    let mut retitled = stored;
    retitled.set("title", Value::Text("second".to_string()));
    retitled.increment_revision().unwrap();
    let retitle = replacement_of(&setup, &setup.user, BADGE, retitled).await;
    assert_success(&setup.process(&retitle, &transaction));

    // A fifth write is refused by the rule reading `$revision`, which the change moves
    let fifth = setup.moderate(&setup.moderator, change_level(6)).await;
    assert_paid_with_code(
        &setup.process(&fifth, &transaction),
        DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED,
    );
    let stored = setup
        .stored_document(BADGE, badge.id(), Some(&transaction))
        .expect("expected the badge");
    assert_eq!(stored.revision(), Some(4));
    assert!(stored
        .get("level")
        .is_some_and(|level| level.equal_underlying_data(&Value::U64(5))));
}

/// A badge whose `level`, which only moderators write, its owner never sets: a rule reading
/// `$actorId` (protocol version 16), the identity signing each write.
fn owner_never_levels_badge_schema() -> Value {
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "changeFields": ["level"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "level": { "type": "integer", "minimum": 0, "maximum": 10, "position": 1 },
        },
        "required": ["title"],
        "propertyConstraints": {
            "ownerNeverLevels": {
                "anyOf": [
                    { "absent": "level" },
                    { "notEqual": ["$actorId", "$ownerId"] }
                ]
            },
        },
        "additionalProperties": false,
    })
}

/// A rule reading the actor judges the owner's own replace, not a moderator's change: the
/// moderator raises the level, which the rule does not judge, and the owner's replace keeping
/// the level is refused by it.
#[tokio::test]
async fn should_judge_the_owners_replace_but_not_a_moderators_change_by_a_rule_reading_the_actor() {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::latest(),
        |contract| {
            add_document_type(contract, POST, post_schema(true));
            add_document_type(contract, BADGE, owner_never_levels_badge_schema());
        },
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (badge, create) = setup
        .create_document_of_type_with(&setup.user, BADGE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));

    let raise = setup
        .moderate(
            &setup.moderator,
            change_action(BADGE, badge.id(), platform_value!({ "level": 2u64 })),
        )
        .await;
    assert_success(&setup.process(&raise, &transaction));

    // The owner's own replace, keeping the level the moderator set, is refused
    let stored = setup
        .stored_document(BADGE, badge.id(), Some(&transaction))
        .expect("expected the badge");
    let mut retitled = stored;
    retitled.set("title", Value::Text("second".to_string()));
    retitled.increment_revision().unwrap();
    let retitle = replacement_of(&setup, &setup.user, BADGE, retitled).await;
    assert_paid_with_code(
        &setup.process(&retitle, &transaction),
        DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED,
    );
}

const PLAQUE: &str = "plaque";

/// A plaque only its owner writes, by a rule reading `$actorId` (protocol version 16), and of
/// which an owner keeps at most five, by a rule reading the actor and a total; whose `level`
/// moderators write, and which they delete and restore.
fn owner_only_plaque_schema() -> Value {
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "delete": true, "changeFields": ["level"] },
        "indices": [
            { "name": "byOwner", "properties": [{ "$ownerId": "asc" }], "countable": "countable" }
        ],
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "level": { "type": "integer", "minimum": 0, "maximum": 10, "position": 1 },
        },
        "required": ["title"],
        "propertyConstraints": {
            "ownerOnly": { "equal": ["$actorId", "$ownerId"] },
            "ownerKeepsFew": {
                "anyOf": [
                    { "notEqual": ["$actorId", "$ownerId"] },
                    { "lessThanOrEqual": [{ "countOf": ["plaque", { "$ownerId": "$ownerId" }] }, 5] }
                ]
            },
        },
        "additionalProperties": false,
    })
}

/// Moderation's own authority decides a moderator's change of the fields a type keeps for its
/// moderators, and a restore: a rule holding every write to the document's owner judges
/// neither, nor does one reading the actor and a total, whose total is then not read. The moderator changes the owner's plaque and the contract owner restores it once
/// deleted; a stranger, neither its owner nor a moderator, is refused the change by moderation.
#[tokio::test]
async fn should_judge_moderation_writes_by_moderation_not_by_rules_reading_the_actor() {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::latest(),
        |contract| add_document_type(contract, PLAQUE, owner_only_plaque_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (plaque, create) = setup
        .create_document_of_type_with(&setup.user, PLAQUE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));

    let raise = setup
        .moderate(
            &setup.moderator,
            change_action(PLAQUE, plaque.id(), platform_value!({ "level": 2u64 })),
        )
        .await;
    assert_success(&setup.process(&raise, &transaction));
    let strangers = setup
        .moderate(
            &setup.stranger,
            change_action(PLAQUE, plaque.id(), platform_value!({ "level": 3u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&strangers, &transaction),
        IDENTITY_NOT_CONTRACT_MODERATOR,
    );
    setup.commit(transaction);
    let raised = setup
        .stored_document(PLAQUE, plaque.id(), None)
        .expect("expected the plaque");
    assert!(raised
        .get("level")
        .is_some_and(|level| level.equal_underlying_data(&Value::U64(2))));
    let bytes = setup.document_bytes(PLAQUE, &raised);

    let transaction = setup.platform.drive.grove.start_transaction();
    let delete = setup
        .moderate(&setup.moderator, delete_action(PLAQUE, plaque.id()))
        .await;
    assert_success(&setup.process_at(&delete, BLOCK_TIME_MS + 4_000, &transaction));
    let restore = setup
        .moderate(&setup.owner, restore_action(PLAQUE, bytes))
        .await;
    assert_success(&setup.process_at(&restore, BLOCK_TIME_MS + 5_000, &transaction));
    setup.commit(transaction);
    assert_eq!(
        setup.stored_document(PLAQUE, plaque.id(), None),
        Some(raised)
    );
}

/// The totals only a rule reading the actor reads are not read for a moderator's change or a
/// restore, which judge no such rule: on the plaque, whose only total is read by one, neither
/// reads nor bills anything.
#[tokio::test]
async fn should_read_no_total_only_a_rule_reading_the_actor_reads_for_moderation() {
    let platform_version = PlatformVersion::latest();
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        platform_version,
        |contract| add_document_type(contract, PLAQUE, owner_only_plaque_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (plaque, create) = setup
        .create_document_of_type_with(&setup.user, PLAQUE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));
    setup.commit(transaction);
    let stored = setup
        .stored_document(PLAQUE, plaque.id(), None)
        .expect("expected the plaque");

    let mut context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("a context");
    let changed = read_property_constraint_aggregates_for_moderator_change(
        &setup.platform.drive,
        &setup.contract,
        PLAQUE,
        &stored,
        &stored,
        &BlockInfo::default(),
        &mut context,
        None,
        platform_version,
    )
    .expect("the change's totals");
    let restored = read_property_constraint_aggregates_for_restore(
        &setup.platform.drive,
        &setup.contract,
        PLAQUE,
        &stored,
        &BlockInfo::default(),
        &mut context,
        None,
        platform_version,
    )
    .expect("the restore's totals");
    assert!(changed.is_empty() && restored.is_empty());
    assert!(context.operations_slice().is_empty(), "nothing is billed");
}

const SHARED_BADGE: &str = "sharedBadge";

/// A badge whose title anyone may change, by document permissions (protocol version 16), and
/// whose `level` moderators write.
fn shared_badge_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": true,
        "moderatorAbilities": { "changeFields": ["level"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "level": { "type": "integer", "minimum": 0, "maximum": 10, "position": 1 },
        },
        "required": ["title"],
        "additionalProperties": false,
        "permissions": {
            "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["title"] },
            "anyoneRetitles": { "roles": "$authenticated", "actions": ["replace"], "fields": ["title"] },
        },
    })
}

/// A moderator's change of the fields a type keeps for its moderators leaves `$editorId` as
/// the last document write left it: the stranger who retitled the owner's badge stays its
/// editor, beside the moderator's stamp.
#[tokio::test]
async fn should_keep_the_editor_through_a_moderators_change() {
    let platform_version = PlatformVersion::latest();
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        platform_version,
        |contract| add_document_type(contract, SHARED_BADGE, shared_badge_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (badge, create) = setup
        .create_document_of_type_with(&setup.user, SHARED_BADGE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));

    let mut retitled = badge.clone();
    retitled.set("title", Value::Text("second".to_string()));
    retitled.increment_revision().expect("expected a revision");
    let retitle = BatchTransition::new_document_replacement_transition_from_document(
        retitled,
        setup
            .contract
            .document_type_for_name(SHARED_BADGE)
            .expect("expected the badge type"),
        &setup.stranger.key,
        setup.stranger.contract_nonce(),
        0,
        None,
        &setup.stranger.signer,
        platform_version,
        Some(StateTransitionCreationOptions {
            signer_identity_id: Some(setup.stranger.id()),
            ..Default::default()
        }),
    )
    .await
    .expect("expected the replacement");
    assert_success(&setup.process(&retitle, &transaction));
    let edited = setup
        .stored_document(SHARED_BADGE, badge.id(), Some(&transaction))
        .expect("expected the badge");
    assert_eq!(edited.owner_id(), setup.user.id());
    assert_eq!(edited.editor_id(), Some(setup.stranger.id()));

    let raise = setup
        .moderate(
            &setup.moderator,
            change_action(SHARED_BADGE, badge.id(), platform_value!({ "level": 2u64 })),
        )
        .await;
    assert_success(&setup.process(&raise, &transaction));
    let raised = setup
        .stored_document(SHARED_BADGE, badge.id(), Some(&transaction))
        .expect("expected the badge");
    assert_eq!(raised.moderated_by(), Some(setup.moderator.id()));
    assert_eq!(
        raised.editor_id(),
        Some(setup.stranger.id()),
        "the moderator's change keeps the editor"
    );
}

const SCORED_BADGE: &str = "scoredBadge";

/// A badge whose title anyone may change, by document permissions (protocol version 16), and
/// whose `score`, a float, moderators write.
fn scored_badge_schema() -> Value {
    platform_value!({
        "type": "object",
        "documentsMutable": true,
        "moderatorAbilities": { "changeFields": ["score"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "score": { "type": "number", "position": 1 },
        },
        "required": ["title"],
        "additionalProperties": false,
        "permissions": {
            "anyoneWrites": { "roles": "$authenticated", "actions": ["create"], "fields": ["title"] },
            "anyoneRetitles": { "roles": "$authenticated", "actions": ["replace"], "fields": ["title"] },
        },
    })
}

/// A scored badge by `actor` titled "first", with `score` when given
async fn create_scored_badge(
    setup: &Setup,
    actor: &Actor,
    score: Option<f64>,
) -> (Document, StateTransition) {
    setup
        .create_document_of_type_with(actor, SCORED_BADGE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
            if let Some(score) = score {
                properties.insert("score".to_string(), Value::Float(score));
            }
        })
        .await
}

/// On a type with permissions a replace changing a moderators' float from zero to negative
/// zero, which the document stores apart, writes that field: the moderator who owns the badge
/// writes it as a moderator and is stamped, and an owner who does not moderate is refused by
/// moderation, as for any other change of the field.
#[tokio::test]
async fn should_judge_a_change_to_negative_zero_of_a_moderators_field_as_a_write_of_it() {
    let platform_version = PlatformVersion::latest();
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        platform_version,
        |contract| add_document_type(contract, SCORED_BADGE, scored_badge_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();

    let (own, create) = create_scored_badge(&setup, &setup.moderator, Some(0.0)).await;
    assert_success(&setup.process_at(&create, BLOCK_TIME_MS + 1_000, &transaction));
    let mut negated = setup
        .stored_document(SCORED_BADGE, own.id(), Some(&transaction))
        .expect("expected the badge");
    negated.set("score", Value::Float(-0.0));
    negated.increment_revision().expect("expected a revision");
    let replace = replacement_of(&setup, &setup.moderator, SCORED_BADGE, negated).await;
    assert_success(&setup.process_at(&replace, BLOCK_TIME_MS + 2_000, &transaction));
    let written = setup
        .stored_document(SCORED_BADGE, own.id(), Some(&transaction))
        .expect("expected the badge");
    assert!(
        matches!(written.get("score"), Some(Value::Float(score)) if score.is_sign_negative()),
        "expected the negative zero stored, got {:?}",
        written.get("score")
    );
    assert_eq!(written.moderated_at(), Some(BLOCK_TIME_MS + 2_000));
    assert_eq!(written.moderated_by(), Some(setup.moderator.id()));

    // The moderators wrote the user's score; the user, who does not moderate, may not negate it
    let (theirs, create) = create_scored_badge(&setup, &setup.user, None).await;
    assert_success(&setup.process(&create, &transaction));
    let set_zero = setup
        .moderate(
            &setup.moderator,
            change_action(SCORED_BADGE, theirs.id(), platform_value!({ "score": 0.0 })),
        )
        .await;
    assert_success(&setup.process(&set_zero, &transaction));
    let mut negated = setup
        .stored_document(SCORED_BADGE, theirs.id(), Some(&transaction))
        .expect("expected the badge");
    negated.set("score", Value::Float(-0.0));
    negated.increment_revision().expect("expected a revision");
    let replace = replacement_of(&setup, &setup.user, SCORED_BADGE, negated).await;
    assert_paid_with_code(
        &setup.process(&replace, &transaction),
        DOCUMENT_MODERATOR_FIELD_NOT_WRITABLE,
    );
}

/// At protocol version 15, which parses no rule reading the actor, a moderator's change is
/// judged by the rules reading what it changes as before: one breaking `levelNeverDrops` is
/// refused, one keeping it passes.
#[tokio::test]
async fn should_judge_a_moderators_change_by_the_rules_reading_what_it_changes_at_protocol_version_15(
) {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::get(15).expect("expected protocol version 15"),
        |contract| add_document_type(contract, BADGE, badge_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (badge, create) = setup
        .create_document_of_type_with(&setup.user, BADGE, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));
    let set = setup
        .moderate(
            &setup.moderator,
            change_action(BADGE, badge.id(), platform_value!({ "level": 3u64 })),
        )
        .await;
    assert_success(&setup.process(&set, &transaction));

    let drop = setup
        .moderate(
            &setup.moderator,
            change_action(BADGE, badge.id(), platform_value!({ "level": 1u64 })),
        )
        .await;
    assert_paid_with_code(
        &setup.process(&drop, &transaction),
        DOCUMENT_PROPERTY_CONSTRAINT_VIOLATED,
    );
    let raise = setup
        .moderate(
            &setup.moderator,
            change_action(BADGE, badge.id(), platform_value!({ "level": 4u64 })),
        )
        .await;
    assert_success(&setup.process(&raise, &transaction));
}

const SEAL: &str = "seal";

/// A seal whose `mark`, a byte array, only moderators write
fn seal_schema() -> Value {
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "changeFields": ["mark"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "mark": { "type": "array", "byteArray": true, "maxItems": 16, "position": 1 },
        },
        "required": ["title"],
        "additionalProperties": false,
    })
}

/// A list of integers that are not bytes (`Value::U64`) passes the schema check, which reads
/// the JSON form, and the document serializer does not read it. Document validation refuses it
/// from protocol version 15, and the mempool gives that refusal, so the change is refused
/// unpaid: nobody is charged and a block holding it is rejected.
#[tokio::test]
async fn should_refuse_unpaid_a_moderator_change_writing_a_byte_array_of_integers_that_are_not_bytes(
) {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::latest(),
        |contract| add_document_type(contract, SEAL, seal_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (seal, create_seal) = setup
        .create_document_of_type_with(&setup.user, SEAL, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create_seal, &transaction));
    setup.commit(transaction);

    let moderator_balance = setup.balance(setup.moderator.id(), None);
    let not_bytes = setup
        .moderate(
            &setup.moderator,
            change_action(
                SEAL,
                seal.id(),
                platform_value!({ "mark": [Value::U64(1), Value::U64(2)] }),
            ),
        )
        .await;
    let errors = setup.check_tx(&not_bytes);
    assert!(
        matches!(
            errors.as_slice(),
            [ConsensusError::BasicError(BasicError::JsonSchemaError(error))]
                if error.keyword() == "byteArray" && error.instance_path() == "/mark/0"
        ),
        "{errors:?}"
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_unpaid_with_code(&setup.process(&not_bytes, &transaction), JSON_SCHEMA);
    setup.commit(transaction);
    assert_eq!(setup.balance(setup.moderator.id(), None), moderator_balance);

    // A member out of byte range is a schema violation, paid as every other refusal is
    let out_of_range = setup
        .moderate(
            &setup.moderator,
            change_action(
                SEAL,
                seal.id(),
                platform_value!({ "mark": [Value::U64(300)] }),
            ),
        )
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_paid_with_code(&setup.process(&out_of_range, &transaction), JSON_SCHEMA);
    setup.commit(transaction);

    // Written as bytes, the change is stored
    let bytes = setup
        .moderate(
            &setup.moderator,
            change_action(
                SEAL,
                seal.id(),
                platform_value!({ "mark": Value::Bytes(vec![1, 2]) }),
            ),
        )
        .await;
    assert!(setup.check_tx(&bytes).is_empty());
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&bytes, &transaction));
    assert_eq!(
        setup
            .stored_document(SEAL, seal.id(), Some(&transaction))
            .expect("expected the seal to stay")
            .get("mark"),
        Some(&Value::Bytes(vec![1, 2]))
    );
}

/// Protocol version 14 is unchanged: document validation passes the list and writing the
/// document fails, an internal error rather than a consensus error. A block holding the change
/// is rejected there too, so refusing it unpaid from protocol version 15 leaves blocks as they
/// were.
#[tokio::test]
async fn should_keep_handling_a_moderator_change_writing_such_a_byte_array_as_before_at_protocol_version_14(
) {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        PlatformVersion::get(14).expect("expected protocol version 14"),
        |contract| add_document_type(contract, SEAL, seal_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (seal, create_seal) = setup
        .create_document_of_type_with(&setup.user, SEAL, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create_seal, &transaction));
    setup.commit(transaction);

    let not_bytes = setup
        .moderate(
            &setup.moderator,
            change_action(
                SEAL,
                seal.id(),
                platform_value!({ "mark": [Value::U64(1), Value::U64(2)] }),
            ),
        )
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let execution = setup.process(&not_bytes, &transaction);
    assert!(
        matches!(execution, StateTransitionExecutionResult::InternalError(..)),
        "expected the change to end as an internal error at protocol version 14, got \
         {execution:?}"
    );
}

const VERDICT: &str = "verdict";
const DOCUMENT_PATTERN_MATCH_FEE_LIMIT_EXCEEDED: u32 = 10436;
/// 3 steps and a class: 100 + 3 * 8 + 8 credits for a byte of text.
const LOWERCASE_BYTE: u64 = 132;

/// A verdict whose three texts only moderators write: `checked` against a small pattern,
/// `free` against none, and `ruling` against a pattern of 800 copies of an optional class,
/// 25,732 credits for a byte of text.
fn verdict_schema() -> Value {
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "changeFields": ["checked", "free", "ruling"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "checked": {
                "type": "string", "pattern": "^[a-z]*$", "maxLength": 2000, "position": 1,
            },
            "free": { "type": "string", "maxLength": 2000, "position": 2 },
            "ruling": {
                "type": "string",
                "pattern": "^[a-z]*(?:[a-z]?){800}$",
                "maxLength": 5120,
                "position": 3,
            },
        },
        "required": ["title"],
        "additionalProperties": false,
    })
}

/// A contract with verdicts at `platform_version`, a verdict by its user, and the
/// transaction it was created in.
async fn setup_with_a_verdict(platform_version: &PlatformVersion) -> (Setup, Document) {
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        platform_version,
        |contract| add_document_type(contract, VERDICT, verdict_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (verdict, create) = setup
        .create_document_of_type_with(&setup.user, VERDICT, |document| {
            let properties = document.properties_mut();
            properties.clear();
            properties.insert("title".to_string(), Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));
    setup
        .platform
        .drive
        .grove
        .commit_transaction(transaction)
        .unwrap()
        .expect("expected to commit the verdict");
    (setup, verdict)
}

/// What a moderator's change of a new verdict to these two texts is charged, on a platform
/// of its own: the same state every time.
async fn verdict_change_fees(checked: &str, free: &str) -> FeeResult {
    let (setup, verdict) = setup_with_a_verdict(PlatformVersion::latest()).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let change = setup
        .moderate(
            &setup.moderator,
            change_action(
                VERDICT,
                verdict.id(),
                platform_value!({ "checked": checked, "free": free }),
            ),
        )
        .await;
    match setup.process(&change, &transaction) {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => fee_result,
        other => panic!("expected a successful execution, got {other:?}"),
    }
}

/// A moderator's change has the changed document checked against its type, so it pays for
/// the texts that are matched against a pattern: two changes writing the same two texts the
/// other way round store the same bytes, and differ by the bytes matched.
#[tokio::test]
async fn should_charge_a_moderators_change_for_the_bytes_it_has_matched_against_a_pattern() {
    let long = "a".repeat(1500);
    let long_checked = verdict_change_fees(&long, "b").await;
    let short_checked = verdict_change_fees("b", &long).await;
    assert_eq!(long_checked.storage_fee, short_checked.storage_fee);
    assert_eq!(
        long_checked.processing_fee - short_checked.processing_fee,
        1499 * LOWERCASE_BYTE
    );
}

/// A change whose text would be charged more than one transition may be is refused, in
/// check tx and in a block, where the moderator pays for the refusal: nothing is matched.
#[tokio::test]
async fn should_refuse_a_moderators_change_charged_more_than_the_pattern_match_limit() {
    let (setup, verdict) = setup_with_a_verdict(PlatformVersion::latest()).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let ruling = "a".repeat(5120);
    let change = setup
        .moderate(
            &setup.moderator,
            change_action(VERDICT, verdict.id(), platform_value!({ "ruling": ruling })),
        )
        .await;
    assert!(setup
        .check_tx(&change)
        .iter()
        .any(|error| error.code() == DOCUMENT_PATTERN_MATCH_FEE_LIMIT_EXCEEDED));
    assert_paid_with_code(
        &setup.process(&change, &transaction),
        DOCUMENT_PATTERN_MATCH_FEE_LIMIT_EXCEEDED,
    );
}

/// The generation is edited in place, and protocol version 15 runs it too: there the dpp
/// method counts nothing, so the same change is neither charged for its matching nor
/// refused for it, and goes through as before.
#[tokio::test]
async fn should_not_hold_a_moderators_change_to_the_pattern_match_limit_at_protocol_version_15() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let (setup, verdict) = setup_with_a_verdict(platform_version).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let ruling = "a".repeat(5120);
    let change = setup
        .moderate(
            &setup.moderator,
            change_action(VERDICT, verdict.id(), platform_value!({ "ruling": ruling })),
        )
        .await;
    let StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } =
        setup.process(&change, &transaction)
    else {
        panic!("expected the change to go through at protocol version 15");
    };
    // The text alone would be charged 132,000,000 credits
    assert!(fee_result.processing_fee < 50_000_000);
}

/// A docket whose two lists of labels only moderators write, and whose rule looks through
/// `ruled` once, and never through `free`.
fn docket_schema() -> Value {
    let labels = |position: u32| {
        platform_value!({
            "type": "array",
            "maxItems": 64,
            "items": { "type": "string", "maxLength": 4 },
            "position": position,
        })
    };
    platform_value!({
        "type": "object",
        "moderatorAbilities": { "changeFields": ["ruled", "free"] },
        "properties": {
            "title": { "type": "string", "minLength": 1, "maxLength": 50, "position": 0 },
            "ruled": labels(1),
            "free": labels(2),
        },
        "required": ["title"],
        "propertyConstraints": {
            "plain": { "not": { "contains": ["ruled", { "const": "used" }] } }
        },
        "additionalProperties": false,
    })
}

/// What a moderator's change of a new docket to lists of these many labels is charged.
async fn docket_change_fees(
    platform_version: &PlatformVersion,
    ruled: usize,
    free: usize,
) -> FeeResult {
    const DOCKET: &str = "docket";
    let setup = Setup::new_at_with(
        Some(moderators_without_lists()),
        platform_version,
        |contract| add_document_type(contract, DOCKET, docket_schema()),
    )
    .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let (docket, create) = setup
        .create_document_of_type_with(&setup.user, DOCKET, |document| {
            document.properties_mut().clear();
            document.set("title", Value::Text("first".to_string()));
        })
        .await;
    assert_success(&setup.process(&create, &transaction));
    let labels = |count: usize| {
        Value::Array(
            (0..count)
                .map(|label| Value::Text(format!("{label:04}")))
                .collect(),
        )
    };
    let change = setup
        .moderate(
            &setup.moderator,
            change_action(
                DOCKET,
                docket.id(),
                platform_value!({ "ruled": labels(ruled), "free": labels(free) }),
            ),
        )
        .await;
    match setup.process(&change, &transaction) {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => fee_result,
        other => panic!("expected a successful execution, got {other:?}"),
    }
}

/// A moderator's change is charged for the list elements the rules reading what it changes look
/// through: two changes writing the same two lists the other way round differ by the elements
/// of the list the rule looks in, once. Nothing is charged at protocol version 15.
#[tokio::test]
async fn should_charge_a_moderators_change_for_the_list_elements_its_rules_look_through() {
    let latest = PlatformVersion::latest();
    let element = latest
        .fee_version
        .document_validation
        .rule_list_credits_per_element;
    let ruled = docket_change_fees(latest, 60, 3).await;
    let free = docket_change_fees(latest, 3, 60).await;
    assert_eq!(ruled.storage_fee, free.storage_fee);
    assert_eq!(ruled.processing_fee - free.processing_fee, 57 * element);

    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    assert_eq!(
        docket_change_fees(version_15, 60, 3).await,
        docket_change_fees(version_15, 3, 60).await
    );
}
