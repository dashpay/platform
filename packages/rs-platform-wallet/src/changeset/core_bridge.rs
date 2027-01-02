//! Adapter that turns upstream `WalletEvent`s into `PlatformWalletChangeSet`s.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use dashcore::blockdata::transaction::{txout::TxOut, OutPoint, Transaction};
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::Txid;
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, AddressState};
use key_wallet::managed_account::transaction_record::{OutputRole, TransactionRecord};
use key_wallet::transaction_checking::transaction_router::AccountTypeToCheck;
use key_wallet::transaction_checking::{DerivedAddressInfo, TransactionContext};
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Utxo;
use key_wallet_manager::{WalletEvent, WalletId, WalletManager};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::RwLock;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::changeset::changeset::{
    coalesce_account_records, fold_same_txid_records, merge_payment_overlays, AssetLockChangeSet,
    ChainTruncation, CoreChangeSet, HighestUsedIndexes, PaymentOverlay, PlatformWalletChangeSet,
    SweepBatch, UtxoCreditVerdict,
};
use crate::changeset::commit_queue::{CommitQueue, WalletCommits};
use crate::changeset::merge::Merge;
use crate::changeset::pending_broadcast::PendingBroadcast;
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence};
use crate::changeset::wallet_accounting::lacks_an_owned_input;
use crate::wallet::asset_lock::sync::reconstruction;
use crate::wallet::core::account_balance::own_account_balances;
use crate::wallet::core::balance_handler::event_balance;
use crate::wallet::identity::network::sent_payment_status_for_record;
use crate::wallet::identity::types::dashpay::payment::{
    PaymentDirection, PaymentEntry, PaymentStatus,
};
use crate::wallet::platform_wallet::PlatformWalletInfo;

const ADAPTER_STORE_BATCH_LIMIT: usize = 512;

/// How long the adapter waits before it offers the store a fork it refused again.
const REFUSED_FORK_RETRY_INTERVAL: Duration = Duration::from_secs(1);

/// Session fault state for the durable-watermark guard.
#[derive(Default)]
struct AdapterFaultState {
    per_wallet: HashMap<WalletId, bool>,
}

impl AdapterFaultState {
    /// Whether `wallet_id`'s durable watermark must be held frozen.
    fn is_faulted(&self, wallet_id: &WalletId) -> bool {
        self.per_wallet.get(wallet_id).copied().unwrap_or(false)
    }

    fn fault_wallet(&mut self, wallet_id: WalletId, hard_signal: &AtomicBool) {
        self.per_wallet.insert(wallet_id, true);
        hard_signal.store(true, Ordering::Relaxed);
    }
}

/// Per-drain accounting behind the one-line batch diagnostic.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct BatchDiagnostics {
    folded: usize,
    wallets: usize,
    persisted: Option<u32>,
    persisted_by_wallet: BTreeMap<WalletId, u32>,
    frozen: Option<u32>,
    rejected: Option<u32>,
    faulted: usize,
}

impl BatchDiagnostics {
    fn new(folded: usize, wallets: usize) -> Self {
        Self {
            folded,
            wallets,
            ..Self::default()
        }
    }

    fn raise(slot: &mut Option<u32>, height: u32) {
        *slot = Some(slot.map_or(height, |cur| cur.max(height)));
    }

    fn record_persisted(&mut self, height: u32) {
        Self::raise(&mut self.persisted, height);
    }

    fn record_frozen(&mut self, height: u32) {
        Self::raise(&mut self.frozen, height);
    }

    fn record_rejected(&mut self, height: u32) {
        Self::raise(&mut self.rejected, height);
    }
}

impl std::fmt::Display for BatchDiagnostics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "wallet-event batch: folded={} wallets={} synced_height_persisted={:?} \
             synced_height_frozen={:?} synced_height_rejected={:?} faulted={}",
            self.folded, self.wallets, self.persisted, self.frozen, self.rejected, self.faulted,
        )
    }
}

/// What became of a round.
#[derive(Debug)]
pub(crate) enum Round {
    Stored,
    Refused(PersistenceError),
    /// The wallet was removed with events still queued. Nothing of the round is stored, which says
    /// nothing about the store.
    WalletRemoved,
}

/// What became of a fork.
pub(crate) enum ForkRound {
    /// The store follows it, and removed these transactions.
    Stored(Vec<Txid>),
    /// The store cannot follow forks and keeps the replaced blocks.
    Unsupported,
    /// Refused for now. These commits store it before anything later of the wallet.
    Owed(PersistenceError, Arc<WalletCommits>),
    /// Refused, and dropped.
    Refused(PersistenceError),
    /// As `Refused`, after the wallet was removed.
    WalletRemoved,
}

impl From<Result<Option<Vec<Txid>>, PersistenceError>> for ForkRound {
    fn from(answer: Result<Option<Vec<Txid>>, PersistenceError>) -> Self {
        match answer {
            Ok(Some(removed)) => Self::Stored(removed),
            Ok(None) => Self::Unsupported,
            Err(error) => Self::Refused(error),
        }
    }
}

/// Where the adapter commits a round: a manager's [`CommitQueue`], or a backend alone.
pub(crate) trait RoundStore {
    fn commit_round(&self, wallet_id: WalletId, changeset: PlatformWalletChangeSet) -> Round;

    fn commit_truncation(&self, wallet_id: WalletId, truncation: ChainTruncation) -> ForkRound;

    /// The wallet has followed `txids`. Called with the wallet manager held.
    fn forget_unmined(&self, _wallet_id: &WalletId, _txids: &BTreeSet<Txid>) {}

    fn capabilities(&self) -> PersistenceCapabilities;
}

impl<P: PlatformWalletPersistence + ?Sized> RoundStore for P {
    fn commit_round(&self, wallet_id: WalletId, changeset: PlatformWalletChangeSet) -> Round {
        match self.store(wallet_id, changeset) {
            Ok(()) => Round::Stored,
            Err(error) => Round::Refused(error),
        }
    }

    fn commit_truncation(&self, wallet_id: WalletId, truncation: ChainTruncation) -> ForkRound {
        self.store_chain_truncation(wallet_id, &truncation).into()
    }

    fn capabilities(&self) -> PersistenceCapabilities {
        self.persistence_capabilities()
    }
}

/// The rows of a round, without the height it proposed: the adapter holds a refused height back
/// until a rescan, and a rewind may be stored before the rows are.
fn without_sync_height(mut round: PlatformWalletChangeSet) -> PlatformWalletChangeSet {
    if let Some(core) = &mut round.core {
        core.synced_height = None;
        core.synced_height_is_rewind = false;
    }
    round
}

impl RoundStore for CommitQueue {
    fn commit_round(&self, wallet_id: WalletId, changeset: PlatformWalletChangeSet) -> Round {
        let Some(commits) = self.registered(&wallet_id) else {
            return Round::WalletRemoved;
        };
        match commits.commit_or_owe_part(changeset, without_sync_height) {
            Ok(()) => Round::Stored,
            Err(_) if commits.is_retired() => Round::WalletRemoved,
            Err(error) => Round::Refused(error),
        }
    }

    fn commit_truncation(&self, wallet_id: WalletId, truncation: ChainTruncation) -> ForkRound {
        // Also for a removed wallet: the next load of it reads the replaced blocks otherwise.
        let commits = self
            .registered(&wallet_id)
            .unwrap_or_else(|| Arc::new(self.unregistered(wallet_id)));
        match commits.commit_or_owe_truncation(truncation) {
            Err(error) if error.is_reissuable() => ForkRound::Owed(error, commits),
            Err(_) if self.registered(&wallet_id).is_none() => ForkRound::WalletRemoved,
            answer => answer.into(),
        }
    }

    fn forget_unmined(&self, wallet_id: &WalletId, txids: &BTreeSet<Txid>) {
        if let Some(commits) = self.registered(wallet_id) {
            commits.forget_unmined(txids);
        }
    }

    fn capabilities(&self) -> PersistenceCapabilities {
        self.backend().persistence_capabilities()
    }
}

/// Spawn the wallet-event persistence task.
///
/// The `receiver` is the manager's lossless persistence receiver, taken once via
/// `take_persistence_receiver()` before the manager is published to producers, and handed to this
/// function. Exits when `cancel` fires or the persistence channel's sender (the manager) is
/// dropped, in both cases after committing what the exiting drain had consumed — never mid-batch.
///
/// `sync_fault` is the host-visible hard-fault latch: the task sets it (and never clears it) the
/// first time it freezes a durable watermark, so an integrator can surface "verification failed /
/// rescan pending" rather than silently re-freezing on the next launch.
pub fn spawn_wallet_event_adapter<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    cancel: CancellationToken,
) -> JoinHandle<()>
where
    P: PlatformWalletPersistence + 'static,
{
    spawn_wallet_event_adapter_with_durable_cursors(
        wallet_manager,
        persister,
        receiver,
        sync_fault,
        crate::changeset::DurableCursors::default(),
        cancel,
    )
}

/// The durable `synced_height` each wallet's host last accepted, shared by
/// every writer of that cursor and doubling as the lock that orders them.
///
/// Two writers exist: the wallet-event adapter (advances, one per committed batch) and the DashPay
/// rescan reconcile (a deliberate rewind stored with the backfill record that vouches for it).
/// Without one lock across "decide the height" and "store it", an advance the adapter had already
/// projected could be stored after the rewind and put the durable cursor back above the range still
/// to be re-matched, and a rewind could advance the durable cursor past rows the adapter had not
/// yet persisted (dashpay/platform#4302 review). Both take this lock before they read the wallet's
/// in-memory cursor and hold it until their `store()` returns; the adapter takes it before it projects
/// a batch's first event, and strips, at commit time, an advance a rewind has overtaken (see
/// [`RewindBarrier`]) or one above the in-memory cursor, and the reconcile never writes a cursor at or
/// above the recorded durable one.
///
/// Lock order is this mutex, then the wallet manager — never the reverse.
/// Seeded with the cursor each wallet was loaded or created with.
pub type DurableCursors = Arc<DurableCursorState>;

