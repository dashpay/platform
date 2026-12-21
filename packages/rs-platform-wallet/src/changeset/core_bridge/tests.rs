use super::freeze_synced_height_if_faulted;
use crate::{
    changeset::changeset::CoreChangeSet,
    test_support::prelude::*,
    wallet::asset_lock::{manager::AssetLockManager, tracked::AssetLockStatus},
};
use key_wallet::{
    test_utils::TestWalletContext, transaction_checking::transaction_router::TransactionType,
    wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType,
};
use key_wallet_manager::WalletInterface;

#[test]
fn spent_utxos_carry_the_real_script_of_the_address_they_spend() {
    use dashcore::{OutPoint, TxIn, Txid};

    use key_wallet::managed_account::transaction_record::{
        InputDetail, TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    let addresses = [
        dashcore::Address::new(
            Network::Testnet,
            dashcore::address::Payload::PubkeyHash(dashcore::PubkeyHash::from_byte_array(
                [0x11u8; 20],
            )),
        ),
        dashcore::Address::new(
            Network::Testnet,
            dashcore::address::Payload::ScriptHash(dashcore::ScriptHash::from_byte_array(
                [0x22u8; 20],
            )),
        ),
    ];
    let transaction = fixtures::transaction(
        3,
        addresses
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
        vec![],
    );
    let record = TransactionRecord::new(
        transaction,
        fixtures::BIP44,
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
        assert!(!utxo.txout.script_pubkey.is_empty());
        assert_eq!(utxo.txout.script_pubkey, address.script_pubkey());
        assert_eq!(
            dashcore::Address::from_script(&utxo.txout.script_pubkey, dashcore::Network::Testnet)
                .expect("the emitted script must decode as an address"),
            *address
        );
    }
}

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

#[test]
fn faulted_persistence_freezes_only_synced_height() {
    let mut core = CoreChangeSet {
        synced_height: Some(200),
        last_processed_height: Some(300),
        ..CoreChangeSet::default()
    };
    freeze_synced_height_if_faulted(&mut core, true);
    assert_eq!(core.synced_height, None);
    assert_eq!(core.last_processed_height, Some(300));
}

#[test]
fn fault_state_scopes_store_rejection_per_wallet() {
    let a = [0xAAu8; 32];
    let b = [0xBBu8; 32];
    let signal = std::sync::atomic::AtomicBool::new(false);

    let mut fault = AdapterFaultState::default();
    assert!(!fault.is_faulted(&a) && !fault.is_faulted(&b));

    fault.fault_wallet(a, &signal);
    assert!(fault.is_faulted(&a));
    assert!(!fault.is_faulted(&b));
    assert!(signal.load(std::sync::atomic::Ordering::Relaxed));
}

use super::{
    run_wallet_event_adapter, AdapterFaultState, PaymentOverlay, ADAPTER_STORE_BATCH_LIMIT,
};
use crate::changeset::changeset::PlatformWalletChangeSet;

use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence};
use dashcore::BlockHash;
use key_wallet::WalletCoreBalance;
use key_wallet_manager::WalletEvent;
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use tokio::sync::{
    mpsc::{unbounded_channel, UnboundedSender},
    RwLock,
};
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
    n_sweeps: usize,
    /// Chain truncations the round carries, verbatim.
    truncations: Vec<super::ChainTruncation>,
    dashpay_payments: Option<PaymentOverlay>,
    dashpay_identity_payments: Option<PaymentOverlay>,
    rejected: bool,
}

/// Test persister: records every `store()` (over an unbounded tokio channel so the async test can
/// await progress without blocking the current-thread runtime) and can be told to reject the NEXT
/// store for a given wallet exactly once.
struct ProbePersister {
    obs: UnboundedSender<StoreObserved>,
    fail_once: Mutex<HashSet<WalletId>>,
    /// Wallets whose NEXT `store()` fails as `Transient`. The probe does
    /// not attest `store_transient_is_reissuable`, so this is a backend
    /// that kept the failed round for its own retry.
    fail_transiently_once: Mutex<HashSet<WalletId>>,
    panic_once: Mutex<HashSet<WalletId>>,
    block_until: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    blocked: Arc<AtomicBool>,
    capabilities: PersistenceCapabilities,
    buffered: AtomicBool,
}

impl ProbePersister {
    fn new(obs: UnboundedSender<StoreObserved>) -> Self {
        Self {
            obs,
            fail_once: Mutex::new(HashSet::new()),
            fail_transiently_once: Mutex::new(HashSet::new()),
            panic_once: Mutex::new(HashSet::new()),
            block_until: Mutex::new(None),
            blocked: Arc::new(AtomicBool::new(false)),
            capabilities: PersistenceCapabilities::NONE,
            buffered: AtomicBool::new(false),
        }
    }
    fn with_capabilities(
        obs: UnboundedSender<StoreObserved>,
        capabilities: PersistenceCapabilities,
    ) -> Self {
        Self {
            capabilities,
            ..Self::new(obs)
        }
    }
    fn block_next(&self) -> (std::sync::mpsc::Sender<()>, Arc<AtomicBool>) {
        let (tx, rx) = std::sync::mpsc::channel();
        *self.block_until.lock().unwrap() = Some(rx);
        (tx, Arc::clone(&self.blocked))
    }
    fn fail_next(&self, wallet_id: WalletId) {
        self.fail_once.lock().unwrap().insert(wallet_id);
    }
    fn fail_next_transiently(&self, wallet_id: WalletId) {
        self.fail_transiently_once.lock().unwrap().insert(wallet_id);
    }
    fn panic_next(&self, wallet_id: WalletId) {
        self.panic_once.lock().unwrap().insert(wallet_id);
    }
}

impl PlatformWalletPersistence for ProbePersister {
    fn store_commits_inline(&self) -> bool {
        !self.buffered.load(Ordering::SeqCst)
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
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
            let _ = gate.recv();
            self.blocked.store(false, Ordering::Relaxed);
        }
        if self.panic_once.lock().unwrap().remove(&wallet_id) {
            panic!("probe persister: store panicked for {wallet_id:?}");
        }
        let kept_for_retry = self
            .fail_transiently_once
            .lock()
            .unwrap()
            .remove(&wallet_id);
        let rejected = self.fail_once.lock().unwrap().remove(&wallet_id) || kept_for_retry;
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
            truncations: core.map(|c| c.truncations.clone()).unwrap_or_default(),
            dashpay_payments: changeset.dashpay_payments_overlay.clone(),
            dashpay_identity_payments: changeset.identities.as_ref().map(|ids| {
                ids.identities
                    .iter()
                    .map(|(id, entry)| (*id, entry.dashpay_payments.clone()))
                    .collect()
            }),
            rejected,
        });
        if kept_for_retry {
            Err(PersistenceError::backend_with_kind(
                crate::changeset::traits::PersistenceErrorKind::Transient,
                "probe: forced transient store failure",
            ))
        } else if rejected {
            Err(PersistenceError::backend("probe: forced store rejection"))
        } else {
            Ok(())
        }
    }

    noop_persistence!(flush, load);
}

