//! Adapter that turns upstream `WalletEvent`s into `PlatformWalletChangeSet`s.
//!
//! Upstream `key_wallet_manager::WalletManager` exposes a dedicated,
//! **unbounded** `mpsc` persistence channel (drained via
//! `take_persistence_receiver()`) that carries every `WalletEvent` to this
//! single durable-persistence consumer losslessly and in order.
//! [`spawn_wallet_event_adapter`] is that consumer: a tokio task that pulls
//! events off the channel, projects each one into a
//! [`CoreChangeSet`](crate::changeset::CoreChangeSet), wraps it in a
//! [`PlatformWalletChangeSet`](crate::changeset::PlatformWalletChangeSet),
//! and forwards to the [`PlatformWalletPersistence`] sink.
//!
//! The manager keeps a separate, *bounded and lossy* `broadcast` bus for its
//! incidental subscribers (dash-spv's `EventHandler` fan-out, tests). This
//! consumer deliberately does NOT use that broadcast: under a heavy SPV
//! catch-up the broadcast ring overflows (`RecvError::Lagged`) and drops the
//! record/watermark events, which let the durable sync height outrun the
//! rows it implies and freeze forever. The unbounded
//! persistence channel can never `Lagged`, so that freeze cannot occur.
//!
//! # Why persistence lives outside the manager
//!
//! Upstream `WalletManager` deliberately has no per-wallet locks and no
//! built-in persistence. An earlier attempt that put per-wallet
//! `Arc<RwLock<_>>` locks and a persistence trait inside the manager made
//! SPV sync about 7x slower from lock contention, so persistence is this
//! external consumer instead. Do not move it back into the manager.
//!
//! # Why a single consumer, not per-wallet
//!
//! The persistence channel carries every event for every wallet. Each
//! event already carries a `wallet_id`, which the adapter forwards
//! verbatim to [`PlatformWalletPersistence::store`] — no need to fan
//! out a consumer per wallet.
//!
//! # Lifetime
//!
//! [`spawn_wallet_event_adapter`] returns a [`JoinHandle`]. The caller
//! (typically `PlatformWalletManager`) keeps the handle for the
//! manager's lifetime; on shutdown, fire the [`CancellationToken`] to
//! make the task exit cleanly.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use dashcore::blockdata::transaction::{txout::TxOut, OutPoint};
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
    CoreChangeSet, HighestUsedIndexes, PaymentOverlay, PlatformWalletChangeSet, SweepBatch,
    UtxoCreditVerdict,
};
use crate::changeset::merge::Merge;
use crate::changeset::persistence_capabilities::PersistenceCapabilities;
use crate::changeset::traits::PlatformWalletPersistence;
use crate::wallet::asset_lock::sync::reconstruction;
use crate::wallet::identity::network::sent_payment_status_for_record;
use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentStatus};
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Maximum number of `WalletEvent`s folded into a single
/// `persister.store(..)` round-trip by [`run_wallet_event_adapter`].
///
/// # Why batch at all
///
/// This adapter's per-event cost is overwhelmingly the persister call: on
/// Android that is a JNI hop into a Room transaction (milliseconds), while
/// projecting a `WalletEvent` into a [`CoreChangeSet`] is microseconds.
/// Storing one event per `store()` would therefore pin the drain rate at
/// roughly the *store* rate — low hundreds per second — which is far below
/// what a historical SPV catch-up emits. Draining the lossless persistence
/// channel one store at a time would let its backlog grow without bound
/// during a catch-up.
///
/// Folding every event *already buffered* in the channel into one changeset
/// per wallet collapses a burst of N events into a single store, so the
/// drain keeps pace with the producer at projection speed. This is
/// exactly the fold [`Merge`] was specified for — an ORDERED left fold in
/// channel-arrival order. `CoreChangeSet` merging is associative but NOT
/// commutative, so regrouping the fold is safe but reordering or
/// parallelizing it is not: sweep-aware merging deliberately depends on
/// operand order in two ways. A record arriving after a sweep of the same
/// txid retracts that sweep (reinstatement), while a sweep arriving after
/// the record survives the merge and deletes the row at apply time —
/// swapping the operands swaps which of those happens. And sweep batches
/// append in emission order because each release set is only true of the
/// wallet as that sweep saw it, so a later batch keeping a coin spent must
/// replay after the earlier batch that freed it. (The IS-lock map's
/// last-write-wins and the chain-lock equal-height tie-break also take the
/// later operand.) A reordered fold can therefore persist a different
/// spend decision, not just a differently-arranged changeset. The doc
/// comment on [`Merge`] states the same contract and already anticipates
/// this fold: "a flush can fold multiple events together
/// (TransactionDetected + BlockProcessed for the same wallet over a sync
/// round)".
///
/// The cap bounds the worst-case size of a single merged changeset (and
/// hence one Room transaction), and keeps a saturated producer from
/// starving the cancellation branch of the select below.
const ADAPTER_STORE_BATCH_LIMIT: usize = 512;

/// Session fault state for the durable-watermark guard.
///
/// Because the persistence channel is a lossless unbounded `mpsc`, two things
/// fault a wallet, and both name the wallets they hit, so a sibling whose rows
/// are still landing atomically keeps advancing — freezing it too would force a
/// redundant rescan of a wallet that never lost a row.
///
/// - A **`store()` rejection**, which carries a `wallet_id`: that wallet's rows
///   are known not to be on disk.
/// - A **panic in the blocking commit thread**, which faults every wallet with
///   something to persist that is absent from `settled` — the one that panicked
///   plus every wallet the loop never reached. Their outcome is unknown rather
///   than known-bad, and unknown must fail closed the same way.
///
/// The old global (`broadcast::Lagged`) latch is gone: the unbounded channel
/// can never `Lagged`, so there is no more "dropped events of unknown wallet"
/// signal to freeze everything for. This per-wallet freeze remains as a
/// fail-closed backstop — in a healthy run it never fires.
#[derive(Default)]
struct AdapterFaultState {
    /// Set by a `store()` rejection, or by the panic-recovery branch for a
    /// wallet whose commit outcome is unknown: freezes only the named wallets.
    per_wallet: HashMap<WalletId, bool>,
}

impl AdapterFaultState {
    /// Whether `wallet_id`'s durable watermark must be held frozen.
    fn is_faulted(&self, wallet_id: &WalletId) -> bool {
        self.per_wallet.get(wallet_id).copied().unwrap_or(false)
    }

    /// Fault a single wallet — after its `store()` was rejected, or after a
    /// commit panic left its outcome unknown — and raise the host-visible
    /// hard-fault signal.
    fn fault_wallet(&mut self, wallet_id: WalletId, hard_signal: &AtomicBool) {
        self.per_wallet.insert(wallet_id, true);
        hard_signal.store(true, Ordering::Relaxed);
    }
}

/// Per-drain accounting behind the one-line batch diagnostic.
///
/// This line is read off a tester's logcat to answer one question — *did the
/// durable sync watermark actually advance?* — so it must only ever report
/// what the persister truly accepted. A height can meet three different fates
/// in a single drain, and they are tracked separately because conflating them
/// sends a diagnosis down the wrong path:
///
/// * `persisted` — a changeset carrying this height was handed to
///   [`PlatformWalletPersistence::store`] and it returned `Ok`. **This is the
///   only field that means the durable watermark advanced.**
/// * `frozen` — the batch proposed this height, but the fail-closed guard
///   ([`freeze_synced_height_if_faulted`]) stripped it because that wallet had
///   already faulted this session, so it was never offered to the store.
///   Without this field a held-back watermark is indistinguishable from a
///   batch that simply carried no watermark at all.
/// * `rejected` — this height *was* offered to the store and the store
///   returned an error, so the rows and the watermark are not on disk.
///
/// Each is the monotonic max over the wallets in the drain, so a batch
/// spanning a healthy wallet and a faulted one reports both.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct BatchDiagnostics {
    /// Events folded into this drain.
    folded: usize,
    /// Distinct wallets the drain produced a changeset for.
    wallets: usize,
    /// Highest watermark the store accepted and committed.
    persisted: Option<u32>,
    /// The watermark each wallet's store accepted in this drain — what that
    /// wallet's host now holds, recorded into [`DurableCursors`].
    persisted_by_wallet: BTreeMap<WalletId, u32>,
    /// Highest watermark withheld by the fail-closed guard.
    frozen: Option<u32>,
    /// Highest watermark the store rejected.
    rejected: Option<u32>,
    /// Wallets in this drain that are faulted — whether they entered faulted
    /// or were faulted by it. Each wallet counts at most once per drain.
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

    /// Raise `slot` to `height` if it is higher (or set it if unset).
    fn raise(slot: &mut Option<u32>, height: u32) {
        *slot = Some(slot.map_or(height, |cur| cur.max(height)));
    }

    /// The store returned `Ok` for a changeset carrying `height`.
    fn record_persisted(&mut self, height: u32) {
        Self::raise(&mut self.persisted, height);
    }

    /// The fail-closed guard stripped `height` before it reached the store.
    fn record_frozen(&mut self, height: u32) {
        Self::raise(&mut self.frozen, height);
    }

    /// The store returned an error for a changeset carrying `height`.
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

