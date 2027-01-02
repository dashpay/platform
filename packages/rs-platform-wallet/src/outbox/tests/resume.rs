//! The resume loop, giving up on an operation, and what a restart finds of
//! an operation that was killed at each of its stages.
//!
//! A kill is a copy of the host's rows taken at the stage: what the host
//! holds at that moment, with none of the clean-up a dropped future runs.
//! The restart is a new manager over the copy.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dash_async::WorkerStatus;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::outcome::TransitionOutcome;
use dashcore::Network;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use tempfile::TempDir;

use super::{
    asset_lock_attempt, attempt, dispatched, dispatched_on_asset_lock, further_probe, gate,
    out_point_gate, probe, stored, storing_probe, transition, ScriptedStore,
};
use crate::broadcast_outcome::test_sdks::sdk_refusing_connections;
use crate::changeset::PersistenceErrorKind;
use crate::error::PlatformWalletError;
use crate::events::{EventHandler, PlatformEventHandler, PlatformEventManager};
use crate::manager::WalletWorker;
use crate::outbox::crash_point::{Stage, CRASH_AT_VARIABLE, CRASH_LOG_PREFIX};
use crate::outbox::kind::{Attribution, OperationKind, Probe};
use crate::outbox::policy::ResumePolicy;
use crate::outbox::record::{
    DispatchState, IntentKey, LandedBy, OperationId, OperationState, OperationSummary,
};
use crate::outbox::resolve::{OutcomeSource, ResolveError};
use crate::outbox::row::{host_outbox_store, HostOutboxStore, MemoryRows};
use crate::outbox::store::OutboxStoreError;
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::outbox::store_contract::{CREATED_AT, WALLET};
use crate::outbox::Outbox;
use crate::test_support::persisters::RecordingPersister;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::{
    FailedAttempt, OperationRowStore, PendingOperationInfo, PendingOperationKind,
    PendingOperationStatus, PendingOperationStoreStatus, PlatformWalletManager,
};

const POLICY: ResumePolicy = ResumePolicy::DEFAULT;
const LANDED: OperationState = OperationState::Landed {
    height: 77,
    by: LandedBy::Hash,
};

/// The closed operations the handlers were told of.
#[derive(Default)]
struct ClosedEvents(Mutex<Vec<PendingOperationInfo>>);

impl ClosedEvents {
    fn seen(&self) -> Vec<PendingOperationInfo> {
        self.0.lock().expect("events").clone()
    }
}

impl EventHandler for ClosedEvents {}

impl PlatformEventHandler for ClosedEvents {
    fn on_pending_operation_resolved(&self, operation: &PendingOperationInfo) {
        self.0.lock().expect("events").push(operation.clone());
    }
}

/// Proved reads that answer what the test tells them to, and count how often
/// they were asked.
struct Reads {
    in_block: Option<(u64, u32)>,
    /// The one transition the block holds; any that is asked about when
    /// `None`.
    held: Option<[u8; 32]>,
    reads: AtomicUsize,
}

impl Reads {
    /// The transition is in no block and may still execute.
    fn still_possible() -> Self {
        Self {
            in_block: None,
            held: None,
            reads: AtomicUsize::new(0),
        }
    }

    /// A proved block at `height` holds the transition with result `code`.
    fn in_block(height: u64, code: u32) -> Self {
        Self {
            in_block: Some((height, code)),
            held: None,
            reads: AtomicUsize::new(0),
        }
    }

    /// As [`Self::in_block`], and the block holds only the transition whose
    /// hash is `held`.
    fn holding_only(held: [u8; 32], height: u64, code: u32) -> Self {
        Self {
            held: Some(held),
            ..Self::in_block(height, code)
        }
    }

    /// How many times the network was asked.
    fn count(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl OutcomeSource for Reads {
    async fn receipt(
        &self,
        raw: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .in_block
            .filter(|_| self.held.is_none_or(|held| held == raw.id()))
            .map(|(block_height, code)| VerifiedTransactionReceipt {
                block_height,
                code,
                gas_used: 0,
            }))
    }

    async fn outcome(&self, _: &StateTransition) -> Result<TransitionOutcome, dash_sdk::Error> {
        Ok(TransitionOutcome::StillPossible {
            checked_at_height: 10,
            anchors_recorded_at: None,
            until_height: None,
        })
    }
}

/// A manager with one wallet over `store`, its resume loop stopped so the
/// test runs the passes itself.
struct Fixture {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    wallet_id: WalletId,
    persister: Arc<RecordingPersister>,
    events: Arc<ClosedEvents>,
}

impl Fixture {
    async fn over(store: Arc<dyn OutboxStore>) -> Self {
        let persister = Arc::new(RecordingPersister::new());
        let events = Arc::new(ClosedEvents::default());
        let manager = Arc::new(PlatformWalletManager::with_pending_operation_store(
            Arc::new(
                dash_sdk::SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .build()
                    .expect("mock sdk"),
            ),
            Arc::clone(&persister),
            Arc::clone(&events) as Arc<dyn PlatformEventHandler>,
            store,
        ));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[42; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("a wallet");
        manager
            .pending_operations_resume()
            .stop_loop_for_test()
            .await;
        Self {
            wallet_id: wallet.wallet_id(),
            manager,
            wallet,
            persister,
            events,
        }
    }

    async fn in_memory() -> Self {
        Self::over(Arc::new(InMemoryOutboxStore::new())).await
    }

    fn store(&self) -> &dyn OutboxStore {
        &**self.wallet.outbox().store()
    }

    /// An operation of the wallet as a send that claimed its dispatch leaves
    /// it, last handed to the network at `CREATED_AT + 1`.
    fn dispatched(&self) -> OperationId {
        dispatched(
            self.store(),
            self.wallet_id,
            storing_probe(Attribution::Unknown),
        )
    }

    /// One pass of the resume loop at `now`.
    async fn pass(&self, reads: &Reads, now: u64) {
        assert!(
            self.manager
                .pending_operations_resume()
                .settle_at_from(reads, now)
                .await,
            "the pass was admitted"
        );
    }

    fn listed(&self) -> Vec<PendingOperationInfo> {
        self.manager
            .pending_operations(&self.wallet_id)
            .expect("listed")
    }

    fn gate_is_free(&self) -> bool {
        self.store()
            .gate_holder(self.wallet_id, &[gate(1)])
            .expect("holder")
            .is_none()
    }
}

/// When an operation recorded by [`Fixture::dispatched`] was last sent.
const SENT_AT: u64 = CREATED_AT + 1;

#[tokio::test(flavor = "multi_thread")]
async fn should_start_the_loop_with_the_first_wallet_and_join_it_at_shutdown() {
    let persister = Arc::new(RecordingPersister::new());
    let manager = PlatformWalletManager::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
        Arc::clone(&persister),
        Arc::new(ClosedEvents::default()),
    );
    assert!(!manager.pending_operations_resume().is_running());

    manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("a wallet");
    assert!(manager.pending_operations_resume().is_running());

    let report = manager.shutdown().await;

    assert_eq!(
        report.per_worker.get(&WalletWorker::PendingOperations),
        Some(&WorkerStatus::Ok),
        "{report:?}"
    );
    assert!(!manager.pending_operations_resume().is_running());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_look_at_once_for_what_an_earlier_process_sent_and_close_it() {
    let fixture = Fixture::in_memory().await;
    let id = fixture.dispatched();
    let stores = fixture.persister.stored().len();

    // Long after it was sent: the first pass after a restart.
    fixture
        .pass(&Reads::in_block(77, 0), SENT_AT + 86_400)
        .await;

    let record = stored(fixture.store(), id);
    assert_eq!(record.state, LANDED);
    assert!(record.applied && !record.is_open());
    assert!(fixture.gate_is_free());
    assert_eq!(fixture.persister.stored().len(), stores + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_tell_the_handlers_once_of_an_operation_it_closes() {
    let fixture = Fixture::in_memory().await;
    let id = fixture.dispatched();
    let reads = Reads::in_block(77, 0);

    fixture.pass(&reads, SENT_AT + 60).await;
    fixture.pass(&reads, SENT_AT + 6_000).await;

    let seen = fixture.events.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].id, id.0);
    assert_eq!(seen[0].wallet_id, fixture.wallet_id);
    assert_eq!(
        seen[0].status,
        PendingOperationStatus::Landed { height: 77 }
    );
    assert!(!seen[0].is_open && seen[0].outcome_applied);
    // Closed is closed: the second pass asked nothing.
    assert_eq!(reads.count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_leave_a_fresh_send_to_its_sender_and_space_its_own_looks() {
    let fixture = Fixture::in_memory().await;
    let id = fixture.dispatched();
    let reads = Reads::still_possible();

    // Its sender is still waiting for the result.
    fixture.pass(&reads, SENT_AT + POLICY.check_base - 1).await;
    assert_eq!(reads.count(), 0);

    // The first look. Too early to send the bytes again.
    let first = SENT_AT + POLICY.check_base;
    fixture.pass(&reads, first).await;
    assert_eq!(reads.count(), 1);
    assert_eq!(stored(fixture.store(), id).rebroadcasts, 0);

    // Not looked at again before the wait is over.
    fixture
        .pass(&reads, first + POLICY.check_delay(0) - 1)
        .await;
    assert_eq!(reads.count(), 1);

    // The second look, and the bytes are due: sent once more.
    let second = first + POLICY.check_delay(0);
    fixture.pass(&reads, second).await;
    assert_eq!(reads.count(), 2);
    let record = stored(fixture.store(), id);
    assert_eq!(record.rebroadcasts, 1);
    assert_eq!(record.state, OperationState::Dispatched);

    // The wait doubled.
    fixture
        .pass(&reads, second + POLICY.check_delay(1) - 1)
        .await;
    assert_eq!(reads.count(), 2);
    fixture.pass(&reads, second + POLICY.check_delay(1)).await;
    assert_eq!(reads.count(), 3);
}

/// A pass that cannot list a wallet's operations knows nothing of them.
/// It must not take them for closed and forget when each is next due: the
/// next pass would look at once, before the wait is over.
#[tokio::test(flavor = "multi_thread")]
async fn should_keep_the_wait_of_an_operation_past_a_pass_that_could_not_list_it() {
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let fixture = Fixture::over(store.clone()).await;
    fixture.dispatched();
    let reads = Reads::still_possible();
    let first = SENT_AT + POLICY.check_base;
    fixture.pass(&reads, first).await;
    assert_eq!(reads.count(), 1);

    store.fail("open_operations");
    fixture.pass(&reads, first + 1).await;
    store.heal();

    fixture
        .pass(&reads, first + POLICY.check_delay(0) - 1)
        .await;
    assert_eq!(reads.count(), 1, "looked at again before its wait was over");
    fixture.pass(&reads, first + POLICY.check_delay(0)).await;
    assert_eq!(reads.count(), 2);
}

/// An operation that is not sent yet is refused before the store is asked.
/// Its sender claims the send without the engine's lock, so a store asked
/// a moment later could accept and close it with no handler told.
#[test]
fn should_refuse_to_give_up_on_an_unsent_operation_without_asking_the_store() {
    let (outbox, store, events) = observed_engine();
    let reservation = outbox
        .reserve(
            WALLET,
            probe(Attribution::Unknown),
            IntentKey::new("signing"),
            vec![gate(1)],
        )
        .expect("reserved");

    let refused = outbox.abandon(WALLET, reservation.id());

    assert!(
        matches!(
            refused,
            Err(OutboxStoreError::NotAllowed {
                state: OperationState::Recorded,
                ..
            })
        ),
        "{refused:?}"
    );
    assert!(!store.calls().contains(&"abandon"));
    assert!(events.seen().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_stop_sending_at_the_limit_and_keep_looking_and_holding() {
    let fixture = Fixture::in_memory().await;
    let id = fixture.dispatched();
    for sent in 0..POLICY.max_rebroadcasts {
        fixture
            .store()
            .note_rebroadcast(id, SENT_AT + u64::from(sent))
            .expect("counted");
    }
    let reads = Reads::still_possible();

    fixture.pass(&reads, SENT_AT + 1_000_000).await;

    // Looked at, not sent again, still holding what it reserved.
    assert_eq!(reads.count(), 1);
    let record = stored(fixture.store(), id);
    assert_eq!(record.rebroadcasts, POLICY.max_rebroadcasts);
    assert_eq!(record.state, OperationState::Dispatched);
    assert!(!fixture.gate_is_free());
    let listed = fixture.listed();
    assert!(listed[0].is_stalled && listed[0].is_open && listed[0].can_abandon);

    // And closed as soon as a proved read decides it.
    fixture
        .pass(&Reads::in_block(77, 0), SENT_AT + 2_000_000)
        .await;
    assert_eq!(stored(fixture.store(), id).state, LANDED);
    assert!(fixture.gate_is_free());
}

/// One attempt failed and paid for it, and another may still execute: the
/// loop sends nothing more, however much later it runs, keeps looking, and
/// shows the operation as sent and stalled with the failure it knows of,
/// until the user gives up on it.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_more_and_keep_looking_once_an_attempt_failed_paid() {
    let fixture = Fixture::in_memory().await;
    let id = dispatched_on_asset_lock(
        fixture.store(),
        fixture.wallet_id,
        further_probe(Attribution::Unknown),
        1,
    );
    fixture
        .store()
        .record_attempt(id, asset_lock_attempt(1, 1))
        .expect("a further attempt");
    fixture
        .store()
        .note_delivery(id, DispatchState::MaybeSent)
        .expect("the further attempt is sent");
    let reads = Reads::holding_only(asset_lock_attempt(1, 0).hash, 30, 1_005);

    // The bytes are long due to be sent again at each of these passes.
    for pass in 1..=3 {
        fixture.pass(&reads, SENT_AT + pass * 1_000_000).await;
        // Both attempts are asked about each time.
        assert_eq!(reads.count() as u64, pass * 2);
    }

    let record = stored(fixture.store(), id);
    assert_eq!(record.rebroadcasts, 0);
    assert!(record.is_open());
    let listed = fixture.listed();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].status, PendingOperationStatus::Dispatched);
    assert_eq!(
        listed[0].failed_attempt,
        Some(FailedAttempt {
            height: 30,
            code: 1_005
        })
    );
    assert!(listed[0].is_stalled && listed[0].is_open && listed[0].can_abandon);
    assert!(fixture.events.seen().is_empty());

    fixture
        .manager
        .abandon_pending_operation(&fixture.wallet_id, id.0, true)
        .await
        .expect("abandoned");

    let listed = fixture.listed();
    assert_eq!(listed[0].status, PendingOperationStatus::Abandoned);
    assert_eq!(listed[0].failed_attempt, None);
    assert!(!listed[0].is_open && !listed[0].is_stalled && !listed[0].can_abandon);
    assert_eq!(fixture.events.seen(), listed);
    fixture
        .wallet
        .outbox()
        .ensure_gates_free(fixture.wallet_id, &[out_point_gate(1)])
        .expect("the outpoint is free");
}

/// An engine over a store the test can fail, and what it told its observer.
fn observed_engine() -> (Outbox, Arc<ScriptedStore>, Arc<ClosedEvents>) {
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let events = Arc::new(ClosedEvents::default());
    let told = Arc::clone(&events);
    let outbox = Outbox::new(store.clone()).observed_by(Arc::new(move |operation| {
        told.on_pending_operation_resolved(operation)
    }));
    (outbox, store, events)
}

/// The observer is told from the record that was closed, so a store that
/// cannot be listed right after the change loses no announcement, and
/// closing what is closed tells nobody again.
#[test]
fn should_announce_a_closed_operation_once_without_reading_the_store_again() {
    let (outbox, store, events) = observed_engine();
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    store
        .set_outcome(
            id,
            OperationState::Landed {
                height: 77,
                by: LandedBy::Hash,
            },
        )
        .expect("outcome");
    store.fail("summaries");

    outbox.close(id).expect("closed");
    outbox.close(id).expect("closed already");

    let seen = events.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].id, id.0);
    assert_eq!(
        seen[0].status,
        PendingOperationStatus::Landed { height: 77 }
    );
    assert!(!seen[0].is_open && seen[0].outcome_applied);
}

#[test]
fn should_announce_an_abandoned_operation_without_reading_the_store_again() {
    let (outbox, store, events) = observed_engine();
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    store.fail("summaries");

    outbox.abandon(WALLET, id).expect("abandoned");

    let seen = events.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].id, id.0);
    assert_eq!(seen[0].status, PendingOperationStatus::Abandoned);
    assert!(!seen[0].is_open);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_send_nothing_for_a_wallet_removed_since_the_operation_was_found_due() {
    let fixture = Fixture::in_memory().await;
    // An engine over a store of its own, which the removal does not purge:
    // what stops the send is the wallet's generation, not a missing record.
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let outbox = Outbox::new(store.clone());
    let id = dispatched(&*store, fixture.wallet_id, probe(Attribution::Unknown));
    let (sdk, _port) = sdk_refusing_connections();

    // Found due, then the wallet goes before the send.
    fixture
        .manager
        .remove_wallet(&fixture.wallet_id)
        .await
        .expect("remove");
    let sent = outbox.rebroadcast_once(&sdk, &fixture.wallet, id).await;

    assert!(
        matches!(sent, Err(ResolveError::WalletRemoved(removed)) if removed == id),
        "{sent:?}"
    );
    let record = stored(&*store, id);
    assert_eq!(record.rebroadcasts, 0);
    assert_eq!(record.last_attempt_at, Some(SENT_AT));
    assert!(!store.calls().contains(&"note_rebroadcast"));
}