/// The shared state behind [`DurableCursors`].
#[derive(Debug, Default)]
pub struct DurableCursorState {
    /// Per wallet, what its host holds. The ordering lock.
    pub cursors: Arc<tokio::sync::Mutex<BTreeMap<WalletId, DurableCursor>>>,
    /// Per wallet id with no registered wallet, the barrier state the removed
    /// wallet left (see [`RewindBarrier::retire`]). A leaf lock: taken under
    /// the manager lock on both sides, never held across an await.
    pub retired: std::sync::Mutex<BTreeMap<WalletId, RetiredBarrier>>,
}

impl DurableCursorState {
    /// Lock the cursor map, and with it every writer of a cursor.
    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, BTreeMap<WalletId, DurableCursor>> {
        self.cursors.lock().await
    }

    /// The retired-barrier map, poison-tolerant.
    pub fn retired(&self) -> std::sync::MutexGuard<'_, BTreeMap<WalletId, RetiredBarrier>> {
        self.retired
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What a removed wallet leaves under its id for a same-id successor
/// (dashpay/platform#4302 review).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetiredBarrier {
    /// Advances the removed wallet emitted that the adapter has not projected
    /// yet.
    pub in_flight: u64,
    /// The removed wallet's rewind epoch.
    pub epoch: u64,
    /// The removed wallet's final `account_generation`. The successor's starts above it, so a
    /// filter batch whose scripts were reconciled against the predecessor's account set never
    /// matches the successor's generation and is not certified for it.
    pub account_generation: u64,
    /// Forks the removed wallet followed that the store has yet to follow. Until it has, it would
    /// hand a load the replaced blocks.
    pub forks_in_flight: u64,
}

/// What one wallet's host holds, as [`DurableCursors`] records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableCursor {
    /// The `synced_height` the host last accepted.
    pub height: u32,
    /// The [`RewindBarrier`] epoch of the scan advance that put `height` there, when it was one;
    /// `None` for a cursor seeded at load or creation, or written by a backfill round as a rewind.
    pub advance_epoch: Option<u64>,
}

impl DurableCursor {
    /// A cursor the host holds without a known scan advance behind it.
    pub fn at(height: u32) -> Self {
        Self {
            height,
            advance_epoch: None,
        }
    }
}

/// Orders one wallet's `SyncHeightAdvanced` events against in-memory rewinds of its scan cursor, so
/// an advance the engine emitted *before* a rewind is never persisted after it.
#[derive(Debug, Default)]
pub struct RewindBarrier {
    in_flight: u64,
    stale: u64,
    epoch: u64,
    generation_base: u64,
    account_registrations: u64,
    truncations: u64,
    forks_in_flight: u64,
}

impl RewindBarrier {
    pub(crate) fn note_emitted(&mut self) {
        self.in_flight = self.in_flight.saturating_add(1);
    }

    pub(crate) fn arm(&mut self) {
        self.stale = self.in_flight;
        self.epoch = self.epoch.wrapping_add(1);
    }

    pub(crate) fn take_next(&mut self) -> Option<u64> {
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.stale > 0 {
            self.stale -= 1;
            None
        } else {
            Some(self.epoch)
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn retire(&self, account_generation: u64) -> RetiredBarrier {
        RetiredBarrier {
            in_flight: self.in_flight,
            epoch: self.epoch,
            account_generation,
            forks_in_flight: self.forks_in_flight,
        }
    }

    pub(crate) fn inherit(&mut self, retired: RetiredBarrier) {
        self.in_flight = self.in_flight.saturating_add(retired.in_flight);
        self.stale = self.stale.saturating_add(retired.in_flight);
        self.forks_in_flight = self.forks_in_flight.saturating_add(retired.forks_in_flight);
        self.epoch = self.epoch.wrapping_add(retired.epoch).wrapping_add(1);
        self.generation_base = self
            .generation_base
            .max(retired.account_generation.saturating_add(1));
    }

    pub(crate) fn generation_base(&self) -> u64 {
        self.generation_base
    }

    /// Counts the forks the wallet followed, whether or not one lowered its scan cursor.
    pub(crate) fn note_truncated(&mut self) {
        self.truncations = self.truncations.wrapping_add(1);
        self.forks_in_flight = self.forks_in_flight.saturating_add(1);
    }

    /// The store has answered a fork the wallet followed.
    pub(crate) fn note_fork_answered(&mut self) {
        self.forks_in_flight = self.forks_in_flight.saturating_sub(1);
    }

    /// Whether the store may still hold blocks of a branch the wallet has left.
    pub(crate) fn store_is_behind_a_fork(&self) -> bool {
        self.forks_in_flight > 0
    }

    pub(crate) fn truncations(&self) -> u64 {
        self.truncations
    }

    pub(crate) fn note_account_registered(&mut self) {
        self.account_registrations = self.account_registrations.wrapping_add(1);
    }

    pub(crate) fn account_registrations(&self) -> u64 {
        self.account_registrations
    }
}

/// [`spawn_wallet_event_adapter`] sharing `durable_cursors` with the other
/// writer of the durable sync cursor (the DashPay rescan reconcile).
pub(crate) fn spawn_wallet_event_adapter_with_durable_cursors<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    durable_cursors: DurableCursors,
    cancel: CancellationToken,
) -> JoinHandle<()>
where
    P: RoundStore + Send + Sync + 'static,
{
    tokio::spawn(run_wallet_event_adapter(
        wallet_manager,
        persister,
        receiver,
        sync_fault,
        durable_cursors,
        cancel,
    ))
}

async fn project_event_into_batch(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    durable_cursors: &DurableCursors,
    event: &WalletEvent,
    batch: &mut BTreeMap<WalletId, WalletBatch>,
) {
    let wallet_id = event.wallet_id();
    let advance_epoch = match event {
        WalletEvent::SyncHeightAdvanced { .. } => Some({
            let mut wm = wallet_manager.write().await;
            match wm.get_wallet_info_mut(&wallet_id) {
                Some(info) => info.rewind_barrier.take_next(),
                None => {
                    if let Some(retired) = durable_cursors.retired().get_mut(&wallet_id) {
                        retired.in_flight = retired.in_flight.saturating_sub(1);
                    }
                    None
                }
            }
        }),
        _ => None,
    };
    let mut core = build_core_changeset(wallet_manager, event).await;
    core.records_lacking_inputs =
        records_lacking_inputs(wallet_manager, &wallet_id, &core.records).await;
    core.pending_broadcasts = stored_rows_to_delete(wallet_manager, &wallet_id, &core).await;
    let asset_locks = reconstruct_asset_locks_for_event(wallet_manager, event).await;
    let payments = sent_payment_verdicts(wallet_manager, event).await;
    let entry = batch.entry(wallet_id).or_default();
    match advance_epoch {
        Some(None) => {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = ?core.synced_height,
                "wallet-event adapter: dropping a sync-height advance emitted before a rewind"
            );
            core.synced_height = None;
            core.synced_height_is_rewind = false;
        }
        Some(Some(epoch)) if core.synced_height.is_some() => {
            if entry.advance_epoch.is_some_and(|held| held != epoch) {
                entry.core.synced_height = None;
                entry.core.synced_height_is_rewind = false;
            }
            entry.advance_epoch = Some(epoch);
        }
        _ => {}
    }
    entry.core.merge(core);
    entry.asset_locks.merge(asset_locks);
    merge_payment_overlays(&mut entry.payments, payments);
    entry.carries_balance |= event_balance(event).is_some();
}

/// The rows of stored sends that `core` makes needless: it brings the record of the transaction, or
/// its sweep. They go in the same changeset, so the store always has one of the two.
async fn stored_rows_to_delete(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    core: &CoreChangeSet,
) -> BTreeMap<Txid, Option<PendingBroadcast>> {
    if core.records.is_empty() && core.sweeps.is_empty() {
        return BTreeMap::new();
    }
    let recorded = core.records.iter().map(|record| &record.txid);
    let swept = core.sweeps.iter().flat_map(|sweep| &sweep.txids);
    wallet_manager
        .read()
        .await
        .get_wallet_info(wallet_id)
        .map(|info| info.generation.stored_sends_among(recorded.chain(swept)))
        .unwrap_or_default()
        .into_iter()
        .map(|txid| (txid, None))
        .collect()
}

/// Give every wallet whose batch holds a balance-bearing event its account
/// balances ([`CoreChangeSet::account_balances`]), read once, after the batch
/// is drained.
///
/// Upstream's own per-event values cannot serve: they name only the accounts
/// whose cached balance moved since the cache was last refreshed, and the
/// cache is also refreshed where no event follows (an outpoint locked or
/// unlocked, a transaction the wallet checks itself, a restored snapshot), so
/// a change made there never reaches a stored row. Reading the wallet once the
/// batch is drained gives the balance after every event in it. It can also hold
/// the effect of an event emitted after the drain last looked at the channel:
/// certainly when the drain stopped at [`ADAPTER_STORE_BATCH_LIMIT`], and
/// possibly otherwise, since the manager can emit while this task waits for its
/// locks. That event is already queued, and its round stores a newer read.
async fn snapshot_account_balances(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    batch: &mut BTreeMap<WalletId, WalletBatch>,
) {
    if !batch
        .values()
        .any(|wallet_batch| wallet_batch.carries_balance)
    {
        return;
    }
    let wm = wallet_manager.read().await;
    for (wallet_id, wallet_batch) in batch.iter_mut() {
        if !wallet_batch.carries_balance {
            continue;
        }
        // A wallet the manager no longer holds gets none: there is no row
        // left for them.
        if let Some(info) = wm.get_wallet_info(wallet_id) {
            wallet_batch.core.account_balances = own_account_balances(
                &info.core_wallet.accounts,
                info.core_wallet.metadata.last_processed_height,
            );
        }
    }
}

