use crate::{test_support::prelude::*, WalletResult};
use dpp::prelude::AssetLockProof;
use futures::FutureExt;
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::Seed;
use std::sync::{atomic::Ordering, mpsc, Mutex};

use dashcore::{consensus::serialize, OutPoint};
use key_wallet::{
    bip32::{ChildNumber, DerivationPath},
    managed_account::transaction_record::{TransactionDirection, TransactionRecord},
    transaction_checking::{TransactionType, WalletTransactionChecker},
    wallet::{
        managed_wallet_info::{
            asset_lock_builder::AssetLockFundingAccount,
            transaction_building::AccountTypePreference,
        },
        ManagedWalletInfo, Wallet,
    },
};
use tokio::sync::Notify;

use async_trait::async_trait;
use dashcore::{Transaction, Txid};
use tokio::sync::RwLock;

#[cfg(feature = "shielded")]
use crate::test_support::orchard_address_fixture;
use crate::test_support::pinned_mock_sdk_on_network_at;
use crate::wallet::asset_lock::shielded_fee::{
    drain_lock_floor, shield_from_asset_lock_num_actions,
};
use crate::wallet::platform_addresses::minimum_address_funding_asset_lock_duffs;
use crate::wallet::PlatformWallet;
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};

use crate::wallet::asset_lock::funding_account::funding_account_type;

use crate::changeset::AssetLockRecipient;
use crate::wallet::asset_lock::HeldLifecycleGate;
use crate::wallet::core::WalletGeneration;

use crate::{
    broadcaster::{BroadcastError, TransactionBroadcaster},
    changeset::ClientWalletStartState,
};
use crate::{
    test_support::{
        funded_wallet_manager_dual_standard, funded_wallet_manager_with_contact,
        funded_wallet_manager_with_outputs, AlwaysMaybeSentBroadcaster, AlwaysOkBroadcaster,
        AlwaysRejectedBroadcaster, WalletSigner,
    },
    wallet::{
        asset_lock::{
            manager::AssetLockManager,
            tracked::{AssetLockStatus, TrackedAssetLock},
            AssetLockFunding,
        },
        core::core_fee_rate,
    },
    AssetLockFundingType, PaymentDelivery, ASSET_LOCK_FUNDING_SOURCES,
};

use crate::{
    changeset::AccountAddressPoolEntry,
    manager::restore_account_address_pools,
    wallet::address_pool_restore::{derive_through, MAX_RESTORE_GAP_FILL},
};
use key_wallet::managed_account::address_pool::AddressState;

use super::{AssetLockBuildAmount, AssetLockOperationContext, DurableCursor};

impl<B: TransactionBroadcaster> AssetLockManager<B> {
    async fn build_registration(
        &self,
        duffs: u64,
        signer: &impl ExtendedPubKeySigner,
    ) -> WalletResult<(Transaction, DerivationPath)> {
        self.build_asset_lock_transaction(
            duffs,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            signer,
        )
        .await
    }

    async fn prove_registration(
        &self,
        duffs: u64,
        signer: &impl ExtendedPubKeySigner,
    ) -> WalletResult<(AssetLockProof, DerivationPath, OutPoint)> {
        self.create_funded_asset_lock_proof(
            duffs,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            signer,
        )
        .await
    }

    async fn drain_to_shielded(
        &self,
        minimum: u64,
        signer: &impl ExtendedPubKeySigner,
        operation: &AssetLockOperationContext,
    ) -> WalletResult<(DerivationPath, OutPoint)> {
        self.broadcast_funded_asset_lock_with_operation(
            AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(minimum),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            signer,
            Some(operation),
            None,
        )
        .await
    }
}

#[test]
fn should_refuse_a_funding_key_below_a_row_the_restore_could_not_reach() {
    let wallet = Wallet::from_seed(
        Seed::new([5u8; 64]),
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .unwrap();
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
    let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
    let mut probe = info
        .accounts
        .identity_invitation
        .as_mut()
        .unwrap()
        .managed_account_type_mut()
        .address_pools_mut()
        .remove(0)
        .clone();
    let far = probe.highest_generated().map_or(0, |h| h + 1) + MAX_RESTORE_GAP_FILL + 1;
    derive_through(&mut probe, &key_source, far).unwrap();
    let mut row = probe.addresses()[&far].clone();
    row.state = AddressState::Used;

    let stats = restore_account_address_pools(
        &wallet,
        &mut info,
        vec![AccountAddressPoolEntry {
            account_type: AccountType::IdentityInvitation,
            pool_type: probe.pool_type(),
            addresses: vec![row],
        }],
    );
    assert_eq!(
        stats.funding_issuance_floors,
        BTreeMap::from([(AccountType::IdentityInvitation, far)])
    );
    let account = info.accounts.identity_invitation.as_mut().unwrap();
    let first = probe.addresses()[&0].address.clone();
    account.mark_address_used(&first);
    for pool in account.managed_account_type_mut().address_pools_mut() {
        pool.maintain_gap_limit(&key_source).unwrap();
    }

    let next = AssetLockManager::<AlwaysOkBroadcaster>::peek_next_funding_address(
        &mut info,
        AssetLockFundingType::IdentityInvitation,
        ChildIndex::ZERO,
        &stats.funding_issuance_floors,
    );

    assert_matches!(next, Err(PlatformWalletError::AssetLockTransaction(_)));
}

#[test]
fn coin_selection_shortfalls_map_to_typed_insufficient_funds() {
    use super::{map_builder_error, AssetLockError, BuilderError, SelectionError};

    match map_builder_error(
        AssetLockError::Builder(BuilderError::CoinSelection(
            SelectionError::NoUtxosAvailable,
        )),
        12_345,
    ) {
        PlatformWalletError::AssetLockInsufficientFunds {
            available,
            required,
        } => {
            assert_eq!(available, 0);
            assert_eq!(required, 12_345);
        }
        other => panic!("expected typed AssetLockInsufficientFunds, got {other:?}"),
    }

    match map_builder_error(
        AssetLockError::Builder(BuilderError::CoinSelection(
            SelectionError::InsufficientFunds {
                available: 100,
                required: 500,
            },
        )),
        999,
    ) {
        PlatformWalletError::AssetLockInsufficientFunds {
            available,
            required,
        } => {
            assert_eq!(available, 100);
            assert_eq!(required, 500);
        }
        other => panic!("expected typed AssetLockInsufficientFunds, got {other:?}"),
    }

    match map_builder_error(
        AssetLockError::Builder(BuilderError::FundsAwaitingFinality { waiting: 600 }),
        999,
    ) {
        PlatformWalletError::AssetLockFundsAwaitingFinality { waiting } => {
            assert_eq!(waiting, 600);
        }
        other => panic!("expected typed AssetLockFundsAwaitingFinality, got {other:?}"),
    }

    // A non-shortfall builder error keeps the pre-existing generic string
    // form — the typed promotion must not swallow unrelated failures.
    match map_builder_error(AssetLockError::WatchOnlyWallet, 42) {
        PlatformWalletError::AssetLockTransaction(msg) => {
            assert!(
                msg.starts_with("Asset lock builder failed: "),
                "generic form preserved, got {msg}"
            );
        }
        other => panic!("expected generic AssetLockTransaction, got {other:?}"),
    }
}

/// Persistence stub that records every stored changeset so tests can assert what the asset-lock
/// flow queued. `fail_flush` simulates a backend whose durability boundary fails; `flushes` counts
/// `flush` calls so tests can assert the invitation gate drove one.
#[derive(Default)]
struct CapturingPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    flushes: std::sync::atomic::AtomicUsize,
    fail_flush: bool,
    fail_load: std::sync::atomic::AtomicBool,
    fail_next_pool_store: std::sync::atomic::AtomicBool,
    fail_on_flush: Option<usize>,
    restored_wallet: Option<(Wallet, ManagedWalletInfo)>,
    before_remove: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// Run as a recipient assignment reaches the backend.
    on_assign: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    restore_stored_locks: std::sync::atomic::AtomicBool,
    commits_inline: bool,
    fail_remove_store: bool,
    committed_stores: std::sync::atomic::AtomicUsize,
    fail_lock_store: std::sync::atomic::AtomicBool,
    /// With `fail_lock_store`: refuse the lock store as transient (a
    /// retryable condition) rather than fatal.
    lock_store_failure_is_transient: std::sync::atomic::AtomicBool,
    /// Fail flushes from now on, without touching `fail_flush`.
    fail_flushes: std::sync::atomic::AtomicBool,
    /// With `fail_flushes`: fail them as transient (the backend keeps
    /// what it buffered) rather than fatal.
    flush_failure_is_transient: std::sync::atomic::AtomicBool,
    failed_lock_stores: Mutex<Vec<PlatformWalletChangeSet>>,
    /// Recipients committed through `assign_asset_lock_identity_recipient`.
    assigned: Mutex<Vec<(OutPoint, dpp::prelude::Identifier)>>,
    /// Addresses whose stored used mark was cleared through
    /// `release_unsent_pool_address`.
    released: Mutex<Vec<(AccountType, AddressPoolType, u32, DashAddress)>>,
    records_identity_recipients: bool,
    /// Declare exactly these capabilities instead of the fixture's.
    capabilities_override: Option<crate::changeset::PersistenceCapabilities>,
    /// Whether the backend also attests `ASSET_LOCK_SHIELDED_RECIPIENTS`.
    records_shielded_recipients: bool,
    overtaken_by: Mutex<Option<WalletPersister>>,
    overtaking_puts_back: std::sync::atomic::AtomicBool,
    flush_drops_buffer: std::sync::atomic::AtomicBool,
    flush_keeps_buffer: std::sync::atomic::AtomicBool,
    overtaking_commits: std::sync::atomic::AtomicBool,
    lock_store_fails_after_writing: bool,
    stalled_by: Mutex<Option<WalletPersister>>,
    stall_point: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    stalled_flush: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl CapturingPersistence {
    fn for_wallet(
        manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
    ) -> Self {
        let manager = manager.try_read().unwrap();
        let (wallet, info) = manager.get_wallet_and_info(&wallet_id).unwrap();
        Self {
            restored_wallet: Some((wallet.clone(), info.core_wallet.clone())),
            commits_inline: true,
            ..Default::default()
        }
    }

    fn removed_outpoints(&self) -> Vec<OutPoint> {
        self.stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .flat_map(|al| al.removed.iter().copied())
            .collect()
    }

    fn rows_on_disk(&self) -> Vec<OutPoint> {
        let mut rows = BTreeSet::new();
        for locks in self
            .stored
            .lock()
            .unwrap()
            .iter()
            .take(self.committed_stores.load(Ordering::SeqCst))
            .filter_map(|cs| cs.asset_locks.as_ref())
        {
            rows.extend(locks.asset_locks.keys().copied());
            for removed in &locks.removed {
                rows.remove(removed);
            }
        }
        rows.into_iter().collect()
    }

    fn let_stalled_flush_write(&self) {
        let stalled = self.stalled_flush.lock().unwrap().take();
        if let Some((let_go, has_returned)) = stalled {
            let_go.send(()).unwrap();
            has_returned.recv_timeout(Duration::from_secs(10)).unwrap();
        }
    }

    fn stored_outpoints(&self) -> Vec<OutPoint> {
        self.stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .flat_map(|al| al.asset_locks.keys().copied())
            .collect()
    }
}

impl CapturingPersistence {
    /// Forget the recipient the stored rows record at `out_point`, as a
    /// row rebuilt from the chain records none.
    fn forget_recipient(&self, out_point: &OutPoint) {
        for cs in self.stored.lock().unwrap().iter_mut() {
            if let Some(entry) = cs
                .asset_locks
                .as_mut()
                .and_then(|locks| locks.asset_locks.get_mut(out_point))
            {
                entry.identity_recipient = None;
            }
        }
    }

    /// The recipient the stored rows and assignments record at
    /// `out_point`, and whether a row is stored there at all (stored and
    /// not removed since).
    fn stored_recipient(&self, out_point: &OutPoint) -> (bool, Option<dpp::prelude::Identifier>) {
        let mut row = false;
        let mut recipient = None;
        for cs in self.stored.lock().unwrap().iter() {
            let Some(locks) = cs.asset_locks.as_ref() else {
                continue;
            };
            if let Some(entry) = locks.asset_locks.get(out_point) {
                row = true;
                recipient = recipient.or(entry.identity_recipient);
            }
            if locks.removed.contains(out_point) {
                row = false;
                recipient = None;
            }
        }
        let assigned = self
            .assigned
            .lock()
            .unwrap()
            .iter()
            .find(|(op, _)| op == out_point)
            .map(|(_, identity)| *identity);
        (row, recipient.or(assigned))
    }
}

impl PlatformWalletPersistence for CapturingPersistence {
    fn store_commits_inline(&self) -> bool {
        self.commits_inline
    }

    fn release_unsent_pool_address(
        &self,
        _wallet_id: WalletId,
        account_type: &AccountType,
        pool_type: AddressPoolType,
        index: u32,
        address: &DashAddress,
    ) -> Result<(), PersistenceError> {
        self.released
            .lock()
            .unwrap()
            .push((*account_type, pool_type, index, address.clone()));
        Ok(())
    }

    /// The recipient alone, at once: refused like a lock store under
    /// `fail_lock_store` and like a flush under `fail_flushes` (the
    /// backend writes what it buffered first), and refused as a
    /// constraint for a row it does not store or one recording another
    /// identity. Nothing of a refused one is kept.
    fn assign_asset_lock_identity_recipient(
        &self,
        _wallet_id: WalletId,
        out_point: OutPoint,
        identity: dpp::prelude::Identifier,
    ) -> Result<(), PersistenceError> {
        if let Some(hook) = self.on_assign.lock().unwrap().as_ref() {
            hook();
        }
        if self
            .fail_lock_store
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            if self
                .lock_store_failure_is_transient
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(PersistenceError::backend_with_kind(
                    crate::changeset::PersistenceErrorKind::Transient,
                    "simulated busy recipient assignment",
                ));
            }
            return Err(PersistenceError::backend(
                "simulated recipient assignment rollback",
            ));
        }
        if !self.commits_inline && self.fail_flushes.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(PersistenceError::backend("simulated flush failure"));
        }
        match self.stored_recipient(&out_point) {
            (false, _) => Err(PersistenceError::backend_with_kind(
                crate::changeset::PersistenceErrorKind::Constraint,
                "no asset lock row at the outpoint",
            )),
            (true, Some(recorded)) if recorded != identity => {
                Err(PersistenceError::backend_with_kind(
                    crate::changeset::PersistenceErrorKind::Constraint,
                    "the row records another identity",
                ))
            }
            (true, Some(_)) => Ok(()),
            (true, None) => {
                self.assigned.lock().unwrap().push((out_point, identity));
                Ok(())
            }
        }
    }

    fn persistence_capabilities(&self) -> crate::changeset::PersistenceCapabilities {
        if let Some(capabilities) = self.capabilities_override {
            return capabilities;
        }
        let mut capabilities = crate::changeset::PersistenceCapabilities::WALLET_DRAIN;
        if self.records_identity_recipients {
            capabilities = capabilities
                .union(crate::changeset::PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS);
        }
        if self.records_shielded_recipients {
            capabilities = capabilities
                .union(crate::changeset::PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS);
        }
        capabilities
    }

    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if !changeset.account_address_pools.is_empty()
            && self.fail_next_pool_store.swap(false, Ordering::SeqCst)
        {
            return Err(PersistenceError::backend("simulated pool store failure"));
        }
        if changeset
            .asset_locks
            .as_ref()
            .is_some_and(|locks| !locks.asset_locks.is_empty())
            && self.fail_lock_store.load(Ordering::SeqCst)
        {
            self.failed_lock_stores.lock().unwrap().push(changeset);
            if self
                .lock_store_failure_is_transient
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(PersistenceError::backend_with_kind(
                    crate::changeset::PersistenceErrorKind::Transient,
                    "simulated busy lock store",
                ));
            }
            return Err(PersistenceError::backend("simulated lock store rollback"));
        }
        if changeset
            .asset_locks
            .as_ref()
            .is_some_and(|locks| !locks.removed.is_empty())
        {
            if self.fail_remove_store {
                return Err(PersistenceError::backend("simulated removal store failure"));
            }
            if let Some(hook) = self.before_remove.lock().unwrap().as_ref() {
                hook();
            }
        }
        let fails_after_writing = self.lock_store_fails_after_writing
            && changeset
                .asset_locks
                .as_ref()
                .is_some_and(|locks| !locks.asset_locks.is_empty());
        let mut stored = self.stored.lock().unwrap();
        stored.push(changeset);
        if self.commits_inline || fails_after_writing {
            self.committed_stores.store(stored.len(), Ordering::SeqCst);
        }
        if fails_after_writing {
            return Err(PersistenceError::backend(
                "simulated failure after the row was written",
            ));
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let count = self.flushes.fetch_add(1, Ordering::SeqCst) + 1;
        let stall_point = self.stall_point.lock().unwrap().take();
        if let Some((entered, let_go)) = stall_point {
            let taken = self.stored.lock().unwrap().clone();
            entered.send(()).unwrap();
            let_go.recv_timeout(Duration::from_secs(10)).unwrap();
            let mut stored = self.stored.lock().unwrap();
            stored.extend(taken);
            self.committed_stores.store(stored.len(), Ordering::SeqCst);
            return Ok(());
        }
        let stalled_by = self.stalled_by.lock().unwrap().take();
        if let Some(persister) = stalled_by {
            let (entered, has_entered) = mpsc::channel();
            let (let_go, released) = mpsc::channel();
            let (returned, has_returned) = mpsc::channel();
            *self.stall_point.lock().unwrap() = Some((entered, released));
            std::thread::spawn(move || {
                let flushed = persister.flush();
                flushed.as_ref().unwrap();
                let _ = returned.send(());
            });
            has_entered
                .recv_timeout(Duration::from_secs(10))
                .expect("the other flush is inside the backend");
            *self.stalled_flush.lock().unwrap() = Some((let_go, has_returned));
            return Ok(());
        }
        let overtaking = self.overtaken_by.lock().unwrap().take();
        if let Some(persister) = overtaking {
            if self.overtaking_commits.load(Ordering::SeqCst) {
                persister.flush().unwrap();
                return Err(PersistenceError::backend("simulated flush failure"));
            } else if self.overtaking_puts_back.load(Ordering::SeqCst) {
                self.flush_keeps_buffer.store(true, Ordering::SeqCst);
                let overtook = persister.flush();
                self.flush_keeps_buffer.store(false, Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| error.is_transient()));
            } else {
                self.flush_drops_buffer.store(true, Ordering::SeqCst);
                let overtook = persister.flush();
                self.flush_drops_buffer.store(false, Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| !error.is_transient()));
                return Ok(());
            }
        }
        if self.flush_drops_buffer.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("the database is corrupt"));
        }
        if self.flush_keeps_buffer.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Transient,
                "the database is busy",
            ));
        }
        if self.fail_flush
            || self.fail_on_flush == Some(count)
            || self.fail_flushes.load(std::sync::atomic::Ordering::SeqCst)
        {
            if self
                .flush_failure_is_transient
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(PersistenceError::backend_with_kind(
                    crate::changeset::PersistenceErrorKind::Transient,
                    "simulated busy flush",
                ));
            }
            return Err(PersistenceError::backend("simulated flush failure"));
        }
        self.committed_stores
            .store(self.stored.lock().unwrap().len(), Ordering::SeqCst);
        self.let_stalled_flush_write();
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if self.fail_load.load(Ordering::SeqCst) {
            return Err(PersistenceError::backend("simulated restore failure"));
        }
        let mut state = ClientStartState::default();
        if let Some((wallet, info)) = &self.restored_wallet {
            state.wallets.insert(
                wallet.compute_wallet_id(),
                ClientWalletStartState {
                    dashpay_backfill: Default::default(),
                    funding_issuance_floors: Default::default(),
                    wallet: wallet.clone(),
                    wallet_info: info.clone(),
                    identity_manager: Default::default(),
                    unused_asset_locks: Default::default(),
                    unconfirmed_outgoing_txs: Vec::new(),
                },
            );
        }
        if self.restore_stored_locks.load(Ordering::SeqCst) {
            let wallet = state.wallets.values_mut().next().unwrap();
            for cs in self
                .stored
                .lock()
                .unwrap()
                .iter()
                .take(self.committed_stores.load(Ordering::SeqCst))
                .filter_map(|cs| cs.asset_locks.as_ref())
            {
                for entry in cs.asset_locks.values() {
                    wallet
                        .unused_asset_locks
                        .entry(entry.account_index)
                        .or_default()
                        .insert(
                            entry.out_point,
                            TrackedAssetLock {
                                platform_address_recipients: None,
                                operation_id: entry.operation_id,
                                out_point: entry.out_point,
                                transaction: entry.transaction.clone(),
                                account_index: entry.account_index,
                                funding_type: entry.funding_type,
                                identity_index: entry.identity_index,
                                amount: entry.amount_duffs,
                                status: entry.status.clone(),
                                proof: entry.proof.clone(),
                                shielded_recipient: entry.shielded_recipient,
                                identity_recipient: entry.identity_recipient,
                                minimum_recipient_credits: entry.minimum_recipient_credits,
                            },
                        );
                }
                for removed in &cs.removed {
                    for locks in wallet.unused_asset_locks.values_mut() {
                        locks.remove(removed);
                    }
                }
            }
        }
        Ok(state)
    }
}

/// Broadcaster that succeeds and counts its calls, so a test can assert
/// an abandoned build never reached the wire.
#[derive(Default)]
struct CountingOkBroadcaster {
    calls: std::sync::atomic::AtomicUsize,
}

impl CountingOkBroadcaster {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl TransactionBroadcaster for CountingOkBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(transaction.txid())
    }
}

/// Broadcaster that PARKS inside `broadcast` — the production suspension the in-broadcast fence
/// exists to cover. Signals `entered` once it has the transaction (manager guard already dropped,
/// nothing submitted) and waits on `release` before returning.
struct GatedBroadcaster {
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
}

#[async_trait]
impl TransactionBroadcaster for GatedBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.entered.wait().await;
        self.release.wait().await;
        Ok(transaction.txid())
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_notify_speculation_before_network_acceptance() {
    for drain in [false, true] {
        let (wallet_manager, wallet_id, _, signer) = fixtures::funded_bip44().await;
        let entered = Arc::new(tokio::sync::Barrier::new(2));
        let (manager, persistence) = asset_lock_manager_over(
            wallet_manager,
            wallet_id,
            Arc::new(GatedBroadcaster {
                entered: entered.clone(),
                release: Arc::new(tokio::sync::Barrier::new(2)),
            }),
        );
        let operation = Arc::new(AssetLockOperationContext::new([0x71; 16]));
        let _registration = manager.register_wallet_drain_operation(operation.clone());
        let funding = if drain {
            manager.begin_wallet_drain(&operation).await.unwrap();
            AssetLockFunding::DrainWalletBalance {
                minimum_recipient_credits: None,
                account_index: 0,
                minimum_lock_duffs: Some(1),
                operation: operation.clone(),
            }
        } else {
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            }
        };
        let built = Mutex::new(Vec::new());
        let on_built = |out_point| built.lock().unwrap().push(out_point);
        let (dispatch_tx, mut dispatch_rx) = tokio::sync::oneshot::channel();
        let persisted_at_dispatch = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let drain_out_point_at_dispatch = Arc::new(Mutex::new(None));
        let persisted_at_dispatch_callback = Arc::clone(&persisted_at_dispatch);
        let drain_out_point_at_dispatch_callback = Arc::clone(&drain_out_point_at_dispatch);
        let persistence_for_dispatch = Arc::clone(&persistence);
        let operation_for_dispatch = operation.clone();
        let resolve = manager.resolve_funding_observing_out_point(
            funding,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            Some(AssetLockRecipient::Shielded(
                orchard_address_fixture(0x71).to_raw_bytes(),
            )),
            &signer,
            Some(&on_built),
            |out_point| {
                persisted_at_dispatch_callback.store(
                    persistence_for_dispatch
                        .stored_outpoints()
                        .contains(&out_point),
                    Ordering::SeqCst,
                );
                if drain {
                    *drain_out_point_at_dispatch_callback.lock().unwrap() =
                        operation_for_dispatch.snapshot().out_point;
                }
                dispatch_tx.send(out_point).unwrap();
            },
        );
        tokio::pin!(resolve);
        tokio::select! {
            _ = &mut resolve => panic!("acceptance is withheld"),
            _ = entered.wait() => {}
        }

        let out_point = dispatch_rx.try_recv().unwrap();
        assert_eq!(*built.lock().unwrap(), vec![out_point]);
        assert!(persisted_at_dispatch.load(Ordering::SeqCst));
        assert!(persistence.stored_outpoints().contains(&out_point));
        let rows = manager.list_tracked_locks().await;
        let row = rows.iter().find(|row| row.out_point == out_point).unwrap();
        assert_eq!(row.status, AssetLockStatus::Built);
        if drain {
            assert_eq!(
                *drain_out_point_at_dispatch.lock().unwrap(),
                Some(out_point)
            );
            assert_eq!(operation.snapshot().out_point, Some(out_point));
        }
    }
}

async fn catch_up_past_the_reservation_ttl(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    height: u32,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    let mut wm = wallet_manager.write().await;
    let info = wm.info_mut(&wallet_id);
    info.core_wallet.update_last_processed_height(height);
    info.core_wallet.update_synced_height(height);
}

async fn the_only_funded_outpoint(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> OutPoint {
    let wm = wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).unwrap();
    let utxos = &info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .unwrap()
        .utxos;
    assert_eq!(utxos.len(), 1);
    *utxos.keys().next().unwrap()
}