fn test_manager() -> Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
    Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )))
}

fn sync_height_event(wallet_id: WalletId, height: u32) -> WalletEvent {
    WalletEvent::SyncHeightAdvanced { wallet_id, height }
}

async fn insert_test_wallet(manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>) -> WalletId {
    let ctx = TestWalletContext::new_random();
    let info = PlatformWalletInfo::fixture(ctx.managed_wallet);
    manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .unwrap()
}

async fn emit_advance(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    tx: &UnboundedSender<WalletEvent>,
    wallet_id: WalletId,
    height: u32,
) {
    {
        let mut wm = manager.write().await;
        let info = wm.info_mut(&wallet_id);
        info.update_synced_height(height);
    }
    tx.send(sync_height_event(wallet_id, height)).unwrap();
}

#[tokio::test]
async fn a_sync_height_advance_queued_before_a_rewind_is_dropped() {
    let ctx = TestWalletContext::new_random();
    let mut info = PlatformWalletInfo::fixture(ctx.managed_wallet);
    info.core_wallet.update_synced_height(1_000);
    let manager = test_manager();
    let wallet_id = manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .unwrap();

    let cs = super::build_core_changeset(&manager, &sync_height_event(wallet_id, 1_000)).await;
    assert_eq!(cs.synced_height, Some(1_000));

    // The rescan reconcile rewinds the wallet to 100 while that advance
    // is still queued: it must not land.
    manager
        .write()
        .await
        .info_mut(&wallet_id)
        .core_wallet
        .update_synced_height(100);
    let stale = super::build_core_changeset(&manager, &sync_height_event(wallet_id, 1_000)).await;
    assert_eq!(stale.synced_height, None);
    assert!(crate::changeset::Merge::is_empty(&stale));

    let fresh = super::build_core_changeset(&manager, &sync_height_event(wallet_id, 100)).await;
    assert_eq!(fresh.synced_height, Some(100));

    let unknown = super::build_core_changeset(&manager, &sync_height_event([9u8; 32], 7)).await;
    assert_eq!(unknown.synced_height, Some(7));
}

#[tokio::test]
async fn the_commit_drops_an_advance_projected_before_a_rewind() {
    let ctx = TestWalletContext::new_random();
    let mut info = PlatformWalletInfo::fixture(ctx.managed_wallet);
    info.core_wallet.update_synced_height(1_000);
    let manager = test_manager();
    let wallet_id = manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .unwrap();

    let projected =
        super::build_core_changeset(&manager, &sync_height_event(wallet_id, 1_000)).await;
    assert_eq!(projected.synced_height, Some(1_000));

    manager
        .write()
        .await
        .info_mut(&wallet_id)
        .core_wallet
        .update_synced_height(100);

    let batch_with = |core: CoreChangeSet| {
        let mut batch: BTreeMap<WalletId, super::WalletBatch> = BTreeMap::new();
        batch.entry(wallet_id).or_default().core = core;
        batch
    };
    let mut stale = batch_with(projected);
    super::drop_watermarks_above_the_live_cursor(&manager, &mut stale).await;
    assert_eq!(stale[&wallet_id].core.synced_height, None);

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
    assert_eq!(rewind[&wallet_id].core.synced_height, Some(500));
}

async fn engine_wallet(
    synced_height: u32,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    tokio::sync::mpsc::UnboundedReceiver<WalletEvent>,
    WalletId,
) {
    let ctx = TestWalletContext::new_random();
    let mut info = PlatformWalletInfo::fixture(ctx.managed_wallet);
    info.core_wallet.update_synced_height(synced_height);
    let manager = test_manager();
    let receiver = manager.write().await.take_persistence_receiver().unwrap();
    let wallet_id = manager
        .write()
        .await
        .insert_wallet(ctx.wallet, info)
        .unwrap();
    (manager, receiver, wallet_id)
}

async fn engine_advance(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    height: u32,
) {
    manager
        .write()
        .await
        .update_wallet_synced_height(&wallet_id, height);
}

async fn rewind(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    floor: u32,
) {
    let mut wm = manager.write().await;
    let info = wm.info_mut(&wallet_id);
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
        let event = receiver.try_recv().unwrap();
        super::project_event_into_batch(manager, durable, &event, &mut batch).await;
    }
    batch
}

#[tokio::test]
async fn an_advance_queued_before_a_rewind_is_dropped_after_the_rescan_climbs_past_it() {
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await; // pre-rewind, still queued
    rewind(&manager, wallet_id, 100).await;
    engine_advance(&manager, wallet_id, 500).await;
    engine_advance(&manager, wallet_id, 1_000).await; // the rescan is back at 1000

    let mut stale = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(stale[&wallet_id].core.synced_height, None);
    super::drop_watermarks_above_the_live_cursor(&manager, &mut stale).await;
    assert_eq!(stale[&wallet_id].core.synced_height, None);

    let mut fresh = project(&manager, &durable, &mut receiver, 2).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut fresh).await;
    assert_eq!(fresh[&wallet_id].core.synced_height, Some(1_000));
}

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
    assert_eq!(projected[&wallet_id].core.synced_height, None);

    let mut next = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut next).await;
    assert_eq!(next[&wallet_id].core.synced_height, Some(1_200));
}

async fn follow_fork(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    processed: u32,
    fork: u32,
) {
    let mut wm = manager.write().await;
    wm.info_mut(&wallet_id)
        .core_wallet
        .metadata
        .last_processed_height = processed;
    WalletInterface::truncate_above(&mut *wm, fork).unwrap();
}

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
    assert_eq!(projected[&wallet_id].core.synced_height, None);
    let mut queued = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut queued).await;
    assert_eq!(queued[&wallet_id].core.synced_height, None);

    let mut fresh = project(&manager, &durable, &mut receiver, 2).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut fresh).await;
    assert_eq!(fresh[&wallet_id].core.synced_height, Some(1_002));
}