async fn drop_watermarks_above_the_live_cursor(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    batch: &mut BTreeMap<WalletId, WalletBatch>,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let wm = wallet_manager.read().await;
    for (wallet_id, wallet_batch) in batch.iter_mut() {
        let Some(height) = wallet_batch.core.synced_height else {
            continue;
        };
        if wallet_batch.core.synced_height_is_rewind {
            continue;
        }
        let Some(info) = wm.get_wallet_info(wallet_id) else {
            // No wallet holds this id any more: nothing may persist a cursor
            // for it, and a same-id successor must not find one.
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = height,
                "wallet-event adapter: dropping a sync-height advance for a removed wallet"
            );
            wallet_batch.core.synced_height = None;
            continue;
        };
        if wallet_batch
            .advance_epoch
            .is_some_and(|epoch| epoch != info.rewind_barrier.epoch())
        {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = height,
                "wallet-event adapter: dropping a sync-height advance a rewind overtook"
            );
            wallet_batch.core.synced_height = None;
            continue;
        }
        let live = info.core_wallet.synced_height();
        if height > live {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                projected = height,
                live,
                "wallet-event adapter: dropping a sync-height advance projected before a rewind"
            );
            wallet_batch.core.synced_height = None;
        }
    }
}

async fn run_wallet_event_adapter<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    mut receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    durable_cursors: DurableCursors,
    cancel: CancellationToken,
) where
    P: RoundStore + Send + Sync + 'static,
{
    tracing::debug!("wallet-event adapter task started");
    let fault = Arc::new(Mutex::new(AdapterFaultState::default()));
    let freeze_logged = Arc::new(AtomicBool::new(false));
    // The claim carried between the chunks of one cancellation drain. Empty
    // while a commit is in flight — the claim rides into the blocking task and
    // back out — and released before the task parks for the next event, since
    // an idle adapter must hold nothing (issue #4133).
    let mut drain_persister: Option<Arc<P>> = None;
    // The fork the last drain stopped at. What came before it is committed by now.
    let mut next_fork: Option<WalletEvent> = None;

    loop {
        let first = if let Some(fork) = next_fork.take() {
            Some(fork)
        } else if cancel.is_cancelled() {
            match receiver.try_recv() {
                Ok(event) => Some(event),
                Err(_) => break,
            }
        } else {
            // About to park with nothing consumed: hold no strong reference,
            // or a dropped manager's store stays open until this task next
            // polls (issue #4133).
            drain_persister = None;
            tokio::select! {
                recv = receiver.recv() => recv,
                _ = cancel.cancelled() => continue,
            }
        };

        let Some(event) = first else {
            if !cancel.is_cancelled() {
                tracing::error!("WalletEvent persistence channel closed unexpectedly");
            }
            break;
        };

        // Claim the persister before draining more events. A concurrent owner release must not
        // leave the rest of the batch consumed without a commit.
        let persister_for_commit = match drain_persister.take() {
            Some(claimed) => claimed,
            None => match persister.upgrade() {
                Some(claimed) => claimed,
                None => {
                    tracing::warn!(
                        "persister already released when the wallet-event adapter woke; \
                         exiting with the backlog uncommitted — the next scan re-derives it"
                    );
                    break;
                }
            },
        };

        // Registering a wallet takes this lock too, so what is projected for a wallet removed
        // meanwhile is not committed to one registered again under its id.
        let mut cursors = Arc::clone(&durable_cursors.cursors).lock_owned().await;
        if let Some((wallet_id, truncation)) = chain_truncation(&event) {
            let round = commit_truncation(
                &persister_for_commit,
                wallet_id,
                truncation,
                &fault,
                &sync_fault,
                &freeze_logged,
                &mut cursors,
            )
            .await;
            let removed = match round {
                ForkRound::Stored(removed) => Some(removed.into_iter().collect()),
                ForkRound::Owed(_, commits) => {
                    // Free while the store is offered the fork again: registering any wallet needs
                    // them.
                    drop(cursors);
                    let answered = wait_for_the_store_to_take_a_fork(&commits, &cancel).await;
                    cursors = Arc::clone(&durable_cursors.cursors).lock_owned().await;
                    answered.then(|| commits.unmined())
                }
                ForkRound::Unsupported | ForkRound::Refused(_) | ForkRound::WalletRemoved => {
                    Some(BTreeSet::new())
                }
            };
            // Without an answer, at a shutdown, what is left is stored behind the fork if the store
            // takes it before the end. A payment mined again is then stored as pending, and the
            // first sweep after the next load confirms it from its record.
            if let Some(removed) = removed {
                follow_a_fork(
                    &wallet_manager,
                    &durable_cursors,
                    &*persister_for_commit,
                    wallet_id,
                    removed,
                )
                .await;
            }
        }
        let mut batch: BTreeMap<WalletId, WalletBatch> = BTreeMap::new();
        let mut closed = false;
        project_event_into_batch(&wallet_manager, &durable_cursors, &event, &mut batch).await;
        let mut folded = 1usize;
        while folded < ADAPTER_STORE_BATCH_LIMIT {
            match receiver.try_recv() {
                Ok(fork @ WalletEvent::ChainTruncated { .. }) => {
                    next_fork = Some(fork);
                    break;
                }
                Ok(event) => {
                    project_event_into_batch(&wallet_manager, &durable_cursors, &event, &mut batch)
                        .await;
                    folded += 1;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }

        drop_watermarks_above_the_live_cursor(&wallet_manager, &mut batch).await;
        snapshot_account_balances(&wallet_manager, &mut batch).await;
        let batch_wallet_ids: Vec<WalletId> = batch
            .iter()
            .filter(|(_, wallet_batch)| {
                !wallet_batch.core.is_empty_no_records()
                    || !Merge::is_empty(&wallet_batch.asset_locks)
                    || !wallet_batch.payments.is_empty()
            })
            .map(|(wallet_id, _)| *wallet_id)
            .collect();
        let settled: Arc<Mutex<Vec<WalletId>>> = Arc::new(Mutex::new(Vec::new()));
        let settled_for_commit = Arc::clone(&settled);
        let sync_fault_for_commit = Arc::clone(&sync_fault);
        let fault_for_commit = Arc::clone(&fault);
        let freeze_for_commit = Arc::clone(&freeze_logged);
        let wallet_ids_for_commit = batch_wallet_ids.clone();
        let committed = tokio::task::spawn_blocking(move || {
            let mut fault = fault_for_commit
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut settled = settled_for_commit
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let diag = commit_batch_under_writer_lock(
                &*persister_for_commit,
                batch,
                folded,
                &wallet_ids_for_commit,
                &mut fault,
                &sync_fault_for_commit,
                &freeze_for_commit,
                &mut settled,
                &mut cursors,
            );
            drop(cursors);
            (persister_for_commit, diag)
        })
        .await;

        let diag = match committed {
            Ok((claimed, diag)) => {
                drain_persister = Some(claimed);
                diag
            }
            Err(join_error) => {
                let settled_ids = settled
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .iter()
                    .copied()
                    .collect::<HashSet<_>>();
                let unsettled: Vec<WalletId> = batch_wallet_ids
                    .iter()
                    .copied()
                    .filter(|id| !settled_ids.contains(id))
                    .collect();
                {
                    let mut fault = fault
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    for wallet_id in &unsettled {
                        fault.fault_wallet(*wallet_id, &sync_fault);
                    }
                }
                if !unsettled.is_empty() && !freeze_logged.swap(true, Ordering::Relaxed) {
                    log::error!(
                        "SYNC WATERMARK FROZEN: the wallet-event commit thread panicked ({}); \
                         {} wallet(s) whose rows have an unknown outcome are now held so the \
                         next scan re-persists them (dashpay/platform#4370). \
                         syncFaultDetected() is latched.",
                        join_error,
                        unsettled.len()
                    );
                }
                tracing::error!(
                    error = %join_error,
                    folded,
                    settled = settled_ids.len(),
                    frozen = unsettled.len(),
                    "wallet-event commit thread failed; freezing the wallets whose \
                     rows have an unknown outcome"
                );
                continue;
            }
        };

        log::info!("{}", diag);

        if closed {
            if !cancel.is_cancelled() {
                tracing::error!("WalletEvent persistence channel closed unexpectedly");
            }
            break;
        }
    }
    tracing::debug!("wallet-event adapter task exiting");
}

/// The fork `event` reports, as a store follows it.
fn chain_truncation(event: &WalletEvent) -> Option<(WalletId, ChainTruncation)> {
    match event {
        WalletEvent::ChainTruncated {
            wallet_id,
            height,
            txids,
            unconfirmed_txids,
            restored_outpoints,
            ..
        } => Some((
            *wallet_id,
            ChainTruncation {
                height: *height,
                txids: txids.clone(),
                unconfirmed_txids: unconfirmed_txids.clone(),
                restored_outpoints: restored_outpoints.clone(),
            },
        )),
        _ => None,
    }
}

fn lower_durable_cursor(
    cursors: &mut BTreeMap<WalletId, DurableCursor>,
    wallet_id: WalletId,
    height: u32,
) {
    if let Some(cursor) = cursors.get_mut(&wallet_id) {
        if cursor.height > height {
            *cursor = DurableCursor::at(height);
        }
    }
}

/// Follow in memory what the store did to sent payments when it removed `unmined` with a fork.
/// Never before the store did: until then it still holds the blocks that confirmed them.
async fn follow_a_fork<P: RoundStore + ?Sized>(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    durable_cursors: &DurableCursors,
    store: &P,
    wallet_id: WalletId,
    unmined: BTreeSet<Txid>,
) {
    let mut wm = wallet_manager.write().await;
    if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
        info.rewind_barrier.note_fork_answered();
        for owner in info.identity_manager.identity_ids() {
            let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
                continue;
            };
            for txid in &unmined {
                let payment = managed.dashpay_payments_mut().get_mut(&txid.to_string());
                if payment.is_some_and(PaymentEntry::unconfirm) {
                    tracing::info!(%owner, %txid, "a fork dropped a sent payment's block");
                }
            }
        }
    } else if let Some(retired) = durable_cursors.retired().get_mut(&wallet_id) {
        retired.forks_in_flight = retired.forks_in_flight.saturating_sub(1);
    }
    store.forget_unmined(&wallet_id, &unmined);
}

