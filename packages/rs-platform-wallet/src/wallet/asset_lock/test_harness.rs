//! Shared test harness and reusable doubles for `wallet::asset_lock` tests.
//!
//! Built on `crate::test_support::persisters::{RecordingPersister, GatedPersister}`
//! and `crate::test_support::doubles::{ScriptedBroadcaster, mock_testnet_sdk}`.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{BlockHash, OutPoint, Transaction, TxIn, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::{ManagedWalletInfo, Wallet};
use key_wallet_manager::WalletManager;
use tokio::sync::{Notify, RwLock};

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::{
    ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceCapabilities,
    PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::test_support::doubles::{mock_testnet_sdk, ScriptedBroadcaster};
use crate::test_support::persisters::{RecordingPersister, RecordingStore};
use crate::test_support::{funded_wallet_manager, WalletSigner};
use crate::util::lock_unpoisoned;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

use super::manager::AssetLockManager;
use super::sync::locate::{HeaderLookup, Located, MinedHeightLocator};
use super::tracked::{AssetLockStatus, TrackedAssetLock};

// ---------------------------------------------------------------------------
// Fixture constructors
// ---------------------------------------------------------------------------

pub(super) fn block_hash(seed: u8) -> BlockHash {
    let mut bytes = [0u8; 32];
    bytes[0] = seed;
    bytes[31] = seed.wrapping_add(1);
    BlockHash::from_byte_array(bytes)
}

pub(super) fn dummy_tx(seed: u8) -> Transaction {
    dummy_tx_spending(&[OutPoint::new(Txid::from([seed; 32]), 0)])
}

pub(super) fn dummy_tx_spending(inputs: &[OutPoint]) -> Transaction {
    Transaction {
        version: 3,
        lock_time: 0,
        input: inputs
            .iter()
            .copied()
            .map(|previous_output| TxIn {
                previous_output,
                ..Default::default()
            })
            .collect(),
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

pub(super) fn bip44_account_type(index: u32) -> AccountType {
    AccountType::Standard {
        index: ChildIndex::new(index).expect("valid child index"),
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

pub(super) fn tx_record(
    tx: Transaction,
    account_type: AccountType,
    context: TransactionContext,
) -> TransactionRecord {
    TransactionRecord::new(
        tx,
        account_type,
        context,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    )
}

pub(super) fn in_block_context(height: u32, hash: BlockHash) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(height, hash, 0))
}

pub(super) fn chain_locked_context(height: u32, hash: BlockHash) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(height, hash, 0))
}

pub(super) fn chain_lock_at(height: u32) -> ChainLock {
    ChainLock {
        block_height: height,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0u8; 96]),
    }
}

pub(super) fn chain_proof(out_point: OutPoint, height: u32) -> AssetLockProof {
    AssetLockProof::Chain(ChainAssetLockProof {
        core_chain_locked_height: height,
        out_point,
    })
}

pub(super) fn instant_proof(tx: Transaction, vout: u32) -> AssetLockProof {
    AssetLockProof::Instant(InstantAssetLockProof::new(InstantLock::default(), tx, vout))
}

pub(super) fn tracked_lock(
    out_point: OutPoint,
    transaction: Transaction,
    funding_type: AssetLockFundingType,
    status: AssetLockStatus,
    proof: Option<AssetLockProof>,
) -> TrackedAssetLock {
    TrackedAssetLock {
        operation_id: None,
        shielded_recipient: None,
        out_point,
        transaction,
        account_index: 0,
        funding_type,
        identity_index: 0,
        amount: 1_000_000,
        status,
        proof,
    }
}