#[tokio::test]
async fn a_suspended_asset_lock_fences_its_inputs_against_a_competing_build() {
    let (wallet_manager, wallet_id, _generation, signer) = fixtures::funded_bip44().await;
    let funded = the_only_funded_outpoint(&wallet_manager, wallet_id).await;

    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let (parked_manager, _p1) = asset_lock_manager_over(
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(GatedBroadcaster {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    );
    let (competing_manager, _p2) = asset_lock_manager_over(
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );

    let parked = async {
        parked_manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
    };

    let competitor = async {
        entered.wait().await;
        catch_up_past_the_reservation_ttl(&wallet_manager, wallet_id, 17_000).await;

        let racing = competing_manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await;
        release.wait().await;
        racing
    };

    let (sent, racing) = tokio::join!(parked, competitor);

    match racing {
        Err(PlatformWalletError::InputMidBroadcast { outpoint }) => assert_eq!(outpoint, funded),
        other => panic!(
            "a competing asset-lock build must be refused while the original is \
             mid-broadcast — unfenced, it returned a second signed lock spending \
             the same input, got {other:?}"
        ),
    }

    assert!(
        sent.is_ok(),
        "the parked asset lock itself must complete normally, got {sent:?}"
    );
}

async fn coinjoin_funded_asset_lock_manager<B: TransactionBroadcaster>(
    broadcaster: Arc<B>,
) -> (
    Arc<AssetLockManager<B>>,
    crate::test_support::WalletSigner,
    Arc<CapturingPersistence>,
) {
    let persistence = Arc::new(CapturingPersistence::default());
    let (wallet_manager, wallet_id, generation, signer) =
        crate::test_support::funded_coinjoin_wallet_manager().await;

    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(AssetLockManager::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    ));

    (manager, signer, persistence)
}

#[tokio::test]
async fn undersized_drain_abandoned_before_broadcast() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;

    let result = manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(u64::MAX),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            None,
        )
        .await;
    let err = result.unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::AssetLockInsufficientFunds {
            required: u64::MAX,
            ..
        }
    );
    assert_eq!(err.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0);
    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        assert!(
            info.tracked_asset_locks.is_empty(),
            "an abandoned drain must not leave a tracked row, got {:?}",
            info.tracked_asset_locks
        );
    }
    assert!(persistence.removed_outpoints().is_empty());

    manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            None,
        )
        .await
        .unwrap();
    assert_eq!(broadcaster.calls(), 1);
}

#[tokio::test]
async fn should_refuse_a_lock_whose_fee_is_above_the_ceiling() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let fund = |max_fee_duffs| {
        manager.broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::ExactWithFeeCeiling {
                amount_duffs: 1_000_000,
                max_fee_duffs,
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
            None,
        )
    };

    let err = fund(1).await.unwrap_err();
    let fee_duffs = match err {
        PlatformWalletError::AssetLockFeeAboveCeiling {
            fee_duffs,
            max_fee_duffs: 1,
        } => fee_duffs,
        ref other => panic!("expected the fee refusal, got {other:?}"),
    };
    assert!(fee_duffs > 1);
    assert_eq!(err.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.removed_outpoints().is_empty());

    let (path, _) = fund(fee_duffs).await.unwrap();
    assert_eq!(broadcaster.calls(), 1);
    assert_eq!(
        path.into_iter().last(),
        Some(&ChildNumber::Normal(ChildIndex::ZERO))
    );
}

#[tokio::test]
async fn should_refuse_a_fee_ceiling_in_the_build_only_form() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let build = |amount| {
        manager.build_asset_lock_transaction_with_funding(
            amount,
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
    };

    let refused = build(super::AssetLockBuildAmount::ExactWithFeeCeiling {
        amount_duffs: 1_000_000,
        max_fee_duffs: u64::MAX - 1,
    })
    .await;
    assert_matches!(refused, Err(PlatformWalletError::InvalidParameter(_)));

    build(super::AssetLockBuildAmount::Exact(1_000_000))
        .await
        .unwrap();
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_report_the_built_outpoint_before_persisting_or_broadcast() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| {
        let tracked = manager
            .core
            .wallet_manager
            .try_read()
            .expect("the build holds no wallet-manager lock while observing")
            .get_wallet_and_info(&manager.core.wallet_id)
            .is_some_and(|(_, info)| info.tracked_asset_locks.contains_key(&out_point));
        let stored = persistence.stored_outpoints().contains(&out_point);
        seen.lock()
            .unwrap()
            .push((out_point, tracked, stored, broadcaster.calls()));
    };

    let (_, out_point) = manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            Some(&observer),
        )
        .await
        .unwrap();

    assert_eq!(
        seen.into_inner().unwrap(),
        vec![(out_point, true, false, 0)]
    );
    assert_eq!(broadcaster.calls(), 1);
    assert!(persistence.stored_outpoints().contains(&out_point));
}

/// The transaction of the asset-lock row `persistence` stored at
/// `out_point`.
fn stored_lock_transaction(
    persistence: &CapturingPersistence,
    out_point: &OutPoint,
) -> Transaction {
    persistence
        .stored
        .lock()
        .unwrap()
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .find_map(|locks| locks.asset_locks.get(out_point))
        .expect("the lock's row was stored")
        .transaction
        .clone()
}

/// A wallet removed or re-created under its id after the lock was built
/// sends nothing: the stale build's transaction never reaches the
/// broadcaster. The row was published before the send gate, so a resume,
/// the wallet now under the id or a load from the store may still send
/// it; that cannot be ruled out, so the row is never removed, its inputs
/// stay fenced and the outcome is reported as unknown (20) whether or not
/// anyone is seen holding the lock, and the caller does not rebuild.
#[tokio::test]
async fn should_not_broadcast_a_lock_built_on_a_wallet_since_replaced() {
    for (replacement_tracks_row, resume_claimed) in [(false, false), (true, false), (false, true)] {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let (manager, signer, persistence) =
            coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
        let built_on = Mutex::new(None);
        let claim = Mutex::new(None);
        // Stands in for a removal and re-creation landing while the build
        // awaits: the wallet id now names a different generation, and the
        // removed generation's tracked row went with it unless the
        // replacement restored it from the store.
        let observer = |out_point: OutPoint| {
            if resume_claimed {
                *claim.lock().unwrap() = Some(manager.claim_resume_dispatch(out_point));
            }
            let mut wm = manager
                .core
                .wallet_manager
                .try_write()
                .expect("the build holds no wallet-manager lock while observing");
            let info = wm
                .get_wallet_info_mut(&manager.core.wallet_id)
                .expect("wallet info");
            if !replacement_tracks_row {
                info.tracked_asset_locks.remove(&out_point);
            }
            let old = std::mem::replace(&mut info.generation, Arc::new(WalletGeneration::new()));
            *built_on.lock().unwrap() = Some((out_point, old));
        };

        let result = manager
            .broadcast_funded_asset_lock_with_funding(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                &[AccountTypePreference::CoinJoin],
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
                Some(&observer),
            )
            .await;

        assert!(
            matches!(
                result,
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
            ),
            "{replacement_tracks_row} {resume_claimed}: {result:?}"
        );
        assert_eq!(broadcaster.calls(), 0);
        drop(claim);
        let (out_point, built_on) = built_on.into_inner().unwrap().expect("observed");
        let tx = stored_lock_transaction(&persistence, &out_point);
        assert!(persistence.removed_outpoints().is_empty());
        assert!(built_on.in_broadcast_conflict(&tx).is_some());
    }
}

/// A lock that records its identity recipient was stored durably before
/// the wallet was replaced: its row stays (a load may restore it and a
/// resume send it), the replacement is not handed it by this build, the
/// inputs stay fenced and the outcome is unknown (20) with the outpoint,
/// so the caller resumes it instead of paying the identity again.
#[tokio::test]
async fn should_keep_a_recipient_lock_built_on_a_wallet_since_replaced() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x58; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let built_on = Mutex::new(None);
    // Runs before the row is stored and tracked, so the build's own
    // tracking finds the replacement.
    let observer = |out_point: OutPoint| {
        let mut wm = manager
            .core
            .wallet_manager
            .try_write()
            .expect("the build holds no wallet-manager lock while observing");
        let info = wm
            .get_wallet_info_mut(&manager.core.wallet_id)
            .expect("wallet info");
        let old = std::mem::replace(&mut info.generation, Arc::new(WalletGeneration::new()));
        *built_on.lock().unwrap() = Some((out_point, old));
    };

    let result = manager
        .broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityTopUpNotBound,
            0,
            Some(AssetLockRecipient::Identity(identity)),
            &signer,
            None,
            Some(&observer),
            |_| {},
        )
        .await;

    assert_eq!(broadcaster.calls(), 0);
    assert!(
        manager.list_tracked_locks().await.is_empty(),
        "the replacement must not be handed a lock it never built"
    );
    let (out_point, built_on) = built_on.into_inner().unwrap().expect("observed");
    let tx = stored_lock_transaction(&persistence, &out_point);
    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains(&out_point.to_string())),
        "{result:?}"
    );
    assert!(
        persistence.removed_outpoints().is_empty(),
        "the row is kept for a resume"
    );
    assert!(built_on.in_broadcast_conflict(&tx).is_some());
}

/// A handle whose wallet was removed and re-created under the same id
/// while it awaited (an identity lookup before a top-up) builds nothing on
/// the replacement: the build is refused as a removal before anything is
/// derived, reserved, signed or stored, and nothing reaches the
/// broadcaster. Once the handle's generation is current again the same
/// single input funds a lock, so the refusal reserved nothing.
#[tokio::test]
async fn should_refuse_to_build_on_a_wallet_since_replaced() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x5d; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let replaced = {
        let mut wm = manager.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&manager.core.wallet_id).unwrap();
        std::mem::replace(&mut info.generation, Arc::new(WalletGeneration::new()))
    };

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;

    assert!(
        matches!(result, Err(PlatformWalletError::WalletRemovedBeforeSend(_))),
        "{result:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(persistence.stored.lock().unwrap().is_empty());
    assert!(manager.list_tracked_locks().await.is_empty());

    manager
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&manager.core.wallet_id)
        .unwrap()
        .generation = replaced;
    fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await
    .expect("the refused build reserved nothing");
    assert_eq!(broadcaster.calls(), 1);
}

#[tokio::test]
async fn should_keep_a_reported_lock_whose_broadcast_may_have_been_sent() {
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            Some(&observer),
        )
        .await
        .unwrap_err();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(persistence.removed_outpoints().is_empty());
    assert!(persistence.stored_outpoints().contains(&seen[0]));
    let wm = manager.core.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
    assert!(info.tracked_asset_locks.contains_key(&seen[0]));
}

#[tokio::test]
async fn should_report_a_lock_whose_broadcast_is_then_rejected() {
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::new(AlwaysRejectedBroadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            Some(&observer),
        )
        .await
        .unwrap_err();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(persistence.removed_outpoints(), seen);
}

/// Builds, tracks and broadcasts one unbound identity top-up lock from the
/// wallet balance, paying `recipient`, without waiting for its proof.
async fn fund_unbound_top_up<B: TransactionBroadcaster>(
    manager: &AssetLockManager<B>,
    signer: &WalletSigner,
    recipient: Option<crate::changeset::AssetLockRecipient>,
) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
    manager
        .broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityTopUpNotBound,
            0,
            recipient,
            signer,
            None,
            None,
            |_| {},
        )
        .await
}

/// A funding pool entry whose address its path does not derive (a
/// damaged stored or host row) is refused at the builder, whichever
/// loader put it there: the lock would pay an output no wallet key can
/// spend on Platform. Nothing is sent or tracked, the inputs are released,
/// and the next build takes the next address.
#[tokio::test]
async fn should_refuse_a_lock_whose_funding_address_its_key_does_not_derive() {
    use crate::changeset::AssetLockRecipient;

    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) =
        funded_asset_lock_manager_with_persistence(Arc::clone(&broadcaster), persistence).await;
    {
        let mut wm = manager.core.wallet_manager.write().await;
        let info = &mut wm
            .get_wallet_info_mut(&manager.core.wallet_id)
            .unwrap()
            .core_wallet;
        let foreign = info
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("BIP44 account 0")
            .managed_account_type()
            .address_pools()[0]
            .addresses()[&0]
            .address
            .clone();
        let pool = info
            .accounts
            .identity_topup_not_bound
            .as_mut()
            .expect("unbound top-up account")
            .managed_account_type_mut()
            .address_pools_mut()
            .into_iter()
            .next()
            .expect("one pool");
        let mut damaged = pool.addresses()[&0].clone();
        damaged.address = foreign;
        pool.insert(damaged)
            .expect("the damaged entry replaces index 0");
    }
    let recipient = Some(AssetLockRecipient::Identity(
        dpp::prelude::Identifier::from([0x64; 32]),
    ));

    let refused = fund_unbound_top_up(&manager, &signer, recipient.clone()).await;

    let refused = refused.unwrap_err();
    assert_matches!(refused.dispatched_source(), PlatformWalletError::AssetLockTransaction(message)
        if message.contains("is not the one its derivation path"));
    assert_eq!(refused.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0, "nothing was sent");
    assert!(manager.list_tracked_locks().await.is_empty());
    fund_unbound_top_up(&manager, &signer, recipient)
        .await
        .expect("the inputs were released and the next address builds");
}

/// An unbound identity top-up lock is refused before anything is built
/// when it names no identity, names something else, or the backend
/// cannot keep its recipient across a restart: nothing is stored and
/// nothing reaches the broadcaster.
#[tokio::test]
async fn should_refuse_an_unbound_top_up_lock_that_could_not_keep_its_recipient() {
    use crate::changeset::AssetLockRecipient;

    let identity = AssetLockRecipient::Identity(dpp::prelude::Identifier::from([0x41; 32]));
    for (recipient, records) in [
        (None, true),
        (Some(AssetLockRecipient::Shielded([0x42; 43])), true),
        (Some(identity), false),
    ] {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: records,
            commits_inline: true,
            ..Default::default()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let error = fund_unbound_top_up(&manager, &signer, recipient.clone())
            .await
            .expect_err("the lock must be refused");

        if records {
            assert!(
                matches!(error, PlatformWalletError::InvalidParameter(_)),
                "{recipient:?}: {error}"
            );
        } else {
            assert_matches!(error.dispatched_source(), PlatformWalletError::Persistence(message)
                if message.contains("asset_lock_identity_recipients"));
        }
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
        assert!(
            persistence.stored.lock().unwrap().is_empty(),
            "{recipient:?}"
        );
        assert_eq!(broadcaster.calls(), 0, "{recipient:?}");
    }
}

/// The identity an unbound top-up lock pays is on its row, durable,
/// before the lock is broadcast: at its store on an inline-committing
/// backend (no flush needed), after a flush on a buffered one. A row that
/// cannot be made durable stops the funding before the broadcaster and
/// leaves the lock untracked.
#[tokio::test]
async fn should_record_the_identity_recipient_with_the_lock_before_dispatch() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x43; 32]);
    for (commits_inline, fail_on_flush) in [(true, None), (false, None), (false, Some(1))] {
        let fail_flush = fail_on_flush.is_some();
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline,
            fail_on_flush,
            ..Default::default()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let result = fund_unbound_top_up(
            &manager,
            &signer,
            Some(AssetLockRecipient::Identity(identity)),
        )
        .await;

        let stored: Vec<_> = persistence
            .stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .flat_map(|locks| locks.asset_locks.values().cloned())
            .collect();
        let first = stored.first().expect("the lock's row was stored");
        assert_eq!(
            first.funding_type,
            AssetLockFundingType::IdentityTopUpNotBound
        );
        assert_eq!(first.identity_recipient, Some(identity));
        assert_eq!(first.status, AssetLockStatus::Built);
        if fail_flush {
            assert!(
                matches!(&result, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
                        if message.contains("identity recipient was not made durable")),
                "{:?}",
                result.as_ref().err()
            );
            // The flush failed for good: a new call is safe, but meets the
            // same refusal, so it is not retryable.
            assert!(
                !result.as_ref().unwrap_err().is_retryable(),
                "{:?}",
                result.as_ref().err()
            );
            assert_eq!(broadcaster.calls(), 0);
            assert!(manager.list_tracked_locks().await.is_empty());
        } else {
            assert_eq!(broadcaster.calls(), 1);
            assert_eq!(
                persistence
                    .flushes
                    .load(std::sync::atomic::Ordering::SeqCst)
                    >= 1,
                !commits_inline,
                "only a buffered backend needs a flush to make the row durable"
            );
            let tracked = manager.list_tracked_locks().await;
            assert_eq!(tracked.len(), 1);
            assert_eq!(tracked[0].identity_recipient, Some(identity));
        }
    }
}

/// The stored address pool is the only record of an unbound top-up's
/// credit-output key, which a resume after a restart signs the top-up
/// with, so it is stored in the same durable write as the row recording
/// the recipient: the two reach disk together or not at all, and no flush
/// between two separate writes can commit the row without it. A write
/// that fails stops the funding before the broadcaster: nothing is tracked
/// and the inputs are released, so an immediate retry funds the lock.
#[tokio::test]
async fn should_refuse_an_unbound_top_up_whose_funding_pool_was_not_stored() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x44; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        fail_next_pool_store: std::sync::atomic::AtomicBool::new(true),
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
                if message.contains("identity recipient was not made durable")),
        "{result:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(
        persistence.stored_outpoints().is_empty(),
        "no lock row was stored"
    );

    fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await
    .expect("the refused build released its inputs, so a retry funds the lock");
    assert_eq!(broadcaster.calls(), 1);
    let stored = persistence.stored.lock().unwrap();
    let row_write = stored
        .iter()
        .find(|cs| {
            cs.asset_locks
                .as_ref()
                .is_some_and(|locks| !locks.asset_locks.is_empty())
        })
        .expect("the row was stored");
    assert!(
        !row_write.account_address_pools.is_empty(),
        "the funding pool is in the row's own write"
    );
    assert!(
        stored
            .iter()
            .filter(|cs| !cs.account_address_pools.is_empty())
            .all(|cs| cs.asset_locks.is_some()),
        "no separate pool write precedes the row"
    );
}

/// A refused unbound top-up hands its funding index back: nothing was
/// sent and nothing on chain would ever mark the index used, so kept, each
/// failed pool store would use up one of the account's few pre-generated
/// addresses. However many fail, the next build signs with the first one.
#[tokio::test]
async fn should_hand_back_the_funding_index_of_an_unbound_top_up_whose_pool_was_not_stored() {
    use crate::changeset::AssetLockRecipient;
    use key_wallet::bip32::ChildNumber;

    let identity = dpp::prelude::Identifier::from([0x45; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    for _ in 0..8 {
        persistence
            .fail_next_pool_store
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let result = fund_unbound_top_up(
            &manager,
            &signer,
            Some(AssetLockRecipient::Identity(identity)),
        )
        .await;
        assert!(
            matches!(
                &result,
                Err(PlatformWalletError::AssetLockAbandonedBeforeSend { .. })
            ),
            "{result:?}"
        );
    }

    let (path, _) = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await
    .expect("the refused builds left the pool's addresses unused");
    assert_eq!(
        path.into_iter().last(),
        Some(&ChildNumber::Normal(ChildIndex::ZERO)),
        "the build signs with the first funding address: {path}"
    );
    assert_eq!(broadcaster.calls(), 1);
}

/// The builder holds every top-up lock to Platform's top-up minimum, on
/// every entry, not only the identity routes: an exact amount below it is
/// refused before anything is selected, stored or broadcast, for a bound
/// top-up through the public funded-proof entry too.
#[tokio::test]
async fn should_refuse_a_top_up_lock_below_the_minimum_at_the_builder() {
    let below = super::min_top_up_duffs().unwrap() - 1;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = manager
        .create_funded_asset_lock_proof(below, 0, AssetLockFundingType::IdentityTopUp, 0, &signer)
        .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("below the minimum top-up")),
        "{:?}",
        result.as_ref().err()
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.stored.lock().unwrap().is_empty());
}

/// A fee ceiling does not lift the top-up minimum: an exact amount below
/// it is refused before anything is selected, stored or broadcast,
/// whatever ceiling the caller approved.
#[tokio::test]
async fn should_refuse_a_fee_capped_top_up_lock_below_the_minimum() {
    let below = super::min_top_up_duffs().unwrap() - 1;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = manager
        .create_funded_asset_lock_proof_with_funding(
            super::AssetLockBuildAmount::ExactWithFeeCeiling {
                amount_duffs: below,
                max_fee_duffs: u64::MAX - 1,
            },
            AssetLockFundingAccount::Bip44 {
                account_index: ChildIndex::ZERO,
            },
            AssetLockFundingType::IdentityTopUp,
            0,
            &signer,
        )
        .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("below the minimum top-up")),
        "{:?}",
        result.as_ref().err()
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.stored.lock().unwrap().is_empty());
}

/// The build-only (signed-transaction) API is held to the same minimum:
/// a bound top-up below it is refused before anything is selected, and a
/// drained one is refused outright, since only the funded pipeline checks
/// a drain's built value. Nothing is reserved, so a funded build of the
/// same coins still succeeds.
#[tokio::test]
async fn should_hold_the_build_only_api_to_the_top_up_minimum() {
    let below = super::min_top_up_duffs().unwrap() - 1;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    for amount in [
        super::AssetLockBuildAmount::Exact(below),
        super::AssetLockBuildAmount::DrainAll {
            minimum_lock_duffs: None,
        },
    ] {
        let result = manager
            .build_asset_lock_transaction_with_funding(
                amount,
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                AssetLockFundingType::IdentityTopUp,
                0,
                &signer,
            )
            .await;
        assert!(
            matches!(&result, Err(PlatformWalletError::InvalidParameter(_))),
            "{:?}",
            result.as_ref().err()
        );
    }
    let result = manager
        .build_asset_lock_transaction(below, 0, AssetLockFundingType::IdentityTopUp, 0, &signer)
        .await;
    assert!(
        matches!(&result, Err(PlatformWalletError::InvalidParameter(message))
                if message.contains("below the minimum top-up")),
        "{:?}",
        result.as_ref().err()
    );
    assert_eq!(broadcaster.calls(), 0);
    manager
        .build_asset_lock_transaction(
            super::min_top_up_duffs().unwrap(),
            0,
            AssetLockFundingType::IdentityTopUp,
            0,
            &signer,
        )
        .await
        .expect("the refused builds reserved nothing");
}

/// The recipient reaches a host in its own callback beside the lock's
/// row, so a backend that declares identity recipients without atomic
/// changesets could commit the row without it in a crash: an unbound
/// top-up is refused for it before anything is built.
#[tokio::test]
async fn should_refuse_an_unbound_top_up_on_a_backend_without_atomic_changesets() {
    use crate::changeset::{AssetLockRecipient, PersistenceCapabilities};

    let identity = dpp::prelude::Identifier::from([0x45; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        commits_inline: true,
        capabilities_override: Some(
            PersistenceCapabilities::ASSET_LOCK_FUNDING_INDICES
                .union(PersistenceCapabilities::ASSET_LOCK_IDENTITY_RECIPIENTS),
        ),
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;

    let error = result.unwrap_err();
    assert_matches!(error.dispatched_source(), PlatformWalletError::Persistence(message)
        if message.contains("atomic_changesets"));
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0);
    assert!(persistence.stored.lock().unwrap().is_empty());
}

/// The row's flush fails after another flush may have committed it, and
/// the wallet is removed and loaded again before the removal lands: the
/// replacement may track the lock and resume it, so the call reports an
/// unknown outcome, not a build that is safe to retry, and keeps the
/// funding index and inputs.
/// A send that reaches the lifecycle gate while a teardown is queued for it
/// does not wait there: a shielded funding arrives holding `shield_guard`,
/// and a bind holding the gate can be waiting on that, so waiting behind
/// the teardown would deadlock. The generation is being removed, so the
/// send is refused as for a removed one: nothing sent, outcome unknown.
#[tokio::test]
async fn should_not_wait_on_the_lifecycle_gate_behind_a_queued_teardown() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    // An operation holding the gate keeps the teardown queued.
    let held = manager.core.generation().payment_guard_owned().await;
    let generation = Arc::clone(manager.core.generation());
    let teardown = tokio::spawn(async move {
        let _guard = generation.teardown_guard().await;
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while manager
            .core
            .generation()
            .try_payment_guard_owned()
            .is_some()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the teardown queues for the gate, which then admits no new payment");

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        manager.broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        ),
    )
    .await
    .expect("the send must not wait behind the queued teardown");
    assert!(
        matches!(
            &result,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "{result:?}"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing was sent");

    drop(held);
    teardown.await.expect("teardown completes");
}

/// A caller that holds the lifecycle gate through the funding and its record,
/// as `create_invitation` does until its invitation row is saved, sends under
/// that permit when a teardown queues behind it during signing. A second take
/// would fail there and leave the signed row for catch-up with no invitation
/// recorded; the teardown waits for the caller instead.
#[tokio::test]
async fn should_send_under_the_callers_gate_when_a_teardown_queues_behind_it() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let generation = Arc::clone(manager.core.generation());
    let held = generation.payment_guard().await;
    let teardown_generation = Arc::clone(&generation);
    let torn_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let teardown = tokio::spawn({
        let torn_down = Arc::clone(&torn_down);
        async move {
            let _guard = teardown_generation.teardown_guard().await;
            torn_down.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while generation.try_payment_guard_owned().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the teardown queues for the gate, which then admits no new payment");

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        manager.broadcast_funded_asset_lock_holding_gate(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
            HeldLifecycleGate::new(&generation, &held),
        ),
    )
    .await
    .expect("the send must not wait behind the queued teardown");
    let (_, out_point) = result.unwrap();
    assert_eq!(broadcaster.calls(), 1, "the lock was sent");
    assert!(
        !torn_down.load(std::sync::atomic::Ordering::SeqCst),
        "the teardown waits for the caller's permit"
    );
    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        let row = info
            .tracked_asset_locks
            .get(&out_point)
            .expect("the sent lock stays tracked");
        assert_ne!(
            row.status,
            AssetLockStatus::Built,
            "the row moved past Built, so catch-up has no unsent lock to send"
        );
    }

    drop(held);
    teardown.await.expect("teardown completes");
    assert!(torn_down.load(std::sync::atomic::Ordering::SeqCst));
}

/// Broadcaster that queues a teardown on the generation while the send is
/// in flight, and reports whether that teardown got through before the
/// broadcast returned.
#[derive(Default)]
struct TeardownQueuingBroadcaster {
    generation: std::sync::OnceLock<Arc<WalletGeneration>>,
    calls: std::sync::atomic::AtomicUsize,
    torn_down: Arc<std::sync::atomic::AtomicBool>,
    torn_down_during_send: std::sync::atomic::AtomicBool,
    teardown: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[async_trait]
impl TransactionBroadcaster for TeardownQueuingBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let generation = Arc::clone(self.generation.get().expect("generation set"));
        let teardown_generation = Arc::clone(&generation);
        let torn_down = Arc::clone(&self.torn_down);
        let teardown = tokio::spawn(async move {
            let _guard = teardown_generation.teardown_guard().await;
            torn_down.store(true, Ordering::SeqCst);
        });
        *self.teardown.lock().unwrap() = Some(teardown);
        tokio::time::timeout(Duration::from_secs(5), async {
            while generation.try_payment_guard_owned().is_some()
                && !self.torn_down.load(Ordering::SeqCst)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the teardown queues for the gate");
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        self.torn_down_during_send
            .store(self.torn_down.load(Ordering::SeqCst), Ordering::SeqCst);
        Ok(transaction.txid())
    }
}

#[tokio::test]
async fn should_hold_the_gate_taken_at_admission_until_the_lock_is_sent() {
    let broadcaster = Arc::new(TeardownQueuingBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    assert!(broadcaster
        .generation
        .set(Arc::clone(manager.core.generation()))
        .is_ok());

    let (_, out_point) = tokio::time::timeout(
        Duration::from_secs(10),
        manager.broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            0,
            &signer,
        ),
    )
    .await
    .expect("the send must not wait behind the teardown it holds off")
    .unwrap();

    assert_eq!(
        broadcaster.calls.load(Ordering::SeqCst),
        1,
        "the lock was sent"
    );
    assert!(
        !broadcaster.torn_down_during_send.load(Ordering::SeqCst),
        "a teardown queued after admission waits for the send"
    );
    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        let row = info
            .tracked_asset_locks
            .get(&out_point)
            .expect("the sent lock stays tracked");
        assert_ne!(row.status, AssetLockStatus::Built);
    }

    let teardown = broadcaster.teardown.lock().unwrap().take().unwrap();
    tokio::time::timeout(Duration::from_secs(5), teardown)
        .await
        .expect("the teardown runs once the send has released the gate")
        .unwrap();
    assert!(broadcaster.torn_down.load(Ordering::SeqCst));
}

/// [`AlwaysRejectedBroadcaster`] that counts its calls, so a test can tell a
/// retry refused before the network from one rejected by it.
#[derive(Default)]
struct CountingRejectedBroadcaster {
    calls: std::sync::atomic::AtomicUsize,
}

impl CountingRejectedBroadcaster {
    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl TransactionBroadcaster for CountingRejectedBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        AlwaysRejectedBroadcaster.broadcast(transaction).await
    }
}

/// Accepts the broadcast after removing the lock's tracked row, as a
/// wallet removal finishing between the send and its status write does.
#[derive(Default)]
struct RowRemovingOkBroadcaster {
    wallet: std::sync::OnceLock<(Arc<RwLock<WalletManager<PlatformWalletInfo>>>, WalletId)>,
}

#[async_trait]
impl TransactionBroadcaster for RowRemovingOkBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let (wallet_manager, wallet_id) = self.wallet.get().expect("wallet set");
        let mut wm = wallet_manager.write().await;
        if let Some(info) = wm.get_wallet_info_mut(wallet_id) {
            info.tracked_asset_locks
                .remove(&OutPoint::new(transaction.txid(), 0));
        }
        Ok(transaction.txid())
    }
}