/// Have the store follow a fork, in a write of its own.
///
/// A refusal is treated as for a round of changes: the wallet's sync height is held back, and the
/// commit queue writes a truncation that may still land before anything later of the wallet.
async fn commit_truncation<P>(
    persister: &Arc<P>,
    wallet_id: WalletId,
    truncation: ChainTruncation,
    fault: &Arc<Mutex<AdapterFaultState>>,
    sync_fault: &AtomicBool,
    freeze_logged: &AtomicBool,
    cursors: &mut BTreeMap<WalletId, DurableCursor>,
) -> ForkRound
where
    P: RoundStore + Send + Sync + 'static,
{
    let height = truncation.height;
    tracing::info!(
        wallet_id = %hex::encode(wallet_id),
        height,
        removed = truncation.txids.len(),
        unconfirmed = truncation.unconfirmed_txids.len(),
        restored = truncation.restored_outpoints.len(),
        "storing a chain fork"
    );
    let store = Arc::clone(persister);
    let round = tokio::task::spawn_blocking(move || store.commit_truncation(wallet_id, truncation))
        .await
        .unwrap_or_else(|panic| ForkRound::Refused(PersistenceError::backend(panic)));
    // An owed fork is written before anything later of the wallet, so this is what the store holds
    // by the time anyone builds on the cursor.
    if matches!(round, ForkRound::Stored(_) | ForkRound::Owed(..)) {
        lower_durable_cursor(cursors, wallet_id, height);
    }
    let failure = match &round {
        ForkRound::Stored(_) | ForkRound::WalletRemoved => return round,
        ForkRound::Unsupported => {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                height,
                "the store cannot follow a chain fork; it keeps the replaced blocks until a rescan"
            );
            return round;
        }
        ForkRound::Owed(error, _) | ForkRound::Refused(error) => error,
    };
    fault
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .fault_wallet(wallet_id, sync_fault);
    if !freeze_logged.swap(true, Ordering::Relaxed) {
        log::error!(
            "SYNC WATERMARK FROZEN: the store did not follow a chain fork at height {} for wallet \
             {} ({}); its sync height is held back (dashpay/platform#5380). syncFaultDetected() \
             is latched.",
            height,
            hex::encode(wallet_id),
            failure
        );
    }
    tracing::error!(
        wallet_id = %hex::encode(wallet_id),
        height,
        error = %failure,
        "the store did not follow a chain fork"
    );
    round
}

/// Offer the store a fork it refused for now until it takes it or refuses it for good. `false` when
/// it still refuses it for now after `cancel`, which brings the next offer forward and makes it the
/// last.
///
/// The adapter looks at no later event before that. One may report that the new branch mined a
/// payment of the replaced blocks again. If it were read first, the fork would then take that new
/// confirmation for the old one. Little is lost by waiting: the commit queue stores nothing later
/// of this wallet before the fork either.
///
/// `commits` are the ones that owe the fork, also when the wallet is removed meanwhile.
async fn wait_for_the_store_to_take_a_fork(
    commits: &Arc<WalletCommits>,
    cancel: &CancellationToken,
) -> bool {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {}
            _ = tokio::time::sleep(REFUSED_FORK_RETRY_INTERVAL) => {}
        }
        let retried = Arc::clone(commits);
        match tokio::task::spawn_blocking(move || retried.still_owes_a_fork()).await {
            Ok(true) if cancel.is_cancelled() => return false,
            Ok(true) => {}
            Ok(false) => return true,
            Err(panic) => {
                tracing::error!(error = %panic, "the store panicked on a fork it had refused");
                return true;
            }
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn commit_batch<P>(
    persister: &P,
    batch: BTreeMap<WalletId, WalletBatch>,
    folded: usize,
    fault: &mut AdapterFaultState,
    sync_fault: &AtomicBool,
    freeze_logged: &AtomicBool,
    settled: &mut Vec<WalletId>,
) -> BatchDiagnostics
where
    P: RoundStore + ?Sized,
{
    let mut diag = BatchDiagnostics::new(folded, batch.len());
    for (wallet_id, wallet_batch) in batch {
        commit_wallet(
            persister,
            wallet_id,
            wallet_batch,
            &mut diag,
            fault,
            sync_fault,
            freeze_logged,
            settled,
        );
    }
    diag
}

#[allow(clippy::too_many_arguments)]
fn commit_batch_under_writer_lock<P>(
    persister: &P,
    batch: BTreeMap<WalletId, WalletBatch>,
    folded: usize,
    batch_wallet_ids: &[WalletId],
    fault: &mut AdapterFaultState,
    sync_fault: &AtomicBool,
    freeze_logged: &AtomicBool,
    settled: &mut Vec<WalletId>,
    cursors: &mut BTreeMap<WalletId, DurableCursor>,
) -> BatchDiagnostics
where
    P: RoundStore + ?Sized,
{
    let mut diag = BatchDiagnostics::new(folded, batch.len());
    let advance_epochs: BTreeMap<WalletId, Option<u64>> = batch
        .iter()
        .map(|(wallet_id, wallet_batch)| (*wallet_id, wallet_batch.advance_epoch))
        .collect();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for (wallet_id, wallet_batch) in batch {
            commit_wallet(
                persister,
                wallet_id,
                wallet_batch,
                &mut diag,
                fault,
                sync_fault,
                freeze_logged,
                settled,
            );
        }
    }));
    for (wallet_id, height) in &diag.persisted_by_wallet {
        cursors.insert(
            *wallet_id,
            DurableCursor {
                height: *height,
                advance_epoch: advance_epochs.get(wallet_id).copied().flatten(),
            },
        );
    }
    if let Err(panic) = unwound {
        for wallet_id in batch_wallet_ids {
            if !settled.contains(wallet_id) {
                fault.fault_wallet(*wallet_id, sync_fault);
            }
        }
        std::panic::resume_unwind(panic);
    }
    diag
}

#[allow(clippy::too_many_arguments)]
fn commit_wallet<P>(
    persister: &P,
    wallet_id: WalletId,
    wallet_batch: WalletBatch,
    diag: &mut BatchDiagnostics,
    fault: &mut AdapterFaultState,
    sync_fault: &AtomicBool,
    freeze_logged: &AtomicBool,
    settled: &mut Vec<WalletId>,
) where
    P: RoundStore + ?Sized,
{
    let WalletBatch {
        mut core,
        asset_locks,
        payments,
        advance_epoch: _,
        carries_balance: _,
    } = wallet_batch;
    {
        // Sent-payment verdicts reach a host only through the payment-overlay
        // slot, which a persister advertises with `DASHPAY_PAYMENTS`. A host
        // without it would take the round, return `Ok`, and drop the verdict
        // on the floor — so withhold it and say so, once per round that had
        // one. Unlike a withheld sweep this does not freeze the watermark:
        // the verdict is derived state, so a host that later ships the slot
        // re-derives it from the records and the reconcile pass, whereas a
        // dropped removal has no such recovery.
        let payments = if payments.is_empty() {
            None
        } else if persister
            .capabilities()
            .contains(PersistenceCapabilities::DASHPAY_PAYMENTS)
        {
            // The overlay is the ONLY carrier. A backend that attests
            // `DASHPAY_PAYMENTS` owes durability for these rows — the SQLite
            // one patches them into the authoritative identity blob inside its
            // own write transaction, an FFI host stores them in its own
            // payment rows. The adapter deliberately does not ship a whole
            // `IdentityEntry` alongside: it captured the verdict under the
            // wallet-manager write lock and releases it well before this
            // `store()`, so such a snapshot would be stale on arrival and
            // would erase any payment a concurrent `record_dashpay_payment`
            // persisted in the gap (dashpay/platform#4651).
            Some(payments)
        } else {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                identities = payments.len(),
                rows = payments.values().map(BTreeMap::len).sum::<usize>(),
                "Persister does not advertise DASHPAY_PAYMENTS; withholding this round's \
                 sent-payment verdicts. Swept sent payments stay as stored until the host \
                 adopts the payment-overlay slot."
            );
            None
        };
        let is_faulted = fault.is_faulted(&wallet_id);
        if is_faulted {
            diag.faulted += 1;
        }
        let proposed_height = core.synced_height;
        freeze_synced_height_if_faulted(&mut core, is_faulted);
        if is_faulted {
            if let Some(h) = proposed_height {
                diag.record_frozen(h);
            }
        }
        if core.is_empty_no_records() && Merge::is_empty(&asset_locks) && payments.is_none() {
            return;
        }
        let offered_height = core.synced_height;

        let sweep_removal_unsupported = !core.sweeps.is_empty()
            && !persister
                .capabilities()
                .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL);
        if sweep_removal_unsupported {
            // Strip the durable watermark from this round too: the adapter may fold a sweep and
            // a later height together. Durable coverage must not outrun an unapplied removal.
            // Keep `last_processed_height`, the adapter's own progress marker.
            core.synced_height = None;
            core.synced_height_is_rewind = false;
        }

        let cs = PlatformWalletChangeSet {
            core: Some(core),
            asset_locks: (!Merge::is_empty(&asset_locks)).then_some(asset_locks),
            dashpay_payments_overlay: payments,
            ..PlatformWalletChangeSet::default()
        };
        let store_result = persister.commit_round(wallet_id, cs);
        settled.push(wallet_id);
        match store_result {
            Round::WalletRemoved => tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                "a round of a removed wallet is dropped"
            ),
            Round::Stored if sweep_removal_unsupported => {
                if fault_and_freeze(
                    diag,
                    WithheldHeight::Frozen(offered_height),
                    fault,
                    sync_fault,
                    wallet_id,
                    is_faulted,
                    freeze_logged,
                ) {
                    log::error!(
                        "SYNC WATERMARK FROZEN: persister for wallet {} does not advertise \
                         CORE_SWEEP_REMOVAL but this round swept one or more transactions; a \
                         removal must never be reported durable to a backend that cannot apply \
                         it, so the sync watermark is held back (dashpay/platform#4406).",
                        hex::encode(wallet_id)
                    );
                }
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    "Persister lacks CORE_SWEEP_REMOVAL for a changeset carrying sweeps; \
                     freezing this wallet's sync watermark rather than trusting an unversioned \
                     store() success"
                );
            }
            Round::Stored => {
                if let Some(h) = offered_height {
                    diag.record_persisted(h);
                    diag.persisted_by_wallet.insert(wallet_id, h);
                }
            }
            Round::Refused(e) => {
                let withheld = if sweep_removal_unsupported {
                    WithheldHeight::Frozen(offered_height)
                } else {
                    WithheldHeight::Rejected(offered_height)
                };
                if fault_and_freeze(
                    diag,
                    withheld,
                    fault,
                    sync_fault,
                    wallet_id,
                    is_faulted,
                    freeze_logged,
                ) {
                    log::error!(
                        "SYNC WATERMARK FROZEN: persister rejected a changeset for wallet {} ({}); \
                         its durable sync height is now held so the next scan re-persists the \
                         missing rows (dashpay/platform#4069). syncFaultDetected() is latched.",
                        hex::encode(wallet_id),
                        e
                    );
                }
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "Persister rejected core changeset; freezing this wallet's sync watermark so the next scan re-persists the missing rows (dashpay/platform#4069)"
                );
            }
        }
    }
}