/// Spawn the wallet-event persistence task.
///
/// The `receiver` is the manager's lossless persistence receiver, taken once
/// via `take_persistence_receiver()` before the manager is published to
/// producers, and handed to this function. Exits when `cancel` fires or the
/// persistence channel's sender (the manager) is dropped, in both cases after
/// committing what the exiting drain had consumed — never mid-batch.
///
/// A drain commits the whole backlog only while the persister outlives it,
/// which is what [`PlatformWalletManager::shutdown`](crate::PlatformWalletManager::shutdown)
/// guarantees and a dirty drop does not: the task claims the persister when it
/// wakes, so a claim that finds it already released exits with the backlog
/// uncommitted (re-derived by the next SPV pass — the watermark rides the same
/// `store()` as the rows it implies).
///
/// `sync_fault` is the host-visible hard-fault latch: the task sets it
/// (and never clears it) the first time it freezes a durable watermark, so
/// an integrator can surface "verification failed / rescan pending" rather
/// than silently re-freezing on the next launch.
///
/// Generic over `P` so the spawned task gets static-dispatch on
/// every `persister.store(...)` call. Pass a `Weak` to the manager's own
/// `Arc<P>` (not to the `Arc<dyn PlatformWalletPersistence>` coercion) to
/// actually realize the static-dispatch win.
///
/// The reference is **weak**: the task holds nothing while parked for the next
/// event, so the persister is released when its owner drops rather than when
/// this task next polls. It upgrades once per drain — before consuming
/// anything — and keeps that claim until the drain's backlog is committed.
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
/// Two writers exist: the wallet-event adapter (advances, one per committed
/// batch) and the DashPay rescan reconcile (a deliberate rewind stored with
/// the backfill record that vouches for it). Without one lock across
/// "decide the height" and "store it", an advance the adapter had already
/// projected could be stored after the rewind and put the durable cursor back
/// above the range still to be re-matched, and a rewind could advance the
/// durable cursor past rows the adapter had not yet persisted
/// (dashpay/platform#4302 review). Both take this lock before they read the
/// wallet's in-memory cursor and hold it until their `store()` returns; the
/// adapter strips, at commit time, an advance a rewind has overtaken (see
/// [`RewindBarrier`]) or one above the in-memory cursor, and the reconcile
/// never writes a cursor at or above the recorded durable one.
///
/// Lock order is this mutex, then the wallet manager — never the reverse.
/// Seeded with the cursor each wallet was loaded or created with.
///
/// An entry outlives its wallet: a removed wallet's entry stays what its host
/// row holds, and a same-id successor seeds from it in preference to the
/// snapshot it read before taking the lock, which a predecessor's commit may
/// have overtaken. The same structure carries the removed wallet's
/// [`RetiredBarrier`] for the successor to inherit — and for the adapter to
/// count down while no wallet is registered under the id, since advances the
/// removed wallet emitted keep arriving and are dropped meanwhile.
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
    /// Lock the cursor map for a short, non-blocking critical section.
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
    /// yet. Counted down as they arrive while no wallet holds the id (they
    /// are dropped), so a successor inherits exactly the ones still queued.
    pub in_flight: u64,
    /// The removed wallet's rewind epoch.
    pub epoch: u64,
    /// The removed wallet's final `account_generation`. The successor's
    /// starts above it, so a filter batch whose scripts were reconciled
    /// against the predecessor's account set never matches the successor's
    /// generation and is not certified for it.
    pub account_generation: u64,
}

/// What one wallet's host holds, as [`DurableCursors`] records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableCursor {
    /// The `synced_height` the host last accepted.
    pub height: u32,
    /// The [`RewindBarrier`] epoch of the scan advance that put `height`
    /// there, when it was one; `None` for a cursor seeded at load or
    /// creation, or written by a backfill round as a rewind.
    ///
    /// A cursor owed to the host after an in-memory lowering is paid in full
    /// once the host accepts an advance from the lowering's epoch or later:
    /// that advance was reached by the scan that restarted from the lowered
    /// cursor, so the host already tracks it, and writing the owed height
    /// afterwards would only drag the host back below the scan
    /// (dashpay/platform#4302 device check).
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

/// Orders one wallet's `SyncHeightAdvanced` events against in-memory rewinds
/// of its scan cursor, so an advance the engine emitted *before* a rewind is
/// never persisted after it.
///
/// A rewind emits nothing (the engine only reports forward moves), so the
/// persistence channel carries no marker of where one happened, and a
/// height comparison cannot place it either: once the rescan has climbed
/// back past a still-queued pre-rewind advance, that advance looks current,
/// and storing it would put the durable cursor above transaction rows the
/// rescan emitted behind it in the channel (dashpay/platform#4302 review).
///
/// The barrier counts instead. The engine emits a `SyncHeightAdvanced` only
/// right after calling this wallet's `update_synced_height` hook, under the
/// same manager write lock, so the hook counts emissions exactly
/// ([`note_emitted`](Self::note_emitted)), and the adapter counts them back
/// down as it projects them ([`take_next`](Self::take_next)). A rewind —
/// made under that same write lock — snapshots how many are still in flight
/// ([`arm`](Self::arm)): exactly those were emitted before it, and the
/// adapter drops them as they arrive. Every later advance is tagged with the
/// rewind epoch it was projected in, and a commit strips one whose epoch a
/// rewind has since superseded, which covers an advance the adapter had
/// already projected when the rewind ran.
///
/// Miscounting fails safe: an extra count only drops a later, genuine
/// advance, leaving the durable cursor behind the scan until the next one.
#[derive(Debug, Default)]
pub struct RewindBarrier {
    /// `SyncHeightAdvanced` events emitted for this wallet that the adapter
    /// has not projected yet.
    in_flight: u64,
    /// How many of the next projected advances were emitted before the
    /// latest rewind.
    stale: u64,
    /// Bumped by every rewind.
    epoch: u64,
    /// Inherited from a removed same-id predecessor: one past its final
    /// `account_generation`, folded into this wallet's.
    generation_base: u64,
    /// Receival accounts platform registered by inserting them directly
    /// (not through key-wallet's `add_managed_account*`, which bump the
    /// engine's own counter). Folded into the wallet's `account_generation`
    /// so the filter pipeline refuses to certify a batch scanned before the
    /// account's scripts were watched.
    account_registrations: u64,
}

impl RewindBarrier {
    /// The engine is about to emit a `SyncHeightAdvanced` for this wallet.
    pub(crate) fn note_emitted(&mut self) {
        self.in_flight = self.in_flight.saturating_add(1);
    }

    /// The scan cursor was just lowered in memory: every advance still in
    /// flight predates it.
    pub(crate) fn arm(&mut self) {
        self.stale = self.in_flight;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Classify the next advance the adapter projects: `None` when it was
    /// emitted before the latest rewind, else the epoch it belongs to.
    pub(crate) fn take_next(&mut self) -> Option<u64> {
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.stale > 0 {
            self.stale -= 1;
            None
        } else {
            Some(self.epoch)
        }
    }

    /// The current rewind epoch.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// What a removed wallet leaves for a successor registered under the same
    /// id: its advances still in flight, its epoch, and its final account
    /// generation (`account_generation`, the wallet's full value).
    pub(crate) fn retire(&self, account_generation: u64) -> RetiredBarrier {
        RetiredBarrier {
            in_flight: self.in_flight,
            epoch: self.epoch,
            account_generation,
        }
    }

    /// Take over a removed predecessor's [`retire`](Self::retire) state. The
    /// shared adapter can still hold advances the predecessor emitted, queued
    /// or already projected; all of them predate this wallet's own scan, so
    /// the queued ones are counted as stale and the epoch moves past the
    /// predecessor's, which strips the projected ones at commit. The account
    /// generation moves past the predecessor's too, so no in-flight filter
    /// batch scanned against its account set certifies this wallet.
    pub(crate) fn inherit(&mut self, retired: RetiredBarrier) {
        self.in_flight = self.in_flight.saturating_add(retired.in_flight);
        self.stale = self.stale.saturating_add(retired.in_flight);
        self.epoch = self.epoch.wrapping_add(retired.epoch).wrapping_add(1);
        self.generation_base = self
            .generation_base
            .max(retired.account_generation.saturating_add(1));
    }

    /// See [`inherit`](Self::inherit): added to this wallet's account
    /// generation.
    pub(crate) fn generation_base(&self) -> u64 {
        self.generation_base
    }

    /// A receival account was inserted outside key-wallet's account-add
    /// API: invalidate every in-flight scan snapshot of the account set.
    pub(crate) fn note_account_registered(&mut self) {
        self.account_registrations = self.account_registrations.wrapping_add(1);
    }

    /// See [`note_account_registered`](Self::note_account_registered).
    pub(crate) fn account_registrations(&self) -> u64 {
        self.account_registrations
    }
}

/// [`spawn_wallet_event_adapter`] sharing `durable_cursors` with the other
/// writer of the durable sync cursor (the DashPay rescan reconcile). The
/// manager uses this form; see [`DurableCursors`].
pub fn spawn_wallet_event_adapter_with_durable_cursors<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    durable_cursors: DurableCursors,
    cancel: CancellationToken,
) -> JoinHandle<()>
where
    P: PlatformWalletPersistence + 'static,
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

/// Project one event and fold it into its wallet's entry of `batch`, in
/// channel order.
///
/// A `SyncHeightAdvanced` is first classified against the wallet's
/// [`RewindBarrier`]: one emitted before the latest rewind contributes no
/// height, and the first advance of a newer rewind epoch replaces the
/// batch's height instead of max-merging with it — a pre-rewind height is
/// higher than the rescan's by construction, and the max would keep it.
///
/// An advance for a wallet id with no wallet registered under it — removed,
/// or rolled back — contributes nothing: nothing may persist a cursor for a
/// wallet that is gone, and a same-id successor must not inherit it. It is
/// counted down from the id's [`RetiredBarrier`] so the successor inherits
/// exactly the advances still queued (dashpay/platform#4302 review).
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
    // Last-write-wins per `(owner, txid)`: a transaction swept and then
    // reinstated inside one drain reaches the store as the verdict the drain
    // ended on, never as two rows.
    merge_payment_overlays(&mut entry.payments, payments);
}

/// Strip, from each wallet's batch, a sync-height advance a rewind has
/// overtaken: one projected in a [`RewindBarrier`] epoch a rewind has since
/// superseded, one above the wallet's in-memory cursor, or one for a wallet
/// id nothing is registered under any more. Storing either
/// would claim coverage the rescan has not produced. Called with
/// [`DurableCursors`] held, right before commit, so no rewind can slip in
/// between this check and the store.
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
        // Projected in a rewind epoch that has since been superseded: the
        // advance predates the rewind whatever its height, even once the
        // rescan has climbed back past it.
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