/// A contact rewind that runs while the fork's `ChainTruncated` is still
/// queued, followed by a rescan that climbs past the fork, leaves the
/// truncation's checkpoint looking current by epoch and height. Storing
/// it would put the durable cursor at the fork above the rescan's rows
/// still in the channel, so the barrier drops it and keeps the truncation.
#[tokio::test]
async fn should_drop_a_queued_truncation_checkpoint_a_later_rewind_overtook() {
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await;
    project(&manager, &durable, &mut receiver, 1).await;
    follow_fork(&manager, wallet_id, 1_000, 900).await; // queued
    rewind(&manager, wallet_id, 100).await;
    engine_advance(&manager, wallet_id, 1_100).await; // the rescan climbs past the fork

    let mut batch = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut batch).await;
    assert_eq!(batch[&wallet_id].core.synced_height, None);
    assert_eq!(batch[&wallet_id].core.truncations.len(), 1);
}

#[tokio::test]
async fn a_same_id_successor_drops_its_predecessors_queued_and_projected_advances() {
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 700).await;
    let mut projected = project(&manager, &durable, &mut receiver, 1).await; // in a batch
    engine_advance(&manager, wallet_id, 1_000).await; // still queued
    engine_advance(&manager, wallet_id, 1_100).await; // still queued

    let (wallet, predecessor_generation) = {
        let (wallet, info) = manager.write().await.remove_wallet(&wallet_id).unwrap();
        let generation = WalletInfoInterface::account_generation(&info);
        durable
            .retired()
            .insert(wallet_id, info.rewind_barrier.retire(generation));
        (wallet, generation)
    };
    assert_eq!(durable.retired()[&wallet_id].in_flight, 2);

    super::drop_watermarks_above_the_live_cursor(&manager, &mut projected).await;
    assert_eq!(projected[&wallet_id].core.synced_height, None);
    let absent = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(absent[&wallet_id].core.synced_height, None);
    assert_eq!(durable.retired()[&wallet_id].in_flight, 1);

    let retired = durable.retired().remove(&wallet_id).unwrap();
    let mut successor = PlatformWalletInfo::fixture(ManagedWalletInfo::from_wallet(&wallet, 0));
    successor.rewind_barrier.inherit(retired);
    assert!(WalletInfoInterface::account_generation(&successor) > predecessor_generation);
    assert_eq!(
        manager
            .write()
            .await
            .insert_wallet(wallet, successor)
            .unwrap(),
        wallet_id
    );
    engine_advance(&manager, wallet_id, 1_200).await; // the successor's own scan

    let mut queued = project(&manager, &durable, &mut receiver, 1).await;
    assert_eq!(queued[&wallet_id].core.synced_height, None);
    super::drop_watermarks_above_the_live_cursor(&manager, &mut queued).await;
    let mut own = project(&manager, &durable, &mut receiver, 1).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut own).await;
    assert_eq!(own[&wallet_id].core.synced_height, Some(1_200));
}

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
    assert!(unwound.is_err());
    assert_eq!(
        cursors.get(&a),
        Some(&super::DurableCursor {
            height: 1_000,
            advance_epoch: Some(3),
        })
    );
    assert_eq!(cursors.get(&b).map(|cursor| cursor.height), Some(100));
    assert!(fault.is_faulted(&b));
    assert!(!fault.is_faulted(&a));
    assert!(sync_fault.load(Ordering::Relaxed));
}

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
    assert_eq!(diag.persisted_by_wallet.get(&a).copied(), Some(1_000));
    assert_eq!(cursors.get(&a), Some(&super::DurableCursor::at(100)));
}

#[tokio::test]
async fn a_batch_spanning_a_rewind_keeps_the_rescans_height_not_the_higher_stale_one() {
    let (manager, mut receiver, wallet_id) = engine_wallet(0).await;
    let durable = super::DurableCursors::default();
    engine_advance(&manager, wallet_id, 1_000).await;
    let first = receiver.try_recv().unwrap();
    let mut batch = BTreeMap::new();
    super::project_event_into_batch(&manager, &durable, &first, &mut batch).await;

    rewind(&manager, wallet_id, 100).await;
    engine_advance(&manager, wallet_id, 400).await;
    let second = receiver.try_recv().unwrap();
    super::project_event_into_batch(&manager, &durable, &second, &mut batch).await;
    assert_eq!(batch[&wallet_id].core.synced_height, Some(400));

    super::drop_watermarks_above_the_live_cursor(&manager, &mut batch).await;
    assert_eq!(batch[&wallet_id].core.synced_height, Some(400));
}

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

#[tokio::test]
async fn lossless_burst_never_freezes_and_watermark_reaches_tip() {
    let manager = test_manager();
    const BURST: u32 = 3000; // >> the old broadcast ring (1000)
    let wallet_id = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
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

    drop(tx);
    handle.await.unwrap();

    assert!(!sync_fault.load(Ordering::Relaxed));

    let mut max_synced = 0u32;
    let mut any_store = false;
    while let Ok(observed) = obs_rx.try_recv() {
        any_store = true;
        assert_eq!(observed.wallet_id, wallet_id);
        assert!(!observed.rejected);
        if let Some(h) = observed.synced_height {
            max_synced = max_synced.max(h);
        }
    }
    assert!(any_store);
    assert_eq!(max_synced, BURST);
}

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

    let observed = obs_rx.try_recv().unwrap();
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(observed.synced_height, Some(42));
    assert!(obs_rx.try_recv().is_err());
    drop(tx);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_drain_holds_the_persister_until_its_backlog_is_committed() {
    let manager = test_manager();
    use std::time::{Duration, Instant};

    let wallet_id = insert_test_wallet(&manager).await;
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

    let deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(persister);
    drop(release);

    let first = obs_rx.recv().await.unwrap();
    assert_eq!(first.synced_height, Some(ADAPTER_STORE_BATCH_LIMIT as u32));
    let second = obs_rx.recv().await.unwrap();
    assert_eq!(second.synced_height, Some(backlog));

    handle.await.unwrap();
    assert!(probe.upgrade().is_none());
    drop(tx);
}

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

    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let first = obs_rx.recv().await.unwrap();
    assert!(first.rejected);
    assert_eq!(first.last_processed_height, Some(10));

    tx.send(sync_height_event(wallet_id, 200)).unwrap();
    tx.send(block_processed_event(wallet_id, 20)).unwrap();

    let sentinel = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("the sentinel store must arrive rather than hanging the suite")
        .unwrap();
    assert_eq!(sentinel.last_processed_height, Some(20));
    assert_eq!(sentinel.synced_height, None);
    assert!(obs_rx.try_recv().is_err());
    assert!(sync_fault.load(Ordering::Relaxed));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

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

    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let _ = obs_rx.recv().await.unwrap();

    tx.send(block_processed_event(wallet_id, 30)).unwrap();
    let later = obs_rx.recv().await.unwrap();
    assert_eq!(later.last_processed_height, Some(30));
    assert_eq!(later.synced_height, None);
    assert!(!later.rejected);

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn events_emitted_before_task_poll_are_received() {
    let wallet_id = [3u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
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

    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(observed.last_processed_height, Some(77));
    assert_eq!(observed.n_records, 0);
    assert!(!sync_fault.load(Ordering::Relaxed));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn buffered_events_fold_into_one_store_per_wallet() {
    let manager = test_manager();
    let wallet_id = insert_test_wallet(&manager).await;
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

    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(observed.synced_height, Some(5));
    assert!(!sync_fault.load(Ordering::Relaxed));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();

    assert!(obs_rx.try_recv().is_err());
}

#[tokio::test]
async fn batch_folds_per_wallet_not_across_wallets() {
    let manager = test_manager();
    let wallet_a = insert_test_wallet(&manager).await;
    let wallet_b = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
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
        let observed = obs_rx.recv().await.unwrap();
        heights.insert(observed.wallet_id, observed.synced_height);
    }

    assert_eq!(heights.get(&wallet_a), Some(&Some(11)));
    assert_eq!(heights.get(&wallet_b), Some(&Some(21)));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
    assert!(obs_rx.try_recv().is_err());
}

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

    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    assert!(!handle.is_finished());

    // A later watermark for the same wallet must not reach the store.
    tx.send(block_processed_event(wallet_id, 60)).unwrap();
    tx.send(sync_height_event(wallet_id, 900)).unwrap();

    let post = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(post.wallet_id, wallet_id);
    assert_eq!(post.synced_height, None);

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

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

    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }

    let (sentinel_tx, sentinel_rx) = std_mpsc::channel();
    runtime.spawn(async move {
        let _ = sentinel_tx.send(());
    });
    sentinel_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("a blocked store must not hold the runtime's only worker");

    drop(release);
    runtime.block_on(async {
        let observed = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(observed.wallet_id, wallet_id);

        cancel.cancel();
        drop(tx);
        handle.await.unwrap();
    });
}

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

    assert_eq!(Arc::strong_count(&persister), 1);

    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !blocked.load(Ordering::Relaxed) {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(Arc::strong_count(&persister), 2);

    drop(release);
    obs_rx.recv().await.unwrap();
    cancel.cancel();
    drop(tx);
    handle.await.unwrap();

    assert_eq!(Arc::strong_count(&persister), 1);
}

