//! Records the credit transfers other parties make to the wallets' identities, from the state
//! transition stream's identity recipient filter.
//!
//! Off by default: [`IncomingCreditWatch::set_record_incoming_credits`] turns it on, as
//! [`set_stream_platform_addresses`](crate::manager::state_transition_watch::StateTransitionWatch::set_stream_platform_addresses)
//! does for addresses, because the subscription names every identity the wallets hold to
//! every node it opens a stream on: two at a time by default, and others as streams are
//! reopened, so over time any node of the network may see the list.
//!
//! What a row is worth:
//! - only identity credit transfers have a row. A top-up (from an asset lock, from platform
//!   addresses, from the shielded pool) has none, and neither has any other change to an
//!   identity's balance (a moderator-pot payout, a storage refund, a sale's proceeds, an
//!   identity's starting balance);
//! - the transition is proved to have executed in the block the quorum signed; which filter it
//!   matched is the node's word, so the watch reads the credited identity from the proved
//!   transition itself and records only one it watches;
//! - a row carries the sender and the exact amount Drive credited, or no amount when the
//!   figure cannot be established exactly (see
//!   [`IncomingCreditEntry::amount`](crate::changeset::IncomingCreditEntry::amount));
//! - delivery is at least once, so a row can come again: it has the same key. Within one run
//!   of recording (until it is turned off or the process ends) a row already pending or stored
//!   makes no further write; a later run writes it again. Nothing else drops a row a node
//!   sends, not even a height below the one its identity resumes from.
//!
//! Proofs are required: an SDK built with them off takes a node's word for a transition and
//! for the tip, so recording is refused on it.
//!
//! Limits:
//! - a matching transition this build cannot decode ends the subscription for every identity,
//!   and nothing is recorded or raised while the nodes serve it again (a warning is logged);
//!   it takes an upgrade. Once it falls behind the replay window it is skipped, with a gap;
//! - every transfer has a row, however small, so their number is bounded only by what the
//!   chain charges to make them;
//! - a node's word alone moves no height. A start refused as behind a node's window
//!   (`OutOfRange`) but inside the window of the proved tip is only retried, so nothing is
//!   recorded while every node refuses it. A node set to replay fewer than 45,000 blocks
//!   refuses the window's beginning too, so it never serves a start older than it keeps;
//! - a resume height above the newest proved tip changes nothing durable: while every
//!   streamed height is above it, a refused subscription is only retried, no gap is written
//!   and a warning is logged. An old read of the tip, or a node refusing what it should
//!   serve, is waited out. After a chain reset nothing is recorded until the chain reaches
//!   the height or the host clears its heights and loads again, and a chain that passes it is
//!   streamed from it, so what it committed below is missing with no gap;
//! - while one streamed height is at or below the new chain's tip, as that of an identity
//!   added after a reset is, the subscription opens there: transfers from that start on are
//!   recorded for every streamed identity, those with a height above the tip too. What the
//!   new chain committed to those before that start is missing, with no gap and no warning;
//! - a node takes a start up to 1,000 blocks above its tip and streams from the tip, and the
//!   SDK leaves out matches below the start asked for. So on a reset chain whose tip is at
//!   most 1,000 blocks below a resume height nothing is refused: transfers below that height
//!   are not recorded, with no gap and no warning;
//! - heights no node serves inside the window (`FailedPrecondition`) are skipped to the tip,
//!   with a gap, after three refusals over fifteen minutes;
//! - a match every source leaves out is missing with no gap, and a source that is slow to
//!   send checkpoints holds the resume heights back;
//! - history further behind than 50,000 blocks is not replayed: it is a gap.
//! - a wallet whose store keeps failing rejoins the subscription after each backoff at its own
//!   durable heights, so every rejoin replays the others from there, and a node that refuses
//!   that start (one keeping fewer blocks than the window) holds the others back with it,
//!   until the failing wallet's heights fall behind the window and it is placed;
//! - an owed row holds its identity's height at its block while every node serves that start
//!   and leaves the row out, and pulls the subscription's start down for the others, until
//!   the start falls behind the window or the nodes refuse it, and a placement's gap covers
//!   the row.
//!
//! # Own senders
//!
//! Every transfer to a watched identity has a row, whoever sent it, a transfer between two of
//! the user's own identities too: whether a sender is owned changes as identities are
//! discovered and removed, and the row must be there when it does. The reader of the rows
//! hides those whose sender is owned at the time of the read (see
//! [`IncomingCreditChangeSet`](crate::changeset::IncomingCreditChangeSet)).
//!
//! # What is recorded into
//!
//! Only a backend that answers `true` to
//! [`stores_incoming_credits`](crate::changeset::PlatformWalletPersistence::stores_incoming_credits)
//! is recorded into. With any other the watch watches nothing, so no row, height or gap is
//! made.
//!
//! # Resume heights and gaps
//!
//! The rule: every height below an identity's persisted resume height is covered either by
//! durable rows or by a durable gap ([`IncomingCreditGap`](crate::changeset::IncomingCreditGap)),
//! as far as the stream's sources were honest: a node can leave a match out and no proof shows
//! it, so completeness needs every height scanned by at least one honest node.
//!
//! - **Per wallet generation.** All of the watch's state is kept per wallet generation, not
//!   per wallet id: a wallet removed and registered again under its id is a new generation. It
//!   starts from the resume heights the host keeps for the id, as its registration read them,
//!   or, when there are none, as an identity without a height (below); the host's heights
//!   count only for the identities the wallet's persisted state held when they were read.
//! - **Per identity incarnation.** Within a generation, an identity's state belongs to its
//!   incarnation: how many times the wallet's identity manager removed it
//!   (`IdentityManager::removals_of`), read under the wallet manager's lock at each read of
//!   the wallets (every 15 s, during a wait too, and at every start). Every removal of an
//!   identity
//!   ([`remove_identity_from_device`](crate::PlatformWalletManager::remove_identity_from_device),
//!   `PlatformWallet::apply`) holds that lock for writing; nothing tells the watch of it. A
//!   read that finds an identity gone, or held under another incarnation, drops its heights,
//!   its scanned checkpoint, its owed rows, its remembered rows and its part of the pending
//!   write: held again, it is new. The host's heights belong to the first incarnation only,
//!   and each waits until the generation first holds its
//!   identity: a wallet registered again finds its identities only later.
//! - **One store.** The watch writes in one place, under the wallet manager's read lock:
//!   only for a generation that is still the wallet's, and only the parts of identities it
//!   owns under the incarnation the state was kept for. The others are left out and dropped
//!   from the watch's state. The check and the store run under the same guard with no await
//!   between them, and a store the backend accepted is durable
//!   ([`PlatformWalletPersistence::store`](crate::changeset::PlatformWalletPersistence::store)),
//!   so a removal of the identity or of the wallet, which takes the lock for writing, comes
//!   wholly before the check or wholly after the write. A removal the wallet persists stores
//!   the identity's tombstone after the rows; for a removal through `PlatformWallet::apply`
//!   the host deletes the identity's records itself, with recording off
//!   ([`IncomingCreditChangeSet`](crate::changeset::IncomingCreditChangeSet) states the
//!   backend's and the host's part). A store writes the pending write as it is when the store
//!   runs. Observed identities (looked up, not the wallet's) are not watched.
//! - **One pending write per generation.** The driver stores each write before it reads the
//!   next stream event, so a generation has at most one write not durable. A row or a raise
//!   whose store fails is dropped: the generation leaves the open subscription, so nothing
//!   raises its heights, and once its own backoff (5 s doubling to 10 min) ran out it is
//!   streamed again from its durable heights, where the rows come again. The others stream on;
//!   the subscription is opened again without it and again with it. A raise is made only to a
//!   checkpoint at which nothing was pending. A placement whose store fails is kept and
//!   retried as it was made, never computed again against a newer tip, and its generation is
//!   not streamed until it is durable. A placement's store the driver drops is armed again; a
//!   row or raise it drops is streamed again. Turning the watch off drops every pending write
//!   and starts the waits over: what was not durable comes again from the durable heights. So
//!   does a new watch thread after one that died. A row dropped at or above its identity's
//!   durable height is owed: no raise passes its block, whichever node serves the stream,
//!   until it is stored or a placement's gap covers it; turning recording off keeps it owed,
//!   a crash or a new generation does not. A row first served below its identity's durable
//!   height (in a gap, or one a node left out) whose store fails, or that a restart drops,
//!   comes again only if a lower start covers it again.
//! - **Starts.** An identity without a durable height (the first time the watch is turned on,
//!   an identity added later) starts at the beginning of the
//!   replay window, 45,000 blocks below the proved tip, with a gap before it. A subscription
//!   opens at the lowest durable height of the identities it streams, and is opened again at
//!   most once per change. One capped set of identities (the lowest 1,024 ids) drives the
//!   subscription, the placements and the raises: one left out keeps its height.
//! - **Starts the nodes do not serve.** Progress is a checkpoint at or above the start (the
//!   opening checkpoint, below it, is not). Until it comes, the wait between attempts doubles.
//!   A node's refusal is not evidence: on `OutOfRange` or `FailedPrecondition` the proved tip
//!   is read, and it decides about the lowest durable height streamed. Further behind the tip
//!   than 50,000 blocks, the identities that far behind move to the window's beginning, with
//!   a gap. Above the newest proved tip, nothing moves: the watch backs off and logs a
//!   warning, once until progress. Inside the window,
//!   `OutOfRange` is only waited out, while `FailedPrecondition` is a strike: 3 strikes at
//!   one start spanning at least 15 minutes move the identities at that start to the tip,
//!   with a gap. An unreadable tip and another failure count nothing and reset nothing. Only
//!   progress and turning the watch off forget the strikes. All placements of one round
//!   restart the subscription once, when the last of them is answered.
//!
//! A gap is a missing row, never a wrong one, and the app can say that credits in it are
//! unknown.