/// A send the network accepted is never reported as not found, which
/// reads as nothing sent: a row removed before the status write is the
/// unknown outcome, which says to resume rather than fund another.
#[tokio::test]
async fn should_not_report_an_accepted_lock_as_not_found() {
    let broadcaster = Arc::new(RowRemovingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    broadcaster
        .wallet
        .set((
            Arc::clone(&manager.core.wallet_manager),
            manager.core.wallet_id,
        ))
        .unwrap_or_else(|_| panic!("wallet set once"));

    let error = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect_err("the status write finds no row");
    assert!(
        matches!(
            &error,
            PlatformWalletError::TransactionBroadcastUnconfirmed(message)
                if message.contains("was sent")
        ),
        "unexpected error: {error:?}"
    );
}

/// The proof wait after an accepted send reports a removed row or
/// wallet as the unknown outcome too, not as not found: the lock is out,
/// and a retry that funds another would pay twice.
#[tokio::test]
async fn should_not_report_an_accepted_lock_as_not_found_while_awaiting_its_proof() {
    for remove_wallet in [false, true] {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let (manager, signer, _persistence) = funded_asset_lock_manager(broadcaster).await;
        let (_path, out_point) = manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .expect("the send is accepted");
        {
            let mut wm = manager.core.wallet_manager.write().await;
            if remove_wallet {
                wm.remove_wallet(&manager.core.wallet_id)
                    .expect("wallet removed");
            } else {
                wm.get_wallet_info_mut(&manager.core.wallet_id)
                    .expect("wallet present")
                    .tracked_asset_locks
                    .remove(&out_point)
                    .expect("row present");
            }
        }

        let error = manager
            .wait_for_funded_asset_lock_proof(&out_point, 0)
            .await
            .expect_err("the proof wait finds no wallet or row");
        if remove_wallet {
            // A removed wallet ends the proof wait with `WalletNotFound`,
            // reported as maybe sent.
            assert!(
                matches!(
                    error.dispatched_source(),
                    PlatformWalletError::WalletNotFound(_)
                ) && error.payment_delivery() == PaymentDelivery::MaybeSent,
                "remove_wallet={remove_wallet}: unexpected error: {error:?}"
            );
            continue;
        }
        assert!(
            matches!(
                &error,
                PlatformWalletError::TransactionBroadcastUnconfirmed(message)
                    if message.contains("was sent")
            ),
            "remove_wallet={remove_wallet}: unexpected error: {error:?}"
        );
    }
}

/// A caller cancelled while an abandon's generation check waits on the
/// manager lock, after the row's removal is durable, still has its fence
/// released and its funding index handed back: the check finishes in its
/// own task, under the build gate, and settles both. With the removal not
/// durable, the same cancellation leaves the fence pending and the index
/// used, as it must.
#[tokio::test]
async fn should_settle_an_abandoned_pin_even_when_the_caller_is_cancelled() {
    for removal_durable in [true, false] {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline: true,
            ..Default::default()
        });
        let (manager, signer) =
            funded_asset_lock_manager_with_persistence(broadcaster, Arc::clone(&persistence)).await;
        // A top-up funding address the wallet now marks used: the index
        // the abandoned build would hand back.
        let (path, _) = fund_unbound_top_up(
            &manager,
            &signer,
            Some(crate::changeset::AssetLockRecipient::Identity(
                dpp::prelude::Identifier::from([0x5b; 32]),
            )),
        )
        .await
        .expect("the top-up lock is built");
        let path_is_used = |manager: &AssetLockManager<CountingOkBroadcaster>| {
            let manager = manager.shared_handle();
            let path = path.clone();
            async move {
                let wm = manager.core.wallet_manager.read().await;
                let info = wm
                    .get_wallet_info(&manager.core.wallet_id)
                    .expect("wallet present");
                info.core_wallet
                    .accounts
                    .all_accounts()
                    .into_iter()
                    .any(|account| {
                        account
                            .managed_account_type()
                            .address_pools()
                            .into_iter()
                            .any(|pool| {
                                pool.addresses()
                                    .values()
                                    .any(|info| info.path == path && info.is_used())
                            })
                    })
            }
        };
        assert!(path_is_used(&manager).await);
        let input = OutPoint::new(Txid::from_byte_array([0x5a; 32]), removal_durable as u32);
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![dashcore::TxIn {
                previous_output: input,
                ..Default::default()
            }],
            output: vec![],
            special_transaction_payload: None,
        };
        let pin = manager.core.generation().pin_in_broadcast(&tx);

        let gate = Arc::clone(&manager.operations.build_persist_serial)
            .lock_owned()
            .await;
        let held = manager.core.wallet_manager.write().await;
        let check = manager.settle_abandoned_build(
            pin,
            removal_durable,
            gate,
            super::AbandonedFunding {
                funding_type: AssetLockFundingType::IdentityTopUpNotBound,
                identity_index: ChildIndex::ZERO,
                path: path.clone(),
            },
        );
        // Cancelled by the timeout. An uncertain removal reads nothing,
        // so its check can finish first; a durable one waits on the lock.
        let finished = tokio::time::timeout(Duration::from_millis(20), check).await;
        assert_eq!(
            finished.is_err(),
            removal_durable,
            "only a durable removal's check waits on the held manager lock"
        );
        drop(finished);
        drop(held);

        let mut state = manager.core.generation().in_broadcast_fence_state(&input);
        for _ in 0..200 {
            if state.is_none() || state.is_some_and(|(dispatching, _, _)| dispatching == 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            state = manager.core.generation().in_broadcast_fence_state(&input);
        }
        assert!(
            tokio::time::timeout(
                Duration::from_secs(1),
                manager.operations.build_persist_serial.lock()
            )
            .await
            .is_ok(),
            "removal_durable={removal_durable}: the task releases the build gate \
                 its cancelled caller handed it"
        );
        let released = persistence.released.lock().unwrap().len();
        if removal_durable {
            assert_eq!(
                state, None,
                "a durable removal on a current wallet releases the fence"
            );
            assert!(
                !path_is_used(&manager).await,
                "the task hands the funding index back past its cancelled caller"
            );
            assert_eq!(released, 1, "and stores the release");
        } else {
            assert_eq!(
                state.map(|(dispatching, pending, _)| (dispatching, pending)),
                Some((0, true)),
                "an uncertain removal keeps the fence pending"
            );
            assert!(
                path_is_used(&manager).await,
                "an uncertain removal keeps the funding index used"
            );
            assert_eq!(released, 0);
        }
    }
}

#[tokio::test]
async fn should_not_report_a_lock_abandoned_when_the_wallet_turned_over_meanwhile() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x58; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: false,
        fail_on_flush: Some(1),
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let wallet_manager = manager.core.wallet_manager.clone();
    let wallet_id = manager.core.wallet_id;
    *persistence.before_remove.lock().unwrap() = Some(Box::new(move || {
        let mut wm = wallet_manager
            .try_write()
            .expect("no manager lock is held across the removal's store");
        wm.get_wallet_info_mut(&wallet_id).unwrap().generation = Arc::new(WalletGeneration::new());
    }));

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("removed meanwhile")),
        "{result:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
    assert_eq!(persistence.removed_outpoints().len(), 1);
}

/// A lock row whose store or flush failed before the broadcast has its
/// removal stored behind it, and made durable, before the inputs are
/// released, so the abandoned lock never comes back. On a buffered backend
/// the row's flush fails and the removal's own flush succeeds; on an
/// inline-committing one the row's store is refused and the removal is
/// durable at its store. When the store refuses that removal, the row may
/// survive a restart and be re-broadcast after the user's retry, so the
/// inputs stay reserved and the error says so.
#[tokio::test]
async fn should_durably_remove_a_lock_row_that_was_not_made_durable() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x57; 32]);
    let fund = |persistence: Arc<CapturingPersistence>| async move {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;
        let result = fund_unbound_top_up(
            &manager,
            &signer,
            Some(AssetLockRecipient::Identity(identity)),
        )
        .await;
        assert_eq!(broadcaster.calls(), 0);
        assert!(manager.list_tracked_locks().await.is_empty());
        result.map(|_| ())
    };
    let persistence = || CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    };

    // The row's flush fails: its removal is stored behind it, and the
    // inputs are released.
    let row_flush_fails = Arc::new(CapturingPersistence {
        commits_inline: false,
        fail_on_flush: Some(1),
        ..persistence()
    });
    let result = fund(Arc::clone(&row_flush_fails)).await;
    assert!(
        matches!(&result, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
                if message.contains("identity recipient was not made durable")
                    && !message.contains("stay reserved")),
        "{result:?}"
    );
    assert_eq!(row_flush_fails.removed_outpoints().len(), 1);

    // The store also refuses the removal: the inputs stay reserved, and
    // the outcome is unknown rather than a retry-safe persistence error.
    let result = fund(Arc::new(CapturingPersistence {
        commits_inline: false,
        fail_on_flush: Some(1),
        fail_remove_store: true,
        ..persistence()
    }))
    .await;
    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("stay reserved")),
        "{result:?}"
    );

    // The store refuses the row itself, which a host without atomic
    // changesets may still have written in part: it is removed the same
    // way, and the inputs are released only once that removal is stored.
    let row_store_fails = Arc::new(persistence());
    row_store_fails
        .fail_lock_store
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let result = fund(Arc::clone(&row_store_fails)).await;
    assert!(
        matches!(&result, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
                if !message.contains("stay reserved")),
        "{result:?}"
    );
    assert_eq!(row_store_fails.removed_outpoints().len(), 1);

    let both_refused = Arc::new(CapturingPersistence {
        fail_remove_store: true,
        ..persistence()
    });
    both_refused
        .fail_lock_store
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let result = fund(both_refused).await;
    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("stay reserved")),
        "{result:?}"
    );
}

/// On a buffered backend, an abandoned row's removal is released only once
/// flushed: another flush may already have committed the row, and a
/// removal left only buffered would be lost with a crash, bringing the
/// lock back resumable while the released inputs funded the retry. When
/// that flush fails the inputs stay reserved and fenced, and the error
/// says so. Nothing reaches the broadcaster either way.
#[tokio::test]
async fn should_keep_inputs_reserved_when_an_abandoned_row_removal_cannot_be_flushed() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x5c; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: false,
        fail_flush: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("identity recipient")
                    && message.contains("stay reserved")),
        "{result:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    let removed = persistence.removed_outpoints();
    assert_eq!(
        removed.len(),
        1,
        "the removal is still stored behind the row"
    );
    let tx = stored_lock_transaction(&persistence, &removed[0]);
    assert!(
        manager
            .core
            .generation()
            .in_broadcast_conflict(&tx)
            .is_some(),
        "the inputs stay fenced"
    );
}

/// Assigns `identity` to the lock at `out_point` through a handle on the
/// wallet's current generation.
async fn assign_on_current_generation<B: TransactionBroadcaster>(
    manager: &AssetLockManager<B>,
    out_point: &OutPoint,
    identity: dpp::prelude::Identifier,
) -> Result<(), PlatformWalletError> {
    let generation = Arc::clone(
        &manager
            .core
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&manager.core.wallet_id)
            .expect("wallet info")
            .generation,
    );
    manager
        .assign_identity_top_up_recipient(out_point, identity, true, &generation)
        .await
}

/// An unbound top-up lock that records no recipient (as one rebuilt from
/// the chain does) is unassigned; assigning it an identity has the backend
/// record the recipient alone, with no snapshot of the row, and then
/// publishes it. Assigning the same identity again succeeds, another
/// identity is refused, and so is an untracked outpoint.
#[tokio::test]
async fn should_assign_an_unassigned_unbound_top_up_lock_once() {
    use crate::changeset::AssetLockRecipient;

    let built_for = dpp::prelude::Identifier::from([0x51; 32]);
    let assigned = dpp::prelude::Identifier::from([0x52; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let (_, out_point) = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(built_for)),
    )
    .await
    .expect("an unbound top-up lock builds and broadcasts");
    // Forget the recipient, as a lock rebuilt from the chain has none.
    {
        let mut wm = manager.core.wallet_manager.write().await;
        let lock = wm
            .get_wallet_info_mut(&manager.core.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get_mut(&out_point)
            .unwrap();
        lock.identity_recipient = None;
        assert!(lock.is_unassigned_identity_top_up());
    }
    persistence.forget_recipient(&out_point);
    let stores_before = persistence.stored.lock().unwrap().len();

    assign_on_current_generation(&manager, &out_point, assigned)
        .await
        .expect("an unassigned lock takes the identity the user chose");

    let tracked = manager.list_tracked_locks().await;
    assert_eq!(tracked[0].identity_recipient, Some(assigned));
    assert!(!tracked[0].is_unassigned_identity_top_up());
    assert_eq!(
        *persistence.assigned.lock().unwrap(),
        vec![(out_point, assigned)],
        "the backend recorded the recipient"
    );
    assert_eq!(
        persistence.stored.lock().unwrap().len(),
        stores_before,
        "the recipient alone is written, never a snapshot of the row"
    );

    assign_on_current_generation(&manager, &out_point, assigned)
        .await
        .expect("assigning the recorded identity again succeeds");
    assert!(matches!(
        assign_on_current_generation(&manager, &out_point, built_for)
            .await,
        Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
            recorded,
            requested,
            ..
        }) if recorded == assigned && requested == built_for
    ));
    assert!(matches!(
        assign_on_current_generation(&manager, &OutPoint::null(), assigned).await,
        Err(PlatformWalletError::AssetLockNotTracked(_))
    ));
}

/// A handle taken before its wallet was removed or re-created under its
/// id assigns nothing on the wallet now under that id: the assignment is
/// refused as a removal, and nothing is recorded or stored.
#[tokio::test]
async fn should_refuse_to_assign_a_recipient_on_a_wallet_since_replaced() {
    use crate::changeset::AssetLockRecipient;

    let built_for = dpp::prelude::Identifier::from([0x59; 32]);
    let assigned = dpp::prelude::Identifier::from([0x5a; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(CountingOkBroadcaster::default()),
        Arc::clone(&persistence),
    )
    .await;
    let (_, out_point) = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(built_for)),
    )
    .await
    .expect("an unbound top-up lock builds and broadcasts");
    // The stale handle's generation; the wallet id now names another one,
    // which tracks the same lock unassigned (as one restored from the
    // store without its recipient would).
    let stale = {
        let mut wm = manager.core.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&manager.core.wallet_id).unwrap();
        info.tracked_asset_locks
            .get_mut(&out_point)
            .unwrap()
            .identity_recipient = None;
        std::mem::replace(&mut info.generation, Arc::new(WalletGeneration::new()))
    };
    let stores_before = persistence.stored.lock().unwrap().len();

    let result = manager
        .assign_identity_top_up_recipient(&out_point, assigned, true, &stale)
        .await;

    assert!(
        matches!(result, Err(PlatformWalletError::WalletRemovedBeforeSend(_))),
        "{result:?}"
    );
    assert_eq!(
        manager
            .core
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&manager.core.wallet_id)
            .unwrap()
            .tracked_asset_locks[&out_point]
            .identity_recipient,
        None
    );
    assert_eq!(persistence.stored.lock().unwrap().len(), stores_before);
}

/// A lock recording its recipient was stored durably before the
/// broadcast, so a definite rejection removes its row durably too: a
/// removal left queued could be lost, and the `Built` row would come back
/// after a restart, resumable to the same recipient while its inputs fund
/// the user's next attempt. A removal a buffered backend cannot flush is
/// reported, not swallowed.
#[tokio::test]
async fn should_durably_remove_a_rejected_lock_that_records_its_recipient() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x56; 32]);
    let fund = |persistence: Arc<CapturingPersistence>| async move {
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::new(AlwaysRejectedBroadcaster),
            Arc::clone(&persistence),
        )
        .await;
        let result = fund_unbound_top_up(
            &manager,
            &signer,
            Some(AssetLockRecipient::Identity(identity)),
        )
        .await
        .map(|_| ());
        (result, manager.list_tracked_locks().await)
    };

    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (result, tracked) = fund(Arc::clone(&persistence)).await;
    assert!(
        matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "the row is gone and the inputs free, so the rejection is retry-safe: {result:?}"
    );
    assert!(tracked.is_empty());
    assert_eq!(persistence.removed_outpoints().len(), 1);
    assert_eq!(
        persistence
            .committed_stores
            .load(std::sync::atomic::Ordering::SeqCst),
        persistence.stored.lock().unwrap().len(),
        "the removal was committed at its store, not left queued"
    );
    assert_eq!(
        persistence.released.lock().unwrap().len(),
        1,
        "a durably removed lock hands its funding index back"
    );

    // A buffered backend whose flush of the removal fails may not have
    // committed it. The row's flush is the first; the removal's is the
    // second.
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: false,
        fail_on_flush: Some(2),
        ..Default::default()
    });
    let (result, tracked) = fund(Arc::clone(&persistence)).await;
    // The row may survive, so the outcome is unknown rather than a
    // retry-safe persistence failure. The row is kept, so the "resume
    // this outpoint" the outcome asks for finds it, to the same identity.
    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("could not be made durable")
                    && message.contains("the row is kept")),
        "{result:?}"
    );
    let [row] = tracked.as_slice() else {
        panic!("the rejected row is tracked again: {tracked:?}");
    };
    assert_eq!(row.status, AssetLockStatus::Built);
    assert_eq!(row.identity_recipient, Some(identity));
    // Stored again behind the removal, so the store keeps it too.
    let stored = persistence.stored.lock().unwrap();
    let removal = stored
        .iter()
        .rposition(|cs| {
            cs.asset_locks
                .as_ref()
                .is_some_and(|locks| locks.removed.contains(&row.out_point))
        })
        .expect("the removal was stored");
    assert!(
        stored[removal + 1..].iter().any(|cs| cs
            .asset_locks
            .as_ref()
            .is_some_and(|locks| locks.asset_locks.contains_key(&row.out_point))),
        "the row is stored again after its removal"
    );
}

/// A rejected lock whose removal is not durable is kept tracked, so the
/// unknown outcome's "resume this outpoint" works: the resume re-sends
/// the same lock (`Rejected` meant only that the first send never left
/// the device), and no second lock is funded.
#[tokio::test]
async fn should_resume_a_rejected_lock_whose_removal_was_not_durable() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x57; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: false,
        fail_on_flush: Some(2),
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(crate::test_support::RejectFirstBroadcaster::new()),
        Arc::clone(&persistence),
    )
    .await;
    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;
    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("the row is kept")),
        "{result:?}"
    );
    let out_point = manager.list_tracked_locks().await[0].out_point;

    // The resume sends the kept lock; its proof wait then expires.
    let _ = manager
        .resume_asset_lock(&out_point, Some(Duration::from_millis(50)))
        .await;

    let tracked = manager.list_tracked_locks().await;
    assert_eq!(tracked.len(), 1, "still the one lock: {tracked:?}");
    assert_eq!(
        tracked[0].status,
        AssetLockStatus::Broadcast,
        "the resume sent the kept lock"
    );
    assert_eq!(tracked[0].identity_recipient, Some(identity));
}

/// A rejected lock carrying its recipient is put back only once it is
/// durable again: when no flush commits after its removal, the restored
/// row would be resumable with nothing on disk to recover its recipient,
/// so it stays out and the outcome says the row may survive a restart.
#[tokio::test]
async fn should_not_put_back_a_recipient_row_that_cannot_be_made_durable_again() {
    use crate::changeset::AssetLockRecipient;

    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: false,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysRejectedBroadcaster),
        Arc::clone(&persistence),
    )
    .await;
    // From the removal on, every flush fails.
    let weak = Arc::downgrade(&persistence);
    *persistence.before_remove.lock().unwrap() = Some(Box::new(move || {
        if let Some(persistence) = weak.upgrade() {
            persistence
                .fail_flushes
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }));

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(
            dpp::prelude::Identifier::from([0x58; 32]),
        )),
    )
    .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("may survive a restart")),
        "{result:?}"
    );
    assert!(
        manager.list_tracked_locks().await.is_empty(),
        "not resumable before it is durable"
    );
}

/// The locks that pay one of the wallet's own identities. Their rows record
/// no recipient, and are made durable all the same.
const OWN_IDENTITY_FUNDINGS: [AssetLockFundingType; 2] = [
    AssetLockFundingType::IdentityRegistration,
    AssetLockFundingType::IdentityTopUp,
];

async fn fund_own_identity<B: TransactionBroadcaster>(
    manager: &AssetLockManager<B>,
    signer: &WalletSigner,
    funding_type: AssetLockFundingType,
) -> WalletResult<(DerivationPath, OutPoint)> {
    manager
        .broadcast_funded_asset_lock_tracked(
            AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            funding_type,
            0,
            None,
            signer,
            None,
            None,
            |_| {},
        )
        .await
}

/// Accepts every transaction, and notes the lock rows on disk at that
/// moment: what a crash right after the send would leave.
struct DiskAtSendBroadcaster {
    persistence: Arc<CapturingPersistence>,
    rows_at_send: Mutex<Vec<(OutPoint, Vec<OutPoint>)>>,
}

#[async_trait]
impl TransactionBroadcaster for DiskAtSendBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let txid = transaction.txid();
        self.rows_at_send
            .lock()
            .unwrap()
            .push((OutPoint::new(txid, 0), self.persistence.rows_on_disk()));
        Ok(txid)
    }
}

/// A crash at the send must leave the lock's `Built` row on disk, and with it
/// the used mark of the address its credit output pays: a resume finds the
/// signing key only through the stored pool.
#[tokio::test]
async fn should_store_an_own_identity_lock_and_its_key_index_before_the_broadcast() {
    for funding_type in OWN_IDENTITY_FUNDINGS {
        for commits_inline in [false, true] {
            let persistence = Arc::new(CapturingPersistence {
                commits_inline,
                ..Default::default()
            });
            let broadcaster = Arc::new(DiskAtSendBroadcaster {
                persistence: Arc::clone(&persistence),
                rows_at_send: Mutex::default(),
            });
            let (manager, signer) = funded_asset_lock_manager_with_persistence(
                Arc::clone(&broadcaster),
                Arc::clone(&persistence),
            )
            .await;

            let (path, out_point) = fund_own_identity(&manager, &signer, funding_type)
                .await
                .unwrap();

            assert_eq!(
                *broadcaster.rows_at_send.lock().unwrap(),
                [(out_point, vec![out_point])],
                "{funding_type:?}, inline={commits_inline}: the row was on disk at the send"
            );
            let stored = persistence.stored.lock().unwrap();
            let (row, pools) = stored
                .iter()
                .find_map(|cs| {
                    let row = cs.asset_locks.as_ref()?.asset_locks.get(&out_point)?;
                    Some((row, &cs.account_address_pools))
                })
                .unwrap();
            assert_eq!(row.status, AssetLockStatus::Built);
            let account = funding_account_type(funding_type, ChildIndex::ZERO);
            assert!(
                pools
                    .iter()
                    .filter(|pool| pool.account_type == account)
                    .flat_map(|pool| &pool.addresses)
                    .any(|address| address.path == path && address.is_used()),
                "{funding_type:?}: the lock's key index is in the row's own write"
            );
        }
    }
}

/// A row the store refuses stops the funding before the send. Nothing is
/// tracked, the inputs are free, and the next call funds the lock.
#[tokio::test]
async fn should_not_send_an_own_identity_lock_whose_row_the_store_refuses() {
    for funding_type in OWN_IDENTITY_FUNDINGS {
        for transient in [false, true] {
            let persistence = Arc::new(CapturingPersistence {
                commits_inline: true,
                fail_lock_store: std::sync::atomic::AtomicBool::new(true),
                lock_store_failure_is_transient: std::sync::atomic::AtomicBool::new(transient),
                ..Default::default()
            });
            let broadcaster = Arc::new(CountingOkBroadcaster::default());
            let (manager, signer) = funded_asset_lock_manager_with_persistence(
                Arc::clone(&broadcaster),
                Arc::clone(&persistence),
            )
            .await;

            let error = fund_own_identity(&manager, &signer, funding_type)
                .await
                .unwrap_err();

            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert_matches!(
                error,
                PlatformWalletError::AssetLockAbandonedBeforeSend { reason, retryable, .. }
                    if retryable == transient && reason.contains("its row was not made durable")
            );
            assert_eq!(broadcaster.calls(), 0, "{funding_type:?}: nothing was sent");
            assert!(manager.list_tracked_locks().await.is_empty());
            assert!(persistence.rows_on_disk().is_empty());

            persistence.fail_lock_store.store(false, Ordering::SeqCst);
            let (path, _) = fund_own_identity(&manager, &signer, funding_type)
                .await
                .expect("the refused build released its inputs");
            assert_eq!(broadcaster.calls(), 1);
            assert_eq!(
                path.into_iter().last(),
                Some(&ChildNumber::Normal(ChildIndex::ZERO)),
                "{funding_type:?}: the refused build gave its funding index back"
            );
        }
    }
}

