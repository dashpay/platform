use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use dashcore::consensus::serialize;
use dashcore::Address as DashAddress;
use dashcore::OutPoint;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::managed_account::address_pool::AddressPoolType;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{TransactionDirection, TransactionRecord};
use key_wallet::transaction_checking::{TransactionContext, TransactionType};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingAccount;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::wallet::Wallet;
use tokio::sync::Notify;

use async_trait::async_trait;
use dashcore::{Transaction, Txid};
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::changeset::{
    AssetLockRecipient, ClientStartState, ClientWalletStartState, PersistenceError,
    PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
};
#[cfg(feature = "shielded")]
use crate::test_support::orchard_address_fixture;
use crate::test_support::{
    funded_wallet_manager, funded_wallet_manager_dual_standard, funded_wallet_manager_with_contact,
    funded_wallet_manager_with_outputs, AlwaysMaybeSentBroadcaster, AlwaysOkBroadcaster,
    AlwaysRejectedBroadcaster, WalletSigner,
};
use crate::wallet::asset_lock::funding_account::funding_account_type;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::asset_lock::AssetLockFunding;
use crate::wallet::core::{core_fee_rate, WalletGeneration};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::platform_wallet::WalletId;
use crate::{AssetLockFundingType, PlatformWalletError, ASSET_LOCK_FUNDING_SOURCES};
use std::collections::BTreeMap;

use crate::changeset::AccountAddressPoolEntry;
use crate::manager::restore_account_address_pools;
use crate::wallet::address_pool_restore::{derive_through, MAX_RESTORE_GAP_FILL};
use key_wallet::managed_account::address_pool::AddressState;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::{AssetLockBuildAmount, AssetLockOperationContext};

/// An invitation row persisted past what the restore may derive leaves
/// every index up to it possibly exported in a voucher. A lock seen on
/// chain later refills the pool with keys below that row, and none of
/// them may fund the next voucher.
#[test]
fn should_refuse_a_funding_key_below_a_row_the_restore_could_not_reach() {
    let wallet = Wallet::from_seed_bytes(
        [5u8; 64],
        Network::Testnet,
        WalletAccountCreationOptions::Default,
    )
    .expect("wallet from seed");
    let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
    let key_source = wallet.key_source_for_account(AccountType::IdentityInvitation);
    let mut probe = info
        .accounts
        .identity_invitation
        .as_mut()
        .expect("managed invitation account")
        .managed_account_type_mut()
        .address_pools_mut()
        .remove(0)
        .clone();
    let far = probe.highest_generated().map_or(0, |h| h + 1) + MAX_RESTORE_GAP_FILL + 1;
    derive_through(&mut probe, &key_source, far).expect("derive the persisted row");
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
    // The refill key-wallet's transaction check runs for a lock that pays
    // a pool address.
    let account = info
        .accounts
        .identity_invitation
        .as_mut()
        .expect("managed invitation account");
    let first = probe.addresses()[&0].address.clone();
    account.mark_address_used(&first);
    for pool in account.managed_account_type_mut().address_pools_mut() {
        pool.maintain_gap_limit(&key_source)
            .expect("refill the pool");
    }

    let next = AssetLockManager::<AlwaysOkBroadcaster>::peek_next_funding_address(
        &mut info,
        AssetLockFundingType::IdentityInvitation,
        ChildIndex::ZERO,
        &stats.funding_issuance_floors,
    );

    assert!(
        matches!(next, Err(PlatformWalletError::AssetLockTransaction(_))),
        "{next:?}"
    );
}

/// The zero-spendable-candidate selection error must surface the SAME
/// typed shortfall as a partial shortfall (not the generic string form),
/// so hosts stay on one structured path; and a partial shortfall must
/// still carry its own exact amounts.
#[test]
fn coin_selection_shortfalls_map_to_typed_insufficient_funds() {
    use super::{map_builder_error, AssetLockError, BuilderError, SelectionError};

    // Zero spendable candidates -> typed, available: 0, required = requested.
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
            assert_eq!(available, 0, "empty candidate set means nothing available");
            assert_eq!(
                required, 12_345,
                "requested target threaded through as required"
            );
        }
        other => panic!("expected typed AssetLockInsufficientFunds, got {other:?}"),
    }

    // A partial shortfall keeps its own exact amounts; the requested arg is
    // NOT substituted for the builder's carried values.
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
            assert_eq!(required, 500, "carried amounts win over the requested arg");
        }
        other => panic!("expected typed AssetLockInsufficientFunds, got {other:?}"),
    }

    // Coins that are not final yet -> typed, carrying the waiting amount.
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

/// Persistence stub that records every stored changeset so tests can
/// assert what the asset-lock flow queued. `fail_flush` simulates a
/// backend whose durability boundary fails; `flushes` counts `flush`
/// calls so tests can assert the invitation gate drove one.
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
    /// Once set, the next flush is overtaken: before it commits, a flush
    /// through this persister fails for good, as one from another thread
    /// would, dropping what was buffered; the overtaken flush then
    /// succeeds over nothing.
    overtaken_by: Mutex<Option<WalletPersister>>,
    /// Whether the overtaking flush fails transiently instead, putting
    /// back what it took: the overtaken flush then writes it.
    overtaking_puts_back: std::sync::atomic::AtomicBool,
    /// While set, a flush fails for good: the backend drops what it
    /// buffered.
    flush_drops_buffer: std::sync::atomic::AtomicBool,
    /// While set, a flush fails transiently: the backend keeps what it
    /// buffered.
    flush_keeps_buffer: std::sync::atomic::AtomicBool,
    /// Whether the overtaking flush succeeds instead, writing what was
    /// buffered: the overtaken flush then fails.
    overtaking_commits: std::sync::atomic::AtomicBool,
    /// A store of asset-lock rows writes them and then fails, as on a
    /// host that does not roll a failed round back and whose later
    /// callback failed.
    lock_store_fails_after_writing: bool,
    /// Once set, the next flush finds what was buffered taken by a flush
    /// through this persister, begun on another thread, that has not
    /// returned: it succeeds over nothing. The other flush writes what
    /// it took, behind anything written meanwhile, when it is let go
    /// (`let_stalled_flush_write`, or the next flush that writes).
    stalled_by: Mutex<Option<WalletPersister>>,
    /// Where the flush begun on the other thread stalls.
    stall_point: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    /// The stalled flush: how to let it go, and how to hear it returned.
    stalled_flush: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
}

impl CapturingPersistence {
    fn for_wallet(
        manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
    ) -> Self {
        let manager = manager.try_read().expect("fixture wallet is not locked");
        let (wallet, info) = manager.get_wallet_and_info(&wallet_id).unwrap();
        Self {
            restored_wallet: Some((wallet.clone(), info.core_wallet.clone())),
            // Drains admit inline-committing backends only; a test that
            // needs the refused buffered mode overrides this explicitly.
            commits_inline: true,
            ..Default::default()
        }
    }

    /// Outpoints queued for persisted-row deletion across all stored
    /// changesets.
    fn removed_outpoints(&self) -> Vec<OutPoint> {
        self.stored
            .lock()
            .expect("capturing persistence mutex")
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .flat_map(|al| al.removed.iter().copied())
            .collect()
    }

    /// Outpoints of the asset-lock rows on disk, which a restart would
    /// load: what the committed changesets leave, each one's removals
    /// applied after its rows.
    fn rows_on_disk(&self) -> Vec<OutPoint> {
        let mut rows = std::collections::BTreeSet::new();
        for locks in self
            .stored
            .lock()
            .expect("capturing persistence mutex")
            .iter()
            .take(
                self.committed_stores
                    .load(std::sync::atomic::Ordering::SeqCst),
            )
            .filter_map(|cs| cs.asset_locks.as_ref())
        {
            rows.extend(locks.asset_locks.keys().copied());
            for removed in &locks.removed {
                rows.remove(removed);
            }
        }
        rows.into_iter().collect()
    }

    /// Lets a flush stalled on another thread write what it took, and
    /// waits until it has returned. Does nothing when none is stalled.
    fn let_stalled_flush_write(&self) {
        let stalled = self.stalled_flush.lock().unwrap().take();
        if let Some((let_go, has_returned)) = stalled {
            let_go.send(()).expect("the stalled flush waits");
            has_returned
                .recv_timeout(Duration::from_secs(10))
                .expect("the stalled flush returns");
        }
    }

    /// Outpoints of asset-lock rows stored across all changesets.
    fn stored_outpoints(&self) -> Vec<OutPoint> {
        self.stored
            .lock()
            .expect("capturing persistence mutex")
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
            && self
                .fail_next_pool_store
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(PersistenceError::backend("simulated pool store failure"));
        }
        if changeset
            .asset_locks
            .as_ref()
            .is_some_and(|locks| !locks.asset_locks.is_empty())
            && self
                .fail_lock_store
                .load(std::sync::atomic::Ordering::SeqCst)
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
        let mut stored = self.stored.lock().expect("capturing persistence mutex");
        stored.push(changeset);
        if self.commits_inline || fails_after_writing {
            self.committed_stores
                .store(stored.len(), std::sync::atomic::Ordering::SeqCst);
        }
        if fails_after_writing {
            return Err(PersistenceError::backend(
                "simulated failure after the row was written",
            ));
        }
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        let count = self
            .flushes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        // The flush begun on another thread: it took what was buffered,
        // and writes it only once it is let go.
        let stall_point = self.stall_point.lock().unwrap().take();
        if let Some((entered, let_go)) = stall_point {
            let taken = self.stored.lock().unwrap().clone();
            entered.send(()).expect("the flush it overtook waits");
            let_go
                .recv_timeout(Duration::from_secs(10))
                .expect("let go");
            let mut stored = self.stored.lock().unwrap();
            stored.extend(taken);
            self.committed_stores
                .store(stored.len(), std::sync::atomic::Ordering::SeqCst);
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
                assert!(flushed.is_ok(), "{flushed:?}");
                let _ = returned.send(());
            });
            has_entered
                .recv_timeout(Duration::from_secs(10))
                .expect("the other flush is inside the backend");
            *self.stalled_flush.lock().unwrap() = Some((let_go, has_returned));
            return Ok(());
        }
        // Taken in its own statement: the flush below comes back here.
        let overtaking = self.overtaken_by.lock().unwrap().take();
        if let Some(persister) = overtaking {
            if self
                .overtaking_commits
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                persister.flush().expect("the overtaking flush commits");
                return Err(PersistenceError::backend("simulated flush failure"));
            } else if self
                .overtaking_puts_back
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                self.flush_keeps_buffer
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let overtook = persister.flush();
                self.flush_keeps_buffer
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| error.is_transient()));
                // What it put back is written by this flush, below.
            } else {
                self.flush_drops_buffer
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                let overtook = persister.flush();
                self.flush_drops_buffer
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                assert!(overtook.is_err_and(|error| !error.is_transient()));
                return Ok(());
            }
        }
        if self
            .flush_drops_buffer
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(PersistenceError::backend("the database is corrupt"));
        }
        if self
            .flush_keeps_buffer
            .load(std::sync::atomic::Ordering::SeqCst)
        {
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
        self.committed_stores.store(
            self.stored.lock().unwrap().len(),
            std::sync::atomic::Ordering::SeqCst,
        );
        // A flush still stalled writes what it took behind this one, and
        // has returned by the time this one does.
        self.let_stalled_flush_write();
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        if self.fail_load.load(std::sync::atomic::Ordering::SeqCst) {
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
        if self
            .restore_stored_locks
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            let wallet = state.wallets.values_mut().next().unwrap();
            for cs in self
                .stored
                .lock()
                .unwrap()
                .iter()
                .take(
                    self.committed_stores
                        .load(std::sync::atomic::Ordering::SeqCst),
                )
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
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl TransactionBroadcaster for CountingOkBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(transaction.txid())
    }
}