mod machine;

use std::cmp::Ordering as CmpOrdering;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;
use dash_async::{ThreadRegistry, WorkerConfig};
use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::tonic::Code;
use dash_sdk::dash_platform_queries::subscriptions::{
    Role, StateTransitionFilter, MAX_IDENTITIES_PER_FILTER,
};
use dash_sdk::dpp::block::extended_epoch_info::ExtendedEpochInfo;
use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::subscriptions::{StateTransitionSubscription, SubscriptionEvent};
use dash_sdk::Sdk;
use tokio::runtime::RuntimeFlavor;
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::changeset::{
    IdentityManagerStartState, IncomingCreditChangeSet, Merge, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::manager::{coordinator_worker_config, WalletWorker};
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;
use machine::{
    capped, Action, Event, Failure, Generation, Held, HostHeights, Machine, Watched,
    RECHECK_INTERVAL,
};

/// Why a subscription could not be opened or ended, from the SDK's error.
fn failure(error: &dash_sdk::Error) -> Failure {
    match error {
        dash_sdk::Error::DapiClientError(error) => dapi_failure(error),
        dash_sdk::Error::NoAvailableAddressesToRetry(last) => failure(last),
        dash_sdk::Error::Config(_)
        | dash_sdk::Error::InvalidRequest(_)
        | dash_sdk::Error::StaleDataContract { .. }
        | dash_sdk::Error::Drive(_)
        | dash_sdk::Error::DriveProofError(..)
        | dash_sdk::Error::Protocol(_)
        | dash_sdk::Error::Proof(_)
        | dash_sdk::Error::InvalidProvedResponse(_)
        | dash_sdk::Error::ExecutionNotProved(_)
        | dash_sdk::Error::StateTransitionResultUnconfirmed(_)
        | dash_sdk::Error::DapiMocksError(_)
        | dash_sdk::Error::CoreError(_)
        | dash_sdk::Error::MerkleBlockError(_)
        | dash_sdk::Error::CoreClientError(_)
        | dash_sdk::Error::MissingDependency(..)
        | dash_sdk::Error::TotalCreditsNotFound
        | dash_sdk::Error::EpochNotFound
        | dash_sdk::Error::TimeoutReached(..)
        | dash_sdk::Error::AlreadyExists(_)
        | dash_sdk::Error::InvalidCreditTransfer(_)
        | dash_sdk::Error::NonceOverflow(_)
        | dash_sdk::Error::IdentityNonceNotFound(_)
        | dash_sdk::Error::DriveInternalError(_)
        | dash_sdk::Error::Generic(_)
        | dash_sdk::Error::ContextProviderError(_)
        | dash_sdk::Error::Cancelled(_)
        | dash_sdk::Error::StaleNode(_)
        | dash_sdk::Error::StateTransitionBroadcastError(_)
        | dash_sdk::Error::EncryptedFor(_)
        | dash_sdk::Error::ProtocolVersionNotActive { .. } => Failure::Other,
    }
}

fn dapi_failure(error: &DapiClientError) -> Failure {
    #[allow(unreachable_patterns)]
    match error {
        DapiClientError::Transport(transport) => transport_failure(transport),
        DapiClientError::NoAvailableAddressesToRetry(transport) => transport_failure(transport),
        DapiClientError::NoAvailableAddresses | DapiClientError::AddressList(_) => Failure::Other,
        // Only `DapiClientError::Mock`, which exists when a crate of the build turns on
        // `rs-dapi-client`'s `mocks` feature, so this crate cannot name it in every build.
        // Goes once the SDK carries a typed end reason for a subscription (see the issue
        // draft on subscription end reasons).
        _ => Failure::Other,
    }
}

fn transport_failure(transport: &TransportError) -> Failure {
    let TransportError::Grpc(status) = transport;
    // A status code from the wire.
    match status.code() {
        Code::OutOfRange => Failure::BehindWindow,
        Code::FailedPrecondition => Failure::HeightsUnavailable,
        _ => Failure::Other,
    }
}

/// The identity recipient filters for `identities`, which [`capped`] bounded.
fn filters(identities: &[Identifier]) -> Vec<StateTransitionFilter> {
    identities
        .chunks(MAX_IDENTITIES_PER_FILTER)
        .map(|chunk| StateTransitionFilter::Identities {
            identity_ids: chunk.to_vec(),
            role: Role::Recipient,
        })
        .collect()
}

/// A registered wallet's generation: its id and the generation `Arc` the manager holds,
/// compared by identity. Holding the `Arc` keeps its address from being reused.
#[derive(Debug, Clone)]
struct WalletKey {
    wallet_id: WalletId,
    generation: Arc<WalletGeneration>,
}

impl WalletKey {
    fn of(wallet: &PlatformWallet) -> Self {
        Self {
            wallet_id: wallet.wallet_id(),
            generation: Arc::clone(wallet.generation()),
        }
    }

    fn order(&self) -> (WalletId, *const WalletGeneration) {
        (self.wallet_id, Arc::as_ptr(&self.generation))
    }
}

impl PartialEq for WalletKey {
    fn eq(&self, other: &Self) -> bool {
        self.order() == other.order()
    }
}

impl Eq for WalletKey {}

impl PartialOrd for WalletKey {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for WalletKey {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.order().cmp(&other.order())
    }
}

impl Generation for WalletKey {}

/// Whether the watch records, as one value: odd while on, and one more at every change, so
/// who saw it knows of an off and on since.
#[derive(Default)]
struct Switch {
    epoch: AtomicU64,
    /// Held across a change and across each write, so none changes during the other.
    lock: Mutex<()>,
    /// Told of each change.
    changed: Notify,
}

impl Switch {
    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn is_on(epoch: u64) -> bool {
        epoch % 2 == 1
    }

    /// Turn on or off; waits for a write under way.
    fn set(&self, on: bool) {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let epoch = self.epoch();
        if Self::is_on(epoch) != on {
            self.epoch.store(epoch + 1, Ordering::Release);
            self.changed.notify_one();
        }
    }

    /// Run `write` if the watch is on and unchanged since `epoch`; no change happens while
    /// it runs.
    fn write_at<T>(&self, epoch: u64, write: impl FnOnce() -> T) -> Option<T> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        (Self::is_on(epoch) && self.epoch() == epoch).then(write)
    }

    /// Wait until it is no longer at `epoch`. One waiter: the watch's thread.
    async fn changed_from(&self, epoch: u64) {
        while self.epoch() == epoch {
            self.changed.notified().await;
        }
    }
}

