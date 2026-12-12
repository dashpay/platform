//! Platform address wallet for DIP-17 platform payment addresses.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex as SyncMutex, MutexGuard, PoisonError, RwLock as SyncRwLock, RwLockReadGuard,
    RwLockWriteGuard,
};

use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use key_wallet::account::account_collection::PlatformPaymentAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
use key_wallet::{KeySource, Network, PlatformP2PKHAddress};
use key_wallet_manager::WalletManager;
use tokio::sync::{RwLock, RwLockWriteGuard as AsyncRwLockWriteGuard};

use super::p2pqkh::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressHash};
use super::provider::PlatformPaymentAddressProvider;
use crate::broadcaster::SpvBroadcaster;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::core::WalletGeneration;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::{PlatformAddressChangeSet, PlatformAddressSyncStartState};

/// Merge transient derived addresses with persisted, hydrated balance keys into a deterministic set.
pub(crate) fn merge_platform_payment_candidate_addresses(
    derived_addresses: impl IntoIterator<Item = PlatformP2PKHAddress>,
    hydrated_addresses: impl IntoIterator<Item = PlatformP2PKHAddress>,
) -> BTreeSet<PlatformP2PKHAddress> {
    derived_addresses
        .into_iter()
        .chain(hydrated_addresses)
        .collect()
}

/// Union of an account's derived pool and hydrated `address_balances` keys as [`PlatformAddress`]es.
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
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(crate) wallet_id: WalletId,
    /// Single provider covering every platform payment account on the wallet; serialized under its
    /// write lock (always taken BEFORE `wallet_manager`).
    pub(crate) provider: Arc<RwLock<Option<PlatformPaymentAddressProvider>>>,
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    pub(crate) persister: WalletPersister,
    /// Wallet `P2pqkh` address book; leaf lock never held across `.await`.
    pub(crate) p2pqkh: Arc<SyncRwLock<P2pqkhAddressBook>>,
    /// `P2pqkh` address hashes whose proven state missed the store and must ride the next write.
    pub(crate) p2pqkh_unstored: Arc<SyncMutex<BTreeSet<P2pqkhAddressHash>>>,
    /// Wallet generation this handle is bound to (`None` for unbound test handles).
    registration: Option<Arc<WalletGeneration>>,
}

/// Returned when a write is refused because the wallet is no longer registered under its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotRegistered;