#[tokio::test]
async fn a_panicking_commit_spares_the_wallets_it_already_stored() {
    let manager = test_manager();
    let healthy = insert_test_wallet(&manager).await;
    let doomed = insert_test_wallet(&manager).await;
    let unreached = insert_test_wallet(&manager).await;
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

    tx.send(block_processed_event(healthy, 10)).unwrap();
    tx.send(block_processed_event(doomed, 10)).unwrap();
    tx.send(block_processed_event(unreached, 10)).unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    while obs_rx.try_recv().is_ok() {}

    emit_advance(&manager, &tx, healthy, 900).await;
    // Bounded: on a regression the healthy wallet is frozen, its
    // watermark-only changeset collapses to nothing, and no store is
    // observed at all — an unbounded `recv` would hang CI instead of
    // reporting which invariant broke.
    let after_healthy = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_healthy.wallet_id, healthy);
    assert_eq!(after_healthy.synced_height, Some(900));

    tx.send(block_processed_event(doomed, 60)).unwrap();
    emit_advance(&manager, &tx, doomed, 900).await;
    let after_doomed = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_doomed.wallet_id, doomed);
    assert_eq!(after_doomed.synced_height, None);

    tx.send(block_processed_event(unreached, 60)).unwrap();
    emit_advance(&manager, &tx, unreached, 900).await;
    let after_unreached = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_unreached.wallet_id, unreached);
    assert_eq!(after_unreached.synced_height, None);

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn watermark_is_still_stripped_after_a_fault() {
    let wallet_id = [9u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();

    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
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

    tx.send(block_processed_event(wallet_id, 10)).unwrap();
    let _ = obs_rx.recv().await.unwrap();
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

    let post = obs_rx.recv().await.unwrap();
    assert_eq!(post.wallet_id, wallet_id);
    assert_eq!(post.synced_height, None);
    assert_eq!(post.last_processed_height, Some(60));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();

    while let Ok(observed) = obs_rx.try_recv() {
        assert_eq!(observed.synced_height, None);
    }
}

const WINNER_HEIGHT: u32 = 700;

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

#[tokio::test]
async fn sweep_without_declared_capability_freezes_the_wallet_despite_a_successful_store() {
    let wallet_id = [21u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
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

    tx.send(swept_event(wallet_id, 0x51, 0x52)).unwrap();
    let first = obs_rx.recv().await.unwrap();
    assert!(!first.rejected);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    tx.send(sync_height_event(wallet_id, 500)).unwrap();
    tx.send(block_processed_event(wallet_id, 40)).unwrap();
    let sentinel = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("the sentinel store must arrive rather than hanging the suite")
        .unwrap();
    assert_eq!(sentinel.last_processed_height, Some(40));
    assert_eq!(sentinel.synced_height, None);

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn a_coalesced_sweep_and_watermark_never_commits_the_height() {
    let wallet_id = [23u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    tx.send(swept_event(wallet_id, 0x61, 0x62)).unwrap();
    tx.send(sync_height_event(wallet_id, 900)).unwrap();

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

    let observed = tokio::time::timeout(Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("the folded round reaches store() within the timeout")
        .unwrap();
    assert_eq!(observed.synced_height, None);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !sync_fault.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// Height of the last block the truncations in this module keep.
const FORK_HEIGHT: u32 = 30;

fn truncated_event(wallet_id: WalletId) -> WalletEvent {
    WalletEvent::ChainTruncated {
        wallet_id,
        height: FORK_HEIGHT,
        txids: vec![dashcore::Txid::from_byte_array([0x61; 32])],
        unconfirmed_txids: Vec::new(),
        restored_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}

/// The next round the probe sees, or a failed test instead of a hang.
async fn next_store(
    obs_rx: &mut tokio::sync::mpsc::UnboundedReceiver<StoreObserved>,
) -> StoreObserved {
    tokio::time::timeout(std::time::Duration::from_secs(5), obs_rx.recv())
        .await
        .expect("a round must reach store() within the timeout")
        .expect("a round must reach store()")
}

/// A persister that never attested `CORE_CHAIN_TRUNCATION` is not handed
/// one, and — unlike an unattested sweep — is not faulted for it: nothing
/// replays a truncation, so freezing its watermark would recover nothing.
#[tokio::test]
async fn should_withhold_a_truncation_from_a_persister_that_cannot_apply_it() {
    let manager = test_manager();
    let wallet_id = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::new(obs_tx));
    let sync_fault = Arc::new(AtomicBool::new(false));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        Arc::clone(&manager),
        Arc::downgrade(&persister),
        rx,
        Arc::clone(&sync_fault),
        Arc::default(),
        cancel.clone(),
    ));

    tx.send(truncated_event(wallet_id)).unwrap();
    emit_advance(&manager, &tx, wallet_id, FORK_HEIGHT + 5).await;
    let mut seen = Vec::new();
    while seen
        .iter()
        .all(|round: &StoreObserved| round.synced_height.is_none())
    {
        seen.push(next_store(&mut obs_rx).await);
    }

    assert!(
        seen.iter().all(|round| round.truncations.is_empty()),
        "a persister that cannot apply a truncation must not be handed one"
    );
    assert_eq!(
        seen.last().and_then(|round| round.synced_height),
        Some(FORK_HEIGHT + 5),
        "the rest of the stream keeps persisting, watermark included"
    );
    assert!(!sync_fault.load(Ordering::Relaxed));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn should_keep_a_truncation_checkpoint_at_or_below_the_live_cursor() {
    for live in [10, FORK_HEIGHT + 20] {
        let (manager, _, wallet_id) = engine_wallet(live).await;
        let mut batch = BTreeMap::new();
        super::project_event_into_batch(
            &manager,
            &Arc::default(),
            &truncated_event(wallet_id),
            &mut batch,
        )
        .await;
        assert_eq!(
            batch[&wallet_id].core.synced_height,
            Some(live.min(FORK_HEIGHT))
        );
        assert!(!batch[&wallet_id].core.synced_height_is_rewind);
    }
}

#[tokio::test]
async fn should_drop_a_truncation_checkpoint_after_a_later_contact_rewind() {
    let (manager, _, wallet_id) = engine_wallet(FORK_HEIGHT + 20).await;
    let mut batch = BTreeMap::new();
    super::project_event_into_batch(
        &manager,
        &Arc::default(),
        &truncated_event(wallet_id),
        &mut batch,
    )
    .await;
    assert_eq!(batch[&wallet_id].core.synced_height, Some(FORK_HEIGHT));
    rewind(&manager, wallet_id, 10).await;
    engine_advance(&manager, wallet_id, FORK_HEIGHT + 20).await;
    super::drop_watermarks_above_the_live_cursor(&manager, &mut batch).await;
    assert_eq!(batch[&wallet_id].core.synced_height, None);
    assert_eq!(batch[&wallet_id].core.truncations.len(), 1);
}

#[tokio::test]
async fn should_hand_a_truncation_to_a_persister_that_attests_it() {
    let wallet_id = [32u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::CORE_CHAIN_TRUNCATION,
    ));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::new(AtomicBool::new(false)),
        Arc::default(),
        cancel.clone(),
    ));

    tx.send(truncated_event(wallet_id)).unwrap();
    let round = next_store(&mut obs_rx).await;

    assert_eq!(round.truncations.len(), 1);
    assert_eq!(round.truncations[0].height, FORK_HEIGHT);

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// A rejected round leaves the store on the replaced branch, and no scan
/// reports a truncation twice. So the adapter offers it again, ahead of
/// whatever the wallet's next round carries, until a store accepts it.
#[tokio::test]
async fn should_offer_a_rejected_truncation_again_with_the_next_round() {
    let wallet_id = [33u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::CORE_CHAIN_TRUNCATION,
    ));
    persister.fail_next(wallet_id);
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::new(AtomicBool::new(false)),
        Arc::default(),
        cancel.clone(),
    ));

    tx.send(truncated_event(wallet_id)).unwrap();
    let rejected = next_store(&mut obs_rx).await;
    assert!(rejected.rejected);
    assert_eq!(rejected.truncations.len(), 1);

    tx.send(block_processed_event(wallet_id, FORK_HEIGHT + 1))
        .unwrap();
    let retried = next_store(&mut obs_rx).await;
    assert!(!retried.rejected);
    assert_eq!(
        retried.truncations, rejected.truncations,
        "the unapplied truncation rides the wallet's next round"
    );
    assert_eq!(retried.last_processed_height, Some(FORK_HEIGHT + 1));

    tx.send(block_processed_event(wallet_id, FORK_HEIGHT + 2))
        .unwrap();
    let after = next_store(&mut obs_rx).await;
    assert!(
        after.truncations.is_empty(),
        "an accepted truncation is not offered a third time"
    );

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

/// A backend that fails `Transient` without attesting
/// `store_transient_is_reissuable` kept the round and retries it itself.
/// A second copy from the adapter would land after what that round
/// stored behind the truncation, and cut it away.
#[tokio::test]
async fn should_not_offer_a_truncation_again_to_a_persister_that_kept_the_failed_round() {
    let wallet_id = [34u8; 32];
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::CORE_CHAIN_TRUNCATION,
    ));
    persister.fail_next_transiently(wallet_id);
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_wallet_event_adapter(
        test_manager(),
        Arc::downgrade(&persister),
        rx,
        Arc::new(AtomicBool::new(false)),
        Arc::default(),
        cancel.clone(),
    ));

    tx.send(truncated_event(wallet_id)).unwrap();
    let kept = next_store(&mut obs_rx).await;
    assert!(kept.rejected);
    assert_eq!(kept.truncations.len(), 1);

    tx.send(block_processed_event(wallet_id, FORK_HEIGHT + 1))
        .unwrap();
    let next = next_store(&mut obs_rx).await;
    assert!(next.truncations.is_empty());

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn sweep_with_declared_capability_does_not_freeze() {
    let manager = test_manager();
    let wallet_id = insert_test_wallet(&manager).await;
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        PersistenceCapabilities::CORE_SWEEP_REMOVAL,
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
    emit_advance(&manager, &tx, wallet_id, 700).await;

    let mut last_synced = None;
    for _ in 0..10 {
        match tokio::time::timeout(Duration::from_secs(5), obs_rx.recv()).await {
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
    assert_eq!(last_synced, Some(700));
    assert!(!sync_fault.load(Ordering::Relaxed));

    cancel.cancel();
    drop(tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn block_processed_asset_lock_record_reconstructs_and_persists() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use tokio::sync::Notify;

    use super::spawn_wallet_event_adapter;
    use crate::test_support::{AlwaysRejectedBroadcaster, NoopTestPersister};

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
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
        .unwrap();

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
        .unwrap();

    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.wallet_id, wallet_id);
    assert_eq!(observed.n_records, 1);
    assert_eq!(observed.n_asset_locks, 1);

    let out_point = dashcore::OutPoint::new(tx.txid(), 0);
    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap();
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(lock.amount, 1_000_000);
    }

    cancel.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn transactions_swept_removes_the_tracked_asset_lock_it_funded() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use tokio::sync::Notify;

    use super::spawn_wallet_event_adapter;
    use crate::test_support::{AlwaysRejectedBroadcaster, NoopTestPersister};

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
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
        .unwrap();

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
    let persister = Arc::new(ProbePersister::with_capabilities(
        obs_tx,
        PersistenceCapabilities::CORE_SWEEP_REMOVAL
            .union(PersistenceCapabilities::DASHPAY_PAYMENTS)
            .union(PersistenceCapabilities::ATOMIC_CHANGESETS),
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
        .unwrap();
    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.n_asset_locks, 1);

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
        .unwrap();

    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.n_asset_locks_removed, 1);

    let out_point = dashcore::OutPoint::new(tx.txid(), 0);
    {
        let wm = wallet_manager.read().await;
        assert!(!wm
            .info(&wallet_id)
            .tracked_asset_locks
            .contains_key(&out_point));
    }

    cancel.cancel();
    handle.await.unwrap();
}

#[tokio::test]
async fn a_reinstating_reconstruction_folded_after_a_sweep_cancels_its_tombstone() {
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use tokio::sync::Notify;

    use crate::changeset::merge::Merge as _;
    use crate::test_support::{AlwaysRejectedBroadcaster, NoopTestPersister};
    use crate::wallet::asset_lock::sync::reconstruction;

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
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
        .unwrap();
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

    let tracked =
        reconstruction::reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record])
            .await;
    assert_eq!(tracked.asset_locks.len(), 1);

    let mut folded = reconstruction::remove_tracked_asset_locks_for_swept(
        &wallet_manager,
        &wallet_id,
        &[tx.txid()],
    )
    .await;
    assert!(folded.removed.contains(&out_point));
    let reinstated =
        reconstruction::reconstruct_tracked_asset_locks(&wallet_manager, &wallet_id, &[&record])
            .await;
    let reinstated_entry = reinstated.asset_locks.get(&out_point).unwrap();
    assert_ne!(reinstated_entry.status, AssetLockStatus::Consumed);
    folded.merge(reinstated);

    assert!(folded.removed.is_empty());
    assert!(folded.asset_locks.contains_key(&out_point));
}