struct PanickingHandler;

impl EventHandler for PanickingHandler {}

impl PlatformEventHandler for PanickingHandler {
    fn on_pending_operation_resolved(&self, _operation: &PendingOperationInfo) {
        panic!("host handler failed");
    }
}

/// A closed operation is announced once, from the resume loop's thread: a
/// handler that panics must cost neither the other handlers the event nor
/// the loop its thread.
#[test]
fn should_keep_telling_the_other_handlers_past_one_that_panics() {
    let store = InMemoryOutboxStore::new();
    let id = dispatched(&store, WALLET, probe(Attribution::Unknown));
    let closed = PendingOperationInfo::of(&OperationSummary::of(&stored(&store, id)), &POLICY);
    let heard = Arc::new(ClosedEvents::default());
    let handlers = PlatformEventManager::new(vec![
        Arc::new(PanickingHandler) as Arc<dyn PlatformEventHandler>,
        Arc::clone(&heard) as Arc<dyn PlatformEventHandler>,
    ]);

    handlers.on_pending_operation_resolved(&closed);

    let seen = heard.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].id, id.0);
}

/// A record this build cannot read is announced from the store's listing,
/// read before the record is closed: a listing that fails leaves the record
/// open and the caller told, so no closed record goes unannounced.
#[test]
fn should_announce_an_abandoned_unreadable_operation_from_a_listing_read_before_it_closes() {
    let rows = Arc::new(MemoryRows::default());
    let store = ScriptedStore::over(host_outbox_store(
        Arc::clone(&rows) as Arc<dyn OperationRowStore>
    ));
    let events = Arc::new(ClosedEvents::default());
    let told = Arc::clone(&events);
    let outbox = Outbox::new(store.clone()).observed_by(Arc::new(move |operation| {
        told.on_pending_operation_resolved(operation)
    }));
    let id = dispatched(&*store, WALLET, probe(Attribution::Unknown));
    rows.make_unreadable(id.0);

    store.fail("summaries");
    let refused = outbox.abandon(WALLET, id);
    assert!(
        matches!(refused, Err(OutboxStoreError::Storage(_))),
        "{refused:?}"
    );
    assert!(events.seen().is_empty());
    assert!(!store.calls().contains(&"abandon"));

    store.heal();
    outbox.abandon(WALLET, id).expect("abandoned");

    let seen = events.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].id, id.0);
    assert_eq!(seen[0].status, PendingOperationStatus::Abandoned);
    assert!(!seen[0].is_open);
    let listed = store.summaries(WALLET).expect("listed");
    assert!(!listed[0].open);
}

