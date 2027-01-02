//! Resolving a dispatched operation from scripted proved reads, and writing
//! its outcome to the wallet's state.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::error::ContextProviderError;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::outcome::{CannotExecuteReason, TransitionOutcome};
use dash_spv::BroadcastResult;
use dpp::prelude::Identifier;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;

use super::{
    asset_lock_attempt, asset_lock_transition, attempt, dispatched, dispatched_on_asset_lock,
    further_probe, gate, inserted, operation, out_point_gate, probe, stored, storing_probe,
    transition, ScriptedStore, OTHER_WALLET,
};
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::broadcast_outcome::BroadcastDelivery;
use crate::broadcaster::{BroadcastError, SpvBroadcaster, SpvChannel};
use crate::changeset::PersistenceErrorKind;
use crate::outbox::kind::{ApplyError, Attribution, OperationKind};
use crate::outbox::record::{
    Attempt, CannotLandReason, DispatchState, LandedBy, NewOperation, OperationId, OperationState,
    PAID_FAILURE_CODE_NOT_KNOWN,
};
use crate::outbox::resolve::{
    OutcomeSource, Resolution, ResolveError, WaitProof, ATTRIBUTION_RECHECK_GAP,
    ATTRIBUTION_WINDOW, QUORUM_KEY_RETENTION,
};
use crate::outbox::row::{HostOutboxStore, MemoryRows, OperationRowStore};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore, OutboxStoreError};
use crate::outbox::{now, Outbox, ReserveError};
use crate::spv::platform_quorum_key_window;
use crate::test_support::outbox::{admit_broadcasts_of, lookup_refused};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::test_platform_wallet_manager_with;
use crate::wallet::core::CoreWallet;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

type Answer<T> = Box<dyn Fn() -> Result<T, dash_sdk::Error> + Send + Sync>;

/// Proved reads that answer what the test tells them to, and count how often
/// they were asked.
struct ScriptedSource {
    status: Answer<Option<VerifiedTransactionReceipt>>,
    outcome: Answer<TransitionOutcome>,
    status_reads: AtomicUsize,
    outcome_reads: AtomicUsize,
}

impl ScriptedSource {
    fn answering(
        status: impl Fn() -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error>
            + Send
            + Sync
            + 'static,
        outcome: impl Fn() -> Result<TransitionOutcome, dash_sdk::Error> + Send + Sync + 'static,
    ) -> Self {
        Self {
            status: Box::new(status),
            outcome: Box::new(outcome),
            status_reads: AtomicUsize::new(0),
            outcome_reads: AtomicUsize::new(0),
        }
    }

    /// A node that knows nothing of the transition, and inputs that answer
    /// `outcome`.
    fn inputs(
        outcome: impl Fn() -> Result<TransitionOutcome, dash_sdk::Error> + Send + Sync + 'static,
    ) -> Self {
        Self::answering(|| Ok(None), outcome)
    }

    fn status_reads(&self) -> usize {
        self.status_reads.load(Ordering::SeqCst)
    }

    fn outcome_reads(&self) -> usize {
        self.outcome_reads.load(Ordering::SeqCst)
    }
}

impl OutcomeSource for ScriptedSource {
    async fn receipt(
        &self,
        raw: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
        assert_eq!(
            raw.id(),
            attempt().hash,
            "asked by the hash of the stored bytes"
        );
        self.status_reads.fetch_add(1, Ordering::SeqCst);
        (self.status)()
    }

    async fn outcome(&self, asked: &StateTransition) -> Result<TransitionOutcome, dash_sdk::Error> {
        assert_eq!(asked, &transition(), "asked with the stored transition");
        self.outcome_reads.fetch_add(1, Ordering::SeqCst);
        (self.outcome)()
    }
}

fn in_block(block_height: u64, code: u32) -> Option<VerifiedTransactionReceipt> {
    Some(VerifiedTransactionReceipt {
        block_height,
        code,
        gas_used: 0,
    })
}

fn still_possible() -> Result<TransitionOutcome, dash_sdk::Error> {
    Ok(TransitionOutcome::StillPossible {
        checked_at_height: 10,
        anchors_recorded_at: None,
        until_height: None,
    })
}

fn consumed() -> Result<TransitionOutcome, dash_sdk::Error> {
    Ok(TransitionOutcome::ExecutedOrSuperseded {
        consumed_by_height: 60,
    })
}

fn unreachable_read<T>() -> Result<T, dash_sdk::Error> {
    Err(dash_sdk::Error::Generic("no answer".to_string()))
}

/// An SPV channel that sends nothing and knows only the height of its newest masternode list.
struct ListsTo(Option<u32>);

#[async_trait::async_trait]
impl SpvChannel for ListsTo {
    async fn broadcast_and_wait(
        &self,
        _transaction: &dashcore::Transaction,
        _timeout: Option<Duration>,
    ) -> Result<BroadcastResult, BroadcastError> {
        panic!("resolving sends no Core transaction")
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        false
    }

    async fn current_masternode_list_height(&self) -> Option<u32> {
        self.0
    }
}

/// A wallet registered with a manager over a recording persister, and an
/// engine over a store of its own.
struct Fixture {
    manager: Arc<PlatformWalletManager<RecordingPersister>>,
    wallet: Arc<PlatformWallet>,
    wallet_id: WalletId,
    persister: Arc<RecordingPersister>,
    outbox: Outbox,
    store: Arc<ScriptedStore>,
}

impl Fixture {
    async fn new() -> Self {
        Self::over(Arc::new(InMemoryOutboxStore::new())).await
    }

    /// The fixture with its engine over `records`.
    async fn over(records: Arc<dyn OutboxStore>) -> Self {
        let persister = Arc::new(RecordingPersister::new());
        let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
        let store = ScriptedStore::over(records);
        Self {
            manager,
            wallet,
            wallet_id,
            persister,
            outbox: Outbox::new(store.clone()),
            store,
        }
    }

    /// The fixture with the newest masternode list of its SPV client at `newest_list`, or with a
    /// client whose list is not current.
    async fn with_lists_to(newest_list: Option<u32>) -> Self {
        let mut fixture = Self::new().await;
        let mut identity = fixture.wallet.identity().clone();
        let core = fixture.wallet.core();
        identity.core = Arc::new(CoreWallet::new(
            Arc::clone(&core.sdk),
            Arc::clone(&core.wallet_manager),
            core.wallet_id,
            Arc::new(SpvBroadcaster::from_channel(Arc::new(ListsTo(newest_list)))),
            Arc::clone(core.generation()),
        ));
        fixture.wallet = Arc::new(fixture.wallet.with_identity_wallet(identity));
        fixture
    }

    fn dispatched(&self, kind: OperationKind) -> OperationId {
        dispatched(&*self.store, self.wallet_id, kind)
    }

    /// A dispatched operation recorded `age` seconds ago.
    fn dispatched_ago(&self, kind: OperationKind, age: u64) -> OperationId {
        let id = inserted(
            &*self.store,
            NewOperation {
                kind,
                created_at: now() - age,
                ..operation(self.wallet_id, "intent", &[gate(1)])
            },
        );
        self.store
            .record_attempt(id, attempt())
            .expect("record attempt");
        self.store.claim_dispatch(id, now()).expect("claim");
        id
    }

    /// Leave the operation as if [`ATTRIBUTION_RECHECK_GAP`] had passed since
    /// a look first found its inputs consumed with nothing to show by what.
    fn pass_the_recheck_gap(&self, id: OperationId) {
        self.outbox
            .found_consumed_ago(id, ATTRIBUTION_RECHECK_GAP.as_secs());
    }

    async fn resolve(
        &self,
        source: &ScriptedSource,
        id: OperationId,
    ) -> Result<Resolution, ResolveError> {
        self.outbox.resolve(source, &self.wallet, id, None).await
    }

    /// How many changesets the wallet has stored.
    fn stores(&self) -> usize {
        self.persister.stored().len()
    }

    /// Whether the operation is closed with `outcome`, its gate free.
    fn is_closed_as(&self, id: OperationId, outcome: OperationState) -> bool {
        let record = stored(&*self.store, id);
        record.state == outcome
            && record.applied
            && !record.is_open()
            && self
                .store
                .gate_holder(self.wallet_id, &[gate(1)])
                .expect("holder")
                .is_none()
    }

    /// Whether the operation is still open, in `state`, holding its gate.
    fn is_open_as(&self, id: OperationId, state: OperationState) -> bool {
        let record = stored(&*self.store, id);
        record.state == state
            && !record.applied
            && record.is_open()
            && self
                .store
                .gate_holder(self.wallet_id, &[gate(1)])
                .expect("holder")
                == Some((gate(1), id))
    }
}

#[tokio::test]
async fn should_close_as_landed_on_a_proved_block_with_code_0() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
    let landed = OperationState::Landed {
        height: 77,
        by: LandedBy::Hash,
    };

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert!(fixture.is_closed_as(id, landed));
    // The block decided: the inputs were not read.
    assert_eq!(source.outcome_reads(), 0);
}

#[tokio::test]
async fn should_close_as_failed_and_paid_on_a_proved_block_with_an_error_code() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Landed { height: 1 }));
    let source = ScriptedSource::answering(|| Ok(in_block(78, 40_204)), unreachable_read);
    let failed = OperationState::FailedPaid {
        height: 78,
        code: 40_204,
    };

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == failed));
    assert!(fixture.is_closed_as(id, failed));
}

#[tokio::test]
async fn should_not_decide_on_an_unproved_node_status() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Landed { height: 1 }));
    let source = ScriptedSource::inputs(still_possible);

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::StillPossible));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
    assert_eq!(source.outcome_reads(), 1);
}

