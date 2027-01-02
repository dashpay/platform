//! Who pays for the storage of what a contract writes: the call, unless the code has the contract pay.

use super::jobs::JOB_FEE;
use super::*;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::smart_contract::abi::context::Asset;
use dpp::smart_contract::abi::host::{ContractCall, JobRequest, Payment, Recipient};
use dpp::smart_contract::abi::value::{Properties, Value};
use dpp::smart_contract::abi::Id;

const FUNDS: Credits = 1_000_000_000;
const JOBS: &str = "jobs";

const TOO_LITTLE: ContractCallFailure = ContractCallFailure::Request {
    refusal: ContractRequestRefusal::BalanceTooLow,
};

fn text(text: &str) -> Properties {
    [("text".to_string(), Value::Text(text.to_string()))]
        .into_iter()
        .collect()
}

fn create(document_type: &str, storage_payer: StoragePayer) -> HostRequest {
    HostRequest::CreateDocument {
        document_type: document_type.to_string(),
        properties: text("mine"),
        storage_payer,
    }
}

fn replace(document_type: &str, id: Id, storage_payer: StoragePayer) -> HostRequest {
    HostRequest::ReplaceDocument {
        document_type: document_type.to_string(),
        id,
        revision: None,
        properties: text("ours"),
        storage_payer,
    }
}

fn delete(id: Id) -> HostRequest {
    HostRequest::DeleteDocument {
        document_type: NOTE.to_string(),
        id,
    }
}

/// What one request cost, or brought if it is negative.
struct Price {
    answer: HostResponse,
    fee: i128,
    storage_fee: u64,
    to_the_user: i128,
    to_the_bucket: i128,
}

impl Price {
    fn id(&self) -> Id {
        match self.answer {
            HostResponse::Id(id) => id,
            ref other => panic!("expected the id of a document, got {other:?}"),
        }
    }
}

impl World {
    async fn price_of(&self, request: HostRequest) -> Price {
        let held = || [self.balance(&self.user), self.bucket(MAIN)].map(i128::from);
        let before = held();
        let call = self.call(run(&[Step::Ask(request), Step::Return])).await;
        let after = held();
        let fees = call.fees();
        Price {
            answer: call.returned(),
            fee: i128::from(fees.storage_fee)
                + i128::from(fees.processing_fee)
                + i128::from(fees.archive_fee),
            storage_fee: fees.storage_fee,
            to_the_user: before[0] - after[0],
            to_the_bucket: before[1] - after[1],
        }
    }

    /// Creates a document of the type for each payer, the second for the contract.
    async fn create_for_both(&self, document_type: &str) -> [Price; 2] {
        let by_call = self
            .price_of(create(document_type, StoragePayer::Call))
            .await;
        let by_contract = self
            .price_of(create(document_type, StoragePayer::Contract))
            .await;
        for price in [&by_call, &by_contract] {
            assert_eq!(price.to_the_user + price.to_the_bucket, price.fee);
        }
        assert_eq!(by_call.storage_fee, by_contract.storage_fee);
        assert_eq!(by_call.to_the_bucket, 0);
        assert!(by_contract.to_the_bucket > 0);
        [by_call, by_contract]
    }

    async fn give_a_note_away(&self) {
        let id = self
            .price_of(create(NOTE, StoragePayer::Contract))
            .await
            .id();
        let give = HostRequest::TransferDocument {
            document_type: NOTE.to_string(),
            id,
            recipient: self.user.id().to_buffer(),
            storage_payer: StoragePayer::Contract,
        };
        assert_eq!(self.ask(give).await, HostResponse::Done);
    }
}

#[tokio::test]
async fn should_pay_for_storage_out_of_the_main_bucket_and_be_refunded_there() {
    let world = World::new().await;
    world.fund(FUNDS).await;
    world.ask(create(NOTE, StoragePayer::Call)).await;

    let [by_call, by_contract] = world.create_for_both(NOTE).await;
    let storage = by_contract.to_the_bucket;
    let first = world.price_of(delete(by_call.id())).await;
    let second = world.price_of(delete(by_contract.id())).await;
    assert_eq!(first.to_the_bucket, 0);
    let refund = -second.to_the_bucket;
    assert!(
        storage / 2 < refund && refund <= storage,
        "{refund} of {storage}"
    );
    assert!(second.to_the_user - first.to_the_user > storage / 2);
}

#[tokio::test]
async fn should_refund_whoever_paid_before_when_the_payer_changes() {
    let world = World::new().await;
    world.fund(FUNDS).await;
    let created = world.price_of(create(NOTE, StoragePayer::Call)).await;
    let id = created.id();

    let taken_over = world
        .price_of(replace(NOTE, id, StoragePayer::Contract))
        .await;
    let storage = taken_over.to_the_bucket;
    let kept = world
        .price_of(replace(NOTE, id, StoragePayer::Contract))
        .await;
    assert_eq!(kept.to_the_bucket, 0);
    let refund = kept.to_the_user - taken_over.to_the_user;
    assert!(
        storage / 2 < refund && refund <= storage,
        "{refund} of {storage}"
    );

    let handed_back = world.price_of(replace(NOTE, id, StoragePayer::Call)).await;
    let refund = -handed_back.to_the_bucket;
    assert!(
        storage / 2 < refund && refund <= storage,
        "{refund} of {storage}"
    );
    assert!(handed_back.to_the_user - kept.to_the_user > storage);
}

