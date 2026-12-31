//! Scripted proved reads and record lookups for tests of pending operations.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::{
    DapiClientError, DumpData, ExecutionError, ExecutionResponse, ExecutionResult,
};
use dash_sdk::dapi_grpc::platform::v0::BroadcastStateTransitionResponse;
use dash_sdk::dapi_grpc::tonic::Status;
use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::transition::broadcast_request::BroadcastRequestForStateTransition;
use dash_sdk::platform::transition::outcome::TransitionOutcome;
use dpp::consensus::ConsensusError;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::v15::PROTOCOL_VERSION_15;

use crate::broadcast_outcome::test_sdks::refusal_status;
use crate::outbox::crash_point::Stage;
use crate::outbox::now;
use crate::outbox::record::{
    Attempt, DispatchState, Gate, IntentKey, NewOperation, OperationId, PendingOperation,
};
use crate::outbox::resolve::{OutcomeSource, ATTRIBUTION_RECHECK_GAP};
use crate::outbox::store::InsertOutcome;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::WalletResult;

/// Proved reads that answer what the test tells them to, for whatever transition they are
/// asked about.
pub(crate) struct ScriptedReads {
    receipt: Option<VerifiedTransactionReceipt>,
    /// The transition the receipt must be asked for, when the test named it.
    attempt: Option<[u8; 32]>,
    /// The one transition the receipt is of, when the node holds none of the others.
    held: Option<[u8; 32]>,
    /// Set once the node holds the receipt, when it does not from the start.
    executed: Option<Arc<AtomicBool>>,
    outcome: Result<TransitionOutcome, NoOutcome>,
    /// Whether the network serves the lookup by hash.
    lookup_served: bool,
    /// How many lookups by hash find no receipt before one finds it.
    late_by: AtomicUsize,
    /// How many lookups by hash were made.
    looked_up: AtomicUsize,
}

/// Why a scripted read of what a transition consumes tells no outcome.
#[derive(Clone, Copy)]
enum NoOutcome {
    /// The read failed.
    Failed(&'static str),
    /// The SDK has no such read for the transition.
    NotJudged,
}

impl ScriptedReads {
    /// A node that holds no receipt of the transition, and a read of what the transition
    /// consumes (the identity's nonce, the input addresses) that answers `outcome`.
    pub(crate) fn answering(outcome: TransitionOutcome) -> Self {
        Self {
            receipt: None,
            attempt: None,
            held: None,
            executed: None,
            outcome: Ok(outcome),
            lookup_served: true,
            late_by: AtomicUsize::new(0),
            looked_up: AtomicUsize::new(0),
        }
    }

    /// A node that holds no receipt of the transition, whose outcome only the handler of its kind
    /// can read: an asset lock funds it, say.
    pub(crate) fn left_to_the_handler() -> Self {
        Self {
            receipt: None,
            attempt: None,
            held: None,
            executed: None,
            outcome: Err(NoOutcome::NotJudged),
            lookup_served: true,
            late_by: AtomicUsize::new(0),
            looked_up: AtomicUsize::new(0),
        }
    }

    /// No node answers any read.
    pub(crate) fn unreachable() -> Self {
        Self {
            receipt: None,
            attempt: None,
            held: None,
            executed: None,
            outcome: Err(NoOutcome::Failed("no available addresses to use")),
            lookup_served: true,
            late_by: AtomicUsize::new(0),
            looked_up: AtomicUsize::new(0),
        }
    }

    /// A proved block at `height` holding the transition with result `code`.
    pub(crate) fn in_block(code: u32, height: u64) -> Self {
        Self {
            receipt: Some(VerifiedTransactionReceipt {
                block_height: height,
                code,
                gas_used: 0,
            }),
            attempt: None,
            held: None,
            executed: None,
            outcome: Err(NoOutcome::Failed(
                "what the transition consumes is not asked once a block decided",
            )),
            lookup_served: true,
            late_by: AtomicUsize::new(0),
            looked_up: AtomicUsize::new(0),
        }
    }

    /// A node that holds no receipt of the transition when it is first asked for it, and then the
    /// one of a proved block at `height` that charged `gas_used`. The read of what the transition
    /// consumes answers `outcome`.
    pub(crate) fn in_block_seen_late(
        outcome: TransitionOutcome,
        height: u64,
        gas_used: i64,
    ) -> Self {
        Self {
            outcome: Ok(outcome),
            late_by: AtomicUsize::new(1),
            ..Self::in_block(0, height).charging(gas_used)
        }
    }

    /// The block charged `gas_used` for the transition.
    pub(crate) fn charging(mut self, gas_used: i64) -> Self {
        if let Some(receipt) = &mut self.receipt {
            receipt.gas_used = gas_used;
        }
        self
    }

    /// How many lookups by hash were made so far.
    pub(crate) fn looked_up(&self) -> usize {
        self.looked_up.load(Ordering::SeqCst)
    }

    /// The network is below the protocol version that serves the lookup by hash.
    pub(crate) fn without_lookup_by_hash(mut self) -> Self {
        self.lookup_served = false;
        self
    }

