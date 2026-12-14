use super::freeze_synced_height_if_faulted;
use crate::changeset::changeset::CoreChangeSet;

/// A spent UTXO must carry the real locking script of the output it
/// spends, reconstructed from the address the input detail already
/// carries. `TxOut::script_pubkey` has no encoding for "unknown", so a
/// default-filled script is a claim about the chain that was never
/// observed, and any consumer reading stored scripts sees an unusable row.
///
/// The reconstruction is exact: `InputDetail.address` is cloned from the
/// wallet's own `Utxo.address`, which key-wallet derived from that
/// output's script via `Address::from_script`, and `is_p2pkh`/`is_p2sh`
/// accept only the canonical form — so `script_pubkey()` rebuilds the same
/// bytes. This test is what keeps that true, since `Utxo::new` does not
/// enforce the address/script pairing.
#[test]
fn spent_utxos_carry_the_real_script_of_the_address_they_spend() {
    use dashcore::{OutPoint, Transaction, TxIn, Txid};
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::{
        InputDetail, TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let addresses = [
        dashcore::Address::new(
            dashcore::Network::Testnet,
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array(
                [0x11u8; 20],
            )),
        ),
        dashcore::Address::new(
            dashcore::Network::Testnet,
            dashcore::address::Payload::ScriptHash(dashcore::ScriptHash::from_byte_array(
                [0x22u8; 20],
            )),
        ),
    ];
    let transaction = Transaction {
        version: 3,
        lock_time: 0,
        input: addresses
            .iter()
            .enumerate()
            .map(|(index, _)| TxIn {
                previous_output: OutPoint {
                    txid: Txid::from_byte_array([index as u8 + 1; 32]),
                    vout: index as u32,
                },
                ..Default::default()
            })
            .collect(),
        output: vec![],
        special_transaction_payload: None,
    };
    let record = TransactionRecord::new(
        transaction,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        addresses
            .iter()
            .enumerate()
            .map(|(index, address)| InputDetail {
                index: index as u32,
                value: 1_000 * (index as u64 + 1),
                address: address.clone(),
            })
            .collect(),
        Vec::new(),
        -2_000,
    );

    let spent = super::derive_spent_utxos(&record);
    assert_eq!(spent.len(), addresses.len());
    for (utxo, address) in spent.iter().zip(addresses.iter()) {
        assert!(
            !utxo.txout.script_pubkey.is_empty(),
            "a spent UTXO must never carry a fabricated empty script"
        );
        assert_eq!(
            utxo.txout.script_pubkey,
            address.script_pubkey(),
            "the script must be the address's own locking script"
        );
        assert_eq!(
            dashcore::Address::from_script(&utxo.txout.script_pubkey, dashcore::Network::Testnet)
                .expect("the emitted script must decode as an address"),
            *address,
            "the script must round-trip back to the input's own address"
        );
    }
}

/// While persistence is healthy the sync
/// watermark flows through untouched.
#[test]
fn healthy_persistence_keeps_synced_height() {
    let mut core = CoreChangeSet {
        synced_height: Some(100),
        last_processed_height: Some(300),
        ..CoreChangeSet::default()
    };
    freeze_synced_height_if_faulted(&mut core, false);
    assert_eq!(core.synced_height, Some(100));
    assert_eq!(core.last_processed_height, Some(300));
}

/// Once persistence has faulted, the durable
/// watermark is frozen (`synced_height` stripped) so it can't outrun
/// the rows — but ONLY `synced_height` is dropped; every other field
/// (here `last_processed_height`, standing in for records/UTXO
/// deltas) still persists.
#[test]
fn faulted_persistence_freezes_only_synced_height() {
    let mut core = CoreChangeSet {
        synced_height: Some(200),
        last_processed_height: Some(300),
        ..CoreChangeSet::default()
    };
    freeze_synced_height_if_faulted(&mut core, true);
    assert_eq!(
        core.synced_height, None,
        "watermark must be frozen after a persistence fault"
    );
    assert_eq!(
        core.last_processed_height,
        Some(300),
        "non-watermark fields must still persist while faulted"
    );
}

/// Per-wallet fault scoping: a `store()`
/// rejection freezes ONLY the named wallet; a sibling keeps advancing.
/// (There is no global `Lagged` latch — the lossless
/// unbounded persistence channel can never lag.)
#[test]
fn fault_state_scopes_store_rejection_per_wallet() {
    let a = [0xAAu8; 32];
    let b = [0xBBu8; 32];
    let signal = std::sync::atomic::AtomicBool::new(false);

    let mut fault = AdapterFaultState::default();
    assert!(!fault.is_faulted(&a) && !fault.is_faulted(&b));

    // store() rejection for A: A frozen, B untouched.
    fault.fault_wallet(a, &signal);
    assert!(fault.is_faulted(&a), "rejected wallet must freeze");
    assert!(!fault.is_faulted(&b), "sibling wallet must keep advancing");
    assert!(
        signal.load(std::sync::atomic::Ordering::Relaxed),
        "hard-fault signal must be raised on a store rejection"
    );
}

// ── Adapter-loop integration tests ──
//
// These drive `run_wallet_event_adapter` with a real lossless
// `mpsc::UnboundedSender` and a probe persister so the LOOP — not just
// the `freeze_synced_height_if_faulted` helper — is exercised: a large
// lossless burst, a rejected `store()`, the per-wallet freeze, and
// per-wallet batch folding.

use super::{
    run_wallet_event_adapter, AdapterFaultState, PaymentOverlay, ADAPTER_STORE_BATCH_LIMIT,
};
use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::client_start_state::ClientStartState;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use dashcore::BlockHash;
use dpp::prelude::Identifier;
use key_wallet::transaction_checking::BlockInfo;
use key_wallet::WalletCoreBalance;
use key_wallet_manager::{WalletEvent, WalletManager};
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// One observed `store()` call, projected to just the fields the
/// watermark-freeze invariant cares about.
#[derive(Debug)]
struct StoreObserved {
    wallet_id: WalletId,
    synced_height: Option<u32>,
    last_processed_height: Option<u32>,
    n_records: usize,
    n_asset_locks: usize,
    n_asset_locks_removed: usize,
    /// Swept transactions the round carries — the core change a verdict
    /// must be coupled to, since the sweep never re-emits once its round
    /// is durable.
    n_sweeps: usize,
    /// The round's `dashpay_payments_overlay` verbatim — `None` when the
    /// round carried none, which is also what a payments-blind persister
    /// must see after the capability gate has withheld one.
    dashpay_payments: Option<PaymentOverlay>,
    /// The payment maps carried by the round's identity snapshots.
    /// `None` when the round carried no `identities` sub-changeset at
    /// all, which is what a verdict round must look like: the adapter
    /// captures its flips under a lock it has long released by the time
    /// `store()` runs, so a whole-identity snapshot here would be a
    /// stale wholesale replace (dashpay/platform#4651). Durability for
    /// the overlay rows is the persister's job, not a second carrier's.
    dashpay_identity_payments: Option<PaymentOverlay>,
    rejected: bool,
}

/// Test persister: records every `store()` (over an unbounded tokio
/// channel so the async test can await progress without blocking the
/// current-thread runtime) and can be told to reject the NEXT store for
/// a given wallet exactly once.
struct ProbePersister {
    obs: UnboundedSender<StoreObserved>,
    fail_once: Mutex<HashSet<WalletId>>,
    /// Wallets whose NEXT `store()` panics instead of returning. Models a
    /// backend that dies mid-write — which surfaces as a `JoinError`
    /// instead of unwinding the whole adapter task.
    panic_once: Mutex<HashSet<WalletId>>,
    /// Held closed to keep a `store()` call parked. The SQLite backend
    /// commits a real transaction per call, so a slow disk parks the caller
    /// for real; this makes that duration controllable.
    block_until: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// Raised as soon as a blocked `store()` is entered, so a test can wait
    /// for the block to be in effect rather than sleeping and hoping.
    blocked: Arc<AtomicBool>,
    capabilities: crate::changeset::PersistenceCapabilities,
    /// When set, `store` only buffers: the backend commits at `flush`.
    buffered: AtomicBool,
}

impl ProbePersister {
    fn new(obs: UnboundedSender<StoreObserved>) -> Self {
        Self {
            obs,
            fail_once: Mutex::new(HashSet::new()),
            panic_once: Mutex::new(HashSet::new()),
            block_until: Mutex::new(None),
            blocked: Arc::new(AtomicBool::new(false)),
            capabilities: crate::changeset::PersistenceCapabilities::NONE,
            buffered: AtomicBool::new(false),
        }
    }
    /// A probe that additionally attests `capabilities` — used by the
    /// `CORE_SWEEP_REMOVAL` gate tests, which need a persister on record
    /// as (not) supporting the sweep contract.
    fn with_capabilities(
        obs: UnboundedSender<StoreObserved>,
        capabilities: crate::changeset::PersistenceCapabilities,
    ) -> Self {
        Self {
            capabilities,
            ..Self::new(obs)
        }
    }
    /// Park the next `store()` until the returned sender is dropped or
    /// signalled. `blocked` reports when the park is actually in effect.
    fn block_next(&self) -> (std::sync::mpsc::Sender<()>, Arc<AtomicBool>) {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.block_until.lock().unwrap() = Some(rx);
        (tx, Arc::clone(&self.blocked))
    }
    fn fail_next(&self, wallet_id: WalletId) {
        self.fail_once.lock().unwrap().insert(wallet_id);
    }
    fn panic_next(&self, wallet_id: WalletId) {
        self.panic_once.lock().unwrap().insert(wallet_id);
    }
}

impl PlatformWalletPersistence for ProbePersister {
    fn store_commits_inline(&self) -> bool {
        !self.buffered.load(Ordering::SeqCst)
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        self.capabilities
    }

    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let core = changeset.core.as_ref();
        if let Some(gate) = self.block_until.lock().unwrap().take() {
            self.blocked.store(true, Ordering::Relaxed);
            // Blocks the calling thread outright — the whole point is to
            // model a synchronous backend, so an async wait would prove
            // nothing.
            let _ = gate.recv();
            self.blocked.store(false, Ordering::Relaxed);
        }
        if self.panic_once.lock().unwrap().remove(&wallet_id) {
            panic!("probe persister: store panicked for {wallet_id:?}");
        }
        let rejected = self.fail_once.lock().unwrap().remove(&wallet_id);
        let _ = self.obs.send(StoreObserved {
            wallet_id,
            synced_height: core.and_then(|c| c.synced_height),
            last_processed_height: core.and_then(|c| c.last_processed_height),
            n_records: core.map(|c| c.records.len()).unwrap_or(0),
            n_asset_locks: changeset
                .asset_locks
                .as_ref()
                .map(|a| a.asset_locks.len())
                .unwrap_or(0),
            n_asset_locks_removed: changeset
                .asset_locks
                .as_ref()
                .map(|a| a.removed.len())
                .unwrap_or(0),
            n_sweeps: core.map(|c| c.sweeps.len()).unwrap_or(0),
            dashpay_payments: changeset.dashpay_payments_overlay.clone(),
            dashpay_identity_payments: changeset.identities.as_ref().map(|ids| {
                ids.identities
                    .iter()
                    .map(|(id, entry)| (*id, entry.dashpay_payments.clone()))
                    .collect()
            }),
            rejected,
        });
        if rejected {
            Err(PersistenceError::backend("probe: forced store rejection"))
        } else {
            Ok(())
        }
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

fn test_manager() -> Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
    Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        dashcore::Network::Testnet,
    )))
}

/// A bare watermark event — the ONLY event whose height reaches the
/// persisted `syncedHeight`, and therefore the one the guard strips.
fn sync_height_event(wallet_id: WalletId, height: u32) -> WalletEvent {
    WalletEvent::SyncHeightAdvanced { wallet_id, height }
}