/// Broadcaster that PARKS inside `broadcast` — the production suspension
/// the in-broadcast fence exists to cover. Signals `entered` once it has
/// the transaction (manager guard already dropped, nothing submitted) and
/// waits on `release` before returning.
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
        let (wallet_manager, wallet_id, _, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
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
                    std::sync::atomic::Ordering::SeqCst,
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

        let out_point = dispatch_rx
            .try_recv()
            .expect("speculation must be notified before network acceptance");
        assert_eq!(*built.lock().unwrap(), vec![out_point]);
        assert!(
            persisted_at_dispatch.load(std::sync::atomic::Ordering::SeqCst),
            "dispatch callback must run after the asset-lock row is persisted"
        );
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

/// Run ordinary historical catch-up on the fixture wallet: advance both
/// height clocks well past key-wallet's 24-block reservation TTL, so a
/// reservation stamped before the call is swept by the next selection.
async fn catch_up_past_the_reservation_ttl(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    height: u32,
) {
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    let mut wm = wallet_manager.write().await;
    let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
    info.core_wallet.update_last_processed_height(height);
    info.core_wallet.update_synced_height(height);
}

/// The fixture's single spendable BIP-44 outpoint.
async fn the_only_funded_outpoint(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> OutPoint {
    let wm = wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).expect("wallet present");
    let utxos = &info
        .core_wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .expect("BIP-44 managed account 0")
        .utxos;
    assert_eq!(
        utxos.len(),
        1,
        "the race needs exactly one selectable UTXO, so both builds must \
             contend for the same input"
    );
    *utxos.keys().next().expect("one utxo")
}

/// THE ASSET-LOCK BUILD'S OWN FENCE.
///
/// The build's conflict check stops it from CONSUMING an input another
/// dispatch has fenced. Without a fence on the selection it has just made,
/// everything between the check and the direct `broadcaster.broadcast(&tx)`
/// — the pool durability gate, the `Built` tracking write, and the await
/// itself — would run with no pin on those inputs.
///
/// 1. A funded asset lock builds, signs, releases the manager guard, and
///    SUSPENDS inside the broadcaster before submission.
/// 2. Catch-up advances the wallet far past key-wallet's 24-block
///    reservation TTL, so the parked build's reservation is swept.
/// 3. A competing asset-lock build runs. There is exactly one spendable
///    UTXO, so it selects the same input the parked lock already spends.
///
/// Step 3 must be refused with `InputMidBroadcast` rather than returning a
/// second signed asset lock against that input.
///
/// The two builds run through two `AssetLockManager`s over ONE shared
/// wallet manager. That is not a workaround for the per-manager
/// build→persist serialization guard: production drops that guard before
/// the broadcast (it orders pool snapshots, nothing else), so a single
/// manager leaves exactly the same window open. Two managers just make the
/// second build's broadcaster independent of the parked one. The fence
/// lives on the shared wallet generation, which is what both see.
#[tokio::test]
async fn a_suspended_asset_lock_fences_its_inputs_against_a_competing_build() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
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
        // Parked inside `broadcast`: signed, guard dropped, nothing
        // submitted — the window the fence has to cover.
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
        Err(PlatformWalletError::InputMidBroadcast { outpoint }) => assert_eq!(
            outpoint, funded,
            "the refusal must name the input the parked lock spends"
        ),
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

/// Builds an `AssetLockManager` over the CoinJoin-funded fixture
/// (CoinJoin account 0 holds a single 10_000_000-duff spendable UTXO).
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

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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

/// An undersized drain is abandoned BEFORE tracking or broadcast — the
/// floor is judged on the BUILT payload (the fixture's 10_000_000-duff
/// CoinJoin balance minus L1 fee), nothing reaches the wire, no row is
/// tracked, and the owner-guarded reservation release frees the inputs
/// so an immediate follow-up drain over the SAME single-UTXO account
/// can select them and succeed.
#[tokio::test]
async fn undersized_drain_abandoned_before_broadcast() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;

    let result = manager
        .broadcast_funded_asset_lock_with_funding(
            super::AssetLockBuildAmount::DrainAll {
                // Far above the fixture balance: the built lock value
                // (Σ inputs − fee < 10_000_000) must fail the floor.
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
    let err = result.expect_err("undersized drain must be refused");
    // Nothing was broadcast: a typed shortfall, `NotSent`.
    assert!(
        matches!(
            err,
            PlatformWalletError::AssetLockInsufficientFunds {
                required: u64::MAX,
                ..
            }
        ),
        "unexpected error for undersized drain: {err:?}"
    );
    assert_eq!(err.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(
        broadcaster.calls(),
        0,
        "an abandoned drain must never reach the broadcaster"
    );
    {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&manager.wallet_id)
            .expect("wallet still present");
        assert!(
            info.tracked_asset_locks.is_empty(),
            "an abandoned drain must not leave a tracked row, got {:?}",
            info.tracked_asset_locks
        );
    }
    assert!(
        persistence.removed_outpoints().is_empty(),
        "nothing was tracked, so nothing should be queued for removal"
    );

    // The reservation was released through the owner token: a follow-up
    // drain over the same single-UTXO CoinJoin account must be able to
    // select the inputs immediately and broadcast.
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
        .expect("follow-up drain must reselect the released inputs");
    assert_eq!(
        broadcaster.calls(),
        1,
        "the follow-up drain should broadcast exactly once"
    );
}

/// A fixed-amount lock whose selection pays more than the fee ceiling is
/// abandoned BEFORE tracking or broadcast with the typed fee refusal, which
/// carries the fee the build would pay, and its inputs and funding-key index
/// come back: the same lock with that fee as its ceiling then builds and
/// broadcasts on the first index.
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

    let err = fund(1)
        .await
        .expect_err("a fee above the ceiling is refused");
    let fee_duffs = match err {
        PlatformWalletError::AssetLockFeeAboveCeiling {
            fee_duffs,
            max_fee_duffs: 1,
        } => fee_duffs,
        ref other => panic!("expected the fee refusal, got {other:?}"),
    };
    assert!(
        fee_duffs > 1,
        "the refusal names the fee the build would pay"
    );
    assert_eq!(err.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.removed_outpoints().is_empty());

    let (path, _) = fund(fee_duffs)
        .await
        .expect("the refused build released its inputs, and its fee is now approved");
    assert_eq!(broadcaster.calls(), 1);
    assert_eq!(
        path.into_iter().last(),
        Some(&ChildNumber::Normal(ChildIndex::ZERO)),
        "the lock reuses the funding index the refusal handed back"
    );
}

/// The build-only form returns no fee, so it refuses a fee ceiling before
/// selecting anything: the same amount without one then builds.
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
    assert!(
        matches!(refused, Err(PlatformWalletError::InvalidParameter(_))),
        "expected the build-only form to refuse a fee ceiling, got {refused:?}"
    );

    build(super::AssetLockBuildAmount::Exact(1_000_000))
        .await
        .expect("the same amount without a ceiling builds");
    assert_eq!(broadcaster.calls(), 0);
}

/// The built-lock observer sees the new outpoint exactly once, once the
/// lock is tracked but before its row is stored or anything has reached
/// the broadcaster, and the outpoint it sees is the one the build returns.
#[tokio::test]
async fn should_report_the_built_outpoint_before_persisting_or_broadcast() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;
    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| {
        let tracked = manager
            .wallet_manager
            .try_read()
            .expect("the build holds no wallet-manager lock while observing")
            .get_wallet_and_info(&manager.wallet_id)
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
        .expect("drain must broadcast");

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
                .wallet_manager
                .try_write()
                .expect("the build holds no wallet-manager lock while observing");
            let info = wm
                .get_wallet_info_mut(&manager.wallet_id)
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
            .wallet_manager
            .try_write()
            .expect("the build holds no wallet-manager lock while observing");
        let info = wm
            .get_wallet_info_mut(&manager.wallet_id)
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
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&manager.wallet_id).unwrap();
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
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&manager.wallet_id)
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

/// A lock whose broadcast ends without a verdict was reported to the
/// observer, and its row stays tracked and stored, so the caller can
/// resume it by the outpoint it was given.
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
        .expect_err("an unconfirmed broadcast must fail the call");

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(persistence.removed_outpoints().is_empty());
    assert!(persistence.stored_outpoints().contains(&seen[0]));
    let wm = manager.wallet_manager.read().await;
    let (_, info) = wm
        .get_wallet_and_info(&manager.wallet_id)
        .expect("wallet still present");
    assert!(info.tracked_asset_locks.contains_key(&seen[0]));
}