    /// The receipt is of the transition with `hash`. The node holds none of any other.
    pub(crate) fn of_only(mut self, hash: [u8; 32]) -> Self {
        self.held = Some(hash);
        self
    }

    /// The node holds the receipt only once `executed` is set. What the transition became is left
    /// to the handler of its kind until then.
    pub(crate) fn once(mut self, executed: Arc<AtomicBool>) -> Self {
        self.executed = Some(executed);
        self.outcome = Err(NoOutcome::NotJudged);
        self
    }

    /// The receipt is asked for the last attempt of `record` and no other transition.
    pub(crate) fn of(mut self, record: &PendingOperation) -> Self {
        self.attempt = Some(record.attempts.last().expect("an attempt").hash);
        self
    }
}

impl OutcomeSource for ScriptedReads {
    async fn receipt(
        &self,
        raw: &RawStateTransition,
    ) -> Result<Option<VerifiedTransactionReceipt>, dash_sdk::Error> {
        if let (Some(attempt), Some(_)) = (self.attempt, self.receipt) {
            assert_eq!(
                raw.id(),
                attempt,
                "asked for the last attempt of the record"
            );
        }
        self.looked_up.fetch_add(1, Ordering::SeqCst);
        if !self.lookup_served {
            return Err(lookup_refused(None));
        }
        let still_late = |late: usize| late.checked_sub(1);
        if self
            .late_by
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, still_late)
            .is_ok()
        {
            return Ok(None);
        }
        let executed = self
            .executed
            .as_ref()
            .is_none_or(|executed| executed.load(Ordering::SeqCst));
        Ok(self
            .receipt
            .filter(|_| executed && self.held.is_none_or(|held| held == raw.id())))
    }

    async fn outcome(&self, _: &StateTransition) -> Result<TransitionOutcome, dash_sdk::Error> {
        self.outcome.map_err(|none| match none {
            NoOutcome::Failed(error) => dash_sdk::Error::Generic(error.to_string()),
            NoOutcome::NotJudged => dash_sdk::Error::InvalidRequest(
                "no generic read judges this transition".to_string(),
            ),
        })
    }
}

/// The SDK's refusal of the lookup by hash: the network is proved at the protocol version before
/// the one that serves it, or, with a `cause`, its version could not be learned.
pub(crate) fn lookup_refused(cause: Option<dash_sdk::Error>) -> dash_sdk::Error {
    dash_sdk::Error::ProtocolVersionNotActive {
        method: "get_recent_state_transition_status",
        required: PROTOCOL_VERSION_15,
        feature: None,
        network: if cause.is_some() {
            0
        } else {
            PROTOCOL_VERSION_15 - 1
        },
        pinned: false,
        cause: cause.map(Box::new),
    }
}

/// The read shows the transition can still execute.
pub(crate) fn still_possible() -> TransitionOutcome {
    TransitionOutcome::StillPossible {
        checked_at_height: 10,
        anchors_recorded_at: None,
        until_height: None,
    }
}

/// What the transition consumes is used, as a read at `height` showed.
pub(crate) fn consumed_by(height: u64) -> TransitionOutcome {
    TransitionOutcome::ExecutedOrSuperseded {
        consumed_by_height: height,
    }
}

/// From here on the node of the mock `sdk` admits the bytes of the latest attempt of `record`
/// when they are broadcast. A mock that was told nothing of them answers no broadcast, which
/// leaves a send as one that may have been delivered.
pub(crate) fn admit_broadcasts_of(sdk: &mut dash_sdk::Sdk, record: &PendingOperation) {
    answer_broadcasts_of(sdk, record, &Ok(ExecutionResponse::default()));
}

/// The same with a node that refuses the bytes with `refusal` as they arrive.
pub(crate) fn refuse_broadcasts_of(
    sdk: &mut dash_sdk::Sdk,
    record: &PendingOperation,
    refusal: &ConsensusError,
) {
    answer_broadcasts_of(sdk, record, &consensus_refusal(refusal));
}

/// The same with a node that answers that it holds the bytes already.
pub(crate) fn hold_broadcasts_of(sdk: &mut dash_sdk::Sdk, record: &PendingOperation) {
    let held = Err(ExecutionError {
        inner: DapiClientError::Transport(TransportError::Grpc(Status::already_exists(
            "tx already exists in cache",
        ))),
        possibly_accepted: false,
        retries: 0,
        address: None,
    });
    answer_broadcasts_of(sdk, record, &held);
}

/// A node's answer to a broadcast.
type BroadcastAnswer = ExecutionResult<BroadcastStateTransitionResponse, DapiClientError>;

/// A node's answer to a broadcast it refuses with `refusal`, as it arrives.
pub(crate) fn consensus_refusal(refusal: &ConsensusError) -> BroadcastAnswer {
    Err(ExecutionError {
        inner: DapiClientError::Transport(TransportError::Grpc(refusal_status(refusal))),
        possibly_accepted: false,
        retries: 0,
        address: None,
    })
}