/// How a round's proposed `synced_height` was withheld, for [`BatchDiagnostics`]. The two are
/// different answers to "where is the watermark?": a REJECTED height was offered to the store and
/// the store said no, so the operator looks at the persister; a FROZEN height was stripped by the
/// adapter before the store ever saw it — the sweep guard does this when the backend never attested
/// `CORE_SWEEP_REMOVAL` — so the operator looks at the host's missing capability, not at a store
/// that in fact returned `Ok`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WithheldHeight {
    /// Stripped by the adapter; never offered to the store.
    Frozen(Option<u32>),
    /// Offered to the store, which returned an error.
    Rejected(Option<u32>),
}

/// The bookkeeping shared by the two ways a round fails to be durably applied — a rejected
/// `store()`, and a nominal success from a backend that cannot have applied the round's sweeps.
/// Records the withheld advance under the field that says which of the two it was, faults the
/// wallet (counting it once per drain: a wallet that entered already faulted was counted at the top
/// of the loop, and a repeat failure must not count it again), and returns whether this is the
/// drain's first freeze — the caller owns the one-shot `log`-facade line, whose wording differs per
/// cause (android_logger forwards `log` to logcat; `tracing` may not).
fn fault_and_freeze(
    diag: &mut BatchDiagnostics,
    withheld: WithheldHeight,
    fault: &mut AdapterFaultState,
    sync_fault: &AtomicBool,
    wallet_id: WalletId,
    entered_faulted: bool,
    freeze_logged: &AtomicBool,
) -> bool {
    match withheld {
        WithheldHeight::Frozen(Some(h)) => diag.record_frozen(h),
        WithheldHeight::Rejected(Some(h)) => diag.record_rejected(h),
        WithheldHeight::Frozen(None) | WithheldHeight::Rejected(None) => {}
    }
    fault.fault_wallet(wallet_id, sync_fault);
    if !entered_faulted {
        diag.faulted += 1;
    }
    !freeze_logged.swap(true, Ordering::Relaxed)
}

fn freeze_synced_height_if_faulted(core: &mut CoreChangeSet, persistence_faulted: bool) {
    if persistence_faulted {
        core.synced_height = None;
        core.synced_height_is_rewind = false;
    }
}

/// Per-wallet fold of one drain: the projected core rows plus any
/// tracked-asset-lock entries reconstructed from the same events. Both
/// sub-changesets are committed in a single `store()` per wallet.
#[derive(Default)]
struct WalletBatch {
    core: CoreChangeSet,
    asset_locks: AssetLockChangeSet,
    payments: PaymentOverlay,
    advance_epoch: Option<u64>,
    /// Whether the batch holds an event upstream sends with a balance
    /// ([`event_balance`]): such a batch carries the wallet's account
    /// balances, read by [`snapshot_account_balances`] once it is drained.
    carries_balance: bool,
}

async fn reconstruct_asset_locks_for_event(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    event: &WalletEvent,
) -> AssetLockChangeSet {
    let (wallet_id, candidates): (WalletId, Vec<&TransactionRecord>) = match event {
        WalletEvent::TransactionDetected {
            wallet_id, record, ..
        } => (
            *wallet_id,
            std::iter::once(&**record)
                .filter(|r| reconstruction::is_reconstruction_candidate(r))
                .collect(),
        ),
        WalletEvent::BlockProcessed {
            wallet_id,
            inserted,
            updated,
            ..
        } => (
            *wallet_id,
            inserted
                .iter()
                .chain(updated.iter())
                .filter(|r| reconstruction::is_reconstruction_candidate(r))
                .collect(),
        ),
        // A chainlock's bulk promotion (`InBlock` →
        // `InChainLockedBlock`) surfaces ONLY here — the promoted
        // records never re-flow as `TransactionDetected` /
        // `BlockProcessed`. Without this arm, entries a restore scan
        // inserted at pre-finality statuses stayed there for the whole
        // session (the scan detects historical funding txs before any
        // chainlock is applied); see
        // `enrich_tracked_asset_locks_from_chain_lock`.
        WalletEvent::ChainLockProcessed {
            wallet_id,
            chain_lock,
            locked_transactions,
        } => {
            return reconstruction::enrich_tracked_asset_locks_from_chain_lock(
                wallet_manager,
                wallet_id,
                chain_lock.block_height,
                locked_transactions,
            )
            .await;
        }
        // The subtractive arm: a swept funding tx can never confirm, so
        // every tracked lock it funds is dead. Nothing else cascades the
        // sweep into this table — without this arm the entry is a zombie
        // `resume_asset_lock` re-broadcasts and waits on without bound,
        // mirrored forever by every store. A chainlocked return re-emits
        // the funding record through the arms above, which re-insert the
        // entry, so removal here is not a one-way door.
        WalletEvent::TransactionsSwept {
            wallet_id, txids, ..
        } => {
            return reconstruction::remove_tracked_asset_locks_for_swept(
                wallet_manager,
                wallet_id,
                txids,
            )
            .await;
        }
        _ => return AssetLockChangeSet::default(),
    };
    if candidates.is_empty() {
        return AssetLockChangeSet::default();
    }
    reconstruction::reconstruct_tracked_asset_locks(wallet_manager, &wallet_id, &candidates).await
}

async fn instant_lock_changeset(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    txid: &Txid,
    instant_lock: &InstantLock,
) -> CoreChangeSet {
    let mut cs = CoreChangeSet::default();
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        cs.instant_locks_for_non_final_records
            .insert(*txid, instant_lock.clone());
        return cs;
    };
    let chain_locked = info
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter(|account| !account.managed_account_type().is_contact_owned())
        .any(|account| {
            account.transaction_is_finalized(txid)
                || account.transactions().get(txid).is_some_and(|record| {
                    matches!(record.context, TransactionContext::InChainLockedBlock(_))
                })
        });
    if chain_locked {
        return cs;
    }
    cs.instant_locks_for_non_final_records
        .insert(*txid, instant_lock.clone());
    let (slices, verdicts) = slices_and_verdicts_for_txid(info, txid);
    // The persister learns a record's context only from a re-emitted
    // record; the lock map above does not carry it there. The wallet
    // rewrote an unconfirmed record's context to `InstantSend` before
    // emitting this event (a mined record keeps its block), so re-emit the
    // manager's slices for the txid. Without this the stored row stays at
    // mempool until the block, and a send the network has locked keeps
    // reading "Sending". Same shape as a `BlockProcessed` update: the
    // records and their owned outputs' verdicts, from which a persister
    // rewrites the transaction's own coins as it does for a block.
    cs.account_records = slices
        .into_iter()
        .filter(|r| !is_contact_watch_only(r))
        .collect();
    cs.records = cs.account_records.clone();
    fold_same_txid_records(&mut cs.records);
    cs.utxo_credit_verdicts = verdicts;
    cs.merge(linked_lock_coins(info, [*txid]));
    cs
}