#[tokio::test]
async fn chain_lock_processed_event_upgrades_reconstructed_lock() {
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
    use tokio::sync::Notify;

    use super::spawn_wallet_event_adapter;
    use crate::test_support::{AlwaysRejectedBroadcaster, NoopTestPersister};

    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let sdk = Arc::new(mock_testnet());
    let asset_lock_manager = AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysRejectedBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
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
        .unwrap();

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
        .unwrap();
    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.n_asset_locks, 1);

    let out_point = dashcore::OutPoint::new(tx.txid(), 0);
    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap();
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
        .unwrap();

    let observed = obs_rx.recv().await.unwrap();
    assert_eq!(observed.n_asset_locks, 1);
    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap();
        assert_eq!(lock.status, AssetLockStatus::RecoveredFromChain);
        assert!(lock.proof.is_some());
    }

    cancel.cancel();
    handle.await.unwrap();
}

#[test]
fn asset_locks_only_batch_reaches_store() {
    use dashcore::OutPoint;

    use crate::changeset::changeset::AssetLockEntry;

    let wallet_id = [3u8; 32];
    let out_point = OutPoint::new(dashcore::Txid::all_zeros(), 0);
    let mut asset_locks = super::AssetLockChangeSet::default();
    asset_locks.asset_locks.insert(
        out_point,
        AssetLockEntry {
            identity_recipient: None,
            operation_id: None,
            shielded_recipient: None,
            minimum_recipient_credits: None,
            out_point,
            transaction: fixtures::transaction(3, vec![], vec![]),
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

    let observed = obs_rx.try_recv().unwrap();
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

fn one_verdict_overlay(status: crate::wallet::identity::PaymentStatus) -> super::PaymentOverlay {
    use crate::wallet::identity::PaymentEntry;
    let mut entry = PaymentEntry::new_sent(Identifier::from([0xBB; 32]), 50_000, None);
    entry.status = status;
    super::PaymentOverlay::from([(
        Identifier::from([0xAA; 32]),
        BTreeMap::from([("deadbeef".to_string(), entry)]),
    )])
}

#[test]
fn a_verdict_reaches_a_persister_that_attests_dashpay_payments() {
    let wallet_id = [0x31u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister =
        ProbePersister::with_capabilities(obs_tx, PersistenceCapabilities::DASHPAY_PAYMENTS);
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

    let observed = obs_rx.try_recv().unwrap();
    assert_eq!(
        observed.dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Failed))
    );
    assert_eq!(observed.dashpay_identity_payments, None);
    assert_eq!(diag.persisted, Some(700));
    assert_eq!(diag.faulted, 0);
}

/// A fork is reported once, so the payment it returns to pending is
/// decided once. When the store rejects that round the truncation is
/// offered again; the payment row has to come with it, or the store
/// keeps a confirmed payment for a transaction no block holds.
#[test]
fn should_offer_the_payment_a_rejected_truncation_returned_to_pending_again() {
    use crate::changeset::PersistenceCapabilities;
    use crate::wallet::identity::PaymentStatus;
    let wallet_id = [0x35u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::with_capabilities(
        obs_tx,
        PersistenceCapabilities::CORE_CHAIN_TRUNCATION
            .union(PersistenceCapabilities::DASHPAY_PAYMENTS),
    );
    persister.fail_next(wallet_id);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);
    let truncation = super::ChainTruncation {
        height: 600,
        txids: Vec::new(),
        unconfirmed_txids: Vec::new(),
        restored_outpoints: Vec::new(),
    };

    let mut rejected_round = BTreeMap::new();
    rejected_round.insert(
        wallet_id,
        WalletBatch {
            core: CoreChangeSet {
                truncations: vec![truncation.clone()],
                ..CoreChangeSet::default()
            },
            asset_locks: AssetLockChangeSet::default(),
            payments: one_verdict_overlay(PaymentStatus::Pending),
            advance_epoch: None,
        },
    );
    commit_batch(
        &persister,
        rejected_round,
        1,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );
    assert!(
        obs_rx
            .try_recv()
            .expect("the round reaches store()")
            .rejected
    );

    commit_batch(
        &persister,
        one_wallet_batch(wallet_id, watermark_with_rows(700, 700)),
        2,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );
    let retried = obs_rx.try_recv().expect("the next round reaches store()");
    assert_eq!(retried.truncations, vec![truncation]);
    assert_eq!(
        retried.dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Pending)),
        "the payment the truncation returned to pending rides the retry"
    );

    commit_batch(
        &persister,
        one_wallet_batch(wallet_id, watermark_with_rows(701, 701)),
        3,
        &mut fault,
        &sync_fault,
        &freeze_logged,
        &mut Vec::new(),
    );
    let after = obs_rx.try_recv().expect("the third round reaches store()");
    assert_eq!(
        after.dashpay_payments, None,
        "a row a store accepted is not offered again"
    );
}