#[tokio::test]
async fn should_fall_through_to_the_proven_inputs_when_the_status_query_fails() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    // A network that does not serve the lookup yet.
    let source = ScriptedSource::answering(unreachable_read, || {
        Ok(TransitionOutcome::CannotExecute(
            CannotExecuteReason::InputUsed,
        ))
    });
    let cannot = OperationState::CannotLand {
        reason: CannotLandReason::InputUsed,
    };

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == cannot));
    assert!(fixture.is_closed_as(id, cannot));
    assert_eq!(source.status_reads(), 1);
}

#[tokio::test]
async fn should_close_as_cannot_land_on_a_proven_cannot_execute() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Landed { height: 1 }));
    let source = ScriptedSource::inputs(|| {
        Ok(TransitionOutcome::CannotExecute(
            CannotExecuteReason::AnchorExpired,
        ))
    });
    let cannot = OperationState::CannotLand {
        reason: CannotLandReason::AnchorExpired,
    };

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    // The handler says landed, and is not asked: the proof says it never ran.
    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == cannot));
    assert!(fixture.is_closed_as(id, cannot));
}

#[tokio::test]
async fn should_leave_the_operation_dispatched_while_it_is_still_possible() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(storing_probe(Attribution::Landed { height: 1 }));
    let source = ScriptedSource::inputs(still_possible);
    let stores = fixture.stores();

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::StillPossible));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
    assert_eq!(fixture.stores(), stores);
    assert!(!fixture.store.calls().contains(&"set_outcome"));
}

#[tokio::test]
async fn should_ask_the_handler_when_the_gates_are_consumed_for_each_of_its_three_answers() {
    let answers = [
        (
            Attribution::Landed { height: 61 },
            OperationState::Landed {
                height: 61,
                by: LandedBy::Handler,
            },
        ),
        (
            Attribution::NotLanded,
            OperationState::CannotLand {
                reason: CannotLandReason::EffectAbsent,
            },
        ),
        (
            Attribution::Unknown,
            OperationState::Unattributed {
                consumed_by_height: 60,
            },
        ),
    ];
    for (attribution, expected) in answers {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched_ago(probe(attribution), ATTRIBUTION_WINDOW.as_secs());
        fixture.pass_the_recheck_gap(id);
        let source = ScriptedSource::inputs(consumed);

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::Closed(outcome) if outcome == expected),
            "{attribution:?}: {resolution:?}"
        );
        // Final in all three: its inputs are gone, so it cannot run later.
        assert!(fixture.is_closed_as(id, expected));
    }
}

#[tokio::test]
async fn should_keep_an_unattributed_operation_open_until_a_later_read_proves_it() {
    let fixture = Fixture::new().await;
    // With time to spare, so the test does not depend on how long it takes.
    let age = ATTRIBUTION_WINDOW.as_secs() - 60 * 60;
    let id = fixture.dispatched_ago(probe(Attribution::Unknown), age);

    // The lookup by hash does not answer, and the inputs are gone.
    let resolution = fixture
        .resolve(&ScriptedSource::answering(unreachable_read, consumed), id)
        .await
        .expect("resolved");

    assert!(
        matches!(
            resolution,
            Resolution::NotYetAttributed {
                consumed_by_height: 60
            }
        ),
        "{resolution:?}"
    );
    // It may have executed: the same operation is still refused.
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
    assert_eq!(
        fixture
            .store
            .insert(operation(fixture.wallet_id, "intent", &[]))
            .expect("insert"),
        InsertOutcome::IntentHeld { by: id }
    );

    // The lookup answers again, and shows that it did.
    let landed = OperationState::Landed {
        height: 59,
        by: LandedBy::Hash,
    };
    let resolution = fixture
        .resolve(
            &ScriptedSource::answering(|| Ok(in_block(59, 0)), consumed),
            id,
        )
        .await
        .expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert!(fixture.is_closed_as(id, landed));
}

/// The bytes of a record older than the window execute only now, and the node
/// asked for their hash does not have the block yet: its answer looks like
/// that of a node that knows the whole chain. The look that first finds the
/// inputs consumed does not close the record, nor does one right after it, as
/// a request for the same operation makes. Once the gap has passed, a look
/// that finds the receipt closes it as executed, and one that still finds none
/// as unattributed.
#[tokio::test]
async fn should_look_again_after_the_gap_before_closing_an_old_record_as_unattributed() {
    let nothing: fn() -> Option<VerifiedTransactionReceipt> = || None;
    let executed: fn() -> Option<VerifiedTransactionReceipt> = || in_block(59, 0);
    let outcomes = [
        (
            executed,
            OperationState::Landed {
                height: 59,
                by: LandedBy::Hash,
            },
        ),
        (
            nothing,
            OperationState::Unattributed {
                consumed_by_height: 60,
            },
        ),
    ];
    for (receipt, outcome) in outcomes {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched_ago(
            probe(Attribution::Unknown),
            ATTRIBUTION_WINDOW.as_secs() + 1,
        );
        let stays_open = async || {
            let resolution = fixture
                .resolve(&ScriptedSource::inputs(consumed), id)
                .await
                .expect("resolved");
            assert!(
                matches!(
                    resolution,
                    Resolution::NotYetAttributed {
                        consumed_by_height: 60
                    }
                ),
                "{resolution:?}"
            );
            assert!(fixture.is_open_as(id, OperationState::Dispatched));
        };

        stays_open().await;
        stays_open().await;
        // With time to spare, so the test does not depend on how long it takes.
        fixture
            .outbox
            .found_consumed_ago(id, ATTRIBUTION_RECHECK_GAP.as_secs() / 2);
        stays_open().await;

        fixture.pass_the_recheck_gap(id);
        let resolution = fixture
            .resolve(
                &ScriptedSource::answering(move || Ok(receipt()), consumed),
                id,
            )
            .await
            .expect("resolved");

        assert!(
            matches!(resolution, Resolution::Closed(closed) if closed == outcome),
            "{resolution:?}"
        );
        assert!(fixture.is_closed_as(id, outcome));
    }
}

/// When the inputs were first found consumed is kept in memory: a process that
/// starts again takes its own first look for the first, and keeps the record
/// open.
#[tokio::test]
async fn should_start_the_recheck_gap_again_after_a_restart() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched_ago(
        probe(Attribution::Unknown),
        ATTRIBUTION_WINDOW.as_secs() + 1,
    );
    fixture.pass_the_recheck_gap(id);

    let restarted = Outbox::new(fixture.store.clone());
    let resolution = restarted
        .resolve(&ScriptedSource::inputs(consumed), &fixture.wallet, id, None)
        .await
        .expect("resolved");

    assert!(
        matches!(resolution, Resolution::NotYetAttributed { .. }),
        "{resolution:?}"
    );
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
}

/// A removed wallet's operations leave nothing in memory. What was noted of
/// another wallet's stays.
#[tokio::test]
async fn should_forget_what_was_noted_of_a_removed_wallets_operations() {
    let fixture = Fixture::new().await;
    let removed = fixture.dispatched(probe(Attribution::Unknown));
    let kept = dispatched(&*fixture.store, OTHER_WALLET, probe(Attribution::Unknown));
    for id in [removed, kept] {
        fixture.outbox.note_nonce_offered(id);
        fixture.pass_the_recheck_gap(id);
    }

    assert_eq!(
        fixture
            .outbox
            .purge_wallet(fixture.wallet_id)
            .expect("purged"),
        1
    );

    assert!(!fixture.outbox.is_nonce_offered(removed));
    assert!(fixture.outbox.is_nonce_offered(kept));
    let noted: Vec<_> = fixture
        .outbox
        .first_found_consumed()
        .keys()
        .copied()
        .collect();
    assert_eq!(noted, [kept]);
}

/// The lookup by hash is refused because the network's protocol version could
/// not be learned, which may pass.
fn lookup_version_unconfirmed() -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
    Err(lookup_refused(Some(dash_sdk::Error::Generic(
        "no node answered".to_string(),
    ))))
}

/// The lookup by hash is refused because the network, proved at a protocol
/// version before the one that serves it, does not serve it.
fn lookup_not_served() -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
    Err(lookup_refused(None))
}

/// An SDK that does not verify proofs is refused the lookup, whenever it asks.
fn lookup_without_proofs() -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
    Err(dash_sdk::Error::Config(
        "a transaction receipt requires proof verification".to_string(),
    ))
}