/// Build a [`RecordingPersister`] whose `load()` returns `wallet_id`'s
/// `ClientWalletStartState` (folding committed `AssetLockChangeSet`s into
/// `unused_asset_locks` when `replay_committed_locks` is true).
pub(super) fn wallet_recording_persister(
    wallet: Wallet,
    core_wallet: ManagedWalletInfo,
    wallet_id: WalletId,
    capabilities: PersistenceCapabilities,
    commits_inline: bool,
    replay_committed_locks: bool,
) -> Arc<RecordingPersister> {
    let store = Arc::new(RecordingStore::default());
    let store_for_load = Arc::clone(&store);
    let mut p = RecordingPersister::over(store).attesting(capabilities);
    if commits_inline {
        p = p.committing_inline();
    }
    p = p.loading(move || {
        let mut unused_asset_locks: BTreeMap<u32, BTreeMap<OutPoint, TrackedAssetLock>> =
            BTreeMap::new();
        if replay_committed_locks {
            for cs in store_for_load.committed(&wallet_id) {
                if let Some(al) = cs.asset_locks {
                    for (op, entry) in al.asset_locks {
                        unused_asset_locks
                            .entry(entry.account_index)
                            .or_default()
                            .insert(
                                op,
                                TrackedAssetLock {
                                    operation_id: entry.operation_id,
                                    out_point: entry.out_point,
                                    transaction: entry.transaction,
                                    account_index: entry.account_index,
                                    funding_type: entry.funding_type,
                                    identity_index: entry.identity_index,
                                    amount: entry.amount_duffs,
                                    status: entry.status,
                                    proof: entry.proof,
                                    shielded_recipient: entry.shielded_recipient,
                                },
                            );
                    }
                    for removed in al.removed {
                        for locks in unused_asset_locks.values_mut() {
                            locks.remove(&removed);
                        }
                    }
                }
            }
        }
        ClientStartState {
            wallets: BTreeMap::from([(
                wallet_id,
                ClientWalletStartState {
                    wallet: wallet.clone(),
                    wallet_info: core_wallet.clone(),
                    identity_manager: IdentityManagerStartState::default(),
                    unused_asset_locks,
                    unconfirmed_outgoing_txs: Vec::new(),
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: BTreeMap::new(),
                },
            )]),
            ..Default::default()
        }
    });
    Arc::new(p)
}

/// Extract stored asset-lock outpoints across all stored changesets of `persister`.
pub(super) fn stored_lock_outpoints(persister: &RecordingPersister) -> Vec<OutPoint> {
    persister
        .stored()
        .into_iter()
        .filter_map(|(_, cs)| cs.asset_locks)
        .flat_map(|al| al.asset_locks.into_keys())
        .collect()
}

/// Extract removed asset-lock outpoints across all stored changesets of `persister`.
pub(super) fn removed_lock_outpoints(persister: &RecordingPersister) -> Vec<OutPoint> {
    persister
        .stored()
        .into_iter()
        .filter_map(|(_, cs)| cs.asset_locks)
        .flat_map(|al| al.removed.into_iter())
        .collect()
}

/// Outpoints of asset-lock rows currently committed for `wallet_id` on `persister`.
pub(super) fn committed_lock_outpoints(
    persister: &RecordingPersister,
    wallet_id: &WalletId,
) -> Vec<OutPoint> {
    let mut rows = std::collections::BTreeSet::new();
    for cs in persister.committed(wallet_id) {
        if let Some(al) = cs.asset_locks {
            rows.extend(al.asset_locks.keys().copied());
            for removed in al.removed {
                rows.remove(&removed);
            }
        }
    }
    rows.into_iter().collect()
}

// ---------------------------------------------------------------------------
// AssetLockHarness
// ---------------------------------------------------------------------------

pub(super) struct AssetLockHarness<B: TransactionBroadcaster + ?Sized = ScriptedBroadcaster> {
    pub manager: AssetLockManager<B>,
    pub wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub wallet_id: WalletId,
    pub lock_notify: Arc<Notify>,
    pub broadcaster: Arc<B>,
    pub signer: WalletSigner,
}

impl AssetLockHarness<ScriptedBroadcaster> {
    pub(super) async fn funded_with(
        broadcaster: Arc<ScriptedBroadcaster>,
        persistence: Arc<dyn PlatformWalletPersistence>,
    ) -> Self {
        let (wallet_manager, wallet_id, _gen, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        Self::over(
            Arc::new(mock_testnet_sdk()),
            wallet_manager,
            wallet_id,
            signer,
            broadcaster,
            persistence,
        )
    }

    pub(super) async fn funded_recording(
        broadcaster: Arc<ScriptedBroadcaster>,
    ) -> (Self, Arc<RecordingPersister>) {
        let (wallet_manager, wallet_id, _gen, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let (wallet, core_wallet) = {
            let wm = wallet_manager.read().await;
            let (w, i) = wm.get_wallet_and_info(&wallet_id).expect("wallet");
            (w.clone(), i.core_wallet.clone())
        };
        let persister = wallet_recording_persister(
            wallet,
            core_wallet,
            wallet_id,
            PersistenceCapabilities::WALLET_DRAIN,
            true,
            true,
        );
        let harness = Self::over(
            Arc::new(mock_testnet_sdk()),
            wallet_manager,
            wallet_id,
            signer,
            broadcaster,
            Arc::clone(&persister) as _,
        );
        (harness, persister)
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockHarness<B> {
    pub(super) fn over(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        signer: WalletSigner,
        broadcaster: Arc<B>,
        persistence: Arc<dyn PlatformWalletPersistence>,
    ) -> Self {
        let lock_notify = Arc::new(Notify::new());
        let manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&lock_notify),
            Arc::clone(&broadcaster),
            WalletPersister::new(wallet_id, persistence),
        );
        Self {
            manager,
            wallet_manager,
            wallet_id,
            lock_notify,
            broadcaster,
            signer,
        }
    }

    pub(super) async fn insert_tracked(&self, lock: TrackedAssetLock) {
        self.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .insert(lock.out_point, lock);
    }

    pub(super) async fn tracked(&self, out_point: &OutPoint) -> Option<TrackedAssetLock> {
        self.wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point).cloned())
    }