/// What the store sees on the round after one it rejected, when the
/// rejected round carried `rejected` and the next one carries `next`.
fn payments_stored_after_a_rejected_round(
    rejected: super::PaymentOverlay,
    next: super::PaymentOverlay,
) -> Option<super::PaymentOverlay> {
    let wallet_id = [0x36u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::DASHPAY_PAYMENTS,
    );
    persister.fail_next(wallet_id);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    for (seq, payments) in [(1, rejected), (2, next)] {
        let mut batch = BTreeMap::new();
        batch.insert(
            wallet_id,
            WalletBatch {
                core: watermark_with_rows(700 + seq as u32, 700 + seq as u32),
                asset_locks: AssetLockChangeSet::default(),
                advance_epoch: None,
                payments,
            },
        );
        commit_batch(
            &persister,
            batch,
            seq,
            &mut fault,
            &sync_fault,
            &freeze_logged,
            &mut Vec::new(),
        );
    }
    assert!(obs_rx.try_recv().expect("the first round").rejected);
    obs_rx
        .try_recv()
        .expect("the second round")
        .dashpay_payments
}

/// What the store sees over three rounds when the first is refused for
/// good and carries a truncation with the payment it returned to
/// pending, and the second is refused the way `second` says.
fn rounds_after_a_refused_reversal(second: fn(&ProbePersister, WalletId)) -> Vec<StoreObserved> {
    use crate::changeset::PersistenceCapabilities;
    use crate::wallet::identity::PaymentStatus;
    let wallet_id = [0x37u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::with_capabilities(
        obs_tx,
        PersistenceCapabilities::CORE_CHAIN_TRUNCATION
            .union(PersistenceCapabilities::DASHPAY_PAYMENTS),
    );
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);

    let mut stored = Vec::new();
    for seq in 0..3usize {
        let mut core = watermark_with_rows(700 + seq as u32, 700 + seq as u32);
        let mut payments = super::PaymentOverlay::default();
        match seq {
            0 => {
                core.truncations = vec![super::ChainTruncation {
                    height: 600,
                    txids: Vec::new(),
                    unconfirmed_txids: Vec::new(),
                    restored_outpoints: Vec::new(),
                }];
                payments = one_verdict_overlay(PaymentStatus::Pending);
                persister.fail_next(wallet_id);
            }
            1 => second(&persister, wallet_id),
            _ => {}
        }
        let mut batch = BTreeMap::new();
        batch.insert(
            wallet_id,
            WalletBatch {
                core,
                asset_locks: AssetLockChangeSet::default(),
                advance_epoch: None,
                payments,
            },
        );
        commit_batch(
            &persister,
            batch,
            seq,
            &mut fault,
            &sync_fault,
            &freeze_logged,
            &mut Vec::new(),
        );
        stored.push(obs_rx.try_recv().expect("the round reaches store()"));
    }
    assert!(stored[0].rejected && stored[1].rejected);
    assert_eq!(
        stored[1].dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Pending)),
        "the second round carries the row the first one could not store"
    );
    stored
}