/// What a run of the driver has seen of the switch. A change is told apart from the epoch
/// last seen, which starting over keeps, so no off goes unnoticed.
struct Seen {
    epoch: u64,
    /// The wallets were read and the machine started since the last change.
    started: bool,
}

impl Seen {
    fn new(epoch: u64) -> Self {
        Self {
            epoch,
            started: false,
        }
    }

    /// Whether the switch changed since last seen, which is now `epoch`.
    fn changed(&mut self, epoch: u64) -> bool {
        let changed = self.epoch != epoch;
        if changed {
            *self = Self::new(epoch);
        }
        changed
    }
}

/// A subscription's events, as the driver reads them.
trait Source {
    async fn next(&mut self) -> Result<SubscriptionEvent, Failure>;
}

/// What the driver does outside the machine.
trait Io {
    type Generation: Generation;
    type Source: Source;
    /// The identities the wallets hold ([`capped`]), and every registered generation with
    /// every identity it holds.
    async fn watched(&self) -> (Watched<Self::Generation>, Held<Self::Generation>);
    /// The height after the proved tip.
    async fn tip_next(&self) -> Option<u64>;
    async fn open(
        &self,
        identities: &[Identifier],
        from: Option<u64>,
    ) -> Result<Self::Source, Failure>;
    /// Store `changeset` durably for `generation`, less the parts for identities it no
    /// longer holds, or holds under another incarnation than `incarnations` says, which the
    /// answer names; refused when it is no longer the wallet's current generation, or
    /// recording changed since `epoch`.
    async fn store(
        &self,
        generation: &Self::Generation,
        changeset: &IncomingCreditChangeSet,
        incarnations: &BTreeMap<Identifier, u64>,
        epoch: u64,
    ) -> StoreAnswer;
}