/// What a reset of the platform address state holds while it clears: no
/// pass of the resume loop is admitted, so none writes balances back.
#[tokio::test(flavor = "multi_thread")]
async fn should_admit_no_pass_while_the_resume_loop_is_held_quiet() {
    let fixture = Fixture::in_memory().await;
    fixture.dispatched();
    let reads = Reads::still_possible();
    let resume = fixture.manager.pending_operations_resume();

    let held = resume.quiesce_held().await.expect("drained");
    assert!(!resume.settle_at_from(&reads, SENT_AT + 60).await);
    assert_eq!(reads.count(), 0);
    drop(held);

    assert!(resume.settle_at_from(&reads, SENT_AT + 60).await);
    assert_eq!(reads.count(), 1);
}

/// Two callers that both found the operation due at the same moment: the
/// engine reads whether it is due in the step that counts the send, so one
/// of them sends and the send limit holds.
#[tokio::test(flavor = "multi_thread")]
async fn should_send_the_bytes_once_for_two_callers_that_found_them_due_together() {
    let fixture = Fixture::in_memory().await;
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let outbox = Outbox::new(store.clone());
    let id = dispatched(&*store, fixture.wallet_id, probe(Attribution::Unknown));
    for _ in 1..POLICY.max_rebroadcasts {
        store.note_rebroadcast(id, SENT_AT).expect("noted");
    }
    let (sdk, _port) = sdk_refusing_connections();
    let due = u64::MAX;

    let first = outbox
        .rebroadcast_if_due(&sdk, &fixture.wallet, id, &POLICY, due)
        .await
        .expect("first");
    let second = outbox
        .rebroadcast_if_due(&sdk, &fixture.wallet, id, &POLICY, due)
        .await
        .expect("second");

    assert!(first.is_some(), "{first:?}");
    assert!(second.is_none(), "{second:?}");
    assert_eq!(stored(&*store, id).rebroadcasts, POLICY.max_rebroadcasts);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_give_up_on_a_dispatched_operation_only_when_the_user_acknowledged_it() {
    let fixture = Fixture::in_memory().await;
    let id = fixture.dispatched();

    let refused = fixture
        .manager
        .abandon_pending_operation(&fixture.wallet_id, id.0, false)
        .await;

    assert!(
        matches!(&refused, Err(PlatformWalletError::PendingOperationNotAbandoned { operation, .. })
            if *operation == id.to_string()),
        "{refused:?}"
    );
    assert_eq!(
        stored(fixture.store(), id).state,
        OperationState::Dispatched
    );
    assert!(!fixture.gate_is_free());
    assert!(fixture.events.seen().is_empty());

    fixture
        .manager
        .abandon_pending_operation(&fixture.wallet_id, id.0, true)
        .await
        .expect("abandoned");

    // Closed without an outcome, holding nothing, its bytes kept.
    let record = stored(fixture.store(), id);
    assert!(matches!(record.state, OperationState::Abandoned));
    assert!(!record.is_open() && !record.applied);
    assert_eq!(record.attempts.len(), 1);
    assert!(fixture.gate_is_free());
    let listed = fixture.listed();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].status, PendingOperationStatus::Abandoned);
    assert!(!listed[0].is_open && !listed[0].can_abandon && !listed[0].is_stalled);
    let seen = fixture.events.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].status, PendingOperationStatus::Abandoned);

    // The loop neither looks for it nor sends it again.
    let reads = Reads::still_possible();
    fixture.pass(&reads, SENT_AT + 1_000_000).await;
    assert_eq!(reads.count(), 0);
    assert_eq!(stored(fixture.store(), id).rebroadcasts, 0);
    // And the same request can be recorded again.
    fixture
        .wallet
        .outbox()
        .reserve(
            fixture.wallet_id,
            probe(Attribution::Unknown),
            IntentKey::new("intent"),
            vec![gate(1)],
        )
        .expect("the intent and the gate are free");
}