/// A store can refuse a carried row for good — its identity was removed
/// while the row waited. Offered again with every round, the row would
/// take each of them down, the truncation with it.
#[test]
fn should_stop_offering_a_carried_reversal_the_store_refuses_for_good() {
    let stored = rounds_after_a_refused_reversal(|persister, wallet_id| {
        persister.fail_next(wallet_id);
    });

    let third = &stored[2];
    assert!(!third.rejected, "the round after the refusal goes through");
    assert_eq!(
        third.dashpay_payments, None,
        "a row refused for good is not offered a third time"
    );
    assert_eq!(
        third.truncations, stored[0].truncations,
        "and the truncation it rode with is applied"
    );
}

/// The round that gives a carried row up can hold a reversal of its
/// own, from a second fork. That one has been refused once, not twice,
/// and nothing reports its fork again either.
#[test]
fn should_keep_a_fresh_reversal_when_a_carried_one_is_given_up() {
    use crate::wallet::identity::{PaymentEntry, PaymentStatus};
    let wallet_id = [0x38u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::with_capabilities(
        obs_tx,
        crate::changeset::PersistenceCapabilities::DASHPAY_PAYMENTS,
    );
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
    let freeze_logged = AtomicBool::new(false);
    let fresh = super::PaymentOverlay::from([(
        Identifier::from([0xCC; 32]),
        BTreeMap::from([(
            "cafe".to_string(),
            PaymentEntry::new_sent(Identifier::from([0xDD; 32]), 70_000, None),
        )]),
    )]);

    let rounds = [
        (one_verdict_overlay(PaymentStatus::Pending), true),
        (fresh.clone(), true),
        (super::PaymentOverlay::default(), false),
    ];
    let mut stored = Vec::new();
    for (seq, (payments, refused)) in rounds.into_iter().enumerate() {
        if refused {
            persister.fail_next(wallet_id);
        }
        let mut batch = BTreeMap::new();
        batch.insert(
            wallet_id,
            WalletBatch {
                core: watermark_with_rows(700 + seq as u32, 700 + seq as u32),
                asset_locks: AssetLockChangeSet::default(),
                advance_epoch: None,
                payments,
            },
        );
        commit_batch(
            &persister,
            batch,
            seq,
            &mut fault,
            &sync_fault,
            &freeze_logged,
            &mut Vec::new(),
        );
        stored.push(obs_rx.try_recv().expect("the round reaches store()"));
    }

    assert_eq!(
        stored[1].dashpay_payments.as_ref().map(BTreeMap::len),
        Some(2),
        "the refused round held the carried row and its own"
    );
    assert_eq!(
        stored[2].dashpay_payments,
        Some(fresh),
        "its own row is offered again, the carried one is not"
    );
}

/// A store that is merely busy has said nothing about the row, so it is
/// offered until a store answers.
#[test]
fn should_keep_offering_a_carried_reversal_through_a_transient_failure() {
    use crate::wallet::identity::PaymentStatus;
    let stored = rounds_after_a_refused_reversal(|persister, wallet_id| {
        persister.fail_next_transiently(wallet_id);
    });

    assert_eq!(
        stored[2].dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Pending)),
    );
}

/// A swept or confirmed payment of a rejected round is re-derived by the
/// scan the frozen watermark forces at the next start, so it is not
/// carried: only the verdict nothing reports twice is.
#[test]
fn should_not_offer_a_verdict_the_next_scan_re_derives_again() {
    use crate::wallet::identity::PaymentStatus;
    for status in [PaymentStatus::Failed, PaymentStatus::Confirmed] {
        assert_eq!(
            payments_stored_after_a_rejected_round(
                one_verdict_overlay(status),
                super::PaymentOverlay::default(),
            ),
            None,
            "{status:?}"
        );
    }
}

