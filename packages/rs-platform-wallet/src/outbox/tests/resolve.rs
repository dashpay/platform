//! Resolving a dispatched operation from scripted proved reads, and writing
//! its outcome to the wallet's state.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::transition::outcome::{CannotExecuteReason, TransitionOutcome};
use dash_sdk::platform::transition::status_by_hash::TransitionStatusByHash;
use dpp::prelude::Identifier;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use drive_proof_verifier::types::blocks::BlockTransaction;

use super::{
    attempt, dispatched, gate, inserted, operation, probe, stored, storing_probe, transition,
    ScriptedStore, OTHER_WALLET,
};
use crate::broadcast_outcome::test_sdks::{sdk_refusing_connections, sdk_without_addresses};
use crate::broadcast_outcome::BroadcastDelivery;
use crate::changeset::PersistenceErrorKind;
use crate::outbox::kind::{ApplyError, Attribution, OperationKind};
use crate::outbox::record::{
    Attempt, CannotLandReason, DispatchState, LandedBy, NewOperation, OperationId, OperationState,
};
use crate::outbox::resolve::{
    OutcomeSource, Resolution, ResolveError, WaitProof, ATTRIBUTION_WINDOW,
};
use crate::outbox::store::{InMemoryOutboxStore, InsertOutcome, OutboxStore, OutboxStoreError};
use crate::outbox::{now, Outbox};
use crate::test_support::persisters::RecordingPersister;
use crate::test_support::test_platform_wallet_manager_with;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use crate::PlatformWalletManager;

type Answer<T> = Box<dyn Fn() -> Result<T, dash_sdk::Error> + Send + Sync>;

/// Proved reads that answer what the test tells them to, and count how often
/// they were asked.
struct ScriptedSource {
    status: Answer<TransitionStatusByHash>,
    outcome: Answer<TransitionOutcome>,
    status_reads: AtomicUsize,
    outcome_reads: AtomicUsize,
}

impl ScriptedSource {
    fn answering(
        status: impl Fn() -> Result<TransitionStatusByHash, dash_sdk::Error> + Send + Sync + 'static,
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
        Self::answering(|| Ok(unknown()), outcome)
    }

    fn status_reads(&self) -> usize {
        self.status_reads.load(Ordering::SeqCst)
    }

    fn outcome_reads(&self) -> usize {
        self.outcome_reads.load(Ordering::SeqCst)
    }
}

impl OutcomeSource for ScriptedSource {
    async fn status_by_hash(
        &self,
        hash: [u8; 32],
    ) -> Result<TransitionStatusByHash, dash_sdk::Error> {
        assert_eq!(
            hash,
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

fn unknown() -> TransitionStatusByHash {
    TransitionStatusByHash::Unknown { node_height: None }
}

fn in_block(block_height: u64, code: u32) -> TransitionStatusByHash {
    TransitionStatusByHash::InBlock {
        block_height,
        block_hash: [3; 32],
        block_time_ms: 0,
        transaction: Box::new(BlockTransaction {
            state_transition: transition(),
            hash: attempt().hash,
            code,
            result_data: Vec::new(),
            gas_used: 0,
        }),
    }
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
        let persister = Arc::new(RecordingPersister::new());
        let (manager, wallet_id) = test_platform_wallet_manager_with(Arc::clone(&persister)).await;
        let wallet = manager.get_wallet(&wallet_id).await.expect("the wallet");
        let store = ScriptedStore::over(Arc::new(InMemoryOutboxStore::new()));
        Self {
            manager,
            wallet,
            wallet_id,
            persister,
            outbox: Outbox::new(store.clone()),
            store,
        }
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
    let unproved: [fn() -> TransitionStatusByHash; 4] = [
        || TransitionStatusByHash::CommittedNotProved {
            height: 5,
            error: None,
            node_height: Some(6),
        },
        || TransitionStatusByHash::CommittedRefuted {
            height: 5,
            node_height: None,
        },
        || TransitionStatusByHash::Pending { node_height: None },
        unknown,
    ];
    for status in unproved {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched(probe(Attribution::Landed { height: 1 }));
        let source = ScriptedSource::answering(move || Ok(status()), still_possible);

        let resolution = fixture.resolve(&source, id).await.expect("resolved");

        assert!(
            matches!(resolution, Resolution::StillPossible),
            "{:?}: {resolution:?}",
            status()
        );
        assert!(fixture.is_open_as(id, OperationState::Dispatched));
        assert_eq!(source.outcome_reads(), 1);
    }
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
            }),
        )
        .await
        .expect("resolved");
    assert!(matches!(resolution, Resolution::StillPossible));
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
}

/// [`attempt`] after its dispatch was claimed.
fn attempt_claimed() -> Attempt {
    Attempt {
        dispatch: DispatchState::MaybeSent,
        ..attempt()
    }
}

#[tokio::test]
async fn should_mark_applied_only_after_a_durable_store() {
    let fixture = Fixture::new().await;
    let id = fixture.dispatched(storing_probe(Attribution::Unknown));
    let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
    let stores = fixture.stores();
    let flushes = fixture.persister.flush_count();

    let resolution = fixture.resolve(&source, id).await.expect("resolved");

    assert!(matches!(resolution, Resolution::Closed(_)));
    assert_eq!(fixture.stores(), stores + 1);
    assert_eq!(fixture.persister.flush_count(), flushes + 1);
    let calls = fixture.store.calls();
    assert_eq!(&calls[calls.len() - 2..], ["set_outcome", "mark_applied"]);
}

#[tokio::test]
async fn should_keep_the_operation_unapplied_when_the_store_fails_and_apply_again_on_the_next_resolve(
) {
    for fail in [
        RecordingPersister::fail_next_store as fn(&RecordingPersister, PersistenceErrorKind),
        RecordingPersister::fail_next_write,
    ] {
        let fixture = Fixture::new().await;
        let id = fixture.dispatched(storing_probe(Attribution::Unknown));
        let source = ScriptedSource::answering(|| Ok(in_block(77, 0)), unreachable_read);
        let landed = OperationState::Landed {
            height: 77,
            by: LandedBy::Hash,
        };
        fail(&fixture.persister, PersistenceErrorKind::Fatal);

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