/// The wait is measured from when the operation was recorded, so a record
/// first looked at a day later (the process stopped after sending) is past it
/// at once. A lookup by hash that failed then says nothing of whether the
/// operation is in a block: the record stays open and keeps its intent key,
/// whichever read showed its inputs consumed, until a look whose lookup
/// answered.
#[tokio::test]
async fn should_keep_a_record_open_when_the_receipt_lookup_failed_after_the_wait_is_over() {
    type Lookup = fn() -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error>;
    type Inputs = fn() -> Result<TransitionOutcome, dash_sdk::Error>;
    let no_generic_read: Inputs =
        || Err(dash_sdk::Error::InvalidRequest("an asset lock".to_string()));
    let failures: [Lookup; 2] = [unreachable_read, lookup_version_unconfirmed];
    let consumed_inputs: [(Attribution, Inputs, u64); 2] = [
        (Attribution::Unknown, consumed, 60),
        (
            Attribution::InputConsumed { by_height: 70 },
            no_generic_read,
            70,
        ),
    ];
    for failure in failures {
        for (attribution, inputs, height) in consumed_inputs {
            let fixture = Fixture::new().await;
            let id = fixture.dispatched_ago(probe(attribution), ATTRIBUTION_WINDOW.as_secs() + 1);

            let resolution = fixture
                .resolve(&ScriptedSource::answering(failure, inputs), id)
                .await
                .expect("resolved");

            assert!(
                matches!(
                    resolution,
                    Resolution::NotYetAttributed { consumed_by_height } if consumed_by_height == height
                ),
                "{attribution:?}: {resolution:?}"
            );
            assert!(fixture.is_open_as(id, OperationState::Dispatched));
            assert_eq!(
                fixture
                    .store
                    .insert(operation(fixture.wallet_id, "intent", &[]))
                    .expect("insert"),
                InsertOutcome::IntentHeld { by: id }
            );

            // The lookup answers, and no node holds a receipt: the wait is over.
            fixture.pass_the_recheck_gap(id);
            let unattributed = OperationState::Unattributed {
                consumed_by_height: height,
            };
            let resolution = fixture
                .resolve(&ScriptedSource::inputs(inputs), id)
                .await
                .expect("resolved");
            assert!(
                matches!(resolution, Resolution::Closed(outcome) if outcome == unattributed),
                "{attribution:?}: {resolution:?}"
            );
            assert!(fixture.is_closed_as(id, unattributed));
        }
    }
}

/// A network that does not serve the lookup by hash never answers it, and
/// neither does an SDK that verifies no proofs: that refusal is all the
/// answer there is, so the wait ends as it does when no node holds a receipt.
/// Otherwise such a record would keep its intent key forever.
#[tokio::test]
async fn should_close_as_unattributed_when_the_network_does_not_serve_the_receipt_lookup() {
    type Lookup = fn() -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error>;
    let refusals: [Lookup; 2] = [lookup_not_served, lookup_without_proofs];
    let unattributed = OperationState::Unattributed {
        consumed_by_height: 60,
    };
    for refusal in refusals {
        // While the wait lasts the record is asked about again, as before.
        let fixture = Fixture::new().await;
        let id = fixture.dispatched_ago(probe(Attribution::Unknown), 0);
        let resolution = fixture
            .resolve(&ScriptedSource::answering(refusal, consumed), id)
            .await
            .expect("resolved");
        assert!(
            matches!(resolution, Resolution::NotYetAttributed { .. }),
            "{resolution:?}"
        );
        assert!(fixture.is_open_as(id, OperationState::Dispatched));

        let fixture = Fixture::new().await;
        let id = fixture.dispatched_ago(
            probe(Attribution::Unknown),
            ATTRIBUTION_WINDOW.as_secs() + 1,
        );
        fixture.pass_the_recheck_gap(id);
        let resolution = fixture
            .resolve(&ScriptedSource::answering(refusal, consumed), id)
            .await
            .expect("resolved");
        assert!(
            matches!(resolution, Resolution::Closed(outcome) if outcome == unattributed),
            "{resolution:?}"
        );
        assert!(fixture.is_closed_as(id, unattributed));
    }
}

/// The newest masternode list of the SPV client in the tests of a lost quorum key.
const NEWEST_LIST: u32 = 2_000_000;

/// The last Core height whose Platform quorum keys are below everything the client keeps.
fn last_height_without_keys() -> u32 {
    NEWEST_LIST - platform_quorum_key_window(dashcore::Network::Testnet) - 1
}

fn no_key_at(core_height: u32) -> dash_sdk::Error {
    dash_sdk::Error::ContextProviderError(ContextProviderError::QuorumHistoryNotCovered(
        core_height,
    ))
}

/// A node names the block of the operation, and the key of the quorum that signed it is older
/// than any the wallet keeps. No later look can verify that block, so the wait ends as it does
/// when no node knows the operation, and no sooner.
#[tokio::test]
async fn should_close_as_unattributed_when_the_key_of_its_block_is_gone_for_good() {
    type Failure = fn() -> dash_sdk::Error;
    let failures: [Failure; 2] = [
        || no_key_at(last_height_without_keys()),
        || {
            dash_sdk::Error::NoAvailableAddressesToRetry(Box::new(no_key_at(
                last_height_without_keys(),
            )))
        },
    ];
    for failure in failures {
        let fixture = Fixture::with_lists_to(Some(NEWEST_LIST)).await;
        let id = fixture.dispatched_ago(
            probe(Attribution::Unknown),
            QUORUM_KEY_RETENTION.as_secs() + 1,
        );
        let source = ScriptedSource::answering(move || Err(failure()), consumed);

        let first = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(
                first,
                Resolution::NotYetAttributed {
                    consumed_by_height: 60
                }
            ),
            "{first:?}"
        );
        assert!(fixture.is_open_as(id, OperationState::Dispatched));

        fixture.pass_the_recheck_gap(id);
        let second = fixture.resolve(&source, id).await.expect("resolved");

        let unattributed = OperationState::Unattributed {
            consumed_by_height: 60,
        };
        assert!(
            matches!(second, Resolution::Closed(outcome) if outcome == unattributed),
            "{second:?}"
        );
        assert!(fixture.is_closed_as(id, unattributed));
    }
}

/// The height in the error is the node's word, and a client that syncs does not have its lists
/// yet. Unless the record is old enough and the height is below the lists the client keeps, a
/// later look may still verify the block, so the record stays open.
#[tokio::test]
async fn should_keep_a_record_open_while_the_key_of_its_block_may_still_be_found() {
    let old = QUORUM_KEY_RETENTION.as_secs() + 1;
    let gone = last_height_without_keys();
    for (why, age, newest_list, core_height) in [
        (
            "a young record",
            // With time to spare, so the test does not depend on how long it takes.
            QUORUM_KEY_RETENTION.as_secs() - 60 * 60,
            Some(NEWEST_LIST),
            gone,
        ),
        ("a height the lists reach", old, Some(NEWEST_LIST), gone + 1),
        (
            "a height above the lists",
            old,
            Some(NEWEST_LIST),
            NEWEST_LIST + 1,
        ),
        ("a client that is not synced", old, None, gone),
    ] {
        let fixture = Fixture::with_lists_to(newest_list).await;
        let id = fixture.dispatched_ago(probe(Attribution::Unknown), age);
        fixture.pass_the_recheck_gap(id);
        let source = ScriptedSource::answering(move || Err(no_key_at(core_height)), consumed);

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::NotYetAttributed { .. }),
            "{why}: {resolution:?}"
        );
        assert!(fixture.is_open_as(id, OperationState::Dispatched), "{why}");
    }
}

/// A source that has no key says so in other errors too, and none of them tells whether it will
/// have the key later.
#[tokio::test]
async fn should_keep_a_record_open_at_any_age_when_the_missing_key_is_not_known_to_be_old() {
    type Failure = fn() -> ContextProviderError;
    let failures: [Failure; 3] = [
        || ContextProviderError::InvalidQuorum("not listed".to_string()),
        || ContextProviderError::QuorumSourceUnavailable("offline".to_string()),
        || ContextProviderError::Generic("not found".to_string()),
    ];
    for failure in failures {
        let fixture = Fixture::with_lists_to(Some(NEWEST_LIST)).await;
        let id = fixture.dispatched_ago(
            probe(Attribution::Unknown),
            QUORUM_KEY_RETENTION.as_secs() * 10,
        );
        fixture.pass_the_recheck_gap(id);
        let source = ScriptedSource::answering(
            move || Err(dash_sdk::Error::ContextProviderError(failure())),
            consumed,
        );

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::NotYetAttributed { .. }),
            "{:?}: {resolution:?}",
            failure()
        );
        assert!(fixture.is_open_as(id, OperationState::Dispatched));
    }
}

/// A lost key says nothing of the inputs: while they are not used, the operation may execute.
#[tokio::test]
async fn should_not_close_an_operation_that_may_execute_because_a_key_is_gone() {
    let fixture = Fixture::with_lists_to(Some(NEWEST_LIST)).await;
    let id = fixture.dispatched_ago(
        probe(Attribution::Unknown),
        QUORUM_KEY_RETENTION.as_secs() * 10,
    );
    fixture.pass_the_recheck_gap(id);
    let source = ScriptedSource::answering(
        || Err(no_key_at(last_height_without_keys())),
        still_possible,
    );

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(
        matches!(resolution, Resolution::StillPossible),
        "{resolution:?}"
    );
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
}

/// A kind whose proved read came from a node behind the block that consumed
/// the inputs saw nothing of the operation either way. That is not a look
/// the wait may end on, though every lookup by hash answered: the record
/// stays open at any age, and is read back as the same kind.
#[tokio::test]
async fn should_keep_a_record_open_when_the_kind_read_state_from_before_the_consuming_block() {
    let fixture = Fixture::over(Arc::new(HostOutboxStore::new(
        Arc::new(MemoryRows::default()) as Arc<dyn OperationRowStore>,
    )))
    .await;
    let id = fixture.dispatched_ago(
        probe(Attribution::ReadBehind),
        ATTRIBUTION_WINDOW.as_secs() + 1,
    );
    assert_eq!(
        stored(&*fixture.store, id).kind,
        probe(Attribution::ReadBehind)
    );

    let resolution = fixture
        .resolve(&ScriptedSource::inputs(consumed), id)
        .await
        .expect("resolved");

    assert!(
        matches!(
            resolution,
            Resolution::NotYetAttributed {
                consumed_by_height: 60
            }
        ),
        "{resolution:?}"
    );
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
}