    pub(super) async fn insert_bip44_record(&self, record: TransactionRecord) {
        self.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet")
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 0")
            .transactions_mut()
            .insert(record.txid, record);
    }

    pub(super) async fn set_chain_lock(&self, height: u32) {
        self.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet")
            .core_wallet
            .metadata
            .last_applied_chain_lock = Some(chain_lock_at(height));
    }

    pub(super) async fn build_and_track(
        &self,
        amount: u64,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        status: AssetLockStatus,
        proof: Option<AssetLockProof>,
    ) -> (OutPoint, Transaction, DerivationPath) {
        let (tx, path) = self
            .manager
            .build_asset_lock_transaction(amount, 0, funding_type, identity_index, &self.signer)
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(tx.txid(), 0);
        let mut lock = tracked_lock(out_point, tx.clone(), funding_type, status, proof);
        lock.amount = amount;
        lock.identity_index = identity_index;
        self.insert_tracked(lock).await;
        (out_point, tx, path)
    }
}

// ---------------------------------------------------------------------------
// ScriptedLocator (for sync/proof.rs tests)
// ---------------------------------------------------------------------------

pub(super) struct ScriptedLocator {
    default_located: Mutex<Located>,
    scripted_located: Mutex<VecDeque<Located>>,
    locate_delay: Mutex<Option<Duration>>,
    locate_calls: AtomicUsize,
    default_header: Mutex<HeaderLookup>,
    headers: Mutex<BTreeMap<u32, HeaderLookup>>,
    header_delay: Mutex<Option<Duration>>,
    header_calls: AtomicUsize,
}

impl ScriptedLocator {
    pub(super) fn answering(located: Located, header: HeaderLookup) -> Arc<Self> {
        Arc::new(Self {
            default_located: Mutex::new(located),
            scripted_located: Mutex::default(),
            locate_delay: Mutex::new(None),
            locate_calls: AtomicUsize::new(0),
            default_header: Mutex::new(header),
            headers: Mutex::default(),
            header_delay: Mutex::new(None),
            header_calls: AtomicUsize::new(0),
        })
    }

    pub(super) fn with_sequence(
        answers: impl IntoIterator<Item = Located>,
        default_located: Located,
        header: HeaderLookup,
    ) -> Arc<Self> {
        let loc = Self::answering(default_located, header);
        *lock_unpoisoned(&loc.scripted_located) = answers.into_iter().collect();
        loc
    }

    pub(super) fn set_located(&self, located: Located) {
        *lock_unpoisoned(&self.default_located) = located;
    }

    pub(super) fn set_locate_delay(&self, delay: Option<Duration>) {
        *lock_unpoisoned(&self.locate_delay) = delay;
    }

    pub(super) fn set_header(&self, height: u32, lookup: HeaderLookup) {
        lock_unpoisoned(&self.headers).insert(height, lookup);
    }

    pub(super) fn set_default_header(&self, lookup: HeaderLookup) {
        *lock_unpoisoned(&self.default_header) = lookup;
    }

    pub(super) fn set_header_delay(&self, delay: Option<Duration>) {
        *lock_unpoisoned(&self.header_delay) = delay;
    }

    pub(super) fn locate_calls(&self) -> usize {
        self.locate_calls.load(Ordering::SeqCst)
    }