/// Drain `receiver`, project each [`WalletEvent`] into a
/// [`CoreChangeSet`], and forward to the persister. Split out of
/// [`spawn_wallet_event_adapter`] so the loop — not just the
/// [`freeze_synced_height_if_faulted`] helper — is directly testable
/// (drive a real `mpsc::UnboundedSender`, inject a probe persister).
///
/// # Lossless persistence channel
///
/// The upstream `WalletManager` publishes `WalletEvent`s to this consumer
/// over a dedicated, **unbounded** `mpsc` persistence channel (taken once
/// via `take_persistence_receiver()`). Because it is unbounded, a burst
/// larger than any ring cannot overflow it: the consumer never observes a
/// `Lagged`, and every `TransactionDetected` / `BlockProcessed` row event
/// reaches the persister before the `SyncHeightAdvanced` watermark that
/// implies it — in the same order the manager emitted them. There is also no
/// subscribe-before-publish race: an `mpsc::UnboundedReceiver` buffers events
/// sent before the task's first poll rather than dropping them.
///
/// The manager's *bounded* broadcast ring is the wrong transport here: during
/// a historical SPV catch-up the manager processes blocks far faster than
/// this single-threaded adapter can drain them through the (slow, JNI + Room)
/// persister, so the ring overflows and `recv()` returns `Lagged` — the
/// dropped events being exactly the record/UTXO/spent-marker events, while
/// the bare `SyncHeightAdvanced` watermark keeps flowing and advances the
/// persisted `syncedHeight` past blocks whose rows never reach disk. The
/// durable watermark then outruns its rows and the guard below latches it
/// frozen forever. With the lossless channel that path cannot occur.
///
/// # Durable-watermark guard (fail-closed backstop)
///
/// Two things fault a wallet: a rejected `store()` (the rows for that batch
/// are not on disk) and a panic in the blocking commit thread (the rows for
/// every persistable wallet the commit did not settle have an unknown fate,
/// which fails closed the same way). When a wallet faults either way, we never
/// advance ITS persisted sync watermark again this session — [`freeze_synced_height_if_faulted`]
/// strips `synced_height` from every subsequent changeset, holding the
/// durable watermark at the last height whose rows were fully committed.
/// Records/UTXO deltas in the same changeset still persist; only the height
/// advance is suppressed. On the next launch the SPV scan resumes from that
/// (lower) watermark and the persister's idempotent upserts re-apply the
/// missing rows. This is a fail-closed safety property — the durable
/// watermark never outruns the rows it implies — and in a healthy run it
/// never fires, since the channel is lossless, and both triggers mean a
/// genuine backend error rather than overload — a rejection is one the store
/// reported, a panic one it could not.
///
/// When a wallet faults, the task raises `sync_fault` (an `AtomicBool` the
/// host polls via `PlatformWalletManager::sync_fault_detected`) and logs a
/// one-shot `SYNC WATERMARK FROZEN` line via the `log` facade (which
/// android_logger forwards to logcat; `tracing` may not), so integrators can
/// show a hard "verification failed / rescan pending" state.
async fn run_wallet_event_adapter<P>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    persister: Weak<P>,
    mut receiver: mpsc::UnboundedReceiver<WalletEvent>,
    sync_fault: Arc<AtomicBool>,
    durable_cursors: DurableCursors,
    cancel: CancellationToken,
) where
    P: PlatformWalletPersistence + 'static,
{
    tracing::debug!("wallet-event adapter task started");
    // Both live behind handles rather than as locals because the commit runs
    // on a blocking thread (see the `spawn_blocking` below) and has to be able
    // to carry its state across drains. Moving them into the closure by value
    // would lose a wallet's frozen watermark if that thread ever panicked —
    // un-freezing a wallet that failed verification is the one outcome the
    // fail-closed guard exists to prevent.
    let fault = Arc::new(Mutex::new(AdapterFaultState::default()));
    // One-shot latch so the hard "watermark frozen" line hits logcat exactly
    // once per session rather than once per faulted batch.
    let freeze_logged = Arc::new(AtomicBool::new(false));
    // The claim carried between the chunks of one cancellation drain. Empty
    // while a commit is in flight — the claim rides into the blocking task and
    // back out — and released before the task parks for the next event, since
    // an idle adapter must hold nothing (issue #4133).
    let mut drain_persister: Option<Arc<P>> = None;

    loop {
        // Block for the first event of a batch. Everything already sitting in
        // the channel behind it is folded in below without another await, so a
        // burst costs one `store()` per wallet instead of one per event (see
        // [`ADAPTER_STORE_BATCH_LIMIT`]).
        let first = if cancel.is_cancelled() {
            // Shutting down: commit the backlog, never wait for more. The
            // `select!` below would race the fired token against `recv` and
            // drop it. The claim carries across these chunks, so a backlog
            // larger than one batch cannot lose its tail to a chunk boundary.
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
                // Re-enter above to drain the backlog before exiting.
                _ = cancel.cancelled() => continue,
            }
        };

        // `recv()` on an mpsc returns `None` only when every sender (the
        // manager) has been dropped — the lossless channel has no `Lagged`.
        let Some(event) = first else {
            if !cancel.is_cancelled() {
                tracing::error!("WalletEvent persistence channel closed unexpectedly");
            }
            break;
        };

        // Claim the persister before folding anything else off the channel, so
        // everything this drain consumes is guaranteed a commit: an owner
        // releasing its `Arc` mid-drain can no longer strand events this task
        // has already taken. Claiming after the fold left a window as wide as
        // the fold itself in which a whole batch became uncommittable.
        //
        // The one event already in hand is the irreducible remainder: an
        // adapter that holds nothing while parked cannot claim before it wakes,
        // and by then the persister may be gone. Nothing durable breaks — the
        // watermark rides the same `store()` as the rows it implies, so the
        // next SPV pass re-derives both.
        //
        // Taken, never cloned: the claim MOVES into the commit below and comes
        // back out with the diagnostics, so a commit in flight is still the one
        // and only strong reference a dropped manager has to wait on (#4133).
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

        let mut batch: BTreeMap<WalletId, WalletBatch> = BTreeMap::new();
        let mut closed = false;
        // For events that need to consult per-wallet state,
        // `build_core_changeset` takes a brief read lock on the manager.
        project_event_into_batch(&wallet_manager, &durable_cursors, &event, &mut batch).await;

        // Fold in whatever else is already buffered. `try_recv` never waits,
        // so this drains the backlog at projection speed and stops as soon as
        // the channel is empty.
        let mut folded = 1usize;
        while folded < ADAPTER_STORE_BATCH_LIMIT {
            match receiver.try_recv() {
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

        // Commit the folded batch. The channel is lossless, so a watermark is
        // held back only by the fail-closed backstops around this call: a
        // rejected `store()` inside `commit_batch`, or a panic in the commit
        // thread, handled in the `Err` arm below.
        // Commit on a blocking thread, never on the async worker.
        //
        // `store()` is synchronous and, for the SQLite backend, commits a real
        // transaction per call — its own docs warn that a slow write blocks
        // every other wallet accessor for its duration. Called inline here it
        // blocked a tokio worker instead: a field restore showed one drain of
        // 512 folded events park the runtime long enough for the metrics tick
        // covering it to report a 1.4s mean poll, with the whole sync stalled
        // for minutes at a time and the durable watermark left hundreds of
        // thousands of blocks behind the chain tip.
        //
        // The handle is awaited rather than raced against `cancel`: a store
        // that has started must be allowed to finish, and dropping the handle
        // would not stop the thread anyway. Shutdown is observed at the next
        // `recv` instead.
        // Captured before the batch moves into the closure: if the commit
        // thread panics, these are the wallets whose rows have an unknown fate
        // and whose watermark must therefore be frozen.
        //
        // Only wallets `commit_batch` can actually call `store()` for. A wallet
        // contributes to the batch whenever it produced an event, including
        // events that project to nothing — a `TransactionInstantLocked` that is
        // ignored because the transaction is already chain-locked, a
        // `SyncHeightAdvanced` for an unknown wallet. Those hit the
        // `is_empty_no_records()` skip and never reach a store, so a sibling's
        // panic says nothing about them; freezing them would strip a healthy
        // wallet's watermark for the rest of the session over someone else's
        // bad batch.
        //
        // Deliberately conservative in one direction: `commit_batch` re-tests
        // emptiness AFTER `freeze_synced_height_if_faulted` has stripped a
        // faulted wallet's watermark, so a batch that looks non-empty here can
        // still be skipped there. That wallet is already faulted, so freezing
        // it again costs nothing — whereas the reverse error, omitting a wallet
        // whose store did run, would leave a watermark free to advance past
        // rows nobody can account for.
        // Take the durable-cursor lock for the whole commit and re-check each
        // watermark against the live cursor under it: a rewind that ran since
        // this batch was projected must win (see [`DurableCursors`]). The
        // guard rides into the commit thread and is released when it returns.
        let mut cursors = Arc::clone(&durable_cursors.cursors).lock_owned().await;
        drop_watermarks_above_the_live_cursor(&wallet_manager, &mut batch).await;
        let batch_wallet_ids: Vec<WalletId> = batch
            .iter()
            .filter(|(_, wallet_batch)| {
                !wallet_batch.core.is_empty_no_records()
                    || !Merge::is_empty(&wallet_batch.asset_locks)
                    || !wallet_batch.payments.is_empty()
            })
            .map(|(wallet_id, _)| *wallet_id)
            .collect();
        // Filled by `commit_batch` as each wallet's `store()` returns. Lives
        // out here so a panicking commit thread cannot take it down with it:
        // what it holds is the difference between "this wallet's rows are
        // accounted for" and "nobody knows".
        let settled: Arc<Mutex<Vec<WalletId>>> = Arc::new(Mutex::new(Vec::new()));
        let settled_for_commit = Arc::clone(&settled);
        let sync_fault_for_commit = Arc::clone(&sync_fault);
        let fault_for_commit = Arc::clone(&fault);
        let freeze_for_commit = Arc::clone(&freeze_logged);
        let wallet_ids_for_commit = batch_wallet_ids.clone();
        let committed = tokio::task::spawn_blocking(move || {
            // The lock is uncontended by construction — this task is the only
            // writer, and one drain commits at a time — so it never blocks;
            // it exists to carry the state, not to arbitrate.
            let mut fault = fault_for_commit
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut settled = settled_for_commit
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // The flag itself, not a copy: a local `bool` written back after
            // `commit_batch` returns is lost when a later store in the same
            // batch panics, and the panic branch would then emit the one-shot
            // marker a second time for a freeze already announced.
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
            // Hand the claim back out: the next chunk of a cancellation drain
            // inherits it instead of racing a fresh upgrade against the owner's
            // release. A panicking `commit_batch` drops it instead, and the
            // next chunk re-claims.
            (persister_for_commit, diag)
        })
        .await;

        let diag = match committed {
            Ok((claimed, diag)) => {
                drain_persister = Some(claimed);
                diag
            }
            // The commit thread panicked, so `commit_batch` never reached the
            // `store()` rejection arm that would have frozen the affected
            // wallets. Freeze them here instead.
            //
            // Before this call moved off the runtime a panic unwound the whole
            // adapter task, which stopped every later watermark advance by
            // killing the writer. `spawn_blocking` turns that into a recoverable
            // `JoinError`, and simply continuing would let the NEXT batch
            // persist a higher `synced_height` for a wallet whose rows from this
            // batch may never have landed — the exact hole the fail-closed rule
            // exists to prevent. Faulting per wallet rather than stopping the
            // adapter keeps the existing design: a wallet whose commit is in
            // doubt freezes, its siblings keep syncing.
            Err(join_error) => {
                // `commit_batch` walks the batch serially, so a panic partitions
                // it: wallets whose `store()` already returned are settled — their
                // rows were accepted or rejected, and a rejection already faulted
                // them from inside. Freezing those too would strip a healthy
                // wallet's watermark for the rest of the session over a sibling's
                // bad batch.
                //
                // What is left — the wallet that panicked, plus every wallet the
                // loop never reached — has no known outcome, and its events are
                // gone from the lossless channel. Those must freeze, or a later
                // batch advances their watermark past rows that may never have
                // landed.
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
                // Same one-shot marker the rejection arm emits, and via the same
                // `log` facade, because this freeze is indistinguishable from
                // that one as far as the host is concerned: the latch is up and
                // a rescan is pending. Leaving it to `tracing` alone would hide
                // a panic-induced freeze from logcat entirely, and — worse —
                // leave the flag clear, so a later rejected store would
                // emit the supposedly one-shot line as though it were the first
                // fault of the session.
                //
                // `swap` rather than load-then-store: a store panicking inside
                // the same blocking task can race the flag the task wrote back
                // on its way out, and emitting this line twice is a worse
                // outcome than the branch reading its own write.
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

        // One structured line per drain via the `log` facade so a tester
        // logcat is unambiguous about whether the watermark is advancing.
        // Every field reports an observed outcome — see [`BatchDiagnostics`].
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

/// Commit one folded drain to the persister and report what actually happened.
///
/// Split out of [`run_wallet_event_adapter`] so the batch diagnostic — the line
/// we read off a tester's logcat to decide whether the durable watermark is
/// advancing — is directly unit-testable against a real `store()` rejection,
/// without the async channel plumbing. The returned [`BatchDiagnostics`] is
/// what the caller logs.
///
/// Ordering matters and is load-bearing:
///
/// 1. Apply [`freeze_synced_height_if_faulted`] *after* the fold, so a
///    `synced_height` that entered via `Merge` is stripped just like a
///    standalone one (otherwise folding would smuggle a watermark past the
///    guard and let the durable watermark outrun its rows).
/// 2. Record `frozen` from the height the batch *proposed*, captured before the
///    guard strips it.
/// 3. Record `persisted` only from the `Ok` arm of `store()`. A rejected store
///    means the rows never reached disk — the same condition that makes us
///    fault the wallet — so counting it as persisted would make the trace
///    contradict itself.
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
    P: PlatformWalletPersistence + ?Sized,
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

/// [`commit_batch`] as the adapter runs it: holding the [`DurableCursors`]
/// writer lock, and leaving that lock's state true even when a store panics.
///
/// Every cursor a store accepted is recorded before the lock can be
/// released, and a panic faults the wallets whose outcome it left unknown
/// before it propagates. Otherwise the unwind would release the lock with
/// an accepted height unrecorded and the fault latch still clear, and a
/// reconcile entering in that window would measure a new contact against a
/// durable cursor lower than the one the host actually holds
/// (dashpay/platform#4302 review). The panic is re-raised afterwards, so
/// the adapter's `JoinError` arm still logs it and freezes the same set.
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
    P: PlatformWalletPersistence + ?Sized,
{
    let mut diag = BatchDiagnostics::new(folded, batch.len());
    // The epoch each wallet's advance was projected in, for the cursor
    // entry its accepted height lands in.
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
    // What each host now holds, for the next writer to measure against —
    // known only where the store is the commit. A buffering backend commits
    // at a later `flush` that can still drop the round, so its accepted
    // heights are not durable and are not recorded; it gets no backfill
    // record either (see `reconcile_dashpay_rescan`), so nothing measures
    // against them.
    let durable = persister.store_commits_inline();
    for (wallet_id, height) in diag.persisted_by_wallet.iter().filter(|_| durable) {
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

/// Commit one wallet's folded changeset — the per-wallet unit of
/// [`commit_batch`].
///
/// Eight parameters, one over clippy's threshold: every one is a distinct
/// piece of the drain's state that this function must both read and write —
/// the fault map, the sync flag, the one-shot freeze log, the diagnostics
/// and the settled set that the panic arm in `run_wallet_event_adapter`
/// reads back. Bundling them into a struct would only rename the same
/// eight, and the borrow split is what keeps them separately mutable here.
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
    P: PlatformWalletPersistence + ?Sized,
{
    let WalletBatch {
        mut core,
        asset_locks,
        payments,
        advance_epoch: _,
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
            .persistence_capabilities()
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
        // Hold this wallet's durable watermark at the last fully persisted
        // height once it has faulted. Records/UTXOs still persist — only the
        // height advance is suppressed.
        let is_faulted = fault.is_faulted(&wallet_id);
        if is_faulted {
            diag.faulted += 1;
        }
        // Capture what this batch PROPOSED before the guard can strip it, so a
        // withheld watermark is reported as frozen instead of silently reading
        // as "this batch carried no watermark".
        let proposed_height = core.synced_height;
        freeze_synced_height_if_faulted(&mut core, is_faulted);
        if is_faulted {
            if let Some(h) = proposed_height {
                diag.record_frozen(h);
            }
        }
        if core.is_empty_no_records() && Merge::is_empty(&asset_locks) && payments.is_none() {
            // SyncHeightAdvanced for an unknown wallet, empty BlockProcessed, a
            // watermark-only batch stripped by the fault guard above, a verdict
            // withheld from a payments-blind persister, etc. — nothing to
            // persist. Skip the round-trip.
            return;
        }
        // The height this changeset OFFERS to the store. It is counted as
        // persisted only in the `Ok` arm below.
        let offered_height = core.synced_height;

        // Sweeps reach an FFI host only through the persistence extension's
        // size-negotiated sweep callback, and Rust never calls a slot the
        // host's declared `struct_size` did not prove — so a persister
        // predating that slot (an old C host, or a Kotlin subclass that
        // never overrode `onWalletChangesetTransactionsSwept`) processes the
        // rest of the round normally and returns success without ever
        // seeing `core.sweeps` at all. `store()` coming back `Ok` in that
        // case proves nothing about whether the removal actually happened,
        // so it is checked separately from the result below rather than
        // folded into it.
        let sweep_removal_unsupported = !core.sweeps.is_empty()
            && !persister
                .persistence_capabilities()
                .contains(PersistenceCapabilities::CORE_SWEEP_REMOVAL);
        if sweep_removal_unsupported {
            // Strip the watermark from THIS round, not just later ones. The
            // adapter folds whatever is buffered, so a `TransactionsSwept`
            // and a following `SyncHeightAdvanced` land in one changeset —
            // and `synced_height` lives in the unchanged prefix such a
            // persister does read. Letting it through would commit a height
            // that claims blocks are scanned while the removal those blocks
            // implied never landed, and the fault below cannot retract a
            // watermark the backend has already made durable. `offered_height`
            // keeps the original so the rejection is still diagnosed as a
            // withheld advance rather than as a round that carried none.
            //
            // `last_processed_height` is deliberately NOT stripped, matching
            // the existing fault guard (`freeze_synced_height_if_faulted`,
            // dashpay/platform#4069). The two watermarks answer different
            // questions: `synced_height` is the durable claim "everything up
            // to here is scanned AND persisted", which is what must not
            // outrun an unapplied removal, while `last_processed_height` is
            // the adapter's own progress marker and holding it back would
            // re-drive work without making anything safer.
            core.synced_height = None;
            core.synced_height_is_rewind = false;
        }

        let cs = PlatformWalletChangeSet {
            core: Some(core),
            // Tracked-asset-lock rows reconstructed from this drain's
            // records (see `reconstruct_asset_locks_for_event`) ride the
            // same store round-trip so the row and the record that
            // implies it land atomically.
            asset_locks: (!Merge::is_empty(&asset_locks)).then_some(asset_locks),
            // The sent-payment verdicts this drain resolved, on the same round
            // as the sweep removal or confirming record that justifies them.
            // The persister is responsible for making these durable; the
            // adapter never ships a whole identity of its own.
            dashpay_payments_overlay: payments,
            ..PlatformWalletChangeSet::default()
        };
        let store_result = persister.store(wallet_id, cs);
        // Recorded only once the store has RETURNED, and whether it accepted
        // or rejected — both are answers. A wallet whose store panicked never
        // reaches this line, and one the loop never got to is never pushed at
        // all, so what is missing from `settled` is exactly the set whose
        // outcome the caller cannot reason about. See the `JoinError` arm in
        // `run_wallet_event_adapter`.
        settled.push(wallet_id);
        match store_result {
            Ok(()) if sweep_removal_unsupported => {
                // The write nominally succeeded, but a backend that never
                // attested `CORE_SWEEP_REMOVAL` is not known to have applied
                // the one subtractive part of this round — reporting it
                // durable would let the swept loser return at the next
                // `load()`. Fault exactly like a rejection: the watermark is
                // held, so the next scan re-emits the sweep and the
                // idempotent removal is retried.
                //
                // Recovery is not in-session: the persister does not change
                // under a running adapter, so a host that lacks the slot
                // stays frozen until it ships one and relaunches. Freezing
                // is the point — it is what keeps a height that outran an
                // unapplied removal from becoming durable.
                // The guard above stripped the height before the store saw
                // it, so it is reported FROZEN — a `rejected` here would send
                // the operator to a persister that returned `Ok`.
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
            Ok(()) => {
                if let Some(h) = offered_height {
                    diag.record_persisted(h);
                    diag.persisted_by_wallet.insert(wallet_id, h);
                }
            }
            Err(e) => {
                // A rejected changeset means these rows are not on disk. Fault
                // THIS wallet's watermark so it can't outrun them; the next
                // scan re-emits and the idempotent upserts recover the state.
                // Rejected — unless the sweep guard had already stripped the
                // height, in which case the store never saw it and it stays
                // a frozen one whatever the store then said.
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

/// How a round's proposed `synced_height` was withheld, for
/// [`BatchDiagnostics`]. The two are different answers to "where is the
/// watermark?": a REJECTED height was offered to the store and the store
/// said no, so the operator looks at the persister; a FROZEN height was
/// stripped by the adapter before the store ever saw it — the sweep guard
/// does this when the backend never attested `CORE_SWEEP_REMOVAL` — so the
/// operator looks at the host's missing capability, not at a store that
/// in fact returned `Ok`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WithheldHeight {
    /// Stripped by the adapter; never offered to the store.
    Frozen(Option<u32>),
    /// Offered to the store, which returned an error.
    Rejected(Option<u32>),
}

/// The bookkeeping shared by the two ways a round fails to be durably
/// applied — a rejected `store()`, and a nominal success from a backend
/// that cannot have applied the round's sweeps. Records the withheld
/// advance under the field that says which of the two it was, faults the wallet (counting it once per drain: a wallet that
/// entered already faulted was counted at the top of the loop, and a
/// repeat failure must not count it again), and returns whether this is
/// the drain's first freeze — the caller owns the one-shot `log`-facade
/// line, whose wording differs per cause (android_logger forwards `log`
/// to logcat; `tracing` may not).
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
    // One-shot: only the first freeze of the session logs.
    !freeze_logged.swap(true, Ordering::Relaxed)
}

/// Durable-watermark guard.
///
/// When a wallet has faulted this session — its `store()` was rejected, or a
/// commit panic left the batch's outcome unknown — its persisted
/// `synced_height` watermark must not advance past the last height whose rows
/// were fully committed; otherwise the wallet believes it is scanned and never
/// re-matches the blocks whose rows were lost. This
/// strips ONLY `synced_height`; every other field (records, UTXO
/// deltas, `last_processed_height`, chain-lock) is left intact so
/// in-flight rows still persist. Factored out as a pure function so the
/// invariant is unit-testable without the async channel plumbing.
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
    /// Sent-payment verdicts this drain resolved (see
    /// [`sent_payment_verdicts`]): the changed `(owner, txid)` rows, and
    /// nothing else. Rides the same `store()` as the rows that justify it —
    /// a sweep's removal, or the record that confirmed it — because neither
    /// event re-emits once its round is durable.
    ///
    /// Deliberately NOT accompanied by an `IdentityEntry` snapshot. The
    /// adapter captures its verdicts under the wallet-manager write lock but
    /// calls `store()` long after releasing it, so a whole-identity snapshot
    /// taken here would be stale by the time it landed and would wholesale
    /// replace any payment a concurrent `record_dashpay_payment` had
    /// persisted in between (dashpay/platform#4651). The authoritative
    /// identity blob is instead patched row-by-row by the persister, inside
    /// its own write transaction — see the SQLite backend's `dashpay` module.
    payments: PaymentOverlay,
    /// The [`RewindBarrier`] epoch of the advance in `core.synced_height`,
    /// checked again at commit: an advance a rewind has since superseded is
    /// stripped there. `None` while the batch carries no advance.
    advance_epoch: Option<u64>,
}

/// Rebuild missing tracked asset locks from the records an event
/// carries (see [`crate::wallet::asset_lock::sync::reconstruction`]).
///
/// This is what repopulates the tracked-asset-lock set — and through it
/// the host's persisted mirror (e.g. the swift-sdk `PersistentAssetLock`
/// store) — after a wallet restore: the restore scan re-emits every
/// historical asset-lock funding tx as a `BlockProcessed` record filed
/// under the funding account whose pool its credit output pays.
/// `TransactionDetected` is included for live off-chain detections (a
/// same-seed wallet on another device broadcasting an asset lock).
///
/// The lock-free `is_reconstruction_candidate` pre-filter keeps the
/// wallet-manager write lock off the hot path: plain payment records
/// (the overwhelming majority of scan traffic) never qualify. Locks
/// tracked live by the build pipeline are never overwritten
/// (insert-if-absent inside `reconstruct_tracked_asset_locks`).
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

/// The changeset of an InstantSend lock: the lock, and the locked record as
/// the manager holds it now. Nothing for a transaction the wallet already
/// holds as chain-locked: the chain lock supersedes the lock.
async fn instant_lock_changeset(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    txid: &Txid,
    instant_lock: &InstantLock,
) -> CoreChangeSet {
    let mut cs = CoreChangeSet::default();
    // One guard for the finality check and the re-emitted slices, so both
    // come from the same snapshot.
    let guard = wallet_manager.read().await;
    let Some(info) = guard.get_wallet_info(wallet_id) else {
        // Wallet gone: just the lock.
        cs.instant_locks_for_non_final_records
            .insert(*txid, instant_lock.clone());
        return cs;
    };
    // IS-lock is informative only for non-final records: drop it once any
    // of the wallet's own accounts holds the transaction as chain-locked.
    // - Any account counts, not the first: a chain lock promotes only the
    //   slices already in the block, so a sibling can still read
    //   unconfirmed. Re-emitted alone, that sibling would replace the
    //   stored chain-locked row with one account's unconfirmed share.
    // - `transaction_is_finalized` also sees a chain-locked slice pruned
    //   from the records (`keep-finalized-transactions` off, the default).
    // - A contact's watch-only slice never reaches the stored row, so its
    //   finality says nothing about that row.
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
    // No slices (the wallet never held the transaction) leave just the lock.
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
    cs
}

/// The outpoints an event reports locked, as the lock delta a persister
/// stores: each one locked.
fn newly_locked(locked_outpoints: &[OutPoint]) -> BTreeMap<OutPoint, bool> {
    locked_outpoints
        .iter()
        .map(|outpoint| (*outpoint, true))
        .collect()
}

/// Project an upstream [`WalletEvent`] into a [`CoreChangeSet`] suitable
/// for atomic persistence.
///
/// The outpoints a transaction check locked (the collateral of a masternode
/// registration, see `wallet::outpoint_locks`) arrive on the
/// `TransactionDetected` or `BlockProcessed` event of the check that locked
/// them, so a lock is stored in the changeset of the block or transaction
/// that made it. A lock alone is enough for upstream to emit
/// `BlockProcessed`.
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
            // Live mempool matching emits ONE event per matched
            // account, each carrying only that account's slice — and
            // nothing marks a transaction's last slice. Folding
            // whatever slices happen to share an adapter drain would
            // make the persisted row depend on scheduling: a drain
            // that catches one slice would store that slice as the
            // wallet's row, nondeterministically. The MANAGER, not
            // the drain, is
            // the boundary where a transaction's slices are complete:
            // by the time this event is projected the manager already
            // holds every so-far-matched account's record for the
            // txid (mempool records are never pruned — only
            // chain-locked ones are). Rebuild the wallet-level row
            // from that snapshot; a sibling account matching later
            // re-runs this rebuild through its own event, so the
            // persisted row converges on the full fold no matter how
            // events land in drains.
            //
            // `None` = the manager doesn't know the wallet (removed
            // mid-flight, or a bare test manager): fall back to the
            // event's own record. `Some([])` = the wallet exists but
            // the record is gone (chain-locked and pruned between
            // emit and drain): emit NO row rather than let a lone
            // stale slice supersede a complete fold earlier in this
            // drain's batch — the chainlock's own events carry the
            // row's finality forward.
            //
            // The credit verdicts are read under the SAME guard as the
            // slices: a verdict is the engine's opinion on a record's
            // outputs, and the record's own context is one of its inputs
            // (an unconfirmed record whose input a block spent reads
            // `Doomed`). Read from two snapshots, a funding that confirmed
            // and lost its coin to a mempool child between them would be
            // judged on a stale mempool context and marked spent for good.
            let (slices, utxo_credit_verdicts): (
                Vec<TransactionRecord>,
                BTreeMap<OutPoint, UtxoCreditVerdict>,
            ) = match wallet_slices_and_verdicts_for_txid(wallet_manager, wallet_id, &record.txid)
                .await
            {
                Some(read) => read,
                None => (vec![(**record).clone()], BTreeMap::new()),
            };
            // A contact's watch-only chain never defines the wallet's
            // transaction row or its TXOs (see `is_contact_watch_only`);
            // the usage deltas below are still emitted, so the event
            // is not dropped and the contact's address pool still
            // advances.
            let owned: Vec<TransactionRecord> = slices
                .iter()
                .filter(|r| !is_contact_watch_only(r))
                .cloned()
                .collect();
            let (addresses_marked_used, account_highest_used) =
                collect_usage_deltas(wallet_manager, wallet_id, vec![&**record]).await;
            let mut folded = owned.clone();
            fold_same_txid_records(&mut folded);
            CoreChangeSet {
                // New UTXOs from the owned slices only (a watch-only
                // chain's outputs are the contact's coins); spends
                // from ALL slices, so a contact spending an output a
                // pre-fix build persisted still clears the stale row.
                new_utxos: owned.iter().flat_map(derive_new_utxos).collect(),
                spent_utxos: slices.iter().flat_map(derive_spent_utxos).collect(),
                records: folded,
                account_records: owned,
                // Mirror the upstream-emitted derived addresses
                // through to the persister so newly-extended pool
                // rows are written transactionally with the tx that
                // triggered the extension. See
                // `CoreChangeSet.addresses_derived` for the cascade-
                // link rationale.
                addresses_derived: addresses_derived.clone(),
                addresses_marked_used,
                account_highest_used,
                utxo_credit_verdicts,
                outpoint_locks: newly_locked(locked_outpoints),
                ..CoreChangeSet::default()
            }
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
            // Inserted records bring fresh UTXOs and may consume previous ones.
            for r in inserted {
                cs.new_utxos.extend(derive_new_utxos(r));
                cs.spent_utxos.extend(derive_spent_utxos(r));
            }
            // Updated records (re-confirmation, IS-lock applied to a known
            // mempool tx, etc.) change the record's content, so re-emit it;
            // the coins a block credits to one are added below, once the
            // wallet has been read. Matured coinbase records create no coin:
            // just a status update for the persister.
            //
            // Contact watch-only records are filtered out of all three
            // lists: re-emitting one on confirmation would re-clobber the
            // funding account's row with an incoming/positive
            // classification just as the first sighting did (see
            // `is_contact_watch_only`).
            // Keep the raw per-account slices for persisters that
            // route per-account state (the FFI projection buckets
            // TXOs by owning account from these), then fold the
            // wallet-level `records` copy: one block can insert
            // SEVERAL per-account records for one transaction (a
            // multi-account spend), and the txid-keyed row needs the
            // one wallet-level record (see fold_same_txid_records).
            cs.account_records.extend(
                inserted
                    .iter()
                    .chain(updated.iter())
                    .chain(matured.iter())
                    .filter(|r| !is_contact_watch_only(r))
                    .cloned(),
            );
            coalesce_account_records(&mut cs.account_records);
            // The wallet-level row folds every slice the manager holds for
            // the transaction, not only the ones this block re-emitted (see
            // `with_held_sibling_slices_and_verdicts`).
            let held;
            (cs.records, cs.utxo_credit_verdicts, held) = with_held_sibling_slices_and_verdicts(
                wallet_manager,
                wallet_id,
                &cs.account_records,
            )
            .await;
            fold_same_txid_records(&mut cs.records);
            // A block also credits coins to records the wallet already had:
            // a filter rescan delivers it again for addresses a later block
            // derived, and a mempool record confirming here can own outputs
            // its pools grew to reach since. Those records come as `updated`,
            // so a persister that builds its coin rows from `new_utxos` would
            // never store such a coin and would lose it on a restart. Only
            // the outputs the wallet holds are sent: an updated record also
            // lists outputs spent since it was first stored, and sending one
            // would hand the coin back as unspent.
            let mut sent: HashSet<OutPoint> = cs.new_utxos.iter().map(|u| u.outpoint).collect();
            for utxo in updated.iter().flat_map(derive_new_utxos) {
                if held.contains(&utxo.outpoint) && sent.insert(utxo.outpoint) {
                    cs.new_utxos.push(utxo);
                }
            }
            cs.last_processed_height = Some(*height);
            // Pool extensions triggered by any record in this block.
            // Already deduped upstream by `project_derived_addresses`;
            // `Merge` re-dedupes if multiple events fold together.
            cs.addresses_derived = addresses_derived.clone();
            // Used-flag flips + highest-used watermarks for every
            // record in the block. `updated` / `matured` records
            // re-emit their involved addresses — idempotent at the
            // persister, and it lets a rescan converge stores that
            // missed the original insert-time flip.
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
            txids,
            superseded_by,
            winner_block,
            released_outpoints,
            ..
        } => {
            // The event names the winner's whole block; the persisters key
            // on its height alone.
            let winner_mined_height = winner_block.as_ref().map(|block| block.height());
            // The only subtractive event upstream emits. Each txid was a
            // recorded spend that `superseded_by` beat to an input, so it can
            // never confirm and the wallet has already dropped it. Mirroring
            // the removal is not optional: every other arm here appends, so a
            // persister that skipped this would keep the dead rows, hand them
            // back on the next load, and re-create the balance the wallet
            // just corrected — the exact bug the upstream sweep fixes.
            //
            // No `spent_utxos` entry for the inputs: a wallet-relevant winner
            // claims them through its own record. This arm names the dead and
            // the coins their removal freed — the persister holds every input
            // of what it deletes, so `released_outpoints` is the only thing
            // that tells it which of those to hand back. It cannot work that
            // out from the txids: the transaction that took the rest may
            // never appear in this wallet's stream at all.
            tracing::debug!(
                swept = txids.len(),
                released = released_outpoints.len(),
                superseded_by = %superseded_by,
                winner_mined_height = ?winner_mined_height,
                "Mirroring swept transactions to the persister"
            );
            CoreChangeSet {
                sweeps: vec![SweepBatch {
                    txids: txids.clone(),
                    superseded_by: *superseded_by,
                    // The winner's finality context rides with the batch:
                    // only the event has it (the winner may never appear in
                    // this wallet's records), and every persister keys the
                    // lifetime of a held-but-unfunded placeholder on it —
                    // `Some` anchors the hold at a height that chainlocks,
                    // `None` (IS-locked, unmined) leaves the hold unstamped
                    // and uncollectible, the durable stand-in for the
                    // `spent_outpoints` retention upstream cannot rebuild
                    // once the loser's record is gone.
                    winner_mined_height,
                    released_outpoints: released_outpoints.clone(),
                }],
                ..CoreChangeSet::default()
            }
        }
        WalletEvent::ChainTruncated {
            height,
            txids,
            unconfirmed_txids,
            restored_outpoints,
            ..
        } => {
            // TODO(#5380): mirror the truncation to the persister. The wallet
            // has already dropped these records in memory, but `CoreChangeSet`
            // cannot express it: the heights are monotonic-max on merge, a
            // `SweepBatch` needs a winning transaction, and nothing demotes a
            // confirmed record to unconfirmed. Until it can, the stored rows
            // keep the replaced branch, and this arm does not lower the stored
            // sync height: `PlatformWalletInfo::truncate_above` notes the
            // truncation as an in-memory rewind instead, which the next
            // DashPay backfill record round carries to the host unless a
            // new-branch advance reaches it first.
            tracing::warn!(
                height,
                removed = txids.len(),
                unconfirmed = unconfirmed_txids.len(),
                restored = restored_outpoints.len(),
                "Chain truncation is not mirrored to the persister; stored wallet state keeps the replaced branch"
            );
            CoreChangeSet::default()
        }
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
            // The wallet has already promoted the matching records from
            // `InBlock` to `InChainLockedBlock` by the time this event
            // fires (upstream `WalletManager::process_chain_lock` mutates
            // the in-memory map before emitting); our poll loop reads
            // `record.context.is_chain_locked()` directly so we don't
            // mirror per-record promotions here.
            //
            // What we DO persist is the wallet's global
            // `metadata.last_applied_chain_lock` advance. Without this
            // roundtrip, the metadata starts as `None` on every restart
            // and the asset-lock-resume CL-from-metadata fallback in
            // `proof.rs` can't fire until SPV re-applies a fresh
            // ChainLock — wasted latency that the persister-roundtrip
            // collapses to ~zero. SPV persists its own `best_chainlock`
            // independently; this is the symmetric wallet-side
            // persistence, not a re-application.
            //
            // `ChainLockProcessed` fires every time the wallet's
            // `last_applied_chain_lock` advances,
            // even when no record was promoted — so a quiescent wallet's
            // boundary advance is never invisible to this bridge.
            // A `TransactionsChainlocked`-only signal would leave a
            // gap on the "metadata advanced but per-account empty"
            // path; this event closes it deterministically.
            CoreChangeSet {
                last_applied_chain_lock: Some(chain_lock.clone()),
                ..CoreChangeSet::default()
            }
        }
    }
}

/// What one drained `WalletEvent` proved about the Core transaction behind a
/// `Sent` DashPay payment.
///
/// Only two things are ever proven about a broadcast payment, and they are
/// exactly the two terminals a sent entry can reach — which is why the
/// evidence class, not the event variant, is what the transition table below
/// matches on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SentPaymentEvidence {
    /// The transaction lost a double-spend: a final rival claimed one of its
    /// inputs, so it can never confirm and the wallet has already dropped its
    /// record.
    Swept,
    /// The transaction reached a context that is final for DashPay display —
    /// mined, or InstantSend-locked.
    Final,
}

/// The complete set of legal `Sent` payment transitions, and the only place a
/// status is chosen for a sent entry.
///
/// | from        | evidence | to          | why this edge exists                                                                 |
/// |-------------|----------|-------------|--------------------------------------------------------------------------------------|
/// | `Pending`   | `Swept`  | `Failed`    | The broadcast lost; nothing else ever writes `Failed`, so without it the entry is stuck `Pending` for good. |
/// | `Confirmed` | `Swept`  | `Failed`    | An IS-locked payment evicted by a chainlocked winner is a dead payment reported as good — the worst of the two. |
/// | `Pending`   | `Final`  | `Confirmed` | The ordinary confirm: mempool → mined / IS-locked.                                    |
/// | `Failed`    | `Final`  | `Confirmed` | A chainlock can reinstate a transaction a sweep removed; without this edge the repair is unreachable. |
///
/// The two remaining pairs — `Failed` + `Swept` and `Confirmed` + `Final` —
/// return `None`: the entry already carries that verdict, so re-emitting it
/// would put an unchanged row on the store round for every re-detection.
///
/// Exhaustive on purpose (no `_` arm): a future [`PaymentStatus`] variant must
/// fail to compile here and be given an explicit edge, rather than be silently
/// swept into — or excluded from — a verdict.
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

/// The sent-payment evidence `event` carries, as `(txid, evidence)` pairs
/// keyed the way a [`PaymentEntry`](crate::wallet::identity::PaymentEntry) is
/// — by the transaction id's display string.
///
/// Exhaustive on purpose: a new upstream `WalletEvent` variant that says
/// something about a broadcast transaction's fate must fail to compile here
/// rather than be silently dropped.
///
/// `matured` is excluded from `BlockProcessed`: coinbase maturity is never a
/// DashPay payment, and a confirmed record in that bucket says nothing about
/// a sent one.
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
        // Carries no record, only a txid — and an InstantSend lock is final
        // for DashPay display, so the txid alone is the evidence.
        WalletEvent::TransactionInstantLocked { txid, .. } => {
            vec![(txid.to_string(), SentPaymentEvidence::Final)]
        }
        WalletEvent::TransactionDetected { record, .. } => {
            finality(std::iter::once(record.as_ref()))
        }
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => finality(inserted.iter().chain(updated.iter())),
        // TODO(#5380): a payment whose confirmation a truncation undid keeps
        // the verdict it already has.
        WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. }
        | WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

/// Resolve `event`'s sent-payment evidence against the wallet's live payment
/// entries, flip the ones the transition table moves, and return them as a
/// ready overlay for this drain's `store()` round.
///
/// # Why the adapter owns this and the payment handler does not
///
/// The handler runs off dash-spv's *lossy* broadcast bus, which drops events
/// under `RecvError::Lagged` during catch-up. A sweep dropped there is
/// unrecoverable: `drop_conflicted_transactions` selects its losers from the
/// live in-memory records and deletes them in the same call, so the sweep
/// never re-emits and the reconcile pass — which resolves against a record
/// that no longer exists — gives up. This adapter drains the *lossless*
/// persistence channel, so the verdict rides the same `store()` as the row
/// removal that implies it.
///
/// # Only the changed rows, never a whole identity
///
/// The flips below happen under the wallet-manager write lock, but the
/// adapter releases that lock and only then calls `store()` on a blocking
/// thread. Anything captured here that describes MORE than the rows it
/// changed — a whole `IdentityEntry`, say — would therefore be a stale
/// picture by the time it reached disk, and applying it wholesale would
/// delete whatever a concurrent `ManagedIdentity::record_dashpay_payment`
/// persisted in the gap (dashpay/platform#4651). So this returns exactly the
/// `(owner, txid)` rows that moved, and making them durable is the
/// persister's job: the SQLite backend patches them into the authoritative
/// identity blob inside its own write transaction, which is atomic against
/// every other writer.
///
/// # Failure posture
///
/// The flip lands in memory here and in the store when the round commits. A
/// rejected round leaves the two disagreeing until the next launch, and that
/// is deliberate: the wallet is faulted and its watermark frozen by the same
/// rejection, so the next launch reloads memory from the store and re-emits
/// the sweep from the frozen watermark, which re-derives the verdict. A
/// rollback ledger would only defend a divergence that cannot outlive the
/// session that caused it.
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

    // Probe under a read lock first. During a catch-up nearly every block
    // carries final records and almost none of them are DashPay payments, so
    // this keeps the write lock — which contends with SPV's own wallet
    // mutations on the hot path — for rounds that genuinely have a verdict to
    // write.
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
        // The replay/restore accessor, deliberately: the live
        // `record_dashpay_payment` writer persists on its own round, which is
        // the one thing this fix exists to avoid. The overlay returned here
        // carries the same row onto the adapter's round instead.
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

/// The status `entry` moves to under `evidence`, or `None` if it does not
/// move. Received entries never move: their status is settled at the moment
/// they are recorded from an on-chain sighting, and a sweep of an unrelated
/// spend must not touch one.
fn verdict_for(
    entry: &crate::wallet::identity::PaymentEntry,
    evidence: SentPaymentEvidence,
) -> Option<PaymentStatus> {
    if entry.direction != PaymentDirection::Sent {
        return None;
    }
    next_sent_payment_status(entry.status, evidence)
}

/// Rebuild the "addresses marked used" delta plus the post-batch
/// highest-used watermarks for the accounts touched by `records`.
///
/// Upstream `wallet_checker` marks matched addresses used (and bumps
/// each pool's `highest_used`) **in memory only** — `WalletEvent`
/// carries neither. Without re-deriving the flips here, a match found
/// during SPV block processing (a TXO on a BIP44 address, or a
/// special-tx payload hitting a provider owner / voting key) never
/// reaches the persister and every mirrored store keeps
/// `is_used = false` / `highest_used = None` forever.
///
/// Returns empty deltas when the wallet is unknown (raced a removal)
/// — the next sync round re-emits. See
/// [`collect_usage_deltas_from_accounts`] for the derivation itself.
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

/// Judge owned outputs against the same wallet snapshot as their account slices.
///
/// For each record (a contact's watch-only slice excluded — its outputs
/// are the contact's coins and never become this wallet's TXOs) and each
/// output the record classifies `Received` / `Change`, the owning account
/// is resolved by the record's `account_type` and the outpoint looked up
/// in its live `utxos`:
///
/// - present → credited, no verdict (the ordinary case);
/// - absent and the wallet's `observed_spent_outpoints` (#649) names the
///   outpoint → [`UtxoCreditVerdict::ObservedSpent`] with that height:
///   `update_utxos` skipped the insert because a block already spent it,
///   and the spender may be a transaction the wallet never recorded
///   (rust-dashcore#992);
/// - absent, the record unconfirmed, and one of its own inputs observed
///   spent → [`UtxoCreditVerdict::Doomed`]: `doomed_by_a_settled_spend`
///   credited nothing, and the conflict sweep that would delete the row
///   fired on the winner's arrival and will not fire again;
/// - absent otherwise → [`UtxoCreditVerdict::Uncredited`]: the coin was
///   taken between emit and drain (a spend, an abandon, a sweep) or holds
///   an account-level spent mark; the store learns the rest from the
///   spender's own record or the sweep callback.
///
/// `utxos` membership is the gate, not the reason: a coin the engine holds
/// is credited whatever the observed-spent map says (an IS-locked loser
/// under DIP-10 precedence keeps its outputs credited, and must not be
/// flagged). The verdict is evaluated against the wallet as it is at drain
/// time, which is later than the record — that is the same lag every
/// other delta this bridge derives already has, and a coin spent in a
/// block since the record was built reads `ObservedSpent` by the same
/// evidence the engine used to drop it. The one thing that must NOT lag
/// is the record's context relative to the wallet it is judged against:
/// callers hand in records read from the same wallet snapshot (the
/// manager's own slices under one guard), never a clone from an earlier
/// one.
fn utxo_credit_verdicts_from_wallet(
    core_wallet: &key_wallet::wallet::ManagedWalletInfo,
    records: &[&TransactionRecord],
) -> BTreeMap<OutPoint, UtxoCreditVerdict> {
    let mut verdicts = BTreeMap::new();
    let observed = core_wallet.observed_spent_outpoints();
    // Whether the record last asked about is doomed. The outputs of one
    // record are visited together, so its inputs are scanned at most once,
    // and only when an output needs the answer.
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

/// The `Received` / `Change` outputs of `records` the wallet holds: the
/// outputs [`utxo_credit_verdicts_from_wallet`] gives no verdict. Both read
/// [`for_each_owned_output`], so an output is either held or has a verdict,
/// never both.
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

/// Visits every output `records` classify `Received` / `Change`, with
/// whether the record's own account holds it as a coin. A contact's
/// watch-only slice is skipped, and so is a record whose account the wallet
/// does not have as a funds account.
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

/// Synchronous core of [`collect_usage_deltas`], factored over the
/// account collection so tests can drive it without a `WalletManager`.
///
/// Usage-site candidates for each record come from two complementary
/// sources:
///
/// 1. **The record's own `input_details` / `output_details`.**
///    `input_details` entries are wallet-owned by construction and are
///    the ONLY reliable source for spent-input addresses: by the time
///    this bridge runs, `record_transaction`'s UTXO update has already
///    removed the spent outpoints from the live account, so a replayed
///    match can no longer see them. Output details are filtered to the
///    `Received` / `Change` roles (a `Sent` detail carries the
///    counterparty's address).
/// 2. **A replayed read-only match**
///    ([`ManagedAccountCollection::check_transaction`], scoped to the
///    record's account type), which covers involvement the details
///    don't carry — most importantly special-tx payload matches: a
///    ProRegTx hitting a provider owner / voting key produces a record
///    with no input/output detail for the matched key.
///
/// Every candidate is then resolved against the live pools for the
/// authoritative post-mark
/// [`AddressInfo`](key_wallet::managed_account::address_pool::AddressInfo)
/// and its `(account_type, pool_type)`; candidates no pool monitors
/// (counterparty addresses) simply drop out. `used` is forced `true`
/// on the emitted entry — involvement in a recorded transaction is the
/// definition of "used", independent of snapshot timing. Highest-used
/// watermarks are snapshotted once per touched account at the end.
fn collect_usage_deltas_from_accounts(
    accounts: &key_wallet::managed_account::managed_account_collection::ManagedAccountCollection,
    records: &[&TransactionRecord],
) -> (
    Vec<DerivedAddressInfo>,
    BTreeMap<AccountType, HighestUsedIndexes>,
) {
    let account_refs = accounts.all_accounts();
    // Hoisted `(account_type, pools)` snapshot — `address_pools()`
    // allocates a fresh Vec per call, so build it once per batch
    // instead of once per (candidate address × account).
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
    // A block can carry several records for the same account type
    // (and `check_transaction` is per-tx anyway), so dedup the
    // (txid, type-to-check) pairs to avoid re-matching the same
    // transaction against the same accounts. `AccountTypeToCheck`
    // isn't `Hash` upstream; a linear scan over this per-batch-sized
    // vec is cheaper than hashing anyway.
    let mut checked: Vec<(dashcore::Txid, AccountTypeToCheck)> = Vec::new();

    for record in records {
        // Source 1: the record's own details (see doc comment). These
        // survive the UTXO-set mutation that precedes this bridge.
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

        // Source 2: replayed read-only match for involvement the
        // details don't carry (special-tx payload matches). Account
        // types with no Core-chain matcher (`PlatformPayment`) skip
        // the replay and rely on the details alone.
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

        // Resolve every candidate back to its owning account + pool.
        // This recovers the `pool_type` (which neither source carries)
        // and the authoritative post-mark `AddressInfo`; any account
        // monitoring the address is a genuine usage site, matching
        // upstream's per-matched-account `mark_address_used` sweep.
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

/// Every account slice the manager currently holds for `txid` in
/// `wallet_id` — the authoritative "all accounts matched so far"
/// snapshot behind the wallet-level fold (see the `TransactionDetected`
/// arm of [`build_core_changeset`]) — together with the credit verdicts
/// of the owned slices' outputs ([`utxo_credit_verdicts_from_wallet`]),
/// both read under ONE wallet read guard, so the records a verdict is
/// judged on and the wallet state it is judged against are the same
/// snapshot. Returns `None` when the manager doesn't know the wallet at
/// all, `Some((vec![], empty))` when it does but no account holds a record
/// for the txid (e.g. pruned at chain-lock).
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

/// Complete slices, their credit verdicts and the outputs of theirs the
/// wallet holds, from one wallet snapshot. The slices are `slices` plus every
/// slice the manager still holds, for the same transactions, under an account
/// `slices` does not carry.
///
/// A block re-emits only the slices key-wallet's re-check still matches. A
/// no-change spend (an asset lock draining its funding account, the burn as
/// its only output) leaves the funding account nothing to match: the mempool
/// check already removed the spent UTXO and no output of the account remains.
/// The block then carries only the keys account's detail-less marker, and
/// folded alone that marker becomes the wallet-level row, replacing the
/// funding accounting the host already stored. The funding slice is still in
/// the manager (at its earlier context), so folding it back in keeps the
/// row's details and accounting while the fold takes the block's context
/// from the marker.
///
/// The event's own slices stay authoritative for their accounts; only
/// accounts it lacks are filled in. Contact watch-only slices stay out, as
/// everywhere else in the projection. An unknown wallet (removed mid-flight,
/// or a bare test manager) leaves `slices` as they are, with no verdict and
/// no output read as held.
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

/// The slices `info` holds of `txid` and the verdicts of their owned outputs.
/// The caller holds the wallet read guard, so the records a verdict is judged
/// on, the wallet state it is judged against, and anything else the caller
/// reads under that guard ([`instant_lock_changeset`]'s finality check) are
/// one snapshot.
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

/// Is this record owned by a contact's watch-only DashPay chain?
///
/// A `DashpayExternalAccount` derives its addresses from the
/// **contact's** xpub, so this wallet can observe those outputs but can
/// never sign for them. They are the contact's coins; this wallet only
/// ever pays into them.
///
/// dashpay/rust-dashcore#926 established exactly that policy at the
/// balance layer, dropping `dashpay_external_accounts` from
/// `ManagedAccountCollection::all_funding_accounts` (and `_mut`), which
/// covers `balance`, `account_balances`, `utxos` and
/// `get_spendable_utxos` in one place. `dashpay_receival_accounts` were
/// deliberately kept: those derive from *our* xpub, so a contact paying
/// into them really is money arriving.
///
/// The persistence seam is the same rule's second home. Upstream
/// `check_core_transaction` emits **one `TransactionRecord` per matched
/// account** (`key_wallet::transaction_checking::wallet_checker`), so a
/// payment to a contact produces two records sharing one txid:
///
/// | record's account          | `direction` | `net_amount`     |
/// |---------------------------|-------------|------------------|
/// | funding (BIP44/BIP32/…)   | `Outgoing`  | `change - spent` |
/// | `DashpayExternalAccount`  | `Incoming`  | `+paid`          |
///
/// The external account's record is not *wrong* about its own account —
/// that chain did receive an output. It is wrong as a description of the
/// **wallet**, and the persisted `transactions` row is keyed by txid
/// alone, with no per-account dimension to disambiguate (the
/// `transaction_account_involvements` table is only written for
/// provider-key accounts). Whichever record is stored last therefore
/// defines the row, and the watch-only one — emitted last, because
/// `all_accounts` visits the DashPay accounts after the standard ones —
/// wins: a payment *away* is persisted as an incoming credit, and its
/// output is written into `txos` as a wallet-owned coin no key of ours
/// can spend.
///
/// So external-account records are excluded from the persist-time
/// projection entirely, exactly as #926 excluded the accounts from
/// balance aggregation. What survives from the same event is everything
/// that is genuinely ours to remember: the address-used flips and
/// highest-used watermarks (so contact address rotation keeps working),
/// the derived-address rows, and `derive_spent_utxos` (so a contact
/// spending an output persisted *before* this fix still clears the
/// stale row).
///
/// The predicate itself is canonical upstream
/// ([`AccountType::is_contact_owned`], dashpay/rust-dashcore#952): its
/// exhaustive match forces any future account type to declare whether
/// its coins are the wallet's or a contact's, so this seam and #926's
/// cannot drift apart.
fn is_contact_watch_only(record: &TransactionRecord) -> bool {
    record.account_type.is_contact_owned()
}

/// Derive the "ours" UTXOs created by a transaction's outputs.
///
/// Walks `record.output_details`, keeps entries with role `Received` or
/// `Change`, and reconstructs a full `Utxo` from the corresponding
/// `transaction.output[index]` plus the record's confirmation context.
///
/// Records belonging to a contact's watch-only chain yield nothing —
/// see [`is_contact_watch_only`]. This is the direct counterpart of
/// dashpay/rust-dashcore#926 dropping those accounts from `utxos()` /
/// `get_spendable_utxos()`.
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
    // We own at least one input iff the wallet recorded any input details
    // (those entries are keyed to inputs that spent our outpoints).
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
            // Mirror key-wallet's "trusted change" rule: change output of a
            // transaction we authored (so it's our funds returning).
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

/// Derive the "ours" UTXOs spent by a transaction's inputs.
///
/// Walks `record.input_details` (the entries keyed to inputs that spent
/// our outpoints) and synthesizes a `Utxo` per entry: the outpoint from
/// `transaction.input[index].previous_output`, the value and address from
/// `InputDetail`, and the locking script rebuilt from that address.
///
/// The script is an exact reconstruction, not a guess. `InputDetail.address`
/// is cloned from the wallet's own `Utxo.address`, which key-wallet derived
/// from the spent output's `script_pubkey` via `Address::from_script`; that
/// decoder accepts canonical P2PKH, P2SH, and witness-program forms, so
/// re-encoding the address reproduces the original bytes. Note the pairing
/// is a caller convention rather than a type invariant — `Utxo::new` takes
/// the script and the address as independent parameters and validates
/// neither.
///
/// Height and the confirmation flags describe the *previous* output and
/// aren't carried in `InputDetail`, so they default (height 0, flags
/// false); `core_utxos` has no column for either, so those defaults never
/// become durable state.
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

/// The outpoint one [`InputDetail`] says this record spent, or `None` when the
/// detail's index does not address a real input.
///
/// The single definition of "this record spent one of ours", shared by
/// [`derive_spent_utxos`] above — which turns it into the persister's
/// [`CoreChangeSet::spent_utxos`] removals — and by
/// [`spent_outpoints`], which drives the in-broadcast fence's release. The two
/// consumers must not be able to disagree about which inputs count: the fence
/// releases an outpoint precisely when the wallet treats it as spent, so a
/// divergence would either strand a fence forever or drop one early.
///
/// [`InputDetail`]: key_wallet::managed_account::transaction_record::InputDetail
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

/// Every outpoint of ours that `record` spends.
///
/// The fence-side view of [`derive_spent_utxos`], built on the same
/// [`spent_outpoint`] walk — see that function for why they share it.
pub(crate) fn spent_outpoints(record: &TransactionRecord) -> impl Iterator<Item = OutPoint> + '_ {
    record
        .input_details
        .iter()
        .filter_map(|detail| spent_outpoint(record, detail))
}

impl CoreChangeSet {
    /// Cheap "should we bother round-tripping the persister" check used
    /// by the adapter to drop empty events without locking. Skips the
    /// `is_empty()` walk over `instant_locks_for_non_final_records`
    /// since that map is rarely populated and `Vec::is_empty` short-
    /// circuits on the common case.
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
    }
}

#[cfg(test)]
mod swept_transaction_projection_tests;

#[cfg(test)]
mod sent_payment_verdict_tests;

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
mod instant_lock_storage_tests;

#[cfg(test)]
mod block_rescan_credit_tests;