#[tokio::test]
async fn should_ask_the_handler_alone_when_no_generic_read_judges_the_transition() {
    let refused = || Err(dash_sdk::Error::InvalidRequest("an asset lock".to_string()));

    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    let resolution = fixture
        .resolve(&ScriptedSource::inputs(refused), id)
        .await
        .expect("resolved");
    // Nothing shows its inputs consumed, so not knowing is not final.
    assert!(matches!(resolution, Resolution::StillPossible));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));

    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Landed { height: 90 }));
    let landed = OperationState::Landed {
        height: 90,
        by: LandedBy::Handler,
    };
    let resolution = fixture
        .resolve(&ScriptedSource::inputs(refused), id)
        .await
        .expect("resolved");
    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert!(fixture.is_closed_as(id, landed));
}

#[tokio::test]
async fn should_close_as_failed_paid_without_a_code_when_only_the_handler_shows_it() {
    let refused = || Err(dash_sdk::Error::InvalidRequest("an asset lock".to_string()));
    let failed = OperationState::FailedPaid {
        height: 80,
        code: PAID_FAILURE_CODE_NOT_KNOWN,
    };
    for source in [
        ScriptedSource::inputs(refused),
        ScriptedSource::inputs(consumed),
    ] {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched(probe(Attribution::FailedPaid { by_height: 80 }));

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::Closed(outcome) if outcome == failed),
            "{resolution:?}"
        );
        assert!(fixture.is_closed_as(id, failed));
    }
}

#[tokio::test]
async fn should_close_from_the_wait_proof_the_handler_recognises_without_another_read() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Landed { height: 33 }));
    let source = ScriptedSource::answering(unreachable_read, unreachable_read);
    let result = StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::default());
    let metadata = ResponseMetadata::default();
    let landed = OperationState::Landed {
        height: 33,
        by: LandedBy::Handler,
    };

    let resolution = fixture
        .outbox
        .resolve(
            &source,
            &fixture.wallet,
            id,
            Some(WaitProof {
                result: &result,
                metadata: &metadata,
                receipt: None,
            }),
        )
        .await
        .expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert_eq!((source.status_reads(), source.outcome_reads()), (0, 0));

    // A proof the handler does not recognise decides nothing by itself.
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::NotLanded));
    let source = ScriptedSource::inputs(still_possible);
    let resolution = fixture
        .outbox
        .resolve(
            &source,
            &fixture.wallet,
            id,
            Some(WaitProof {
                result: &result,
                metadata: &metadata,
                receipt: None,
            }),
        )
        .await
        .expect("resolved");
    assert!(matches!(resolution, Resolution::StillPossible));
}

/// The wait's own receipt is the proof the lookup by hash would give, so an operation it shows
/// in a block is closed though no node answers a read. One with an error decides nothing here:
/// the wait reports such a refusal as its error, and the reads say what became of it.
#[tokio::test]
async fn should_close_from_the_receipt_of_the_wait_without_another_read() {
    let result = StateTransitionProofResult::VerifiedTokenBalanceAbsence(Identifier::default());
    let metadata = ResponseMetadata::default();
    let wait = |code| WaitProof {
        result: &result,
        metadata: &metadata,
        receipt: in_block(33, code),
    };

    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    let source = ScriptedSource::answering(unreachable_read, unreachable_read);
    let landed = OperationState::Landed {
        height: 33,
        by: LandedBy::Hash,
    };
    let resolution = fixture
        .outbox
        .resolve(&source, &fixture.wallet, id, Some(wait(0)))
        .await
        .expect("resolved");
    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert!(fixture.is_closed_as(id, landed));
    assert_eq!((source.status_reads(), source.outcome_reads()), (0, 0));

    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    let source = ScriptedSource::inputs(still_possible);
    let resolution = fixture
        .outbox
        .resolve(&source, &fixture.wallet, id, Some(wait(40_000)))
        .await
        .expect("resolved");
    assert!(matches!(resolution, Resolution::StillPossible));
    assert_eq!(source.status_reads(), 1);
}

#[tokio::test]
async fn should_leave_the_record_unchanged_when_the_proven_read_fails() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Landed { height: 1 }));
    let source = ScriptedSource::inputs(unreachable_read);

    let resolution = fixture.resolve(&source, id).await;

    assert!(matches!(resolution, Err(ResolveError::Source(_))));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
}

#[tokio::test]
async fn should_refuse_to_resolve_what_was_never_dispatched_or_is_another_wallets() {
    let fixture = Fixture::new().await;
    let source = ScriptedSource::inputs(still_possible);
    let recorded = inserted(
        &*fixture.store,
        operation(fixture.wallet_id, "recorded", &[]),
    );
    let foreign = dispatched(&*fixture.store, OTHER_WALLET, probe(Attribution::Unknown));

    assert!(matches!(
        fixture.resolve(&source, recorded).await,
        Err(ResolveError::NotDispatched(id)) if id == recorded
    ));
    assert!(matches!(
        fixture.resolve(&source, foreign).await,
        Err(ResolveError::OtherWallet(id)) if id == foreign
    ));
    assert!(matches!(
        fixture.resolve(&source, OperationId([9; 16])).await,
        Err(ResolveError::NotFound(_))
    ));
    assert_eq!(source.status_reads(), 0);
}

#[tokio::test]
async fn should_not_change_state_on_any_node_answer_to_a_rebroadcast() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));

    // Refused before anything was sent.
    let delivery = fixture
        .outbox
        .rebroadcast_once(&sdk_without_addresses(), &fixture.wallet, id)
        .await
        .expect("rebroadcast");
    assert!(matches!(delivery, BroadcastDelivery::NeverDelivered(_)));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));

    // A dispatch that may have been delivered.
    let (sdk, _port) = sdk_refusing_connections();
    let delivery = fixture
        .outbox
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await
        .expect("rebroadcast");
    assert!(matches!(delivery, BroadcastDelivery::MaybeDelivered(_)));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));

    let record = stored(&*fixture.store, id);
    assert_eq!(record.rebroadcasts, 2);
    assert_eq!(record.attempts, vec![attempt_claimed()]);

    // A node that admits the bytes.
    let mut sdk = dash_sdk::Sdk::new_mock();
    admit_broadcasts_of(&mut sdk, &record);
    let delivery = fixture
        .outbox
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await
        .expect("rebroadcast");
    assert!(matches!(delivery, BroadcastDelivery::Admitted));
    assert!(fixture.is_open_as(id, OperationState::Dispatched));

    let record = stored(&*fixture.store, id);
    assert_eq!(record.rebroadcasts, 3);
    assert_eq!(record.attempts, vec![attempt_admitted()]);
}

/// [`attempt`] after its dispatch was claimed.
fn attempt_claimed() -> Attempt {
    Attempt {
        dispatch: DispatchState::MaybeSent,
        ..attempt()
    }
}

/// [`attempt`] after a node admitted it.
fn attempt_admitted() -> Attempt {
    Attempt {
        dispatch: DispatchState::Admitted,
        ..attempt()
    }
}

/// The first send left the attempt as one that may have been sent. A node
/// that admits the same bytes later is noted on it, so the record no longer
/// reads as one no node admitted, and a later answer does not take that back.
#[tokio::test]
async fn should_note_an_admission_a_rebroadcast_proved() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    assert_eq!(
        stored(&*fixture.store, id).attempts,
        vec![attempt_claimed()]
    );
    let mut admitting = dash_sdk::Sdk::new_mock();
    admit_broadcasts_of(&mut admitting, &stored(&*fixture.store, id));

    let delivery = fixture
        .outbox
        .rebroadcast_once(&admitting, &fixture.wallet, id)
        .await
        .expect("rebroadcast");

    assert!(
        matches!(delivery, BroadcastDelivery::Admitted),
        "{delivery:?}"
    );
    assert_eq!(
        stored(&*fixture.store, id).attempts,
        vec![attempt_admitted()]
    );

    // Another node answers nothing of them.
    let silent = dash_sdk::Sdk::new_mock();
    let delivery = fixture
        .outbox
        .rebroadcast_once(&silent, &fixture.wallet, id)
        .await
        .expect("rebroadcast");
    assert!(
        matches!(delivery, BroadcastDelivery::MaybeDelivered(_)),
        "{delivery:?}"
    );
    assert_eq!(
        stored(&*fixture.store, id).attempts,
        vec![attempt_admitted()]
    );
}

/// The operation is signed again while its earlier bytes are on their way
/// once more. The node that admits those says nothing of the new attempt.
#[tokio::test]
async fn should_not_note_an_admission_on_an_attempt_recorded_while_the_earlier_one_was_sent() {
    let fixture = Fixture::new().await;
    let id = dispatched_on_asset_lock(
        &*fixture.store,
        fixture.wallet_id,
        further_probe(Attribution::Unknown),
        1,
    );
    let mut admitting = dash_sdk::Sdk::new_mock();
    admit_broadcasts_of(&mut admitting, &stored(&*fixture.store, id));
    fixture.store.after("note_rebroadcast", move |store| {
        store
            .record_attempt(id, asset_lock_attempt(1, 1))
            .expect("signed again");
    });

    let delivery = fixture
        .outbox
        .rebroadcast_once(&admitting, &fixture.wallet, id)
        .await
        .expect("rebroadcast");

    assert!(
        matches!(delivery, BroadcastDelivery::Admitted),
        "{delivery:?}"
    );
    let record = stored(&*fixture.store, id);
    assert_eq!(record.attempts[0].dispatch, DispatchState::MaybeSent);
    assert_eq!(record.attempts[1], asset_lock_attempt(1, 1));
}