/// A lock whose broadcast is rejected was still reported to the observer,
/// which ran before the broadcast; the call then returns the rejection and
/// the lock's row is removed again.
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
        .expect_err("a rejected broadcast must fail the call");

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
        let mut wm = manager.wallet_manager.write().await;
        let info = &mut wm
            .get_wallet_info_mut(&manager.wallet_id)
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

    let refused = fund_unbound_top_up(&manager, &signer, recipient).await;

    assert!(
        matches!(refused, Err(PlatformWalletError::AssetLockTransaction(ref message))
                if message.contains("is not the one its derivation path")),
        "{refused:?}"
    );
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

        let error = fund_unbound_top_up(&manager, &signer, recipient)
            .await
            .expect_err("the lock must be refused");

        if records {
            assert!(
                matches!(error, PlatformWalletError::InvalidParameter(_)),
                "{recipient:?}: {error}"
            );
        } else {
            assert!(
                matches!(&error, PlatformWalletError::Persistence(message)
                        if message.contains("asset_lock_identity_recipients")),
                "{error}"
            );
        }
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

    assert!(
        matches!(&result, Err(PlatformWalletError::Persistence(message))
                if message.contains("atomic_changesets")),
        "{result:?}"
    );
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
    let held = manager.generation.payment_guard_owned().await;
    let generation = Arc::clone(&manager.generation);
    let teardown = tokio::spawn(async move {
        let _guard = generation.teardown_guard().await;
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while manager.generation.try_payment_guard_owned().is_some() {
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
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
                if message.contains("being removed")
        ),
        "{result:?}"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing was sent");

    drop(held);
    teardown.await.expect("teardown completes");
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
        .set((Arc::clone(&manager.wallet_manager), manager.wallet_id))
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
            let mut wm = manager.wallet_manager.write().await;
            if remove_wallet {
                wm.remove_wallet(&manager.wallet_id)
                    .expect("wallet removed");
            } else {
                wm.get_wallet_info_mut(&manager.wallet_id)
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
                let wm = manager.wallet_manager.read().await;
                let info = wm
                    .get_wallet_info(&manager.wallet_id)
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
        let pin = manager.generation.pin_in_broadcast(&tx);

        let gate = Arc::clone(&manager.build_persist_serial).lock_owned().await;
        let held = manager.wallet_manager.write().await;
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

        let mut state = manager.generation.in_broadcast_fence_state(&input);
        for _ in 0..200 {
            if state.is_none() || state.is_some_and(|(dispatching, _, _)| dispatching == 0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            state = manager.generation.in_broadcast_fence_state(&input);
        }
        assert!(
            tokio::time::timeout(Duration::from_secs(1), manager.build_persist_serial.lock())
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
    let wallet_manager = manager.wallet_manager.clone();
    let wallet_id = manager.wallet_id;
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
        manager.generation.in_broadcast_conflict(&tx).is_some(),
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
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&manager.wallet_id)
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
        let mut wm = manager.wallet_manager.write().await;
        let lock = wm
            .get_wallet_info_mut(&manager.wallet_id)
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
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&manager.wallet_id).unwrap();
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
        manager.list_tracked_locks().await[0].identity_recipient,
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

/// Only a drain or a lock recording the identity it pays is removed
/// durably on a rejection. Every other funding type keeps its
/// best-effort removal and the retry-safe rejection,
/// even when the removal cannot be flushed: its row, if it came back,
/// pays the wallet's own identity or address (the lost-removal case is
/// tracked under #6308).
#[tokio::test]
async fn should_keep_a_best_effort_removal_for_a_lock_paying_no_recorded_identity() {
    for funding_type in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
        AssetLockFundingType::AssetLockAddressTopUp,
    ] {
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
    assert_eq!(manager.generation.in_broadcast_conflict(&tx), None);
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
        let gate = manager.build_persist_serial.lock().await;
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

/// A lock Core rejects before sending, whose row is then durably gone (a
/// top-up recording its identity), hands its funding index back, in
/// memory and in the backend. Other types' removal is only queued, so
/// they keep the index used (see
/// `should_keep_a_best_effort_removal_for_a_lock_paying_no_recorded_identity`): however many are rejected, the next lock that goes out
/// signs with the first funding address, so rejections cannot use up the
/// pool, nor push a restarted wallet's next lock past the addresses a
/// restore from the seed scans.
#[tokio::test]
async fn should_hand_back_the_funding_index_of_a_rejected_lock() {
    use crate::changeset::AssetLockRecipient;
    use key_wallet::bip32::ChildNumber;

    let identity = dpp::prelude::Identifier::from([0x46; 32]);
    for (funding_type, recipient) in [(
        AssetLockFundingType::IdentityTopUpNotBound,
        Some(AssetLockRecipient::Identity(identity)),
    )] {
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
                recipient,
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
        let mut wm = manager.wallet_manager.write().await;
        let lock = wm
            .get_wallet_info_mut(&manager.wallet_id)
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
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&manager.wallet_id)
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

    let held = manager.wallet_manager.read().await;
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
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&manager.wallet_id)
        .unwrap()
        .tracked_asset_locks
        .get_mut(&out_point)
        .unwrap()
        .identity_recipient = Some(rebuilt_for);
    let sends_before = manager.broadcaster.calls();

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
        manager.broadcaster.calls(),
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
    let wallet_manager = Arc::clone(&manager.wallet_manager);
    let wallet_id = manager.wallet_id;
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

/// The funding resolver every fund-from-asset-lock flow calls hands the
/// observer to the builder for an amount from the wallet balance: the
/// rejected lock was reported once, with the outpoint whose row was
/// removed again.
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
        .expect("a rejected broadcast must fail the funding");

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(persistence.removed_outpoints(), seen);
}

/// The same resolver hands the observer to the builder for a whole-account
/// drain (the CoinJoin → shielded path).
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
        .expect("a rejected broadcast must fail the funding");

    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(persistence.removed_outpoints(), seen);
}

/// A build abandoned before tracking never reaches the observer: there is
/// no lock for the caller to own.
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
        .expect_err("undersized drain must be refused");

    assert!(seen.into_inner().unwrap().is_empty());
    assert_eq!(broadcaster.calls(), 0);
}

/// A whole-account drain that finds nothing selectable must report the
/// `DrainAll` minimum-lock floor as the shortfall's `required`, judged at
/// BUILD level rather than by calling `map_builder_error` directly.
///
/// This is the branch guard for the `AssetLockBuildAmount::DrainAll`
/// arm of that `required` computation. A drain's credit output carries a
/// ZERO placeholder value (the key-wallet builder rewrites it to
/// `Σ inputs − fee`), so reverting the arm to the built `amount_duffs`
/// would advertise the meaningless pair `available: 0, required: 0` — and
/// the direct-call unit test above, which passes its own `requested`
/// argument in, would stay green through that revert. This one would not.
///
/// The zero-spendable-candidate state is reached by holding the first
/// build's reservation token for the whole test, which keeps the fixture's
/// single CoinJoin UTXO reserved and leaves the account fully committed.
#[tokio::test]
async fn drain_shortfall_reports_the_minimum_lock_floor_as_required() {
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let (manager, signer, _persistence) =
        coinjoin_funded_asset_lock_manager(Arc::clone(&broadcaster)).await;

    // Reserve the account's only UTXO. `_token` is a live binding, so the
    // reservation cannot be released before the second build runs; `None`
    // skips the floor check, which a build never applies anyway (it is
    // judged downstream against the BUILT payload).
    let (_tx, _path, _token, _accounts) = manager
        .build_asset_lock_transaction_with_funding(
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
        .expect("first drain builds over the funded CoinJoin account");

    // Second drain: zero spendable candidates over a CoinJoin account,
    // which is exactly the whole-account form the shielded flow uses.
    let shortfall = manager
        .build_asset_lock_transaction_with_funding(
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
            assert_eq!(
                available, 0,
                "the fully-reserved CoinJoin account has nothing selectable"
            );
            assert_eq!(
                required, 12_345,
                "a drain must report the floor threaded through DrainAll, \
                     not the zero credit-output placeholder"
            );
        }
        other => panic!("expected typed AssetLockInsufficientFunds, got {other:?}"),
    }

    assert_eq!(
        broadcaster.calls(),
        0,
        "a build-level shortfall must never reach the broadcaster"
    );
}

/// Builds an `AssetLockManager` over the shared BIP44-funded fixture.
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

/// Like [`funded_asset_lock_manager`] but over a caller-built persistence
/// stub (e.g. one with `fail_flush` set).
async fn funded_asset_lock_manager_with_persistence<
    B: TransactionBroadcaster,
    P: PlatformWalletPersistence + 'static,
>(
    broadcaster: Arc<B>,
    persistence: Arc<P>,
) -> (Arc<AssetLockManager<B>>, WalletSigner) {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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

/// Regression: a build must persist the funding account's address-pool
/// snapshot with the newly-used index. The asset-lock funding accounts fund
/// OP_RETURN-payload credit outputs that never appear as on-chain UTXOs, so
/// SPV can't rediscover the used index — the persisted pool is the only
/// thing that carries `funding_index` across a restart. Before the fix the
/// pool was never emitted, so `funding_index` reset to 0 each launch and (for
/// `IdentityInvitation`) the EXPORTED one-time voucher key was reused across
/// invitations. The pool snapshot is emitted right after the tx is built,
/// before broadcast, so a rejected broadcast still exercises it.
#[tokio::test]
async fn asset_lock_build_persists_funding_account_used_index() {
    use key_wallet::account::AccountType;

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

    let stored = persistence
        .stored
        .lock()
        .expect("capturing persistence mutex");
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
    assert!(
        persisted_invitation_used,
        "a build must persist the IdentityInvitation account's pool with the used \
             funding index; without it funding_index resets on restart and the exported \
             voucher key is reused across invitations"
    );
}

/// A definitively rejected asset-lock broadcast must untrack the `Built`
/// row (in-memory and via the changeset's `removed` set) and release the
/// funding reservation, so nothing can resume the dead transaction and a
/// fresh funding attempt can reselect the inputs immediately.
#[tokio::test]
async fn rejected_asset_lock_broadcast_untracks_row_and_releases_reservation() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysRejectedBroadcaster)).await;

    let result = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "rejected broadcast should surface as TransactionBroadcast, got {result:?}"
    );

    // The Built row is gone in memory…
    {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&manager.wallet_id)
            .expect("wallet still present");
        assert!(
            info.tracked_asset_locks.is_empty(),
            "rejected lock must be untracked, got {:?}",
            info.tracked_asset_locks
        );
    }
    // …and its persisted row was queued for deletion.
    assert_eq!(
        persistence.removed_outpoints().len(),
        1,
        "exactly the rejected lock's outpoint should be queued as removed"
    );

    // The funding reservation was released: a fresh build over the same
    // single-UTXO wallet can reselect the inputs immediately.
    let rebuild = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert!(
        rebuild.is_ok(),
        "rebuild after a rejected broadcast should reselect the released \
             inputs, got {rebuild:?}"
    );
}

/// An *ambiguous* asset-lock broadcast failure must keep both the funding
/// reservation and the resumable `Built` row: the transaction may already
/// be propagating, so a retry must not double-spend and a resume must
/// stay possible.
#[tokio::test]
async fn ambiguous_asset_lock_broadcast_keeps_reservation_and_built_row() {
    let (manager, signer, persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    let result = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            result
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ),
        "ambiguous broadcast should surface as TransactionBroadcastUnconfirmed, got {result:?}"
    );

    // The Built row survives for a later resume; the error, an unknown
    // outcome, names no lock (the tracked list offers it)…
    {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&manager.wallet_id)
            .expect("wallet still present");
        assert_eq!(info.tracked_asset_locks.len(), 1);
        let lock = info.tracked_asset_locks.values().next().expect("built row");
        assert_eq!(lock.status, AssetLockStatus::Built);
        let error = result.as_ref().expect_err("ambiguous broadcast");
        assert_eq!(error.held_asset_lock(), None);
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert!(!error.is_retryable());
    }
    // …no persisted-row deletion was queued…
    assert!(
        persistence.removed_outpoints().is_empty(),
        "ambiguous failure must not queue a row deletion"
    );

    // …and the reservation is kept: a fresh build cannot reselect the
    // single reserved UTXO and fails at input selection.
    let rebuild = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    // The reserved UTXO leaves zero spendable candidates, so this is the
    // typed selection shortfall — a stronger assertion than the old generic
    // build-error match, which any unrelated failure would also satisfy.
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "rebuild must fail at input selection while the reservation is \
             kept, got {rebuild:?}"
    );
}

/// Broadcaster that simulates the racing interleave the release gate
/// exists for: "during" the broadcast a concurrent `resume_asset_lock`
/// advances the tracked row to `Broadcast`, then the original call still
/// comes back `Rejected`. The advanced row means another attempt owns the
/// transaction and may still deliver it, so the cleanup must keep it AND
/// keep the funding reservation.
struct RejectAfterConcurrentResumeBroadcaster {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
}

#[async_trait]
impl TransactionBroadcaster for RejectAfterConcurrentResumeBroadcaster {
    async fn broadcast(&self, _transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet present");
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

/// If a concurrent resume advanced the row past `Built` in the rejection
/// window, the cleanup must keep the row (guard) AND keep the funding
/// reservation (release gate) — otherwise the still-tracked transaction
/// would be resumable while its inputs are re-spendable.
///
/// The error must say the same thing the cleanup did. The definite
/// rejection promises a released reservation and a safe rebuild, and
/// neither holds on this branch: a caller acting on that promise builds
/// a second asset lock beside a transaction another attempt may deliver.
/// Only the unknown outcome describes what actually happened.
#[tokio::test]
async fn rejected_broadcast_racing_concurrent_resume_keeps_row_and_reservation() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;

    let broadcaster = Arc::new(RejectAfterConcurrentResumeBroadcaster {
        wallet_manager: Arc::clone(&wallet_manager),
        wallet_id,
    });
    let persistence = Arc::new(CapturingPersistence::default());
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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

    let result = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            result
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ),
        "a rejection whose cleanup released nothing must surface as the \
             unknown outcome, never as the definite rejection that promises a \
             released reservation and a safe rebuild, got {result:?}"
    );

    // The concurrently-advanced row survives the cleanup; the error, an
    // unknown outcome, names no lock (the tracked list offers it)…
    {
        let wm = wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&manager.wallet_id)
            .expect("wallet still present");
        assert_eq!(info.tracked_asset_locks.len(), 1);
        let lock = info.tracked_asset_locks.values().next().expect("row kept");
        assert_eq!(lock.status, AssetLockStatus::Broadcast);
        let error = result.as_ref().expect_err("kept row");
        assert_eq!(error.held_asset_lock(), None);
    }
    // …no persisted-row deletion was queued…
    assert!(
        persistence.removed_outpoints().is_empty(),
        "advanced row must not be queued for deletion"
    );

    // …and the reservation was NOT released: a fresh build cannot
    // reselect the single reserved UTXO.
    let rebuild = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    // As above: zero spendable candidates is the typed selection shortfall.
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "rebuild must fail at input selection while the reservation is \
             kept for the advanced row, got {rebuild:?}"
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
            .get_wallet_info_mut(&self.wallet_id)
            .expect("wallet present")
            .tracked_asset_locks
            .values_mut()
            .next()
            .expect("row tracked before broadcast");
        assert_eq!(lock.status, AssetLockStatus::Built);
        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 1_234,
            out_point: lock.out_point,
        });
        lock.status = AssetLockStatus::ChainLocked;
        lock.proof = Some(proof.clone());
        *self.proof.lock().expect("staged proof mutex") = Some(proof);
        Ok(transaction.txid())
    }
}