/// The pool travels in the row's write, so a pool the store refuses stops the
/// send too: a row alone could not be resumed after a restart.
#[tokio::test]
async fn should_not_send_a_registration_lock_whose_key_index_was_not_stored() {
    let persistence = Arc::new(CapturingPersistence {
        commits_inline: true,
        fail_next_pool_store: std::sync::atomic::AtomicBool::new(true),
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = manager.prove_registration(1_000_000, &signer).await;

    assert_matches!(
        result,
        Err(PlatformWalletError::AssetLockAbandonedBeforeSend { .. })
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.stored_outpoints().is_empty());
}

/// When neither the row nor its removal is known to be on disk, a restart may
/// still find the row and send the lock. The inputs stay reserved, so no
/// second lock is funded from them, and the outcome is unknown.
#[tokio::test]
async fn should_keep_the_inputs_of_an_unsent_own_identity_lock_whose_row_may_survive() {
    for funding_type in OWN_IDENTITY_FUNDINGS {
        let persistence = Arc::new(CapturingPersistence {
            commits_inline: true,
            lock_store_fails_after_writing: true,
            fail_remove_store: true,
            ..Default::default()
        });
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let refused = fund_own_identity(&manager, &signer, funding_type).await;
        assert_matches!(
            &refused,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("a restart may still resume it")
        );
        assert_eq!(persistence.rows_on_disk().len(), 1);

        let again = fund_own_identity(&manager, &signer, funding_type).await;
        assert_matches!(
            again,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        );
        assert_eq!(broadcaster.calls(), 0, "{funding_type:?}: nothing was sent");
    }
}

/// A definite rejection leaves no row on disk, on an inline and on a buffered
/// backend: one that came back after a restart would be sent beside the lock
/// the user funded instead.
#[tokio::test]
async fn should_durably_remove_a_rejected_own_identity_lock() {
    for funding_type in OWN_IDENTITY_FUNDINGS {
        for commits_inline in [false, true] {
            let persistence = Arc::new(CapturingPersistence {
                commits_inline,
                ..Default::default()
            });
            let (manager, signer) = funded_asset_lock_manager_with_persistence(
                Arc::new(AlwaysRejectedBroadcaster),
                Arc::clone(&persistence),
            )
            .await;

            let result = fund_own_identity(&manager, &signer, funding_type).await;

            assert_matches!(result, Err(PlatformWalletError::TransactionBroadcast(_)));
            assert!(manager.list_tracked_locks().await.is_empty());
            assert_eq!(persistence.removed_outpoints().len(), 1);
            assert_eq!(
                persistence.committed_stores.load(Ordering::SeqCst),
                persistence.stored.lock().unwrap().len(),
                "{funding_type:?}, inline={commits_inline}: the removal is on disk, not queued"
            );
            assert!(persistence.rows_on_disk().is_empty());
        }
    }
}

/// A rejected lock whose removal is not durable stays tracked, `Built`: the
/// unknown outcome asks for a resume, and the resume sends that same lock.
#[tokio::test]
async fn should_resume_a_rejected_own_identity_lock_whose_removal_was_not_durable() {
    for funding_type in OWN_IDENTITY_FUNDINGS {
        // The row's flush is the first, its removal's the second.
        let persistence = Arc::new(CapturingPersistence {
            fail_on_flush: Some(2),
            ..Default::default()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::new(crate::test_support::RejectFirstBroadcaster::new()),
            Arc::clone(&persistence),
        )
        .await;

        let result = fund_own_identity(&manager, &signer, funding_type).await;

        assert_matches!(
            &result,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("the row is kept")
        );
        let kept = manager.list_tracked_locks().await;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].status, AssetLockStatus::Built);
        assert_eq!(persistence.rows_on_disk(), [kept[0].out_point]);

        // The resume sends the kept lock; its proof wait then expires.
        let _ = manager
            .resume_asset_lock(&kept[0].out_point, Some(Duration::from_millis(50)))
            .await;
        let tracked = manager.list_tracked_locks().await;
        assert_eq!(tracked.len(), 1, "{funding_type:?}: still the one lock");
        assert_eq!(tracked[0].out_point, kept[0].out_point);
        assert_eq!(tracked[0].status, AssetLockStatus::Broadcast);
    }
}

/// Only a drain, a lock that funds an identity and one that records external
/// Platform-address recipients are removed durably on a rejection. A funding
/// of the wallet's own Platform address keeps its best-effort removal and the
/// retry-safe rejection, even when the removal cannot be flushed: its row, if
/// it came back, pays the wallet itself (the lost-removal case is tracked
/// under #6308).
#[tokio::test]
async fn should_keep_a_best_effort_removal_for_a_lock_funding_no_identity() {
    for funding_type in [AssetLockFundingType::AssetLockAddressTopUp] {
        for flush_fails in [false, true] {
            let persistence = Arc::new(CapturingPersistence {
                commits_inline: false,
                fail_flush: flush_fails,
                ..Default::default()
            });
            let broadcaster = Arc::new(CountingRejectedBroadcaster::default());
            let (manager, signer) = funded_asset_lock_manager_with_persistence(
                Arc::clone(&broadcaster),
                Arc::clone(&persistence),
            )
            .await;

            let result = manager
                .broadcast_funded_asset_lock_tracked(
                    super::AssetLockBuildAmount::Exact(1_000_000),
                    &ASSET_LOCK_FUNDING_SOURCES,
                    0,
                    funding_type,
                    0,
                    None,
                    &signer,
                    None,
                    None,
                    |_| {},
                )
                .await;

            assert!(
                matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
                "{funding_type:?}, flush fails={flush_fails}: retry-safe: {result:?}"
            );
            assert_eq!(
                persistence.removed_outpoints().len(),
                1,
                "{funding_type:?}: the removal was queued"
            );
            assert!(
                manager.list_tracked_locks().await.is_empty(),
                "{funding_type:?}: nothing is put back"
            );
            assert_eq!(broadcaster.calls(), 1, "{funding_type:?}: sent once");
            // Its removal is only queued, so the row may come back after
            // a restart: the funding index stays used,
            // and the next lock cannot share its funding address.
            assert!(
                persistence.released.lock().unwrap().is_empty(),
                "{funding_type:?}, flush fails={flush_fails}: the funding index is not \
                     handed back after a best-effort removal"
            );
        }
    }
}

/// The two cases the narrowing was for keep the best-effort removal too:
/// a rejected invitation, and a shielded funding that records its
/// recipient, get the retry-safe rejection and are not put back when
/// their removal cannot be flushed, so no catch-up can send them.
#[tokio::test]
async fn should_not_put_back_a_rejected_invitation_or_recorded_shielded_lock() {
    use crate::changeset::AssetLockRecipient;

    for (funding_type, recipient) in [
        (AssetLockFundingType::IdentityInvitation, None),
        (
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            Some(AssetLockRecipient::Shielded([0x42; 43])),
        ),
    ] {
        let persistence = Arc::new(CapturingPersistence {
            commits_inline: false,
            records_shielded_recipients: true,
            ..Default::default()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::new(AlwaysRejectedBroadcaster),
            Arc::clone(&persistence),
        )
        .await;
        // From the removal on, every flush fails.
        let weak = Arc::downgrade(&persistence);
        *persistence.before_remove.lock().unwrap() = Some(Box::new(move || {
            if let Some(persistence) = weak.upgrade() {
                persistence
                    .fail_flushes
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }));

        let result = manager
            .broadcast_funded_asset_lock_tracked(
                super::AssetLockBuildAmount::Exact(1_000_000),
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                recipient,
                &signer,
                None,
                None,
                |_| {},
            )
            .await;

        assert!(
            matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
            "{funding_type:?}: retry-safe: {result:?}"
        );
        assert_eq!(
            persistence.removed_outpoints().len(),
            1,
            "{funding_type:?}: the removal was queued"
        );
        assert!(
            manager.list_tracked_locks().await.is_empty(),
            "{funding_type:?}: nothing is put back for catch-up to send"
        );
    }
}

/// On a backend whose store commits inline, a rejected lock's removal is
/// durable once stored, so no flush is asked of it: a backend whose
/// flushes would all fail must not keep the inputs fenced, since the row
/// is gone and no observed spend could ever clear the fence. The call
/// reports the rejection, and the inputs are free for the next attempt.
#[tokio::test]
async fn should_release_a_rejected_lock_removed_inline_despite_a_failed_flush() {
    use crate::changeset::AssetLockRecipient;

    let identity = dpp::prelude::Identifier::from([0x5b; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        fail_flush: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysRejectedBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(identity)),
    )
    .await;

    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "{result:?}"
    );
    assert_eq!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "an inline store is durable: neither the row nor its removal is flushed"
    );
    let removed = persistence.removed_outpoints();
    assert_eq!(removed.len(), 1);
    let tx = stored_lock_transaction(&persistence, &removed[0]);
    assert_eq!(manager.core.generation().in_broadcast_conflict(&tx), None);
    assert!(manager.list_tracked_locks().await.is_empty());
}

/// The build-only API tracks nothing, so it builds no unbound top-up
/// lock: one would later be rebuilt from the chain with no recipient.
#[tokio::test]
async fn should_refuse_an_unbound_top_up_lock_from_the_build_only_api() {
    let (manager, signer, _persistence) =
        funded_asset_lock_manager(Arc::new(CountingOkBroadcaster::default())).await;
    let result = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUpNotBound,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(result, Err(PlatformWalletError::InvalidParameter(_))),
        "{result:?}"
    );
}

/// The builder decides whether an abandoned unbound top-up may be
/// retried: a row store refused transiently is abandoned as retryable, a
/// permanent refusal is not, and either way nothing is broadcast.
#[tokio::test]
async fn should_abandon_a_top_up_as_retryable_only_after_a_transient_store_failure() {
    use crate::changeset::AssetLockRecipient;

    for transient in [true, false] {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline: true,
            ..Default::default()
        });
        persistence
            .fail_lock_store
            .store(true, std::sync::atomic::Ordering::SeqCst);
        persistence
            .lock_store_failure_is_transient
            .store(transient, std::sync::atomic::Ordering::SeqCst);
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let result = fund_unbound_top_up(
            &manager,
            &signer,
            Some(AssetLockRecipient::Identity(
                dpp::prelude::Identifier::from([0x59; 32]),
            )),
        )
        .await;

        let Err(error) = result else {
            panic!("transient={transient}: the build must be abandoned");
        };
        assert!(
            matches!(
                &error,
                PlatformWalletError::AssetLockAbandonedBeforeSend { retryable, .. }
                    if *retryable == transient
            ),
            "transient={transient}: {error:?}"
        );
        assert_eq!(error.is_retryable(), transient, "transient={transient}");
        assert_eq!(
            error.payment_delivery(),
            crate::error::PaymentDelivery::NotSent,
            "transient={transient}"
        );
        assert_eq!(
            broadcaster.calls(),
            0,
            "transient={transient}: nothing sent"
        );
    }
}

/// An assignment the backend did not commit is not published, and leaves
/// nothing behind: a failed one (here transiently, on an inline backend
/// and on a buffered one) does not pin the identity it tried, so the user
/// can assign another, which is then committed and published.
#[tokio::test]
async fn should_leave_nothing_behind_after_a_failed_assignment() {
    let tried = dpp::prelude::Identifier::from([0x54; 32]);
    let chosen = dpp::prelude::Identifier::from([0x55; 32]);
    for commits_inline in [true, false] {
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline,
            ..Default::default()
        });
        let (manager, out_point) =
            unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Broadcast).await;
        persistence
            .fail_lock_store
            .store(true, std::sync::atomic::Ordering::SeqCst);
        persistence
            .lock_store_failure_is_transient
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let result = assign_on_current_generation(&manager, &out_point, tried).await;

        assert!(
            matches!(result, Err(PlatformWalletError::Persistence(_))),
            "{result:?}"
        );
        let tracked = manager.list_tracked_locks().await;
        assert_eq!(tracked[0].identity_recipient, None, "not published");
        assert!(tracked[0].is_unassigned_identity_top_up());
        assert!(persistence.assigned.lock().unwrap().is_empty());

        persistence
            .fail_lock_store
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assign_on_current_generation(&manager, &out_point, chosen)
            .await
            .expect("the failed identity pinned nothing");
        assert_eq!(
            manager.list_tracked_locks().await[0].identity_recipient,
            Some(chosen)
        );
    }
}

/// Rejects the first `remaining` broadcasts before anything is sent, then
/// accepts.
struct RejectFirstBroadcaster {
    remaining: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for RejectFirstBroadcaster {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        let rejected = self
            .remaining
            .fetch_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |n| n.checked_sub(1),
            )
            .is_ok();
        if rejected {
            return Err(crate::broadcaster::BroadcastError::Rejected {
                reason: "simulated pre-send rejection".to_string(),
            });
        }
        Ok(transaction.txid())
    }
}

/// Rejects every broadcast once let through, after reporting it was
/// reached.
struct GatedRejectBroadcaster {
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
}

#[async_trait]
impl TransactionBroadcaster for GatedRejectBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.entered.wait().await;
        self.release.wait().await;
        Err(BroadcastError::Rejected {
            reason: "simulated pre-send rejection".to_string(),
        })
    }
}

/// A rejected lock's funding index is released only under the
/// build→persist gate. A build that ran while the lock was out holds the
/// gate until it has stored its funding-pool snapshot, which still shows
/// the index used; released before that store, the index would be marked
/// used again on disk. (Only a durably removed lock hands its index back,
/// so the lock here records its identity.)
#[tokio::test]
async fn should_release_a_rejected_lock_funding_index_only_under_the_build_persist_gate() {
    use crate::changeset::AssetLockRecipient;

    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(GatedRejectBroadcaster {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
        Arc::clone(&persistence),
    )
    .await;
    let fund = manager.broadcast_funded_asset_lock_tracked(
        super::AssetLockBuildAmount::Exact(1_000_000),
        &ASSET_LOCK_FUNDING_SOURCES,
        0,
        AssetLockFundingType::IdentityTopUpNotBound,
        0,
        Some(AssetLockRecipient::Identity(
            dpp::prelude::Identifier::from([0x45; 32]),
        )),
        &signer,
        None,
        None,
        |_| {},
    );
    let other_build = async {
        entered.wait().await;
        // Another build holds the gate while the lock is rejected.
        let gate = manager.operations.build_persist_serial.lock().await;
        release.wait().await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            persistence.released.lock().unwrap().is_empty(),
            "the index is not released while another build holds the gate"
        );
        drop(gate);
    };
    let (result, ()) = tokio::join!(fund, other_build);
    assert!(
        matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "{result:?}"
    );
    assert_eq!(
        persistence.released.lock().unwrap().len(),
        1,
        "the index is released once the gate is free"
    );
}

/// A lock Core rejects before sending, whose row is then durably gone (one
/// that funds an identity), hands its funding index back, in memory and in
/// the backend. Other types' removal is only queued, so they keep the index
/// used (see `should_keep_a_best_effort_removal_for_a_lock_funding_no_identity`):
/// however many are rejected, the next lock that goes out signs with the first funding address, so rejections cannot use up the
/// pool, nor push a restarted wallet's next lock past the addresses a
/// restore from the seed scans.
#[tokio::test]
async fn should_hand_back_the_funding_index_of_a_rejected_lock() {
    use crate::changeset::AssetLockRecipient;
    use key_wallet::bip32::ChildNumber;

    let identity = dpp::prelude::Identifier::from([0x46; 32]);
    for (funding_type, recipient) in [
        (
            AssetLockFundingType::IdentityTopUpNotBound,
            Some(AssetLockRecipient::Identity(identity)),
        ),
        (AssetLockFundingType::IdentityRegistration, None),
        (AssetLockFundingType::IdentityTopUp, None),
    ] {
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline: true,
            ..Default::default()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::new(RejectFirstBroadcaster {
                remaining: std::sync::atomic::AtomicUsize::new(8),
            }),
            Arc::clone(&persistence),
        )
        .await;
        let fund = || {
            manager.broadcast_funded_asset_lock_tracked(
                super::AssetLockBuildAmount::Exact(1_000_000),
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                recipient.clone(),
                &signer,
                None,
                None,
                |_| {},
            )
        };
        for _ in 0..8 {
            let result = fund().await;
            assert!(
                matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
                "{funding_type:?}: {result:?}"
            );
        }
        let released = persistence.released.lock().unwrap().clone();
        assert_eq!(
            released.len(),
            8,
            "{funding_type:?}: every rejection clears the stored used mark too"
        );
        assert!(
            released.iter().all(|(account_type, _, index, _)| {
                *account_type == funding_account_type(funding_type, ChildIndex::ZERO) && *index == 0
            }),
            "{funding_type:?}: the release names the lock's funding address: {released:?}"
        );
        let (path, _) = fund()
            .await
            .expect("the rejected locks left the pool's addresses unused");
        assert_eq!(
            path.into_iter().last(),
            Some(&ChildNumber::Normal(ChildIndex::ZERO)),
            "{funding_type:?}: the lock signs with the first funding address: {path}"
        );
    }
}

/// Builds an unbound top-up lock for `built_for` on a backend that records
/// identity recipients, then forgets the recipient, as a lock rebuilt from
/// the chain has none, and sets its status to `status`.
async fn unassigned_top_up_lock(
    persistence: Arc<CapturingPersistence>,
    status: AssetLockStatus,
) -> (Arc<AssetLockManager<CountingOkBroadcaster>>, OutPoint) {
    use crate::changeset::AssetLockRecipient;

    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(CountingOkBroadcaster::default()),
        Arc::clone(&persistence),
    )
    .await;
    let (_, out_point) = fund_unbound_top_up(
        &manager,
        &signer,
        Some(AssetLockRecipient::Identity(
            dpp::prelude::Identifier::from([0x59; 32]),
        )),
    )
    .await
    .expect("an unbound top-up lock builds and broadcasts");
    {
        let mut wm = manager.core.wallet_manager.write().await;
        let lock = wm
            .get_wallet_info_mut(&manager.core.wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get_mut(&out_point)
            .unwrap();
        lock.identity_recipient = None;
        lock.status = status;
    }
    persistence.forget_recipient(&out_point);
    (manager, out_point)
}

/// An assignment the backend refuses for good (here a fatal store
/// failure, as a store refusing a conflicting recipient reports, or a
/// fatal flush on a buffered backend, which dropped what it held) is never
/// published: the lock stays unassigned, and the refused identity cannot
/// poison later snapshots or block the user's next choice.
#[tokio::test]
async fn should_not_publish_an_assignment_the_backend_refused() {
    let refused = dpp::prelude::Identifier::from([0x5a; 32]);
    let chosen = dpp::prelude::Identifier::from([0x5b; 32]);
    for buffered_flush_fails in [false, true] {
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline: !buffered_flush_fails,
            ..Default::default()
        });
        let (manager, out_point) =
            unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Broadcast).await;
        if buffered_flush_fails {
            persistence
                .fail_flushes
                .store(true, std::sync::atomic::Ordering::SeqCst);
        } else {
            persistence
                .fail_lock_store
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }

        let result = assign_on_current_generation(&manager, &out_point, refused).await;

        assert!(
            matches!(result, Err(PlatformWalletError::Persistence(_))),
            "{result:?}"
        );
        let tracked = manager.list_tracked_locks().await;
        assert_eq!(tracked[0].identity_recipient, None);
        assert!(tracked[0].is_unassigned_identity_top_up());

        persistence
            .fail_lock_store
            .store(false, std::sync::atomic::Ordering::SeqCst);
        persistence
            .fail_flushes
            .store(false, std::sync::atomic::Ordering::SeqCst);
        assign_on_current_generation(&manager, &out_point, chosen)
            .await
            .expect("the refused identity left nothing behind to conflict with");
        assert_eq!(
            manager.list_tracked_locks().await[0].identity_recipient,
            Some(chosen)
        );
    }
}

/// A lock the backend no longer stores (sync swept it, or its row was
/// removed) is not written back by an assignment: the backend refuses it,
/// so nothing is recorded or published, even while memory still tracks
/// the lock.
#[tokio::test]
async fn should_refuse_an_assignment_for_a_lock_the_backend_no_longer_stores() {
    let identity = dpp::prelude::Identifier::from([0x5c; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, out_point) =
        unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Broadcast).await;
    persistence
        .stored
        .lock()
        .unwrap()
        .push(PlatformWalletChangeSet {
            asset_locks: Some(crate::changeset::AssetLockChangeSet {
                removed: [out_point].into(),
                ..Default::default()
            }),
            ..Default::default()
        });

    let result = assign_on_current_generation(&manager, &out_point, identity).await;

    assert!(
        matches!(&result, Err(PlatformWalletError::Persistence(message))
                if message.contains("no asset lock row")),
        "{result:?}"
    );
    assert!(persistence.assigned.lock().unwrap().is_empty());
    assert_eq!(
        manager.list_tracked_locks().await[0].identity_recipient,
        None
    );
}

/// Every build of an unbound lock records its recipient, so one without a
/// recipient was rebuilt from the chain or recovered from a host's record
/// (whose status is whatever the record or proof says), and whether
/// Platform used it is unknown whatever its status: assigning it needs the
/// acknowledgement. Platform uses an outpoint once, so the acknowledgement
/// cannot pay twice; it lets the user recover a lock that is genuinely
/// unused.
#[tokio::test]
async fn should_assign_a_recipient_less_lock_only_when_acknowledged() {
    let identity = dpp::prelude::Identifier::from([0x5f; 32]);
    for status in [
        AssetLockStatus::Built,
        AssetLockStatus::Broadcast,
        AssetLockStatus::InstantSendLocked,
        AssetLockStatus::ChainLocked,
        AssetLockStatus::RecoveredFromChain,
    ] {
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline: true,
            ..Default::default()
        });
        let (manager, out_point) =
            unassigned_top_up_lock(Arc::clone(&persistence), status.clone()).await;
        let generation = Arc::clone(
            &manager
                .core
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&manager.core.wallet_id)
                .expect("wallet info")
                .generation,
        );

        let refused = manager
            .assign_identity_top_up_recipient(&out_point, identity, false, &generation)
            .await;
        assert!(
            matches!(refused, Err(PlatformWalletError::AssetLockConsumptionUnknown(op)) if op == out_point),
            "{status:?}: {refused:?}"
        );
        assert!(
            persistence.assigned.lock().unwrap().is_empty(),
            "{status:?}"
        );
        assert_eq!(
            manager.list_tracked_locks().await[0].identity_recipient,
            None,
            "{status:?}"
        );

        manager
            .assign_identity_top_up_recipient(&out_point, identity, true, &generation)
            .await
            .expect("an acknowledged assignment is recorded");
        assert_eq!(
            *persistence.assigned.lock().unwrap(),
            vec![(out_point, identity)],
            "{status:?}"
        );
        assert_eq!(
            manager.list_tracked_locks().await[0].identity_recipient,
            Some(identity),
            "{status:?}"
        );

        // The recorded identity may be assigned again without the
        // acknowledgement: the lock records it now.
        manager
            .assign_identity_top_up_recipient(&out_point, identity, false, &generation)
            .await
            .expect("assigning the recorded identity again is a no-op");
    }
}

/// On a backend that commits inline the assignment is a committed round
/// of its own, so nothing is flushed for it: a backend whose flushes would
/// all fail still assigns, and the assignment is published.
#[tokio::test]
async fn should_assign_without_a_flush_on_an_inline_backend() {
    let identity = dpp::prelude::Identifier::from([0x5d; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, out_point) =
        unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Broadcast).await;
    persistence
        .fail_flushes
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let flushes_before = persistence
        .flushes
        .load(std::sync::atomic::Ordering::SeqCst);

    let result = assign_on_current_generation(&manager, &out_point, identity).await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst),
        flushes_before,
        "an inline store needs no flush"
    );
    assert_eq!(
        manager.list_tracked_locks().await[0].identity_recipient,
        Some(identity)
    );
}

/// An assignment the backend has committed is published even when the
/// call is dropped while it waits for the manager lock: memory would
/// otherwise show no recipient where the store holds one, so a resume
/// would refuse the lock and an assignment of another identity would pass
/// the in-memory check only to be refused by the store.
#[tokio::test]
async fn should_publish_a_committed_assignment_whose_call_was_dropped() {
    let identity = dpp::prelude::Identifier::from([0x5f; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, out_point) =
        unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Broadcast).await;

    let held = manager.core.wallet_manager.read().await;
    let assignment = assign_on_current_generation(&manager, &out_point, identity);
    let timed_out = tokio::time::timeout(Duration::from_millis(200), assignment).await;
    assert!(
        timed_out.is_err(),
        "the publication waits for the held lock"
    );
    assert_eq!(
        *persistence.assigned.lock().unwrap(),
        vec![(out_point, identity)],
        "the backend committed before the call was dropped"
    );
    drop(held);

    let mut published = None;
    for _ in 0..100 {
        published = manager.list_tracked_locks().await[0].identity_recipient;
        if published.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(published, Some(identity));
}

/// A resume's authorization runs on the row it claims, under the guard it
/// claims the dispatch window under: a row recreated at the outpoint for
/// another recipient after an earlier read is seen as it is now, and a
/// refusal sends nothing and leaves no claim to hold back rejection
/// cleanup.
#[tokio::test]
async fn should_authorize_a_resume_on_the_row_it_claims() {
    let authorized_for = dpp::prelude::Identifier::from([0x62; 32]);
    let rebuilt_for = dpp::prelude::Identifier::from([0x63; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, out_point) =
        unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Built).await;
    manager
        .core
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&manager.core.wallet_id)
        .unwrap()
        .tracked_asset_locks
        .get_mut(&out_point)
        .unwrap()
        .identity_recipient = Some(rebuilt_for);
    let sends_before = manager.core.broadcaster.calls();

    let result =
        manager
            .resume_authorized_asset_lock(&out_point, Some(Duration::from_millis(50)), &|row| {
                match row.identity_recipient {
                    Some(recorded) if recorded == authorized_for => Ok(()),
                    recorded => Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
                        out_point,
                        recorded: recorded.unwrap_or_default(),
                        requested: authorized_for,
                    }),
                }
            })
            .await;

    assert!(
        matches!(
            result,
            Err(PlatformWalletError::AssetLockIdentityRecipientMismatch { recorded, .. })
                if recorded == rebuilt_for
        ),
        "{result:?}"
    );
    assert_eq!(
        manager.core.broadcaster.calls(),
        sends_before,
        "nothing was sent"
    );
    assert!(
        !manager.resume_cleanup_excluded(&out_point),
        "no dispatch claim was left behind"
    );
}