/// A store's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct StoreAnswer {
    durable: bool,
    /// The identities whose parts were left out: see [`Io::store`].
    absent: Vec<Identifier>,
}

/// Read the wallets, which waits on the wallet manager's lock; `None` when cancelled first.
async fn read_wallets<I: Io>(
    io: &I,
    cancel: &CancellationToken,
) -> Option<(Watched<I::Generation>, Held<I::Generation>)> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        read = io.watched() => Some(read),
    }
}

/// Read the wallets and start over; `None` when cancelled first.
async fn read_and_start<I: Io>(io: &I, cancel: &CancellationToken) -> Option<Event<I::Generation>> {
    let (watched, held) = read_wallets(io, cancel).await?;
    Some(Event::Start { watched, held })
}

/// Store `generation`'s write `seq` as the machine holds it now, not as it was when the store
/// was made; `None` when the write went (a forget dropped it), when cancelled, or once
/// recording changed since `epoch`, after which the driver drops every pending write.
async fn store_head<I: Io>(
    io: &I,
    machine: &Machine<I::Generation>,
    cancel: &CancellationToken,
    switch: &Switch,
    epoch: u64,
    generation: I::Generation,
    seq: u64,
) -> Option<Event<I::Generation>> {
    let changeset = machine.head_write(&generation, seq)?;
    if switch.epoch() != epoch {
        return None;
    }
    let incarnations = machine.incarnations(&generation);
    let answer = tokio::select! {
        biased;
        _ = cancel.cancelled() => return None,
        answer = io.store(&generation, &changeset, &incarnations, epoch) => answer,
    };
    Some(Event::Stored {
        generation,
        seq,
        durable: answer.durable,
        absent: answer.absent,
    })
}

impl Source for StateTransitionSubscription {
    async fn next(&mut self) -> Result<SubscriptionEvent, Failure> {
        StateTransitionSubscription::next(self)
            .await
            .map_err(|error| {
                // The node's text, which may repeat the identities sent to it: debug only.
                tracing::debug!(%error, "incoming credit subscription ended");
                failure(&error)
            })
    }
}

