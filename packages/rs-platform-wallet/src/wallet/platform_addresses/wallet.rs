//! Platform address wallet for DIP-17 platform payment addresses.

use crate::{PlatformAddressBalanceEntry, PlatformAddressChangeSet, WalletResult};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex as SyncMutex, MutexGuard, PoisonError, RwLock as SyncRwLock, RwLockReadGuard,
    RwLockWriteGuard,
};

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
use key_wallet::PlatformP2PKHAddress;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

use crate::broadcaster::SpvBroadcaster;
use crate::error::PlatformWalletError;
use crate::outbox::record::Gate;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::ledger::{Registered, WalletLedger};
#[cfg(test)]
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId, WeakPlatformWallet};

use crate::wallet::persister::WalletPersister;

use super::p2pqkh::{
    P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressHash, P2pqkhDiscoveryControl,
};
use super::provider::PlatformPaymentAddressProvider;

use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};
use dash_sdk::platform::address_sync::AddressProvider;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::query_types::AddressInfos;

pub(crate) fn merge_platform_payment_candidate_addresses(
    derived_addresses: impl IntoIterator<Item = PlatformP2PKHAddress>,
    hydrated_addresses: impl IntoIterator<Item = PlatformP2PKHAddress>,
) -> BTreeSet<PlatformP2PKHAddress> {
    derived_addresses
        .into_iter()
        .chain(hydrated_addresses)
        .collect()
}

pub(crate) fn platform_payment_account_candidate_addresses(
    account: &ManagedPlatformAccount,
) -> BTreeSet<PlatformAddress> {
    merge_platform_payment_candidate_addresses(
        account
            .addresses
            .addresses()
            .values()
            .filter_map(|addr_info| PlatformP2PKHAddress::from_address(&addr_info.address).ok()),
        account.address_balances.keys().copied(),
    )
    .into_iter()
    .map(|p2pkh| PlatformAddress::P2pkh(p2pkh.to_bytes()))
    .collect()
}

/// Platform address wallet providing DIP-17 platform payment address functionality.
#[derive(Clone)]
pub struct PlatformAddressWallet {
    pub(crate) sdk: Arc<dash_sdk::Sdk>,
    #[cfg(test)]
    pub(crate) wallet_manager: Arc<RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
    pub(crate) wallet_id: WalletId,
    pub(crate) provider: Arc<RwLock<Option<PlatformPaymentAddressProvider>>>,
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    pub(crate) persister: WalletPersister,
    /// The wallet's `P2pqkh` addresses and their proven states. A lock of its own, taken last and
    /// never held across an `.await`: read it through [`Self::p2pqkh_book`] and write it through
    /// [`Self::p2pqkh_book_mut`]. The writer of proven states, the post-broadcast reconciliation,
    /// holds the `provider` write lock around its write, which orders it with the `P2pkh` writes.
    pub(crate) p2pqkh: Arc<SyncRwLock<P2pqkhAddressBook>>,
    /// The `P2pqkh` addresses whose proven state is in the book and did not reach the store: a
    /// write of it failed. Their rows go with the next write of proven states, which empties this
    /// when it succeeds. Read and written through [`Self::p2pqkh_unstored`], never held across an
    /// `.await`.
    pub(crate) p2pqkh_unstored: Arc<SyncMutex<BTreeSet<P2pqkhAddressHash>>>,
    /// What the searches for the wallet's `P2pqkh` addresses share
    /// (`PlatformAddressSyncManager::discover_p2pqkh_addresses`).
    pub(crate) p2pqkh_discovery: Arc<P2pqkhDiscoveryControl>,
    pub(crate) ledger: Arc<WalletLedger>,
    /// The wallet this is a part of, whose pending operations a spend is sent as.
    owner: WeakPlatformWallet,
}

/// A write of platform address state was not made: the wallet it was for
/// is no longer the one registered under its id, or is being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotRegistered;

impl PlatformAddressWallet {
    /// The Platform addresses of `owner`, whose session this is a part of.
    pub(crate) fn for_locks(
        asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
        owner: WeakPlatformWallet,
    ) -> Self {
        let core = &asset_locks.core;
        Self::new(
            Arc::clone(&core.sdk),
            Arc::clone(core.ledger()),
            Arc::clone(&asset_locks),
            asset_locks.persister.clone(),
            owner,
        )
    }

    /// The same addresses as a part of `owner`.
    #[cfg(test)]
    pub(crate) fn owned_by(self, owner: WeakPlatformWallet) -> Self {
        Self { owner, ..self }
    }

    /// The wallet this is a part of. It lives as long as a handle to it does, the manager's while
    /// the wallet is registered: with none left, nothing can be sent for it.
    pub(super) fn owner(&self) -> WalletResult<PlatformWallet> {
        self.owner.upgrade().ok_or_else(|| {
            PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
        })
    }