/// The coins of every tracked asset lock among `txids`, or linked to one of them: a lock whose
/// change it spends, or that spends one of its coins.
///
/// The load replays an unsettled lock from its row, in memory only, so no `TransactionDetected`
/// told the store of its coins. They go with the first write about a transaction of the chain. All
/// of them, because the next load replays a lock only while the store has every input unspent: with
/// the parent stored alone, the change its child spends is gone and the child's other inputs are
/// offered again. The parent can be any transaction: the block of a coin that a replayed lock took
/// stores the coin as spent.
pub(crate) fn linked_lock_coins(
    info: &PlatformWalletInfo,
    txids: impl IntoIterator<Item = Txid>,
) -> CoreChangeSet {
    if info.tracked_asset_locks.is_empty() {
        return CoreChangeSet::default();
    }
    let locks: BTreeMap<Txid, &Transaction> = info
        .tracked_asset_locks
        .iter()
        .map(|(out_point, lock)| (out_point.txid, &lock.transaction))
        .collect();
    let accounts = info.core_wallet.accounts.all_accounts();
    let parents = |txid: &Txid| -> Vec<Txid> {
        let recorded = || {
            accounts
                .iter()
                .find_map(|account| account.transactions().get(txid))
                .map(|record| &record.transaction)
        };
        let Some(transaction) = locks.get(txid).copied().or_else(recorded) else {
            return Vec::new();
        };
        transaction
            .input
            .iter()
            .map(|input| input.previous_output.txid)
            .filter(|parent| locks.contains_key(parent))
            .collect()
    };
    let mut coins = CoreChangeSet::default();
    let mut seen: BTreeSet<Txid> = BTreeSet::new();
    let mut next: Vec<Txid> = txids.into_iter().collect();
    while let Some(txid) = next.pop() {
        if !seen.insert(txid) {
            continue;
        }
        if locks.contains_key(&txid) {
            coins.merge(asset_lock_coins(info, &txid));
        }
        next.extend(locks.iter().filter_map(|(child, lock)| {
            lock.input
                .iter()
                .any(|input| input.previous_output.txid == txid)
                .then_some(*child)
        }));
        next.extend(parents(&txid));
    }
    coins
}

/// The coins the asset lock transaction `txid` took from the wallet, those of its own the wallet
/// still holds, and the InstantSend lock that makes these spendable before the block.
fn asset_lock_coins(info: &PlatformWalletInfo, txid: &Txid) -> CoreChangeSet {
    let mut coins = CoreChangeSet::default();
    for account in info.core_wallet.accounts.all_accounts() {
        if account.managed_account_type().is_contact_owned() {
            continue;
        }
        if let Some(record) = account.transactions().get(txid) {
            coins.spent_utxos.extend(derive_spent_utxos(record));
            if let TransactionContext::InstantSend(lock) = &record.context {
                coins
                    .instant_locks_for_non_final_records
                    .insert(*txid, lock.clone());
            }
        }
        if let Some(funds) = account.as_funds() {
            let held = funds.utxos.values();
            coins
                .new_utxos
                .extend(held.filter(|coin| coin.outpoint.txid == *txid).cloned());
        }
    }
    if coins.spent_utxos.is_empty() {
        // A ChainLock dropped the record.
        let replayed = info.replayed_lock_spends.get(txid);
        coins
            .spent_utxos
            .extend(replayed.into_iter().flatten().flat_map(derive_spent_utxos));
    }
    coins
}

fn newly_locked(locked_outpoints: &[OutPoint]) -> BTreeMap<OutPoint, bool> {
    locked_outpoints
        .iter()
        .map(|outpoint| (*outpoint, true))
        .collect()
}

/// Project an upstream [`WalletEvent`] into a [`CoreChangeSet`] suitable
/// for atomic persistence. Account balances are not part of it: they are read
/// once per batch, by [`snapshot_account_balances`].
async fn build_core_changeset(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    event: &WalletEvent,
) -> CoreChangeSet {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    match event {
        WalletEvent::TransactionDetected {
            wallet_id,
            record,
            addresses_derived,
            locked_outpoints,
            ..
        } => {
            let (slices, utxo_credit_verdicts): (
                Vec<TransactionRecord>,
                BTreeMap<OutPoint, UtxoCreditVerdict>,
            ) = match wallet_slices_and_verdicts_for_txid(wallet_manager, wallet_id, &record.txid)
                .await
            {
                Some(read) => read,
                None => (vec![(**record).clone()], BTreeMap::new()),
            };
            let owned: Vec<TransactionRecord> = slices
                .iter()
                .filter(|r| !is_contact_watch_only(r))
                .cloned()
                .collect();
            let (addresses_marked_used, account_highest_used) =
                collect_usage_deltas(wallet_manager, wallet_id, vec![&**record]).await;
            let mut folded = owned.clone();
            fold_same_txid_records(&mut folded);
            let linked = wallet_manager
                .read()
                .await
                .get_wallet_info(wallet_id)
                .map(|info| linked_lock_coins(info, [record.txid]))
                .unwrap_or_default();
            let mut cs = CoreChangeSet {
                new_utxos: owned.iter().flat_map(derive_new_utxos).collect(),
                spent_utxos: slices.iter().flat_map(derive_spent_utxos).collect(),
                records: folded,
                account_records: owned,
                addresses_derived: addresses_derived.clone(),
                addresses_marked_used,
                account_highest_used,
                utxo_credit_verdicts,
                outpoint_locks: newly_locked(locked_outpoints),
                ..CoreChangeSet::default()
            };
            cs.merge(linked);
            cs
        }
        WalletEvent::TransactionInstantLocked {
            wallet_id,
            txid,
            instant_lock,
            ..
        } => instant_lock_changeset(wallet_manager, wallet_id, txid, instant_lock).await,
        WalletEvent::BlockProcessed {
            wallet_id,
            height,
            inserted,
            updated,
            matured,
            addresses_derived,
            locked_outpoints,
            ..
        } => {
            let mut cs = CoreChangeSet {
                outpoint_locks: newly_locked(locked_outpoints),
                ..CoreChangeSet::default()
            };
            for r in inserted {
                cs.new_utxos.extend(derive_new_utxos(r));
            }
            // An updated record's spends too. The block can be the first event about an asset lock
            // the load replayed, and a rescan can credit a coin that a known transaction had
            // already spent: only that transaction's updated record tells the store of the spend.
            for r in inserted.iter().chain(updated) {
                cs.spent_utxos.extend(derive_spent_utxos(r));
            }
            cs.account_records.extend(
                inserted
                    .iter()
                    .chain(updated.iter())
                    .chain(matured.iter())
                    .filter(|r| !is_contact_watch_only(r))
                    .cloned(),
            );
            coalesce_account_records(&mut cs.account_records);
            let held;
            (cs.records, cs.utxo_credit_verdicts, held) = with_held_sibling_slices_and_verdicts(
                wallet_manager,
                wallet_id,
                &cs.account_records,
            )
            .await;
            fold_same_txid_records(&mut cs.records);
            let mut sent: HashSet<OutPoint> = cs.new_utxos.iter().map(|u| u.outpoint).collect();
            for utxo in updated.iter().flat_map(derive_new_utxos) {
                if held.contains(&utxo.outpoint) && sent.insert(utxo.outpoint) {
                    cs.new_utxos.push(utxo);
                }
            }
            let mined = inserted.iter().chain(updated).map(|r| r.txid);
            if let Some(info) = wallet_manager.read().await.get_wallet_info(wallet_id) {
                cs.merge(linked_lock_coins(info, mined));
            }
            cs.last_processed_height = Some(*height);
            cs.addresses_derived = addresses_derived.clone();
            let records: Vec<&TransactionRecord> = inserted
                .iter()
                .chain(updated.iter())
                .chain(matured.iter())
                .collect();
            let (addresses_marked_used, account_highest_used) =
                collect_usage_deltas(wallet_manager, wallet_id, records).await;
            cs.addresses_marked_used = addresses_marked_used;
            cs.account_highest_used = account_highest_used;
            cs
        }
        WalletEvent::TransactionsSwept {
            wallet_id,
            txids,
            superseded_by,
            winner_block,
            released_outpoints,
            ..
        } => {
            let winner_mined_height = winner_block.as_ref().map(|block| block.height());
            tracing::debug!(
                swept = txids.len(),
                released = released_outpoints.len(),
                superseded_by = %superseded_by,
                winner_mined_height = ?winner_mined_height,
                "Mirroring swept transactions to the persister"
            );
            // A store reads the inputs of a swept transaction from its record. It may have none of an
            // asset lock the load replayed, and the winner's record does not name a coin the lock had
            // already taken. Stores apply the records of a round before its sweeps.
            let account_records: Vec<TransactionRecord> = wallet_manager
                .read()
                .await
                .get_wallet_info(wallet_id)
                .into_iter()
                .flat_map(|info| {
                    txids
                        .iter()
                        .filter_map(|t| info.replayed_lock_spends.get(t))
                })
                .flatten()
                .cloned()
                .collect();
            let mut records = account_records.clone();
            fold_same_txid_records(&mut records);
            CoreChangeSet {
                records,
                account_records,
                sweeps: vec![SweepBatch {
                    txids: txids.clone(),
                    superseded_by: *superseded_by,
                    winner_mined_height,
                    released_outpoints: released_outpoints.clone(),
                }],
                ..CoreChangeSet::default()
            }
        }
        // Stored before this, in a write of its own (`commit_truncation`).
        WalletEvent::ChainTruncated { .. } => CoreChangeSet::default(),
        WalletEvent::SyncHeightAdvanced { wallet_id, height } => {
            // A watermark queued before a rewind must not land after it.
            // `reconcile_dashpay_rescan` lowers the in-memory cursor and
            // stores the lowered value with its coverage record on its own
            // round; an advance the engine emitted just before that rewind
            // (still in this channel) would otherwise be persisted after
            // it and put the durable cursor back above the range the rescan
            // has yet to re-match — with coverage on disk vouching for it.
            // The in-memory cursor is the wallet's truth at drain time: an
            // event above it is stale, so its watermark is dropped and the
            // rescan's own advances carry the cursor from the floor up.
            let current = {
                let wm = wallet_manager.read().await;
                wm.get_wallet_info(wallet_id)
                    .map(|info| info.core_wallet.synced_height())
            };
            match current {
                Some(current) if *height > current => {
                    tracing::debug!(
                        wallet_id = %hex::encode(wallet_id),
                        event_height = *height,
                        current,
                        "wallet-event adapter: dropping a sync-height advance queued before a rewind"
                    );
                    CoreChangeSet::default()
                }
                _ => CoreChangeSet {
                    synced_height: Some(*height),
                    ..CoreChangeSet::default()
                },
            }
        }
        WalletEvent::ChainLockProcessed { chain_lock, .. } => {
            // ChainLock processing has already promoted matching records. Persist the boundary
            // even when there are none: a transaction-only notification misses advances on an
            // idle wallet.
            CoreChangeSet {
                last_applied_chain_lock: Some(chain_lock.clone()),
                ..CoreChangeSet::default()
            }
        }
    }
}