/// Do the stores of `pending` now, with the stores their answers ask for; the other actions
/// are returned in order. `None` when cancelled.
async fn store_now<I: Io>(
    io: &I,
    machine: &mut Machine<I::Generation>,
    cancel: &CancellationToken,
    switch: &Switch,
    epoch: u64,
    pending: impl IntoIterator<Item = Action<I::Generation>>,
) -> Option<Vec<Action<I::Generation>>> {
    let mut pending: VecDeque<_> = pending.into_iter().collect();
    let mut rest = Vec::new();
    while let Some(action) = pending.pop_front() {
        match action {
            Action::Store {
                generation,
                seq,
                changeset: _,
            } => match store_head(io, machine, cancel, switch, epoch, generation, seq).await {
                Some(stored) => pending.extend(machine.on(stored, Instant::now())),
                None if cancel.is_cancelled() => return None,
                None => {}
            },
            Action::ReadTip
            | Action::Open { .. }
            | Action::Wait(_)
            | Action::Close
            | Action::Restart => rest.push(action),
        }
    }
    Some(rest)
}

/// Sleep until `at`, or forever when there is none.
async fn sleep_until_some(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// The driver's open subscription, with the start it was opened at.
struct Open<S> {
    from: Option<u64>,
    source: S,
}

/// Run `machine` over `io` until `cancel`, while `switch` is on. Turning it off, however
/// briefly, drops the subscription, an open in flight and what was not durable.
async fn drive<I: Io>(
    io: &I,
    machine: &mut Machine<I::Generation>,
    cancel: &CancellationToken,
    switch: &Switch,
) {
    let mut open: Option<Open<I::Source>> = None;
    let mut actions: VecDeque<Action<I::Generation>> = VecDeque::new();
    let mut seen = Seen::new(switch.epoch());
    // What a run before this one left undone is not durable: it comes again.
    machine.on(Event::Disabled, Instant::now());
    let mut next_recheck = Instant::now() + RECHECK_INTERVAL;
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let epoch = switch.epoch();
        if seen.changed(epoch) {
            open = None;
            actions.clear();
            machine.on(Event::Disabled, Instant::now());
        }
        if !Switch::is_on(epoch) {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                _ = switch.changed_from(epoch) => {}
            }
            continue;
        }
        if !seen.started {
            seen.started = true;
            let Some(start) = read_and_start(io, cancel).await else {
                return;
            };
            actions.extend(machine.on(start, Instant::now()));
            continue;
        }
        if let Some(action) = actions.pop_front() {
            let event = match action {
                Action::ReadTip => {
                    let tip_next = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        tip_next = io.tip_next() => tip_next,
                    };
                    Event::Tip(tip_next)
                }
                Action::Open { from, identities } => {
                    let opened = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return,
                        // Dropped, so no further node is sent the identities.
                        _ = switch.changed_from(epoch) => continue,
                        opened = io.open(&identities, from) => opened,
                    };
                    let result = opened.map(|source| {
                        open = Some(Open { from, source });
                    });
                    Event::Opened { from, result }
                }
                Action::Store {
                    generation,
                    seq,
                    changeset: _,
                } => match store_head(io, machine, cancel, switch, epoch, generation, seq).await {
                    Some(stored) => stored,
                    None if cancel.is_cancelled() => return,
                    None => continue,
                },
                Action::Close => {
                    open = None;
                    continue;
                }
                Action::Restart => Event::Restart,
                Action::Wait(delay) => {
                    open = None;
                    let deadline = Instant::now() + delay;
                    // The stores queued behind the wait are done now, as the end of the wait
                    // drops what follows it. A generation's retry is due on its own time, even
                    // while the watch waits; a store that lets a wallet stream again ends the
                    // wait.
                    let behind: Vec<_> = actions.drain(..).collect();
                    let Some(mut restart) =
                        store_now(io, machine, cancel, switch, epoch, behind).await
                    else {
                        return;
                    };
                    restart.retain(|action| match action {
                        Action::Restart => true,
                        // Dropped with the wait; the start after it reads everything again.
                        Action::ReadTip
                        | Action::Open { .. }
                        | Action::Wait(_)
                        | Action::Close
                        | Action::Store { .. } => false,
                    });
                    while restart.is_empty() {
                        let due = machine.next_due().filter(|due| *due < deadline);
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return,
                            _ = switch.changed_from(epoch) => break,
                            _ = tokio::time::sleep_until(deadline) => break,
                            // A long wait does not put off noticing the wallets.
                            _ = tokio::time::sleep_until(next_recheck) => {
                                next_recheck = Instant::now() + RECHECK_INTERVAL;
                                let Some((watched, held)) = read_wallets(io, cancel).await else {
                                    return;
                                };
                                if !machine.watches(&watched, &held) {
                                    break;
                                }
                            }
                            _ = sleep_until_some(due) => {
                                let due = machine.on(Event::Due, Instant::now());
                                let Some(more) = store_now(io, machine, cancel, switch, epoch, due).await else {
                                    return;
                                };
                                restart.extend(more);
                            }
                        }
                    }
                    if !restart.is_empty() {
                        actions.extend(restart);
                        continue;
                    }
                    match read_and_start(io, cancel).await {
                        Some(start) => start,
                        None => return,
                    }
                }
            };
            actions.extend(machine.on(event, Instant::now()));
            continue;
        }
        let Some(subscription) = open.as_mut() else {
            // Nothing to do and nothing open: start over.
            seen.started = false;
            continue;
        };
        let from = subscription.from;
        let event = tokio::select! {
            biased;
            _ = cancel.cancelled() => return,
            _ = switch.changed_from(epoch) => continue,
            _ = sleep_until_some(machine.next_due()) => Event::Due,
            _ = tokio::time::sleep_until(next_recheck) => {
                next_recheck = Instant::now() + RECHECK_INTERVAL;
                // An identity added, removed or held under another incarnation, or a wallet
                // registered or removed: start over from the durable heights.
                let Some((watched, held)) = read_wallets(io, cancel).await else {
                    return;
                };
                if machine.watches(&watched, &held) {
                    continue;
                }
                Event::Start { watched, held }
            }
            event = subscription.source.next() => match event {
                Ok(SubscriptionEvent::StateTransition(event)) => Event::Match(event),
                Ok(SubscriptionEvent::Checkpoint { block_height }) => {
                    Event::Checkpoint(block_height)
                }
                Ok(SubscriptionEvent::Resumed) => continue,
                Ok(SubscriptionEvent::Interrupted) => {
                    tracing::debug!("incoming credit stream interrupted");
                    continue;
                }
                Err(failure) => Event::Ended { from, failure },
            },
        };
        actions.extend(machine.on(event, Instant::now()));
    }
}