/// A resolution that closes the operation while its bytes are on their way
/// leaves nothing to note an admission on. The send is not an error for it,
/// and the outcome stands.
#[tokio::test]
async fn should_not_fail_a_rebroadcast_a_node_admitted_after_the_operation_was_resolved() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    let mut sdk = dash_sdk::Sdk::new_mock();
    admit_broadcasts_of(&mut sdk, &stored(&*fixture.store, id));
    let landed = OperationState::Landed {
        height: 40,
        by: LandedBy::Hash,
    };
    fixture.store.after("note_rebroadcast", move |store| {
        store.set_outcome(id, landed).expect("resolved");
    });

    let delivery = fixture
        .outbox
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await;

    assert!(
        matches!(delivery, Ok(BroadcastDelivery::Admitted)),
        "{delivery:?}"
    );
    // The admission was offered to the record, which refused it.
    assert_eq!(fixture.store.count("note_delivery"), 1);
    let record = stored(&*fixture.store, id);
    assert_eq!(record.state, landed);
    assert_eq!(record.attempts, vec![attempt_claimed()]);
}

#[tokio::test]
async fn should_mark_applied_only_after_a_durable_store() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(storing_probe(Attribution::Unknown));
    let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
    let stores = fixture.stores();

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(_)));
    assert_eq!(fixture.stores(), stores + 1);
    let calls = fixture.store.calls();
    assert_eq!(&calls[calls.len() - 2..], ["set_outcome", "mark_applied"]);
}

#[tokio::test]
async fn should_keep_the_operation_unapplied_when_the_store_fails_and_apply_again_on_the_next_resolve(
) {
    for kind in [PersistenceErrorKind::Transient, PersistenceErrorKind::Fatal] {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched(storing_probe(Attribution::Unknown));
        let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
        let landed = OperationState::Landed {
            height: 77,
            by: LandedBy::Hash,
        };
        fixture.persister.fail_next_store(kind);

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(
                &resolution,
                Resolution::NotApplied {
                    outcome,
                    error: ApplyError::NotDurable(_)
                } if *outcome == landed
            ),
            "{resolution:?}"
        );
        // The outcome is kept, and the record still holds what it held.
        assert!(fixture.is_open_as(id, landed));
        assert!(!fixture.store.calls().contains(&"mark_applied"));

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
        assert!(fixture.is_closed_as(id, landed));
        // From the recorded outcome: the network was not asked again.
        assert_eq!(source.status_reads(), 1);
    }
}

#[tokio::test]
async fn should_apply_nothing_for_a_wallet_that_is_no_longer_the_current_generation() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(storing_probe(Attribution::Unknown));
    let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
    let landed = OperationState::Landed {
        height: 77,
        by: LandedBy::Hash,
    };
    fixture
        .manager
        .remove_wallet(&fixture.wallet_id)
        .await
        .expect("remove");
    let stores = fixture.stores();

    // Through the handle taken before the removal.
    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(
        matches!(
            &resolution,
            Resolution::NotApplied {
                outcome,
                error: ApplyError::WalletRemoved
            } if *outcome == landed
        ),
        "{resolution:?}"
    );
    assert_eq!(fixture.stores(), stores);
    assert!(fixture.is_open_as(id, landed));
}

#[tokio::test]
async fn should_apply_twice_without_harm_after_a_stop_between_the_store_and_the_mark() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(storing_probe(Attribution::Unknown));
    let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
    let landed = OperationState::Landed {
        height: 77,
        by: LandedBy::Hash,
    };
    let stores = fixture.stores();
    // The outcome reaches the wallet's state, and the record's close does
    // not reach the store: what a kill between the two leaves.
    fixture.store.fail("mark_applied");

    let resolution = fixture.resolve(&source, id).await;

    assert!(matches!(resolution, Err(ResolveError::Store(_))));
    assert_eq!(fixture.stores(), stores + 1);
    assert!(fixture.is_open_as(id, landed));

    fixture.store.heal();
    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert_eq!(fixture.stores(), stores + 2);
    assert!(fixture.is_closed_as(id, landed));

    // Closed is closed: resolving again reads and writes nothing.
    let resolution = fixture.resolve(&source, id).await.expect("resolved");
    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert_eq!(fixture.stores(), stores + 2);
    assert_eq!(source.status_reads(), 1);
}

#[tokio::test]
async fn should_resolve_an_operation_one_resolver_at_a_time() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(storing_probe(Attribution::Unknown));
    let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
    let landed = OperationState::Landed {
        height: 77,
        by: LandedBy::Hash,
    };
    let stores = fixture.stores();
    // Another resolver of the operation is at work.
    let lock = fixture.outbox.resolving_lock(id);
    let other = lock.lock().await;

    {
        let resolve = fixture.resolve(&source, id);
        tokio::pin!(resolve);
        assert!(futures::poll!(resolve.as_mut()).is_pending());
        // It read and wrote nothing while it waited.
        assert_eq!(source.status_reads(), 0);
        assert_eq!(fixture.stores(), stores);

        drop(other);
        let resolution = resolve.await.expect("resolved");
        assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    }
    assert_eq!(fixture.stores(), stores + 1);

    // What the next resolver finds is the closed record: nothing to apply.
    let resolution = fixture.resolve(&source, id).await.expect("resolved");
    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert_eq!(fixture.stores(), stores + 1);
}

#[tokio::test]
async fn should_not_rebroadcast_for_a_wallet_that_was_removed() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    fixture
        .manager
        .remove_wallet(&fixture.wallet_id)
        .await
        .expect("remove");
    let (sdk, _port) = sdk_refusing_connections();

    let delivery = fixture
        .outbox
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await;

    assert!(
        matches!(delivery, Err(ResolveError::WalletRemoved(removed)) if removed == id),
        "{delivery:?}"
    );
    assert!(!fixture.store.calls().contains(&"note_rebroadcast"));
}

#[tokio::test]
async fn should_keep_an_operation_a_rebroadcast_may_have_sent_when_the_first_send_sent_nothing() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::Unknown));
    let (sdk, _port) = sdk_refusing_connections();
    fixture
        .outbox
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await
        .expect("rebroadcast");

    // What the first send does when none of its own dispatches was sent.
    let withdrawn = fixture.store.withdraw(id);

    assert!(
        matches!(withdrawn, Err(OutboxStoreError::NotAllowed { .. })),
        "{withdrawn:?}"
    );
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
}

#[tokio::test]
async fn should_replay_with_the_recorded_decoder_after_an_sdk_upgrade() {
    let fixture = Fixture::new().await;
    let id = inserted(
        &*fixture.store,
        operation(fixture.wallet_id, "intent", &[gate(1)]),
    );
    // PV13 accepted a trailing byte. The PV14 decoder requires exact consumption.
    let mut saved = attempt();
    saved.protocol_version = 13;
    saved.bytes.push(0);
    saved.hash = hash_single(&saved.bytes);
    fixture.store.record_attempt(id, saved).unwrap();
    fixture.store.claim_dispatch(id, now()).unwrap();

    // Getting as far as transport requires decoding with the stored version
    // on every dispatch. A local codec error is classified as maybe delivered.
    let delivery = fixture
        .outbox
        .rebroadcast_once(&sdk_without_addresses(), &fixture.wallet, id)
        .await
        .unwrap();
    assert!(
        matches!(delivery, BroadcastDelivery::NeverDelivered(_)),
        "{delivery:?}"
    );
}

/// Proved reads for an operation with several attempts: the block that
/// holds each attempt, by the attempt's hash, and no generic read of its
/// inputs, as for a transition an asset lock funds.
#[derive(Default)]
struct AttemptReads {
    /// The height and the result code of the block result of each attempt
    /// a block holds.
    in_block: Vec<([u8; 32], u64, u32)>,
    /// The attempts whose lookup gives no answer.
    unanswered: Vec<[u8; 32]>,
    /// The attempts in a block whose quorum key is gone.
    without_key: Vec<[u8; 32]>,
    /// The attempt whose lookup never ends.
    hanging: Option<[u8; 32]>,
    /// Whether the read of the inputs gives no answer.
    inputs_unreachable: bool,
    /// The hashes asked about, in order.
    asked: Mutex<Vec<[u8; 32]>>,
}

impl AttemptReads {
    /// Reads under which a block at `height` holds `attempt` with `code`.
    fn holding(mut self, attempt: &Attempt, height: u64, code: u32) -> Self {
        self.in_block.push((attempt.hash, height, code));
        self
    }

    /// Reads under which the lookup of `attempt` gives no answer.
    fn not_answering(mut self, attempt: &Attempt) -> Self {
        self.unanswered.push(attempt.hash);
        self
    }

    fn asked(&self) -> Vec<[u8; 32]> {
        self.asked.lock().expect("asked").clone()
    }
}

impl OutcomeSource for AttemptReads {
    async fn receipt(
        &self,
        raw: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
        let hash = raw.id();
        self.asked.lock().expect("asked").push(hash);
        if self.hanging == Some(hash) {
            return std::future::pending().await;
        }
        if self.unanswered.contains(&hash) {
            return unreachable_read();
        }
        if self.without_key.contains(&hash) {
            return Err(no_key_at(last_height_without_keys()));
        }
        Ok(self
            .in_block
            .iter()
            .find(|(held, ..)| *held == hash)
            .and_then(|(_, height, code)| in_block(*height, *code)))
    }

    async fn outcome(&self, _: &StateTransition) -> Result<TransitionOutcome, dash_sdk::Error> {
        if self.inputs_unreachable {
            return unreachable_read();
        }
        Err(dash_sdk::Error::InvalidRequest("an asset lock".to_string()))
    }
}