/// What one drained `WalletEvent` proved about the Core transaction behind a
/// `Sent` DashPay payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SentPaymentEvidence {
    /// The transaction lost a double-spend: a final rival claimed one of its inputs, so it can
    /// never confirm and the wallet has already dropped its record.
    Swept,
    /// The transaction reached a context that is final for DashPay display —
    /// mined, or InstantSend-locked.
    Final,
}

fn next_sent_payment_status(
    current: PaymentStatus,
    evidence: SentPaymentEvidence,
) -> Option<PaymentStatus> {
    use SentPaymentEvidence::{Final, Swept};
    match (current, evidence) {
        (PaymentStatus::Pending, Swept) => Some(PaymentStatus::Failed),
        (PaymentStatus::Confirmed, Swept) => Some(PaymentStatus::Failed),
        (PaymentStatus::Failed, Swept) => None,
        (PaymentStatus::Pending, Final) => Some(PaymentStatus::Confirmed),
        (PaymentStatus::Failed, Final) => Some(PaymentStatus::Confirmed),
        (PaymentStatus::Confirmed, Final) => None,
    }
}

fn sent_payment_evidence(event: &WalletEvent) -> Vec<(String, SentPaymentEvidence)> {
    /// A record is evidence only once its context is final for DashPay —
    /// the same definition the reconcile sweep uses, so the live path and
    /// the recovery path can never disagree about what "final" means.
    fn finality<'a>(
        records: impl Iterator<Item = &'a TransactionRecord>,
    ) -> Vec<(String, SentPaymentEvidence)> {
        records
            .filter(|record| sent_payment_status_for_record(record) == PaymentStatus::Confirmed)
            .map(|record| (record.txid.to_string(), SentPaymentEvidence::Final))
            .collect()
    }

    match event {
        WalletEvent::TransactionsSwept { txids, .. } => txids
            .iter()
            .map(|txid| (txid.to_string(), SentPaymentEvidence::Swept))
            .collect(),
        WalletEvent::TransactionInstantLocked { txid, .. } => {
            vec![(txid.to_string(), SentPaymentEvidence::Final)]
        }
        WalletEvent::TransactionDetected { record, .. } => {
            finality(std::iter::once(record.as_ref()))
        }
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => finality(inserted.iter().chain(updated.iter())),
        // What a fork unmined is for the store to say (`unconfirm_sent_payments`).
        WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. }
        | WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

pub(crate) async fn sent_payment_verdicts(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    event: &WalletEvent,
) -> PaymentOverlay {
    let mut overlay = PaymentOverlay::default();
    let evidence = sent_payment_evidence(event);
    if evidence.is_empty() {
        return overlay;
    }
    let wallet_id = event.wallet_id();

    {
        let wm = wallet_manager.read().await;
        let Some(info) = wm.get_wallet_info(&wallet_id) else {
            return overlay;
        };
        let any_verdict = info
            .identity_manager
            .identity_ids()
            .into_iter()
            .any(|owner| {
                info.identity_manager
                    .managed_identity(&owner)
                    .is_some_and(|managed| {
                        evidence.iter().any(|(txid, evidence)| {
                            managed
                                .dashpay()
                                .payments
                                .get(txid)
                                .is_some_and(|entry| verdict_for(entry, *evidence).is_some())
                        })
                    })
            });
        if !any_verdict {
            return overlay;
        }
    }

    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
        return overlay;
    };
    for owner in info.identity_manager.identity_ids() {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        let payments = managed.dashpay_payments_mut();
        for (txid, evidence) in &evidence {
            let Some(entry) = payments.get_mut(txid) else {
                continue;
            };
            let Some(next) = verdict_for(entry, *evidence) else {
                continue;
            };
            tracing::info!(
                %owner,
                %txid,
                from = ?entry.status,
                to = ?next,
                "Sent DashPay payment verdict"
            );
            entry.status = next;
            overlay
                .entry(owner)
                .or_default()
                .insert(txid.clone(), entry.clone());
        }
    }
    overlay
}

/// The status `entry` moves to under `evidence`, or `None` if it does not move. Received entries
/// never move: their status is settled at the moment they are recorded from an on-chain sighting,
/// and a sweep of an unrelated spend must not touch one.
fn verdict_for(
    entry: &crate::wallet::identity::PaymentEntry,
    evidence: SentPaymentEvidence,
) -> Option<PaymentStatus> {
    if entry.direction != PaymentDirection::Sent {
        return None;
    }
    next_sent_payment_status(entry.status, evidence)
}

async fn collect_usage_deltas(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    records: Vec<&TransactionRecord>,
) -> (
    Vec<DerivedAddressInfo>,
    BTreeMap<AccountType, HighestUsedIndexes>,
) {
    if records.is_empty() {
        return (Vec::new(), BTreeMap::new());
    }
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        return (Vec::new(), BTreeMap::new());
    };
    collect_usage_deltas_from_accounts(&info.core_wallet.accounts, &records)
}

fn utxo_credit_verdicts_from_wallet(
    core_wallet: &key_wallet::wallet::ManagedWalletInfo,
    records: &[&TransactionRecord],
) -> BTreeMap<OutPoint, UtxoCreditVerdict> {
    let mut verdicts = BTreeMap::new();
    let observed = core_wallet.observed_spent_outpoints();
    let mut doomed: Option<(&TransactionRecord, bool)> = None;
    for_each_owned_output(core_wallet, records, |record, outpoint, held| {
        if held {
            return;
        }
        let verdict = if let Some(height) = observed.get(&outpoint) {
            UtxoCreditVerdict::ObservedSpent { height: *height }
        } else if match doomed {
            Some((asked, answer)) if std::ptr::eq(asked, record) => answer,
            _ => {
                let answer = matches!(record.context, TransactionContext::Mempool)
                    && record
                        .transaction
                        .input
                        .iter()
                        .any(|input| observed.contains_key(&input.previous_output));
                doomed = Some((record, answer));
                answer
            }
        } {
            UtxoCreditVerdict::Doomed
        } else {
            UtxoCreditVerdict::Uncredited
        };
        verdicts.insert(outpoint, verdict);
    });
    verdicts
}

/// The `Received` / `Change` outputs of `records` the wallet holds: the outputs
/// [`utxo_credit_verdicts_from_wallet`] gives no verdict. Both read [`for_each_owned_output`], so
/// an output is either held or has a verdict, never both.
fn held_outputs_from_wallet(
    core_wallet: &ManagedWalletInfo,
    records: &[&TransactionRecord],
) -> HashSet<OutPoint> {
    let mut held_outputs = HashSet::new();
    for_each_owned_output(core_wallet, records, |_, outpoint, held| {
        if held {
            held_outputs.insert(outpoint);
        }
    });
    held_outputs
}