/// A committed assignment is not published over another recipient the
/// row in memory records: rejection cleanup can remove the row assigned
/// and a build for another identity recreate the same outpoint, with its
/// own recipient, before the publication takes the manager lock. That
/// recipient stays, and the assignment reports the mismatch.
#[tokio::test]
async fn should_not_publish_an_assignment_over_a_recreated_rows_recipient() {
    let assigned = dpp::prelude::Identifier::from([0x60; 32]);
    let rebuilt_for = dpp::prelude::Identifier::from([0x61; 32]);
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, out_point) =
        unassigned_top_up_lock(Arc::clone(&persistence), AssetLockStatus::Built).await;
    let wallet_manager = Arc::clone(&manager.core.wallet_manager);
    let wallet_id = manager.core.wallet_id;
    *persistence.on_assign.lock().unwrap() = Some(Box::new(move || {
        // The row recreated for another identity, as its build tracks it.
        let mut wm = wallet_manager
            .try_write()
            .expect("the assignment holds no manager lock at the backend");
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .tracked_asset_locks
            .get_mut(&out_point)
            .unwrap()
            .identity_recipient = Some(rebuilt_for);
    }));

    let result = assign_on_current_generation(&manager, &out_point, assigned).await;

    assert!(
        matches!(
            result,
            Err(PlatformWalletError::AssetLockIdentityRecipientMismatch {
                recorded,
                requested,
                ..
            }) if recorded == rebuilt_for && requested == assigned
        ),
        "{result:?}"
    );
    assert_eq!(
        manager.list_tracked_locks().await[0].identity_recipient,
        Some(rebuilt_for)
    );
}

/// A recipient-less lock rebuilt from a finalized transaction after a
/// restore is not listed as unassigned: Platform has most likely consumed
/// it long ago, and nothing can check (it may still be assigned with the
/// acknowledgement, see
/// `should_assign_a_recipient_less_lock_only_when_acknowledged`). A
/// consumed lock is refused as consumed even with the acknowledgement, and
/// nothing is recorded or stored.
#[tokio::test]
async fn should_refuse_to_assign_a_consumed_lock_and_not_list_a_recovered_one() {
    let identity = dpp::prelude::Identifier::from([0x5e; 32]);
    for status in [
        AssetLockStatus::RecoveredFromChain,
        AssetLockStatus::Consumed,
    ] {
        let persistence = Arc::new(CapturingPersistence {
            records_identity_recipients: true,
            commits_inline: true,
            ..Default::default()
        });
        let (manager, out_point) =
            unassigned_top_up_lock(Arc::clone(&persistence), status.clone()).await;
        let tracked = manager.list_tracked_locks().await;
        assert!(!tracked[0].is_unassigned_identity_top_up(), "{status:?}");
        if status != AssetLockStatus::Consumed {
            continue;
        }
        let stores_before = persistence.stored.lock().unwrap().len();

        let result = assign_on_current_generation(&manager, &out_point, identity).await;

        assert!(
            matches!(result, Err(PlatformWalletError::AssetLockAlreadyConsumed(o))
                    if o == out_point),
            "{result:?}"
        );
        assert_eq!(
            manager.list_tracked_locks().await[0].identity_recipient,
            None
        );
        assert_eq!(persistence.stored.lock().unwrap().len(), stores_before);
    }
}

/// Only an unbound top-up lock takes an assigned recipient, and only on a
/// backend that keeps it.
#[tokio::test]
async fn should_refuse_to_assign_a_recipient_a_lock_cannot_keep() {
    let identity = dpp::prelude::Identifier::from([0x53; 32]);
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let persistence = Arc::new(CapturingPersistence {
        records_identity_recipients: true,
        commits_inline: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let (_, out_point) = manager
        .broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            None,
            &signer,
            None,
            None,
            |_| {},
        )
        .await
        .expect("an address top-up lock builds and broadcasts");
    assert!(matches!(
        assign_on_current_generation(&manager, &out_point, identity).await,
        Err(PlatformWalletError::AssetLockFundingMismatch { .. })
    ));

    let (manager, _signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(CountingOkBroadcaster::default()),
        Arc::new(CapturingPersistence::default()),
    )
    .await;
    assert!(matches!(
        assign_on_current_generation(&manager, &out_point, identity).await,
        Err(PlatformWalletError::Persistence(_))
    ));
}

#[tokio::test]
async fn should_report_the_lock_built_for_a_wallet_balance_funding() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysRejectedBroadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    manager
        .resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromWalletBalance {
                amount_duffs: 1_000_000,
                account_index: 0,
                max_fee_duffs: None,
            },
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            None,
            &signer,
            Some(&observer),
        )
        .await
        .err()
        .unwrap();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(persistence.removed_outpoints(), seen);
}

#[tokio::test]
async fn should_report_the_lock_built_for_an_account_drain_funding() {
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::new(AlwaysRejectedBroadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    manager
        .resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::DrainAccountBalance {
                account: AssetLockFundingAccount::CoinJoin {
                    account_index: ChildIndex::ZERO,
                },
                minimum_lock_duffs: Some(1),
            },
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            None,
            &signer,
            Some(&observer),
        )
        .await
        .err()
        .unwrap();

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(persistence.removed_outpoints(), seen);
}

#[tokio::test]
async fn should_not_report_an_outpoint_for_an_abandoned_build() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| seen.lock().unwrap().push(out_point);

    manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(u64::MAX),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            Some(&observer),
        )
        .await
        .unwrap_err();

    assert!(seen.into_inner().unwrap().is_empty());
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn drain_shortfall_reports_the_minimum_lock_floor_as_required() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;

    let (_tx, _path, _token, _accounts) = manager
        .build_unsent_asset_lock_transaction(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: None,
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await
        .unwrap();

    let shortfall = manager
        .build_unsent_asset_lock_transaction(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(12_345),
            },
            &[AccountTypePreference::CoinJoin],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await;

    match shortfall {
        Err(PlatformWalletError::AssetLockInsufficientFunds {
            available,
            required,
        }) => {
            assert_eq!(available, 0);
            assert_eq!(required, 12_345);
        }
        other => panic!("expected typed AssetLockInsufficientFunds, got {other:?}"),
    }

    assert_eq!(broadcaster.calls(), 0);
}

async fn funded_asset_lock_manager<B: TransactionBroadcaster>(
    broadcaster: Arc<B>,
) -> (
    Arc<AssetLockManager<B>>,
    WalletSigner,
    Arc<CapturingPersistence>,
) {
    let persistence = Arc::new(CapturingPersistence::default());
    let (manager, signer) =
        funded_asset_lock_manager_with_persistence(broadcaster, Arc::clone(&persistence)).await;
    (manager, signer, persistence)
}

async fn funded_asset_lock_manager_with_persistence<
    B: TransactionBroadcaster,
    P: PlatformWalletPersistence + 'static,
>(
    broadcaster: Arc<B>,
    persistence: Arc<P>,
) -> (Arc<AssetLockManager<B>>, WalletSigner) {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;

    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(AssetLockManager::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(wallet_id, persistence as Arc<dyn PlatformWalletPersistence>),
        Arc::clone(&generation),
    ));

    (manager, signer)
}

/// An identity's top-up account starts with five addresses. Each top-up the wallet sees extends
/// it, so the sixth and every later one can be built, each on an address of its own.
#[tokio::test]
async fn should_fund_more_top_ups_of_one_identity_than_its_account_starts_with() {
    const IDENTITY_INDEX: u32 = 3;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(broadcaster).await;
    let mut funding_paths = std::collections::BTreeSet::new();

    for height in 0..7 {
        let (path, out_point) = manager
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityTopUp,
                IDENTITY_INDEX,
                &signer,
            )
            .await
            .unwrap_or_else(|error| panic!("top-up {}: {error}", height + 1));
        assert!(funding_paths.insert(path), "an address is used twice");

        let mut wm = manager.core.wallet_manager.write().await;
        let (wallet, info) = wm
            .get_wallet_mut_and_info_mut(&manager.core.wallet_id)
            .unwrap();
        let transaction = info.tracked_asset_locks[&out_point].transaction.clone();
        let context = TransactionContext::InBlock(BlockInfo::new(
            100 + height,
            dashcore::BlockHash::all_zeros(),
            1_700_000_000,
        ));
        info.check_core_transaction(&transaction, context, wallet, true, true)
            .await;
    }
}

/// An identity's first top-up adds its account, which rewinds the scan. The rewound position is
/// stored with the account, or a restart before the scan is done would never run it.
#[tokio::test]
async fn should_store_the_rewound_scan_with_the_account_a_first_top_up_adds() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) = funded_asset_lock_manager(broadcaster).await;
    manager
        .core
        .wallet_manager
        .write()
        .await
        .info_mut(&manager.core.wallet_id)
        .core_wallet
        .metadata
        .synced_height = 500;

    manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            0,
            &signer,
        )
        .await
        .unwrap();

    let stored: Vec<_> = persistence
        .stored
        .lock()
        .unwrap()
        .drain(..)
        .filter(|changeset| !changeset.account_registrations.is_empty())
        .map(|changeset| changeset.core.expect("the scan position"))
        .map(|core| (core.synced_height, core.synced_height_is_rewind))
        .collect();
    assert_eq!(stored, [(Some(0), true)]);
    let cursors = manager.durable_cursors.lock().await;
    assert_eq!(cursors[&manager.core.wallet_id], DurableCursor::at(0));
}

/// With no address to fund the lock from, nothing is built: the failure says so instead of
/// "may have been sent", and the inputs stay free.
#[tokio::test]
async fn should_report_a_top_up_without_a_funding_address_as_not_sent() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let top_up = || {
        manager.broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityTopUp,
            0,
            &signer,
        )
    };
    top_up().await.unwrap();
    {
        let mut wm = manager.core.wallet_manager.write().await;
        let account = wm
            .info_mut(&manager.core.wallet_id)
            .core_wallet
            .accounts
            .identity_topup
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        while let Ok(address) = account.next_address(None) {
            account.mark_address_used(&address);
        }
    }

    let error = top_up().await.unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(message)
            if message.contains("No unused addresses available")
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(!error.is_retryable());
    assert_eq!(broadcaster.calls(), 1, "only the first top-up was sent");
    assert_eq!(manager.list_tracked_locks().await.len(), 1);
}

#[tokio::test]
async fn should_end_funding_before_building_a_new_lock_when_teardown_is_queued() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) = funded_asset_lock_manager(broadcaster.clone()).await;
    let generation = manager.core.generation();
    let binding = generation.payment_guard().await;
    let mut removal = Box::pin(generation.teardown_guard());
    assert!(futures::poll!(removal.as_mut()).is_pending());
    let error = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .now_or_never()
        .expect("funding must not wait behind teardown")
        .unwrap_err();
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::WalletRemovedBeforeSend(_)
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0);
    assert!(persistence.stored.lock().unwrap().is_empty());
    drop(binding);
    drop(removal.await);
}

#[tokio::test]
async fn asset_lock_build_persists_funding_account_used_index() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysRejectedBroadcaster)).await;

    let _ = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await;

    let stored = persistence.stored.lock().unwrap();
    let persisted_invitation_used = stored.iter().any(|cs| {
        cs.account_address_pools.iter().any(|entry| {
            matches!(entry.account_type, AccountType::IdentityInvitation)
                && entry.addresses.iter().any(|a| {
                    matches!(
                        a.state,
                        key_wallet::managed_account::address_pool::AddressState::Used
                    )
                })
        })
    });
    assert!(persisted_invitation_used);
}

#[tokio::test]
async fn rejected_asset_lock_broadcast_untracks_row_and_releases_reservation() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysRejectedBroadcaster)).await;

    let result = manager.prove_registration(1_000_000, &signer).await;
    assert_matches!(result, Err(PlatformWalletError::TransactionBroadcast(_)));

    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        assert!(
            info.tracked_asset_locks.is_empty(),
            "rejected lock must be untracked, got {:?}",
            info.tracked_asset_locks
        );
    }
    assert_eq!(persistence.removed_outpoints().len(), 1);

    let rebuild = manager.build_registration(1_000_000, &signer).await;
    assert!(
        rebuild.is_ok(),
        "rebuild after a rejected broadcast should reselect the released \
         inputs, got {rebuild:?}"
    );
}

#[tokio::test]
async fn ambiguous_asset_lock_broadcast_keeps_reservation_and_built_row() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    let result = manager.prove_registration(1_000_000, &signer).await;
    assert_matches!(
        result
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source),
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    );

    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        assert_eq!(info.tracked_asset_locks.len(), 1);
        let lock = info.tracked_asset_locks.values().next().unwrap();
        assert_eq!(lock.status, AssetLockStatus::Built);
        let error = result.as_ref().unwrap_err();
        assert_eq!(error.held_asset_lock(), None);
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());
    }
    assert!(persistence.removed_outpoints().is_empty());

    let rebuild = manager.build_registration(1_000_000, &signer).await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
}

/// Broadcaster that simulates the racing interleave the release gate exists for: "during" the
/// broadcast a concurrent `resume_asset_lock` advances the tracked row to `Broadcast`, then the
/// original call still comes back `Rejected`. The advanced row means another attempt owns the
/// transaction and may still deliver it, so the cleanup must keep it AND keep the funding
/// reservation.
struct RejectAfterConcurrentResumeBroadcaster {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
}

#[async_trait]
impl TransactionBroadcaster for RejectAfterConcurrentResumeBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm.info_mut(&self.wallet_id);
        let lock = info
            .tracked_asset_locks
            .values_mut()
            .next()
            .expect("Built row tracked before broadcast");
        lock.status = AssetLockStatus::Broadcast;
        drop(wm);
        Err(BroadcastError::Rejected {
            reason: "simulated rejection racing a concurrent resume".to_string(),
        })
    }
}

#[tokio::test]
async fn rejected_broadcast_racing_concurrent_resume_keeps_row_and_reservation() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;

    let broadcaster = Arc::new(RejectAfterConcurrentResumeBroadcaster {
        wallet_manager: Arc::clone(&wallet_manager),
        wallet_id,
    });
    let persistence = Arc::new(CapturingPersistence::default());
    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(AssetLockManager::new(
        sdk,
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    ));

    let result = manager.prove_registration(1_000_000, &signer).await;
    assert_matches!(
        result
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source),
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    );

    {
        let wm = wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        assert_eq!(info.tracked_asset_locks.len(), 1);
        let lock = info.tracked_asset_locks.values().next().unwrap();
        assert_eq!(lock.status, AssetLockStatus::Broadcast);
        let error = result.as_ref().unwrap_err();
        assert_eq!(error.held_asset_lock(), None);
    }
    assert!(persistence.removed_outpoints().is_empty());

    let rebuild = manager.build_registration(1_000_000, &signer).await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
}

/// Simulates a resume attaching finality while the create path is waiting
/// for its broadcast result.
struct FinalizeDuringCreateBroadcast {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    proof: Mutex<Option<dpp::prelude::AssetLockProof>>,
}

#[async_trait]
impl TransactionBroadcaster for FinalizeDuringCreateBroadcast {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;

        let mut wm = self.wallet_manager.write().await;
        let lock = wm
            .info_mut(&self.wallet_id)
            .tracked_asset_locks
            .values_mut()
            .next()
            .unwrap();
        assert_eq!(lock.status, AssetLockStatus::Built);
        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1_234,
            out_point: lock.out_point,
        });
        lock.status = AssetLockStatus::ChainLocked;
        lock.proof = Some(proof.clone());
        *self.proof.lock().unwrap() = Some(proof);
        Ok(transaction.txid())
    }
}

#[tokio::test]
async fn create_broadcast_does_not_downgrade_a_concurrently_finalized_row() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let broadcaster = Arc::new(FinalizeDuringCreateBroadcast {
        wallet_manager: Arc::clone(&wallet_manager),
        wallet_id,
        proof: Mutex::new(None),
    });
    let persistence = Arc::new(CapturingPersistence::default());
    let manager = AssetLockManager::new(
        fixtures::mock_sdk(),
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::new(Notify::new()),
        Arc::clone(&broadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    );

    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();
    let staged_proof = broadcaster.proof.lock().unwrap().clone().unwrap();

    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .info(&wallet_id)
            .tracked_asset_locks
            .get(&out_point)
            .unwrap();
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof.as_ref(), Some(&staged_proof));
    }

    let stored = persistence.stored.lock().unwrap();
    let persisted_downgrade = stored
        .iter()
        .filter_map(|changeset| changeset.asset_locks.as_ref())
        .filter_map(|changeset| changeset.asset_locks.get(&out_point))
        .any(|entry| entry.status == AssetLockStatus::Broadcast && entry.proof.is_some());
    assert!(!persisted_downgrade);
}

/// Persistence stub whose FIRST address-pool store blocks on a 2-party
/// barrier until the test arrives, holding that build inside its persist
/// while the other build runs. Later stores pass straight through.
struct GatedPoolPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    first_pool_store: std::sync::Barrier,
    gate_used: std::sync::atomic::AtomicBool,
    pool_stores_seen: std::sync::atomic::AtomicUsize,
    first_parked: std::sync::atomic::AtomicBool,
}

impl PlatformWalletPersistence for GatedPoolPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if !changeset.account_address_pools.is_empty() {
            self.pool_stores_seen.fetch_add(1, Ordering::SeqCst);
            if !self.gate_used.swap(true, Ordering::SeqCst) {
                self.first_parked.store(true, Ordering::SeqCst);
                self.first_pool_store.wait();
            }
        }
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    noop_persistence!(flush, load);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_invitation_builds_cannot_roll_back_the_used_index_snapshot() {
    let (wallet_manager, wallet_id, generation, signer) =
        crate::test_support::funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[10_000_000, 10_000_000],
        )
        .await;

    let persistence = Arc::new(GatedPoolPersistence {
        stored: Mutex::new(Vec::new()),
        first_pool_store: std::sync::Barrier::new(2),
        gate_used: std::sync::atomic::AtomicBool::new(false),
        pool_stores_seen: std::sync::atomic::AtomicUsize::new(0),
        first_parked: std::sync::atomic::AtomicBool::new(false),
    });
    let sdk = fixtures::mock_sdk();
    let manager = Arc::new(AssetLockManager::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(AlwaysOkBroadcaster),
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        Arc::clone(&generation),
    ));

    let manager_a = Arc::clone(&manager);
    let signer_a = signer.clone();
    let a = tokio::spawn(async move {
        manager_a
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &signer_a,
            )
            .await
    });

    while !persistence.first_parked.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let manager_b = Arc::clone(&manager);
    let b = tokio::spawn(async move {
        manager_b
            .broadcast_funded_asset_lock(
                1_000_000,
                0,
                AssetLockFundingType::IdentityInvitation,
                0,
                &signer,
            )
            .await
    });

    loop {
        let regressed = persistence.pool_stores_seen.load(Ordering::SeqCst) >= 2;
        let serialized = manager.operations.build_serial_gate.load(Ordering::SeqCst) >= 2;
        if regressed || serialized {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    persistence.first_pool_store.wait();

    a.await.unwrap().unwrap();
    b.await.unwrap().unwrap();

    // Successive persisted invitation-pool snapshots must never lose a
    // used index, and both builds' indices must end up durably used.
    let stored = persistence.stored.lock().unwrap();
    let mut last_used = 0usize;
    for cs in stored.iter() {
        for entry in cs
            .account_address_pools
            .iter()
            .filter(|e| matches!(e.account_type, AccountType::IdentityInvitation))
        {
            let used = entry
                .addresses
                .iter()
                .filter(|a| {
                    matches!(
                        a.state,
                        key_wallet::managed_account::address_pool::AddressState::Used
                    )
                })
                .count();
            assert!(
                used >= last_used,
                "invitation pool snapshot rolled back: {used} used after {last_used}"
            );
            last_used = used;
        }
    }
    assert!(
        last_used >= 2,
        "both builds' funding indices must be durably marked used, got {last_used}"
    );
}

#[tokio::test]
async fn invitation_gate_aborts_before_broadcast_when_flush_fails() {
    let persistence = Arc::new(CapturingPersistence {
        fail_flush: true,
        ..Default::default()
    });
    // The broadcaster rejects loudly: reaching it at all would surface as
    // a `TransactionBroadcast` error, so the gate's own "aborted before
    // broadcast" message proves nothing hit the wire.
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysRejectedBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await;
    match result {
        Err(PlatformWalletError::AssetLockTransaction(msg)) => assert!(
            msg.contains("aborted before broadcast"),
            "expected the pre-broadcast durability abort, got: {msg}"
        ),
        other => panic!("expected the pre-broadcast durability abort, got {other:?}"),
    }
    assert!(persistence.flushes.load(Ordering::SeqCst) >= 1);

    // The abort released the pooled reservations across every
    // contributing account: an IMMEDIATE rebuild must get through coin
    // selection on the same fixture UTXOs and reach the durability gate
    // again (the same "aborted before broadcast" error). Stranded
    // reservations would surface here as a selection failure instead,
    // stuck until the TTL sweep.
    let rebuild = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await;
    match rebuild {
        Err(PlatformWalletError::AssetLockTransaction(msg)) => assert!(
            msg.contains("aborted before broadcast"),
            "the rebuild must reselect the released inputs and reach the \
             durability gate again — a selection failure means the abort \
             stranded the pooled reservations; got: {msg}"
        ),
        other => panic!(
            "the rebuild must reach the durability gate again (inputs \
             released), got {other:?}"
        ),
    }
}

#[tokio::test]
async fn should_not_gate_a_platform_address_funding_on_a_failed_flush() {
    let persistence = Arc::new(CapturingPersistence {
        fail_flush: true,
        ..Default::default()
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysRejectedBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let result = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::TransactionBroadcast(_)));
}

#[tokio::test]
async fn should_abort_an_invitation_whose_funding_index_another_flush_dropped() {
    let persistence = Arc::new(CapturingPersistence::default());
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    *persistence.overtaken_by.lock().unwrap() = Some(manager.persister.clone());

    let refused = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await;
    assert_matches!(&refused, Err(PlatformWalletError::AssetLockTransaction(message))
            if message.contains("aborted before broadcast"));
    assert!(persistence.overtaken_by.lock().unwrap().is_none());
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());

    manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await
        .unwrap();
    assert_eq!(broadcaster.calls(), 1);
}

#[tokio::test]
async fn should_not_send_a_shielded_funding_whose_recipient_row_another_flush_dropped() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let fund = || {
        manager.broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            Some(AssetLockRecipient::Shielded([7; 43])),
            &signer,
            None,
            None,
            |_| {},
        )
    };
    *persistence.overtaken_by.lock().unwrap() = Some(manager.persister.clone());

    let refused = fund().await;
    assert_matches!(&refused, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
            if message.contains("shielded recipient was not made durable before dispatch"));
    assert!(persistence.overtaken_by.lock().unwrap().is_none());
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(
        persistence.removed_outpoints(),
        persistence.stored_outpoints()
    );
    assert!(persistence.rows_on_disk().is_empty());

    let (_, out_point) = fund().await.unwrap();
    assert_eq!(broadcaster.calls(), 1);
    assert_eq!(
        manager
            .list_tracked_locks()
            .await
            .iter()
            .map(|lock| (lock.out_point, lock.shielded_recipient))
            .collect::<Vec<_>>(),
        vec![(out_point, Some([7; 43]))]
    );
}

#[tokio::test]
async fn should_leave_no_row_on_disk_for_a_shielded_funding_abandoned_after_its_row_was_written() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        overtaking_puts_back: std::sync::atomic::AtomicBool::new(true),
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    *persistence.overtaken_by.lock().unwrap() = Some(manager.persister.clone());

    let refused = manager
        .broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            Some(AssetLockRecipient::Shielded([7; 43])),
            &signer,
            None,
            None,
            |_| {},
        )
        .await;
    assert_matches!(&refused, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
            if message.contains("shielded recipient was not made durable before dispatch")
                && !message.contains("restart"));
    assert!(persistence.overtaken_by.lock().unwrap().is_none());
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(persistence.stored_outpoints().len(), 1);
    assert!(persistence.rows_on_disk().is_empty());
}

#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_removal_is_not_durable() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        overtaking_puts_back: std::sync::atomic::AtomicBool::new(true),
        fail_on_flush: Some(3),
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let fund = || {
        manager.broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            Some(AssetLockRecipient::Shielded([7; 43])),
            &signer,
            None,
            None,
            |_| {},
        )
    };
    *persistence.overtaken_by.lock().unwrap() = Some(manager.persister.clone());

    let refused = fund().await;
    assert_matches!(&refused, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
            if message.contains("a restart may still resume it"));
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(persistence.rows_on_disk().len(), 1);

    let unsent = persistence
        .stored
        .lock()
        .unwrap()
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .flat_map(|locks| locks.asset_locks.values())
        .map(|row| row.transaction.clone())
        .next()
        .unwrap();
    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        assert!(info.generation.in_broadcast_conflict(&unsent).is_some());
    }

    let rebuild = fund().await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_removal_was_refused() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        flush_keeps_buffer: std::sync::atomic::AtomicBool::new(true),
        fail_remove_store: true,
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let fund = || {
        manager.broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            Some(AssetLockRecipient::Shielded([7; 43])),
            &signer,
            None,
            None,
            |_| {},
        )
    };

    let refused = fund().await;
    assert_matches!(&refused, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
            if message.contains("a restart may still resume it"));
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.removed_outpoints().is_empty());

    persistence
        .flush_keeps_buffer
        .store(false, Ordering::SeqCst);
    manager.persister.flush().unwrap();
    assert_eq!(persistence.rows_on_disk().len(), 1);

    let rebuild = fund().await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
    assert_eq!(broadcaster.calls(), 0);
}