/// Register a fresh test wallet (cursor 0) in `manager`. The adapter
/// persists advances only for a wallet the manager holds
/// (dashpay/platform#4302 review), so a test feeding it bare events needs
/// the wallet present.
async fn insert_test_wallet(manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>) -> WalletId {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use key_wallet::test_utils::TestWalletContext;

    let ctx = TestWalletContext::new_random();
    let info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .expect("insert wallet")
}

/// Feed `tx` a sync-height advance the way the engine emits one: the
/// in-memory cursor moves and the wallet's barrier counts the emission.
async fn emit_advance(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    tx: &UnboundedSender<WalletEvent>,
    wallet_id: WalletId,
    height: u32,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    {
        let mut wm = manager.write().await;
        let info = wm
            .get_wallet_info_mut(&wallet_id)
            .expect("registered wallet");
        info.update_synced_height(height);
    }
    tx.send(sync_height_event(wallet_id, height)).unwrap();
}

/// A watermark the engine queued BEFORE `reconcile_dashpay_rescan`
/// lowered the wallet's cursor must not be persisted after it: the
/// rescan round stores the lowered cursor with its coverage record, and
/// a stale advance landing afterwards would put the durable cursor back
/// above the range the rescan has yet to re-match, with coverage on
/// disk vouching for it (dashpay/platform#4302 review). The in-memory
/// cursor at drain time decides: an event above it is dropped, one at or
/// below it flows.
#[tokio::test]
async fn a_sync_height_advance_queued_before_a_rewind_is_dropped() {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let ctx = TestWalletContext::new_random();
    let mut info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    info.core_wallet.update_synced_height(1_000);
    let manager = test_manager();
    let wallet_id = manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .expect("insert wallet");

    // In step with the engine: the advance the engine just applied.
    let cs = super::build_core_changeset(&manager, &sync_height_event(wallet_id, 1_000)).await;
    assert_eq!(cs.synced_height, Some(1_000));

    // The rescan reconcile rewinds the wallet to 100 while that advance
    // is still queued: it must not land.
    manager
        .write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .expect("info")
        .core_wallet
        .update_synced_height(100);
    let stale = super::build_core_changeset(&manager, &sync_height_event(wallet_id, 1_000)).await;
    assert_eq!(
        stale.synced_height, None,
        "an advance above the rewound cursor was queued before the rewind"
    );
    assert!(
        crate::changeset::Merge::is_empty(&stale),
        "nothing else rides a bare watermark"
    );

    // The rescan's own advances carry the cursor from the floor up.
    let fresh = super::build_core_changeset(&manager, &sync_height_event(wallet_id, 100)).await;
    assert_eq!(fresh.synced_height, Some(100));

    // An unknown wallet has no cursor to compare against: unchanged.
    let unknown = super::build_core_changeset(&manager, &sync_height_event([9u8; 32], 7)).await;
    assert_eq!(unknown.synced_height, Some(7));
}

/// The commit-time re-check that closes the projection-to-commit window:
/// the adapter projects an advance to 1000, releases the manager, and a
/// rescan rewinds the wallet to 100 and stores that before the commit.
/// Under the durable-cursor lock the commit re-reads the live cursor and
/// drops the stale advance; a rewind-marked cursor and an advance at or
/// below the live cursor pass through (dashpay/platform#4302 review).
#[tokio::test]
async fn the_commit_drops_an_advance_projected_before_a_rewind() {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let ctx = TestWalletContext::new_random();
    let mut info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    info.core_wallet.update_synced_height(1_000);
    let manager = test_manager();
    let wallet_id = manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .expect("insert wallet");

    // Projected while the wallet was at 1000.
    let projected =
        super::build_core_changeset(&manager, &sync_height_event(wallet_id, 1_000)).await;
    assert_eq!(projected.synced_height, Some(1_000));

    // The rescan rewinds before the commit.
    manager
        .write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .expect("info")
        .core_wallet
        .update_synced_height(100);

    let batch_with = |core: CoreChangeSet| {
        let mut batch: BTreeMap<WalletId, super::WalletBatch> = BTreeMap::new();
        batch.entry(wallet_id).or_default().core = core;
        batch
    };
    let mut stale = batch_with(projected);
    super::drop_watermarks_above_the_live_cursor(&manager, &mut stale).await;
    assert_eq!(
        stale[&wallet_id].core.synced_height, None,
        "stale advance dropped"
    );

    let mut in_step = batch_with(CoreChangeSet {
        synced_height: Some(100),
        ..CoreChangeSet::default()
    });
    super::drop_watermarks_above_the_live_cursor(&manager, &mut in_step).await;
    assert_eq!(in_step[&wallet_id].core.synced_height, Some(100));

    let mut rewind = batch_with(CoreChangeSet {
        synced_height: Some(500),
        synced_height_is_rewind: true,
        ..CoreChangeSet::default()
    });
    super::drop_watermarks_above_the_live_cursor(&manager, &mut rewind).await;
    assert_eq!(
        rewind[&wallet_id].core.synced_height,
        Some(500),
        "a rewind is never second-guessed"
    );
}

/// A wallet at `synced_height` with the manager's lossless persistence
/// receiver installed, so advances go through the engine's real
/// emission path (and the [`RewindBarrier`] hook counting it).
async fn engine_wallet(
    synced_height: u32,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    tokio::sync::mpsc::UnboundedReceiver<WalletEvent>,
    WalletId,
) {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let ctx = TestWalletContext::new_random();
    let mut info = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ctx.managed_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    info.core_wallet.update_synced_height(synced_height);
    let manager = test_manager();
    let receiver = manager
        .write()
        .await
        .take_persistence_receiver()
        .expect("persistence receiver");
    let wallet_id = manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .expect("insert wallet");
    (manager, receiver, wallet_id)
}

/// The scan cursor as the engine advances it: in memory, and emitted.
async fn engine_advance(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    height: u32,
) {
    use key_wallet_manager::WalletInterface;
    manager
        .write()
        .await
        .update_wallet_synced_height(&wallet_id, height);
}

/// The scan cursor as `reconcile_dashpay_rescan` lowers it: in memory
/// only, arming the barrier under the same write lock.
async fn rewind(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    floor: u32,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    let mut wm = manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
    info.core_wallet.update_synced_height(floor);
    info.rewind_barrier.arm();
}

async fn project(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    durable: &super::DurableCursors,
    receiver: &mut tokio::sync::mpsc::UnboundedReceiver<WalletEvent>,
    count: usize,
) -> BTreeMap<WalletId, super::WalletBatch> {
    let mut batch = BTreeMap::new();
    for _ in 0..count {
        let event = receiver.try_recv().expect("queued event");
        super::project_event_into_batch(manager, durable, &event, &mut batch).await;
    }
    batch
}

/// dashpay/platform#4302 review: an advance the engine emitted before a
/// rewind, still queued when the rescan has climbed back past it, looks
/// current by height — the live cursor is above it again — yet storing
/// it would put the durable cursor above transaction rows the rescan
/// emitted behind it. The barrier drops it by emission order instead.
#[tokio::test]
async fn an_advance_queued_before_a_rewind_is_dropped_after_the_rescan_climbs_past_it() {
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await; // pre-rewind, still queued
    rewind(&manager, wallet_id, 100).await;
    engine_advance(&manager, wallet_id, 500).await;
    engine_advance(&manager, wallet_id, 1_000).await; // the rescan is back at 1000

    // The adapter drains the pre-rewind advance on its own.
    let mut stale = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(stale[&wallet_id].core.synced_height, None);
    super::drop_watermarks_above_the_live_cursor(&manager, &mut stale).await;
    assert_eq!(stale[&wallet_id].core.synced_height, None);

    // The rescan's own advances flow, behind the rows they imply.
    let mut fresh = project(&manager, &durable, &mut receiver, 2).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut fresh).await;
    assert_eq!(fresh[&wallet_id].core.synced_height, Some(1_000));
}

/// The same race with the advance already projected when the rewind
/// runs: by commit the rescan has climbed back past it, so the live
/// cursor no longer exposes it, and the superseded epoch does.
#[tokio::test]
async fn the_commit_drops_an_advance_a_rewind_overtook_after_the_rescan_climbs_past_it() {
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await;
    let mut projected = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(projected[&wallet_id].core.synced_height, Some(1_000));

    rewind(&manager, wallet_id, 100).await;
    engine_advance(&manager, wallet_id, 1_200).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut projected).await;
    assert_eq!(
        projected[&wallet_id].core.synced_height, None,
        "projected before the rewind: stripped although the live cursor is above it"
    );

    // The rescan's advance, in the next batch, is stored.
    let mut next = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut next).await;
    assert_eq!(next[&wallet_id].core.synced_height, Some(1_200));
}

/// The engine following a fork at `fork` after processing blocks up to
/// `processed`: the wallet is truncated under the manager's write lock.
async fn follow_fork(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    processed: u32,
    fork: u32,
) {
    use key_wallet_manager::WalletInterface;
    let mut wm = manager.write().await;
    wm.get_wallet_info_mut(&wallet_id)
        .expect("info")
        .core_wallet
        .metadata
        .last_processed_height = processed;
    WalletInterface::truncate_above(&mut *wm, fork).expect("the fork is followed");
}

/// A chain truncation lowers the cursor in memory like a rescan rewind.
/// Its `ChainTruncated` event reaches the adapter only after the advances
/// emitted before it, and projects to nothing (the persister does not
/// mirror it), so it cannot hold them back. Those advances, projected or
/// still queued, look current by height once the new branch has climbed
/// past them — yet storing one would put the durable cursor ahead of the
/// new branch's rows still in the channel, and a relaunch would skip them.
#[tokio::test]
async fn advances_from_before_a_chain_truncation_are_dropped_after_the_new_branch_climbs_past_them()
{
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await;
    let mut projected = project(&manager, &durable, &mut receiver, 1).await; // in a batch
    engine_advance(&manager, wallet_id, 1_001).await; // still queued
    follow_fork(&manager, wallet_id, 1_001, 999).await;
    engine_advance(&manager, wallet_id, 1_002).await; // the new branch climbs past both

    super::drop_watermarks_above_the_live_cursor(&manager, &mut projected).await;
    assert_eq!(
        projected[&wallet_id].core.synced_height, None,
        "projected before the truncation: stripped at commit"
    );
    let mut queued = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut queued).await;
    assert_eq!(
        queued[&wallet_id].core.synced_height, None,
        "queued before the truncation: dropped"
    );

    // The truncation itself, then the new branch's advance, which is stored.
    let mut fresh = project(&manager, &durable, &mut receiver, 2).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut fresh).await;
    assert_eq!(
        fresh[&wallet_id].core.synced_height,
        Some(1_002),
        "the new branch's advance flows"
    );
}