impl PlatformAddressWallet {
    /// Create a new `PlatformAddressWallet` without initializing the provider.
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
        persister: WalletPersister,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        Self {
            sdk,
            wallet_manager,
            wallet_id,
            provider: Arc::new(RwLock::new(None)),
            asset_locks,
            persister,
            p2pqkh: Arc::new(SyncRwLock::new(P2pqkhAddressBook::default())),
            p2pqkh_unstored: Arc::new(SyncMutex::new(BTreeSet::new())),
            registration: Some(generation),
        }
    }

    /// Test constructor unbound to any wallet registration.
    #[cfg(test)]
    pub(crate) fn new_unbound(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
        persister: WalletPersister,
    ) -> Self {
        let mut wallet = Self::new(
            sdk,
            wallet_manager,
            wallet_id,
            asset_locks,
            persister,
            Arc::new(WalletGeneration::new()),
        );
        wallet.registration = None;
        wallet
    }

    /// Whether `wm` still holds this handle's exact wallet generation under `self.wallet_id`.
    pub(crate) fn is_registered(&self, wm: &WalletManager<PlatformWalletInfo>) -> bool {
        self.registration.as_ref().is_none_or(|registration| {
            wm.get_wallet_info(&self.wallet_id)
                .is_some_and(|info| Arc::ptr_eq(&info.generation, registration))
        })
    }

    /// Sole persistence gate for this module: runs `write` under the caller's held `wm` lock only
    /// when `self.is_registered(wm)` holds, ordering stores against wallet removal.
    pub(crate) fn store_registered<T>(
        &self,
        wm: &WalletManager<PlatformWalletInfo>,
        write: impl FnOnce(&WalletPersister) -> T,
    ) -> Result<T, NotRegistered> {
        if !self.is_registered(wm) {
            return Err(NotRegistered);
        }
        Ok(write(&self.persister))
    }

    pub(crate) fn p2pqkh_unstored(&self) -> MutexGuard<'_, BTreeSet<P2pqkhAddressHash>> {
        lock_unpoisoned(&self.p2pqkh_unstored)
    }

    pub(crate) fn await_storage_of(&self, hashes: impl IntoIterator<Item = P2pqkhAddressHash>) {
        self.p2pqkh_unstored().extend(hashes);
    }

    /// Combine `recorded` with full rows for any `P2pqkh` address still awaiting storage
    /// (replacing marker-only entries for awaiting hashes so their proven state is not dropped).
    pub(crate) fn with_rows_awaiting_storage(
        &self,
        mut recorded: Vec<P2pqkhAddressEntry>,
    ) -> Vec<P2pqkhAddressEntry> {
        let awaiting = self.p2pqkh_unstored().clone();
        if awaiting.is_empty() {
            return recorded;
        }
        recorded.retain(|entry| entry.funds.is_some() || !awaiting.contains(&entry.hash));
        let carried: BTreeSet<P2pqkhAddressHash> = recorded.iter().map(|e| e.hash).collect();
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

    /// Candidate P2PKH address set for `account_index` (derived pool union hydrated balances).
    /// Releases the wallet-manager lock before returning.
    pub(crate) async fn candidate_address_set(
        &self,
        account_index: u32,
    ) -> Result<BTreeSet<PlatformAddress>, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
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

    /// Build (or rebuild) the unified address provider covering every platform payment account.
    pub async fn initialize(&self) {
        match PlatformPaymentAddressProvider::from_wallets(
            Arc::clone(&self.wallet_manager),
            [self.wallet_id],
        )
        .await
        {
            Ok(mut provider) => {
                provider.bind_to(self.registration.clone());
                *self.provider.write().await = Some(provider);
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

    /// Rebuild the provider from persisted state and hydrate in-memory managed account balances.
    pub async fn initialize_from_persisted(
        &self,
        persisted: PlatformAddressSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        self.load_stored_state(None, persisted).await
    }

    /// Non-blocking provider write lock for a reload; fails with `PlatformAddressStateBusy` if held.
    pub(crate) fn try_lock_for_reload(
        &self,
    ) -> Result<
        AsyncRwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>>,
        PlatformWalletError,
    > {
        self.provider
            .try_write()
            .map_err(|_| PlatformWalletError::PlatformAddressStateBusy)
    }

    /// Install `persisted` read under an already-held provider write lock.
    pub(crate) async fn take_persisted(
        &self,
        guard: AsyncRwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>>,
        persisted: PlatformAddressSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        self.load_stored_state(Some(guard), persisted).await
    }

    async fn load_stored_state(
        &self,
        held: Option<AsyncRwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>>>,
        persisted: PlatformAddressSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        {
            let mut wm = self.wallet_manager.write().await;
            if !self.is_registered(&wm) {
                return Err(PlatformWalletError::WalletNotFound(hex::encode(
                    self.wallet_id,
                )));
            }
            if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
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
        }

        let stored_p2pqkh = persisted.p2pqkh;
        let per_wallet = BTreeMap::from([(self.wallet_id, persisted.per_account)]);
        let mut provider = PlatformPaymentAddressProvider::from_persisted(
            Arc::clone(&self.wallet_manager),
            per_wallet,
            persisted.sync_height,
            persisted.sync_timestamp,
            persisted.last_known_recent_block,
        )
        .await?;
        provider.bind_to(self.registration.clone());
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

    /// Reconcile proof-attested `address_infos` pinned at `as_of_height`: updates provider seed,
    /// managed accounts, `P2pqkh` book, and persists under the provider -> wallet-manager lock order.
    pub async fn reconcile_address_infos(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> PlatformAddressChangeSet {
        self.reconcile_address_infos_with_persistence(address_infos, as_of_height, context)
            .await
            .0
    }

    /// Like [`Self::reconcile_address_infos`], also returning whether the proof was durably recorded
    /// (`false` if persistence failed or the wallet is no longer registered).
    pub(super) async fn reconcile_address_infos_with_persistence(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> (PlatformAddressChangeSet, bool) {
        self.try_reconcile_address_infos(address_infos, as_of_height, context, &[])
            .await
            .unwrap_or_else(|NotRegistered| (PlatformAddressChangeSet::default(), false))
    }

    /// Reconciliation core that distinguishes `NotRegistered` from a store failure and optionally
    /// forces `rewrite` of named `P2pqkh` rows.
    pub(super) async fn try_reconcile_address_infos(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
        rewrite: &[P2pqkhAddressHash],
    ) -> Result<(PlatformAddressChangeSet, bool), NotRegistered> {
        if address_infos.is_empty() {
            return Ok((PlatformAddressChangeSet::default(), true));
        }

        let mut guard = self.provider.write().await;
        let not_registered = || {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation refused: wallet is no longer registered"
            );
            NotRegistered
        };
        if !self.is_registered(&*self.wallet_manager.read().await) {
            return Err(not_registered());
        }
        let Some(provider) = guard.as_mut() else {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation skipped: no platform-address provider"
            );
            return Ok((PlatformAddressChangeSet::default(), true));
        };
        if provider.per_wallet_state(&self.wallet_id).is_none() {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation skipped: no provider state for wallet"
            );
            return Ok((PlatformAddressChangeSet::default(), true));
        }

        // Collect live-pool fallback indexes before taking the write lock.
        let pool_indexes: BTreeMap<PlatformP2PKHAddress, (u32, u32)> = {
            let wm = self.wallet_manager.read().await;
            let mut out = BTreeMap::new();
            if let Some(info) = wm.get_wallet_info(&self.wallet_id) {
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

        // Acquire wallet-manager write lock BEFORE mutating the provider seed so dropping the
        // future while waiting leaves neither seed nor managed accounts half-written.
        let mut wm = self.wallet_manager.write().await;
        if !self.is_registered(&wm) {
            return Err(not_registered());
        }
        let outcome = provider.commit_reconciliation(
            &self.wallet_id,
            address_infos,
            &pool_indexes,
            as_of_height,
        );
        let key_sources: BTreeMap<u32, KeySource> = outcome
            .entries
            .iter()
            .map(|e| e.account_index)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|idx| {
                provider
                    .key_source(&self.wallet_id, idx)
                    .map(|ks| (idx, ks))
            })
            .collect();
        let p2pqkh = {
            let p2pqkh = self.p2pqkh_book_mut().apply_address_infos(
                self.wallet_id,
                address_infos,
                as_of_height,
            );
            if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
                for entry in &outcome.entries {
                    if let Some(account) =
                        ChildIndex::new(entry.account_index).ok().and_then(|index| {
                            info.core_wallet
                                .platform_payment_managed_account_at_index_mut(index)
                        })
                    {
                        account.set_address_credit_balance(
                            entry.address,
                            entry.funds.balance,
                            key_sources.get(&entry.account_index),
                        );
                    }
                }
            }
            p2pqkh
        };
        let wm = wm.downgrade();
        self.await_storage_of(rewrite.iter().copied());

        if outcome.resolved == 0 && p2pqkh.resolved == 0 && rewrite.is_empty() {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                proof_addresses = address_infos.len(),
                "Address reconciliation resolved no wallet-owned slot"
            );
            return Ok((PlatformAddressChangeSet::default(), true));
        }
        let stale_skipped = outcome.stale_skipped + p2pqkh.stale_skipped;
        let unchanged_skipped = outcome.unchanged_skipped + p2pqkh.unchanged_skipped;
        if stale_skipped > 0 || unchanged_skipped > 0 {
            tracing::debug!(
                wallet_id = ?self.wallet_id,
                context,
                stale_skipped,
                unchanged_skipped,
                "Address reconciliation dropped stale or unchanged entries"
            );
        }
        let p2pqkh_entries = self.with_rows_awaiting_storage(p2pqkh.entries);
        if outcome.entries.is_empty() && p2pqkh_entries.is_empty() {
            return Ok((PlatformAddressChangeSet::default(), true));
        }

        let cs = PlatformAddressChangeSet {
            addresses: outcome.entries,
            p2pqkh_addresses: p2pqkh_entries,
            ..Default::default()
        };
        let Ok(stored) = self.store_registered(&wm, |persister| persister.store(cs.clone().into()))
        else {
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
                    "Failed to persist platform-address reconciliation"
                );
                self.await_storage_of(cs.p2pqkh_addresses.iter().map(|entry| entry.hash));
                false
            }
        };
        drop(wm);
        drop(guard);
        Ok((cs, persisted))
    }

    pub fn network(&self) -> Network {
        self.sdk.network
    }

    /// Protocol per-input minimum credit amount from the SDK's active platform version.
    pub fn min_input_amount(&self) -> Credits {
        self.sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount
    }

    /// Protocol per-output minimum credit amount from the SDK's active platform version.
    pub fn min_output_amount(&self) -> Credits {
        self.sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount
    }

    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// Rebuild the provider so it covers a newly added account.
    pub async fn add_provider(&self, _account_index: u32) -> Result<(), PlatformWalletError> {
        self.initialize().await;
        Ok(())
    }

    /// Apply a stored/replayed sync cursor to the provider (all-`None` is a no-op; partial `Some`
    /// defaults missing components to `0`).
    pub(crate) async fn apply_sync_state(
        &self,
        height: Option<u64>,
        timestamp: Option<u64>,
        last_known_recent_block: Option<u64>,
    ) {
        if height.is_none() && timestamp.is_none() && last_known_recent_block.is_none() {
            return;
        }
        let mut guard = self.provider.write().await;
        if let Some(provider) = guard.as_mut() {
            provider.set_stored_sync_state(
                height.unwrap_or(0),
                timestamp.unwrap_or(0),
                last_known_recent_block.unwrap_or(0),
            );
        }
    }

    /// Restore incremental-sync cursor from externally persisted values.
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

    /// Atomically reset the store's platform-address state and clear all cached in-memory balances
    /// and sync watermarks (retaining `P2pqkh` addresses and used markers).
    pub async fn reset_sync_state(&self) -> Result<(), PlatformWalletError> {
        let mut guard = self.provider.write().await;
        let removed = || PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id));
        let mut wm = self.wallet_manager.write().await;
        self.store_registered(&wm, |persister| persister.reset_platform_address_state())
            .map_err(|NotRegistered| removed())?
            .map_err(PlatformWalletError::from_unstaged_store_failure)?;
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            for account in info.core_wallet.all_platform_payment_managed_accounts_mut() {
                account.clear_balances();
            }
        }
        let used: BTreeSet<P2pqkhAddressHash> = {
            let mut book = self.p2pqkh_book_mut();
            book.clear_funds();
            book.records()
                .filter(|record| record.used)
                .map(|record| record.hash)
                .collect()
        };
        self.p2pqkh_unstored().retain(|hash| used.contains(hash));
        drop(wm);
        if let Some(provider) = guard.as_mut() {
            provider.reset_sync_state();
        }
        Ok(())
    }

    pub(crate) fn provider_for_diagnostics(
        &self,
    ) -> Arc<RwLock<Option<PlatformPaymentAddressProvider>>> {
        Arc::clone(&self.provider)
    }

    /// Get the next unused DIP-17 receive address for `account_key`, extending the gap pool if needed.
    pub async fn next_unused_receive_address(
        &self,
        account_key: PlatformPaymentAccountKey,
    ) -> Result<PlatformAddress, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let (wallet, info) = wm
            .get_wallet_mut_and_info_mut(&self.wallet_id)
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(format!(
                    "Wallet {:?} not found",
                    hex::encode(self.wallet_id)
                ))
            })?;
        let managed_account = info
            .core_wallet
            .platform_payment_managed_account_at_index_mut(account_key.account)
            .ok_or_else(|| {
                PlatformWalletError::AddressSync(format!(
                    "No platform payment account at index {}",
                    account_key.account
                ))
            })?;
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
        let address = managed_account
            .addresses
            .next_unused(&KeySource::Public(xpub))
            .map_err(|e| PlatformWalletError::AddressSync(e.to_string()))?;
        PlatformAddress::try_from(address).map_err(|e| {
            PlatformWalletError::AddressSync(format!("Failed to convert to PlatformAddress: {e}"))
        })
    }

    /// Cached `P2pkh` addresses and balances for the first platform payment account.
    pub async fn addresses_with_balances(&self) -> Vec<(PlatformAddress, Credits)> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.core_wallet.first_platform_payment_managed_account())
            .map(|account| {
                account
                    .address_balances
                    .iter()
                    .map(|(p2pkh, &bal)| (PlatformAddress::P2pkh(p2pkh.to_bytes()), bal))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Current `last_known_recent_block` watermark (`None` when uninitialized or zero).
    pub async fn sync_watermark(&self) -> Option<u64> {
        let guard = self.provider.read().await;
        let raw = guard.as_ref().map(|p| p.last_known_recent_block())?;
        (raw > 0).then_some(raw)
    }

    /// Total cached credits across the first platform payment account's `P2pkh` addresses and all
    /// proven `P2pqkh` addresses, read under one hold of the wallet-manager lock.
    pub async fn total_credits(&self) -> Credits {
        let wm = self.wallet_manager.read().await;
        let p2pkh = wm
            .get_wallet_info(&self.wallet_id)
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
    use std::collections::BTreeSet;

    use super::merge_platform_payment_candidate_addresses;
    use crate::wallet::platform_addresses::test_harness::{build_short_circuit_wallet, p2pkh_raw};

    #[test]
    fn candidate_union_keeps_hydrated_balance_only_address_and_deduplicates_overlap() {
        let (a, b, c) = (p2pkh_raw(1), p2pkh_raw(2), p2pkh_raw(3));
        assert_eq!(
            merge_platform_payment_candidate_addresses([a, b], [b, c]),
            BTreeSet::from([a, b, c])
        );
    }

    #[test]
    fn min_input_and_output_amounts_match_sdk_version_constants() {
        let wallet = build_short_circuit_wallet();
        let af = &wallet.sdk.version().dpp.state_transitions.address_funds;
        assert_eq!(wallet.min_input_amount(), af.min_input_amount);
        assert_eq!(wallet.min_output_amount(), af.min_output_amount);
    }
}