/// What the kind leaves in the wallet's state is written before the record is closed: while the host
/// refuses it, and while the wallet is being removed, the operation stays open and nobody is told.
#[tokio::test(flavor = "multi_thread")]
async fn should_give_up_only_once_what_that_leaves_is_written() {
    let fixture = Fixture::in_memory().await;
    let id = fixture.dispatched();
    let give_up = async || {
        fixture
            .manager
            .abandon_pending_operation(&fixture.wallet_id, id.0, true)
            .await
    };
    let refused = |result: Result<(), PlatformWalletError>, why: &str| {
        assert!(
            matches!(&result, Err(PlatformWalletError::PendingOperationNotAbandoned { reason, .. })
                if reason.contains(why)),
            "{result:?}"
        );
        assert_eq!(
            stored(fixture.store(), id).state,
            OperationState::Dispatched
        );
        assert!(!fixture.gate_is_free());
        assert!(fixture.events.seen().is_empty());
    };

    fixture
        .persister
        .refuse_stores(Some(PersistenceErrorKind::Transient));
    refused(give_up().await, "could not write what giving up leaves");
    fixture.persister.refuse_stores(None);

    let removing = fixture.wallet.core().generation().teardown_guard().await;
    refused(give_up().await, "the wallet is busy");
    drop(removing);

    let stores = fixture.persister.stored().len();
    give_up().await.expect("abandoned");

    assert_eq!(fixture.persister.stored().len(), stores + 1);
    assert_eq!(stored(fixture.store(), id).state, OperationState::Abandoned);
}