/// Records the credit transfers to the wallets' identities while turned on. See the
/// [module documentation](self).
pub struct IncomingCreditWatch {
    sdk: Arc<Sdk>,
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    registry: Arc<ThreadRegistry<WalletWorker>>,
    host_heights: HostHeights<WalletKey>,
    switch: Switch,
    /// Outlives the watch's thread, so a new one after a thread that died keeps the durable
    /// heights.
    machine: tokio::sync::Mutex<Machine<WalletKey>>,
    /// Whether a wallet left out for its persister was logged.
    left_out_logged: AtomicBool,
    /// Whether the identities past the cap were logged.
    capped_logged: AtomicBool,
    /// Set when the manager is dropped: a handle kept past it records nothing again.
    retired: AtomicBool,
}

impl IncomingCreditWatch {
    pub(crate) fn new(
        sdk: Arc<Sdk>,
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Arc<Self> {
        let host_heights: HostHeights<WalletKey> = Arc::default();
        Arc::new(Self {
            sdk,
            wallets,
            registry,
            machine: tokio::sync::Mutex::new(Machine::new(Arc::clone(&host_heights))),
            host_heights,
            switch: Switch::default(),
            left_out_logged: AtomicBool::new(false),
            capped_logged: AtomicBool::new(false),
            retired: AtomicBool::new(false),
        })
    }

    /// Record the credit transfers to the wallets' identities. Off by default. Turning it on starts the
    /// watch's thread, which needs a multi-thread tokio runtime: call it from within one, or
    /// it is refused, as it is once the manager shuts down or is dropped. It records
    /// nothing while the persister does not store incoming credits
    /// ([`stores_incoming_credits`](crate::changeset::PlatformWalletPersistence::stores_incoming_credits)).
    /// Turning it off drops the subscription and what was not durable yet, even when it is
    /// turned on again at once. It waits for a store of the watch under way, and none starts
    /// after it returns until it is turned on again; so do not call this from inside the
    /// persister's `store`, nor from a thread that `store` waits for. The watch's thread is
    /// woken to drop the subscription and an open in flight: until it wakes, a request it is
    /// making may still reach a node. Turning it on again scans from the durable heights as
    /// far as the nodes' replay window reaches, with a gap before that. Refused on an SDK
    /// that does not verify proofs: its tip and transitions are a node's word, which must not
    /// move a height.
    ///
    /// **What it reveals:** the subscription names every identity the wallets hold to every
    /// node it opens a stream on, for as long as it runs: two at a time by default, and
    /// others as streams are reopened, so over time any node of the network may see the list.
    /// A removed identity is still on it after the removal returns, until the watch's next
    /// read of the wallets (every 15 s) or until an open in flight returns: a node may be sent
    /// it again meanwhile. Turning recording off ends that. No row or height is written for it.
    pub fn set_record_incoming_credits(
        self: &Arc<Self>,
        enabled: bool,
    ) -> Result<(), PlatformWalletError> {
        if enabled {
            if !self.sdk.prove() {
                return Err(PlatformWalletError::InvalidParameter(
                    "recording incoming credits needs an SDK that verifies proofs".to_string(),
                ));
            }
            let handle = tokio::runtime::Handle::try_current()
                .ok()
                .filter(|handle| handle.runtime_flavor() == RuntimeFlavor::MultiThread)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidParameter(
                        "recording incoming credits needs a multi-thread tokio runtime".to_string(),
                    )
                })?;
            Arc::clone(self).start(handle);
            // No thread: the manager is shutting down or gone, or one could not be spawned.
            if self.retired.load(Ordering::SeqCst)
                || self.registry.is_closing()
                || !self.registry.is_running(WalletWorker::IncomingCreditWatch)
            {
                return Err(PlatformWalletError::InvalidParameter(
                    "recording incoming credits could not start".to_string(),
                ));
            }
        }
        self.switch.set(enabled);
        Ok(())
    }

    /// Whether credits to the wallets' identities are recorded: never once the manager shuts
    /// down or is dropped, nor while the watch's thread is not running.
    pub fn records_incoming_credits(&self) -> bool {
        Switch::is_on(self.switch.epoch())
            && !self.retired.load(Ordering::SeqCst)
            && !self.registry.is_closing()
            && self.registry.is_running(WalletWorker::IncomingCreditWatch)
    }

    /// Stop for good: the manager is being dropped.
    pub(crate) fn retire(&self) {
        // Before the cancel: a thread started after it must see this.
        self.retired.store(true, Ordering::SeqCst);
        self.registry.cancel(WalletWorker::IncomingCreditWatch);
    }

    /// Drop the seed of a generation no longer published, so it is not kept alive here.
    #[allow(clippy::mutable_key_type)]
    pub(crate) fn forget_generation(
        &self,
        wallet_id: WalletId,
        generation: &Arc<WalletGeneration>,
    ) {
        let mut host = self.host_heights.lock().unwrap_or_else(|e| e.into_inner());
        host.remove(&WalletKey {
            wallet_id,
            generation: Arc::clone(generation),
        });
    }

    /// Take the resume heights the host keeps for `wallet`, as the load or its registration
    /// read them ([`heights_at_start`]), before it is published: its generation starts from
    /// them. Entries of generations no one else holds any more (a registration rolled back) go.
    // `WalletKey` is ordered by the wallet id and the generation's address only, which
    // never change while the key holds the `Arc`.
    #[allow(clippy::mutable_key_type)]
    pub(crate) fn seed_generation(
        &self,
        wallet: &PlatformWallet,
        heights: BTreeMap<Identifier, u64>,
    ) {
        let mut host = self.host_heights.lock().unwrap_or_else(|e| e.into_inner());
        prune_dropped(&mut host);
        host.insert(WalletKey::of(wallet), heights);
    }

    /// Start the watch's thread. Idempotent, and a no-op once the manager shuts down.
    fn start(self: Arc<Self>, handle: tokio::runtime::Handle) {
        let config = WorkerConfig {
            stack_size: None,
            ..coordinator_worker_config()
        };
        let registry = Arc::clone(&self.registry);
        registry.start_thread(WalletWorker::IncomingCreditWatch, config, move |cancel| {
            if self.retired.load(Ordering::SeqCst) {
                return;
            }
            handle.block_on(async {
                let mut machine = self.machine.lock().await;
                drive(&*self, &mut machine, &cancel, &self.switch).await;
            });
        });
    }
}