/// The payment was mined again before the retry: the round that says so
/// is the newer word on the row.
#[test]
fn should_store_the_newer_verdict_over_a_carried_return_to_pending() {
    use crate::wallet::identity::PaymentStatus;
    assert_eq!(
        payments_stored_after_a_rejected_round(
            one_verdict_overlay(PaymentStatus::Pending),
            one_verdict_overlay(PaymentStatus::Confirmed),
        ),
        Some(one_verdict_overlay(PaymentStatus::Confirmed)),
    );
}

#[test]
fn a_verdict_is_withheld_from_a_persister_without_dashpay_payments() {
    let wallet_id = [0x32u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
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

    let observed = obs_rx.try_recv().unwrap();
    assert_eq!(observed.dashpay_payments, None);
    assert_eq!(observed.dashpay_identity_payments, None);
    assert_eq!(diag.persisted, Some(700));
    assert_eq!(diag.frozen, None);
    assert_eq!(diag.faulted, 0);
    assert!(!sync_fault.load(Ordering::Relaxed));
}

#[test]
fn a_withheld_verdict_alone_never_reaches_the_store() {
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
    assert!(obs_rx.try_recv().is_err());
}

#[test]
fn a_verdict_alone_still_reaches_a_capable_store() {
    let wallet_id = [0x34u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister =
        ProbePersister::with_capabilities(obs_tx, PersistenceCapabilities::DASHPAY_PAYMENTS);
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
    let observed = obs_rx.try_recv().unwrap();
    assert_eq!(
        observed.dashpay_payments,
        Some(one_verdict_overlay(PaymentStatus::Confirmed))
    );
    assert_eq!(observed.dashpay_identity_payments, None);
}

#[test]
fn undeclared_sweep_capability_reports_the_watermark_as_frozen_not_rejected() {
    let wallet_id = [9u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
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
        winner_dropped: false,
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

    let observed = obs_rx.try_recv().unwrap();
    assert!(!observed.rejected);
    assert_eq!(observed.synced_height, None);
    assert_eq!(diag.persisted, None);
    assert_eq!(diag.frozen, Some(600));
    assert_eq!(diag.rejected, None);
    assert_eq!(diag.faulted, 1);
    assert!(sync_fault.load(Ordering::Relaxed));
    let line = diag.to_string();
    assert!(line.contains("synced_height_frozen=Some(600)"), "{line}");
    assert!(line.contains("synced_height_rejected=None"), "{line}");
}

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

    let observed = obs_rx.try_recv().unwrap();
    assert!(observed.rejected);
    assert_eq!(observed.synced_height, Some(500));

    assert_eq!(diag.persisted, None);
    assert_eq!(diag.rejected, Some(500));
    assert_eq!(diag.frozen, None);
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

    assert!(fault.is_faulted(&wallet_id));
    assert!(sync_fault.load(Ordering::Relaxed));
    assert!(freeze_logged.load(Ordering::Relaxed));
}

#[test]
fn guard_stripped_watermark_is_reported_as_frozen_not_persisted() {
    let wallet_id = [9u8; 32];
    let (obs_tx, mut obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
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

    assert_eq!(diag.persisted, None);
    assert_eq!(diag.frozen, Some(900));
    assert_eq!(diag.rejected, None);
    assert_eq!(diag.faulted, 1);

    let observed = obs_rx.try_recv().unwrap();
    assert_eq!(observed.synced_height, None);
    assert_eq!(observed.last_processed_height, Some(900));

    let line = diag.to_string();
    assert!(line.contains("synced_height_persisted=None"), "{line}");
    assert!(line.contains("synced_height_frozen=Some(900)"), "{line}");
}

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
    assert!(obs_rx.try_recv().is_err());
}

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

    assert_eq!(diag.persisted, Some(10));
    assert_eq!(diag.rejected, Some(20));
    assert_eq!(diag.wallets, 2);
    assert_eq!(diag.folded, 2);
    assert!(!fault.is_faulted(&healthy));
    assert!(fault.is_faulted(&rejecting));
}

#[test]
fn repeat_rejection_of_a_faulted_wallet_counts_once() {
    let wallet_id = [9u8; 32];
    let (obs_tx, _obs_rx) = unbounded_channel();
    let persister = ProbePersister::new(obs_tx);
    persister.fail_next(wallet_id);
    let sync_fault = AtomicBool::new(false);
    let mut fault = AdapterFaultState::default();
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
    assert_eq!(diag.faulted, 1);
    assert_eq!(diag.frozen, Some(700));
    assert_eq!(diag.rejected, None);
}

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

use super::sent_payment_verdict_tests::{
    chainlocked_reinstatement, owner, sent_transaction, stored_status, sweep_of,
    wallet_with_payment,
};
use crate::wallet::identity::{PaymentDirection, PaymentStatus};

fn sweep_and_payments_probe(obs: UnboundedSender<StoreObserved>) -> Arc<ProbePersister> {
    Arc::new(ProbePersister::with_capabilities(
        obs,
        PersistenceCapabilities::CORE_SWEEP_REMOVAL
            .union(PersistenceCapabilities::DASHPAY_PAYMENTS),
    ))
}

async fn one_drained_round(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    events: Vec<WalletEvent>,
) -> StoreObserved {
    let (tx, rx) = unbounded_channel::<WalletEvent>();
    for event in events {
        tx.send(event).unwrap();
    }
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
    assert!(obs_rx.try_recv().is_err());
    observed
}

fn sole_verdict_row(observed: &StoreObserved, txid: &str) -> PaymentStatus {
    let overlay = observed
        .dashpay_payments
        .as_ref()
        .expect("the round must carry the overlay");
    assert_eq!(overlay.len(), 1);
    let rows = overlay.get(&owner()).unwrap();
    assert_eq!(rows.len(), 1);
    let status = rows.get(txid).unwrap().status;
    assert_eq!(observed.dashpay_identity_payments, None);
    status
}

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
    assert_eq!(sole_verdict_row(&observed, &txid), PaymentStatus::Confirmed);
    assert_eq!(observed.n_sweeps, 0);
    assert_eq!(observed.n_records, 1);
    assert_eq!(observed.last_processed_height, Some(1_499_060));
    assert!(!observed.rejected);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed
    );
}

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
    assert_eq!(sole_verdict_row(&observed, &txid), PaymentStatus::Failed);
    assert_eq!(observed.n_sweeps, 1);
    assert_eq!(observed.last_processed_height, Some(1_499_060));
    assert!(!observed.rejected);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Failed
    );
}