/// A wallet removed and registered again under the same id shares the
/// adapter with its predecessor, which can still hold that predecessor's
/// advances — queued, or already projected. While nothing holds the id
/// every one of them is dropped, at projection and at commit, and
/// counted off the retired barrier; the successor inherits what is still
/// queued, so those drop as stale and the projected ones fail the epoch
/// check at commit, even once the new scan has climbed above them — while
/// the successor's own advances flow (dashpay/platform#4302 review).
#[tokio::test]
async fn a_same_id_successor_drops_its_predecessors_queued_and_projected_advances() {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 700).await;
    let mut projected = project(&manager, &durable, &mut receiver, 1).await; // in a batch
    engine_advance(&manager, wallet_id, 1_000).await; // still queued
    engine_advance(&manager, wallet_id, 1_100).await; // still queued

    // Removed: the barrier is retired under the id.
    let (wallet, predecessor_generation) = {
        let (wallet, info) = manager
            .write()
            .await
            .remove_wallet(&wallet_id)
            .expect("remove");
        let generation = WalletInfoInterface::account_generation(&info);
        durable
            .retired()
            .insert(wallet_id, info.rewind_barrier.retire(generation));
        (wallet, generation)
    };
    assert_eq!(durable.retired()[&wallet_id].in_flight, 2);

    // While nothing holds the id: the projected advance is stripped at
    // commit, and a queued one is dropped at projection and counted off.
    super::drop_watermarks_above_the_live_cursor(&manager, &mut projected).await;
    assert_eq!(
        projected[&wallet_id].core.synced_height, None,
        "nothing may persist a cursor for a removed wallet"
    );
    let absent = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(absent[&wallet_id].core.synced_height, None);
    assert_eq!(
        durable.retired()[&wallet_id].in_flight,
        1,
        "the dropped advance no longer counts as queued"
    );

    // Registered again under the same id.
    let retired = durable.retired().remove(&wallet_id).expect("retired");
    let mut successor = PlatformWalletInfo {
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
        core_wallet: ManagedWalletInfo::from_wallet(&wallet, 0),
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
    };
    successor.rewind_barrier.inherit(retired);
    assert!(
        WalletInfoInterface::account_generation(&successor) > predecessor_generation,
        "a batch reconciled against the predecessor's accounts cannot match the successor"
    );
    assert_eq!(
        manager
            .write()
            .await
            .insert_wallet(wallet, successor)
            .expect("reinsert"),
        wallet_id
    );
    engine_advance(&manager, wallet_id, 1_200).await; // the successor's own scan

    let mut queued = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(
        queued[&wallet_id].core.synced_height, None,
        "the predecessor's last queued advance drops as stale"
    );
    super::drop_watermarks_above_the_live_cursor(&manager, &mut queued).await;
    let mut own = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut own).await;
    assert_eq!(
        own[&wallet_id].core.synced_height,
        Some(1_200),
        "the successor's own advance is not mistaken for a stale one"
    );
}

/// A store panicking mid-batch must not release the writer lock with the
/// lock's state behind reality: wallet A's accepted cursor is recorded,
/// and wallet B — whose outcome the panic left unknown — is faulted,
/// both before the panic propagates to the adapter's async `JoinError`
/// arm, so the next writer to take the lock already sees them
/// (dashpay/platform#4302 review).
#[test]
fn a_panicking_commit_records_accepted_cursors_and_faults_before_the_lock_is_released() {
    let (obs_tx, _obs_rx) = tokio::sync::mpsc::unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let a: WalletId = [1u8; 32];
    let b: WalletId = [2u8; 32];
    persister.panic_next(b);
    let watermark = |height| super::WalletBatch {
        core: CoreChangeSet {
            synced_height: Some(height),
            ..CoreChangeSet::default()
        },
        ..Default::default()
    };
    let mut batch = BTreeMap::new();
    batch.insert(
        a,
        super::WalletBatch {
            advance_epoch: Some(3),
            ..watermark(1_000)
        },
    );
    batch.insert(b, watermark(500));

    let mut fault = super::AdapterFaultState::default();
    let sync_fault = AtomicBool::new(false);
    let freeze_logged = AtomicBool::new(false);
    let mut settled = Vec::new();
    let mut cursors: BTreeMap<WalletId, super::DurableCursor> = BTreeMap::from([
        (a, super::DurableCursor::at(100)),
        (b, super::DurableCursor::at(100)),
    ]);
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        super::commit_batch_under_writer_lock(
            &persister,
            batch,
            2,
            &[a, b],
            &mut fault,
            &sync_fault,
            &freeze_logged,
            &mut settled,
            &mut cursors,
        )
    }));
    assert!(unwound.is_err(), "the panic still propagates");
    assert_eq!(
        cursors.get(&a),
        Some(&super::DurableCursor {
            height: 1_000,
            advance_epoch: Some(3),
        }),
        "A's accepted cursor is recorded with the epoch its advance was projected in"
    );
    assert_eq!(
        cursors.get(&b).map(|cursor| cursor.height),
        Some(100),
        "B's store never returned"
    );
    assert!(
        fault.is_faulted(&b),
        "B is faulted before the lock is released"
    );
    assert!(!fault.is_faulted(&a), "A settled");
    assert!(sync_fault.load(Ordering::Relaxed));
}

/// A backend whose `store` only buffers commits at a later `flush`, which
/// can still fail and drop the round. An accepted store there is not a
/// durable cursor, so the adapter records nothing for the next writer to
/// measure against (dashpay/platform#4302 review).
#[test]
fn a_buffering_backends_accepted_advance_is_not_recorded_as_durable() {
    let (obs_tx, _obs_rx) = tokio::sync::mpsc::unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    persister.buffered.store(true, Ordering::SeqCst);
    let a: WalletId = [1u8; 32];
    let mut batch = BTreeMap::new();
    batch.insert(
        a,
        super::WalletBatch {
            core: CoreChangeSet {
                synced_height: Some(1_000),
                ..CoreChangeSet::default()
            },
            advance_epoch: Some(3),
            ..Default::default()
        },
    );
    let mut fault = super::AdapterFaultState::default();
    let sync_fault = AtomicBool::new(false);
    let freeze_logged = AtomicBool::new(false);
    let mut settled = Vec::new();
    let mut cursors: BTreeMap<WalletId, super::DurableCursor> =
        BTreeMap::from([(a, super::DurableCursor::at(100))]);
    let diag = super::commit_batch_under_writer_lock(
        &persister,
        batch,
        1,
        &[a],
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut settled,
        &mut cursors,
    );
    assert_eq!(
        diag.persisted_by_wallet.get(&a).copied(),
        Some(1_000),
        "the store accepted the advance"
    );
    assert_eq!(
        cursors.get(&a),
        Some(&super::DurableCursor::at(100)),
        "an accepted store that is not a commit is not a durable cursor"
    );
}

/// A batch that holds a pre-rewind advance and then the rescan's first
/// one ends on the rescan's height: the newer epoch replaces the older
/// advance rather than max-merging with it, which would keep the higher,
/// pre-rewind height.
#[tokio::test]
async fn a_batch_spanning_a_rewind_keeps_the_rescans_height_not_the_higher_stale_one() {
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await;
    let first = receiver.try_recv().expect("pre-rewind advance");
    let mut batch = BTreeMap::new();
    super::project_event_into_batch(&manager, &durable, &first, &mut batch).await;

    rewind(&manager, wallet_id, 100).await;
    engine_advance(&manager, wallet_id, 400).await;
    let second = receiver.try_recv().expect("rescan advance");
    super::project_event_into_batch(&manager, &durable, &second, &mut batch).await;
    assert_eq!(batch[&wallet_id].core.synced_height, Some(400));

    super::drop_watermarks_above_the_live_cursor(&manager, &mut batch).await;
    assert_eq!(batch[&wallet_id].core.synced_height, Some(400));
}

/// A record-bearing (non-watermark) event: carries
/// `last_processed_height` but no `synced_height`, so it survives the
/// freeze untouched. Used both as a sentinel to prove loop progress and
/// to prove records still persist after the guard activates.
fn block_processed_event(wallet_id: WalletId, height: u32) -> WalletEvent {
    WalletEvent::BlockProcessed {
        wallet_id,
        height,
        chain_lock: None,
        inserted: vec![],
        updated: vec![],
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    }
}

/// (b) THE ROOT-CAUSE FIX: a burst far larger than the old bounded ring
/// (`DEFAULT_WALLET_EVENT_CAPACITY` == 1000) is delivered losslessly over
/// the unbounded persistence channel, so the fault latch never trips and
/// the durable watermark advances all the way to the tip of the
/// catch-up. On a bounded broadcast this burst would `Lagged` and freeze
/// the watermark forever.
#[tokio::test]
async fn lossless_burst_never_freezes_and_watermark_reaches_tip() {
    let manager = test_manager();
    const BURST: u32 = 3000; // >> the old broadcast ring (1000)
    let wallet_id = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    // Pre-buffer the whole burst; an unbounded mpsc cannot drop it.
    for h in 1..=BURST {
        emit_advance(&manager, &tx, wallet_id, h).await;
    }

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // Close the channel so the adapter drains the entire burst (across as
    // many batches as `ADAPTER_STORE_BATCH_LIMIT` requires) and exits.
    drop(tx);
    handle.await.unwrap();

    assert!(
        !sync_fault.load(Ordering::Relaxed),
        "a lossless burst must never raise the freeze signal"
    );

    let mut max_synced = 0u32;
    let mut any_store = false;
    while let Ok(observed) = obs_rx.try_recv() {
        any_store = true;
        assert_eq!(observed.wallet_id, wallet_id);
        assert!(
            !observed.rejected,
            "no store should be rejected on the happy path"
        );
        if let Some(h) = observed.synced_height {
            max_synced = max_synced.max(h);
        }
    }
    assert!(any_store, "the burst must have produced at least one store");
    assert_eq!(
        max_synced, BURST,
        "the durable watermark must advance to the tip across the whole catch-up"
    );
}

/// A cancelled adapter commits the backlog already in the channel before
/// exiting, instead of racing the token against `recv` and discarding
/// whatever the producer had already handed to the lossless channel.
///
/// The persister outlives the drain here, which is the `shutdown()` shape:
/// a joined shutdown holds the manager — and therefore the persister —
/// alive for as long as the drain it triggered. A dirty `Drop` gives no
/// such guarantee; see the `Drop` rustdoc on `PlatformWalletManager`.
#[tokio::test]
async fn cancellation_commits_the_events_already_buffered() {
    let manager = test_manager();
    let wallet_id = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    emit_advance(&manager, &tx, wallet_id, 41).await;
    emit_advance(&manager, &tx, wallet_id, 42).await;

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let cancel = CancellationToken::new();
    // Already cancelled when the loop starts: the shape a cancelled
    // manager leaves behind.
    cancel.cancel();

    run_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&persister),
        rx,
        Arc::new(AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        cancel,
    )
    .await;

    let observed = obs_rx
        .try_recv()
        .expect("a cancelled adapter must still commit the buffered backlog");
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(
        observed.synced_height,
        Some(42),
        "both buffered events belong to the same drain"
    );
    assert!(
        obs_rx.try_recv().is_err(),
        "the drain stops at the backlog it found, and never waits for more"
    );
    // Held to the end so the exit is the cancel path, not a closed channel.
    drop(tx);
}

/// A drain owns the persister until its whole backlog is committed, so a
/// chunk boundary is not a loss boundary.
///
/// A backlog larger than [`ADAPTER_STORE_BATCH_LIMIT`] is committed in
/// several chunks. Claiming the persister only after a chunk has folded
/// its events makes the first chunk's commit release the last strong
/// reference, and the next chunk then finds nothing to commit to — after
/// it has already taken its events off the lossless channel. The owner
/// releasing its `Arc` mid-drain (what `Drop` does) is exactly the
/// interleaving that exposes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_drain_holds_the_persister_until_its_backlog_is_committed() {
    let manager = test_manager();
    use std::time::{Duration, Instant};

    let wallet_id = insert_test_wallet(&manager).await;
    // One past the limit: the tail event cannot ride the first chunk.
    let backlog = ADAPTER_STORE_BATCH_LIMIT as u32 + 1;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    for height in 1..=backlog {
        emit_advance(&manager, &tx, wallet_id, height).await;
    }

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let (release, blocked) = persister.block_next();
    let probe = Arc::downgrade(&persister);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let handle = tokio::spawn(run_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&persister),
        rx,
        Arc::new(AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        cancel,
    ));

    // Park inside the first chunk's `store()`, then release the only
    // strong reference outside the adapter — the manager's own drop,
    // landing while the drain is under way.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "the first chunk's store must park before the drop below means anything"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(persister);
    drop(release);

    let first = obs_rx
        .recv()
        .await
        .expect("the first chunk of the backlog must commit");
    assert_eq!(
        first.synced_height,
        Some(ADAPTER_STORE_BATCH_LIMIT as u32),
        "the first chunk folds up to the batch limit"
    );
    let second = obs_rx.recv().await.expect(
        "the chunk after the first must still commit: a drain owns the \
             persister until its backlog is on disk",
    );
    assert_eq!(
        second.synced_height,
        Some(backlog),
        "the tail of the backlog must reach the store, not the warn log"
    );

    handle.await.unwrap();
    assert!(
        probe.upgrade().is_none(),
        "a finished drain must release the persister it claimed"
    );
    // Held to the end so the exit is the cancel path, not a closed channel.
    drop(tx);
}