/// A successful create broadcast must not overwrite a status and proof
/// that a concurrent resume already advanced beyond `Built`.
#[tokio::test]
async fn create_broadcast_does_not_downgrade_a_concurrently_finalized_row() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let broadcaster = Arc::new(FinalizeDuringCreateBroadcast {
        wallet_manager: Arc::clone(&wallet_manager),
        wallet_id,
        proof: Mutex::new(None),
    });
    let persistence = Arc::new(CapturingPersistence::default());
    let manager = AssetLockManager::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk")),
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
        .expect("accepted create broadcast");
    let staged_proof = broadcaster
        .proof
        .lock()
        .expect("staged proof mutex")
        .clone()
        .expect("proof staged during broadcast");

    {
        let wm = wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&wallet_id)
            .expect("wallet present")
            .tracked_asset_locks
            .get(&out_point)
            .expect("row stays tracked");
        assert_eq!(lock.status, AssetLockStatus::ChainLocked);
        assert_eq!(lock.proof.as_ref(), Some(&staged_proof));
    }

    let stored = persistence
        .stored
        .lock()
        .expect("capturing persistence mutex");
    let persisted_downgrade = stored
        .iter()
        .filter_map(|changeset| changeset.asset_locks.as_ref())
        .filter_map(|changeset| changeset.asset_locks.get(&out_point))
        .any(|entry| entry.status == AssetLockStatus::Broadcast && entry.proof.is_some());
    assert!(
        !persisted_downgrade,
        "no persisted snapshot may combine Broadcast with an attached proof"
    );
}

/// Persistence stub whose FIRST address-pool store blocks on a 2-party
/// barrier until the test arrives, holding that build inside its persist
/// while the other build runs. Later stores pass straight through.
struct GatedPoolPersistence {
    stored: Mutex<Vec<PlatformWalletChangeSet>>,
    first_pool_store: std::sync::Barrier,
    gate_used: std::sync::atomic::AtomicBool,
    /// Total pool-bearing `store` calls seen (counted before parking or
    /// pushing). Reaching 2 while the first store is parked proves the
    /// second build persisted concurrently — the exact regression.
    pool_stores_seen: std::sync::atomic::AtomicUsize,
    /// Set just before the first pool store parks at the barrier, so the
    /// test can spawn the second build only once the first is provably
    /// inside its persist.
    first_parked: std::sync::atomic::AtomicBool,
}

impl PlatformWalletPersistence for GatedPoolPersistence {
    fn store(
        &self,
        _wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if !changeset.account_address_pools.is_empty() {
            self.pool_stores_seen
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if !self
                .gate_used
                .swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                self.first_parked
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                self.first_pool_store.wait();
            }
        }
        self.stored
            .lock()
            .expect("gated persistence mutex")
            .push(changeset);
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

/// Two concurrent invitation builds must not be able to roll the durable
/// used-index snapshot backwards. The pool snapshot is collected from live
/// wallet state at persist time; unserialized, build A's snapshot
/// (collected before B marked its index) can be persisted AFTER B's, so
/// the last durable snapshot loses B's index — after a restart the next
/// invitation re-selects it and re-exports the same bearer voucher key.
/// The barrier holds the first-persisting build inside its store while
/// the other runs: without the
/// build→persist serialization, B's fuller snapshot lands first and A's
/// stale one overwrites it (this test is red); with it, B parks until A's
/// persist completes, so snapshots are monotonic.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_invitation_builds_cannot_roll_back_the_used_index_snapshot() {
    use key_wallet::account::AccountType;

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
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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

    // Spawn B only once A is provably parked inside its pool persist
    // (holding `build_persist_serial`), so the interleaving is staged,
    // not scheduled.
    while !persistence
        .first_parked
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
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

    // Release A only after B has provably reached the relevant stage —
    // no scheduling assumption. Exactly one of two states must occur:
    // - `pool_stores_seen >= 2`: B built and persisted its own (fuller)
    //   snapshot while A was parked — the regression manifested (an
    //   unserialized implementation always reaches this state, however
    //   slowly, so the rollback assertion below fires deterministically);
    // - `build_serial_gate >= 2`: B is queued at the build→persist
    //   serialization gate while A still holds it, so B cannot have
    //   collected a snapshot yet — the fixed behavior, verified
    //   positively rather than by the absence of a store within a delay.
    loop {
        let regressed = persistence
            .pool_stores_seen
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 2;
        let serialized = manager
            .build_serial_gate
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 2;
        if regressed || serialized {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    persistence.first_pool_store.wait();

    a.await.expect("join A").expect("build A succeeds");
    b.await.expect("join B").expect("build B succeeds");

    // Successive persisted invitation-pool snapshots must never lose a
    // used index, and both builds' indices must end up durably used.
    let stored = persistence.stored.lock().expect("gated persistence mutex");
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

/// The invitation pre-broadcast gate must treat `flush()` — the
/// persistence contract's durability boundary — as part of recording the
/// funding index, and abort BEFORE broadcast when it fails. `store()`
/// alone may only buffer; an unflushed funding index can be re-selected
/// after a restart, re-exporting the same bearer voucher key.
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
    assert!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1,
        "the invitation gate must have driven flush()"
    );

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

/// Non-invitation funding types stay best-effort: their one-time keys
/// never leave the device, so a failing durability boundary must NOT gate
/// them — the flow proceeds to broadcast.
#[tokio::test]
async fn flush_failure_does_not_gate_non_invitation_funding() {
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
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
        "a registration build must reach the broadcaster despite the flush \
             failure (best-effort persistence), got {result:?}"
    );
}

/// The invitation gate does not trust a flush that succeeded over
/// nothing: another flush of the wallet's records took the buffered
/// funding pool first and failed for good, dropping it, so the funding
/// index is on no disk and a restart would export the same voucher key
/// again. The build is abandoned before anything is broadcast, and its
/// inputs come back for the next one.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::AssetLockTransaction(message))
            if message.contains("aborted before broadcast")),
        "{refused:?}"
    );
    assert!(
        persistence.overtaken_by.lock().unwrap().is_none(),
        "a flush was overtaken"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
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
        .expect("the abandoned build released its inputs, and this pool is durable");
    assert_eq!(broadcaster.calls(), 1);
}

/// A funding that pays a shielded recipient is not sent when another
/// flush of the wallet's records took its row first and failed for good,
/// though the row's own flush then succeeded, over nothing: the recipient
/// is recorded nowhere else, so a lock recovered after a kill would pay
/// whatever address a resume names. The build is abandoned before
/// anything is broadcast, its row's removal stored behind it, and its
/// inputs come back for the next one.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
            if message.contains("shielded recipient was not made durable before dispatch")),
        "{refused:?}"
    );
    assert!(
        persistence.overtaken_by.lock().unwrap().is_none(),
        "a flush was overtaken"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(
        persistence.removed_outpoints(),
        persistence.stored_outpoints(),
        "the abandoned row's removal is stored behind it"
    );
    assert!(persistence.rows_on_disk().is_empty());

    let (_, out_point) = fund()
        .await
        .expect("the abandoned build released its inputs, and this row is durable");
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

/// A funding that pays a shielded recipient and is abandoned leaves no
/// row a restart would resume. Another flush of the wallet's records took
/// the row, failed transiently and put it back, and the row's own flush
/// then wrote it: the row is on disk, though not known to be, so the
/// build is abandoned. Its removal is written before the inputs are
/// released: only queued, it would be lost with the process, and the
/// restart would send a funding reported as not made.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::AssetLockAbandonedBeforeSend { reason: message, .. })
            if message.contains("shielded recipient was not made durable before dispatch")
                && !message.contains("restart")),
        "{refused:?}"
    );
    assert!(
        persistence.overtaken_by.lock().unwrap().is_none(),
        "a flush was overtaken"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(
        persistence.stored_outpoints().len(),
        1,
        "the row was stored, and its own flush wrote it"
    );
    assert!(
        persistence.rows_on_disk().is_empty(),
        "a restart finds no row to resume"
    );
}

/// An abandoned shielded funding whose row may be on disk, and whose
/// removal is not known to be, is not reported as a failure: a restart
/// may still resume and send it, so the outcome is unknown and the error
/// says so. Its inputs stay reserved: released, the next funding would
/// spend them, or be built from others beside a lock the restart sends.
#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_removal_is_not_durable() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        overtaking_puts_back: std::sync::atomic::AtomicBool::new(true),
        // The row's flush, the one that overtakes it, then the removal's.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
            if message.contains("a restart may still resume it")),
        "{refused:?}"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(
        persistence.rows_on_disk().len(),
        1,
        "the row is on disk, its removal is not"
    );

    // The unsent transaction's inputs stay fenced as after a send that
    // may have gone out, so a sweep of the reservation does not free them.
    let unsent = persistence
        .stored
        .lock()
        .expect("capturing persistence mutex")
        .iter()
        .filter_map(|cs| cs.asset_locks.as_ref())
        .flat_map(|locks| locks.asset_locks.values())
        .map(|row| row.transaction.clone())
        .next()
        .expect("the row was stored");
    {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&manager.wallet_id)
            .expect("wallet still present");
        assert!(info.generation.in_broadcast_conflict(&unsent).is_some());
    }

    // The one coin the wallet holds stays reserved too, so the next
    // funding finds nothing to select.
    let rebuild = fund().await;
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "{rebuild:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
}

/// The same where the row waits in the buffer, its own flush having
/// failed transiently, and the backend then refuses its removal: the next
/// flush writes the row with nothing behind it, and a restart resumes it.
/// So this outcome is unknown too, and the inputs stay reserved.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
            if message.contains("a restart may still resume it")),
        "{refused:?}"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
    assert!(manager.list_tracked_locks().await.is_empty());
    assert!(persistence.removed_outpoints().is_empty());

    persistence
        .flush_keeps_buffer
        .store(false, std::sync::atomic::Ordering::SeqCst);
    manager.persister.flush().expect("the backend recovered");
    assert_eq!(
        persistence.rows_on_disk().len(),
        1,
        "the later flush wrote the row, and nothing removes it"
    );

    let rebuild = fund().await;
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "{rebuild:?}"
    );
    assert_eq!(broadcaster.calls(), 0);
}

/// Funds a shielded recipient over a backend set up to fail, expecting
/// the build to be abandoned with its outcome unknown and its inputs
/// kept: nothing is sent or tracked, and the next funding finds the one
/// coin the wallet holds still reserved.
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
    assert!(
        matches!(&refused, Err(PlatformWalletError::TransactionBroadcastUnconfirmed(message))
            if message.contains("a restart may still resume it")),
        "{refused:?}"
    );
    assert!(manager.list_tracked_locks().await.is_empty());
    let rebuild = fund().await;
    assert!(
        matches!(
            rebuild,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "{rebuild:?}"
    );
    assert_eq!(broadcaster.calls(), 0, "nothing reached the wire");
}

/// The same on a host that does not roll a failed round back: the row is
/// written before a later part of its store fails, so the backend
/// refuses the store with the row on disk, and refuses the removal too.
/// A refused store is no proof that nothing was written.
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
    assert_eq!(
        persistence.rows_on_disk().len(),
        1,
        "the refused store left its row on disk"
    );
}

/// The same where another flush of the wallet's records wrote the row
/// just before the row's own flush failed, and the removal's flush fails
/// too: neither answer says the row is on disk, and it is.
#[tokio::test]
async fn should_keep_the_inputs_of_an_abandoned_shielded_funding_whose_row_another_flush_wrote() {
    let persistence = Arc::new(CapturingPersistence {
        records_shielded_recipients: true,
        overtaking_commits: std::sync::atomic::AtomicBool::new(true),
        // The row's flush, the one that overtakes it, then the removal's.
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
    assert!(
        persistence.overtaken_by.lock().unwrap().is_none(),
        "a flush was overtaken"
    );
    assert_eq!(
        persistence.rows_on_disk().len(),
        1,
        "the other flush wrote the row, and nothing wrote its removal"
    );
}

/// The same where a flush still in progress took the row: the removal
/// stored behind it would be written first, and the row after it, by a
/// flush that then returns without a failure for anything to see. The
/// removal is not answered for while that flush is in progress, so the
/// inputs stay reserved, and the flush writes the row in the end.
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
    assert!(
        persistence.stalled_by.lock().unwrap().is_none(),
        "a flush took the row and stalled"
    );
    assert!(
        persistence.rows_on_disk().is_empty(),
        "nothing is on disk while that flush is in progress"
    );

    persistence.let_stalled_flush_write();
    assert_eq!(
        persistence.rows_on_disk().len(),
        1,
        "the flush that took the row wrote it in the end"
    );
}

/// The broadcast half returns when the broadcaster accepts the transaction:
/// the tracked row is `Broadcast` (recoverable/resumable) and the invitation
/// funding pool was persisted AND flushed — all BEFORE any proof wait (the
/// test completing at all proves no SPV wait ran), so a caller can durably
/// record its own bookkeeping for the funded lock between the broadcast and
/// the proof wait.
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
        .expect("broadcast half should succeed");

    {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm
            .get_wallet_and_info(&manager.wallet_id)
            .expect("wallet still present");
        let lock = info
            .tracked_asset_locks
            .get(&out_point)
            .expect("broadcast lock must stay tracked");
        assert_eq!(
            lock.status,
            AssetLockStatus::Broadcast,
            "the broadcast half must stop at Broadcast (no proof attached)"
        );
    }
    assert!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 1,
        "the invitation funding pool must be flushed before broadcast"
    );
}