    fn new(
        sdk: Arc<dash_sdk::Sdk>,
        ledger: Arc<WalletLedger>,
        asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
        persister: WalletPersister,
        owner: WeakPlatformWallet,
    ) -> Self {
        Self {
            sdk,
            #[cfg(test)]
            wallet_manager: Arc::clone(ledger.registry()),
            wallet_id: ledger.wallet_id(),
            provider: Arc::new(RwLock::new(None)),
            asset_locks,
            persister,
            p2pqkh: Arc::new(SyncRwLock::new(P2pqkhAddressBook::default())),
            p2pqkh_unstored: Arc::new(SyncMutex::new(BTreeSet::new())),
            p2pqkh_discovery: Arc::default(),
            ledger,
            owner,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_unbound(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<key_wallet_manager::WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
        persister: WalletPersister,
    ) -> Self {
        Self::new(
            sdk,
            Arc::new(WalletLedger::unbound(wallet_manager, wallet_id)),
            asset_locks,
            persister,
            WeakPlatformWallet::default(),
        )
    }

    /// Keeps the wallet registered until the guard is dropped: a removal waits for it. `None` for
    /// a wallet bound to no registration.
    pub(super) async fn guard_registered(
        &self,
    ) -> Result<Option<OwnedRwLockReadGuard<()>>, NotRegistered> {
        // Before the manager's lock, as the lock ordering requires.
        let Some(registration) = self.ledger.registration() else {
            return Ok(None);
        };
        let guard = registration.payment_guard_owned().await;
        if !self.ledger.is_current().await {
            return Err(NotRegistered);
        }
        Ok(Some(guard))
    }

    /// Write to the store under `registered`, a guard of this wallet's own ledger: it proves the
    /// wallet is still the one registered under its id, and a removal waits for it, so the write
    /// cannot land in a replacement's rows. A guard of another registration is refused and
    /// nothing is written.
    pub(crate) fn store_registered<T>(
        &self,
        registered: &impl Registered,
        write: impl FnOnce(&WalletPersister) -> T,
    ) -> Result<T, NotRegistered> {
        if !self.ledger.owns(registered.state()) {
            return Err(NotRegistered);
        }
        Ok(write(&self.persister))
    }

    /// Refuse a spend from `addresses` while an operation of this wallet that was sent with an
    /// unknown outcome holds one of them: its stored bytes may still execute, with the nonce a
    /// new spend would sign. Called before the spend is signed.
    pub(crate) fn ensure_no_pending_spend<'a>(
        &self,
        addresses: impl IntoIterator<Item = &'a PlatformAddress>,
    ) -> Result<(), PlatformWalletError> {
        let gates: Vec<Gate> = addresses
            .into_iter()
            .map(|address| Gate::PlatformAddress(*address))
            .collect();
        Ok(self
            .asset_locks
            .core
            .outbox
            .ensure_gates_free(self.wallet_id, &gates)?)
    }

    pub(crate) fn p2pqkh_unstored(&self) -> MutexGuard<'_, BTreeSet<P2pqkhAddressHash>> {
        self.p2pqkh_unstored
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn await_storage_of(&self, hashes: impl IntoIterator<Item = P2pqkhAddressHash>) {
        self.p2pqkh_unstored().extend(hashes);
    }

    pub(crate) fn with_rows_awaiting_storage(
        &self,
        mut recorded: Vec<P2pqkhAddressEntry>,
    ) -> Vec<P2pqkhAddressEntry> {
        let awaiting = self.p2pqkh_unstored().clone();
        if awaiting.is_empty() {
            return recorded;
        }
        recorded.retain(|entry| entry.funds.is_some() || !awaiting.contains(&entry.hash));
        let carried: BTreeSet<P2pqkhAddressHash> =
            recorded.iter().map(|entry| entry.hash).collect();
        let rows = self.p2pqkh_book().entries(self.wallet_id);
        recorded.extend(
            rows.into_iter()
                .filter(|row| awaiting.contains(&row.hash) && !carried.contains(&row.hash)),
        );
        recorded
    }

    pub(crate) fn p2pqkh_book(&self) -> RwLockReadGuard<'_, P2pqkhAddressBook> {
        self.p2pqkh.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn p2pqkh_book_mut(&self) -> RwLockWriteGuard<'_, P2pqkhAddressBook> {
        self.p2pqkh.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) async fn candidate_address_set(
        &self,
        account_index: u32,
    ) -> WalletResult<BTreeSet<PlatformAddress>> {
        let info = self.ledger.read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {:?} not found in wallet manager",
                hex::encode(self.wallet_id)
            ))
        })?;

        let account = ChildIndex::new(account_index)
            .ok()
            .and_then(|index| {
                info.core_wallet
                    .platform_payment_managed_account_at_index(index)
            })
            .ok_or_else(|| {
                PlatformWalletError::AddressSync(format!(
                    "No platform payment account at index {}",
                    account_index
                ))
            })?;

        Ok(platform_payment_account_candidate_addresses(account))
    }

    /// Build (or rebuild) the unified address provider covering every
    /// platform payment account on the wallet.
    pub async fn initialize(&self) {
        match PlatformPaymentAddressProvider::from_wallets(Arc::clone(&self.ledger)).await {
            Ok(provider) => {
                let mut guard = self.provider.write().await;
                *guard = Some(provider);
            }
            Err(e) => {
                tracing::warn!(
                    "Failed to create platform address provider for wallet {}: {}",
                    hex::encode(self.wallet_id),
                    e
                );
            }
        }
    }

    /// Rebuild the provider from persisted state.
    // TODO(CMT-004): no direct regression test for balance hydration via
    // initialize_from_persisted; future refactor could silently regress
    // restart visibility.
    pub async fn initialize_from_persisted(
        &self,
        persisted: crate::PlatformAddressSyncStartState,
    ) -> WalletResult<()> {
        self.load_stored_state(None, persisted).await
    }

    pub(crate) fn try_lock_for_reload(
        &self,
    ) -> WalletResult<tokio::sync::RwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>>>
    {
        self.provider
            .try_write()
            .map_err(|_| PlatformWalletError::PlatformAddressStateBusy)
    }

    pub(crate) async fn take_persisted(
        &self,
        guard: tokio::sync::RwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>>,
        persisted: crate::PlatformAddressSyncStartState,
    ) -> WalletResult<()> {
        self.load_stored_state(Some(guard), persisted).await
    }

    async fn load_stored_state(
        &self,
        held: Option<tokio::sync::RwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>>>,
        persisted: crate::PlatformAddressSyncStartState,
    ) -> WalletResult<()> {
        // Hydrate `account.address_credit_balance` BEFORE constructing
        // the provider. `from_persisted` holds a read lock on
        // `wallet_manager` for its duration, and Tokio's `RwLock` has
        // no read→write upgrade — doing the write-lock dance first
        // keeps both paths simple and avoids exposing a new public
        // accessor on the provider.
        //
        // Required by spend paths that enumerate funded addresses
        // (e.g. `shielded_shield_from_account`): without this, after
        // a restart they read `available = 0` until the first BLAST
        // sync repopulates the in-memory map, even though SwiftData
        // reports a real balance to the UI.
        {
            let mut info = self.ledger.write().await?;
            for (account_index, account_state) in &persisted.per_account {
                if let Some(account) = ChildIndex::new(*account_index).ok().and_then(|index| {
                    info.core_wallet
                        .platform_payment_managed_account_at_index_mut(index)
                }) {
                    for (p2pkh, funds) in account_state.found() {
                        account.set_address_credit_balance(*p2pkh, funds.balance, None);
                    }
                }
            }
        }

        let stored_p2pqkh = persisted.p2pqkh;
        let provider = PlatformPaymentAddressProvider::from_persisted(
            Arc::clone(&self.ledger),
            persisted.per_account,
            persisted.sync_height,
            persisted.sync_timestamp,
            persisted.last_known_recent_block,
        )
        .await?;
        let mut guard = match held {
            Some(guard) => guard,
            None => self.provider.write().await,
        };
        let left_out = if self.persister.persists_p2pqkh_addresses() {
            self.p2pqkh_book_mut().restore_from(&stored_p2pqkh)
        } else {
            stored_p2pqkh.len()
        };
        if left_out > 0 {
            tracing::error!(
                wallet_id = %hex::encode(self.wallet_id),
                left_out,
                "stored P2PQKH addresses disagree with the ones the wallet holds, or the \
                 wallet's backend does not store such addresses; they were left out"
            );
        }
        *guard = Some(provider);
        Ok(())
    }

    /// Records the balances the wait of an address spend proved, at the block of that wait's
    /// proof ([`Self::reconcile_address_infos`]), and hands back what changed with what the
    /// wait established. `step` is the spend's transition.
    pub(super) async fn settle_address_spend(
        &self,
        step: WriteStep,
        waited: TypedWaitResult<AddressInfos>,
        context: &'static str,
    ) -> Written<PlatformAddressChangeSet> {
        let (address_infos, wait) = split_typed_wait(waited);
        let changed = self
            .reconcile_address_infos(&address_infos, wait.metadata.height, context)
            .await;
        Written {
            value: changed,
            evidence: WriteEvidence::waited(step, wait),
        }
    }

    /// Apply proof-attested Platform address balances after a transition. Resolve owned addresses
    /// through the persisted index mapping, falling back to live pools for newly derived addresses.
    /// Skip external recipients. A stale registration cannot write to the replacement wallet.
    ///
    /// Pass the proof's authenticated `metadata.height` as `as_of_height`. A newer absolute balance
    /// wins, with nonce breaking same-block ties. Sync ignores deltas at or below this height so it
    /// cannot replay a credit already included in the proof.
    ///
    /// The provider write guard covers the committed sync baseline, account balances and
    /// persistence, in provider → wallet manager lock order. Persistence failures are logged, not
    /// returned: Platform already accepted the transition and a later sync reconciles it.
    pub async fn reconcile_address_infos(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> crate::PlatformAddressChangeSet {
        self.reconcile_address_infos_with_persistence(address_infos, as_of_height, context)
            .await
            .0
    }

    pub(super) async fn reconcile_address_infos_with_persistence(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> (crate::PlatformAddressChangeSet, bool) {
        self.try_reconcile_address_infos(address_infos, as_of_height, context, &[])
            .await
            .unwrap_or_else(|NotRegistered| (crate::PlatformAddressChangeSet::default(), false))
    }

    pub(super) async fn try_reconcile_address_infos(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
        rewrite: &[P2pqkhAddressHash],
    ) -> Result<(crate::PlatformAddressChangeSet, bool), NotRegistered> {
        self.reconcile_storing(address_infos, as_of_height, context, rewrite, false)
            .await
    }

    /// [`Self::reconcile_address_infos_with_persistence`] whose `persisted`
    /// says more: that the write is on disk, made under the same locks as
    /// the plain store, so a fresher state is never written before it.
    ///
    /// The `P2pkh` rows the proof names are written as memory holds them,
    /// also when the proof changes nothing in memory: an earlier write of
    /// them may not have reached the disk.
    pub(crate) async fn reconcile_address_infos_durably(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> bool {
        self.reconcile_storing(address_infos, as_of_height, context, &[], true)
            .await
            .is_ok_and(|(_, persisted)| persisted)
    }

    /// [`Self::try_reconcile_address_infos`], storing durably when
    /// `durably` is set. A wallet with no provider to hold the balances has
    /// nothing written, which is then not taken for a durable write.
    async fn reconcile_storing(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
        rewrite: &[P2pqkhAddressHash],
        durably: bool,
    ) -> Result<(crate::PlatformAddressChangeSet, bool), NotRegistered> {
        if address_infos.is_empty() {
            return Ok((crate::PlatformAddressChangeSet::default(), true));
        }

        let mut guard = self.provider.write().await;
        let not_registered = || {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation refused: the wallet is no longer registered \
                 under its id; nothing was applied or stored"
            );
            NotRegistered
        };
        // A proof for a wallet that is no longer the registered one is not
        // recorded, whatever this handle's provider holds. Asked here, in
        // front of the returns below that find nothing to do: they answer
        // `persisted = true`, which a removed wallet must not get (a
        // funding would mark its asset lock consumed on it). The check
        // under the write lock further down still covers a removal between
        // here and the write.
        if !self.ledger.is_current().await {
            return Err(not_registered());
        }
        let Some(provider) = guard.as_mut() else {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation skipped: no platform-address \
                 provider for this wallet; local balances stay stale \
                 until the next platform-address sync"
            );
            return Ok((crate::PlatformAddressChangeSet::default(), !durably));
        };
        if provider.per_wallet_state(&self.wallet_id).is_none() {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation skipped: no platform-address \
                 provider state for this wallet; local balances stay \
                 stale until the next platform-address sync"
            );
            return Ok((crate::PlatformAddressChangeSet::default(), !durably));
        }

        let pool_indexes: BTreeMap<PlatformP2PKHAddress, (u32, u32)> = {
            let mut out = BTreeMap::new();
            if let Ok(info) = self.ledger.read().await {
                for account in info.core_wallet.all_platform_payment_managed_accounts() {
                    if account.key_class != ChildIndex::ZERO {
                        continue;
                    }
                    for (&index, addr_info) in account.addresses.addresses() {
                        if let Ok(p2pkh) = PlatformP2PKHAddress::from_address(&addr_info.address) {
                            out.entry(p2pkh).or_insert((account.account.get(), index));
                        }
                    }
                }
            }
            out
        };

        let Ok(mut state) = self.ledger.write().await else {
            return Err(not_registered());
        };
        let outcome = provider.commit_reconciliation(
            &self.wallet_id,
            address_infos,
            &pool_indexes,
            as_of_height,
        );
        let key_sources: BTreeMap<u32, key_wallet::KeySource> = outcome
            .entries
            .iter()
            .map(|e| e.account_index)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .filter_map(|account_index| {
                provider
                    .key_source(&self.wallet_id, account_index)
                    .map(|ks| (account_index, ks))
            })
            .collect();
        let p2pqkh = {
            let p2pqkh = self.p2pqkh_book_mut().apply_address_infos(
                self.wallet_id,
                address_infos,
                as_of_height,
            );
            let info = &mut *state;
            for entry in &outcome.entries {
                if let Some(account) = ChildIndex::new(entry.account_index).ok().and_then(|index| {
                    info.core_wallet
                        .platform_payment_managed_account_at_index_mut(index)
                }) {
                    account.set_address_credit_balance(
                        entry.address,
                        entry.funds.balance,
                        key_sources.get(&entry.account_index),
                    );
                }
            }
            p2pqkh
        };
        let state = state.downgrade();
        self.await_storage_of(rewrite.iter().copied());

        if outcome.resolved == 0 && p2pqkh.resolved == 0 && rewrite.is_empty() {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                proof_addresses = address_infos.len(),
                "Address reconciliation resolved none of the proof's \
                 addresses to a wallet-owned slot. Expected when every \
                 address belongs to a third party; otherwise local \
                 balances stay stale until the next platform-address sync"
            );
            return Ok((crate::PlatformAddressChangeSet::default(), true));
        }
        let stale_skipped = outcome.stale_skipped + p2pqkh.stale_skipped;
        let unchanged_skipped = outcome.unchanged_skipped + p2pqkh.unchanged_skipped;
        if stale_skipped > 0 || unchanged_skipped > 0 {
            tracing::debug!(
                wallet_id = ?self.wallet_id,
                context,
                stale_skipped,
                unchanged_skipped,
                "Address reconciliation dropped entries superseded by (or \
                 identical to) the committed sync seed"
            );
        }
        let mut p2pqkh_entries = self.with_rows_awaiting_storage(p2pqkh.entries);
        let mut entries = outcome.entries;
        if durably {
            // The same for the `P2pqkh` rows the proof names, as the book holds them.
            let carried: BTreeSet<P2pqkhAddressHash> =
                p2pqkh_entries.iter().map(|entry| entry.hash).collect();
            let rows = self.p2pqkh_book().entries(self.wallet_id);
            p2pqkh_entries.extend(rows.into_iter().filter(|row| {
                row.funds.is_some()
                    && !carried.contains(&row.hash)
                    && address_infos.contains_key(&PlatformAddress::P2pqkh(row.hash))
            }));
        }
        if durably {
            // Memory may be ahead of the disk: an earlier write of these rows, by this proof or
            // by a sync pass, may not have reached it, and then nothing is changed here. So the
            // rows the proof names are written as memory holds them now, changed or not.
            let carried: BTreeSet<PlatformP2PKHAddress> =
                entries.iter().map(|entry| entry.address).collect();
            entries.extend(
                provider
                    .rows_held(&self.wallet_id, address_infos, as_of_height)
                    .into_iter()
                    .filter(|row| !carried.contains(&row.address)),
            );
        }
        if entries.is_empty() && p2pqkh_entries.is_empty() {
            return Ok((crate::PlatformAddressChangeSet::default(), true));
        }

        // Persist BEFORE releasing the provider lock, mirroring
        // `sync_balances`. Both writers persisting inside the same
        // critical section totally orders the stores with the lock: a
        // sync pass (or another reconciliation) that commits a fresher
        // seed after us also persists after us, so an older row can
        // never overwrite a fresher one on disk. Persistence callbacks
        // must not re-enter wallet APIs (the pre-existing contract —
        // stores already run under the wallet-manager write lock
        // elsewhere).
        let cs = crate::PlatformAddressChangeSet {
            addresses: entries,
            p2pqkh_addresses: p2pqkh_entries,
            ..Default::default()
        };
        let Ok(stored) = self.store_registered(&state, |persister| {
            if durably {
                persister.store(cs.clone().into())
            } else {
                persister.store_or_owe(cs.clone().into())
            }
        }) else {
            return Err(not_registered());
        };
        let persisted = match stored {
            Ok(()) => {
                let mut unstored = self.p2pqkh_unstored();
                for entry in &cs.p2pqkh_addresses {
                    unstored.remove(&entry.hash);
                }
                true
            }
            Err(e) => {
                tracing::error!(
                    context,
                    error = %e,
                    "Failed to persist platform-address reconciliation; \
                     in-memory balances are updated but durable rows stay stale \
                     until the next platform-address sync. The P2PQKH rows are \
                     written again with the next write of proven states"
                );
                self.await_storage_of(cs.p2pqkh_addresses.iter().map(|entry| entry.hash));
                false
            }
        };
        drop(state);
        drop(guard);
        Ok((cs, persisted))
    }

    /// Get the network from the SDK.
    pub fn network(&self) -> key_wallet::Network {
        self.sdk.network
    }

    /// The per-input minimum credit amount enforced by the chain for address-funds transitions,
    /// read from the wallet's **current** platform version
    /// (`platform_version.dpp.state_transitions.address_funds.min_input_amount`).
    pub fn min_input_amount(&self) -> Credits {
        self.sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount
    }

    /// The per-output minimum credit amount enforced by the chain for address-funds transitions,
    /// read from the wallet's **current** platform version
    /// (`platform_version.dpp.state_transitions.address_funds.min_output_amount`).
    pub fn min_output_amount(&self) -> Credits {
        self.sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount
    }

    /// Wallet id this `PlatformAddressWallet` operates on. Exposed so FFI callers that build a
    /// `MnemonicResolverCoreSigner` on demand can thread the wallet id through to the resolver
    /// callback. Mirrors [`AssetLockManager::wallet_id`].
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// Rebuild the provider so it covers a newly added account.
    pub async fn add_provider(&self, _account_index: u32) -> WalletResult<()> {
        self.initialize().await;
        Ok(())
    }

    pub(crate) async fn apply_sync_state(
        &self,
        height: Option<u64>,
        timestamp: Option<u64>,
        last_known_recent_block: Option<u64>,
    ) {
        if height.is_none() && timestamp.is_none() && last_known_recent_block.is_none() {
            return;
        }
        let h = height.unwrap_or(0);
        let t = timestamp.unwrap_or(0);
        let r = last_known_recent_block.unwrap_or(0);
        let mut guard = self.provider.write().await;
        if let Some(provider) = guard.as_mut() {
            provider.set_stored_sync_state(h, t, r);
        }
    }

    /// Restore sync state from externally persisted values (e.g., SwiftData).
    pub async fn restore_sync_state(
        &self,
        sync_height: u64,
        sync_timestamp: u64,
        last_known_recent_block: u64,
    ) {
        self.apply_sync_state(
            Some(sync_height),
            Some(sync_timestamp),
            Some(last_known_recent_block),
        )
        .await;
    }

    /// Make the next [`sync_balances`](Self::sync_balances) scan every address again, keeping the
    /// balances held until it corrects them.
    ///
    /// Stores the zeroed position first, with the balances held: a pass stores only what differs
    /// from memory, so it would leave a held balance that is wrong in the store alone. Waits for a
    /// pass in flight.
    pub(crate) async fn restart_scan(&self) -> WalletResult<()> {
        let mut provider = self.provider.write().await;
        let state = self.ledger.read().await?;
        let restart = PlatformAddressChangeSet {
            addresses: provider
                .iter()
                .flat_map(|provider| provider.current_balances())
                .map(
                    |((wallet_id, account_index, address_index), address, funds)| {
                        PlatformAddressBalanceEntry {
                            wallet_id,
                            account_index,
                            address_index,
                            address,
                            funds,
                        }
                    },
                )
                .collect(),
            sync_height: Some(0),
            sync_timestamp: Some(0),
            last_known_recent_block: Some(0),
            ..Default::default()
        };
        self.store_registered(&state, |persister| {
            persister
                .store(restart.into())
                .map_err(PlatformWalletError::from_store_failure)
        })
        .map_err(|NotRegistered| {
            PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
        })??;
        if let Some(provider) = provider.as_mut() {
            provider.set_stored_sync_state(0, 0, 0);
        }
        Ok(())
    }

    /// Reset the platform-address sync watermark and drop every cached balance for this wallet,
    /// forcing a full trunk/branch/compact rescan on the next `sync_balances`.
    ///
    /// Clears BOTH in-memory balance
    /// stores a resume would otherwise read from:
    ///   * the provider's incremental seed (`found`) + watermark — what
    ///     makes a resync "fast" (see
    ///     [`PlatformPaymentAddressProvider::reset_sync_state`]);
    ///   * each `ManagedPlatformAccount`'s `address_balances` map — what
    ///     [`addresses_with_balances`](Self::addresses_with_balances) /
    ///     `total_credits` and the transfer/withdraw spend paths read.
    ///     Without this the UI/spend paths would keep reporting stale
    ///     balances until the next full sync re-zeroed them via the
    ///     absent diff.
    ///
    /// The proven states of the wallet's `P2pqkh` addresses go with them;
    /// the addresses and their used markers stay.
    ///
    /// The store is reset first
    /// ([`PlatformWalletPersistence::reset_platform_address_state`](crate::changeset::PlatformWalletPersistence::reset_platform_address_state)),
    /// in one step that happens whole or not at all, and memory is cleared only when it did. So a
    /// reset that returns `Ok` is in the store and in memory, and a wallet opened again does not
    /// come back with what the reset dropped; one that returns an error reset neither.
    ///
    /// A backend that keeps the trait's default does nothing in that step. The FFI callbacks carry
    /// no reset, so for a host that stores through them this clears what Rust holds and the host
    /// clears its own rows after it returns; until it has, a restart
    /// reloads them.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::PersisterStore`] when the store refused the reset, with the backend's
    /// own error kind: no part of the reset was applied or kept for later, and nothing was cleared
    /// in memory, so the call can be made again, and a transient failure says it is worth making
    /// again. A change the store refused earlier is written first, so it may be stored even then.
    ///
    /// Does NOT route through [`apply_sync_state`] — that helper's all-None early-return guard is
    /// meant for persisted-state replay and is irrelevant here. The wallet-manager write is nested
    /// INSIDE the provider write (provider → wallet-manager, the same order
    /// `reconcile_address_infos` uses) so the store's reset and the two clears are atomic with
    /// respect to a concurrent sync or reconciliation.
    ///
    /// [`PlatformWalletError::WalletNotFound`] when the wallet is no longer the one registered
    /// under its id. Nothing is reset then: the store's rows and the managed accounts under the id
    /// would be those of another registration.
    ///
    /// A search for the wallet's `P2pqkh` addresses
    /// (`PlatformAddressSyncManager::discover_p2pqkh_addresses`) that runs is ended first, as
    /// `SyncClosed`, and so is every one started before the reset returns: none of them writes
    /// after the reset. [`PlatformWalletError::PlatformAddressStateBusy`] when the search that
    /// runs did not end within half a minute. Nothing is reset then and the call can be made
    /// again.
    pub async fn reset_sync_state(&self) -> WalletResult<()> {
        // Hold the provider write lock across the store's reset, the
        // managed-account balance clear AND the provider reset, so the
        // whole reset is atomic. A sync pass holds this lock from before
        // it reads the balances it is compared with until it has stored
        // its rows, and a reconciliation holds it around its commit and
        // its store. So each of them has either stored everything it will
        // store before the reset begins, or begins after the reset with
        // memory cleared: none can write a balance from before the reset
        // after it, and none can repopulate what was just cleared. The
        // wallet-manager write is nested INSIDE the provider write — the
        // same provider → wallet-manager lock order
        // `reconcile_address_infos` uses — so the paths can't deadlock.
        // Stores run under both locks elsewhere too
        // (`reconcile_address_infos_with_persistence`).
        //
        // A search for the wallet's `P2pqkh` addresses derives, stores and runs passes of
        // its own over several steps. It and the reset exclude each other for as long as
        // either runs: the reset ends the search and takes its place before it takes the
        // locks below.
        let _no_search = self.hold_p2pqkh_discoveries_for_a_reset().await?;
        let mut guard = self.provider.write().await;
        let mut state = self.ledger.write().await?;
        self.store_registered(&state, |persister| persister.reset_platform_address_state())
            .map_err(|NotRegistered| {
                PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
            })?
            .map_err(PlatformWalletError::from_store_failure)?;
        for account in state
            .core_wallet
            .all_platform_payment_managed_accounts_mut()
        {
            account.clear_balances();
        }
        let used: BTreeSet<P2pqkhAddressHash> = {
            let mut book = self.p2pqkh_book_mut();
            book.clear_funds();
            let used = book.records().filter(|record| record.used);
            used.map(|record| record.hash).collect()
        };
        self.p2pqkh_unstored().retain(|hash| used.contains(hash));
        drop(state);
        if let Some(provider) = guard.as_mut() {
            provider.reset_sync_state();
        }
        Ok(())
    }

    pub(crate) fn provider_for_diagnostics(
        &self,
    ) -> Arc<RwLock<Option<super::provider::PlatformPaymentAddressProvider>>> {
        Arc::clone(&self.provider)
    }
}