impl Fixture {
    /// A dispatched operation that holds the asset lock outpoint numbered 1
    /// and was signed and sent twice over it: the two attempts, oldest first.
    fn dispatched_with_two_attempts(
        &self,
        attribution: Attribution,
    ) -> (OperationId, [Attempt; 2]) {
        let (id, attempts) = self.dispatched_with_an_unsent_attempt(attribution);
        self.store
            .note_delivery(id, DispatchState::MaybeSent)
            .expect("the further attempt is sent");
        (id, attempts)
    }

    /// The same operation when the process stopped before the second attempt
    /// was handed to a node.
    fn dispatched_with_an_unsent_attempt(
        &self,
        attribution: Attribution,
    ) -> (OperationId, [Attempt; 2]) {
        let id =
            dispatched_on_asset_lock(&*self.store, self.wallet_id, further_probe(attribution), 1);
        let attempts = [asset_lock_attempt(1, 0), asset_lock_attempt(1, 1)];
        self.store
            .record_attempt(id, attempts[1].clone())
            .expect("a further attempt");
        (id, attempts)
    }

    async fn resolve_from(
        &self,
        reads: &AttemptReads,
        id: OperationId,
    ) -> Result<Resolution, ResolveError> {
        self.outbox.resolve(reads, &self.wallet, id, None).await
    }

    /// Whether the operation's outpoint is free for another operation.
    fn out_point_is_free(&self) -> bool {
        self.store
            .gate_holder(self.wallet_id, &[out_point_gate(1)])
            .expect("holder")
            .is_none()
    }
}

#[tokio::test]
async fn should_find_a_receipt_for_an_earlier_attempt_after_a_later_one_was_sent() {
    let fixture = Fixture::new().await;
    let (id, [earlier, later]) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
    let reads = AttemptReads::default().holding(&earlier, 40, 0);
    let landed = OperationState::Landed {
        height: 40,
        by: LandedBy::Hash,
    };

    let resolution = fixture
        .outbox
        .resolve(&reads, &fixture.wallet, id, None)
        .await
        .expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert_eq!(reads.asked(), [earlier.hash]);
    let record = stored(&*fixture.store, id);
    assert!(record.state == landed && record.applied && !record.is_open());
    assert!(fixture.out_point_is_free());

    // And for the later one, whatever the earlier one came to.
    let fixture = Fixture::new().await;
    let (id, [earlier, later_again]) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
    assert_eq!(later, later_again);
    let reads = AttemptReads::default()
        .holding(&earlier, 30, 1_005)
        .holding(&later, 40, 0);

    let resolution = fixture
        .outbox
        .resolve(&reads, &fixture.wallet, id, None)
        .await
        .expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(outcome) if outcome == landed));
    assert_eq!(reads.asked(), [earlier.hash, later.hash]);
}

const FAILED: (u64, u32) = (30, 1_005);

const ATTEMPT_FAILED_PAID: OperationState = OperationState::AttemptFailedPaid {
    height: FAILED.0,
    code: FAILED.1,
};

const FAILED_PAID: OperationState = OperationState::FailedPaid {
    height: FAILED.0,
    code: FAILED.1,
};

/// What a handler that answers [`Attribution::AttemptFailedPaid`] by height 50
/// leaves.
const ATTEMPT_FAILED_WITHOUT_A_CODE: OperationState = OperationState::AttemptFailedPaid {
    height: 50,
    code: PAID_FAILURE_CODE_NOT_KNOWN,
};

/// Whichever attempt failed, and whether the lookup of the other one found
/// nothing or gave no answer: the other may still execute, so the operation
/// is not closed, and nothing of it is sent again.
#[tokio::test]
async fn should_stay_open_and_send_nothing_more_when_an_attempt_failed_paid_and_another_has_no_receipt(
) {
    for (failed_first, answered) in [(true, true), (false, true), (true, false), (false, false)] {
        let fixture = Fixture::new().await;
        let (id, [earlier, later]) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
        let (failed, other) = if failed_first {
            (&earlier, &later)
        } else {
            (&later, &earlier)
        };
        let mut reads = AttemptReads::default().holding(failed, FAILED.0, FAILED.1);
        if !answered {
            reads = reads.not_answering(other);
        }

        let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");

        assert!(
            matches!(
                resolution,
                Resolution::AttemptFailedPaid {
                    height: 30,
                    code: 1_005
                }
            ),
            "{resolution:?}"
        );
        assert_eq!(reads.asked(), [earlier.hash, later.hash]);
        let record = stored(&*fixture.store, id);
        assert_eq!(record.state, ATTEMPT_FAILED_PAID);
        assert!(record.is_open() && !fixture.out_point_is_free());

        let (sdk, _port) = sdk_refusing_connections();
        assert!(matches!(
            fixture
                .outbox
                .rebroadcast_once(&sdk, &fixture.wallet, id)
                .await,
            Err(ResolveError::NotDispatched(refused)) if refused == id
        ));
        let further = fixture
            .outbox
            .send_further_attempt(
                &sdk,
                &fixture.wallet,
                id,
                &asset_lock_transition(1, 2),
                None,
                || {},
                sdk.version(),
            )
            .await;
        assert!(further.is_err(), "{further:?}");
        assert_eq!(stored(&*fixture.store, id), record);
    }
}

#[tokio::test]
async fn should_close_as_failed_and_paid_when_every_attempt_failed() {
    let fixture = Fixture::new().await;
    let (id, [earlier, later]) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
    let reads = AttemptReads::default()
        .holding(&earlier, FAILED.0, FAILED.1)
        .holding(&later, 35, 2_000);

    let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");

    assert!(
        matches!(resolution, Resolution::Closed(outcome) if outcome == FAILED_PAID),
        "{resolution:?}"
    );
    assert!(fixture.out_point_is_free());
}

/// The bytes of an attempt are stored before it is marked as sent. A process
/// that stops in between leaves an attempt no node was given: it is in no
/// block, and once the other one failed it is not sent, so nothing is left to
/// wait for.
#[tokio::test]
async fn should_close_as_failed_and_paid_when_the_other_attempt_was_never_sent() {
    let fixture = Fixture::new().await;
    let (id, [earlier, _]) = fixture.dispatched_with_an_unsent_attempt(Attribution::Unknown);
    let reads = AttemptReads::default().holding(&earlier, FAILED.0, FAILED.1);

    let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");

    assert!(
        matches!(resolution, Resolution::Closed(outcome) if outcome == FAILED_PAID),
        "{resolution:?}"
    );
    assert!(fixture.out_point_is_free());
}

/// A rebroadcast does not wait for a resolver, so it can send that attempt
/// after the resolver read the record.
#[tokio::test]
async fn should_stay_open_when_the_other_attempt_was_sent_during_the_look() {
    let fixture = Fixture::new().await;
    let (id, [earlier, _]) = fixture.dispatched_with_an_unsent_attempt(Attribution::Unknown);
    let reads = AttemptReads::default().holding(&earlier, FAILED.0, FAILED.1);
    fixture.store.after("get", move |store| {
        // Refused once the failure is stored.
        let _ = store.note_rebroadcast(id, now());
    });

    let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");

    assert!(
        matches!(resolution, Resolution::AttemptFailedPaid { .. }),
        "{resolution:?}"
    );
    let record = stored(&*fixture.store, id);
    assert!(record.is_open() && record.state == ATTEMPT_FAILED_PAID);
    assert_eq!(record.rebroadcasts, 1);
    assert_eq!(record.attempts[1].dispatch, DispatchState::MaybeSent);
}

/// A process that stops during the lookups that follow keeps the failure
/// too, so the other attempt is not sent again after a restart.
#[tokio::test]
async fn should_store_a_paid_failure_before_the_next_attempt_is_looked_up() {
    let fixture = Fixture::new().await;
    let (id, [earlier, later]) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
    let mut reads = AttemptReads::default().holding(&earlier, FAILED.0, FAILED.1);
    reads.hanging = Some(later.hash);

    let stopped =
        tokio::time::timeout(Duration::from_millis(50), fixture.resolve_from(&reads, id)).await;

    assert!(stopped.is_err(), "{stopped:?}");
    assert_eq!(reads.asked(), [earlier.hash, later.hash]);
    assert_eq!(stored(&*fixture.store, id).state, ATTEMPT_FAILED_PAID);
}

/// A resolver can find the failure while the other attempt is being sent
/// again: what was not handed to a node by then is not.
#[tokio::test]
async fn should_stop_a_rebroadcast_under_way_once_an_attempt_failed_paid() {
    let fixture = Fixture::new().await;
    let (id, _) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
    fixture.store.after("note_rebroadcast", move |store| {
        store
            .set_outcome(id, ATTEMPT_FAILED_PAID)
            .expect("a resolver's finding");
    });
    let (sdk, _port) = sdk_refusing_connections();

    let sent = fixture
        .outbox
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await;

    assert!(
        matches!(sent, Err(ResolveError::NotDispatched(refused)) if refused == id),
        "{sent:?}"
    );
}