impl Io for IncomingCreditWatch {
    type Generation = WalletKey;
    type Source = StateTransitionSubscription;

    // `WalletKey` is ordered by the wallet id and the generation's address only, which
    // never change while the key holds the `Arc`.
    #[allow(clippy::mutable_key_type)]
    async fn watched(&self) -> (Watched<WalletKey>, Held<WalletKey>) {
        let mut watched = Watched::new();
        let mut held = Held::new();
        for wallet in self.wallets.load_full().values() {
            let key = WalletKey::of(wallet);
            // Nothing is watched for a backend that would drop what is recorded.
            if !wallet.persister().stores_incoming_credits() {
                if !self.left_out_logged.swap(true, Ordering::Relaxed) {
                    tracing::info!(
                        "incoming credits are not recorded: the persister does not store them"
                    );
                }
                continue;
            }
            let manager = wallet.wallet_manager().read().await;
            // The generation's own info, as in the store: not a replacement's under its id.
            let Some(info) = manager
                .get_wallet_info(&key.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &key.generation))
            else {
                continue;
            };
            let identities = held.entry(key.clone()).or_default();
            // Only the identities the wallet owns: an observed one (looked up, not the
            // wallet's) is not watched. Each with its incarnation, read under the lock every
            // removal of an identity holds for writing.
            for identity in info.identity_manager.wallet_identity_ids(&key.wallet_id) {
                identities.insert(identity, info.identity_manager.removals_of(&identity));
                watched.entry(identity).or_default().insert(key.clone());
            }
        }
        let identities = watched.len();
        let watched = capped(watched);
        if watched.len() < identities && !self.capped_logged.swap(true, Ordering::Relaxed) {
            tracing::info!(
                held = identities,
                watched = watched.len(),
                "too many identities to record incoming credits for all; the rest keep their height"
            );
        }
        (watched, held)
    }

    async fn tip_next(&self) -> Option<u64> {
        match ExtendedEpochInfo::fetch_current_with_metadata(&self.sdk).await {
            Ok((_, metadata)) => Some(metadata.height.saturating_add(1)),
            Err(error) => {
                tracing::debug!(%error, "cannot read the tip for incoming credits");
                None
            }
        }
    }

    async fn open(
        &self,
        identities: &[Identifier],
        from: Option<u64>,
    ) -> Result<StateTransitionSubscription, Failure> {
        self.sdk
            .subscribe_to_events(filters(identities), from, None)
            .await
            .map_err(|error| {
                tracing::debug!(%error, "incoming credit subscription could not open");
                failure(&error)
            })
    }

    /// The one place the watch writes. Under the wallet manager's read lock, which every
    /// removal of an identity or a wallet takes for writing: the generation must still be the
    /// wallet's, and each identity owned by it under the incarnation the machine kept its
    /// state for; the parts of the others are left out and named absent. What is left is
    /// stored under the same guard, with no await between the check and the write (the
    /// persister's reentrancy contract allows a store under the lock). An `Ok` store is
    /// durable; after any error nothing is taken as written, and the machine streams the rows
    /// again or retries the placement. A removal therefore comes wholly before the check, and the write is refused, or
    /// wholly after the store, and its tombstone follows the rows.
    async fn store(
        &self,
        key: &WalletKey,
        changeset: &IncomingCreditChangeSet,
        incarnations: &BTreeMap<Identifier, u64>,
        epoch: u64,
    ) -> StoreAnswer {
        let refused = StoreAnswer {
            durable: false,
            absent: Vec::new(),
        };
        let Some(wallet) = self
            .wallets
            .load()
            .get(&key.wallet_id)
            .cloned()
            .filter(|wallet| Arc::ptr_eq(wallet.generation(), &key.generation))
        else {
            return refused;
        };
        let manager = wallet.wallet_manager().read().await;
        // The generation's own info: a removal takes it out, and retires the generation's
        // persister, under the write lock; a registration under the id puts another one in.
        let Some(info) = manager
            .get_wallet_info(&key.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &key.generation))
        else {
            return refused;
        };
        let owned: BTreeSet<Identifier> = info
            .identity_manager
            .wallet_identity_ids(&key.wallet_id)
            .into_iter()
            .collect();
        let absent: BTreeSet<Identifier> = identities_in(changeset)
            .into_iter()
            .filter(|identity| {
                !owned.contains(identity)
                    || incarnations.get(identity)
                        != Some(&info.identity_manager.removals_of(identity))
            })
            .collect();
        let written = held_only(changeset, |identity| !absent.contains(identity));
        let absent: Vec<Identifier> = absent.into_iter().collect();
        if written.is_empty() {
            return StoreAnswer {
                durable: true,
                absent,
            };
        }
        // No change of the switch during the write: turning recording off returns only once
        // no write is under way, and none starts after it.
        let Some(stored) = self.switch.write_at(epoch, || {
            wallet
                .persister()
                .store(PlatformWalletChangeSet::from(written))
        }) else {
            return refused;
        };
        if let Err(error) = &stored {
            tracing::warn!(%error, "cannot store incoming credits");
        }
        StoreAnswer {
            durable: stored.is_ok(),
            absent,
        }
    }
}