impl PlatformAddressWallet {
    /// The next unused address of `account` for clear (transparent) Platform funds: what a host
    /// shows to be paid on Platform, or passes as the destination of an unshield.
    pub async fn next_unused_clear_funds_address(
        &self,
        account: u32,
    ) -> WalletResult<PlatformAddress> {
        let account = ChildIndex::new(account)
            .map_err(|e| PlatformWalletError::InvalidParameter(format!("account: {e}")))?;
        self.next_unused_receive_address(PlatformPaymentAccountKey {
            account,
            key_class: ChildIndex::ZERO,
        })
        .await
    }

    /// Get the next unused platform payment receive address from the HD address pool for the given
    /// account key. Generates a new address if the pool is exhausted, maintaining the gap limit.
    ///
    /// DIP-17 derivation: `m/9'/coin_type'/17'/account'/key_class'/index`
    /// - `account_key.account` selects the HD account
    /// - `account_key.key_class` selects the key purpose (0 = clear funds)
    ///
    /// The address is derived from the wallet's public key material via dashcore's
    /// `AddressPool::next_unused` — no seed access or caller-side derivation needed.
    pub async fn next_unused_receive_address(
        &self,
        account_key: PlatformPaymentAccountKey,
    ) -> WalletResult<PlatformAddress> {
        let mut state = self.ledger.write().await.map_err(|_| {
            PlatformWalletError::WalletNotFound(format!(
                "Wallet {:?} not found",
                hex::encode(self.wallet_id)
            ))
        })?;
        let (wallet, info) = state.wallet_mut_and_info_mut();

        let managed_account = info
            .core_wallet
            .platform_payment_managed_account_at_index_mut(account_key.account)
            .ok_or_else(|| {
                PlatformWalletError::AddressSync(format!(
                    "No platform payment account at index {}",
                    account_key.account
                ))
            })?;

        let key_source = {
            let xpub = wallet
                .accounts
                .platform_payment_accounts
                .get(&account_key)
                .map(|acct| acct.account_xpub)
                .ok_or_else(|| {
                    PlatformWalletError::AddressSync(format!(
                        "No platform payment account key for {:?}",
                        account_key
                    ))
                })?;
            key_wallet::KeySource::Public(xpub)
        };

        let address = managed_account
            .addresses
            .next_unused(&key_source)
            .map_err(|e| PlatformWalletError::AddressSync(e.to_string()))?;

        PlatformAddress::try_from(address).map_err(|e| {
            PlatformWalletError::AddressSync(format!("Failed to convert to PlatformAddress: {e}"))
        })
    }