/// Each look asks the same again. The failure stays known when its own
/// lookup no longer answers, it is written once, and the receipt of the
/// other attempt decides the operation whenever it is found.
#[tokio::test]
async fn should_close_when_a_later_look_finds_the_receipt_of_the_other_attempt() {
    let landed = OperationState::Landed {
        height: 40,
        by: LandedBy::Hash,
    };
    for (code, outcome) in [(0, landed), (2_000, FAILED_PAID)] {
        let fixture = Fixture::new().await;
        let (id, [earlier, later]) = fixture.dispatched_with_two_attempts(Attribution::Unknown);
        let first_look = AttemptReads::default().holding(&earlier, FAILED.0, FAILED.1);
        let no_answer = AttemptReads::default()
            .not_answering(&earlier)
            .not_answering(&later);
        for reads in [&first_look, &no_answer, &first_look] {
            let resolution = fixture.resolve_from(reads, id).await.expect("resolved");
            assert!(
                matches!(
                    resolution,
                    Resolution::AttemptFailedPaid {
                        height: 30,
                        code: 1_005
                    }
                ),
                "{resolution:?}"
            );
        }
        assert_eq!(fixture.store.count("set_outcome"), 1);

        let both = AttemptReads::default()
            .holding(&earlier, FAILED.0, FAILED.1)
            .holding(&later, 40, code);
        let resolution = fixture.resolve_from(&both, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::Closed(closed) if closed == outcome),
            "{resolution:?}"
        );
        assert!(fixture.out_point_is_free());
    }
}

/// The handler is asked as it is when no attempt is known to have failed,
/// and what it proves decides. An input proved consumed without the effect
/// leaves the paid failure as what became of the operation.
#[tokio::test]
async fn should_ask_the_handler_when_an_attempt_failed_paid_and_another_has_no_receipt() {
    let landed = OperationState::Landed {
        height: 50,
        by: LandedBy::Handler,
    };
    for (attribution, outcome) in [
        (Attribution::Landed { height: 50 }, landed),
        (Attribution::NotLanded, FAILED_PAID),
        // The block gives the code of the error, which the handler does not.
        (Attribution::FailedPaid { by_height: 50 }, FAILED_PAID),
    ] {
        let fixture = Fixture::new().await;
        let (id, [earlier, _]) = fixture.dispatched_with_two_attempts(attribution);
        let reads = AttemptReads::default().holding(&earlier, FAILED.0, FAILED.1);

        let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::Closed(closed) if closed == outcome),
            "{attribution:?}: {resolution:?}"
        );
        assert_eq!(stored(&*fixture.store, id).state, outcome);
        assert!(fixture.out_point_is_free());
    }
}

/// What the handler reads from state stops the sends as a block result does:
/// another send could pay again.
#[tokio::test]
async fn should_send_nothing_more_once_state_shows_that_an_attempt_failed_paid() {
    let fixture = Fixture::new().await;
    let (id, _) =
        fixture.dispatched_with_two_attempts(Attribution::AttemptFailedPaid { by_height: 50 });

    for _ in 0..2 {
        let resolution = fixture
            .resolve_from(&AttemptReads::default(), id)
            .await
            .expect("resolved");
        assert!(
            matches!(
                resolution,
                Resolution::AttemptFailedPaid {
                    height: 50,
                    code: PAID_FAILURE_CODE_NOT_KNOWN
                }
            ),
            "{resolution:?}"
        );
    }

    let record = stored(&*fixture.store, id);
    assert_eq!(record.state, ATTEMPT_FAILED_WITHOUT_A_CODE);
    assert!(record.is_open() && !fixture.out_point_is_free());
    assert_eq!(fixture.store.count("set_outcome"), 1);
    let (sdk, _port) = sdk_refusing_connections();
    assert!(matches!(
        fixture
            .outbox
            .rebroadcast_once(&sdk, &fixture.wallet, id)
            .await,
        Err(ResolveError::NotDispatched(refused)) if refused == id
    ));
    let further = fixture
        .outbox
        .send_further_attempt(
            &sdk,
            &fixture.wallet,
            id,
            &asset_lock_transition(1, 2),
            None,
            || {},
            sdk.version(),
        )
        .await;
    assert!(further.is_err(), "{further:?}");
    assert_eq!(stored(&*fixture.store, id), record);
}

/// State does not show the code of the error. The block of the attempt gives
/// it whenever it is found, and what state shows later does not take it away.
#[tokio::test]
async fn should_keep_the_code_a_block_gives_whether_state_showed_the_failure_before_or_after() {
    for failed_first in [true, false] {
        let fixture = Fixture::new().await;
        let (id, [earlier, later]) =
            fixture.dispatched_with_two_attempts(Attribution::AttemptFailedPaid { by_height: 50 });
        let failed = if failed_first { &earlier } else { &later };
        for (reads, state) in [
            (AttemptReads::default(), ATTEMPT_FAILED_WITHOUT_A_CODE),
            (
                AttemptReads::default().holding(failed, FAILED.0, FAILED.1),
                ATTEMPT_FAILED_PAID,
            ),
            (AttemptReads::default(), ATTEMPT_FAILED_PAID),
        ] {
            fixture.resolve_from(&reads, id).await.expect("resolved");
            assert_eq!(stored(&*fixture.store, id).state, state);
        }
        assert_eq!(fixture.store.count("set_outcome"), 2);
    }
}

#[tokio::test]
async fn should_close_by_the_block_results_after_state_showed_that_an_attempt_failed_paid() {
    let landed = OperationState::Landed {
        height: 40,
        by: LandedBy::Hash,
    };
    for (code, outcome) in [(0, landed), (2_000, FAILED_PAID)] {
        let fixture = Fixture::new().await;
        let (id, [earlier, later]) =
            fixture.dispatched_with_two_attempts(Attribution::AttemptFailedPaid { by_height: 50 });
        fixture
            .resolve_from(&AttemptReads::default(), id)
            .await
            .expect("resolved");
        let both = AttemptReads::default()
            .holding(&earlier, FAILED.0, FAILED.1)
            .holding(&later, 40, code);

        let resolution = fixture.resolve_from(&both, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::Closed(closed) if closed == outcome),
            "{resolution:?}"
        );
        assert!(fixture.out_point_is_free());
    }
}

/// A process stopped before it sent the second attempt, and a rebroadcast can
/// send it while state is read: it may execute then, though every attempt sent
/// before failed.
#[tokio::test]
async fn should_close_on_a_failure_of_every_sent_attempt_only_while_no_other_is_sent() {
    for sent_during_the_look in [false, true] {
        let fixture = Fixture::new().await;
        let (id, _) =
            fixture.dispatched_with_an_unsent_attempt(Attribution::FailedPaid { by_height: 50 });
        if sent_during_the_look {
            fixture.store.after("get", move |store| {
                // Refused once the failure is stored.
                let _ = store.note_rebroadcast(id, now());
            });
        }

        let resolution = fixture
            .resolve_from(&AttemptReads::default(), id)
            .await
            .expect("resolved");

        let record = stored(&*fixture.store, id);
        if sent_during_the_look {
            assert!(
                matches!(resolution, Resolution::AttemptFailedPaid { height: 50, .. }),
                "{resolution:?}"
            );
            assert_eq!(record.state, ATTEMPT_FAILED_WITHOUT_A_CODE);
            assert_eq!(record.attempts[1].dispatch, DispatchState::MaybeSent);
            assert!(record.is_open());
        } else {
            let failed = OperationState::FailedPaid {
                height: 50,
                code: PAID_FAILURE_CODE_NOT_KNOWN,
            };
            assert!(
                matches!(resolution, Resolution::Closed(outcome) if outcome == failed),
                "{resolution:?}"
            );
            assert!(fixture.out_point_is_free());
        }
    }
}

/// What every kind that signs once relies on: a paid failure of its one
/// attempt is its outcome, written once, and never leaves it open.
#[tokio::test]
async fn should_close_an_operation_signed_once_on_a_failure_that_state_shows() {
    let refused = || Err(dash_sdk::Error::InvalidRequest("an asset lock".to_string()));
    for attribution in [
        Attribution::FailedPaid { by_height: 50 },
        Attribution::AttemptFailedPaid { by_height: 50 },
    ] {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched(probe(attribution));

        let resolution = fixture
            .resolve(&ScriptedSource::inputs(refused), id)
            .await
            .expect("resolved");

        let failed = OperationState::FailedPaid {
            height: 50,
            code: PAID_FAILURE_CODE_NOT_KNOWN,
        };
        assert!(
            matches!(resolution, Resolution::Closed(outcome) if outcome == failed),
            "{attribution:?}: {resolution:?}"
        );
        assert_eq!(fixture.store.count("set_outcome"), 1);
    }
}

/// With the inputs proved consumed no attempt is left to be sent, and the
/// failure of one does not show what consumed them.
#[tokio::test]
async fn should_not_take_a_failed_attempt_for_what_consumed_the_inputs() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(probe(Attribution::AttemptFailedPaid { by_height: 50 }));

    let resolution = fixture
        .resolve(&ScriptedSource::inputs(consumed), id)
        .await
        .expect("resolved");

    assert!(
        matches!(
            resolution,
            Resolution::NotYetAttributed {
                consumed_by_height: 60
            }
        ),
        "{resolution:?}"
    );
    assert!(fixture.is_open_as(id, OperationState::Dispatched));
}

/// An input consumed with nothing to show by what may have been consumed by
/// the attempt that did not fail: it is asked about while the window lasts,
/// and the operation is not reported as failed after it.
#[tokio::test]
async fn should_not_report_a_failure_when_the_other_attempt_may_have_consumed_the_input() {
    let unattributed = OperationState::Unattributed {
        consumed_by_height: 70,
    };
    for (age, state) in [
        (0, ATTEMPT_FAILED_PAID),
        (ATTRIBUTION_WINDOW.as_secs() + 1, unattributed),
    ] {
        let fixture = Fixture::new().await;
        let id = inserted(
            &*fixture.store,
            NewOperation {
                kind: further_probe(Attribution::InputConsumed { by_height: 70 }),
                created_at: now() - age,
                ..operation(fixture.wallet_id, "intent", &[out_point_gate(1)])
            },
        );
        let attempts = [asset_lock_attempt(1, 0), asset_lock_attempt(1, 1)];
        fixture
            .store
            .record_attempt(id, attempts[0].clone())
            .expect("an attempt");
        fixture.store.claim_dispatch(id, now()).expect("claimed");
        fixture
            .store
            .record_attempt(id, attempts[1].clone())
            .expect("a further attempt");
        fixture
            .store
            .note_delivery(id, DispatchState::MaybeSent)
            .expect("the further attempt is sent");
        fixture.pass_the_recheck_gap(id);
        let reads = AttemptReads::default().holding(&attempts[0], FAILED.0, FAILED.1);

        let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");

        match resolution {
            Resolution::NotYetAttributed { consumed_by_height } => {
                assert_eq!((age, consumed_by_height), (0, 70))
            }
            Resolution::Closed(outcome) => assert_eq!(outcome, unattributed),
            other => panic!("{other:?}"),
        }
        assert_eq!(stored(&*fixture.store, id).state, state);
    }
}