/// Such a type has a reference to the current revision where others have the document. The
/// reference changes hands with each revision, and the revisions before stay with who paid for them.
#[tokio::test]
async fn should_refund_whoever_paid_before_for_a_document_that_keeps_its_history() {
    let world = World::new().await;
    world.fund(FUNDS).await;
    let created = world.price_of(create(WARE, StoragePayer::Contract)).await;
    let id = created.id();

    let handed_over = world.price_of(replace(WARE, id, StoragePayer::Call)).await;
    assert!(
        handed_over.to_the_bucket < 0,
        "{}",
        handed_over.to_the_bucket
    );

    let taken_back = world
        .price_of(replace(WARE, id, StoragePayer::Contract))
        .await;
    let kept = world
        .price_of(replace(WARE, id, StoragePayer::Contract))
        .await;
    let (reference_and_revision, revision) = (taken_back.to_the_bucket, kept.to_the_bucket);
    assert!(
        reference_and_revision > revision && revision > 0,
        "{reference_and_revision} {revision}"
    );
    assert!(taken_back.to_the_user < kept.to_the_user);
}

#[tokio::test]
async fn should_undo_the_call_if_the_main_bucket_holds_too_little() {
    let world = World::new().await;
    world.fund(1_000).await;
    let both = [StoragePayer::Call, StoragePayer::Contract];
    let steps = both.map(|storage_payer| Step::Ask(create(NOTE, storage_payer)));
    assert_eq!(world.call(run(&steps)).await.failure(), TOO_LITTLE);
    assert_eq!(world.stored(NOTE), vec![]);
    assert_eq!(world.bucket(MAIN), 1_000);

    world.fund(FUNDS).await;
    let steps = [
        Step::Ask(create(NOTE, StoragePayer::Contract)),
        Step::Reject,
    ];
    world.call(run(&steps)).await.failure();
    assert_eq!(world.stored(NOTE), vec![]);
    assert_eq!(world.bucket(MAIN), FUNDS + 1_000);
}

#[tokio::test]
async fn should_be_refunded_for_a_document_it_gave_away() {
    let world = World::new().await;
    world.fund(FUNDS).await;

    world.give_a_note_away().await;
    let [note] = world.stored(NOTE).try_into().expect("expected one note");
    assert_eq!(note.owner_id(), world.user.id());
    let before = world.bucket(MAIN);
    world.succeed(vec![world.delete_note(note).await]);
    let deleted = world.bucket(MAIN) - before;
    assert!(deleted > 0);

    world.give_a_note_away().await;
    let [mut note] = world.stored(NOTE).try_into().expect("expected one note");
    note.set_revision(note.revision().map(|revision| revision + 1));
    let before = [world.bucket(MAIN), world.balance(&world.user)];
    world.succeed(vec![world.replace_note(note).await]);
    assert_eq!(world.bucket(MAIN) - before[0], deleted);
    assert!(before[1] - world.balance(&world.user) > deleted);
}

#[tokio::test]
async fn should_have_each_contract_pay_for_what_it_writes_itself() {
    let mut world = World::new().await;
    let other_id = world.add_contract().await;
    let first_id = world.id();
    world.fund(FUNDS).await;
    let inner = |storage_payer| {
        HostRequest::CallContract(ContractCall {
            contract_id: other_id.to_buffer(),
            method: RUN.to_string(),
            arguments: script(&[Step::Ask(create(NOTE, storage_payer))]).to_vec(),
            bucket: MAIN.to_string(),
            deposits: vec![],
            rights: vec![],
        })
    };
    let call = world
        .call(run(&[Step::Ask(inner(StoragePayer::Contract))]))
        .await;
    assert_eq!(call.failure(), TOO_LITTLE);

    world.turn_to(other_id);
    world.fund(FUNDS).await;
    world.turn_to(first_id);
    let price = world.price_of(inner(StoragePayer::Contract)).await;
    assert_eq!(price.to_the_bucket, 0);
    world.turn_to(other_id);
    assert!(world.bucket(MAIN) < FUNDS);
}

#[tokio::test]
async fn should_not_take_the_storage_a_contract_pays_for_from_the_fee_of_a_job() {
    let world = World::new().await;
    world.fund(2 * JOB_FEE).await;
    let to_the_jobs = HostRequest::Pay {
        bucket: MAIN.to_string(),
        asset: Asset::Credits,
        payments: vec![Payment {
            recipient: Recipient::Contract {
                contract_id: world.id().to_buffer(),
                bucket: JOBS.to_string(),
            },
            amount: 2 * JOB_FEE,
        }],
    };
    assert_eq!(world.ask(to_the_jobs).await, HostResponse::Done);
    let run_job = async || {
        let job = JobRequest {
            payer_bucket: JOBS.to_string(),
            ..world.job(&[Step::Ask(create(NOTE, StoragePayer::Contract))])
        };
        let due_at_ms = job.first_run_ms;
        let job_id = world.schedule(job).await;
        world.block_at(due_at_ms);
        let receipt = world.job_receipt(job_id, 0, 1).expect("expected a receipt");
        receipt.v0().outcome.clone()
    };

    let failure = ContractCallOutcome::Failed {
        failure: TOO_LITTLE,
    };
    assert_eq!(run_job().await, failure);

    world.fund(FUNDS).await;
    let outcome = run_job().await;
    assert!(
        matches!(outcome, ContractCallOutcome::Succeeded { .. }),
        "{outcome:?}"
    );
    assert_eq!(world.stored(NOTE).len(), 1);
    assert!(world.bucket(MAIN) < FUNDS);
    assert!(world.bucket(JOBS) > 0);
}

#[tokio::test]
async fn should_pay_for_what_is_stored_for_a_time() {
    let world = World::new().await;
    world.fund(FUNDS).await;
    world.create_for_both(REMINDER).await;
    let held = world.bucket(MAIN);
    world.pass(2 * HOUR_MS);
    world.expire_documents();
    assert_eq!(world.stored(REMINDER), vec![]);
    assert_eq!(world.bucket(MAIN), held);
}