/// An `IdentityInvitation`-typed lock is a shared bearer voucher: the
/// funding resolver must refuse to consume it through the generic
/// `FromExistingAssetLock` path (no explicit authorization), and must
/// let the explicitly-authorized reclaim variant past the gate. Consuming
/// a voucher generically would both misdirect the funds into an unrelated
/// local identity and invalidate the invitee's already-shared claim.
#[tokio::test]
async fn generic_resume_refuses_invitation_voucher_locks() {
    use crate::wallet::asset_lock::orchestration::AssetLockFunding;

    let persistence = Arc::new(CapturingPersistence::default());
    let (manager, signer) = funded_asset_lock_manager_with_persistence(
        Arc::new(AlwaysOkBroadcaster),
        Arc::clone(&persistence),
    )
    .await;

    // A real tracked invitation voucher, stopped at Broadcast (the
    // broadcast half never attaches a proof).
    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityInvitation,
            0,
            &signer,
        )
        .await
        .expect("invitation broadcast half succeeds");

    // Unauthorized (generic) consume: refused by the gate, immediately.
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

    // Authorized (reclaim) consume: passes the gate. The lock has no
    // proof yet, so the resolver proceeds into the proof wait — getting
    // parked there (rather than an immediate refusal) is the positive
    // signal that the gate admitted the call.
    for reclaim_target in [
        AssetLockFundingType::IdentityRegistration,
        AssetLockFundingType::IdentityTopUp,
    ] {
        let authorized = tokio::time::timeout(
            std::time::Duration::from_millis(500),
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
                // Any other outcome also proves the gate admitted the call.
                drop(other);
            }
        }
    }
}

// -- Pooled asset-lock funding ---------------------------------------

/// Build an `AssetLockManager` over an already-built wallet manager.
fn asset_lock_manager_over<B: TransactionBroadcaster>(
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    broadcaster: Arc<B>,
) -> (Arc<AssetLockManager<B>>, Arc<CapturingPersistence>) {
    let persistence = Arc::new(CapturingPersistence::for_wallet(&wallet_manager, wallet_id));
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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

/// THE POINT OF THIS CHANGE: an asset lock larger than either standard
/// family holds is funded from BOTH in one transaction. Before pooling
/// this was `CoreInsufficientFunds` unless the caller first swept the
/// accounts together and locked out of the sweep — an extra on-chain hop
/// and fee.
#[tokio::test]
async fn pooled_asset_lock_spans_the_standard_families() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let (manager, _persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );

    // 1_000_000 exceeds either family's 700_000, so selection must pool.
    let (_path, out_point) = manager
        .broadcast_funded_asset_lock(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("a lock above either family's balance must pool both");

    let wm = manager.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).expect("wallet present");
    let tracked = info
        .tracked_asset_locks
        .get(&out_point)
        .expect("the broadcast lock is tracked");
    assert!(
        tracked.transaction.input.len() >= 2,
        "a lock above either family's balance needs inputs from both, got {}",
        tracked.transaction.input.len()
    );
}

/// The DashPay half of the pooled set, end to end: a lock larger than
/// BIP44 alone holds reaches into a real contact-receiving account and
/// signs its inputs (DIP-15 `Normal256` path). Without this, every lookup
/// in the pooled path could resolve `None` for contact accounts and the
/// feature would silently degrade to BIP44 + BIP32.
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
        .expect("a lock above BIP44's balance must reach the contact account");

    let wm = manager.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).expect("wallet present");
    let tracked = info
        .tracked_asset_locks
        .get(&out_point)
        .expect("the broadcast lock is tracked");
    assert!(
        tracked.transaction.input.len() >= 2,
        "the contact's coin must be spent alongside BIP44's"
    );
}

/// The reservation hazard pooling introduces, and the one this change had
/// to get right: a rejected broadcast must release the reservation in
/// EVERY contributing account. The pooled build reserves per account under
/// one owner token, so releasing only the first would leave the rest of
/// the inputs held until the 24-block TTL backstop — and an immediate
/// retry would fail with spurious insufficient funds. The rebuild below
/// can only succeed if both families' inputs came back.
#[tokio::test]
async fn rejected_pooled_broadcast_releases_every_contributing_account() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager_dual_standard(&[700_000], &[700_000]).await;
    let (manager, _persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
    );

    let rejected = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(rejected, Err(PlatformWalletError::TransactionBroadcast(_))),
        "the pooled build must have succeeded and only the broadcast failed, got {rejected:?}"
    );
    {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&wallet_id).expect("wallet present");
        assert!(
            info.tracked_asset_locks.is_empty(),
            "a definitively rejected lock leaves no resumable row"
        );
    }

    // Identical rebuild: only possible if BOTH accounts' inputs were
    // released. A release that reached only the first funding account
    // would strand the other family's coin, leaving 700_000 available
    // against a 1_000_000 lock — insufficient funds, not a rebuild.
    let (rebuilt, _path) = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await
        .expect("every contributing account's reservation must have been released");
    assert!(
        rebuilt.input.len() >= 2,
        "the rebuild must reselect inputs from both families, got {}",
        rebuilt.input.len()
    );
}

/// Broadcaster double that sequences the initial build's definite
/// rejection against a resume parked in the transport-readiness wait.
///
/// The first `broadcast` call is the build's: it announces that the
/// `Built` row is tracked and the send is in flight, then waits for the
/// test before returning the rejection that triggers the cleanup. Every
/// later call is a resume's and receives the verdict selected by the
/// test. `wait_until_ready` is the resume's park: it models a transport
/// that comes up exactly when the test says so, which is the only way to
/// hold a resume inside its dispatch window for the whole of the cleanup.
struct RejectTheBuildAndParkTheResume {
    calls: std::sync::atomic::AtomicUsize,
    /// Every transaction handed to the broadcaster with the verdict it
    /// drew, in dispatch order — so a test can tell an attempt that was
    /// refused before dispatch from one that actually went out.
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
        self.dispatched.lock().expect("dispatch log mutex").clone()
    }
}

#[async_trait]
impl TransactionBroadcaster for RejectTheBuildAndParkTheResume {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let accepted = call > 0 && self.accept_resume;
        self.dispatched
            .lock()
            .expect("dispatch log mutex")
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

/// Persistence double that supplies an InstantSend record from durable
/// storage and pauses on the validation lookup made only after the resume
/// has turned that record into a proof.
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
            .expect("observable persistence mutex")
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
        self.stored
            .lock()
            .expect("observable persistence mutex")
            .push(changeset);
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
        let lookup = self
            .lookups
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if lookup == 1 {
            self.proof_observed.notify_one();
            tokio::task::block_in_place(|| self.proof_gate.wait());
        }
        Ok(self.record.lock().expect("observable record mutex").clone())
    }
}

fn instant_send_record(transaction: Transaction) -> TransactionRecord {
    TransactionRecord::new(
        transaction,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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

/// The single tracked asset-lock outpoint on the fixture wallet.
async fn the_only_tracked_outpoint(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
) -> OutPoint {
    let wm = wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&wallet_id).expect("wallet present");
    assert_eq!(
        info.tracked_asset_locks.len(),
        1,
        "the build must have tracked its Built row before broadcasting"
    );
    *info
        .tracked_asset_locks
        .keys()
        .next()
        .expect("one tracked lock")
}

/// THE FENCE VIOLATION: a definite rejection must not release an asset
/// lock's inputs while a resume is still on its way to broadcasting that
/// very transaction.
///
/// A resume reads the tracked row, its transaction and its status out of
/// the map under one read guard, and only then waits for the broadcast
/// transport, sends, and records the send by advancing the row. The
/// initial build's cleanup runs against a snapshot that is already gone:
/// its removal guard asks whether the row is still `Built`, which a
/// resume that has not reached its status advance yet still is. So the
/// cleanup used to remove the row and release both the funding
/// reservation and the in-broadcast fence in the middle of the resume's
/// dispatch window — and the resume then put the original transaction on
/// the wire from inputs the definite-rejection contract had just told the
/// host were free to rebuild from. The result is a live asset lock
/// beside a replacement spending the same UTXOs.
///
/// The interleaving is driven, not hoped for: the build suspends inside
/// `broadcast` with its row tracked, the resume is held inside the
/// transport-readiness wait, and only then is the rejection released. The
/// resume's send is deliberately allowed to succeed afterwards — the fix
/// is not to suppress it but to make sure nothing released its inputs
/// first, which is what the rebuild refusal below asserts.
///
/// The resume names a one-millisecond budget purely so its downstream
/// proof wait cannot outlive the test; the transport wait is over long
/// before that, since it ends on the test's own signal.
#[tokio::test]
async fn a_rejection_cleanup_cannot_release_inputs_under_a_parked_resume() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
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

    let build = async {
        manager
            .create_funded_asset_lock_proof(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
    };

    // Every rendezvous is bounded so that a regression which stops the
    // build or the resume from reaching its half of the interleaving
    // fails the test with the step it never got to, instead of hanging
    // the suite on a barrier nobody will arrive at.
    let reach = |step: &'static str, wait| async move {
        tokio::time::timeout(Duration::from_secs(30), wait)
            .await
            .unwrap_or_else(|_| panic!("the interleaving never reached: {step}"));
    };

    let coordinator = async {
        // The build is inside `broadcast`: signed, tracked at `Built`,
        // nothing decided yet.
        reach("the build's broadcast", broadcaster.at_broadcast.wait()).await;
        let out_point = the_only_tracked_outpoint(&wallet_manager, wallet_id).await;

        // A resume of that same row snapshots it and parks in the
        // transport wait, exactly as the launch catch-up does while the
        // SPV client is still starting.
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

        // Only now does the build's rejection — and its whole cleanup —
        // run.
        reach("the build's rejection", broadcaster.reject_gate.wait()).await;
        (out_point, resume)
    };

    let (build_result, (out_point, resume)) = tokio::join!(build, coordinator);

    assert_eq!(
        build_result
            .as_ref()
            .err()
            .and_then(|e| e.held_asset_lock()),
        None,
        "the kept row stays tracked, but an unknown outcome names no lock: \
             {build_result:?}"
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
        let (_, info) = wm.get_wallet_and_info(&wallet_id).expect("wallet present");
        assert_eq!(
            info.tracked_asset_locks
                .get(&out_point)
                .map(|lock| lock.status.clone()),
            Some(AssetLockStatus::Built),
            "the row the parked resume is about to broadcast must survive the cleanup"
        );
    }
    assert!(
        persistence.removed_outpoints().is_empty(),
        "and no persisted-row deletion may be queued for it either, got {:?}",
        persistence.removed_outpoints()
    );

    // The assertion the whole test exists for: at this point the cleanup
    // has finished and the resume has not sent yet. If the inputs were
    // reusable here, the send that follows would land beside whatever the
    // host rebuilt from them.
    let rebuild = manager
        .build_asset_lock_transaction(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    match rebuild {
        Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. }) => {}
        other => panic!(
            "the rejection cleanup released the inputs of a transaction a parked \
                 resume is still about to broadcast — a rebuild from them creates a \
                 second asset lock beside a live one: {other:?}"
        ),
    }

    // Bring the transport up and let the parked resume do exactly what it
    // was always going to do.
    tokio::time::timeout(Duration::from_secs(30), broadcaster.transport_gate.wait())
        .await
        .expect("the resume must still be parked in the transport wait");
    let _ = resume.await.expect("resume task");
    let dispatched = broadcaster.dispatched();
    assert_eq!(
        dispatched.len(),
        2,
        "the test proves nothing unless the parked resume really did reach \
             the broadcaster after the cleanup ran: {dispatched:?}"
    );
    assert!(
        dispatched[1].1,
        "and that send has to be one the transport accepted — a second \
             refusal would leave nothing on the wire and the interleaving \
             would be harmless for the wrong reason: {dispatched:?}"
    );
    assert_eq!(
        dispatched[0].0, dispatched[1].0,
        "what went out is the very transaction the cleanup judged rejected"
    );
}