    /// Get all platform addresses with their cached balances.
    pub async fn addresses_with_balances(&self) -> Vec<(PlatformAddress, Credits)> {
        let Ok(info) = self.ledger.read().await else {
            return Vec::new();
        };
        info.core_wallet
            .first_platform_payment_managed_account()
            .map(|account| {
                account
                    .address_balances
                    .iter()
                    .map(|(p2pkh, &bal)| (PlatformAddress::P2pkh(p2pkh.to_bytes()), bal))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Current incremental-sync watermark (`last_known_recent_block`)
    /// from the unified platform-address provider.
    pub async fn sync_watermark(&self) -> Option<u64> {
        let guard = self.provider.read().await;
        let raw = guard.as_ref().map(|p| p.last_known_recent_block())?;
        (raw > 0).then_some(raw)
    }

    /// Get total platform credits across all addresses.
    ///
    /// Both sums are read under one hold of the wallet-manager lock, which a transition's
    /// reconciliation writes both under, so a transfer between the wallet's own addresses of the
    /// two kinds that the wallet made is never counted on both sides.
    pub async fn total_credits(&self) -> Credits {
        let state = self.ledger.read().await;
        let p2pkh = state
            .as_ref()
            .ok()
            .and_then(|info| info.core_wallet.first_platform_payment_managed_account())
            .map(|account| account.total_credit_balance())
            .unwrap_or(0);
        p2pkh.saturating_add(self.p2pqkh_balance().proven)
    }
}

impl std::fmt::Debug for PlatformAddressWallet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformAddressWallet")
            .field("network", &self.sdk.network)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{merge_platform_payment_candidate_addresses, PlatformAddressWallet};
    use crate::wallet::core::WalletGeneration;
    use key_wallet::PlatformP2PKHAddress;

    #[test]
    fn candidate_union_keeps_hydrated_balance_only_address_and_deduplicates_overlap() {
        let derived_only = PlatformP2PKHAddress::new([1; 20]);
        let present_in_both = PlatformP2PKHAddress::new([2; 20]);
        let hydrated_balance_only = PlatformP2PKHAddress::new([3; 20]);

        let merged = merge_platform_payment_candidate_addresses(
            [derived_only, present_in_both],
            [present_in_both, hydrated_balance_only],
        );

        assert_eq!(
            merged,
            std::collections::BTreeSet::from([
                derived_only,
                present_in_both,
                hydrated_balance_only,
            ])
        );
    }

    fn build_test_wallet() -> PlatformAddressWallet {
        use crate::broadcaster::SpvBroadcaster;
        use crate::events::PlatformEventManager;
        use crate::spv::SpvRuntime;
        use crate::wallet::asset_lock::manager::AssetLockManager;
        use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
        use std::sync::Arc;
        use tokio::sync::{Notify, RwLock};

        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
        let wallet_manager = Arc::new(RwLock::new(key_wallet_manager::WalletManager::new(
            sdk.network,
        )));
        let persister = WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence));
        let event_manager = Arc::new(PlatformEventManager::new(Vec::new()));
        let spv = Arc::new(SpvRuntime::new(Arc::clone(&wallet_manager), event_manager));
        let broadcaster = Arc::new(SpvBroadcaster::new(spv));
        let asset_locks = Arc::new(AssetLockManager::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            [0u8; 32],
            Arc::new(Notify::new()),
            broadcaster,
            persister.clone(),
            // No wallet is registered under this id; nothing builds here.
            Arc::new(WalletGeneration::new()),
        ));
        PlatformAddressWallet::new_unbound(sdk, wallet_manager, [0u8; 32], asset_locks, persister)
    }

    #[test]
    fn min_input_amount_matches_sdk_version_constant() {
        let wallet = build_test_wallet();
        let expected = wallet
            .sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount;
        assert_eq!(wallet.min_input_amount(), expected);
    }

    #[test]
    fn min_output_amount_matches_sdk_version_constant() {
        let wallet = build_test_wallet();
        let expected = wallet
            .sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount;
        assert_eq!(wallet.min_output_amount(), expected);
    }
}