async fn expect_an_abandoned_shielded_funding_to_keep_its_inputs(
    manager: &AssetLockManager<CountingOkBroadcaster>,
    signer: &WalletSigner,
    broadcaster: &CountingOkBroadcaster,
) {
    let fund = || {
        manager.broadcast_funded_asset_lock_tracked(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            Some(AssetLockRecipient::Shielded([7; 43])),
            signer,
            None,
            None,
            |_| {},
        )
    };
    let refused = fund().await;
    assert_matches!(&refused, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
            if message.contains("a restart may still resume it"));
    assert!(manager.list_tracked_locks().await.is_empty());
    let rebuild = fund().await;
    assert_matches!(
        rebuild,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_refused_store_wrote_its_row()
{
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        commits_inline: true,
        lock_store_fails_after_writing: true,
        fail_remove_store: true,
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;

    expect_an_abandoned_shielded_funding_to_keep_its_inputs(&manager, &signer, &broadcaster).await;
    assert_eq!(persistence.rows_on_disk().len(), 1);
}

#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_row_another_flush_wrote() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        overtaking_commits: std::sync::atomic::AtomicBool::new(true),
        fail_on_flush: Some(3),
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    *persistence.overtaken_by.lock().unwrap() = Some(manager.persister.clone());

    expect_an_abandoned_shielded_funding_to_keep_its_inputs(&manager, &signer, &broadcaster).await;
    assert!(persistence.overtaken_by.lock().unwrap().is_none());
    assert_eq!(persistence.rows_on_disk().len(), 1);
}

#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_row_a_flush_in_progress_took(
) {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        ..Default::default()
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    *persistence.stalled_by.lock().unwrap() = Some(manager.persister.clone());

    expect_an_abandoned_shielded_funding_to_keep_its_inputs(&manager, &signer, &broadcaster).await;
    assert!(persistence.stalled_by.lock().unwrap().is_none());
    assert!(persistence.rows_on_disk().is_empty());

    persistence.let_stalled_flush_write();
    assert_eq!(persistence.rows_on_disk().len(), 1);
}

#[tokio::test]
async fn broadcast_half_leaves_broadcast_row_and_flushed_pool() {
    let persistence = Arc::new(CapturingPersistence::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysOkBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await
        .unwrap();

    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        let lock = info.tracked_asset_locks.get(&out_point).unwrap();
        assert_eq!(lock.status, AssetLockStatus::Broadcast);
    }
    assert!(persistence.flushes.load(Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn generic_resume_refuses_invitation_voucher_locks() {
    use crate::wallet::asset_lock::orchestration::AssetLockFunding;

    let persistence = Arc::new(CapturingPersistence::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysOkBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await
        .unwrap();

    let refused = manager
        .resolve_funding_with_is_timeout_fallback(
            AssetLockFunding::FromExistingAssetLock {
                out_point,
                consume_invitation_voucher: false,
            },
            AssetLockFundingType::IdentityRegistration,
            0,
            None,
            &signer,
            None,
        )
        .await;
    match refused {
        Err(PlatformWalletError::AssetLockFundingMismatch {
            actual_funding_type: AssetLockFundingType::IdentityInvitation,
            ..
        }) => {}
        Err(e) => panic!("expected the voucher-refusal error, got {e:?}"),
        Ok(_) => panic!("expected the voucher-refusal error, got Ok(..)"),
    }

    for reclaim_target in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
    ] {
        let authorized = tokio::time::timeout(
            Duration::from_millis(500),
            manager.resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point,
                    consume_invitation_voucher: true,
                },
                reclaim_target,
                0,
                None,
                &signer,
                None,
            ),
        )
        .await;
        match authorized {
            Err(_elapsed) => {} // parked in the proof wait — past the gate
            Ok(Err(PlatformWalletError::AssetLockFundingMismatch { .. })) => {
                panic!("authorized {reclaim_target:?} reclaim must pass the voucher gate")
            }
            Ok(other) => {
                drop(other);
            }
        }
    }
}

fn asset_lock_manager_over<B: TransactionBroadcaster>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    broadcaster: Arc<B>,
) -> (Arc<AssetLockManager<B>>, Arc<CapturingPersistence>) {
    asset_lock_manager_with_sdk(wallet_manager, wallet_id, broadcaster, fixtures::mock_sdk())
}

fn asset_lock_manager_with_sdk<B: TransactionBroadcaster>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    broadcaster: Arc<B>,
    sdk: Arc<dash_sdk::Sdk>,
) -> (Arc<AssetLockManager<B>>, Arc<CapturingPersistence>) {
    let persistence = Arc::new(CapturingPersistence::for_wallet(&wallet_manager, wallet_id));
    let generation = crate::test_support::wallet_generation(&wallet_manager, &wallet_id);
    let manager = Arc::new(AssetLockManager::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster,
        WalletPersister::new(
            wallet_id,
            Arc::clone(&persistence) as Arc<dyn PlatformWalletPersistence>,
        ),
        generation,
    ));
    (manager, persistence)
}

#[tokio::test]
async fn pooled_asset_lock_spans_the_standard_families() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let (manager, _persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );

    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();

    let wm = manager.core.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).unwrap();
    let tracked = info.tracked_asset_locks.get(&out_point).unwrap();
    assert!(
        tracked.transaction.input.len() >= 2,
        "a lock above either family's balance needs inputs from both, got {}",
        tracked.transaction.input.len()
    );
}

#[tokio::test]
async fn pooled_asset_lock_spends_dashpay_contact_funds() {
    let (wallet_manager, wallet_id, _generation, signer, _contact_account) =
        funded_wallet_manager_with_contact(&[700_000], &[700_000]).await;
    let (manager, _persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );

    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();

    let wm = manager.core.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).unwrap();
    let tracked = info.tracked_asset_locks.get(&out_point).unwrap();
    assert!(tracked.transaction.input.len() >= 2);
}

#[tokio::test]
async fn rejected_pooled_broadcast_releases_every_contributing_account() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let (manager, _persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
    );

    let rejected = manager.prove_registration(1_000_000, &signer).await;
    assert_matches!(rejected, Err(PlatformWalletError::TransactionBroadcast(_)));
    {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&wallet_id).unwrap();
        assert!(info.tracked_asset_locks.is_empty());
    }

    let (rebuilt, _path) = manager
        .build_registration(1_000_000, &signer)
        .await
        .unwrap();
    assert!(
        rebuilt.input.len() >= 2,
        "the rebuild must reselect inputs from both families, got {}",
        rebuilt.input.len()
    );
}

/// Broadcaster double that sequences the initial build's definite
/// rejection against a resume parked in the transport-readiness wait.
struct RejectTheBuildAndParkTheResume {
    calls: std::sync::atomic::AtomicUsize,
    dispatched: Mutex<Vec<(Txid, bool)>>,
    at_broadcast: Arc<tokio::sync::Barrier>,
    reject_gate: Arc<tokio::sync::Barrier>,
    resume_parked: Arc<tokio::sync::Barrier>,
    transport_gate: Arc<tokio::sync::Barrier>,
    resume_sent: Option<Arc<tokio::sync::Barrier>>,
    accept_resume: bool,
}

impl RejectTheBuildAndParkTheResume {
    fn dispatched(&self) -> Vec<(Txid, bool)> {
        self.dispatched.lock().unwrap().clone()
    }
}

#[async_trait]
impl TransactionBroadcaster for RejectTheBuildAndParkTheResume {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let accepted = call > 0 && self.accept_resume;
        self.dispatched
            .lock()
            .unwrap()
            .push((transaction.txid(), accepted));
        if call == 0 {
            self.at_broadcast.wait().await;
            self.reject_gate.wait().await;
            return Err(BroadcastError::Rejected {
                reason: "bad-txns-inputs-missingorspent".to_string(),
            });
        }
        if !accepted {
            return Err(BroadcastError::Rejected {
                reason: "simulated pre-dispatch rejection".to_string(),
            });
        }
        if let Some(resume_sent) = &self.resume_sent {
            resume_sent.wait().await;
        }
        Ok(transaction.txid())
    }

    async fn wait_until_ready(&self, _timeout: Duration) -> bool {
        self.resume_parked.wait().await;
        self.transport_gate.wait().await;
        true
    }
}

/// Persistence double that supplies an InstantSend record from durable storage and pauses on the
/// validation lookup made only after the resume has turned that record into a proof.
struct ObservableLocalProofPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    record: Mutex<Option<TransactionRecord>>,
    lookups: std::sync::atomic::AtomicUsize,
    proof_observed: Notify,
    proof_gate: std::sync::Barrier,
}

impl ObservableLocalProofPersistence {
    fn new() -> Self {
        Self {
            stored: Mutex::new(Vec::new()),
            record: Mutex::new(None),
            lookups: std::sync::atomic::AtomicUsize::new(0),
            proof_observed: Notify::new(),
            proof_gate: std::sync::Barrier::new(2),
        }
    }

    fn removed_outpoints(&self) -> Vec<OutPoint> {
        self.stored
            .lock()
            .unwrap()
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .flat_map(|locks| locks.removed.iter().copied())
            .collect()
    }
}

impl PlatformWalletPersistence for ObservableLocalProofPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.stored.lock().unwrap().push(changeset);
        Ok(())
    }

    noop_persistence!(flush, load);

    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        let lookup = self.lookups.fetch_add(1, Ordering::SeqCst);
        if lookup == 1 {
            self.proof_observed.notify_one();
            tokio::task::block_in_place(|| self.proof_gate.wait());
        }
        Ok(self.record.lock().unwrap().clone())
    }
}

fn instant_send_record(transaction: Transaction) -> TransactionRecord {
    TransactionRecord::new(
        transaction,
        fixtures::BIP44,
        TransactionContext::InstantSend(
            dashcore::ephemerealdata::instant_lock::InstantLock::default(),
        ),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    )
}

async fn the_only_tracked_outpoint(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> OutPoint {
    let wm = wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).unwrap();
    assert_eq!(info.tracked_asset_locks.len(), 1);
    *info.tracked_asset_locks.keys().next().unwrap()
}

#[tokio::test]
async fn a_rejection_cleanup_cannot_release_inputs_under_a_parked_resume() {
    let (wallet_manager, wallet_id, _generation, signer) = fixtures::funded_bip44().await;
    let broadcaster = Arc::new(RejectTheBuildAndParkTheResume {
        calls: std::sync::atomic::AtomicUsize::new(0),
        dispatched: Mutex::new(Vec::new()),
        at_broadcast: Arc::new(tokio::sync::Barrier::new(2)),
        reject_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_parked: Arc::new(tokio::sync::Barrier::new(2)),
        transport_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_sent: None,
        accept_resume: true,
    });
    let (manager, persistence) = asset_lock_manager_over(
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::clone(&broadcaster),
    );

    let build = async { manager.prove_registration(1_000_000, &signer).await };

    let reach = |step: &'static str, wait| async move {
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .unwrap_or_else(|_| panic!("the interleaving never reached: {step}"));
    };

    let coordinator = async {
        reach("the build's broadcast", broadcaster.at_broadcast.wait()).await;
        let out_point = the_only_tracked_outpoint(&wallet_manager, wallet_id).await;

        let resume = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move {
                manager
                    .resume_asset_lock(&out_point, Some(Duration::from_millis(1)))
                    .await
            }
        });
        reach(
            "the resume's transport wait",
            broadcaster.resume_parked.wait(),
        )
        .await;

        reach("the build's rejection", broadcaster.reject_gate.wait()).await;
        (out_point, resume)
    };

    let (build_result, (out_point, resume)) = tokio::join!(build, coordinator);

    assert_eq!(
        build_result
            .as_ref()
            .err()
            .and_then(|e| e.held_asset_lock()),
        None
    );
    let _ = out_point;
    let Err(PlatformWalletError::TransactionBroadcastUnconfirmed(reason)) = build_result
        .as_ref()
        .map_err(PlatformWalletError::dispatched_source)
    else {
        panic!(
            "with a resume holding the dispatch window the cleanup cannot run, so \
             the definite-rejection contract — row gone, inputs released, rebuild \
             safe — does not hold and must not be reported: {build_result:?}"
        );
    };
    assert!(
        reason.contains("resume"),
        "the unknown outcome must name the concurrent resume that kept the row, \
         so the verdict is not read as an ordinary ambiguous broadcast: {reason}"
    );
    {
        let wm = wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&wallet_id).unwrap();
        assert_eq!(
            info.tracked_asset_locks
                .get(&out_point)
                .map(|lock| lock.status.clone()),
            Some(AssetLockStatus::Built)
        );
    }
    assert!(
        persistence.removed_outpoints().is_empty(),
        "and no persisted-row deletion may be queued for it either, got {:?}",
        persistence.removed_outpoints()
    );

    let rebuild = manager.build_registration(1_000_000, &signer).await;
    match rebuild {
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. }) => {}
        other => panic!(
            "the rejection cleanup released the inputs of a transaction a parked \
             resume is still about to broadcast — a rebuild from them creates a \
             second asset lock beside a live one: {other:?}"
        ),
    }

    tokio::time::timeout(Duration::from_secs(30), broadcaster.transport_gate.wait())
        .await
        .unwrap();
    let _ = resume.await.unwrap();
    let dispatched = broadcaster.dispatched();
    assert_eq!(dispatched.len(), 2);
    assert!(
        dispatched[1].1,
        "and that send has to be one the transport accepted — a second \
         refusal would leave nothing on the wire and the interleaving \
         would be harmless for the wrong reason: {dispatched:?}"
    );
    assert_eq!(dispatched[0].0, dispatched[1].0);
}

#[tokio::test]
async fn should_release_cleanup_exclusion_after_a_predispatch_resume_rejection() {
    let (wallet_manager, wallet_id, _generation, signer) = fixtures::funded_bip44().await;
    let broadcaster = Arc::new(RejectTheBuildAndParkTheResume {
        calls: std::sync::atomic::AtomicUsize::new(0),
        dispatched: Mutex::new(Vec::new()),
        at_broadcast: Arc::new(tokio::sync::Barrier::new(2)),
        reject_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_parked: Arc::new(tokio::sync::Barrier::new(2)),
        transport_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_sent: None,
        accept_resume: false,
    });
    let (manager, persistence) = asset_lock_manager_over(
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::clone(&broadcaster),
    );

    let build = async { manager.prove_registration(1_000_000, &signer).await };
    let coordinator = async {
        tokio::time::timeout(Duration::from_secs(30), broadcaster.at_broadcast.wait())
            .await
            .unwrap();
        let out_point = the_only_tracked_outpoint(&wallet_manager, wallet_id).await;
        let resume = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move {
                manager
                    .resume_asset_lock(&out_point, Some(Duration::from_millis(1)))
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(30), broadcaster.resume_parked.wait())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), broadcaster.transport_gate.wait())
            .await
            .unwrap();
        let resume_result = tokio::time::timeout(Duration::from_secs(30), resume)
            .await
            .unwrap()
            .unwrap();
        assert_matches!(
            resume_result
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        );

        tokio::time::timeout(Duration::from_secs(30), broadcaster.reject_gate.wait())
            .await
            .unwrap();
        out_point
    };

    let (build_result, out_point) = tokio::join!(build, coordinator);
    assert_matches!(
        build_result,
        Err(PlatformWalletError::TransactionBroadcast(_))
    );
    assert!(persistence.removed_outpoints().contains(&out_point));
    assert!(!wallet_manager
        .read()
        .await
        .get_wallet_and_info(&wallet_id)
        .unwrap()
        .1
        .tracked_asset_locks
        .contains_key(&out_point));
    assert!(manager.build_registration(1_000_000, &signer).await.is_ok());
    assert_eq!(
        broadcaster
            .dispatched()
            .iter()
            .map(|(_, sent)| *sent)
            .collect::<Vec<_>>(),
        vec![false, false]
    );
}

#[tokio::test]
async fn cancelling_after_an_observable_resume_send_keeps_cleanup_excluded() {
    let (wallet_manager, wallet_id, _generation, signer) = fixtures::funded_bip44().await;
    let broadcaster = Arc::new(RejectTheBuildAndParkTheResume {
        calls: std::sync::atomic::AtomicUsize::new(0),
        dispatched: Mutex::new(Vec::new()),
        at_broadcast: Arc::new(tokio::sync::Barrier::new(2)),
        reject_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_parked: Arc::new(tokio::sync::Barrier::new(2)),
        transport_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_sent: Some(Arc::new(tokio::sync::Barrier::new(2))),
        accept_resume: true,
    });
    let (manager, persistence) = asset_lock_manager_over(
        Arc::clone(&wallet_manager),
        wallet_id,
        Arc::clone(&broadcaster),
    );

    let build = async { manager.prove_registration(1_000_000, &signer).await };
    let coordinator = async {
        tokio::time::timeout(Duration::from_secs(30), broadcaster.at_broadcast.wait())
            .await
            .unwrap();
        let out_point = the_only_tracked_outpoint(&wallet_manager, wallet_id).await;
        let resume = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move {
                manager
                    .resume_asset_lock(&out_point, Some(Duration::from_millis(1)))
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(30), broadcaster.resume_parked.wait())
            .await
            .unwrap();

        let block_status_write = wallet_manager.read().await;
        tokio::time::timeout(Duration::from_secs(30), broadcaster.transport_gate.wait())
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(30),
            broadcaster.resume_sent.as_ref().unwrap().wait(),
        )
        .await
        .unwrap();
        resume.abort();
        assert!(resume
            .await
            .expect_err("the resume must be cancelled")
            .is_cancelled());
        drop(block_status_write);
        tokio::time::timeout(Duration::from_secs(30), broadcaster.reject_gate.wait())
            .await
            .unwrap();
        out_point
    };

    let (build_result, out_point) = tokio::join!(build, coordinator);
    assert_matches!(
        build_result
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source),
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    );
    assert!(persistence.removed_outpoints().is_empty());
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_and_info(&wallet_id)
            .unwrap()
            .1
            .tracked_asset_locks
            .get(&out_point)
            .map(|lock| lock.status.clone()),
        Some(AssetLockStatus::Built)
    );
    assert_matches!(
        manager.build_registration(1_000_000, &signer).await,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_after_observing_local_proof_keeps_cleanup_excluded() {
    let broadcaster = Arc::new(RejectTheBuildAndParkTheResume {
        calls: std::sync::atomic::AtomicUsize::new(0),
        dispatched: Mutex::new(Vec::new()),
        at_broadcast: Arc::new(tokio::sync::Barrier::new(2)),
        reject_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_parked: Arc::new(tokio::sync::Barrier::new(2)),
        transport_gate: Arc::new(tokio::sync::Barrier::new(2)),
        resume_sent: None,
        accept_resume: true,
    });
    let persistence = Arc::new(ObservableLocalProofPersistence::new());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::clone(&broadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let wallet_manager = Arc::clone(&manager.core.wallet_manager);
    let wallet_id = manager.core.wallet_id;

    let build = async { manager.prove_registration(1_000_000, &signer).await };
    let coordinator = async {
        tokio::time::timeout(Duration::from_secs(30), broadcaster.at_broadcast.wait())
            .await
            .unwrap();
        let (out_point, transaction) = {
            let mut wm = wallet_manager.write().await;
            let (_, info) = wm.get_wallet_and_info_mut(&wallet_id).unwrap();
            let lock = info.tracked_asset_locks.values().next().unwrap();
            let out_point = lock.out_point;
            let transaction = lock.transaction.clone();
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .remove(&transaction.txid());
            (out_point, transaction)
        };
        *persistence.record.lock().unwrap() = Some(instant_send_record(transaction));

        let resume = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.resume_asset_lock(&out_point, None).await }
        });
        tokio::time::timeout(
            Duration::from_secs(30),
            persistence.proof_observed.notified(),
        )
        .await
        .unwrap();
        let wallet_write = wallet_manager.write().await;
        tokio::task::block_in_place(|| persistence.proof_gate.wait());
        resume.abort();
        assert!(resume
            .await
            .expect_err("the resume must be cancelled")
            .is_cancelled());
        drop(wallet_write);
        tokio::time::timeout(Duration::from_secs(30), broadcaster.reject_gate.wait())
            .await
            .unwrap();
        out_point
    };

    let (build_result, out_point) = tokio::join!(build, coordinator);
    assert_matches!(
        build_result
            .as_ref()
            .map_err(PlatformWalletError::dispatched_source),
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    );
    assert!(persistence.removed_outpoints().is_empty());
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_and_info(&wallet_id)
            .unwrap()
            .1
            .tracked_asset_locks
            .get(&out_point)
            .map(|lock| lock.status.clone()),
        Some(AssetLockStatus::Built)
    );
    assert_matches!(
        manager.build_registration(1_000_000, &signer).await,
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
    );
}