/// A resume that proves its own attempt never left the device must
/// release its cleanup exclusion. If the initial build's rejection is
/// still waiting, that cleanup can then remove the dead row and release
/// its inputs under the ordinary definite-rejection contract.
#[tokio::test]
async fn should_release_cleanup_exclusion_after_a_predispatch_resume_rejection() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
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

    let build = async {
        manager
            .create_funded_asset_lock_proof(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
    };
    let coordinator = async {
        tokio::time::timeout(Duration::from_secs(30), broadcaster.at_broadcast.wait())
            .await
            .expect("the build must reach its broadcast");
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
            .expect("the resume must reach the transport wait");
        tokio::time::timeout(Duration::from_secs(30), broadcaster.transport_gate.wait())
            .await
            .expect("the resume transport must be released");
        let resume_result = tokio::time::timeout(Duration::from_secs(30), resume)
            .await
            .expect("the rejected resume must finish")
            .expect("the resume task must not panic");
        assert!(
            matches!(
                resume_result
                    .as_ref()
                    .map_err(PlatformWalletError::dispatched_source),
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
            ),
            "the resume must report its pre-dispatch rejection as an unknown original \
                 outcome: {resume_result:?}"
        );

        tokio::time::timeout(Duration::from_secs(30), broadcaster.reject_gate.wait())
            .await
            .expect("the initial rejection must be released after the resume exits");
        out_point
    };

    let (build_result, out_point) = tokio::join!(build, coordinator);
    assert!(
        matches!(
            build_result,
            Err(PlatformWalletError::TransactionBroadcast(_))
        ),
        "once the proven-predispatch resume releases its claim, the initial rejection can \
             restore the definite-rejection contract: {build_result:?}"
    );
    assert!(
        persistence.removed_outpoints().contains(&out_point),
        "the rejected Built row must be queued for deletion"
    );
    assert!(
        !wallet_manager
            .read()
            .await
            .get_wallet_and_info(&wallet_id)
            .expect("wallet present")
            .1
            .tracked_asset_locks
            .contains_key(&out_point),
        "the rejected Built row must be removed in memory"
    );
    assert!(
        manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .is_ok(),
        "cleanup must make the definitely rejected transaction's inputs reusable"
    );
    assert_eq!(
        broadcaster
            .dispatched()
            .iter()
            .map(|(_, sent)| *sent)
            .collect::<Vec<_>>(),
        vec![false, false],
        "both attempts must be proven pre-dispatch for cleanup to be safe"
    );
}

/// Once a resumed send is observable, cancelling the future cannot make
/// the original build's cleanup treat that transaction as never sent.
#[tokio::test]
async fn cancelling_after_an_observable_resume_send_keeps_cleanup_excluded() {
    let (wallet_manager, wallet_id, _generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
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

    let build = async {
        manager
            .create_funded_asset_lock_proof(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
    };
    let coordinator = async {
        tokio::time::timeout(Duration::from_secs(30), broadcaster.at_broadcast.wait())
            .await
            .expect("the build must reach its broadcast");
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
            .expect("the resume must reach the transport wait");

        let wallet_write = wallet_manager.write().await;
        tokio::time::timeout(Duration::from_secs(30), broadcaster.transport_gate.wait())
            .await
            .expect("the resume transport must be released");
        tokio::time::timeout(
            Duration::from_secs(30),
            broadcaster
                .resume_sent
                .as_ref()
                .expect("resume send gate")
                .wait(),
        )
        .await
        .expect("the resumed send must become observable");
        resume.abort();
        assert!(
            resume
                .await
                .expect_err("the resume must be cancelled")
                .is_cancelled(),
            "the resume must be aborted before it records Broadcast"
        );
        drop(wallet_write);
        tokio::time::timeout(Duration::from_secs(30), broadcaster.reject_gate.wait())
            .await
            .expect("the build rejection must be released");
        out_point
    };

    let (build_result, out_point) = tokio::join!(build, coordinator);
    assert!(
        matches!(
            build_result
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ),
        "a cancellation after an observable send is an unknown outcome; cleanup must not \
             report that rebuilding is safe: {build_result:?}"
    );
    assert!(
        persistence.removed_outpoints().is_empty(),
        "the possibly-live transaction must not be queued for deletion"
    );
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_and_info(&wallet_id)
            .expect("wallet present")
            .1
            .tracked_asset_locks
            .get(&out_point)
            .map(|lock| lock.status.clone()),
        Some(AssetLockStatus::Built),
        "the cancelled resume did not record Broadcast, so the sticky exclusion must keep \
             the Built row"
    );
    assert!(
        matches!(
            manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &signer,
                )
                .await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "the cleanup must not release inputs of a transaction whose send was observable"
    );
}

/// A proof read from durable local state is equally conclusive: cancelling
/// before the row can record it must keep cleanup from releasing its spend.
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
    let wallet_manager = Arc::clone(&manager.wallet_manager);
    let wallet_id = manager.wallet_id;

    let build = async {
        manager
            .create_funded_asset_lock_proof(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
    };
    let coordinator = async {
        tokio::time::timeout(Duration::from_secs(30), broadcaster.at_broadcast.wait())
            .await
            .expect("the build must reach its broadcast");
        let (out_point, transaction) = {
            let mut wm = wallet_manager.write().await;
            let (_, info) = wm
                .get_wallet_and_info_mut(&wallet_id)
                .expect("wallet present");
            let lock = info
                .tracked_asset_locks
                .values()
                .next()
                .expect("one tracked lock");
            let out_point = lock.out_point;
            let transaction = lock.transaction.clone();
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("BIP44 account 0")
                .transactions_mut()
                .remove(&transaction.txid());
            (out_point, transaction)
        };
        *persistence.record.lock().expect("observable record mutex") =
            Some(instant_send_record(transaction));

        let resume = tokio::spawn({
            let manager = Arc::clone(&manager);
            async move { manager.resume_asset_lock(&out_point, None).await }
        });
        tokio::time::timeout(
            Duration::from_secs(30),
            persistence.proof_observed.notified(),
        )
        .await
        .expect("the resume must validate the local proof");
        let wallet_write = wallet_manager.write().await;
        tokio::task::block_in_place(|| persistence.proof_gate.wait());
        resume.abort();
        assert!(
            resume
                .await
                .expect_err("the resume must be cancelled")
                .is_cancelled(),
            "the resume must be aborted before it records the proof"
        );
        drop(wallet_write);
        tokio::time::timeout(Duration::from_secs(30), broadcaster.reject_gate.wait())
            .await
            .expect("the build rejection must be released");
        out_point
    };

    let (build_result, out_point) = tokio::join!(build, coordinator);
    assert!(
        matches!(
            build_result
                .as_ref()
                .map_err(PlatformWalletError::dispatched_source),
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        ),
        "a cancellation after observing local finality is an unknown outcome; cleanup must \
             not report that rebuilding is safe: {build_result:?}"
    );
    assert!(
        persistence.removed_outpoints().is_empty(),
        "the locally-final transaction must not be queued for deletion"
    );
    assert_eq!(
        wallet_manager
            .read()
            .await
            .get_wallet_and_info(&wallet_id)
            .expect("wallet present")
            .1
            .tracked_asset_locks
            .get(&out_point)
            .map(|lock| lock.status.clone()),
        Some(AssetLockStatus::Built),
        "the cancelled resume did not record its proof, so the sticky exclusion must keep \
             the Built row"
    );
    assert!(
        matches!(
            manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &signer,
                )
                .await,
            Err(PlatformWalletError::AssetLockInsufficientFunds { available: 0, .. })
        ),
        "the cleanup must not release inputs spent by a locally-final transaction"
    );
}

/// A claim that has not crossed the side-effect boundary is an RAII hold.
///
/// `untrack_asset_lock` must refuse only while a resume is actually
/// inside its pre-dispatch window, and must remove the row the moment the
/// last releasable claim goes. Two claims are taken so the count itself is
/// pinned: releasing one of them must not be enough.
#[tokio::test]
async fn a_released_dispatch_claim_lets_the_cleanup_remove_the_row() {
    let (manager, signer, _persistence) =
        funded_asset_lock_manager(Arc::new(AlwaysMaybeSentBroadcaster)).await;

    // An ambiguous broadcast leaves the row tracked at `Built` — the
    // state every rejection cleanup and every resume starts from.
    let _ = manager
        .create_funded_asset_lock_proof(
            1_000_000,
            0,
            AssetLockFundingType::IdentityRegistration,
            0,
            &signer,
        )
        .await;
    let out_point = the_only_tracked_outpoint(&manager.wallet_manager, manager.wallet_id).await;

    let first = manager.claim_resume_dispatch(out_point);
    let second = manager.claim_resume_dispatch(out_point);
    assert!(
        manager
            .untrack_asset_lock(&out_point)
            .await
            .removed
            .is_empty(),
        "a claimed row must survive the cleanup"
    );

    drop(first);
    assert!(
        manager
            .untrack_asset_lock(&out_point)
            .await
            .removed
            .is_empty(),
        "one resume releasing its claim says nothing about the other: the \
             row must survive while any dispatch window is still open"
    );

    drop(second);
    assert!(
        manager
            .untrack_asset_lock(&out_point)
            .await
            .removed
            .contains(&out_point),
        "with the last claim gone the cleanup must be free again — a claim \
             that outlived its resume would fence these inputs for the rest of \
             the session"
    );
    let wm = manager.wallet_manager.read().await;
    let (_, info) = wm
        .get_wallet_and_info(&manager.wallet_id)
        .expect("wallet present");
    assert!(
        !info.tracked_asset_locks.contains_key(&out_point),
        "and the row itself is gone, not just reported as removed"
    );
}