fn for_each_owned_output<'a>(
    core_wallet: &ManagedWalletInfo,
    records: &[&'a TransactionRecord],
    mut visit: impl FnMut(&'a TransactionRecord, OutPoint, bool),
) {
    let accounts = core_wallet.accounts.all_accounts();
    for record in records {
        if is_contact_watch_only(record) {
            continue;
        }
        let Some(funds) = accounts
            .iter()
            .find(|a| a.managed_account_type().to_account_type() == record.account_type)
            .and_then(|a| a.as_funds())
        else {
            continue;
        };
        for detail in &record.output_details {
            if !matches!(detail.role, OutputRole::Received | OutputRole::Change) {
                continue;
            }
            let outpoint = OutPoint {
                txid: record.txid,
                vout: detail.index,
            };
            visit(record, outpoint, funds.utxos.contains_key(&outpoint));
        }
    }
}

fn collect_usage_deltas_from_accounts(
    accounts: &key_wallet::managed_account::managed_account_collection::ManagedAccountCollection,
    records: &[&TransactionRecord],
) -> (
    Vec<DerivedAddressInfo>,
    BTreeMap<AccountType, HighestUsedIndexes>,
) {
    let account_refs = accounts.all_accounts();
    let pools_by_account: Vec<(AccountType, Vec<&AddressPool>)> = account_refs
        .iter()
        .map(|a| {
            (
                a.managed_account_type().to_account_type(),
                a.managed_account_type().address_pools(),
            )
        })
        .collect();

    let mut marked_used: Vec<DerivedAddressInfo> = Vec::new();
    let mut seen: HashSet<(AccountType, AddressPoolType, u32)> = HashSet::new();
    let mut touched: HashSet<AccountType> = HashSet::new();
    let mut checked: Vec<(dashcore::Txid, AccountTypeToCheck)> = Vec::new();

    for record in records {
        let mut candidates: Vec<dashcore::Address> = record
            .input_details
            .iter()
            .map(|detail| detail.address.clone())
            .collect();
        candidates.extend(record.output_details.iter().filter_map(|detail| {
            matches!(detail.role, OutputRole::Received | OutputRole::Change)
                .then(|| detail.address.clone())
                .flatten()
        }));

        if let Ok(type_to_check) = AccountTypeToCheck::try_from(record.account_type) {
            if !checked.contains(&(record.txid, type_to_check)) {
                checked.push((record.txid, type_to_check));
                let result = accounts.check_transaction(&record.transaction, &[type_to_check]);
                for account_match in result.affected_accounts {
                    candidates.extend(
                        account_match
                            .account_type_match
                            .all_involved_addresses()
                            .into_iter()
                            .map(|involved| involved.address),
                    );
                }
            }
        }

        for address in candidates {
            for (owner_type, pools) in &pools_by_account {
                for pool in pools {
                    let Some(pool_info) = pool.address_info(&address) else {
                        continue;
                    };
                    touched.insert(*owner_type);
                    if seen.insert((*owner_type, pool.pool_type(), pool_info.index)) {
                        let mut info = pool_info.clone();
                        info.state = AddressState::Used;
                        marked_used.push(DerivedAddressInfo {
                            account_type: *owner_type,
                            pool_type: pool.pool_type(),
                            info,
                        });
                    }
                }
            }
        }
    }

    // Snapshot highest-used watermarks once per touched account.
    // Standard accounts map External / Internal onto the two persisted
    // slots; single-pool accounts (provider keys, identity funding)
    // surface theirs as `external`. Folding with max keeps the
    // invariant if an account ever grows several non-internal pools.
    let mut highest_used: BTreeMap<AccountType, HighestUsedIndexes> = BTreeMap::new();
    for (owner_type, pools) in &pools_by_account {
        if !touched.contains(owner_type) {
            continue;
        }
        let mut snapshot = HighestUsedIndexes::default();
        for pool in pools {
            let slot = if pool.is_internal() {
                &mut snapshot.internal
            } else {
                &mut snapshot.external
            };
            *slot = match (*slot, pool.highest_used()) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        highest_used
            .entry(*owner_type)
            .or_default()
            .merge_max(snapshot);
    }

    (marked_used, highest_used)
}

/// What the store gets when the wallet first records `txid`, read from the wallet as it is now. For
/// a transaction the load applied itself, which no [`WalletEvent`] follows. `None` when the wallet
/// does not hold it, or not any more.
pub(crate) fn recorded_send_changeset(
    info: &PlatformWalletInfo,
    txid: &Txid,
) -> Option<CoreChangeSet> {
    let (slices, utxo_credit_verdicts) = slices_and_verdicts_for_txid(info, txid);
    if slices.is_empty() {
        return None;
    }
    let all: Vec<&TransactionRecord> = slices.iter().collect();
    let (addresses_marked_used, account_highest_used) =
        collect_usage_deltas_from_accounts(&info.core_wallet.accounts, &all);
    let account_records: Vec<TransactionRecord> = slices
        .iter()
        .filter(|record| !is_contact_watch_only(record))
        .cloned()
        .collect();
    let mut records = account_records.clone();
    fold_same_txid_records(&mut records);
    Some(CoreChangeSet {
        records_lacking_inputs: records
            .iter()
            .filter(|record| lacks_an_owned_input(&info.core_wallet, record))
            .map(|record| record.txid)
            .collect(),
        new_utxos: account_records.iter().flat_map(derive_new_utxos).collect(),
        spent_utxos: slices.iter().flat_map(derive_spent_utxos).collect(),
        records,
        account_records,
        addresses_marked_used,
        account_highest_used,
        utxo_credit_verdicts,
        account_balances: own_account_balances(
            &info.core_wallet.accounts,
            info.core_wallet.metadata.last_processed_height,
        ),
        ..CoreChangeSet::default()
    })
}

/// See [`CoreChangeSet::records_lacking_inputs`].
async fn records_lacking_inputs(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    records: &[TransactionRecord],
) -> BTreeSet<Txid> {
    if records.is_empty() {
        return BTreeSet::new();
    }
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        return BTreeSet::new();
    };
    records
        .iter()
        .filter(|record| lacks_an_owned_input(&info.core_wallet, record))
        .map(|record| record.txid)
        .collect()
}

async fn wallet_slices_and_verdicts_for_txid(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    txid: &dashcore::Txid,
) -> Option<(
    Vec<TransactionRecord>,
    BTreeMap<OutPoint, UtxoCreditVerdict>,
)> {
    let guard = wallet_manager.read().await;
    let info = guard.get_wallet_info(wallet_id)?;
    Some(slices_and_verdicts_for_txid(info, txid))
}

async fn with_held_sibling_slices_and_verdicts(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    slices: &[TransactionRecord],
) -> (
    Vec<TransactionRecord>,
    BTreeMap<OutPoint, UtxoCreditVerdict>,
    HashSet<OutPoint>,
) {
    let mut complete = slices.to_vec();
    if slices.is_empty() {
        return (complete, BTreeMap::new(), HashSet::new());
    }
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        return (complete, BTreeMap::new(), HashSet::new());
    };
    let carried: HashSet<(Txid, AccountType)> = slices
        .iter()
        .map(|record| (record.txid, record.account_type))
        .collect();
    let txids: BTreeSet<Txid> = slices.iter().map(|record| record.txid).collect();
    for account in info.core_wallet.accounts.all_accounts() {
        for txid in &txids {
            if let Some(record) = account.transactions().get(txid) {
                if !is_contact_watch_only(record)
                    && !carried.contains(&(record.txid, record.account_type))
                {
                    complete.push(record.clone());
                }
            }
        }
    }
    let records: Vec<&TransactionRecord> = complete.iter().collect();
    let verdicts = utxo_credit_verdicts_from_wallet(&info.core_wallet, &records);
    let held = held_outputs_from_wallet(&info.core_wallet, &records);
    (complete, verdicts, held)
}

fn slices_and_verdicts_for_txid(
    info: &PlatformWalletInfo,
    txid: &Txid,
) -> (
    Vec<TransactionRecord>,
    BTreeMap<OutPoint, UtxoCreditVerdict>,
) {
    let mut slices = Vec::new();
    for account in info.core_wallet.accounts.all_accounts() {
        if let Some(record) = account.transactions().get(txid) {
            slices.push(record.clone());
        }
    }
    let owned: Vec<&TransactionRecord> = slices
        .iter()
        .filter(|r| !is_contact_watch_only(r))
        .collect();
    let verdicts = utxo_credit_verdicts_from_wallet(&info.core_wallet, &owned);
    (slices, verdicts)
}

fn is_contact_watch_only(record: &TransactionRecord) -> bool {
    record.account_type.is_contact_owned()
}

fn derive_new_utxos(record: &TransactionRecord) -> Vec<Utxo> {
    if is_contact_watch_only(record) {
        return Vec::new();
    }
    let height = record.context.block_info().map(|b| b.height()).unwrap_or(0);
    let is_confirmed = matches!(
        record.context,
        TransactionContext::InBlock(_) | TransactionContext::InChainLockedBlock(_)
    );
    let is_instant = matches!(record.context, TransactionContext::InstantSend(_));
    let is_coinbase = record.transaction.is_coin_base();
    let owns_any_input = !record.input_details.is_empty();

    record
        .output_details
        .iter()
        .filter_map(|detail| {
            if !matches!(detail.role, OutputRole::Received | OutputRole::Change) {
                return None;
            }
            let txout = record
                .transaction
                .output
                .get(detail.index as usize)?
                .clone();
            let address = detail.address.clone()?;
            let is_trusted = matches!(detail.role, OutputRole::Change) && owns_any_input;
            Some(Utxo {
                outpoint: OutPoint {
                    txid: record.txid,
                    vout: detail.index,
                },
                txout,
                address,
                height,
                is_coinbase,
                is_confirmed,
                is_instantlocked: is_instant,
                is_locked: false,
                is_trusted,
            })
        })
        .collect()
}

fn derive_spent_utxos(record: &TransactionRecord) -> Vec<Utxo> {
    record
        .input_details
        .iter()
        .filter_map(|detail| {
            let outpoint = spent_outpoint(record, detail)?;
            Some(Utxo {
                outpoint,
                txout: TxOut {
                    value: detail.value,
                    script_pubkey: detail.address.script_pubkey(),
                },
                address: detail.address.clone(),
                height: 0,
                is_coinbase: false,
                is_confirmed: false,
                is_instantlocked: false,
                is_locked: false,
                is_trusted: false,
            })
        })
        .collect()
}

fn spent_outpoint(
    record: &TransactionRecord,
    detail: &key_wallet::managed_account::transaction_record::InputDetail,
) -> Option<OutPoint> {
    record
        .transaction
        .input
        .get(detail.index as usize)
        .map(|input| input.previous_output)
}

pub(crate) fn spent_outpoints(record: &TransactionRecord) -> impl Iterator<Item = OutPoint> + '_ {
    record
        .input_details
        .iter()
        .filter_map(|detail| spent_outpoint(record, detail))
}

impl CoreChangeSet {
    fn is_empty_no_records(&self) -> bool {
        self.records.is_empty()
            && self.account_records.is_empty()
            && self.sweeps.is_empty()
            && self.spent_utxos.is_empty()
            && self.new_utxos.is_empty()
            && self.instant_locks_for_non_final_records.is_empty()
            && self.last_processed_height.is_none()
            && self.synced_height.is_none()
            && self.last_applied_chain_lock.is_none()
            && self.addresses_derived.is_empty()
            && self.addresses_marked_used.is_empty()
            && self.account_highest_used.is_empty()
            && self.utxo_credit_verdicts.is_empty()
            && self.outpoint_locks.is_empty()
            && self.pending_broadcasts.is_empty()
            && self.account_balances.is_empty()
    }
}

#[cfg(test)]
mod account_balance_projection_tests;

#[cfg(test)]
mod swept_transaction_projection_tests;

#[cfg(test)]
mod sent_payment_verdict_tests;

#[cfg(test)]
mod chain_truncation_tests;

#[cfg(test)]
mod contact_watch_only_projection_tests;

#[cfg(test)]
mod usage_delta_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod utxo_credit_verdict_tests;

#[cfg(test)]
mod outpoint_lock_projection_tests;

#[cfg(test)]
mod no_change_asset_lock_block_projection_tests;

#[cfg(test)]
mod block_rescan_credit_tests;