/// The failure is stored before anything else is read, so a read that fails
/// after it does not leave the other attempt to be sent again. A failure the
/// store did not keep is found again by the next look.
#[tokio::test]
async fn should_store_a_paid_failure_before_the_read_that_follows_it() {
    let fixture = Fixture::new().await;
    let (id, [earlier, _]) = fixture.dispatched_with_two_attempts(Attribution::NotLanded);
    let mut reads = AttemptReads::default().holding(&earlier, FAILED.0, FAILED.1);
    reads.inputs_unreachable = true;

    fixture.store.fail("set_outcome");
    let resolution = fixture.resolve_from(&reads, id).await;
    assert!(
        matches!(resolution, Err(ResolveError::Store(_))),
        "{resolution:?}"
    );
    assert_eq!(
        stored(&*fixture.store, id).state,
        OperationState::Dispatched
    );
    fixture.store.heal();

    let resolution = fixture.resolve_from(&reads, id).await;
    assert!(
        matches!(resolution, Err(ResolveError::Source(_))),
        "{resolution:?}"
    );
    assert_eq!(stored(&*fixture.store, id).state, ATTEMPT_FAILED_PAID);

    reads.inputs_unreachable = false;
    let resolution = fixture.resolve_from(&reads, id).await.expect("resolved");
    assert!(
        matches!(resolution, Resolution::Closed(outcome) if outcome == FAILED_PAID),
        "{resolution:?}"
    );
}

#[tokio::test]
async fn should_close_as_unattributed_after_the_window_when_the_handler_reports_a_consumed_input() {
    let refused = || Err(dash_sdk::Error::InvalidRequest("an asset lock".to_string()));
    let consumed_input = Attribution::InputConsumed { by_height: 70 };

    // While the window lasts a later read may still show by what.
    let fixture = Fixture::new().await;
    let id = fixture.dispatched_ago(probe(consumed_input), 0);
    let resolution = fixture
        .resolve(&ScriptedSource::inputs(refused), id)
        .await
        .expect("resolved");
    assert!(
        matches!(
            resolution,
            Resolution::NotYetAttributed {
                consumed_by_height: 70
            }
        ),
        "{resolution:?}"
    );
    assert!(fixture.is_open_as(id, OperationState::Dispatched));

    // Past it the operation is closed, and gives back what it holds.
    let fixture = Fixture::new().await;
    let id = fixture.dispatched_ago(probe(consumed_input), ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.pass_the_recheck_gap(id);
    let unattributed = OperationState::Unattributed {
        consumed_by_height: 70,
    };
    let resolution = fixture
        .resolve(&ScriptedSource::inputs(refused), id)
        .await
        .expect("resolved");
    assert!(
        matches!(resolution, Resolution::Closed(outcome) if outcome == unattributed),
        "{resolution:?}"
    );
    assert!(fixture.is_closed_as(id, unattributed));

    // Where the engine's own read shows the inputs consumed, its height is
    // the one kept.
    let fixture = Fixture::new().await;
    let id = fixture.dispatched_ago(probe(consumed_input), ATTRIBUTION_WINDOW.as_secs() + 1);
    fixture.pass_the_recheck_gap(id);
    let unattributed = OperationState::Unattributed {
        consumed_by_height: 60,
    };
    let resolution = fixture
        .resolve(&ScriptedSource::inputs(consumed), id)
        .await
        .expect("resolved");
    assert!(
        matches!(resolution, Resolution::Closed(outcome) if outcome == unattributed),
        "{resolution:?}"
    );
    assert!(fixture.is_closed_as(id, unattributed));
}

/// Each attempt is looked up by its own hash, so the lost key of one block says nothing of an
/// attempt whose lookup only timed out.
#[tokio::test]
async fn should_keep_a_record_open_when_the_key_is_gone_for_only_one_of_its_attempts() {
    let attempts = [asset_lock_attempt(1, 0), asset_lock_attempt(1, 1)];
    for (timed_out, closes) in [(true, false), (false, true)] {
        let fixture = Fixture::with_lists_to(Some(NEWEST_LIST)).await;
        let id = inserted(
            &*fixture.store,
            NewOperation {
                kind: further_probe(Attribution::InputConsumed { by_height: 70 }),
                created_at: now() - QUORUM_KEY_RETENTION.as_secs() - 1,
                ..operation(fixture.wallet_id, "intent", &[gate(1), out_point_gate(1)])
            },
        );
        fixture
            .store
            .record_attempt(id, attempts[0].clone())
            .expect("the first attempt");
        fixture.store.claim_dispatch(id, now()).expect("claimed");
        fixture
            .store
            .record_attempt(id, attempts[1].clone())
            .expect("a further attempt");
        fixture.pass_the_recheck_gap(id);
        let reads = AttemptReads {
            without_key: attempts
                .iter()
                .skip(usize::from(timed_out))
                .map(|attempt| attempt.hash)
                .collect(),
            unanswered: attempts
                .iter()
                .take(usize::from(timed_out))
                .map(|attempt| attempt.hash)
                .collect(),
            ..AttemptReads::default()
        };

        let resolution = fixture
            .outbox
            .resolve(&reads, &fixture.wallet, id, None)
            .await
            .expect("resolved");

        assert_eq!(
            matches!(
                resolution,
                Resolution::Closed(OperationState::Unattributed {
                    consumed_by_height: 70
                })
            ),
            closes,
            "{resolution:?}"
        );
        assert_eq!(stored(&*fixture.store, id).is_open(), !closes);
    }
}

/// What a process that stopped after it stored a further attempt leaves in
/// a host's rows, and what the next process does with it: the record is
/// read back with both attempts, it still holds its outpoint, the latest
/// attempt is the one sent again, both attempts are asked about, and the
/// outcome the handler reports closes it and frees the outpoint.
#[tokio::test]
async fn should_resume_an_operation_with_two_attempts_after_a_restart_and_close_it() {
    let rows = Arc::new(MemoryRows::default());
    let fixture = Fixture::over(Arc::new(HostOutboxStore::new(
        Arc::clone(&rows) as Arc<dyn OperationRowStore>
    )))
    .await;
    let consumed_input = Attribution::InputConsumed { by_height: 70 };
    let attempts = [asset_lock_attempt(1, 0), asset_lock_attempt(1, 1)];
    let id = inserted(
        &*fixture.store,
        NewOperation {
            kind: further_probe(consumed_input),
            created_at: now() - ATTRIBUTION_WINDOW.as_secs() - 1,
            ..operation(fixture.wallet_id, "intent", &[out_point_gate(1)])
        },
    );
    for attempt in &attempts {
        fixture
            .store
            .record_attempt(id, attempt.clone())
            .expect("an attempt");
        // The first claims the dispatch; the second is stored after it.
        if attempt == &attempts[0] {
            fixture.store.claim_dispatch(id, now()).expect("claimed");
        }
    }

    // The process stops here. The next one opens the rows it left.
    let restarted = Outbox::new(Arc::new(HostOutboxStore::new(Arc::new(rows.snapshot()))));
    let record = stored(&**restarted.store(), id);
    assert_eq!(record.state, OperationState::Dispatched);
    assert_eq!(
        record.attempts,
        [
            Attempt {
                dispatch: DispatchState::MaybeSent,
                ..attempts[0].clone()
            },
            attempts[1].clone(),
        ]
    );
    assert!(matches!(
        restarted.ensure_gates_free(fixture.wallet_id, &[out_point_gate(1)]),
        Err(ReserveError::GateHeld { by, .. }) if by == id
    ));

    let (sdk, _port) = sdk_refusing_connections();
    restarted
        .rebroadcast_once(&sdk, &fixture.wallet, id)
        .await
        .expect("rebroadcast");
    let record = stored(&**restarted.store(), id);
    assert_eq!(record.rebroadcasts, 1);
    assert_eq!(record.attempts[1].dispatch, DispatchState::MaybeSent);

    restarted.found_consumed_ago(id, ATTRIBUTION_RECHECK_GAP.as_secs());
    let reads = AttemptReads::default();
    let resolution = restarted
        .resolve(&reads, &fixture.wallet, id, None)
        .await
        .expect("resolved");

    let unattributed = OperationState::Unattributed {
        consumed_by_height: 70,
    };
    assert!(
        matches!(resolution, Resolution::Closed(outcome) if outcome == unattributed),
        "{resolution:?}"
    );
    assert_eq!(reads.asked(), [attempts[0].hash, attempts[1].hash]);
    let record = stored(&**restarted.store(), id);
    assert!(record.state == unattributed && record.applied && !record.is_open());
    restarted
        .ensure_gates_free(fixture.wallet_id, &[out_point_gate(1)])
        .expect("the outpoint is free");
}