/// A resume records a further attempt while what giving up leaves is written: it is written again,
/// for that attempt too, before the record is closed.
#[tokio::test(flavor = "multi_thread")]
async fn should_write_what_giving_up_leaves_for_an_attempt_recorded_meanwhile() {
    let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
    let fixture = Fixture::over(Arc::clone(&store) as Arc<dyn OutboxStore>).await;
    let id = dispatched_on_asset_lock(
        fixture.store(),
        fixture.wallet_id,
        OperationKind::Probe(Probe {
            attribution: Attribution::Unknown,
            stores: true,
            further_attempts: true,
        }),
        1,
    );
    let stores = fixture.persister.stored().len();
    let is_recorded = AtomicBool::new(false);
    store.after("get", move |store| {
        if !is_recorded.swap(true, Ordering::SeqCst) {
            store.record_attempt(id, asset_lock_attempt(1, 1)).unwrap();
        }
    });

    fixture
        .manager
        .abandon_pending_operation(&fixture.wallet_id, id.0, true)
        .await
        .expect("abandoned");

    assert_eq!(fixture.persister.stored().len(), stores + 2);
    let record = stored(fixture.store(), id);
    assert_eq!(record.state, OperationState::Abandoned);
    assert_eq!(record.attempts.len(), 2);
    assert_eq!(fixture.events.seen().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_to_give_up_on_what_is_being_signed_is_decided_or_is_not_the_wallets() {
    let fixture = Fixture::in_memory().await;
    let not_abandoned = |result: Result<(), PlatformWalletError>| {
        matches!(
            result,
            Err(PlatformWalletError::PendingOperationNotAbandoned { .. })
        )
    };

    // Recorded and not dispatched: a request that is signing now.
    let signing = fixture
        .wallet
        .outbox()
        .reserve(
            fixture.wallet_id,
            probe(Attribution::Unknown),
            IntentKey::new("signing"),
            vec![gate(2)],
        )
        .expect("reserved");
    assert!(not_abandoned(
        fixture
            .manager
            .abandon_pending_operation(&fixture.wallet_id, signing.id().0, true)
            .await
    ));

    // Its outcome is known and only waits to be written.
    let decided = fixture.dispatched();
    fixture
        .store()
        .set_outcome(decided, LANDED)
        .expect("outcome");
    assert!(not_abandoned(
        fixture
            .manager
            .abandon_pending_operation(&fixture.wallet_id, decided.0, true)
            .await
    ));
    assert_eq!(stored(fixture.store(), decided).state, LANDED);

    // Another wallet's operation, and one that does not exist.
    let other = dispatched(
        fixture.store(),
        super::OTHER_WALLET,
        probe(Attribution::Unknown),
    );
    assert!(not_abandoned(
        fixture
            .manager
            .abandon_pending_operation(&fixture.wallet_id, other.0, true)
            .await
    ));
    assert_eq!(
        stored(fixture.store(), other).state,
        OperationState::Dispatched
    );
    assert!(not_abandoned(
        fixture
            .manager
            .abandon_pending_operation(&fixture.wallet_id, [9; 16], true)
            .await
    ));
    assert!(fixture.events.seen().is_empty());
}

fn file() -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().expect("a directory");
    let path = directory.path().join("stages");
    (directory, path)
}

/// A manager over `rows`, as a host's storage.
async fn over_rows(rows: &Arc<MemoryRows>) -> Fixture {
    Fixture::over(Arc::new(HostOutboxStore::new(
        Arc::clone(rows) as Arc<dyn OperationRowStore>
    )))
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn should_list_and_give_up_on_an_operation_this_build_cannot_read() {
    let rows = Arc::new(MemoryRows::default());
    let fixture = over_rows(&rows).await;
    let id = dispatched(
        fixture.store(),
        fixture.wallet_id,
        probe(Attribution::Unknown),
    );
    rows.make_unreadable(id.0);

    let listed = fixture.listed();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id.0);
    assert_eq!(listed[0].kind, PendingOperationKind::Unknown { tag: 65535 });
    assert!(listed[0].is_open && listed[0].can_abandon && !listed[0].is_stalled);
    assert!(!fixture.gate_is_free());
    // The loop cannot resolve it, and does not try.
    let reads = Reads::in_block(77, 0);
    fixture.pass(&reads, SENT_AT + 1_000_000).await;
    assert_eq!(reads.count(), 0);

    fixture
        .manager
        .abandon_pending_operation(&fixture.wallet_id, id.0, true)
        .await
        .expect("abandoned");

    assert!(fixture.gate_is_free());
    let listed = fixture.listed();
    assert_eq!(listed[0].status, PendingOperationStatus::Abandoned);
    assert!(!listed[0].is_open && !listed[0].can_abandon);
    assert_eq!(fixture.events.seen().len(), 1);
    // Once is all: it is closed.
    assert!(matches!(
        fixture
            .manager
            .abandon_pending_operation(&fixture.wallet_id, id.0, true)
            .await,
        Err(PlatformWalletError::PendingOperationNotAbandoned { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_what_needs_the_store_while_the_host_fails_and_work_again_after() {
    let rows = Arc::new(MemoryRows::default());
    let fixture = over_rows(&rows).await;
    let kept = fixture.dispatched();
    rows.fail_with(Some("the disk is full"));

    // The wallet is there; what needs the store is refused, with the host's
    // reason, and nothing is kept in memory in its place.
    assert_eq!(
        fixture.manager.pending_operation_store_status(),
        PendingOperationStoreStatus::Host
    );
    assert!(fixture
        .manager
        .get_wallet(&fixture.wallet_id)
        .await
        .is_some());
    let refused = |error: PlatformWalletError| {
        matches!(&error, PlatformWalletError::PendingOperationStore(reason)
            if reason.contains("the disk is full"))
    };
    assert!(refused(
        fixture
            .wallet
            .outbox()
            .reserve(
                fixture.wallet_id,
                probe(Attribution::Unknown),
                IntentKey::new("another intent"),
                vec![gate(2)],
            )
            .map(|_| ())
            .expect_err("nothing is recorded")
            .into()
    ));
    assert!(refused(
        fixture
            .manager
            .pending_operations(&fixture.wallet_id)
            .expect_err("nothing is listed")
    ));
    // A pass cannot list what is open, and asks the network nothing.
    let reads = Reads::in_block(77, 0);
    fixture.pass(&reads, SENT_AT + 1_000_000).await;
    assert_eq!(reads.count(), 0);
    // The rows cannot be purged, so the wallet stays.
    assert!(refused(
        fixture
            .manager
            .remove_wallet(&fixture.wallet_id)
            .await
            .expect_err("the removal is refused")
    ));

    // Once the host works again, so does the same manager.
    rows.fail_with(None);
    assert_eq!(fixture.listed().len(), 1);
    fixture.pass(&reads, SENT_AT + 1_000_000).await;
    assert_eq!(stored(fixture.store(), kept).state, LANDED);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_report_where_a_manager_keeps_its_pending_operations() {
    assert_eq!(
        Fixture::in_memory()
            .await
            .manager
            .pending_operation_store_status(),
        PendingOperationStoreStatus::InMemory
    );
    assert_eq!(
        over_rows(&Arc::new(MemoryRows::default()))
            .await
            .manager
            .pending_operation_store_status(),
        PendingOperationStoreStatus::Host
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_drop_at_first_use_what_an_earlier_process_recorded_and_never_sent() {
    let rows = Arc::new(MemoryRows::default());
    let (recorded, sent) = {
        let fixture = over_rows(&rows).await;
        let recorded = super::inserted(
            fixture.store(),
            super::operation(fixture.wallet_id, "being signed", &[gate(2)]),
        );
        (recorded, fixture.dispatched())
    };

    let restarted = over_rows(&Arc::new(rows.snapshot())).await;

    assert!(restarted.store().get(recorded).expect("read").is_none());
    assert!(restarted
        .store()
        .gate_holder(restarted.wallet_id, &[gate(2)])
        .expect("holder")
        .is_none());
    assert_eq!(
        stored(restarted.store(), sent).state,
        OperationState::Dispatched
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_resume_from_the_rows_what_a_kill_at_each_stage_leaves() {
    let rows = Arc::new(MemoryRows::default());
    let killed: Arc<Mutex<BTreeMap<&'static str, MemoryRows>>> = Arc::default();

    // One operation run to its end, with the rows copied at every stage.
    let id = {
        let fixture = over_rows(&rows).await;
        let outbox = Arc::clone(fixture.wallet.outbox());
        let reached: Arc<Mutex<Vec<Stage>>> = Arc::default();
        {
            let (rows, killed, reached) =
                (Arc::clone(&rows), Arc::clone(&killed), Arc::clone(&reached));
            outbox.on_stage(move |stage| {
                killed
                    .lock()
                    .expect("copies")
                    .insert(stage.name(), rows.snapshot());
                reached.lock().expect("stages").push(stage);
            });
        }
        let reservation = outbox
            .reserve(
                fixture.wallet_id,
                storing_probe(Attribution::Unknown),
                IntentKey::new("intent"),
                vec![gate(1)],
            )
            .expect("reserved");
        let id = reservation.id();
        // As the operation's own code does once it holds the reservation.
        outbox.reached(Stage::Reserved);
        let (sdk, _port) = sdk_refusing_connections();
        outbox
            .send_recorded(
                &sdk,
                &fixture.wallet,
                reservation,
                &transition(),
                None,
                PlatformVersion::latest(),
            )
            .await
            .expect("sent");
        outbox
            .resolve(&Reads::in_block(77, 0), &fixture.wallet, id, None)
            .await
            .expect("resolved");
        assert_eq!(*reached.lock().expect("stages"), Stage::OF_THE_ENGINE);
        assert_eq!(fixture.events.seen().len(), 1);
        assert!(fixture.manager.shutdown().await.all_clean());
        id
    };

    for stage in Stage::OF_THE_ENGINE {
        let copy = killed
            .lock()
            .expect("copies")
            .remove(stage.name())
            .expect("a copy at every stage");
        // The loop's own first pass runs while the fixture is built, and
        // would apply a known outcome before the test looks: the rows fail
        // until the loop is stopped, so that pass reads nothing.
        let copy = Arc::new(copy);
        copy.fail_with(Some("the manager is starting"));
        let restarted = over_rows(&copy).await;
        copy.fail_with(None);
        let stores = restarted.persister.stored().len();
        let reads = Reads::in_block(77, 0);
        let listed = restarted.listed();

        match stage {
            Stage::LockRowStored | Stage::LockBroadcast | Stage::LockProved => {
                unreachable!("no asset lock pays for this operation")
            }
            Stage::PaymentRowStored | Stage::PaymentSent => {
                unreachable!("a Core payment is no pending operation")
            }
            // Nothing left the wallet: the record is gone, and what it held
            // is free for the request to be made again.
            Stage::Reserved | Stage::BytesStored => {
                assert!(listed.is_empty(), "{stage:?}: {listed:?}");
                assert!(restarted.gate_is_free(), "{stage:?}");
                continue;
            }
            // The bytes may be on the network: the record is kept with them,
            // still holding what it reserved.
            Stage::DispatchClaimed | Stage::Dispatched => {
                let record = stored(restarted.store(), id);
                assert_eq!(record.state, OperationState::Dispatched, "{stage:?}");
                assert_eq!(record.attempts[0].bytes, attempt().bytes, "{stage:?}");
                assert_eq!(record.attempts[0].hash, attempt().hash, "{stage:?}");
                assert!(!restarted.gate_is_free(), "{stage:?}");
                assert_eq!(listed[0].status, PendingOperationStatus::Dispatched);
            }
            // The outcome is stored and is not in the wallet's state.
            Stage::OutcomeKnown | Stage::Applied => {
                let record = stored(restarted.store(), id);
                assert_eq!(record.state, LANDED, "{stage:?}");
                assert!(record.is_open() && !record.applied, "{stage:?}");
                assert!(!restarted.gate_is_free(), "{stage:?}");
            }
        }

        // The first pass after the restart, however long ago it was sent.
        restarted.pass(&reads, crate::outbox::now() + 3_600).await;

        let record = stored(restarted.store(), id);
        assert_eq!(record.state, LANDED, "{stage:?}");
        assert!(record.applied && !record.is_open(), "{stage:?}");
        assert!(restarted.gate_is_free(), "{stage:?}");
        // Written to the wallet's state by this process: for a kill after
        // the write, a second time, which the write must bear.
        assert_eq!(restarted.persister.stored().len(), stores + 1, "{stage:?}");
        assert_eq!(restarted.events.seen().len(), 1, "{stage:?}");
        // A recorded outcome is applied without asking the network again.
        let asked = match stage {
            Stage::DispatchClaimed | Stage::Dispatched => 1,
            _ => 0,
        };
        assert_eq!(reads.count(), asked, "{stage:?}");
        assert!(restarted.manager.shutdown().await.all_clean());
    }
}

/// What the child process of
/// [`should_abort_at_the_stage_the_environment_names`] runs: a send, writing
/// to the file the parent named what the store holds as each stage is
/// reached, before a stage the environment names stops the process. Does
/// nothing when run on its own.
#[tokio::test(flavor = "multi_thread")]
async fn crash_point_child() {
    let Ok(path) = std::env::var("PLATFORM_WALLET_CRASH_TEST_FILE") else {
        return;
    };
    let fixture = Fixture::in_memory().await;
    let outbox = Arc::clone(fixture.wallet.outbox());
    let reservation = outbox
        .reserve(
            fixture.wallet_id,
            probe(Attribution::Unknown),
            IntentKey::new("intent"),
            vec![gate(1)],
        )
        .expect("reserved");
    {
        let store = Arc::clone(outbox.store());
        let wallet_id = fixture.wallet_id;
        outbox.on_stage(move |stage| {
            let open = store.open_operations(wallet_id).expect("listed");
            let held: Vec<String> = open
                .iter()
                .map(|record| {
                    let bytes = record.attempts.first().map(|attempt| &attempt.bytes);
                    format!(
                        "{:?} {}",
                        record.state,
                        bytes.map(hex::encode).unwrap_or_default()
                    )
                })
                .collect();
            std::fs::write(&path, format!("{} {}", stage.name(), held.join(";")))
                .expect("the stage is written");
        });
    }
    let (sdk, _port) = sdk_refusing_connections();
    let _ = outbox
        .send_recorded(
            &sdk,
            &fixture.wallet,
            reservation,
            &transition(),
            None,
            PlatformVersion::latest(),
        )
        .await;
    // Reached only when the environment named no stage of a send.
    std::process::exit(0);
}

#[cfg(all(unix, debug_assertions))]
#[test]
fn should_abort_at_the_stage_the_environment_names() {
    use std::os::unix::process::ExitStatusExt;

    let child = |stage: Option<&str>| {
        let (directory, path) = file();
        let mut command = Command::new(std::env::current_exe().expect("this test binary"));
        command
            .args([
                "--exact",
                "outbox::tests::resume::crash_point_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("PLATFORM_WALLET_CRASH_TEST_FILE", &path)
            .env_remove(CRASH_AT_VARIABLE);
        if let Some(stage) = stage {
            command.env(CRASH_AT_VARIABLE, stage);
        }
        let output = command.output().expect("run the child");
        (
            directory,
            path,
            output.status,
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // Killed after the dispatch was claimed: the record is stored as
    // dispatched, and the one line names the stage.
    let (_directory, path, status, stderr) = child(Some("after_dispatch_claimed"));
    assert_eq!(status.signal(), Some(6), "aborted: {status:?}\n{stderr}");
    let line = format!("{CRASH_LOG_PREFIX} stage=after_dispatch_claimed aborting");
    assert!(stderr.lines().any(|found| found == line), "{stderr}");
    // What the store held as the process was stopped: the one record,
    // dispatched, with its bytes.
    assert_eq!(
        std::fs::read_to_string(&path).expect("the stage was written"),
        format!(
            "after_dispatch_claimed {:?} {}",
            OperationState::Dispatched,
            hex::encode(attempt().bytes)
        )
    );

    // A stage of another name, and no variable at all: the send runs on.
    for stage in [Some("after_everything"), None] {
        let (_directory, _path, status, stderr) = child(stage);
        assert!(status.success(), "{stage:?}: {status:?}\n{stderr}");
        assert!(
            !stderr.contains(&format!("{CRASH_LOG_PREFIX} stage=")),
            "{stage:?}: {stderr}"
        );
    }
}