#[tokio::test]
async fn a_released_dispatch_claim_lets_the_cleanup_remove_the_row() {
    let (manager, signer, _persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    let _ = manager.prove_registration(1_000_000, &signer).await;
    let out_point =
        the_only_tracked_outpoint(&manager.core.wallet_manager, manager.core.wallet_id).await;

    let first = manager.claim_resume_dispatch(out_point);
    let second = manager.claim_resume_dispatch(out_point);
    assert!(manager
        .untrack_asset_lock(&out_point)
        .await
        .removed
        .is_empty());

    drop(first);
    assert!(manager
        .untrack_asset_lock(&out_point)
        .await
        .removed
        .is_empty());

    drop(second);
    assert!(manager
        .untrack_asset_lock(&out_point)
        .await
        .removed
        .contains(&out_point));
    let wm = manager.core.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
    assert!(!info.tracked_asset_locks.contains_key(&out_point));
}

#[tokio::test]
async fn should_wallet_drain_refuse_missing_durable_wallet_snapshot() {
    let (wallet_manager, wallet_id, generation, _) = fixtures::funded_bip44().await;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        fixtures::mock_sdk(),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(
            wallet_id,
            Arc::new(CapturingPersistence {
                commits_inline: true,
                ..Default::default()
            }),
        ),
        Arc::clone(&generation),
    );
    // A globally successful load that omits this wallet must never be
    // interpreted as a definitive NotSent for an old persisted host UUID.
    assert_matches!(
        manager.wallet_drain_operation_status([81; 16]).await,
        Err(PlatformWalletError::Persistence(message))
            if message.contains("wallet missing from durable snapshot"));
    let operation = Arc::new(AssetLockOperationContext::new([81; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    assert_matches!(
        manager.begin_wallet_drain(&operation).await,
        Err(PlatformWalletError::Persistence(message))
            if message.contains("wallet missing from durable snapshot"));
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::Pending
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
}

#[tokio::test]
async fn should_wallet_drain_release_only_the_last_matching_prebuild_registration() {
    let (wallet_manager, wallet_id, _, _) = fixtures::funded_bip44().await;
    let (manager, _) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let operation = Arc::new(AssetLockOperationContext::new([82; 16]));
    let outer = manager.register_wallet_drain_operation(operation.clone());
    let inner = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let same_id = Arc::new(AssetLockOperationContext::new([82; 16]));
    let unrelated = manager.register_wallet_drain_operation(same_id.clone());
    drop(inner);
    assert_eq!(
        manager
            .wallet_drain_operation_status([82; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending
    );
    drop(outer);
    assert_eq!(
        manager
            .wallet_drain_operation_status([82; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending
    );
    assert!(manager.begin_wallet_drain(&same_id).await.is_err());
    drop(unrelated);
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::Pending
    );
    assert_eq!(
        manager
            .wallet_drain_operation_status([82; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::NotSent
    );
    let _retry = manager.register_wallet_drain_operation(operation.clone());
    assert_eq!(manager.begin_wallet_drain(&operation).await.unwrap(), None);
    assert_eq!(manager.core.broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_wallet_drain_retry_after_prebuild_load_failure() {
    let (wallet_manager, wallet_id, _, _) = fixtures::funded_bip44().await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let operation = Arc::new(AssetLockOperationContext::new([83; 16]));
    persistence.fail_load.store(true, Ordering::SeqCst);
    {
        let _registration = manager.register_wallet_drain_operation(operation.clone());
        assert_matches!(
            manager.begin_wallet_drain(&operation).await,
            Err(PlatformWalletError::Persistence(_))
        );
    }
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::Pending
    );
    persistence.fail_load.store(false, Ordering::SeqCst);
    assert_eq!(
        manager
            .wallet_drain_operation_status([83; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::NotSent
    );
    for id in [[83; 16], [84; 16]] {
        let retry = Arc::new(AssetLockOperationContext::new(id));
        let _registration = manager.register_wallet_drain_operation(retry.clone());
        assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
    }
    assert_eq!(manager.core.broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
}

#[tokio::test]
async fn should_wallet_drain_pool_standard_families_without_change() {
    let (wallet_manager, wallet_id, _, signer) =
        funded_wallet_manager_dual_standard(&[700_000, 900_000], &[800_000]).await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let operation = Arc::new(AssetLockOperationContext::new([11; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    assert_eq!(
        manager
            .wallet_drain_operation_status([11; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending
    );
    assert_eq!(manager.begin_wallet_drain(&operation).await.unwrap(), None);
    let (_, outpoint) = manager
        .drain_to_shielded(1, &signer, &operation)
        .await
        .unwrap();
    let locks = manager.list_tracked_locks().await;
    let lock = locks
        .iter()
        .find(|lock| lock.out_point == outpoint)
        .unwrap();
    assert_eq!(lock.transaction.input.len(), 3);
    assert_eq!(lock.transaction.output.len(), 1);
    assert!(lock.transaction.output[0].script_pubkey.is_op_return());
    assert_eq!(lock.transaction.output[0].value, lock.amount);
    assert!(lock.amount < 2_400_000);
    assert_eq!(lock.operation_id, Some([11; 16]));
    assert!(persistence.flushes.load(Ordering::SeqCst) >= 2);
    assert_eq!(operation.snapshot().out_point, Some(outpoint));
    let replay = Arc::new(AssetLockOperationContext::new([11; 16]));
    let _replay_registration = manager.register_wallet_drain_operation(replay.clone());
    assert_eq!(
        manager.begin_wallet_drain(&replay).await.unwrap(),
        Some(outpoint)
    );
    let second = Arc::new(AssetLockOperationContext::new([12; 16]));
    let _second_registration = manager.register_wallet_drain_operation(second.clone());
    let refused = manager.begin_wallet_drain(&second).await.unwrap_err();
    assert_matches!(
        refused.dispatched_source(),
        PlatformWalletError::AssetLockTransaction(message)
            if message.contains("another wallet drain is pending")
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(
        second.snapshot().state,
        super::AssetLockOperationState::NotSent
    );
    assert_eq!(manager.core.broadcaster.calls(), 1);
    assert!(manager.consume_asset_lock(&outpoint).await.is_err());
    assert_eq!(
        manager
            .wallet_drain_operation_status([11; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending
    );
}

#[tokio::test]
async fn should_wallet_drain_include_dashpay_receiving_funds() {
    let (wallet_manager, wallet_id, _, signer, _) =
        funded_wallet_manager_with_contact(&[70_000_000], &[80_000_000]).await;
    let (manager, _) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let operation = AssetLockOperationContext::new([21; 16]);
    let (_, outpoint) = manager
        .drain_to_shielded(1, &signer, &operation)
        .await
        .unwrap();
    let locks = manager.list_tracked_locks().await;
    let lock = locks
        .iter()
        .find(|lock| lock.out_point == outpoint)
        .unwrap();
    assert_eq!(lock.transaction.input.len(), 2);
    assert_eq!(lock.transaction.output.len(), 1);
    assert!(lock.amount > 149_000_000 && lock.amount < 150_000_000);
    let fee = 150_000_000 - lock.amount;
    let size = serialize(&lock.transaction).len();
    assert!(
        fee >= core_fee_rate().calculate_fee(size),
        "the lock pays the wallet's Core fee rate: fee {fee} for {size} bytes"
    );
}

#[tokio::test]
async fn should_wallet_drain_refuse_101_inputs_before_dispatch_and_allow_100() {
    for count in [101, 100] {
        let (wallet_manager, wallet_id, _, signer) =
            crate::test_support::funded_wallet_manager_with_outputs(
                StandardAccountType::BIP44Account,
                &vec![1_000_000; count],
            )
            .await;
        let (manager, _) = asset_lock_manager_over(
            wallet_manager,
            wallet_id,
            Arc::new(CountingOkBroadcaster::default()),
        );
        let operation = AssetLockOperationContext::new([31; 16]);
        let result = manager.drain_to_shielded(1, &signer, &operation).await;
        if count == 101 {
            assert_matches!(
                result,
                Err(PlatformWalletError::AssetLockTooManyInputs {
                    count: 101,
                    max: 100,
                    resumed: false,
                })
            );
            assert_eq!(
                result.as_ref().unwrap_err().payment_delivery(),
                crate::PaymentDelivery::NotSent
            );
            assert_eq!(manager.core.broadcaster.calls(), 0);
            assert!(manager.list_tracked_locks().await.is_empty());
        } else {
            result.as_ref().unwrap();
            assert_eq!(
                manager.list_tracked_locks().await[0]
                    .transaction
                    .input
                    .len(),
                100
            );
        }
    }
}

async fn small_coin_asset_lock_manager(
    coins: usize,
) -> (Arc<AssetLockManager<CountingOkBroadcaster>>, WalletSigner) {
    let (wallet_manager, wallet_id, _, signer) = funded_wallet_manager_with_outputs(
        StandardAccountType::BIP44Account,
        &vec![1_000_000; coins],
    )
    .await;
    let (manager, _) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    (manager, signer)
}

async fn broadcast_exact_registration_lock(
    manager: &AssetLockManager<CountingOkBroadcaster>,
    signer: &WalletSigner,
    amount_duffs: u64,
    operation_tag: u8,
) -> WalletResult<(DerivationPath, OutPoint)> {
    let operation = AssetLockOperationContext::new([operation_tag; 16]);
    manager
        .broadcast_funded_asset_lock_with_operation(
            AssetLockBuildAmount::Exact(amount_duffs),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            signer,
            Some(&operation),
            None,
        )
        .await
}

#[tokio::test]
async fn should_refuse_a_fixed_amount_lock_over_100_inputs_before_dispatch() {
    let (manager, signer) = small_coin_asset_lock_manager(120).await;

    let result = broadcast_exact_registration_lock(&manager, &signer, 100_000_000, 32).await;

    assert_matches!(
            result,
            Err(PlatformWalletError::AssetLockTooManyInputs {
                count,
                max: 100,
                resumed: false,
            }) if count > 100);
    assert_eq!(manager.core.broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    let retry = broadcast_exact_registration_lock(&manager, &signer, 50_000_000, 33).await;
    retry.as_ref().unwrap();
    assert_eq!(manager.core.broadcaster.calls(), 1);
}

#[tokio::test]
async fn should_reuse_the_funding_index_after_repeated_input_cap_refusals() {
    let (manager, signer) = small_coin_asset_lock_manager(120).await;

    for tag in 40..48 {
        let result = broadcast_exact_registration_lock(&manager, &signer, 100_000_000, tag).await;
        assert_matches!(
            result,
            Err(PlatformWalletError::AssetLockTooManyInputs { .. }),
            "refusal {tag}: {result:?}"
        );
    }

    let retry = broadcast_exact_registration_lock(&manager, &signer, 50_000_000, 48).await;
    let (path, _) = retry.unwrap();
    assert_eq!(manager.core.broadcaster.calls(), 1);
    assert_eq!(
        path.into_iter().last(),
        Some(&ChildNumber::Normal(ChildIndex::ZERO))
    );
}

#[tokio::test]
async fn should_hand_back_only_the_refused_funding_index() {
    let (manager, signer) = small_coin_asset_lock_manager(120).await;

    let (published, _) = broadcast_exact_registration_lock(&manager, &signer, 10_000_000, 60)
        .await
        .unwrap();
    let refused = broadcast_exact_registration_lock(&manager, &signer, 100_000_000, 61).await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::AssetLockTooManyInputs { .. })
    );

    {
        let wm = manager.core.wallet_manager.read().await;
        let info = wm.info(&manager.core.wallet_id);
        let account = info
            .core_wallet
            .accounts
            .identity_registration
            .as_ref()
            .unwrap();
        let pool = &account.managed_account_type().address_pools()[0];
        let used: Vec<u32> = (pool.addresses().values())
            .filter(|info| info.is_used())
            .map(|info| info.index)
            .collect();
        assert_eq!(used, [0]);
        assert_eq!(pool.highest_used(), Some(0));
    }

    let (next, _) = broadcast_exact_registration_lock(&manager, &signer, 30_000_000, 62)
        .await
        .unwrap();
    let index = |path: &DerivationPath| path.into_iter().last().copied();
    assert_eq!(
        index(&published),
        Some(ChildNumber::Normal(ChildIndex::ZERO))
    );
    assert_eq!(
        index(&next),
        Some(ChildNumber::Normal(ChildIndex::new_const(1)))
    );
}

#[tokio::test]
async fn should_broadcast_a_fixed_amount_lock_of_exactly_100_inputs() {
    let (manager, signer) = small_coin_asset_lock_manager(100).await;

    let result = broadcast_exact_registration_lock(&manager, &signer, 98_000_000, 50).await;

    result.as_ref().unwrap();
    assert_eq!(manager.core.broadcaster.calls(), 1);
    let locks = manager.list_tracked_locks().await;
    assert_eq!(locks[0].transaction.input.len(), 100);
}

/// Stops signing while the builder owns the manager lock, allowing a
/// competing writer to queue before the durability checkpoint.
#[cfg(feature = "shielded")]
struct PausedDrainSigner {
    inner: WalletSigner,
    resume: Notify,
}

#[cfg(feature = "shielded")]
#[async_trait]
impl key_wallet::signer::Signer for PausedDrainSigner {
    type Error = String;

    fn supported_methods(&self) -> &[key_wallet::signer::SignerMethod] {
        self.inner.supported_methods()
    }

    async fn sign_ecdsa(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        sighash: [u8; 32],
    ) -> Result<
        (
            dashcore::crypto::ecdsa::EcdsaSignature,
            dashcore::crypto::ecdsa::EcdsaPublicKey,
        ),
        String,
    > {
        let signature = self.inner.sign_ecdsa(path, sighash).await?;
        self.resume.notified().await;
        Ok(signature)
    }

    async fn public_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<dashcore::crypto::ecdsa::EcdsaPublicKey, String> {
        self.inner.public_key(path).await
    }
}

#[cfg(feature = "shielded")]
#[async_trait]
impl key_wallet::signer::ExtendedPubKeySigner for PausedDrainSigner {
    async fn extended_public_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, String> {
        self.inner.extended_public_key(path).await
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_checkpoint_drain_before_post_build_cancellation() {
    let (wallet_manager, wallet_id, _, signer) = fixtures::funded_bip44().await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager.clone(),
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let signer = PausedDrainSigner {
        inner: signer,
        resume: Notify::new(),
    };
    let operation = Arc::new(AssetLockOperationContext::new([42; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let mut future = Box::pin(manager.drain_to_shielded(1, &signer, &operation));
    assert!(futures::poll!(&mut future).is_pending());
    let mut writer = Box::pin(wallet_manager.write());
    assert!(futures::poll!(&mut writer).is_pending());
    signer.resume.notify_one();
    assert!(futures::poll!(&mut future).is_pending());
    let blocker = writer.await;
    let outpoint = operation.snapshot().out_point.unwrap();
    {
        let stored = persistence.stored.lock().unwrap();
        assert!(stored
            .iter()
            .any(|cs| cs.asset_locks.as_ref().is_some_and(|locks| locks
                .asset_locks
                .get(&outpoint)
                .is_some_and(|lock| lock.operation_id == Some([42; 16])))));
        assert!(stored
            .iter()
            .any(|cs| cs
                .account_address_pools
                .iter()
                .any(|pool| pool.addresses.iter().any(|address| matches!(
                    address.state,
                    key_wallet::managed_account::address_pool::AddressState::Used
                )))));
    }
    assert_eq!(persistence.flushes.load(Ordering::SeqCst), 2);
    assert_eq!(manager.core.broadcaster.calls(), 0);
    drop(future);
    drop(registration);
    drop(blocker);
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::Pending
    );
    assert_eq!(operation.snapshot().out_point, Some(outpoint));
    assert!(manager.list_tracked_locks().await.is_empty());
    persistence
        .restore_stored_locks
        .store(true, Ordering::SeqCst);
    let retry = Arc::new(AssetLockOperationContext::new([42; 16]));
    let _registration = manager.register_wallet_drain_operation(retry.clone());
    assert_eq!(
        manager.begin_wallet_drain(&retry).await.unwrap(),
        Some(outpoint)
    );
    assert_eq!(
        manager
            .tracked_resume_metadata(&outpoint)
            .await
            .unwrap()
            .funding_type,
        AssetLockFundingType::AssetLockShieldedAddressTopUp
    );
    manager
        .core
        .sdk
        .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
        .unwrap();
    let result = manager
        .resume_asset_lock(&outpoint, Some(Duration::ZERO))
        .await;
    assert!(
        !matches!(result, Err(PlatformWalletError::AssetLockNotTracked(_))),
        "{result:?}"
    );
    assert_eq!(manager.core.broadcaster.calls(), 1);
    let locks = manager.list_tracked_locks().await;
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].out_point, outpoint);
    assert_eq!(locks[0].status, AssetLockStatus::Broadcast);
    // Retrying hydration must not roll the live Broadcast row back to Built.
    assert_eq!(
        manager.begin_wallet_drain(&retry).await.unwrap(),
        Some(outpoint)
    );
    assert_eq!(
        manager.list_tracked_locks().await[0].status,
        AssetLockStatus::Broadcast
    );
}

#[tokio::test]
async fn should_wallet_drain_pool_store_failure_release_inputs_for_retry() {
    assert_wallet_drain_pool_failure_can_retry(true).await;
}

#[tokio::test]
async fn should_wallet_drain_pool_flush_failure_release_inputs_for_retry() {
    assert_wallet_drain_pool_failure_can_retry(false).await;
}

async fn assert_wallet_drain_pool_failure_can_retry(fail_store: bool) {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000, 900_000], &[800_000]).await;
    let persistence = Arc::new(CapturingPersistence {
        fail_next_pool_store: std::sync::atomic::AtomicBool::new(fail_store),
        fail_on_flush: (!fail_store).then_some(1),
        ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        fixtures::mock_sdk(),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(wallet_id, persistence.clone()),
        Arc::clone(&generation),
    );
    let operation = Arc::new(AssetLockOperationContext::new([41; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let result = manager.drain_to_shielded(1, &signer, &operation).await;
    assert_matches!(result, Err(PlatformWalletError::Persistence(_)));
    drop(registration);
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(operation.snapshot().out_point, None);
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::NotSent
    );
    assert_eq!(
        manager
            .wallet_drain_operation_status([41; 16])
            .await
            .unwrap(),
        operation.snapshot()
    );

    let retry = Arc::new(AssetLockOperationContext::new([41; 16]));
    let _registration = manager.register_wallet_drain_operation(retry.clone());
    assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
    manager.drain_to_shielded(1, &signer, &retry).await.unwrap();
    assert_eq!(broadcaster.calls(), 1);
    let locks = manager.list_tracked_locks().await;
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].transaction.input.len(), 3);
    assert!(persistence.stored.lock().unwrap().iter().any(|cs| {
        cs.account_address_pools.iter().any(|pool| {
            matches!(
                pool.account_type,
                key_wallet::account::AccountType::AssetLockShieldedAddressTopUp
            ) && pool
                .addresses
                .iter()
                .filter(|address| {
                    matches!(
                        address.state,
                        key_wallet::managed_account::address_pool::AddressState::Used
                    )
                })
                .count()
                == 2
        })
    }));
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_publish_not_sent_before_cancelled_rejection_cleanup() {
    let (wallet_manager, wallet_id, _, signer) = fixtures::funded_bip44().await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager.clone(),
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
    );
    let blocked_manager = Arc::new(Mutex::new(None));
    let blocker_slot = blocked_manager.clone();
    *persistence.before_remove.lock().unwrap() = Some(Box::new(move || {
        *blocker_slot.lock().unwrap() = Some(wallet_manager.clone().try_write_owned().unwrap());
    }));
    let operation = Arc::new(AssetLockOperationContext::new([43; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let mut future = Box::pin(manager.drain_to_shielded(1, &signer, &operation));
    assert!(futures::poll!(&mut future).is_pending());
    assert_eq!(persistence.removed_outpoints().len(), 1);
    // The pool's flush and the row's; the removal is durable at its store
    // on this inline-committing backend, so it asks for no flush.
    assert_eq!(persistence.flushes.load(Ordering::SeqCst), 2);
    drop(future);
    drop(registration);
    blocked_manager.lock().unwrap().take();
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::NotSent
    );
    assert!(operation.snapshot().out_point.is_none());
    assert_eq!(
        manager
            .wallet_drain_operation_status([43; 16])
            .await
            .unwrap(),
        operation.snapshot()
    );
    for id in [[43; 16], [44; 16]] {
        let retry = Arc::new(AssetLockOperationContext::new(id));
        let _registration = manager.register_wallet_drain_operation(retry.clone());
        assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
    }
}

#[tokio::test]
async fn should_wallet_drain_definite_rejection_clear_only_after_durable_cleanup() {
    let (wallet_manager, wallet_id, _, signer) = fixtures::funded_bip44().await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
    );
    let operation = Arc::new(AssetLockOperationContext::new([51; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let result = manager.drain_to_shielded(1, &signer, &operation).await;
    assert_matches!(result, Err(PlatformWalletError::TransactionBroadcast(_)));
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(persistence.removed_outpoints().len(), 1);
    // The pool's flush and the row's; the removal is durable at its store
    // on this inline-committing backend, so it asks for no flush.
    assert_eq!(persistence.flushes.load(Ordering::SeqCst), 2);
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::NotSent
    );
    assert_eq!(
        manager
            .wallet_drain_operation_status([51; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::NotSent
    );
    let second = Arc::new(AssetLockOperationContext::new([52; 16]));
    let _second_registration = manager.register_wallet_drain_operation(second.clone());
    assert_eq!(manager.begin_wallet_drain(&second).await.unwrap(), None);
}

#[tokio::test]
async fn should_release_rejected_drain_only_when_removal_committed() {
    for fail_remove_store in [false, true] {
        {
            let commits_inline = true;
            let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
            let persistence = Arc::new(CapturingPersistence {
                commits_inline,
                fail_remove_store,
                fail_on_flush: Some(3),
                restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
                ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
            });
            let manager = AssetLockManager::new(
                fixtures::mock_sdk(),
                wallet_manager,
                wallet_id,
                Arc::new(Notify::new()),
                Arc::new(AlwaysRejectedBroadcaster),
                WalletPersister::new(wallet_id, persistence.clone()),
                Arc::clone(&generation),
            );
            let operation = Arc::new(AssetLockOperationContext::new([53; 16]));
            let registration = manager.register_wallet_drain_operation(operation.clone());
            manager.begin_wallet_drain(&operation).await.unwrap();
            let result = manager.drain_to_shielded(1, &signer, &operation).await;
            let released = commits_inline && !fail_remove_store;
            assert_eq!(
                matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
                released,
                "inline={commits_inline}, store failure={fail_remove_store}: {result:?}"
            );
            if !released {
                // The row may survive: the unknown outcome, not a
                // retry-safe persistence failure.
                assert_matches!(
                    result,
                    Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
                );
            }
            assert!(manager.list_tracked_locks().await.is_empty());
            let restored = persistence.load().unwrap();
            let persisted_count: usize = restored.wallets[&wallet_id]
                .unused_asset_locks
                .values()
                .map(|locks| locks.len())
                .sum();
            assert_eq!(persisted_count, usize::from(!released));
            assert_eq!(operation.snapshot().out_point.is_none(), released);
            drop(registration);
            assert_eq!(
                manager
                    .wallet_drain_operation_status([53; 16])
                    .await
                    .unwrap()
                    .state,
                if released {
                    super::AssetLockOperationState::NotSent
                } else {
                    super::AssetLockOperationState::Pending
                }
            );
            if released {
                for id in [[53; 16], [54; 16]] {
                    let retry = Arc::new(AssetLockOperationContext::new(id));
                    let _registration = manager.register_wallet_drain_operation(retry.clone());
                    assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
                }
            } else {
                let other = Arc::new(AssetLockOperationContext::new([54; 16]));
                assert!(manager.begin_wallet_drain(&other).await.is_err());
            }
            let rebuild = manager.build_registration(1_000_000, &signer).await;
            assert_eq!(rebuild.is_ok(), released);
        }
    }
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_report_a_wallet_drain_lock_before_its_row_is_stored() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(CapturingPersistence {
        commits_inline: true,
        fail_lock_store: std::sync::atomic::AtomicBool::new(true),
        restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
        ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        fixtures::mock_sdk(),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(wallet_id, persistence.clone()),
        Arc::clone(&generation),
    );
    let operation = Arc::new(AssetLockOperationContext::new([58; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();

    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| {
        let tracked = manager
            .core
            .wallet_manager
            .try_read()
            .expect("the build holds no wallet-manager lock while observing")
            .get_wallet_and_info(&manager.core.wallet_id)
            .is_some_and(|(_, info)| info.tracked_asset_locks.contains_key(&out_point));
        let stored = persistence.stored_outpoints().contains(&out_point)
            || !persistence.failed_lock_stores.lock().unwrap().is_empty();
        let snapshot = operation.snapshot();
        seen.lock().unwrap().push((
            out_point,
            tracked,
            stored,
            snapshot.state,
            snapshot.out_point,
            broadcaster.calls(),
        ));
    };
    let result = manager
        .broadcast_funded_asset_lock_with_operation(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &crate::ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            Some(&operation),
            Some(&observer),
        )
        .await;
    assert_matches!(result, Err(PlatformWalletError::Persistence(_)));
    let point = operation.snapshot().out_point.unwrap();
    assert_eq!(
        seen.into_inner().unwrap(),
        vec![(
            point,
            false,
            false,
            super::AssetLockOperationState::Pending,
            Some(point),
            0
        )]
    );
    assert!(manager.list_tracked_locks().await.is_empty());
    drop(registration);
    drop(operation);

    let retry = Arc::new(AssetLockOperationContext::new([58; 16]));
    let _registration = manager.register_wallet_drain_operation(retry.clone());
    persistence.fail_lock_store.store(false, Ordering::SeqCst);
    assert_eq!(
        manager.begin_wallet_drain(&retry).await.unwrap(),
        Some(point)
    );
    let locks = manager.list_tracked_locks().await;
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].out_point, point);
    assert_eq!(broadcaster.calls(), 0);
}

#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_retry_rolled_back_drain_checkpoint_without_rebuilding() {
    {
        let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
        let persistence = Arc::new(CapturingPersistence {
            commits_inline: true,
            fail_lock_store: std::sync::atomic::AtomicBool::new(true),
            restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
            ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
        });
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let manager = AssetLockManager::new(
            fixtures::mock_sdk(),
            wallet_manager,
            wallet_id,
            Arc::new(Notify::new()),
            broadcaster.clone(),
            WalletPersister::new(wallet_id, persistence.clone()),
            Arc::clone(&generation),
        );
        let operation = Arc::new(AssetLockOperationContext::new([56; 16]));
        let registration = manager.register_wallet_drain_operation(operation.clone());
        manager.begin_wallet_drain(&operation).await.unwrap();
        let result = manager.drain_to_shielded(1, &signer, &operation).await;
        assert_matches!(result, Err(PlatformWalletError::Persistence(_)));
        let point = operation.snapshot().out_point.unwrap();
        let original_tx = persistence.failed_lock_stores.lock().unwrap()[0]
            .asset_locks
            .as_ref()
            .unwrap()
            .asset_locks[&point]
            .transaction
            .clone();
        drop(registration);
        drop(operation);
        assert!(persistence.load().unwrap().wallets[&wallet_id]
            .unused_asset_locks
            .is_empty());
        assert!(manager.list_tracked_locks().await.is_empty());
        assert_eq!(broadcaster.calls(), 0);
        assert_eq!(
            manager
                .wallet_drain_operation_status([56; 16])
                .await
                .unwrap()
                .state,
            super::AssetLockOperationState::Pending
        );
        let other = Arc::new(AssetLockOperationContext::new([57; 16]));
        let other_registration = manager.register_wallet_drain_operation(other.clone());
        assert!(manager.begin_wallet_drain(&other).await.is_err());
        drop(other_registration);
        assert!(manager
            .build_registration(1_000_000, &signer)
            .await
            .is_err());
        assert_matches!(
            manager
                .resume_asset_lock(&point, Some(Duration::ZERO))
                .await,
            Err(PlatformWalletError::AssetLockNotTracked(_))
        );
        assert_eq!(broadcaster.calls(), 0);

        let retry = Arc::new(AssetLockOperationContext::new([56; 16]));
        let _registration = manager.register_wallet_drain_operation(retry.clone());
        assert_matches!(
            manager.begin_wallet_drain(&retry).await,
            Err(PlatformWalletError::Persistence(_))
        );
        assert_eq!(persistence.failed_lock_stores.lock().unwrap().len(), 2);
        assert!(manager.list_tracked_locks().await.is_empty());
        persistence.fail_lock_store.store(false, Ordering::SeqCst);
        assert_eq!(
            manager.begin_wallet_drain(&retry).await.unwrap(),
            Some(point)
        );
        let locks = manager.list_tracked_locks().await;
        assert_eq!(locks.len(), 1);
        assert_eq!(locks[0].transaction, original_tx);
        assert_eq!(locks[0].out_point, point);
        let restored = persistence.load().unwrap();
        let durable = restored.wallets[&wallet_id]
            .unused_asset_locks
            .values()
            .find_map(|locks| locks.get(&point))
            .unwrap();
        assert_eq!(durable.transaction, original_tx);
        assert_eq!(broadcaster.calls(), 0);
        manager
            .core
            .sdk
            .mock_verified_protocol_version(PlatformVersion::latest().protocol_version)
            .unwrap();
        let _ = manager
            .resume_asset_lock(&point, Some(Duration::ZERO))
            .await;
        assert_eq!(broadcaster.calls(), 1);
        assert_eq!(
            manager.list_tracked_locks().await[0].status,
            AssetLockStatus::Broadcast
        );
        assert_eq!(
            persistence
                .stored
                .lock()
                .unwrap()
                .iter()
                .filter(|cs| !cs.account_address_pools.is_empty())
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn should_wallet_drain_failed_row_flush_never_publish_resumable_lock() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(CapturingPersistence {
        fail_on_flush: Some(2),
        restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
        ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        fixtures::mock_sdk(),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(wallet_id, persistence.clone()),
        Arc::clone(&generation),
    );
    let operation = Arc::new(AssetLockOperationContext::new([61; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let result = manager.drain_to_shielded(1, &signer, &operation).await;
    assert_matches!(result, Err(PlatformWalletError::Persistence(_)));
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(persistence.flushes.load(Ordering::SeqCst), 2);
    let point = operation.snapshot().out_point.unwrap();
    assert!(persistence
        .stored
        .lock()
        .unwrap()
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .any(|cs| cs
            .asset_locks
            .get(&point)
            .is_some_and(|lock| lock.operation_id == Some([61; 16]))));
    assert_eq!(
        manager
            .wallet_drain_operation_status([61; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending
    );
    assert!(persistence.load().unwrap().wallets[&wallet_id]
        .unused_asset_locks
        .values()
        .any(|locks| locks.contains_key(&point)));
    assert_eq!(
        manager.begin_wallet_drain(&operation).await.unwrap(),
        Some(point)
    );
    assert_eq!(manager.list_tracked_locks().await[0].out_point, point);
    assert!(persistence.load().unwrap().wallets[&wallet_id]
        .unused_asset_locks
        .values()
        .any(|locks| locks.contains_key(&point)));
    assert_eq!(broadcaster.calls(), 0);
}

struct DrainPanicBroadcaster {
    persistence: Arc<CapturingPersistence>,
}

#[async_trait]
impl TransactionBroadcaster for DrainPanicBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        assert!(self.persistence.flushes.load(Ordering::SeqCst) >= 2);
        panic!("simulated panic after dispatch may have started")
    }
}

#[tokio::test]
async fn should_wallet_drain_panic_keep_exact_outpoint_and_pending_status() {
    let (wallet_manager, wallet_id, generation, signer) = fixtures::funded_bip44().await;
    let persistence = Arc::new(CapturingPersistence::for_wallet(&wallet_manager, wallet_id));
    let manager = Arc::new(AssetLockManager::new(
        fixtures::mock_sdk(),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(DrainPanicBroadcaster {
            persistence: persistence.clone(),
        }),
        WalletPersister::new(wallet_id, persistence),
        Arc::clone(&generation),
    ));
    let operation = Arc::new(AssetLockOperationContext::new([71; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let task_manager = manager.clone();
    let task_operation = operation.clone();
    let task = tokio::spawn(async move {
        task_manager
            .drain_to_shielded(1, &signer, &task_operation)
            .await
    });
    assert!(task.await.unwrap_err().is_panic());
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.state, super::AssetLockOperationState::Pending);
    assert_eq!(
        Some(manager.list_tracked_locks().await[0].out_point),
        snapshot.out_point
    );
    assert_eq!(
        manager
            .wallet_drain_operation_status([71; 16])
            .await
            .unwrap(),
        snapshot
    );
}

/// A persister whose Core-record fallback answers the first read with
/// the lock's transaction InstantSend-locked, then fails every later read.
struct RecordThenFailPersistence {
    record: Mutex<Option<TransactionRecord>>,
}

impl PlatformWalletPersistence for RecordThenFailPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }
    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
    fn get_core_tx_record(
        &self,
        _wallet_id: WalletId,
        _txid: &Txid,
    ) -> Result<Option<TransactionRecord>, PersistenceError> {
        match self.record.lock().unwrap().take() {
            Some(record) => Ok(Some(record)),
            None => Err(PersistenceError::backend("simulated backend failure")),
        }
    }
}

#[tokio::test]
async fn should_hold_the_lock_when_the_proof_half_fails_after_the_broadcast() {
    use dashcore::ephemerealdata::instant_lock::InstantLock;

    let persistence = Arc::new(RecordThenFailPersistence {
        record: Mutex::new(None),
    });
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysOkBroadcaster),
        Arc::clone(&persistence),
    )
    .await;
    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();
    let transaction = {
        let wm = manager.core.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.core.wallet_id).unwrap();
        info.tracked_asset_locks[&out_point].transaction.clone()
    };
    *persistence.record.lock().unwrap() = Some(TransactionRecord::new(
        transaction,
        fixtures::BIP44,
        TransactionContext::InstantSend(InstantLock::default()),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        0,
    ));

    let error = manager
        .wait_for_funded_asset_lock_proof(&out_point, 0)
        .await
        .unwrap_err();

    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::AssetLockProofWait(_)
    );
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(error.held_asset_lock(), None);
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn should_fund_an_asset_lock_without_the_masternode_collateral() {
    const DASH: u64 = 100_000_000;
    let (wallet_manager, wallet_id, _generation, signer, _collateral, spare) =
        crate::test_support::wallet_manager_with_registered_collateral(
            StandardAccountType::BIP44Account,
            5 * DASH,
        )
        .await;
    let (manager, _persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );

    let shortfall = manager
        .build_asset_lock_transaction(
            6 * DASH,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert_matches!(
        shortfall,
        Err(PlatformWalletError::AssetLockInsufficientFunds { .. })
    );

    let (tx, _path, _token, _accounts) = manager
        .build_unsent_asset_lock_transaction(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: None,
            },
            &[AccountTypePreference::BIP44],
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .unwrap();
    let inputs: Vec<OutPoint> = tx.input.iter().map(|input| input.previous_output).collect();
    assert_eq!(inputs, vec![spare]);
}

fn verify_network_at_sdk_version<B: TransactionBroadcaster>(manager: &AssetLockManager<B>) {
    manager
        .core
        .sdk
        .mock_verified_protocol_version(manager.core.sdk.version().protocol_version)
        .expect("a mock SDK takes a verified version");
}

#[derive(Default)]
struct CapturingRejectedBroadcaster {
    captured: Mutex<Vec<Transaction>>,
}

#[async_trait]
impl TransactionBroadcaster for CapturingRejectedBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.captured
            .lock()
            .expect("captured mutex")
            .push(transaction.clone());
        Err(BroadcastError::Rejected {
            reason: "test capture".to_string(),
        })
    }
}

#[tokio::test]
async fn should_create_funded_asset_lock_proof_with_sources_drain_pooled_without_change() {
    let (wallet_manager, wallet_id, _generation, signer, _contact_account) =
        funded_wallet_manager_with_contact(&[4_999_547], &[5_000_000]).await;
    let broadcaster = Arc::new(CapturingRejectedBroadcaster::default());
    let (manager, _persistence) =
        asset_lock_manager_over(wallet_manager, wallet_id, Arc::clone(&broadcaster));
    verify_network_at_sdk_version(&manager);

    let err = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect_err("capturing broadcaster rejects after recording the signed lock");
    assert!(
        matches!(err, PlatformWalletError::TransactionBroadcast(_)),
        "expected broadcast rejection, got {err:?}"
    );

    {
        let captured = broadcaster.captured.lock().expect("captured mutex");
        assert_eq!(captured.len(), 1);
        let tx = &captured[0];
        assert_eq!(
            tx.input.len(),
            2,
            "must spend both BIP44 and contact inputs"
        );
        assert_eq!(
            tx.output.len(),
            1,
            "pooled drain must emit only the burn output, no change"
        );
        assert!(tx.output[0].script_pubkey.is_op_return());
        let total = 4_999_547 + 5_000_000;
        let locked = tx.output[0].value;
        let fee = total - locked;
        let tx_bytes = dashcore::consensus::encode::serialize(tx).len() as u64;
        assert!(
            fee > 0 && fee < total,
            "drain must deduct miner fee from locked amount (fee {fee}, locked {locked})"
        );
        assert!(
            tx_bytes < 400,
            "2-input drain with no change output should be under 400 bytes, got {tx_bytes}"
        );
        match &tx.special_transaction_payload {
            Some(
                dashcore::blockdata::transaction::special_transaction::TransactionPayload::AssetLockPayloadType(payload),
            ) => {
                assert_eq!(payload.credit_outputs.len(), 1);
                assert_eq!(payload.credit_outputs[0].value, locked);
            }
            other => panic!("expected AssetLockPayloadType, got {other:?}"),
        }
    }

    let second_err = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await
        .expect_err("rejection must have released reservations in every contributing account");
    assert!(
        matches!(second_err, PlatformWalletError::TransactionBroadcast(_)),
        "retry after rejection must rebuild across both accounts, got {second_err:?}"
    );
    {
        let captured = broadcaster.captured.lock().expect("captured mutex");
        assert_eq!(captured.len(), 2);
        let mut first_inputs: Vec<OutPoint> = captured[0]
            .input
            .iter()
            .map(|input| input.previous_output)
            .collect();
        let mut retry_inputs: Vec<OutPoint> = captured[1]
            .input
            .iter()
            .map(|input| input.previous_output)
            .collect();
        first_inputs.sort_unstable();
        retry_inputs.sort_unstable();
        assert_eq!(
            retry_inputs, first_inputs,
            "retry after rejection must re-select the same inputs across every contributing account"
        );
    }
}

#[tokio::test]
async fn should_refuse_pooled_drain_below_minimum_and_coinjoin_pooling() {
    let (wallet_manager, wallet_id, _generation, signer, _contact_account) =
        funded_wallet_manager_with_contact(&[500_000], &[500_000]).await;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, _persistence) =
        asset_lock_manager_over(wallet_manager, wallet_id, Arc::clone(&broadcaster));
    verify_network_at_sdk_version(&manager);

    for missing_floor in [None, Some(0)] {
        let refused = manager
            .create_funded_asset_lock_proof_with_sources(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: missing_floor,
                },
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
            )
            .await;
        assert!(
            matches!(refused, Err(PlatformWalletError::InvalidParameter(_))),
            "expected InvalidParameter for DrainAll floor {missing_floor:?}, got {refused:?}"
        );
        let single_refused = manager
            .create_funded_asset_lock_proof_with_funding(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: missing_floor,
                },
                AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
            )
            .await;
        assert!(
            matches!(
                single_refused,
                Err(PlatformWalletError::InvalidParameter(_))
            ),
            "expected InvalidParameter for single-account DrainAll floor {missing_floor:?}, got {single_refused:?}"
        );
    }
    assert_eq!(broadcaster.calls(), 0);

    let undersized = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1_000_000),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            undersized,
            Err(PlatformWalletError::AssetLockInsufficientFunds { .. })
        ),
        "expected insufficient funds below drain floor, got {undersized:?}"
    );
    assert_eq!(broadcaster.calls(), 0);

    let mixed_pool = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &[
                AccountTypePreference::BIP44,
                AccountTypePreference::CoinJoin,
            ],
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await;
    let mixed_pool = mixed_pool.unwrap_err();
    assert_matches!(mixed_pool.dispatched_source(), PlatformWalletError::AssetLockTransaction(msg)
        if msg.contains("CoinJoin funding cannot be pooled with other sources"));
    assert_eq!(mixed_pool.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_refuse_small_public_drain_below_protocol_redemption_floor() {
    let (wallet_manager, wallet_id, _generation, signer, _contact_account) =
        funded_wallet_manager_with_contact(&[25_000], &[24_000]).await;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, _persistence) =
        asset_lock_manager_over(wallet_manager, wallet_id, Arc::clone(&broadcaster));
    verify_network_at_sdk_version(&manager);

    let shielded_lock_fee = PlatformWallet::lock_floor_fee(
        shield_from_asset_lock_num_actions(0),
        None,
        manager.core.sdk.version(),
    )
    .expect("shielded lock fee");
    let shielded_floor = drain_lock_floor(Some(1), shielded_lock_fee);
    let address_floor =
        minimum_address_funding_asset_lock_duffs(1, manager.core.sdk.version()).unwrap();
    let top_up_floor = super::min_top_up_duffs().expect("identity top-up floor");

    let shielded_pooled = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            shielded_pooled,
            Err(PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required,
            }) if available > 0 && available < required && required == shielded_floor
        ),
        "expected pre-broadcast refusal at shielded floor {shielded_floor}, got {shielded_pooled:?}"
    );

    let address_pooled = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockAddressTopUp,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            address_pooled,
            Err(PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required,
            }) if available > 0 && available < required && required == address_floor
        ),
        "expected pre-broadcast refusal at address floor {address_floor}, got {address_pooled:?}"
    );

    let top_up_pooled = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityTopUp,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            top_up_pooled,
            Err(PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required,
            }) if available > 0 && available < required && required == top_up_floor
        ),
        "expected pre-broadcast refusal at top-up floor {top_up_floor}, got {top_up_pooled:?}"
    );

    let unbound_top_up = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityTopUpNotBound,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            &unbound_top_up,
            Err(PlatformWalletError::InvalidParameter(msg))
                if msg.contains("must name the identity it pays")
        ),
        "an unbound top-up with no named identity must be refused, got {unbound_top_up:?}"
    );

    let (create_wallet_manager, create_wallet_id, _gen_create, create_signer, _) =
        funded_wallet_manager_with_contact(&[80_000], &[80_000]).await;
    let create_broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (create_manager, _persistence_create) = asset_lock_manager_over(
        create_wallet_manager,
        create_wallet_id,
        Arc::clone(&create_broadcaster),
    );
    for create_type in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityInvitation,
    ] {
        let create_pooled = create_manager
            .create_funded_asset_lock_proof_with_sources(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                create_type,
                0,
                &create_signer,
            )
            .await;
        assert!(
            matches!(create_pooled, Err(PlatformWalletError::InvalidParameter(_))),
            "expected InvalidParameter for DrainAll {create_type:?}, got {create_pooled:?}"
        );
        let create_single = create_manager
            .create_funded_asset_lock_proof_with_funding(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                create_type,
                0,
                &create_signer,
            )
            .await;
        assert!(
            matches!(create_single, Err(PlatformWalletError::InvalidParameter(_))),
            "expected InvalidParameter for single-account DrainAll {create_type:?}, got {create_single:?}"
        );
    }

    let (single_wallet_manager, single_wallet_id, _gen2, single_signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[49_000]).await;
    let single_broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (single_manager, _persistence2) = asset_lock_manager_over(
        single_wallet_manager,
        single_wallet_id,
        Arc::clone(&single_broadcaster),
    );
    verify_network_at_sdk_version(&single_manager);
    let shielded_single = single_manager
        .create_funded_asset_lock_proof_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            AssetLockFundingAccount::Bip44 {
                account_index: ChildIndex::ZERO,
            },
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &single_signer,
        )
        .await;
    assert!(
        matches!(
            shielded_single,
            Err(PlatformWalletError::AssetLockInsufficientFunds {
                available,
                required,
            }) if available > 0 && available < required && required == shielded_floor
        ),
        "expected single-account pre-broadcast refusal at shielded floor {shielded_floor}, got {shielded_single:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
    assert_eq!(create_broadcaster.calls(), 0);
    assert_eq!(single_broadcaster.calls(), 0);
}

use dashcore::Address as DashAddress;

use key_wallet::managed_account::address_pool::AddressPoolType;

/// A Platform-address funding records its recipient map only when it
/// names one; the map is refused on any other funding type, and a
/// Platform-address funding records no other kind of recipient.
#[test]
fn should_record_platform_address_recipients_only_for_an_address_funding() {
    use super::{recorded_recipients, RecordedRecipients};
    use crate::changeset::PlatformAddressRecipients;

    let recipients = PlatformAddressRecipients::new(
        [
            (PlatformAddress::P2pkh([0x31; 20]), Some(1_000)),
            (PlatformAddress::P2pkh([0x32; 20]), None),
        ]
        .into(),
    )
    .unwrap();
    assert_eq!(
        recorded_recipients(
            AssetLockFundingType::AssetLockAddressTopUp,
            Some(AssetLockRecipient::PlatformAddresses(recipients.clone())),
        )
        .unwrap(),
        RecordedRecipients {
            platform_addresses: Some(recipients.clone()),
            ..Default::default()
        }
    );
    assert_eq!(
        recorded_recipients(AssetLockFundingType::AssetLockAddressTopUp, None).unwrap(),
        RecordedRecipients::default()
    );
    for (funding_type, recipient) in [
        (
            AssetLockFundingType::IdentityRegistration,
            AssetLockRecipient::PlatformAddresses(recipients.clone()),
        ),
        (
            AssetLockFundingType::IdentityTopUp,
            AssetLockRecipient::PlatformAddresses(recipients.clone()),
        ),
        (
            AssetLockFundingType::IdentityTopUpNotBound,
            AssetLockRecipient::PlatformAddresses(recipients.clone()),
        ),
        (
            AssetLockFundingType::IdentityInvitation,
            AssetLockRecipient::PlatformAddresses(recipients.clone()),
        ),
        (
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            AssetLockRecipient::PlatformAddresses(recipients.clone()),
        ),
        (
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockRecipient::Identity(dpp::prelude::Identifier::from([0x33; 32])),
        ),
        (
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockRecipient::Shielded([0x34; 43]),
        ),
    ] {
        assert!(
            matches!(
                recorded_recipients(funding_type, Some(recipient)),
                Err(PlatformWalletError::InvalidParameter(_))
            ),
            "{funding_type:?}"
        );
    }
}

/// The three kinds of lock whose row must be durable before it is sent,
/// with the recipient each records and the name its refusal gives it.
fn recorded_recipient_fundings(
    tag: u8,
) -> [(AssetLockFundingType, AssetLockRecipient, &'static str); 3] {
    use crate::changeset::PlatformAddressRecipients;

    [
        (
            AssetLockFundingType::IdentityTopUpNotBound,
            AssetLockRecipient::Identity(dpp::prelude::Identifier::from([tag; 32])),
            "identity",
        ),
        (
            AssetLockFundingType::AssetLockAddressTopUp,
            AssetLockRecipient::PlatformAddresses(
                PlatformAddressRecipients::new([(PlatformAddress::P2pkh([tag; 20]), None)].into())
                    .unwrap(),
            ),
            "Platform-address",
        ),
        (
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            AssetLockRecipient::Shielded([tag; 43]),
            "shielded",
        ),
    ]
}

/// A backend that records every kind of recipient and commits each store
/// inline.
fn recipient_recording_persistence() -> CapturingPersistence {
    use crate::changeset::PersistenceCapabilities;

    CapturingPersistence {
        commits_inline: true,
        capabilities_override: Some(
            PersistenceCapabilities::WALLET_DRAIN
                .union(PersistenceCapabilities::IDENTITY_RECIPIENT_TOP_UP)
                .union(PersistenceCapabilities::EXTERNAL_PLATFORM_ADDRESS_FUNDING)
                .union(PersistenceCapabilities::ASSET_LOCK_SHIELDED_RECIPIENTS),
        ),
        ..Default::default()
    }
}

/// Every lock whose row must be durable before it is sent (a recorded
/// identity, Platform-address or shielded recipient) stores its funding
/// pool in that row's own write: the pool is the only record of the
/// credit-output key a resume after a restart signs with. A pool write
/// that fails stops the funding before the broadcaster, with no lock row
/// stored and nothing tracked, for each kind of recipient.
#[tokio::test]
async fn should_refuse_a_recipient_lock_whose_funding_pool_was_not_stored() {
    for (funding_type, recipient, kind) in recorded_recipient_fundings(0x46) {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(CapturingPersistence {
            fail_next_pool_store: std::sync::atomic::AtomicBool::new(true),
            ..recipient_recording_persistence()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let result = manager
            .broadcast_funded_asset_lock_tracked(
                super::AssetLockBuildAmount::Exact(1_000_000),
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                Some(recipient),
                &signer,
                None,
                None,
                |_| {},
            )
            .await;

        assert!(
            matches!(&result, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
                    if message.contains(&format!("{kind} recipient was not made durable"))),
            "{kind}: {result:?}"
        );
        assert_eq!(broadcaster.calls(), 0, "{kind}");
        assert!(manager.list_tracked_locks().await.is_empty(), "{kind}");
        assert!(
            persistence.stored_outpoints().is_empty(),
            "{kind}: no lock row was stored"
        );
    }
}

/// The pool stored with a recipient lock's row is the one a resume signs
/// with: the funding account of the lock's type, with the credit-output
/// address the build used marked used. Any other pool in the same write
/// would not let a restarted wallet rederive that key.
#[tokio::test]
async fn should_store_the_signing_pool_with_a_recipient_lock_row() {
    for (funding_type, recipient, kind) in recorded_recipient_fundings(0x47) {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(recipient_recording_persistence());
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let (path, out_point) = manager
            .broadcast_funded_asset_lock_tracked(
                super::AssetLockBuildAmount::Exact(1_000_000),
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                Some(recipient),
                &signer,
                None,
                None,
                |_| {},
            )
            .await
            .unwrap_or_else(|error| panic!("{kind}: {error:?}"));

        let stored = persistence.stored.lock().unwrap();
        let row_write = stored
            .iter()
            .find(|cs| {
                cs.asset_locks
                    .as_ref()
                    .is_some_and(|locks| locks.asset_locks.contains_key(&out_point))
            })
            .unwrap_or_else(|| panic!("{kind}: the row was stored"));
        let account_type = funding_account_type(funding_type, ChildIndex::ZERO);
        let signing_address = row_write
            .account_address_pools
            .iter()
            .filter(|pool| pool.account_type == account_type)
            .flat_map(|pool| pool.addresses.iter())
            .find(|info| info.path == path)
            .unwrap_or_else(|| {
                panic!("{kind}: the row's write holds the {account_type:?} pool with {path}")
            });
        assert!(
            signing_address.is_used(),
            "{kind}: the credit-output address is stored used"
        );
    }
}

/// An external Platform-address funding is built only on a backend that
/// keeps its recipients, the row and the funding key together
/// (`EXTERNAL_PLATFORM_ADDRESS_FUNDING`): any other is refused before
/// anything is built, stored or sent, and the refusal names what is missing.
#[tokio::test]
async fn should_build_no_platform_address_recipient_lock_on_a_backend_that_cannot_keep_it() {
    use crate::changeset::PersistenceCapabilities as C;

    let (funding_type, recipient, _) = recorded_recipient_fundings(0x48)
        .into_iter()
        .nth(1)
        .unwrap();
    let without = |dropped: C| {
        C::from_bits_retain(C::EXTERNAL_PLATFORM_ADDRESS_FUNDING.bits() & !dropped.bits())
    };
    for (declared, missing) in [
        (
            C::IDENTITY_RECIPIENT_TOP_UP,
            "asset_lock_platform_address_recipients",
        ),
        (without(C::ATOMIC_CHANGESETS), "atomic_changesets"),
        (without(C::TRACKED_ASSET_LOCKS), "tracked_asset_locks"),
        (without(C::WALLET_RESTORE), "wallet_restore"),
        (
            without(C::ASSET_LOCK_FUNDING_INDICES),
            "asset_lock_funding_indices",
        ),
    ] {
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let persistence = Arc::new(CapturingPersistence {
            commits_inline: true,
            capabilities_override: Some(declared),
            ..Default::default()
        });
        let (manager, signer) = funded_asset_lock_manager_with_persistence(
            Arc::clone(&broadcaster),
            Arc::clone(&persistence),
        )
        .await;

        let result = manager
            .broadcast_funded_asset_lock_tracked(
                super::AssetLockBuildAmount::Exact(1_000_000),
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                Some(recipient.clone()),
                &signer,
                None,
                None,
                |_| {},
            )
            .await;

        let error = result.unwrap_err();
        assert_matches!(error.dispatched_source(), PlatformWalletError::Persistence(message)
            if message.contains(missing));
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{missing}"
        );
        assert_eq!(broadcaster.calls(), 0, "{missing}");
        assert!(persistence.stored.lock().unwrap().is_empty(), "{missing}");
        assert!(manager.list_tracked_locks().await.is_empty(), "{missing}");
    }
}

/// A lock recording the Platform addresses it pays is removed durably
/// after a rejected broadcast, as one recording an identity is: left queued,
/// the removal could be lost and the `Built` row come back after a restart,
/// resumable to the same payees while its inputs fund the user's next
/// attempt. When the removal cannot be made durable the row is kept, with
/// its recipients, for the resume the unknown outcome asks for.
#[tokio::test]
async fn should_durably_remove_a_rejected_lock_that_records_platform_address_recipients() {
    let (funding_type, recipient, _) = recorded_recipient_fundings(0x49)
        .into_iter()
        .nth(1)
        .unwrap();
    let AssetLockRecipient::PlatformAddresses(recorded) = recipient.clone() else {
        unreachable!("the Platform-address funding")
    };
    let fund = |persistence: Arc<CapturingPersistence>| {
        let recipient = recipient.clone();
        async move {
            let (manager, signer) = funded_asset_lock_manager_with_persistence(
                Arc::new(AlwaysRejectedBroadcaster),
                Arc::clone(&persistence),
            )
            .await;
            let result = manager
                .broadcast_funded_asset_lock_tracked(
                    super::AssetLockBuildAmount::Exact(1_000_000),
                    &ASSET_LOCK_FUNDING_SOURCES,
                    0,
                    funding_type,
                    0,
                    Some(recipient),
                    &signer,
                    None,
                    None,
                    |_| {},
                )
                .await
                .map(|_| ());
            (result, manager.list_tracked_locks().await)
        }
    };

    let persistence = Arc::new(recipient_recording_persistence());
    let (result, tracked) = fund(Arc::clone(&persistence)).await;
    assert!(
        matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "the row is gone and the inputs free, so the rejection is retry-safe: {result:?}"
    );
    assert!(tracked.is_empty());
    assert_eq!(persistence.removed_outpoints().len(), 1);
    assert_eq!(
        persistence
            .committed_stores
            .load(std::sync::atomic::Ordering::SeqCst),
        persistence.stored.lock().unwrap().len(),
        "the removal was committed at its store, not left queued"
    );
    assert_eq!(
        persistence.released.lock().unwrap().len(),
        1,
        "a durably removed lock hands its funding index back"
    );

    // A buffered backend whose flush of the removal fails may not have
    // committed it. The row's flush is the first; the removal's is the
    // second.
    let persistence = Arc::new(CapturingPersistence {
        commits_inline: false,
        fail_on_flush: Some(2),
        ..recipient_recording_persistence()
    });
    let (result, tracked) = fund(Arc::clone(&persistence)).await;
    assert!(
        matches!(&result, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("could not be made durable")
                    && message.contains("the row is kept")),
        "{result:?}"
    );
    let [row] = tracked.as_slice() else {
        panic!("the rejected row is tracked again: {tracked:?}");
    };
    assert_eq!(row.status, AssetLockStatus::Built);
    assert_eq!(row.platform_address_recipients, Some(recorded));
}

#[tokio::test]
async fn should_refuse_public_drain_without_a_verified_network_version() {
    let (wallet_manager, wallet_id, _generation, signer, _contact_account) =
        funded_wallet_manager_with_contact(&[500_000], &[500_000]).await;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, _persistence) =
        asset_lock_manager_over(wallet_manager, wallet_id, Arc::clone(&broadcaster));

    for funding_type in [
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockFundingType::AssetLockAddressTopUp,
    ] {
        let pooled = manager
            .create_funded_asset_lock_proof_with_sources(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                &signer,
            )
            .await;
        assert!(
            matches!(
                &pooled,
                Err(PlatformWalletError::RefusedBeforeDispatch { source })
                    if matches!(**source, PlatformWalletError::Sdk(_))
            ) && pooled.as_ref().unwrap_err().payment_delivery() == crate::PaymentDelivery::NotSent,
            "a {funding_type:?} drain must not price its floor without the network's version, got {pooled:?}"
        );
        let single = manager
            .create_funded_asset_lock_proof_with_funding(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                AssetLockFundingAccount::Bip44 {
                    account_index: ChildIndex::ZERO,
                },
                funding_type,
                0,
                &signer,
            )
            .await;
        assert!(
            matches!(
                &single,
                Err(PlatformWalletError::RefusedBeforeDispatch { source })
                    if matches!(**source, PlatformWalletError::Sdk(_))
            ) && single.as_ref().unwrap_err().payment_delivery() == crate::PaymentDelivery::NotSent,
            "a single-account {funding_type:?} drain must not price its floor without the network's version, got {single:?}"
        );
    }
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_refuse_public_shielded_drain_when_the_sdk_and_network_fee_schedules_differ() {
    let latest = PlatformVersion::latest();
    let num_actions = shield_from_asset_lock_num_actions(0);
    let latest_fee =
        PlatformWallet::lock_floor_fee(num_actions, None, latest).expect("latest lock fee");
    let network = PLATFORM_VERSIONS
        .iter()
        .find(|version| {
            version.protocol_version != latest.protocol_version
                && PlatformWallet::lock_floor_fee(num_actions, None, version)
                    .is_ok_and(|fee| fee != latest_fee)
        })
        .expect("a supported protocol version prices the shield lock differently");

    let (wallet_manager, wallet_id, _generation, signer, _contact_account) =
        funded_wallet_manager_with_contact(&[500_000], &[500_000]).await;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, _persistence) = asset_lock_manager_with_sdk(
        wallet_manager,
        wallet_id,
        Arc::clone(&broadcaster),
        Arc::new(pinned_mock_sdk_on_network_at(network.protocol_version)),
    );

    let refused = manager
        .create_funded_asset_lock_proof_with_sources(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedProtocolVersionMismatch {
                sdk_version,
                network_version,
            }) if sdk_version == latest.protocol_version
                && network_version == network.protocol_version
        ),
        "expected a fee-schedule mismatch refusal, got {refused:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_refuse_a_drain_in_the_build_only_form() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) = funded_asset_lock_manager(Arc::clone(&broadcaster)).await;

    for funding_type in [
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        AssetLockFundingType::AssetLockAddressTopUp,
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityInvitation,
        AssetLockFundingType::IdentityTopUp,
    ] {
        let refused = manager
            .build_asset_lock_transaction_with_funding(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                &ASSET_LOCK_FUNDING_SOURCES,
                0,
                funding_type,
                0,
                &signer,
            )
            .await;
        assert_matches!(refused, Err(PlatformWalletError::InvalidParameter(_)));
    }

    manager
        .build_asset_lock_transaction_with_funding(
            super::AssetLockBuildAmount::Exact(1_000_000),
            &ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("the refused drains reserved nothing");
    assert_eq!(broadcaster.calls(), 0);
}