#[tokio::test]
async fn should_wallet_drain_refuse_missing_durable_wallet_snapshot() {
    let (wallet_manager, wallet_id, generation, _) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        // Admitted backend (inline commit) with no restored wallet, so
        // the refusal below comes from the durable read, not preflight.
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
    assert!(matches!(
        manager.wallet_drain_operation_status([81; 16]).await,
        Err(PlatformWalletError::Persistence(message))
            if message.contains("wallet missing from durable snapshot")
    ));
    let operation = Arc::new(super::AssetLockOperationContext::new([81; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    assert!(matches!(
        manager.begin_wallet_drain(&operation).await,
        Err(PlatformWalletError::Persistence(message))
            if message.contains("wallet missing from durable snapshot")
    ));
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::Pending
    );
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
}

#[tokio::test]
async fn should_wallet_drain_release_only_the_last_matching_prebuild_registration() {
    let (wallet_manager, wallet_id, _, _) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (manager, _) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let operation = Arc::new(super::AssetLockOperationContext::new([82; 16]));
    let outer = manager.register_wallet_drain_operation(operation.clone());
    let inner = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let same_id = Arc::new(super::AssetLockOperationContext::new([82; 16]));
    let unrelated = manager.register_wallet_drain_operation(same_id.clone());
    drop(inner);
    assert_eq!(
        manager
            .wallet_drain_operation_status([82; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending,
        "another Arc or a nested worker cannot clear the owner's registration"
    );
    drop(outer);
    assert_eq!(
        manager
            .wallet_drain_operation_status([82; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::Pending,
        "the queued same-UUID contender must remain visible after the owner exits"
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
    assert_eq!(manager.broadcaster.calls(), 0);
}

#[tokio::test]
async fn should_wallet_drain_retry_after_prebuild_load_failure() {
    let (wallet_manager, wallet_id, _, _) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let operation = Arc::new(super::AssetLockOperationContext::new([83; 16]));
    persistence
        .fail_load
        .store(true, std::sync::atomic::Ordering::SeqCst);
    {
        let _registration = manager.register_wallet_drain_operation(operation.clone());
        assert!(matches!(
            manager.begin_wallet_drain(&operation).await,
            Err(PlatformWalletError::Persistence(_))
        ));
    }
    assert_eq!(
        operation.snapshot().state,
        super::AssetLockOperationState::Pending
    );
    persistence
        .fail_load
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        manager
            .wallet_drain_operation_status([83; 16])
            .await
            .unwrap()
            .state,
        super::AssetLockOperationState::NotSent
    );
    // Both a fresh context for the same UUID and a new explicit request
    // can proceed once durable loading works again.
    for id in [[83; 16], [84; 16]] {
        let retry = Arc::new(super::AssetLockOperationContext::new(id));
        let _registration = manager.register_wallet_drain_operation(retry.clone());
        assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
    }
    assert_eq!(manager.broadcaster.calls(), 0);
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
    let operation = Arc::new(super::AssetLockOperationContext::new([11; 16]));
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
            None,
        )
        .await
        .unwrap();
    let locks = manager.list_tracked_locks().await;
    let lock = locks
        .iter()
        .find(|lock| lock.out_point == outpoint)
        .unwrap();
    assert_eq!(lock.transaction.input.len(), 3);
    assert_eq!(
        lock.transaction.output.len(),
        1,
        "only the burn output, no change"
    );
    assert!(lock.transaction.output[0].script_pubkey.is_op_return());
    assert_eq!(lock.transaction.output[0].value, lock.amount);
    assert!(lock.amount < 2_400_000);
    assert_eq!(lock.operation_id, Some([11; 16]));
    assert!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst)
            >= 2
    );
    assert_eq!(operation.snapshot().out_point, Some(outpoint));
    // UUID replay resolves the existing lock, and a fresh UUID cannot
    // bypass pending state even if the host lost its local marker.
    let replay = Arc::new(super::AssetLockOperationContext::new([11; 16]));
    let _replay_registration = manager.register_wallet_drain_operation(replay.clone());
    assert_eq!(
        manager.begin_wallet_drain(&replay).await.unwrap(),
        Some(outpoint)
    );
    let second = Arc::new(super::AssetLockOperationContext::new([12; 16]));
    let _second_registration = manager.register_wallet_drain_operation(second.clone());
    assert!(manager.begin_wallet_drain(&second).await.is_err());
    assert_eq!(
        second.snapshot().state,
        super::AssetLockOperationState::NotSent
    );
    assert_eq!(manager.broadcaster.calls(), 1);
    // Generic consumption cannot manufacture a proof-gated drain result.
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
    let operation = super::AssetLockOperationContext::new([21; 16]);
    let (_, outpoint) = manager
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
            None,
        )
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
        let operation = super::AssetLockOperationContext::new([31; 16]);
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
                None,
            )
            .await;
        if count == 101 {
            assert!(matches!(
                result,
                Err(PlatformWalletError::AssetLockTooManyInputs {
                    count: 101,
                    max: 100,
                    resumed: false,
                })
            ));
            // Refused before it was tracked or sent: nothing left.
            assert_eq!(
                result.as_ref().unwrap_err().payment_delivery(),
                crate::PaymentDelivery::NotSent
            );
            assert_eq!(manager.broadcaster.calls(), 0);
            assert!(manager.list_tracked_locks().await.is_empty());
        } else {
            assert!(result.is_ok(), "{result:?}");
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

/// A wallet of `coins` coins of 1 000 000 duffs each, under an asset-lock
/// manager whose broadcaster counts and accepts every transaction.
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

/// Builds and broadcasts an identity-registration lock of exactly
/// `amount_duffs`, funded from the default asset-lock sources.
async fn broadcast_exact_registration_lock(
    manager: &AssetLockManager<CountingOkBroadcaster>,
    signer: &WalletSigner,
    amount_duffs: u64,
    operation_tag: u8,
) -> Result<(DerivationPath, OutPoint), PlatformWalletError> {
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

/// A fixed amount held only in small coins selects more inputs than an
/// asset lock may carry: the lock is refused before it is tracked or
/// broadcast, as an oversized drain is, and its inputs stay spendable.
#[tokio::test]
async fn should_refuse_a_fixed_amount_lock_over_100_inputs_before_dispatch() {
    // 100 coins of 1 000 000 duffs cover 100 000 000 only before the fee.
    let (manager, signer) = small_coin_asset_lock_manager(120).await;

    let result = broadcast_exact_registration_lock(&manager, &signer, 100_000_000, 32).await;

    assert!(
        matches!(
            result,
            Err(PlatformWalletError::AssetLockTooManyInputs {
                count,
                max: 100,
                resumed: false,
            }) if count > 100
        ),
        "{result:?}"
    );
    assert_eq!(manager.broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    // The refused build released its inputs: a smaller lock funds.
    let retry = broadcast_exact_registration_lock(&manager, &signer, 50_000_000, 33).await;
    assert!(retry.is_ok(), "{retry:?}");
    assert_eq!(manager.broadcaster.calls(), 1);
}

/// A refused build hands back the funding-key index it consumed. Refusing
/// more often than the pool holds generated addresses must neither leave
/// the funding type unable to build nor push the next lock past the
/// addresses seed-only discovery covers: it reuses the first index.
#[tokio::test]
async fn should_reuse_the_funding_index_after_repeated_input_cap_refusals() {
    let (manager, signer) = small_coin_asset_lock_manager(120).await;

    for tag in 40..48 {
        let result = broadcast_exact_registration_lock(&manager, &signer, 100_000_000, tag).await;
        assert!(
            matches!(
                result,
                Err(PlatformWalletError::AssetLockTooManyInputs { .. })
            ),
            "refusal {tag}: {result:?}"
        );
    }

    let retry = broadcast_exact_registration_lock(&manager, &signer, 50_000_000, 48).await;
    let (path, _) = retry.expect("a lock that fits funds after the refusals");
    assert_eq!(manager.broadcaster.calls(), 1);
    assert_eq!(
        path.into_iter().last(),
        Some(&ChildNumber::Normal(ChildIndex::ZERO)),
        "the lock reuses the funding index the refusals handed back"
    );
}

/// Handing back a refused build's index leaves every index a published
/// lock used untouched: the published index stays used (an invitation's
/// exported bearer key must never be reissued), and only the refused one
/// is reused.
#[tokio::test]
async fn should_hand_back_only_the_refused_funding_index() {
    let (manager, signer) = small_coin_asset_lock_manager(120).await;

    let (published, _) = broadcast_exact_registration_lock(&manager, &signer, 10_000_000, 60)
        .await
        .expect("a small lock funds from a few coins");
    // About 109 coins are left: 100 000 000 needs more than 100 of them.
    let refused = broadcast_exact_registration_lock(&manager, &signer, 100_000_000, 61).await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::AssetLockTooManyInputs { .. })
        ),
        "{refused:?}"
    );

    {
        let wm = manager.wallet_manager.read().await;
        let info = wm.get_wallet_info(&manager.wallet_id).expect("wallet");
        let account = info
            .core_wallet
            .accounts
            .identity_registration
            .as_ref()
            .expect("registration funding account");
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
        .expect("a lock that fits funds after the refusal");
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

/// A fixed amount that needs every one of 100 coins is exactly at the cap,
/// so it is built and broadcast.
#[tokio::test]
async fn should_broadcast_a_fixed_amount_lock_of_exactly_100_inputs() {
    // 99 coins hold 99 000 000 duffs, short of 98 000 000 plus a 100-input fee.
    let (manager, signer) = small_coin_asset_lock_manager(100).await;

    let result = broadcast_exact_registration_lock(&manager, &signer, 98_000_000, 50).await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(manager.broadcaster.calls(), 1);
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
    let (wallet_manager, wallet_id, _, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager.clone(),
        wallet_id,
        Arc::new(CountingOkBroadcaster::default()),
    );
    let signer = PausedDrainSigner {
        inner: signer,
        resume: Notify::new(),
    };
    let operation = Arc::new(super::AssetLockOperationContext::new([42; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let mut future = Box::pin(manager.broadcast_funded_asset_lock_with_operation(
        super::AssetLockBuildAmount::DrainAll {
            minimum_lock_duffs: Some(1),
        },
        &crate::ASSET_LOCK_FUNDING_SOURCES,
        0,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        0,
        &signer,
        Some(&operation),
        None,
    ));
    assert!(futures::poll!(&mut future).is_pending());
    let mut writer = Box::pin(wallet_manager.write());
    assert!(futures::poll!(&mut writer).is_pending());
    signer.resume.notify_one();
    // The queued writer blocks tracking, but cannot interrupt persistence.
    assert!(futures::poll!(&mut future).is_pending());
    let blocker = writer.await;
    let outpoint = operation
        .snapshot()
        .out_point
        .expect("checkpointed outpoint");
    {
        let stored = persistence.stored.lock().unwrap();
        assert!(
            stored
                .iter()
                .any(|cs| cs.asset_locks.as_ref().is_some_and(|locks| locks
                    .asset_locks
                    .get(&outpoint)
                    .is_some_and(|lock| lock.operation_id == Some([42; 16])))),
            "the first post-build suspension must have a durable recovery row"
        );
        assert!(
            stored
                .iter()
                .any(|cs| cs
                    .account_address_pools
                    .iter()
                    .any(|pool| pool.addresses.iter().any(|address| matches!(
                        address.state,
                        key_wallet::managed_account::address_pool::AddressState::Used
                    )))),
            "the burned funding key must be persisted too"
        );
    }
    assert_eq!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert_eq!(manager.broadcaster.calls(), 0);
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
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let retry = Arc::new(super::AssetLockOperationContext::new([42; 16]));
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
    let result = manager
        .resume_asset_lock(&outpoint, Some(Duration::ZERO))
        .await;
    assert!(
        !matches!(result, Err(PlatformWalletError::AssetLockNotTracked(_))),
        "{result:?}"
    );
    assert_eq!(
        manager.broadcaster.calls(),
        1,
        "resume dispatches the original checkpointed transaction"
    );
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
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(wallet_id, persistence.clone()),
        Arc::clone(&generation),
    );
    let operation = Arc::new(super::AssetLockOperationContext::new([41; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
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
            None,
        )
        .await;
    assert!(matches!(result, Err(PlatformWalletError::Persistence(_))));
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

    // Retry immediately with the same operation ID and all three original
    // inputs, including the second account family. No TTL sweep is needed.
    let retry = Arc::new(super::AssetLockOperationContext::new([41; 16]));
    let _registration = manager.register_wallet_drain_operation(retry.clone());
    assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
    manager
        .broadcast_funded_asset_lock_with_operation(
            super::AssetLockBuildAmount::DrainAll {
                minimum_lock_duffs: Some(1),
            },
            &crate::ASSET_LOCK_FUNDING_SOURCES,
            0,
            AssetLockFundingType::AssetLockShieldedAddressTopUp,
            0,
            &signer,
            Some(&retry),
            None,
        )
        .await
        .unwrap();
    assert_eq!(broadcaster.calls(), 1);
    let locks = manager.list_tracked_locks().await;
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].transaction.input.len(), 3);
    // The failed build consumed a key: successful retry must persist both
    // used indices rather than rolling the funding pool backwards.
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
    let (wallet_manager, wallet_id, _, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager.clone(),
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
    );
    let blocked_manager = Arc::new(Mutex::new(None));
    let blocker_slot = blocked_manager.clone();
    *persistence.before_remove.lock().unwrap() = Some(Box::new(move || {
        // Untracking is complete; delay only reservation cleanup.
        *blocker_slot.lock().unwrap() = Some(wallet_manager.clone().try_write_owned().unwrap());
    }));
    let operation = Arc::new(super::AssetLockOperationContext::new([43; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let mut future = Box::pin(manager.broadcast_funded_asset_lock_with_operation(
        super::AssetLockBuildAmount::DrainAll {
            minimum_lock_duffs: Some(1),
        },
        &crate::ASSET_LOCK_FUNDING_SOURCES,
        0,
        AssetLockFundingType::AssetLockShieldedAddressTopUp,
        0,
        &signer,
        Some(&operation),
        None,
    ));
    assert!(futures::poll!(&mut future).is_pending());
    assert_eq!(persistence.removed_outpoints().len(), 1);
    // The pool's flush and the row's; the removal is durable at its store
    // on this inline-committing backend, so it asks for no flush.
    assert_eq!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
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
    // Neither the same UUID nor another UUID is stranded by context_pending.
    for id in [[43; 16], [44; 16]] {
        let retry = Arc::new(super::AssetLockOperationContext::new(id));
        let _registration = manager.register_wallet_drain_operation(retry.clone());
        assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
    }
}

#[tokio::test]
async fn should_wallet_drain_definite_rejection_clear_only_after_durable_cleanup() {
    let (wallet_manager, wallet_id, _, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let (manager, persistence) = asset_lock_manager_over(
        wallet_manager,
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
    );
    let operation = Arc::new(super::AssetLockOperationContext::new([51; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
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
            None,
        )
        .await;
    assert!(matches!(
        result,
        Err(PlatformWalletError::TransactionBroadcast(_))
    ));
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(persistence.removed_outpoints().len(), 1);
    // The pool's flush and the row's; the removal is durable at its store
    // on this inline-committing backend, so it asks for no flush.
    assert_eq!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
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
    let second = Arc::new(super::AssetLockOperationContext::new([52; 16]));
    let _second_registration = manager.register_wallet_drain_operation(second.clone());
    assert_eq!(manager.begin_wallet_drain(&second).await.unwrap(), None);
}

#[tokio::test]
async fn should_release_rejected_drain_only_when_removal_committed() {
    for fail_remove_store in [false, true] {
        {
            let commits_inline = true;
            let (wallet_manager, wallet_id, generation, signer) =
                funded_wallet_manager(StandardAccountType::BIP44Account).await;
            let persistence = Arc::new(CapturingPersistence {
                commits_inline,
                fail_remove_store,
                fail_on_flush: Some(3),
                restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
                ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
            });
            let manager = AssetLockManager::new(
                Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
                wallet_manager,
                wallet_id,
                Arc::new(Notify::new()),
                Arc::new(AlwaysRejectedBroadcaster),
                WalletPersister::new(wallet_id, persistence.clone()),
                Arc::clone(&generation),
            );
            let operation = Arc::new(super::AssetLockOperationContext::new([53; 16]));
            let registration = manager.register_wallet_drain_operation(operation.clone());
            manager.begin_wallet_drain(&operation).await.unwrap();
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
                    None,
                )
                .await;
            let released = commits_inline && !fail_remove_store;
            assert_eq!(
                matches!(result, Err(PlatformWalletError::TransactionBroadcast(_))),
                released,
                "inline={commits_inline}, store failure={fail_remove_store}: {result:?}"
            );
            if !released {
                // The row may survive: the unknown outcome, not a
                // retry-safe persistence failure.
                assert!(
                    matches!(
                        result,
                        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
                    ),
                    "{result:?}"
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
                    let retry = Arc::new(super::AssetLockOperationContext::new(id));
                    let _registration = manager.register_wallet_drain_operation(retry.clone());
                    assert_eq!(manager.begin_wallet_drain(&retry).await.unwrap(), None);
                }
            } else {
                let other = Arc::new(super::AssetLockOperationContext::new([54; 16]));
                assert!(manager.begin_wallet_drain(&other).await.is_err());
            }
            // Test actual input selection too: clearing only the operation
            // snapshot would still leave the non-expiring spend fence.
            let rebuild = manager
                .build_asset_lock_transaction(
                    1_000_000,
                    0,
                    AssetLockFundingType::IdentityRegistration,
                    0,
                    &signer,
                )
                .await;
            assert_eq!(rebuild.is_ok(), released, "{rebuild:?}");
        }
    }
}

/// On the wallet-drain path the observer runs once, while the operation
/// is `Pending` with the reported outpoint and before the lock's row is
/// stored or the lock tracked. When that store then fails, the reported
/// lock is recovered through the same operation UUID, not by outpoint.
#[cfg(feature = "shielded")]
#[tokio::test]
async fn should_report_a_wallet_drain_lock_before_its_row_is_stored() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(CapturingPersistence {
        commits_inline: true,
        fail_lock_store: std::sync::atomic::AtomicBool::new(true),
        restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
        ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(wallet_id, persistence.clone()),
        Arc::clone(&generation),
    );
    let operation = Arc::new(super::AssetLockOperationContext::new([58; 16]));
    let registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();

    let seen = Mutex::new(Vec::new());
    let observer = |out_point: OutPoint| {
        let tracked = manager
            .wallet_manager
            .try_read()
            .expect("the build holds no wallet-manager lock while observing")
            .get_wallet_and_info(&manager.wallet_id)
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
    assert!(matches!(result, Err(PlatformWalletError::Persistence(_))));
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

    let retry = Arc::new(super::AssetLockOperationContext::new([58; 16]));
    let _registration = manager.register_wallet_drain_operation(retry.clone());
    persistence
        .fail_lock_store
        .store(false, std::sync::atomic::Ordering::SeqCst);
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
        let (wallet_manager, wallet_id, generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let persistence = Arc::new(CapturingPersistence {
            commits_inline: true,
            fail_lock_store: std::sync::atomic::AtomicBool::new(true),
            restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
            ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
        });
        let broadcaster = Arc::new(CountingOkBroadcaster::default());
        let manager = AssetLockManager::new(
            Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
            wallet_manager,
            wallet_id,
            Arc::new(Notify::new()),
            broadcaster.clone(),
            WalletPersister::new(wallet_id, persistence.clone()),
            Arc::clone(&generation),
        );
        let operation = Arc::new(super::AssetLockOperationContext::new([56; 16]));
        let registration = manager.register_wallet_drain_operation(operation.clone());
        manager.begin_wallet_drain(&operation).await.unwrap();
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
                None,
            )
            .await;
        assert!(matches!(result, Err(PlatformWalletError::Persistence(_))));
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
        let other = Arc::new(super::AssetLockOperationContext::new([57; 16]));
        let other_registration = manager.register_wallet_drain_operation(other.clone());
        assert!(manager.begin_wallet_drain(&other).await.is_err());
        drop(other_registration);
        // No ordinary spend or generic resume may race the unpublished row.
        assert!(manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::IdentityRegistration,
                0,
                &signer,
            )
            .await
            .is_err());
        assert!(matches!(
            manager
                .resume_asset_lock(&point, Some(Duration::ZERO))
                .await,
            Err(PlatformWalletError::AssetLockNotTracked(_))
        ));
        assert_eq!(broadcaster.calls(), 0);

        // A fresh caller/context for the same UUID finds the retained
        // original checkpoint. Another rollback must retain it again.
        let retry = Arc::new(super::AssetLockOperationContext::new([56; 16]));
        let _registration = manager.register_wallet_drain_operation(retry.clone());
        assert!(matches!(
            manager.begin_wallet_drain(&retry).await,
            Err(PlatformWalletError::Persistence(_))
        ));
        assert_eq!(persistence.failed_lock_stores.lock().unwrap().len(), 2);
        assert!(manager.list_tracked_locks().await.is_empty());
        persistence
            .fail_lock_store
            .store(false, std::sync::atomic::Ordering::SeqCst);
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
        assert_eq!(
            broadcaster.calls(),
            0,
            "checkpoint retry must not broadcast"
        );
        let _ = manager
            .resume_asset_lock(&point, Some(Duration::ZERO))
            .await;
        assert_eq!(
            broadcaster.calls(),
            1,
            "resume reuses the original fenced inputs"
        );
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
            1,
            "retry must not allocate a second funding key or rebuild"
        );
    }
}

#[tokio::test]
async fn should_wallet_drain_failed_row_flush_never_publish_resumable_lock() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(CapturingPersistence {
        fail_on_flush: Some(2),
        restore_stored_locks: std::sync::atomic::AtomicBool::new(true),
        ..CapturingPersistence::for_wallet(&wallet_manager, wallet_id)
    });
    let broadcaster = Arc::new(CountingOkBroadcaster::default());
    let manager = AssetLockManager::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        broadcaster.clone(),
        WalletPersister::new(wallet_id, persistence.clone()),
        Arc::clone(&generation),
    );
    let operation = Arc::new(super::AssetLockOperationContext::new([61; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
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
            None,
        )
        .await;
    assert!(matches!(result, Err(PlatformWalletError::Persistence(_))));
    assert_eq!(broadcaster.calls(), 0);
    assert!(manager.list_tracked_locks().await.is_empty());
    assert_eq!(
        persistence
            .flushes
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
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
    // On an inline-committing backend the row store already committed;
    // the failed flush notification only kept it unpublished. Explicit
    // retry re-establishes that exact row before tracking it.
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
        assert!(
            self.persistence
                .flushes
                .load(std::sync::atomic::Ordering::SeqCst)
                >= 2,
            "row and pool state must already be flushed at dispatch"
        );
        panic!("simulated panic after dispatch may have started")
    }
}

#[tokio::test]
async fn should_wallet_drain_panic_keep_exact_outpoint_and_pending_status() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let persistence = Arc::new(CapturingPersistence::for_wallet(&wallet_manager, wallet_id));
    let manager = Arc::new(AssetLockManager::new(
        Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap()),
        wallet_manager,
        wallet_id,
        Arc::new(Notify::new()),
        Arc::new(DrainPanicBroadcaster {
            persistence: persistence.clone(),
        }),
        WalletPersister::new(wallet_id, persistence),
        Arc::clone(&generation),
    ));
    let operation = Arc::new(super::AssetLockOperationContext::new([71; 16]));
    let _registration = manager.register_wallet_drain_operation(operation.clone());
    manager.begin_wallet_drain(&operation).await.unwrap();
    let task_manager = manager.clone();
    let task_operation = operation.clone();
    let task = tokio::spawn(async move {
        task_manager
            .broadcast_funded_asset_lock_with_operation(
                super::AssetLockBuildAmount::DrainAll {
                    minimum_lock_duffs: Some(1),
                },
                &crate::ASSET_LOCK_FUNDING_SOURCES,
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
                Some(&task_operation),
                None,
            )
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

/// The proof half runs after the lock's broadcast, so a failure inside it
/// goes through the funded-lock seam: here the proof wait finds the
/// InstantSend lock, and the proof check that follows fails to read the
/// record (`AssetLockProofWait`, `MaybeSent` on its own). The lock is
/// tracked and unconsumed, so the error names it as held. Without the
/// seam the error would be the bare `MaybeSent`.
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
        .expect("broadcast half should succeed");
    let transaction = {
        let wm = manager.wallet_manager.read().await;
        let (_, info) = wm.get_wallet_and_info(&manager.wallet_id).unwrap();
        info.tracked_asset_locks[&out_point].transaction.clone()
    };
    *persistence.record.lock().unwrap() = Some(TransactionRecord::new(
        transaction,
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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
        .expect_err("the proof check cannot read the record");

    assert!(
        matches!(
            error.dispatched_source(),
            PlatformWalletError::AssetLockProofWait(_)
        ),
        "{error:?}"
    );
    // A `MaybeSent` failure after the broadcast names no lock: the
    // tracked asset-lock list offers it.
    assert_eq!(
        error.payment_delivery(),
        crate::PaymentDelivery::MaybeSent,
        "{error:?}"
    );
    assert_eq!(error.held_asset_lock(), None);
    assert!(!error.is_retryable());
}

/// An asset lock from a wallet holding a 1,000 DASH masternode collateral
/// and a 5 DASH coin is funded from the 5 DASH coin: a lock only the
/// collateral could fund is refused, and draining the account locks the
/// spare coin alone.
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
    assert!(
        matches!(
            shortfall,
            Err(PlatformWalletError::AssetLockInsufficientFunds { .. })
        ),
        "a 6 DASH lock needs the collateral, got {shortfall:?}"
    );

    let (tx, _path, _token, _accounts) = manager
        .build_asset_lock_transaction_with_funding(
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
        .expect("draining the account locks the spare coin");
    let inputs: Vec<OutPoint> = tx.input.iter().map(|input| input.previous_output).collect();
    assert_eq!(
        inputs,
        vec![spare],
        "the drain must leave the collateral alone"
    );
}
