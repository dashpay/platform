//! Who is given back what the storage of a deleted document cost.

use super::documents::{create, score};
use super::jobs::{note, JOB_FEE};
use super::*;
use dpp::document::{Document, DocumentV0, DocumentV0Getters};
use dpp::platform_value::Value;
use dpp::smart_contract::abi::host::JobRequest;
use dpp::smart_contract::network_action::ContractNetworkAction;
use dpp::smart_contract::poll::ContractPollOutcome;
use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
use drive::query::DriveDocumentQuery;
use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
use drive::util::object_size_info::OwnedDocumentInfo;
use drive::util::storage_flags::StorageFlags;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// Before protocol version 16 a document could be transferred to an id nobody registered.
const UNREGISTERED: Identifier = Identifier::new([42; 32]);

/// Enough for a transfer as well, which leaves a record in the history of transfers.
const RUN_FEE: Credits = 3 * JOB_FEE;

impl World {
    /// Stores a document for which `payer_id` paid.
    fn store_paid_by(
        &self,
        payer_id: Identifier,
        document_type: &str,
        id: [u8; 32],
        owner_id: Identifier,
        properties: BTreeMap<String, Value>,
    ) {
        let document = Document::V0(DocumentV0 {
            id: Identifier::new(id),
            owner_id,
            properties,
            revision: Some(1),
            ..Default::default()
        });
        let flags = StorageFlags::new_single_epoch(0, Some(payer_id.to_buffer()));
        self.platform
            .drive
            .add_document(
                OwnedDocumentInfo {
                    document_info: DocumentRefInfo((&document, Some(Cow::Owned(flags)))),
                    owner_id: Some(owner_id.to_buffer()),
                },
                self.id(),
                document_type,
                false,
                &BlockInfo::default(),
                true,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to store a document");
    }

    fn store_score_paid_by(&self, payer_id: Identifier, id: [u8; 32]) {
        let properties = BTreeMap::from([
            ("player".to_string(), Value::Identifier([1; 32])),
            ("points".to_string(), Value::U64(5)),
        ]);
        self.store_paid_by(payer_id, SCORE, id, self.id(), properties);
    }

    /// Schedules a call for which the contract pays, and runs it.
    async fn run_job(&self, steps: &[Step]) {
        let job = JobRequest {
            max_fee: RUN_FEE,
            ..self.job(steps)
        };
        let due_at_ms = job.first_run_ms;
        let job_id = self.schedule(job).await;
        self.block_at(due_at_ms);
        let receipt = self.job_receipt(job_id, 0, 1).expect("expected a receipt");
        assert!(
            matches!(receipt.v0().outcome, ContractCallOutcome::Succeeded { .. }),
            "{receipt:?}"
        );
    }

    pub(super) fn stored(&self, document_type: &str) -> Vec<Document> {
        let platform_version = PlatformVersion::latest();
        let query = format!("select * from {document_type}");
        let query =
            DriveDocumentQuery::from_sql_expr(&query, &self.contract, None, platform_version)
                .expect("expected a query");
        self.platform
            .drive
            .query_documents(
                query,
                None,
                false,
                None,
                Some(platform_version.protocol_version),
            )
            .expect("expected to query documents")
            .documents_owned()
    }
}

fn delete_score(id: [u8; 32]) -> HostRequest {
    HostRequest::DeleteDocument {
        document_type: SCORE.to_string(),
        id,
    }
}

/// Nobody signed a scheduled call or a wipe, so neither can fail for want of somebody to refund.
#[tokio::test]
async fn should_leave_a_refund_nobody_can_be_paid_in_the_pools() {
    let mut world = World::new().await;
    let wiped_id = world.add_contract().await;
    let contract_id = world.id();
    world.turn_to(wiped_id);
    assert_eq!(
        world.carry_out(ContractNetworkAction::Wipe).await,
        ContractPollOutcome::Applied
    );
    world.turn_to(contract_id);
    world.fund(2 * RUN_FEE).await;

    for (index, payer_id) in [UNREGISTERED, wiped_id].into_iter().enumerate() {
        let index = index as u8 * 10;
        let [by_call, by_job, by_wipe, by_user] = [1, 2, 3, 4].map(|id| [index + id; 32]);
        let text = BTreeMap::from([("text".to_string(), Value::Text("old".to_string()))]);
        world.store_score_paid_by(payer_id, by_call);
        world.store_score_paid_by(payer_id, by_job);
        assert_eq!(world.ask(delete_score(by_call)).await, HostResponse::Done);

        world.run_job(&[Step::Ask(delete_score(by_job))]).await;

        world.store_paid_by(payer_id, NOTE, by_user, world.user.id(), text.clone());
        let notes = world.stored(NOTE);
        let note = notes.into_iter().find(|note| note.id() == by_user);
        let delete = world.delete_note(note.expect("expected the note")).await;
        world.succeed(vec![delete]);

        world.store_paid_by(payer_id, NOTE, by_wipe, payer_id, text);
    }
    assert_eq!(world.stored(SCORE), vec![]);
    assert_eq!(world.stored(NOTE).len(), 2);

    assert_eq!(
        world.carry_out(ContractNetworkAction::Wipe).await,
        ContractPollOutcome::Applied
    );
    for _ in 0..10 {
        world.block(vec![]);
    }
    assert_eq!(world.stored(NOTE), vec![]);
    let balance = world
        .platform
        .drive
        .fetch_identity_balance(UNREGISTERED.to_buffer(), None, PlatformVersion::latest())
        .expect("expected to read a balance");
    assert_eq!(balance, None);
    world.turn_to(wiped_id);
    assert_eq!(world.bucket(MAIN), 0);
}

/// A contract pays for what its scheduled calls store, so it is refunded like an identity,
/// whether its own code deletes that or a user does.
#[tokio::test]
async fn should_refund_a_contract_into_its_main_bucket() {
    let world = World::new().await;
    world.fund(2 * RUN_FEE).await;
    let score = HostRequest::CreateDocument {
        document_type: SCORE.to_string(),
        properties: [
            (
                "player".to_string(),
                dpp::smart_contract::abi::value::Value::Identifier([1; 32]),
            ),
            (
                "points".to_string(),
                dpp::smart_contract::abi::value::Value::U64(5),
            ),
        ]
        .into_iter()
        .collect(),
    };
    world
        .run_job(&[Step::Ask(score), Step::Ask(note("mine"))])
        .await;

    let held = world.bucket(MAIN);
    let [score] = world.stored(SCORE).try_into().expect("expected one score");
    let delete = delete_score(score.id().to_buffer());
    assert_eq!(world.ask(delete).await, HostResponse::Done);
    let after_a_call = world.bucket(MAIN);
    assert!(after_a_call > held, "{after_a_call} after {held}");

    let [note] = world.stored(NOTE).try_into().expect("expected one note");
    let give = HostRequest::TransferDocument {
        document_type: NOTE.to_string(),
        id: note.id().to_buffer(),
        recipient: world.user.id().to_buffer(),
    };
    world.run_job(&[Step::Ask(give)]).await;
    let held = world.bucket(MAIN);
    let [note] = world.stored(NOTE).try_into().expect("expected one note");
    assert_eq!(note.owner_id(), world.user.id());
    world.succeed(vec![world.delete_note(note).await]);
    let after_a_transition = world.bucket(MAIN);
    assert!(
        after_a_transition > held,
        "{after_a_transition} after {held}"
    );
}

/// Writing a document again takes its storage over from who paid for it. That one is paid back
/// then, and whoever writes pays for all of it. What the index needs for the player belongs to
/// neither: it stays for the document that is there from the start.
#[tokio::test]
async fn should_refund_who_paid_when_somebody_else_writes_the_document_again() {
    let world = World::new().await;
    let gain_of_owner = async |request| {
        let before = world.balance(&world.owner);
        assert_eq!(world.ask(request).await, HostResponse::Done);
        world.balance(&world.owner) - before
    };
    assert!(matches!(
        world.ask(create([1; 32], 5)).await,
        HostResponse::Id(_)
    ));
    let mut paid_by_owner = vec![];
    for points in [5, 5] {
        let call = run(&[Step::Ask(create([1; 32], points)), Step::Return]);
        match world.call_as(&world.owner, call).await.returned() {
            HostResponse::Id(id) => paid_by_owner.push(id),
            other => panic!("expected the id of a document, got {other:?}"),
        }
    }
    let for_the_whole_document = gain_of_owner(delete_score(paid_by_owner[0])).await;
    assert!(for_the_whole_document > 0);

    let id = paid_by_owner[1];
    let when_written = gain_of_owner(HostRequest::ReplaceDocument {
        document_type: SCORE.to_string(),
        id,
        revision: None,
        properties: score([1; 32], 6),
    })
    .await;
    assert!(
        when_written > for_the_whole_document / 2,
        "{when_written} of {for_the_whole_document}"
    );
    assert_eq!(gain_of_owner(delete_score(id)).await, 0);
}