/// The host's resume heights `heights` of a wallet, for the identities its persisted state
/// `start`, read with them, holds. A height kept for an identity that state no longer holds
/// (removed before) is stale: added again, that identity is new.
pub(crate) fn heights_at_start(
    mut heights: BTreeMap<Identifier, u64>,
    start: Option<&IdentityManagerStartState>,
) -> BTreeMap<Identifier, u64> {
    let held: BTreeSet<Identifier> = start
        .into_iter()
        .flat_map(|start| start.wallet_identities.values())
        .flat_map(|identities| identities.values())
        .map(|managed| managed.id())
        .collect();
    heights.retain(|identity, _| held.contains(identity));
    heights
}

/// Drop the seeds of generations no one else holds any more: a registration rolled back
/// before its wallet was published.
#[allow(clippy::mutable_key_type)]
fn prune_dropped(host: &mut BTreeMap<WalletKey, BTreeMap<Identifier, u64>>) {
    host.retain(|key, _| Arc::strong_count(&key.generation) > 1);
}

/// Every identity `changeset` has a part for.
fn identities_in(changeset: &IncomingCreditChangeSet) -> BTreeSet<Identifier> {
    changeset
        .entries
        .iter()
        .map(|entry| entry.identity_id)
        .chain(changeset.resume_heights.keys().copied())
        .chain(changeset.gaps.iter().map(|gap| gap.identity_id))
        .collect()
}

/// `changeset` less its parts for identities `holds` says no.
fn held_only(
    changeset: &IncomingCreditChangeSet,
    holds: impl Fn(&Identifier) -> bool,
) -> IncomingCreditChangeSet {
    let mut held = changeset.clone();
    held.entries.retain(|entry| holds(&entry.identity_id));
    held.resume_heights.retain(|identity, _| holds(identity));
    held.gaps.retain(|gap| holds(&gap.identity_id));
    held
}

#[cfg(test)]
mod tests;