    pub(super) fn header_calls(&self) -> usize {
        self.header_calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl MinedHeightLocator for ScriptedLocator {
    async fn locate(&self, _txid: &Txid) -> Located {
        self.locate_calls.fetch_add(1, Ordering::SeqCst);
        let delay = *lock_unpoisoned(&self.locate_delay);
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
        }
        lock_unpoisoned(&self.scripted_located)
            .pop_front()
            .unwrap_or_else(|| lock_unpoisoned(&self.default_located).clone())
    }

    async fn header_hash_at(&self, height: u32) -> HeaderLookup {
        self.header_calls.fetch_add(1, Ordering::SeqCst);
        let delay = *lock_unpoisoned(&self.header_delay);
        if let Some(d) = delay {
            tokio::time::sleep(d).await;
        }
        lock_unpoisoned(&self.headers)
            .get(&height)
            .cloned()
            .unwrap_or_else(|| lock_unpoisoned(&self.default_header).clone())
    }
}

// ---------------------------------------------------------------------------
// ReadinessBroadcaster (for sync/recovery.rs wait_until_ready tests)
// ---------------------------------------------------------------------------

type ReadyHook = Box<dyn Fn() + Send + Sync>;

/// Broadcaster with controllable `wait_until_ready` backed by `ScriptedBroadcaster`.
pub(super) struct ReadinessBroadcaster {
    pub inner: ScriptedBroadcaster,
    ready: AtomicBool,
    ready_notify: Notify,
    wait_calls: AtomicUsize,
    last_wait_budget: Mutex<Option<Duration>>,
    on_wait_enter: Mutex<Option<ReadyHook>>,
}

impl ReadinessBroadcaster {
    pub(super) fn new(inner: ScriptedBroadcaster, initially_ready: bool) -> Arc<Self> {
        Arc::new(Self {
            inner,
            ready: AtomicBool::new(initially_ready),
            ready_notify: Notify::new(),
            wait_calls: AtomicUsize::new(0),
            last_wait_budget: Mutex::new(None),
            on_wait_enter: Mutex::new(None),
        })
    }

    pub(super) fn mark_ready(&self) {
        self.ready.store(true, Ordering::SeqCst);
        self.ready_notify.notify_waiters();
    }

    pub(super) fn wait_calls(&self) -> usize {
        self.wait_calls.load(Ordering::SeqCst)
    }

    pub(super) fn last_wait_budget(&self) -> Option<Duration> {
        *lock_unpoisoned(&self.last_wait_budget)
    }

    pub(super) fn on_wait_enter(&self, hook: impl Fn() + Send + Sync + 'static) {
        *lock_unpoisoned(&self.on_wait_enter) = Some(Box::new(hook));
    }
}

#[async_trait]
impl TransactionBroadcaster for ReadinessBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.inner.broadcast(transaction).await
    }

    async fn wait_until_ready(&self, timeout: Duration) -> bool {
        self.wait_calls.fetch_add(1, Ordering::SeqCst);
        *lock_unpoisoned(&self.last_wait_budget) = Some(timeout);
        if let Some(hook) = lock_unpoisoned(&self.on_wait_enter).as_ref() {
            hook();
        }
        if self.ready.load(Ordering::SeqCst) {
            return true;
        }
        let notified = self.ready_notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if self.ready.load(Ordering::SeqCst) {
            return true;
        }
        tokio::select! {
            _ = &mut notified => self.ready.load(Ordering::SeqCst),
            _ = tokio::time::sleep(timeout) => self.ready.load(Ordering::SeqCst),
        }
    }
}

// ---------------------------------------------------------------------------
// HookedCoreTxPersister (for get_core_tx_record errors & interleaving tests)
// ---------------------------------------------------------------------------

type LookupHandler =
    Box<dyn Fn(usize, &Txid) -> Result<Option<TransactionRecord>, PersistenceError> + Send + Sync>;

/// Persister delegating writes/loads to `RecordingPersister` while letting a
/// test customize `get_core_tx_record` (errors, transient misses, interleaving).
pub(super) struct HookedCoreTxPersister {
    pub inner: RecordingPersister,
    lookups: AtomicUsize,
    on_lookup: LookupHandler,
}

impl HookedCoreTxPersister {
    pub(super) fn new(
        inner: RecordingPersister,
        on_lookup: impl Fn(usize, &Txid) -> Result<Option<TransactionRecord>, PersistenceError>
            + Send
            + Sync
            + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            lookups: AtomicUsize::new(0),
            on_lookup: Box::new(on_lookup),
        })
    }

    pub(super) fn lookup_count(&self) -> usize {
        self.lookups.load(Ordering::SeqCst)
    }
}

impl PlatformWalletPersistence for HookedCoreTxPersister {
    fn store_commits_inline(&self) -> bool {
        self.inner.store_commits_inline()
    }
    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.inner.persistence_capabilities()
    }
    fn store_transient_is_reissuable(&self) -> bool {
        self.inner.store_transient_is_reissuable()
    }
    fn persists_durably(&self) -> bool {
        self.inner.persists_durably()
    }
    fn store(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.inner.store(wallet_id, changeset)
    }
    fn flush(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.inner.flush(wallet_id)
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        self.inner.load()
    }
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        let idx = self.lookups.fetch_add(1, Ordering::SeqCst);
        (self.on_lookup)(idx, txid)
    }
}