/// (c) A rejected `store()` faults the wallet, and the very next
/// watermark-only event is stripped and dropped (not delivered).
#[tokio::test]
async fn rejected_store_freezes_wallet_and_strips_watermark() {
    let wallet_id = [9u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    persister.fail_next(wallet_id); // first store() for this wallet is rejected
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // 1) Record-bearing event whose store() is rejected → faults wallet.
    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let first = obs_rx
        .recv()
        .await
        .expect("rejected store still calls store()");
    assert!(first.rejected, "first store must be the forced rejection");
    assert_eq!(first.last_processed_height, Some(10));

    // 2) Watermark-only event → stripped, never delivered.
    tx.send(sync_height_event(wallet_id, 200)).unwrap();
    // 3) Sentinel proving the loop moved past the watermark.
    tx.send(block_processed_event(wallet_id, 20)).unwrap();

    let sentinel = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("the sentinel store must arrive rather than hanging the suite")
        .expect("sentinel store must arrive");
    assert_eq!(
        sentinel.last_processed_height,
        Some(20),
        "the sentinel (not the stripped watermark) is the next delivered store"
    );
    assert_eq!(sentinel.synced_height, None);
    assert!(
        obs_rx.try_recv().is_err(),
        "the watermark-only changeset must not have been delivered after the fault"
    );
    assert!(sync_fault.load(Ordering::Relaxed));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// (d) Record-bearing changesets keep persisting after the guard is
/// active — only the watermark is held back.
#[tokio::test]
async fn record_bearing_changesets_persist_after_guard_activates() {
    let wallet_id = [4u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    persister.fail_next(wallet_id); // activate the guard via a rejection
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // Trip the guard.
    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let _ = obs_rx.recv().await.expect("first (rejected) store");

    // A later record-bearing event must STILL be persisted.
    tx.send(block_processed_event(wallet_id, 30)).unwrap();
    let later = obs_rx
        .recv()
        .await
        .expect("post-guard record-bearing store must arrive");
    assert_eq!(
        later.last_processed_height,
        Some(30),
        "record-bearing changesets must still persist while the watermark is frozen"
    );
    assert_eq!(later.synced_height, None, "watermark stays frozen");
    assert!(!later.rejected, "second store must succeed");

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// (e) No startup race: an event emitted BEFORE the adapter task is
/// spawned (i.e. before it polls) is still delivered, because an
/// `mpsc::UnboundedReceiver` buffers messages sent before the first
/// `recv()` rather than dropping them (unlike a `broadcast::Receiver`,
/// which only sees messages sent after it subscribes). This is the exact
/// invariant the manager relies on.
#[tokio::test]
async fn events_emitted_before_task_poll_are_received() {
    let wallet_id = [3u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    // Emit BEFORE the task is spawned / polls.
    tx.send(block_processed_event(wallet_id, 77)).unwrap();

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    let observed = obs_rx
        .recv()
        .await
        .expect("a pre-spawn event must still be delivered");
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(observed.last_processed_height, Some(77));
    assert_eq!(observed.n_records, 0);
    assert!(
        !sync_fault.load(Ordering::Relaxed),
        "no fault expected on the happy path"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// (e) Events already buffered in the ring are folded into a SINGLE
/// `store()` per wallet, with the watermark taking the monotonic max.
///
/// This is the throughput property that keeps the ring from
/// overflowing in the first place: the adapter's cost is one
/// (JNI + Room) store per *batch*, not per event. Every event is
/// published before the task is spawned, so the first `recv()` sees
/// event 1 and the `try_recv()` drain folds in 2..=5 without ever
/// awaiting — making the batch boundary deterministic.
#[tokio::test]
async fn buffered_events_fold_into_one_store_per_wallet() {
    let manager = test_manager();
    let wallet_id = insert_test_wallet(&manager).await;
    // Comfortably larger than the burst, so nothing is dropped.
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    for h in 1..=5u32 {
        emit_advance(&manager, &tx, wallet_id, h).await;
    }

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        manager,
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    let observed = obs_rx.recv().await.expect("merged store must arrive");
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(
        observed.synced_height,
        Some(5),
        "folded watermark must be the monotonic max of the batch"
    );
    assert!(
        !sync_fault.load(Ordering::Relaxed),
        "a clean batch must not raise the fault signal"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();

    // Exactly one store for the whole burst — five events, one
    // round-trip. Drained after the task has exited so no further
    // store can still be in flight.
    assert!(
        obs_rx.try_recv().is_err(),
        "the buffered burst must collapse into a single store"
    );
}

/// (f) Folding is scoped per wallet: a batch carrying events for two
/// wallets produces one store each, correctly attributed. Merging
/// across wallets would mis-persist one wallet's rows under the
/// other's id.
#[tokio::test]
async fn batch_folds_per_wallet_not_across_wallets() {
    let manager = test_manager();
    let wallet_a = insert_test_wallet(&manager).await;
    let wallet_b = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    // Interleaved on purpose.
    emit_advance(&manager, &tx, wallet_a, 10).await;
    emit_advance(&manager, &tx, wallet_b, 20).await;
    emit_advance(&manager, &tx, wallet_a, 11).await;
    emit_advance(&manager, &tx, wallet_b, 21).await;

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        manager,
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    let mut heights: BTreeMap<WalletId, Option<u32>> = BTreeMap::new();
    for _ in 0..2 {
        let observed = obs_rx.recv().await.expect("both wallets must store");
        heights.insert(observed.wallet_id, observed.synced_height);
    }

    assert_eq!(heights.get(&wallet_a), Some(&Some(11)));
    assert_eq!(heights.get(&wallet_b), Some(&Some(21)));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
    assert!(
        obs_rx.try_recv().is_err(),
        "one store per wallet, not per event"
    );
}

/// (h) SAFETY INVARIANT under a commit-thread PANIC: a wallet whose
/// `store()` panicked must be frozen just as if the store had been
/// rejected, because its rows have an unknown fate.
///
/// This is a regression guard on the move to `spawn_blocking`. Before it,
/// a panic unwound the adapter task itself, which stopped every later
/// watermark advance by killing the writer outright. `spawn_blocking`
/// turns that into a recoverable `JoinError` — and merely logging it would
/// let the NEXT batch persist a higher `synced_height` for a wallet whose
/// earlier rows may never have landed, which is exactly the hole the
/// durable-watermark guard exists to close.
#[tokio::test]
async fn a_panicking_commit_freezes_the_batch_wallets() {
    let wallet_id = [0xEEu8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    persister.panic_next(wallet_id);
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // The store for this batch panics: no observation is emitted, and the
    // adapter must fault the wallet rather than carry on unaffected.
    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    // Bounded, so a regression fails the test instead of hanging it: with
    // the fault-on-panic path removed, `sync_fault` is simply never raised
    // and an unbounded spin would wedge CI with no diagnosis.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a panicked commit must raise the hard-fault signal");

    // The adapter must still be alive — the point of moving the commit off
    // the runtime is that one bad batch does not take the writer with it.
    assert!(
        !handle.is_finished(),
        "a panicked commit must not kill the adapter"
    );

    // A later watermark for the same wallet must not reach the store.
    tx.send(block_processed_event(wallet_id, 60)).unwrap();
    tx.send(sync_height_event(wallet_id, 900)).unwrap();

    let post = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("a faulted wallet must still persist its rows")
        .expect("the record-bearing event must still persist while faulted");
    assert_eq!(post.wallet_id, wallet_id);
    assert_eq!(
        post.synced_height, None,
        "a wallet whose commit panicked must not advance its durable watermark"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// (j) THE PRIMARY BEHAVIOUR OF THIS PR: a blocked `store()` must not park
/// the async runtime.
///
/// `store()` is synchronous and, for the SQLite backend, commits a real
/// transaction per call. Called inline on a tokio worker it held that
/// worker for the duration — a field restore showed one drain park the
/// runtime long enough for the metrics tick covering it to report a 1.4s
/// mean poll, with the durable watermark left hundreds of thousands of
/// blocks behind the chain tip.
///
/// Every other test in this module would still pass with `commit_batch`
/// moved back inline, because they only check persistence outcomes. This
/// one runs the adapter on a SINGLE worker, parks a `store()`, and requires
/// a spawned task to still get scheduled.
///
/// Deliberately built out of `std` primitives — a `std::mpsc` handoff and
/// `std::thread::sleep` on the test thread — rather than `tokio::time`.
/// The regression parks the runtime's only worker, and a tokio timer needs
/// that runtime to fire: an async timeout here hangs instead of failing,
/// which is worse than the bug it is meant to catch.
#[test]
fn a_blocked_store_does_not_park_the_runtime() {
    use std::sync::mpsc as std_mpsc;
    use std::time::{Duration, Instant};

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let wallet_id = [0x33u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let (release, blocked) = persister.block_next();
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();

    let handle = runtime.spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // Park the commit inside a synchronous `store()`.
    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "the store must actually park before the assertion below means anything"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // The discriminator: a SPAWNED task has to be scheduled on the
    // runtime's single worker. With the commit on `spawn_blocking` the
    // worker is free and this arrives at once; with it inline the worker is
    // sitting inside `store()` and this times out.
    let (sentinel_tx, sentinel_rx) = std_mpsc::channel();
    runtime.spawn(async move {
        let _ = sentinel_tx.send(());
    });
    sentinel_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("a blocked store must not hold the runtime's only worker");

    // Release, then let the drain finish so the adapter shuts down cleanly.
    drop(release);
    runtime.block_on(async {
        let observed = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
            .await
            .expect("the released store must complete")
            .expect("store observed");
        assert_eq!(observed.wallet_id, wallet_id);

        cancel.cancel();
        drop(tx);
        handle.await.unwrap();
    });
}

/// The adapter upgrades its weak persister reference for exactly the span
/// of a batch commit — the sole bound on the manager's synchronous release,
/// since a drop racing a commit reclaims the persister only when the parked
/// `store()` returns (issue #4133).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_in_flight_commit_holds_a_strong_persister_reference() {
    use std::time::{Duration, Instant};

    let wallet_id = [0x44u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let (release, blocked) = persister.block_next();
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    assert_eq!(
        Arc::strong_count(&persister),
        1,
        "an idle adapter must hold the persister weakly — only this test's \
             own reference may be strong"
    );

    // Park the commit inside `store()`, and wait until the park is in
    // effect so the count below is read during the commit, not before it.
    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "the store must actually park before the assertion below means anything"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        Arc::strong_count(&persister),
        2,
        "a commit in flight must hold the upgraded reference for the whole \
             of its store()"
    );

    drop(release);
    obs_rx
        .recv()
        .await
        .expect("the released store must complete");
    cancel.cancel();
    drop(tx);
    handle.await.unwrap();

    assert_eq!(
        Arc::strong_count(&persister),
        1,
        "the upgraded reference must be released with the finished commit"
    );
}

/// (i) A commit panic must punish exactly the wallets whose outcome it
/// left unknown — no more, no less.
///
/// `commit_batch` walks the batch serially (a `BTreeMap`, so in wallet-id
/// order), and a panic cuts it in two. A wallet whose `store()` already
/// returned is settled: its rows are on disk and its watermark is safe,
/// so freezing it would strip its `synced_height` for the rest of the
/// session over a sibling's bad batch. A wallet ordered AFTER the panic
/// is the opposite case — unwinding dropped its consumed changes before
/// `store()` was ever attempted, so nothing knows whether its rows
/// landed, and it must freeze or a later watermark advances past rows
/// that never existed.
///
/// Both halves are checked here, because they are guarded by the same
/// `batch_wallet_ids - settled` expression and a regression that faults
/// only the wallet that actually panicked satisfies neither.
///
/// Guards the fix for the first version of the panic handler, which
/// faulted every wallet in the drain.
#[tokio::test]
async fn a_panicking_commit_spares_the_wallets_it_already_stored() {
    let manager = test_manager();
    // `BTreeMap` order decides who is committed first, so the ids are
    // chosen to put the healthy wallet ahead of the panicking one.
    let healthy = insert_test_wallet(&manager).await;
    let doomed = insert_test_wallet(&manager).await;
    // Sorts after `doomed`, so the commit unwinds before it is reached.
    let unreached = insert_test_wallet(&manager).await;
    // `BTreeMap` order decides who is committed first: sort the random ids
    // so the roles keep that order.
    let (healthy, doomed, unreached) = {
        let mut ids = [healthy, doomed, unreached];
        ids.sort();
        (ids[0], ids[1], ids[2])
    };
    let (tx, rx) = unbounded_channel::<WalletEvent>();

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    persister.panic_next(doomed);
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // All three in one drain: `healthy` stores, `doomed` panics, and
    // `unreached` never gets its turn. Sent before any is observed so they
    // fold into a single batch.
    tx.send(block_processed_event(healthy, 10)).unwrap();
    tx.send(block_processed_event(doomed, 10)).unwrap();
    tx.send(block_processed_event(unreached, 10)).unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the panicked commit must raise the hard-fault signal");

    // Drain what the panicking batch managed to observe.
    while obs_rx.try_recv().is_ok() {}

    // The healthy wallet's watermark must still advance: its store
    // returned, so its rows are accounted for.
    emit_advance(&manager, &tx, healthy, 900).await;
    // Bounded: on a regression the healthy wallet is frozen, its
    // watermark-only changeset collapses to nothing, and no store is
    // observed at all — an unbounded `recv` would hang CI instead of
    // reporting which invariant broke.
    let after_healthy = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("a wallet whose store completed must still be storable")
        .expect("healthy wallet still stores");
    assert_eq!(after_healthy.wallet_id, healthy);
    assert_eq!(
        after_healthy.synced_height,
        Some(900),
        "a wallet whose store completed must not be frozen by a sibling's panic"
    );

    // The wallet whose store panicked must be frozen.
    tx.send(block_processed_event(doomed, 60)).unwrap();
    emit_advance(&manager, &tx, doomed, 900).await;
    let after_doomed = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("a faulted wallet must still persist its rows")
        .expect("doomed wallet still persists rows");
    assert_eq!(after_doomed.wallet_id, doomed);
    assert_eq!(
        after_doomed.synced_height, None,
        "the wallet whose commit panicked must not advance its watermark"
    );

    // The wallet the commit never reached must be frozen too: its changes
    // went down with the unwind without a `store()` ever being attempted,
    // so its rows are exactly as unaccounted-for as the panicking
    // wallet's. A handler that faults only the direct casualty leaves this
    // one free to advance past rows that never landed.
    tx.send(block_processed_event(unreached, 60)).unwrap();
    emit_advance(&manager, &tx, unreached, 900).await;
    let after_unreached = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("a faulted wallet must still persist its rows")
        .expect("unreached wallet still persists rows");
    assert_eq!(after_unreached.wallet_id, unreached);
    assert_eq!(
        after_unreached.synced_height, None,
        "a wallet the panicking commit never reached must not advance its watermark"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// (g) SAFETY INVARIANT under a fault: once the per-wallet fault latch is
/// set (here by a rejected `store()`), no later changeset for that wallet
/// may advance the durable `synced_height` — whether the watermark arrives
/// standalone or folded together with a record. The freeze is applied
/// after the fold, so a `synced_height` that entered via `Merge` is
/// stripped just like a standalone one; otherwise folding would smuggle
/// the watermark past the guard (durable watermark outrunning the rows
/// it implies).
#[tokio::test]
async fn watermark_is_still_stripped_after_a_fault() {
    let wallet_id = [9u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    // Fault the wallet via a rejected store — the trigger with a known
    // outcome. The other one, a commit panic, is covered by
    // `a_panicking_commit_freezes_the_batch_wallets`.
    persister.fail_next(wallet_id);
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // Trip the fault and wait until it has latched.
    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let _ = obs_rx.recv().await.expect("first (rejected) store");
    while !sync_fault.load(Ordering::Relaxed) {
        tokio::task::yield_now().await;
    }

    // A record-bearing event and a watermark event, evaluated under the
    // fault. Whether they fold into one changeset or arrive as two, the
    // durable watermark must never be persisted while faulted, and the
    // record must still land. Await the record-bearing store *before*
    // cancelling so the cancel can't race ahead of processing it.
    tx.send(block_processed_event(wallet_id, 60)).unwrap();
    tx.send(sync_height_event(wallet_id, 900)).unwrap();

    let post = obs_rx
        .recv()
        .await
        .expect("the record-bearing event must still persist while faulted");
    assert_eq!(post.wallet_id, wallet_id);
    assert_eq!(
        post.synced_height, None,
        "no store may carry a synced_height once the wallet is faulted"
    );
    assert_eq!(
        post.last_processed_height,
        Some(60),
        "record-bearing fields must survive the freeze"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();

    // Any further store (if the watermark arrived unfolded) must also have
    // been stripped — never a bare advancing watermark.
    while let Ok(observed) = obs_rx.try_recv() {
        assert_eq!(
            observed.synced_height, None,
            "no store may carry a synced_height once the wallet is faulted"
        );
    }
}

/// Mined height every block-context sweep event in this module carries.
const WINNER_HEIGHT: u32 = 700;

/// A `TransactionsSwept` event for a helper below.
fn swept_event(wallet_id: WalletId, txid_byte: u8, superseded_by_byte: u8) -> WalletEvent {
    WalletEvent::TransactionsSwept {
        wallet_id,
        txids: vec![dashcore::Txid::from_byte_array([txid_byte; 32])],
        superseded_by: dashcore::Txid::from_byte_array([superseded_by_byte; 32]),
        winner_block: Some(BlockInfo::new(WINNER_HEIGHT, BlockHash::all_zeros(), 0)),
        released_outpoints: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}

/// dashpay/platform#4406 (finding 2): sweeps reach an FFI host only
/// through the persistence extension's size-negotiated sweep slot, so a
/// persister predating it processes the rest of the round and returns
/// success without ever seeing `core.sweeps`. A `store()` that comes
/// back `Ok` therefore proves nothing about whether a swept loser's
/// row was actually removed unless the persister has separately
/// attested `CORE_SWEEP_REMOVAL`. A persister that never declares it
/// (the probe's default) must be treated exactly like a rejection when
/// a round carries a sweep — even though, unlike the rejection tests
/// above, the probe's own `store()` call reports success.
#[tokio::test]
async fn sweep_without_declared_capability_freezes_the_wallet_despite_a_successful_store() {
    let wallet_id = [21u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    // No capabilities declared — the pre-`CORE_SWEEP_REMOVAL` shape.
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    tx.send(swept_event(wallet_id, 0x51, 0x52)).unwrap();
    let first = obs_rx
        .recv()
        .await
        .expect("the round is still handed to store()");
    assert!(
        !first.rejected,
        "the probe's own store() must succeed — the gate lives in the \
             adapter, not in a persister that has no idea sweeps exist"
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect(
        "the fail-closed guard must trip for an undeclared sweep even \
             though store() itself reported success",
    );

    // A later watermark-only event must be stripped just like it would
    // be after a real store() rejection.
    tx.send(sync_height_event(wallet_id, 500)).unwrap();
    tx.send(block_processed_event(wallet_id, 40)).unwrap();
    let sentinel = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("the sentinel store must arrive rather than hanging the suite")
        .expect("sentinel store must arrive");
    assert_eq!(sentinel.last_processed_height, Some(40));
    assert_eq!(
        sentinel.synced_height, None,
        "the watermark must stay frozen: a removal must never be \
             reported durable to a backend that never attested it can apply it"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// The coalesced shape of the same gap, which is the one that actually
/// loses data. The adapter folds whatever is buffered, so a sweep and a
/// following watermark advance arrive in ONE changeset — and
/// `synced_height` sits in the unchanged prefix a pre-sweep persister
/// does read and commit.
///
/// Faulting after `store()` returns cannot retract a watermark the
/// backend has already made durable: on the next launch the wallet
/// believes those blocks are scanned, never re-matches them, and the
/// removal that round carried is lost for good. So the height has to be
/// stripped before the changeset is handed over, not after.
#[tokio::test]
async fn a_coalesced_sweep_and_watermark_never_commits_the_height() {
    let wallet_id = [23u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    // Buffered before the adapter starts, so both events are guaranteed
    // to land in the same drain rather than racing it.
    tx.send(swept_event(wallet_id, 0x61, 0x62)).unwrap();
    tx.send(sync_height_event(wallet_id, 900)).unwrap();

    let (obs_tx, mut obs_rx) = unbounded_channel();
    // No capabilities declared — the pre-`CORE_SWEEP_REMOVAL` shape.
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    // Bounded like the neighbouring capability tests below: both the
    // adapter and `ProbePersister` hold their own sender, so a
    // regression that stops the folded round from reaching `store()`
    // would otherwise hang this test instead of failing its assertion.
    let observed = tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("the folded round reaches store() within the timeout")
        .expect("the folded round reaches store()");
    assert_eq!(
        observed.synced_height, None,
        "an unattested persister must never be handed the watermark of a \
             round whose removal it cannot apply"
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the fail-closed guard must still trip for the folded round");

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// The positive case for the same gate: a persister that attests
/// `CORE_SWEEP_REMOVAL` is trusted normally, and the watermark keeps
/// advancing through a sweep-bearing round exactly as it would through
/// any other.
#[tokio::test]
async fn sweep_with_declared_capability_does_not_freeze() {
    let manager = test_manager();
    let wallet_id = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::CORE_SWEEP_REMOVAL,
    ));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        crate::changeset::DurableCursors::default(),
        cancel.clone(),
    ));

    tx.send(swept_event(wallet_id, 0x61, 0x62)).unwrap();
    // A watermark-bearing event right behind it, folded or not — either
    // way it must reach the store untouched while the capability holds.
    emit_advance(&manager, &tx, wallet_id, 700).await;

    let mut last_synced = None;
    // Drain until a store carries the watermark. Each receive is bounded:
    // the adapter and the probe both hold the sender alive, so a plain
    // `recv()` would never report the channel quiet — a regression that
    // stops the watermark would hang here until the suite's own timeout
    // instead of failing on the assertion below.
    for _ in 0..10 {
        match tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv()).await {
            Ok(Some(observed)) => {
                assert!(!observed.rejected);
                if let Some(h) = observed.synced_height {
                    last_synced = Some(h);
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    assert_eq!(
        last_synced,
        Some(700),
        "the watermark must advance normally once the backend attests \
             CORE_SWEEP_REMOVAL"
    );
    assert!(
        !sync_fault.load(Ordering::Relaxed),
        "an attested backend must never trip the fail-closed guard"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// End-to-end restore-scan shape through the real adapter loop: a
/// `BlockProcessed` event whose inserted record is an asset-lock tx
/// filed under a funding account must (a) repopulate the wallet's
/// in-memory `tracked_asset_locks` and (b) carry the reconstructed
/// row to the persister in the same `store()` as the core record.
/// This is the path that rebuilds the host's persisted asset-lock
/// mirror after a wipe & recover.
#[tokio::test]
async fn block_processed_asset_lock_record_reconstructs_and_persists() {
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use tokio::sync::Notify;

    use super::spawn_wallet_event_adapter;
    use crate::test_support::{
        funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::tracked::AssetLockStatus;
    use crate::wallet::persister::WalletPersister;

    // A wallet whose identity-registration funding account has a
    // real address pool, plus an asset-lock tx whose credit output
    // pays into it (built by the production builder).
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn crate::changeset::PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );
    let (tx, _path) = asset_lock_manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("build asset lock");

    // The record a restore scan would file under the funding account.
    let record = TransactionRecord::new(
        tx.clone(),
        AccountType::IdentityRegistration,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            4321,
            dashcore::BlockHash::all_zeros(),
            1_650_000_000,
        )),
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        vec![],
        vec![],
        0,
    );

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let (event_tx, event_rx) = unbounded_channel();
    let cancel = CancellationToken::new();
    let sync_fault = Arc::new(AtomicBool::new(false));
    let handle = spawn_wallet_event_adapter(
        Arc::clone(&wallet_manager),
        Arc::downgrade(&persister),
        event_rx,
        Arc::clone(&sync_fault),
        cancel.clone(),
    );

    event_tx
        .send(WalletEvent::BlockProcessed {
            wallet_id,
            height: 4321,
            chain_lock: None,
            inserted: vec![record],
            updated: vec![],
            matured: vec![],
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: vec![],
            locked_outpoints: vec![],
        })
        .expect("send event");

    let observed = obs_rx.recv().await.expect("adapter must store the batch");
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(observed.n_records, 1, "the core record must persist");
    assert_eq!(
        observed.n_asset_locks, 1,
        "the reconstructed asset-lock row must ride the same store()"
    );

    let out_point = dashcore::OutPoint::new(tx.txid(), 0);
    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("reconstructed in-memory entry");
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(lock.amount, 1_000_000);
    }

    cancel.cancel();
    handle.await.expect("adapter task joins");
}

/// The `TransactionsSwept` arm end to end: a sweep naming a tracked
/// lock's funding tx must drop the in-memory entry and carry the
/// tombstone to the persister through the same `removed` channel a
/// rejected-at-broadcast `Built` row uses. A swept funding tx can
/// never confirm, so without this the entry is a zombie
/// `resume_asset_lock` re-broadcasts and waits on without bound, and
/// every store mirrors it forever.
#[tokio::test]
async fn transactions_swept_removes_the_tracked_asset_lock_it_funded() {
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use tokio::sync::Notify;

    use super::spawn_wallet_event_adapter;
    use crate::test_support::{
        funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::persister::WalletPersister;

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn crate::changeset::PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );
    let (tx, _path) = asset_lock_manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("build asset lock");

    let record = TransactionRecord::new(
        tx.clone(),
        AccountType::IdentityRegistration,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            4321,
            dashcore::BlockHash::all_zeros(),
            1_650_000_000,
        )),
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        vec![],
        vec![],
        0,
    );

    let (obs_tx, mut obs_rx) = unbounded_channel();
    // Attested for sweeps AND payments — a fully capable backend. Only
    // the sweep half matters to this test's assertions; the payments bit
    // keeps the fixture from silently withholding a sent-payment verdict
    // if this event ever carries one.
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::CORE_SWEEP_REMOVAL
            .union(crate::changeset::PersistenceCapabilities::DASHPAY_PAYMENTS)
            .union(crate::changeset::PersistenceCapabilities::ATOMIC_CHANGESETS),
    ));
    let (event_tx, event_rx) = unbounded_channel();
    let cancel = CancellationToken::new();
    let sync_fault = Arc::new(AtomicBool::new(false));
    let handle = spawn_wallet_event_adapter(
        Arc::clone(&wallet_manager),
        Arc::downgrade(&persister),
        event_rx,
        Arc::clone(&sync_fault),
        cancel.clone(),
    );

    // Track the lock the same way a restore scan would.
    event_tx
        .send(WalletEvent::BlockProcessed {
            wallet_id,
            height: 4321,
            chain_lock: None,
            inserted: vec![record],
            updated: vec![],
            matured: vec![],
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: vec![],
            locked_outpoints: vec![],
        })
        .expect("send reconstruction event");
    let observed = obs_rx.recv().await.expect("reconstruction store");
    assert_eq!(observed.n_asset_locks, 1, "sanity: the entry is tracked");

    // The funding tx is swept.
    event_tx
        .send(WalletEvent::TransactionsSwept {
            wallet_id,
            txids: vec![tx.txid()],
            superseded_by: dashcore::Txid::from_byte_array([0x77; 32]),
            winner_block: Some(BlockInfo::new(WINNER_HEIGHT, BlockHash::all_zeros(), 0)),
            released_outpoints: vec![],
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
        })
        .expect("send sweep event");

    let observed = obs_rx.recv().await.expect("sweep store");
    assert_eq!(
        observed.n_asset_locks_removed, 1,
        "the dead lock's tombstone must ride the sweep's own store()"
    );

    let out_point = dashcore::OutPoint::new(tx.txid(), 0);
    {
        let wm = wallet_manager.read().await;
        assert!(
            !wm.get_wallet_info(&wallet_id)
                .expect("wallet")
                .tracked_asset_locks
                .contains_key(&out_point),
            "the in-memory entry must not outlive its swept funding tx"
        );
    }

    cancel.cancel();
    handle.await.expect("adapter task joins");
}

/// The coalesced sweep-then-chainlocked-reinstatement fold, driven
/// through the REAL producers rather than hand-built changesets: the
/// sweep arm removes the tracked entry and emits its tombstone, the
/// reinstating chainlocked record re-inserts through reconstruction at
/// a non-Consumed status, and folding the two — exactly what the
/// adapter's batched drain does — must cancel the tombstone. Before
/// `AssetLockChangeSet::merge` learned that, the merged changeset
/// carried both, and SQLite (upserts before removals) deleted the row
/// it had just reinstated while the in-memory wallet kept it: the
/// durable tracked lock vanished across a restart even though its
/// funding transaction survived.
#[tokio::test]
async fn a_reinstating_reconstruction_folded_after_a_sweep_cancels_its_tombstone() {
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use tokio::sync::Notify;

    use crate::changeset::merge::Merge as _;
    use crate::test_support::{
        funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::sync::reconstruction;
    use crate::wallet::asset_lock::tracked::AssetLockStatus;
    use crate::wallet::persister::WalletPersister;

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn crate::changeset::PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );
    let (tx, _path) = asset_lock_manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("build asset lock");
    let record = TransactionRecord::new(
        tx.clone(),
        AccountType::IdentityRegistration,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            4321,
            dashcore::BlockHash::all_zeros(),
            1_650_000_000,
        )),
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        vec![],
        vec![],
        0,
    );
    let out_point = dashcore::OutPoint::new(tx.txid(), 0);

    // Track the lock the way a restore scan would.
    let tracked =
        reconstruction::reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record])
            .await;
    assert_eq!(tracked.asset_locks.len(), 1, "sanity: the entry is tracked");

    // The sweep's own changeset, then the reinstating record's — the
    // two events a single folded drain can carry back to back.
    let mut folded = reconstruction::remove_tracked_asset_locks_for_swept(
        &wallet_manager,
        &wallet_id,
        &[tx.txid()],
    )
    .await;
    assert!(
        folded.removed.contains(&out_point),
        "sanity: the sweep produced the tombstone"
    );
    let reinstated =
        reconstruction::reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record])
            .await;
    let reinstated_entry = reinstated
        .asset_locks
        .get(&out_point)
        .expect("reconstruction must re-insert the entry the sweep removed");
    assert_ne!(
        reinstated_entry.status,
        AssetLockStatus::Consumed,
        "sanity: the load-bearing premise — a reinstating reconstruction is non-Consumed"
    );
    folded.merge(reinstated);

    assert!(
        folded.removed.is_empty(),
        "the reinstating upsert must cancel the folded sweep tombstone"
    );
    assert!(
        folded.asset_locks.contains_key(&out_point),
        "and the reinstated entry rides the store round"
    );
}

/// The `ChainLockProcessed` arm end to end: a lock the scan
/// reconstructed at a pre-finality status (its block wasn't
/// chain-locked yet — the restore-scan norm) upgrades to
/// `RecoveredFromChain` + chain proof when the chainlock
/// promotion names its txid, in the same session, with the
/// upgraded row riding the drained batch to the store. Before the
/// arm existed, the promotion surfaced only as metadata and the
/// entry stayed pre-finality until an app restart re-emitted its
/// record.
#[tokio::test]
async fn chain_lock_processed_event_upgrades_reconstructed_lock() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::transaction_router::TransactionType;
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use tokio::sync::Notify;

    use super::spawn_wallet_event_adapter;
    use crate::test_support::{
        funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::tracked::AssetLockStatus;
    use crate::wallet::persister::WalletPersister;

    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(
        dash_sdk::SdkBuilder::new_mock()
            .with_network(dashcore::Network::Testnet)
            .build()
            .expect("mock sdk"),
    );
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn crate::changeset::PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );
    let (tx, _path) = asset_lock_manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("build asset lock");

    let record_with = |context: TransactionContext| {
        TransactionRecord::new(
            tx.clone(),
            AccountType::IdentityRegistration,
            context,
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            vec![],
            vec![],
            0,
        )
    };

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let (event_tx, event_rx) = unbounded_channel();
    let cancel = CancellationToken::new();
    let sync_fault = Arc::new(AtomicBool::new(false));
    let handle = spawn_wallet_event_adapter(
        Arc::clone(&wallet_manager),
        Arc::downgrade(&persister),
        event_rx,
        Arc::clone(&sync_fault),
        cancel.clone(),
    );

    // Scan sighting in a not-yet-chain-locked block → tracked at
    // the pre-finality Broadcast status, no proof.
    event_tx
        .send(WalletEvent::BlockProcessed {
            wallet_id,
            height: 4321,
            chain_lock: None,
            inserted: vec![record_with(TransactionContext::InBlock(BlockInfo::new(
                4321,
                dashcore::BlockHash::all_zeros(),
                1_650_000_000,
            )))],
            updated: vec![],
            matured: vec![],
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: vec![],
            locked_outpoints: vec![],
        })
        .expect("send block event");
    let observed = obs_rx.recv().await.expect("first batch stored");
    assert_eq!(observed.n_asset_locks, 1, "pre-finality reconstruction");

    let out_point = dashcore::OutPoint::new(tx.txid(), 0);
    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("tracked entry");
        assert_eq!(lock.status, AssetLockStatus::Broadcast);
        assert!(lock.proof.is_none());
    }

    // The chainlock promotion names the txid under its funding
    // account. No record accompanies it — under the default
    // `keep-finalized-transactions=OFF` feature the promotion
    // evicted it, which is exactly why the arm must not need one.
    event_tx
        .send(WalletEvent::ChainLockProcessed {
            wallet_id,
            chain_lock: ChainLock::dummy(4321),
            locked_transactions: BTreeMap::from([(
                AccountType::IdentityRegistration,
                vec![tx.txid()],
            )]),
        })
        .expect("send chainlock event");

    let observed = obs_rx.recv().await.expect("second batch stored");
    assert_eq!(
        observed.n_asset_locks, 1,
        "the upgraded row must ride the chainlock drain"
    );
    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&out_point)
            .expect("tracked entry");
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert!(lock.proof.is_some(), "chain proof attached");
    }

    cancel.cancel();
    handle.await.expect("adapter task joins");
}

/// A drain whose only payload is reconstructed asset-lock rows (no
/// core rows at all) must still reach the store — the empty-skip
/// predicate considers both sub-changesets.
#[test]
fn asset_locks_only_batch_reaches_store() {
    use dashcore::OutPoint;
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

    use crate::changeset::changeset::AssetLockEntry;
    use crate::wallet::asset_lock::tracked::AssetLockStatus;

    let wallet_id = [3u8; 32];
    let out_point = OutPoint::new(dashcore::Txid::all_zeros(), 0);
    let mut asset_locks = super::AssetLockChangeSet::default();
    asset_locks.asset_locks.insert(
        out_point,
        AssetLockEntry {
            operation_id: None,
            shielded_recipient: None,
            identity_recipient: None,
            out_point,
            transaction: dashcore::Transaction {
                version: 3,
                lock_time: 0,
                input: vec![],
                output: vec![],
                special_transaction_payload: None,
            },
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount_duffs: 1,
            status: AssetLockStatus::RecoveredFromChain,
            proof: None,
        },
    );

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut batch = BTreeMap::new();
    batch.insert(
        wallet_id,
        super::WalletBatch {
            core: CoreChangeSet::default(),
            asset_locks,
            payments: super::PaymentOverlay::default(),
            advance_epoch: None,
        },
    );
    commit_batch(
        &persister,
        batch,
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    let observed = obs_rx
        .try_recv()
        .expect("an asset-locks-only batch must not be skipped");
    assert_eq!(observed.n_asset_locks, 1);
    assert!(!observed.rejected);
}

// ── Batch-diagnostic reporting ──
//
// The per-drain `wallet-event batch: ...` line is read off a mainnet
// tester's logcat to answer "is the durable watermark advancing?", so what
// it reports is a tested property, not a comment.
//
// The invariant these lock down: `core.synced_height` folds into
// `synced_height_persisted` only AFTER `persister.store(...)` accepts.
// Folding it before the call would make a rejected store log
// `synced_height_persisted=Some(h)` in the very same drain that faulted the
// wallet *because* height `h`'s rows were not accepted — an internally
// contradictory trace that points a diagnosis at the wrong subsystem.
//
// These drive the real `commit_batch` (the production commit path,
// including the fail-closed guard) so the assertions cover the shipped
// code, not a restatement of it.

use super::{commit_batch, AssetLockChangeSet, BatchDiagnostics, SweepBatch, WalletBatch};

/// A changeset that both proposes a watermark and carries a record-bearing
/// field, so it survives `is_empty_no_records()` and actually reaches
/// `store()`.
fn watermark_with_rows(synced: u32, processed: u32) -> CoreChangeSet {
    CoreChangeSet {
        synced_height: Some(synced),
        last_processed_height: Some(processed),
        ..CoreChangeSet::default()
    }
}

fn one_wallet_batch(wallet_id: WalletId, core: CoreChangeSet) -> BTreeMap<WalletId, WalletBatch> {
    let mut batch = BTreeMap::new();
    batch.insert(
        wallet_id,
        WalletBatch {
            core,
            asset_locks: AssetLockChangeSet::default(),
            payments: super::PaymentOverlay::default(),
            advance_epoch: None,
        },
    );
    batch
}

/// The overlay half of [`one_verdict`], on its own — what a round's
/// `dashpay_payments_overlay` must look like.
fn one_verdict_overlay(status: crate::wallet::identity::PaymentStatus) -> super::PaymentOverlay {
    use crate::wallet::identity::PaymentEntry;
    let mut entry = PaymentEntry::new_sent(Identifier::from([0xBB; 32]), 50_000, None);
    entry.status = status;
    super::PaymentOverlay::from([(
        Identifier::from([0xAA; 32]),
        BTreeMap::from([("deadbeef".to_string(), entry)]),
    )])
}

/// A persister that attests `DASHPAY_PAYMENTS` gets the verdict on the
/// same round as everything else the drain folded.
#[test]
fn a_verdict_reaches_a_persister_that_attests_dashpay_payments() {
    use crate::wallet::identity::PaymentStatus;
    let wallet_id = [0x31u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::DASHPAY_PAYMENTS,
    );
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut batch = BTreeMap::new();
    batch.insert(
        wallet_id,
        WalletBatch {
            core: watermark_with_rows(700, 700),
            asset_locks: AssetLockChangeSet::default(),
            payments: one_verdict_overlay(PaymentStatus::Failed),
            advance_epoch: None,
        },
    );
    let diag = commit_batch(
        &persister,
        batch,
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    let observed = obs_rx.try_recv().expect("the round reaches store()");
    assert_eq!(
        observed.dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Failed)),
        "the verdict must ride the same store() as the rows that justify it"
    );
    assert_eq!(
        observed.dashpay_identity_payments, None,
        "and NOTHING else about the identity: a whole snapshot captured before \
             the manager lock was released would erase a concurrently persisted \
             payment when it landed (dashpay/platform#4651)"
    );
    assert_eq!(diag.persisted, Some(700));
    assert_eq!(diag.faulted, 0, "a payments-capable host is not a fault");
}

/// A persister that never attested `DASHPAY_PAYMENTS` cannot apply the
/// overlay, so handing it one would let the round return `Ok` while the
/// verdict was silently dropped. Withhold it instead — and unlike a
/// withheld sweep this does NOT freeze the watermark: the verdict is
/// derived state a later host re-derives, whereas a dropped removal has
/// no recovery.
#[test]
fn a_verdict_is_withheld_from_a_persister_without_dashpay_payments() {
    use crate::wallet::identity::PaymentStatus;
    let wallet_id = [0x32u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    // No capabilities declared — the payments-blind host.
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut batch = BTreeMap::new();
    batch.insert(
        wallet_id,
        WalletBatch {
            core: watermark_with_rows(700, 700),
            asset_locks: AssetLockChangeSet::default(),
            payments: one_verdict_overlay(PaymentStatus::Failed),
            advance_epoch: None,
        },
    );
    let diag = commit_batch(
        &persister,
        batch,
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    let observed = obs_rx.try_recv().expect("the rest of the round still runs");
    assert_eq!(
        observed.dashpay_payments, None,
        "a payments-blind persister must never be handed an overlay"
    );
    assert_eq!(
        observed.dashpay_identity_payments, None,
        "the overlay is the verdict's only carrier, so the gate covers all of \
             it — nothing smuggles a verdict past DASHPAY_PAYMENTS"
    );
    assert_eq!(
        diag.persisted,
        Some(700),
        "the rest of the round is unaffected — only the overlay is withheld"
    );
    assert_eq!(diag.frozen, None, "a withheld verdict does not freeze");
    assert_eq!(diag.faulted, 0);
    assert!(!sync_fault.load(Ordering::Relaxed));
}

/// A round whose ONLY content is a verdict the capability gate withholds
/// has nothing left to persist, so it must skip the store round-trip
/// entirely rather than send an empty changeset.
#[test]
fn a_withheld_verdict_alone_never_reaches_the_store() {
    use crate::wallet::identity::PaymentStatus;
    let wallet_id = [0x33u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut batch = BTreeMap::new();
    batch.insert(
        wallet_id,
        WalletBatch {
            core: CoreChangeSet::default(),
            asset_locks: AssetLockChangeSet::default(),
            payments: one_verdict_overlay(PaymentStatus::Failed),
            advance_epoch: None,
        },
    );
    commit_batch(
        &persister,
        batch,
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );
    assert!(
        obs_rx.try_recv().is_err(),
        "nothing left to persist must not reach store()"
    );
}

/// The mirror of the case above: a verdict is the ONLY thing a round
/// carries when the wallet's other projections are empty — a
/// `TransactionInstantLocked` for an already chain-locked txid projects
/// no core rows at all. That round must still reach the store, or the
/// verdict is lost with no event left to re-derive it from.
#[test]
fn a_verdict_alone_still_reaches_a_capable_store() {
    use crate::wallet::identity::PaymentStatus;
    let wallet_id = [0x34u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::DASHPAY_PAYMENTS,
    );
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut batch = BTreeMap::new();
    batch.insert(
        wallet_id,
        WalletBatch {
            core: CoreChangeSet::default(),
            asset_locks: AssetLockChangeSet::default(),
            payments: one_verdict_overlay(PaymentStatus::Confirmed),
            advance_epoch: None,
        },
    );
    commit_batch(
        &persister,
        batch,
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );
    let observed = obs_rx
        .try_recv()
        .expect("a verdict-only round must still be stored");
    assert_eq!(
        observed.dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Confirmed))
    );
    assert_eq!(observed.dashpay_identity_payments, None);
}

/// The sweep guard strips the height BEFORE the store sees it, so a
/// backend that never attested `CORE_SWEEP_REMOVAL` and returns `Ok`
/// must report the height as FROZEN, not rejected: `rejected` would
/// send an operator to a persister that in fact accepted the round,
/// when the missing piece is the host's sweep capability.
#[test]
fn undeclared_sweep_capability_reports_the_watermark_as_frozen_not_rejected() {
    let wallet_id = [9u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    // No capabilities declared, store() succeeds.
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut core = watermark_with_rows(600, 600);
    core.sweeps = vec![SweepBatch {
        txids: vec![dashcore::Txid::from_byte_array([0x61; 32])],
        superseded_by: dashcore::Txid::from_byte_array([0x62; 32]),
        winner_mined_height: Some(590),
        released_outpoints: vec![],
    }];
    let diag = commit_batch(
        &persister,
        one_wallet_batch(wallet_id, core),
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    let observed = obs_rx.try_recv().expect("the round still reaches store()");
    assert!(!observed.rejected, "the probe's own store() succeeds");
    assert_eq!(
        observed.synced_height, None,
        "the guard stripped the height before the store saw it"
    );
    assert_eq!(diag.persisted, None);
    assert_eq!(
        diag.frozen,
        Some(600),
        "a height the adapter withheld is reported under `frozen`"
    );
    assert_eq!(
        diag.rejected, None,
        "…and never as rejected: the store did not reject anything"
    );
    assert_eq!(diag.faulted, 1);
    assert!(sync_fault.load(Ordering::Relaxed));
    let line = diag.to_string();
    assert!(line.contains("synced_height_frozen=Some(600)"), "{line}");
    assert!(line.contains("synced_height_rejected=None"), "{line}");
}

/// Baseline: a height the store ACCEPTED is the one case that may be
/// reported as persisted.
#[test]
fn accepted_store_reports_the_watermark_as_persisted() {
    let wallet_id = [1u8; 32];
    let (obs_tx, _obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let diag = commit_batch(
        &persister,
        one_wallet_batch(wallet_id, watermark_with_rows(500, 500)),
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    assert_eq!(diag.persisted, Some(500));
    assert_eq!(diag.frozen, None);
    assert_eq!(diag.rejected, None);
    assert_eq!(diag.faulted, 0);
    assert!(!sync_fault.load(Ordering::Relaxed));
    assert!(diag
        .to_string()
        .contains("synced_height_persisted=Some(500)"));
}

/// Invariant: a REJECTED `store()` must never be
/// reported as persisted.
#[test]
fn rejected_store_is_not_reported_as_persisted() {
    let wallet_id = [9u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    persister.fail_next(wallet_id);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let diag = commit_batch(
        &persister,
        one_wallet_batch(wallet_id, watermark_with_rows(500, 500)),
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    // The height was genuinely offered to the store...
    let observed = obs_rx.try_recv().expect("the rejected store still ran");
    assert!(observed.rejected);
    assert_eq!(observed.synced_height, Some(500));

    // ...and the store rejected it, so it is NOT on disk.
    assert_eq!(
        diag.persisted, None,
        "a rejected watermark must never be counted as persisted"
    );
    assert_eq!(
        diag.rejected,
        Some(500),
        "the rejected height belongs under its own field"
    );
    assert_eq!(
        diag.frozen, None,
        "the guard did not strip this one — the store rejected it"
    );
    assert_eq!(diag.faulted, 1);

    // The rendered logcat line must not claim the height reached disk.
    let line = diag.to_string();
    assert!(
        line.contains("synced_height_persisted=None"),
        "logcat line must report no persisted watermark: {line}"
    );
    assert!(
        !line.contains("synced_height_persisted=Some(500)"),
        "logcat line must not report the rejected height as persisted: {line}"
    );
    assert!(
        line.contains("synced_height_rejected=Some(500)"),
        "logcat line must surface the rejected height: {line}"
    );

    // The fail-closed guard itself is untouched: the wallet is faulted, the
    // host-visible signal is latched, and the one-shot frozen marker fired.
    assert!(fault.is_faulted(&wallet_id));
    assert!(sync_fault.load(Ordering::Relaxed));
    assert!(
        freeze_logged.load(Ordering::Relaxed),
        "the one-shot SYNC WATERMARK FROZEN marker must have been emitted"
    );
}

/// A watermark withheld by the fail-closed guard is reported as `frozen` —
/// never as persisted, and distinguishably from a drain that simply carried
/// no watermark at all.
#[test]
fn guard_stripped_watermark_is_reported_as_frozen_not_persisted() {
    let wallet_id = [9u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    // Pre-fault the wallet, as an earlier drain's rejection would have.
    fault.fault_wallet(wallet_id, &sync_fault);
    let freeze_logged = AtomicBool::new(true); // one-shot already spent

    let diag = commit_batch(
        &persister,
        one_wallet_batch(wallet_id, watermark_with_rows(900, 900)),
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    assert_eq!(diag.persisted, None, "a frozen watermark is not persisted");
    assert_eq!(diag.frozen, Some(900));
    assert_eq!(diag.rejected, None);
    assert_eq!(diag.faulted, 1);

    // Guard behaviour unchanged: the store never saw the height, while the
    // record-bearing field still persisted.
    let observed = obs_rx
        .try_recv()
        .expect("record-bearing rows still persist while frozen");
    assert_eq!(
        observed.synced_height, None,
        "the guard must strip the watermark before it reaches the store"
    );
    assert_eq!(observed.last_processed_height, Some(900));

    let line = diag.to_string();
    assert!(line.contains("synced_height_persisted=None"), "{line}");
    assert!(line.contains("synced_height_frozen=Some(900)"), "{line}");
}

/// A watermark-ONLY changeset under the guard is stripped to empty and
/// skips the store round-trip entirely. It must still be reported as
/// frozen, otherwise that drain reads as idle.
#[test]
fn frozen_watermark_only_batch_is_still_reported() {
    let wallet_id = [9u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    fault.fault_wallet(wallet_id, &sync_fault);
    let freeze_logged = AtomicBool::new(true);

    let core = CoreChangeSet {
        synced_height: Some(1234),
        ..CoreChangeSet::default()
    };
    let diag = commit_batch(
        &persister,
        one_wallet_batch(wallet_id, core),
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    assert_eq!(diag.frozen, Some(1234));
    assert_eq!(diag.persisted, None);
    assert_eq!(diag.rejected, None);
    assert!(
        obs_rx.try_recv().is_err(),
        "a stripped watermark-only batch must skip the store round-trip"
    );
}

/// One drain can span a healthy wallet and a rejecting one. Each outcome is
/// reported under its own field instead of collapsing into a single
/// "persisted" number that would over-report the rejecting wallet.
#[test]
fn mixed_batch_reports_persisted_and_rejected_separately() {
    let healthy = [1u8; 32];
    let rejecting = [2u8; 32];
    let (obs_tx, _obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    persister.fail_next(rejecting);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut batch = BTreeMap::new();
    batch.extend(one_wallet_batch(healthy, watermark_with_rows(10, 10)));
    batch.extend(one_wallet_batch(rejecting, watermark_with_rows(20, 20)));

    let diag = commit_batch(
        &persister,
        batch,
        2,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    assert_eq!(
        diag.persisted,
        Some(10),
        "only the healthy wallet's height landed"
    );
    assert_eq!(
        diag.rejected,
        Some(20),
        "the rejecting wallet's height did not land"
    );
    assert_eq!(diag.wallets, 2);
    assert_eq!(diag.folded, 2);
    assert!(
        !fault.is_faulted(&healthy),
        "a sibling wallet must not be faulted by another's rejection"
    );
    assert!(fault.is_faulted(&rejecting));
}

/// A wallet that entered the drain already faulted and whose store is
/// rejected AGAIN counts once, not twice: `faulted` is a wallet count and
/// must never exceed `wallets`.
#[test]
fn repeat_rejection_of_a_faulted_wallet_counts_once() {
    let wallet_id = [9u8; 32];
    let (obs_tx, _obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    persister.fail_next(wallet_id);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    // Pre-fault the wallet, as an earlier drain's rejection would have.
    fault.fault_wallet(wallet_id, &sync_fault);
    let freeze_logged = AtomicBool::new(true);

    let diag = commit_batch(
        &persister,
        one_wallet_batch(wallet_id, watermark_with_rows(700, 700)),
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );

    assert_eq!(diag.wallets, 1);
    assert_eq!(
        diag.faulted, 1,
        "an already-faulted wallet rejected again must count once"
    );
    assert_eq!(diag.frozen, Some(700), "the guard stripped the watermark");
    assert_eq!(
        diag.rejected, None,
        "the stripped changeset offered no watermark to reject"
    );
}

/// Each field takes its monotonic max independently, so a lower height
/// later in a drain cannot pull a reported watermark backwards and the
/// three outcomes never bleed into each other.
#[test]
fn diagnostics_fields_take_independent_monotonic_max() {
    let mut diag = BatchDiagnostics::new(3, 3);
    diag.record_persisted(10);
    diag.record_persisted(4); // lower — must not regress
    diag.record_frozen(7);
    diag.record_rejected(99);
    assert_eq!(diag.persisted, Some(10));
    assert_eq!(diag.frozen, Some(7));
    assert_eq!(diag.rejected, Some(99));
}

/// The exact logcat contract a tester greps for.
#[test]
fn diagnostic_line_format_is_stable() {
    let mut diag = BatchDiagnostics::new(512, 2);
    diag.record_persisted(100);
    diag.record_rejected(200);
    assert_eq!(
        diag.to_string(),
        "wallet-event batch: folded=512 wallets=2 synced_height_persisted=Some(100) \
             synced_height_frozen=None synced_height_rejected=Some(200) faulted=0"
    );
}

// ── Verdicts through the real adapter drain ──
//
// The unit tests above call `sent_payment_verdicts` directly, and the
// `commit_batch` tests inject a ready `SentPaymentVerdicts` into a
// `WalletBatch`. Neither notices if the call disappears from one of the
// two fold sites in `run_wallet_event_adapter`, or if its result is
// dropped on the floor. These drive the loop itself and assert on what
// reaches the store.
//
// Determinism comes from buffering: every event is queued on the
// unbounded channel and the sender is dropped BEFORE the adapter is
// spawned, so the first `recv` and the `try_recv` fold that follows see
// the whole sequence and commit it as exactly one round. No sleeping, no
// racing the drain.

use super::sent_payment_verdict_tests::{
    chainlocked_reinstatement, owner, sent_transaction, stored_status, sweep_of,
    wallet_with_payment,
};
use crate::wallet::identity::{PaymentDirection, PaymentStatus};

/// A probe that attests both bits this round needs: `CORE_SWEEP_REMOVAL`
/// so the sweep half is not withheld (which would fault the wallet and
/// strip the watermark), and `DASHPAY_PAYMENTS` so the verdict is not.
fn sweep_and_payments_probe(obs: UnboundedSender<StoreObserved>) -> Arc<ProbePersister> {
    Arc::new(ProbePersister::with_capabilities(
        obs,
        crate::changeset::PersistenceCapabilities::CORE_SWEEP_REMOVAL
            .union(crate::changeset::PersistenceCapabilities::DASHPAY_PAYMENTS),
    ))
}

/// Run `events` through the real adapter as one buffered drain and
/// return the single `store()` it produced.
async fn one_drained_round(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    events: Vec<WalletEvent>,
) -> StoreObserved {
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    for event in events {
        tx.send(event).unwrap();
    }
    // Dropped before the adapter starts: the backlog is already buffered,
    // so the drain folds all of it and then exits on `Disconnected`.
    drop(tx);

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = sweep_and_payments_probe(obs_tx);
    let handle = tokio::spawn(run_wallet_event_adapter(
        wallet_manager,
        Arc::downgrade(&persister),
        rx,
        Arc::new(AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
        CancellationToken::new(),
    ));
    handle.await.expect("the adapter exits on a closed channel");

    let observed = obs_rx
        .recv()
        .await
        .expect("the buffered drain must reach store()");
    assert!(
        obs_rx.try_recv().is_err(),
        "a buffered drain commits once — a second round would mean the \
             verdict and the rows that justify it were split across stores"
    );
    observed
}

/// The row the round must carry, with the assertion that there is exactly
/// one of it and nothing else: a verdict is a status flip, never a replay
/// of the identity's payment history.
fn sole_verdict_row(observed: &StoreObserved, txid: &str) -> PaymentStatus {
    let overlay = observed
        .dashpay_payments
        .as_ref()
        .expect("the round must carry the overlay");
    assert_eq!(overlay.len(), 1, "exactly one identity: {overlay:?}");
    let rows = overlay.get(&owner()).expect("the owning identity");
    assert_eq!(rows.len(), 1, "exactly one row: {rows:?}");
    let status = rows.get(txid).expect("the flipped row").status;
    assert_eq!(
        observed.dashpay_identity_payments, None,
        "and the round must carry NO identity snapshot — the adapter's lock is \
             long released by `store()`, so a snapshot would be stale on arrival \
             (dashpay/platform#4651). The persister patches the overlay into the \
             authoritative blob inside its own transaction instead."
    );
    status
}

/// A sweep and the finality that overrules it, buffered into one drain in
/// that order. The store must see one row at the verdict the drain ended
/// on (`Confirmed -> Failed -> Confirmed` collapses to `Confirmed`), on
/// the same round as the record that justifies it.
///
/// Starting at `Confirmed` rather than `Pending` is what makes this test
/// discriminate BOTH fold sites. `Confirmed + Final` is a no-op edge, so
/// an adapter that skipped the first event's verdict would emit no row at
/// all rather than the same one by a different route; and an adapter that
/// skipped the folded events' verdicts would stop at `Failed`.
#[tokio::test]
async fn a_buffered_sweep_then_final_reaches_the_store_as_one_confirmed_row() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;

    let observed = one_drained_round(
        Arc::clone(&wallet_manager),
        vec![
            sweep_of(wallet_id, sent_transaction().txid()),
            chainlocked_reinstatement(wallet_id),
        ],
    )
    .await;

    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(
        sole_verdict_row(&observed, &txid),
        PaymentStatus::Confirmed,
        "last write wins inside a drain"
    );
    assert_eq!(
        observed.n_sweeps, 0,
        "the reinstating record retracts the sweep inside the same core \
             merge (see `CoreChangeSet::merge`), so this round carries the \
             record and no removal — exactly what the Confirmed verdict says"
    );
    assert_eq!(
        observed.n_records, 1,
        "the verdict rides the same round as the record that justifies it"
    );
    assert_eq!(
        observed.last_processed_height,
        Some(1_499_060),
        "and alongside the core watermark the same drain projected"
    );
    assert!(!observed.rejected);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed,
        "memory and the round must agree"
    );
}

/// The same two events in the opposite order. `Failed -> Confirmed ->
/// Failed` collapses to `Failed`, which is the verdict that matters:
/// nothing else in the wallet ever writes it, and it must not be lost to
/// the confirm that preceded it in the same drain.
///
/// Starting at `Failed` is the mirror of the test above: `Failed + Swept`
/// is the no-op edge here, so dropping either fold site's verdict changes
/// what reaches the store rather than arriving at it another way.
#[tokio::test]
async fn a_buffered_final_then_sweep_reaches_the_store_as_one_failed_row() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Failed).await;

    let observed = one_drained_round(
        Arc::clone(&wallet_manager),
        vec![
            chainlocked_reinstatement(wallet_id),
            sweep_of(wallet_id, sent_transaction().txid()),
        ],
    )
    .await;

    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(
        sole_verdict_row(&observed, &txid),
        PaymentStatus::Failed,
        "the sweep is the later evidence, so it is the drain's verdict"
    );
    assert_eq!(
        observed.n_sweeps, 1,
        "the verdict must ride the sweep's own round — that coupling is \
             the whole point of resolving it here, since a sweep never \
             re-emits once its round is durable"
    );
    assert_eq!(observed.last_processed_height, Some(1_499_060));
    assert!(!observed.rejected);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Failed
    );
}