fn answer_broadcasts_of(
    sdk: &mut dash_sdk::Sdk,
    record: &PendingOperation,
    answer: &BroadcastAnswer,
) {
    let attempt = record.attempts.last().expect("an attempt");
    let request = RawStateTransition {
        transaction: attempt.bytes.clone(),
        witness: attempt.witness.clone(),
    }
    .broadcast_request_for_state_transition()
    .expect("a broadcast request");
    let dump = DumpData::new(&request, answer);
    let directory = tempfile::tempdir().expect("a directory");
    dump.save(&directory.path().join(dump.filename().expect("a file name")))
        .expect("saved");
    sdk.mock()
        .load_expectations_sync(directory.path())
        .expect("loaded");
}

/// From here on no node is there to take the bytes of the latest attempt of `record`, so a
/// broadcast of them is never sent.
fn leave_no_node_for_broadcasts_of(sdk: &mut dash_sdk::Sdk, record: &PendingOperation) {
    let no_node = Err(ExecutionError {
        inner: DapiClientError::NoAvailableAddresses,
        possibly_accepted: false,
        retries: 0,
        address: None,
    });
    answer_broadcasts_of(sdk, record, &no_node);
}

impl PlatformWallet {
    /// From here on no node is there when an operation of the wallet, which has no other open one,
    /// is first sent: nothing of it is. `at_stage` is called as each of its stages is reached.
    pub(crate) fn send_with_no_node_there(&self, at_stage: impl Fn(Stage) + Send + Sync + 'static) {
        let store = Arc::clone(self.outbox().store());
        let (wallet_id, sdk) = (self.wallet_id(), self.sdk().clone());
        self.outbox().on_stage(move |stage| {
            if stage == Stage::BytesStored {
                let open = store.open_operations(wallet_id).expect("listed");
                assert_eq!(open.len(), 1, "one open operation: {open:?}");
                leave_no_node_for_broadcasts_of(&mut sdk.clone(), &open[0]);
            }
            at_stage(stage);
        });
    }

    /// The wallet's open pending operations, oldest first.
    pub(crate) fn open_operations(&self) -> Vec<PendingOperation> {
        self.outbox()
            .open_operations(self.wallet_id())
            .expect("listed")
    }

    /// The wallet's one open pending operation.
    #[track_caller]
    pub(crate) fn pending_operation(&self) -> PendingOperation {
        let mut open = self.open_operations();
        assert_eq!(open.len(), 1, "one open operation: {open:?}");
        open.remove(0)
    }

    /// What a new request `intent` that spends from `gates` is told of the wallet's earlier
    /// operations, the proved reads answering as `reads`. Nothing is recorded for it.
    pub(crate) async fn settle_before_a_request(
        &self,
        reads: &ScriptedReads,
        intent: IntentKey,
        gates: &[Gate],
    ) -> WalletResult<()> {
        let admission = self
            .outbox()
            .admit(self.wallet_id(), intent)
            .await
            .expect("admitted");
        self.settle_operations_before(reads, &admission, gates)
            .await
    }

    /// The dispatched operation `sent` recorded again as if `age` seconds ago, in place of the
    /// original: the same kind, intent key, gates and bytes under a new id.
    pub(crate) fn recorded_ago(&self, sent: PendingOperation, age: u64) -> OperationId {
        self.outbox()
            .store()
            .purge_wallet(sent.wallet_id)
            .expect("purged");
        self.recorded_beside(sent, age)
    }

    /// [`Self::recorded_ago`], keeping the wallet's other operations.
    pub(crate) fn recorded_beside(&self, sent: PendingOperation, age: u64) -> OperationId {
        let store = self.outbox().store();
        let inserted = store
            .insert(NewOperation {
                wallet_id: sent.wallet_id,
                kind: sent.kind,
                intent_key: sent.intent_key,
                gates: sent.gates,
                created_at: now() - age,
            })
            .expect("inserted");
        let InsertOutcome::Inserted(id) = inserted else {
            panic!("the aged operation was not recorded: {inserted:?}");
        };
        for attempt in sent.attempts {
            store
                .record_attempt(
                    id,
                    Attempt {
                        dispatch: DispatchState::NotYet,
                        ..attempt
                    },
                )
                .expect("attempt recorded");
        }
        store.claim_dispatch(id, now()).expect("claimed");
        id
    }

    /// Leave the operation `id` as if [`ATTRIBUTION_RECHECK_GAP`] had passed since a look first
    /// found its inputs consumed with nothing to show by what.
    pub(crate) fn pass_the_recheck_gap(&self, id: OperationId) {
        self.outbox()
            .found_consumed_ago(id, ATTRIBUTION_RECHECK_GAP.as_secs());
    }

    /// The operation `id` as the store holds it now, open or closed.
    #[track_caller]
    pub(crate) fn stored_operation(&self, id: OperationId) -> PendingOperation {
        self.outbox()
            .store()
            .get(id)
            .expect("read")
            .expect("still stored")
    }
}
