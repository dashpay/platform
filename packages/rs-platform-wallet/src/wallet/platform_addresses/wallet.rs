//! Platform address wallet for DIP-17 platform payment addresses.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex as SyncMutex, MutexGuard, PoisonError, RwLock as SyncRwLock, RwLockReadGuard,
    RwLockWriteGuard,
};

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
use key_wallet::PlatformP2PKHAddress;
use tokio::sync::RwLock;

use crate::broadcaster::SpvBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::wallet::core::{HeldPaymentGate, WalletGeneration};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use key_wallet_manager::WalletManager;

use crate::wallet::persister::WalletPersister;

use super::p2pqkh::{P2pqkhAddressBook, P2pqkhAddressEntry, P2pqkhAddressHash};
use super::provider::PlatformPaymentAddressProvider;

use dash_sdk::query_types::AddressInfos;

/// Merge transient derived addresses with persisted, hydrated balance keys.
///
/// A `BTreeSet` deduplicates addresses present in both sources and gives every
/// payment-address operation the same deterministic post-relaunch candidate
/// set.
pub(crate) fn merge_platform_payment_candidate_addresses(
    derived_addresses: impl IntoIterator<Item = PlatformP2PKHAddress>,
    hydrated_addresses: impl IntoIterator<Item = PlatformP2PKHAddress>,
) -> BTreeSet<PlatformP2PKHAddress> {
    derived_addresses
        .into_iter()
        .chain(hydrated_addresses)
        .collect()
}

/// One platform payment account's candidate addresses: its transient derived
/// pool (`addresses.addresses`) united with its hydrated `address_balances`
/// keys, as [`PlatformAddress`]es. Nothing is derived and no balance is read.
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
    /// The shared wallet manager lock for all mutable wallet state.
    pub(crate) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Identifies which wallet within the manager this sub-wallet operates on.
    pub(crate) wallet_id: WalletId,
    /// Single provider covering every platform payment account on the
    /// wallet. `None` until [`initialize`] runs so that no-account
    /// wallets don't allocate empty state. Both sync and the
    /// post-broadcast reconciliation seam
    /// ([`reconcile_address_infos`](Self::reconcile_address_infos))
    /// take the `write` lock across their whole apply sequence, which
    /// is what serializes them against each other.
    pub(crate) provider: Arc<RwLock<Option<PlatformPaymentAddressProvider>>>,
    /// Shared asset-lock manager. Threaded in so the orchestrated
    /// `fund_from_asset_lock` path can drive
    /// build → IS-or-CL wait → consume on the same tracked locks
    /// every other sub-wallet sees. Cloned `Arc`, not owned.
    pub(crate) asset_locks: Arc<AssetLockManager<SpvBroadcaster>>,
    /// Per-wallet persistence handle for queuing changesets.
    pub(crate) persister: WalletPersister,
    /// The wallet's `P2pqkh` addresses and their proven states. A lock of
    /// its own, taken last and never held across an `.await`: read it
    /// through [`Self::p2pqkh_book`] and write it through
    /// [`Self::p2pqkh_book_mut`]. The writer of proven states, the
    /// post-broadcast reconciliation, holds the `provider` write lock
    /// around its write, which orders it with the `P2pkh` writes.
    pub(crate) p2pqkh: Arc<SyncRwLock<P2pqkhAddressBook>>,
    /// The `P2pqkh` addresses whose proven state is in the book and did not
    /// reach the store: a write of it failed. Their rows go with the next
    /// write of proven states, which empties this when it succeeds. Read
    /// and written through [`Self::p2pqkh_unstored`], never held across an
    /// `.await`.
    pub(crate) p2pqkh_unstored: Arc<SyncMutex<BTreeSet<P2pqkhAddressHash>>>,
    /// The registration of the wallet this handle was built for: its
    /// generation. Every write of platform address state, in memory and
    /// to the store, is made for that registration only (see
    /// [`Self::is_registered`] and [`Self::enter_gate`]). `None` only for
    /// a handle built without a registered wallet, as unit tests build
    /// them.
    registration: Option<Arc<WalletGeneration>>,
}

/// A write of platform address state was not made: the wallet it was for
/// is no longer the one registered under its id, or is being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotRegistered;

impl PlatformAddressWallet {
    /// Create a new PlatformAddressWallet without initializing the provider.
    ///
    /// Call [`initialize`] afterwards to build the unified provider.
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

    /// [`Self::new`] for a test that builds the handle without registering
    /// a wallet: its writes are bound to no registration.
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

    /// Whether the wallet `wm` holds under this handle's id is the
    /// registration the handle was built for. A handle can outlive its
    /// wallet: a sync pass keeps one across its network requests, and the
    /// wallet can be removed, and registered again under the same id,
    /// meanwhile. A write made by id would then land in the other
    /// registration, so every writer asks this first, under the
    /// wallet-manager lock it writes under.
    pub(crate) fn is_registered(&self, wm: &WalletManager<PlatformWalletInfo>) -> bool {
        self.registration.as_ref().is_none_or(|registration| {
            wm.get_wallet_info(&self.wallet_id)
                .is_some_and(|info| Arc::ptr_eq(&info.generation, registration))
        })
    }

    /// Enters the wallet's lifecycle gate for a write of platform address
    /// state that ends in the store, so that a removal of the wallet waits
    /// for the write instead of running between its check and its store.
    ///
    /// `held` is the caller's proof that it holds the gate already (a
    /// payment operation takes it before it sends): nothing is taken then,
    /// provided the proof is of this wallet's gate. A proof of another
    /// wallet's gate proves nothing here and is treated as none.
    /// Otherwise the gate is entered WITHOUT waiting, since the caller
    /// holds the provider lock, which payment operations take after the
    /// gate ([`WalletGeneration::try_payment_guard`]). When a removal
    /// holds the gate or waits for it, the write is refused.
    pub(crate) fn enter_gate(
        &self,
        held: Option<&HeldPaymentGate<'_>>,
    ) -> Result<Option<tokio::sync::RwLockReadGuard<'_, ()>>, NotRegistered> {
        let Some(registration) = &self.registration else {
            return Ok(None);
        };
        if held.is_some_and(|held| held.is_of(registration)) {
            return Ok(None);
        }
        registration
            .try_payment_guard()
            .map(Some)
            .ok_or(NotRegistered)
    }

    /// The `P2pqkh` addresses whose proven state awaits storage. See
    /// [`Self::p2pqkh_book`] for the poison flag.
    pub(crate) fn p2pqkh_unstored(&self) -> MutexGuard<'_, BTreeSet<P2pqkhAddressHash>> {
        self.p2pqkh_unstored
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Has the rows of `hashes` written with the next write of proven
    /// states, whether or not that write changes them.
    pub(crate) fn await_storage_of(&self, hashes: impl IntoIterator<Item = P2pqkhAddressHash>) {
        self.p2pqkh_unstored().extend(hashes);
    }

    /// Publishes `entries`, states of this wallet's `P2pkh` addresses that
    /// each carry the height they are attested at: the seed takes the ones
    /// that are not older than what it holds
    /// ([`PlatformPaymentAddressProvider::commit_entries`]), and the
    /// managed account of every address an entry was given for is then
    /// written from the seed.
    ///
    /// This is the one step by which a balance that comes with its height
    /// reaches the wallet: from a transition's proof, from a replayed
    /// changeset and from a stored state loaded while the wallet runs.
    /// Seed and account are written together, under the provider write
    /// lock and the wallet-manager write lock the caller holds (it passes
    /// both), so no such writer can leave the managed account ahead of the
    /// seed a sync pass is compared with.
    ///
    /// The account is written from the seed, the winning state, also for
    /// an entry the seed did not take because it already held that state
    /// or a later one. A sync pass's callbacks write the managed account
    /// while the pass runs, without the height rule, so the account can
    /// have fallen behind the seed; a writer that names the address puts
    /// it right. An address the seed holds nothing of (an entry dropped
    /// for an index conflict) is not written: there is no state to give
    /// it.
    ///
    /// A sync pass is the one writer that does not come through here yet.
    pub(crate) fn publish_balances(
        &self,
        provider: &mut PlatformPaymentAddressProvider,
        wm: &mut WalletManager<PlatformWalletInfo>,
        entries: Vec<crate::PlatformAddressBalanceEntry>,
    ) -> Result<super::provider::ReconciliationOutcome, NotRegistered> {
        if !self.is_registered(wm) {
            return Err(NotRegistered);
        }
        // An entry of an account the wallet has no managed account for is
        // not taken: the seed would hold a balance nothing can spend, and
        // would count it as held from then on. (A wallet the manager does
        // not hold at all has no accounts to ask; its entries are taken
        // into the seed as before.)
        let mut entries = entries;
        if let Some(info) = wm.get_wallet_info(&self.wallet_id) {
            entries.retain(|entry| {
                let has_account = ChildIndex::new(entry.account_index)
                    .ok()
                    .is_some_and(|index| {
                        info.core_wallet
                            .platform_payment_managed_account_at_index(index)
                            .is_some()
                    });
                if !has_account {
                    tracing::warn!(
                        wallet_id = %hex::encode(self.wallet_id),
                        account_index = entry.account_index,
                        address = %entry.address,
                        "a platform address balance was not taken: the wallet has no \
                         managed account for it"
                    );
                }
                has_account
            });
        }
        let named: BTreeSet<(u32, PlatformP2PKHAddress)> = entries
            .iter()
            .map(|entry| (entry.account_index, entry.address))
            .collect();
        let outcome = provider.commit_entries(&self.wallet_id, entries);
        // The per-account key source drives gap-limit extension when a
        // previously unfunded address (e.g. a change output) becomes funded.
        let key_sources: BTreeMap<u32, key_wallet::KeySource> = named
            .iter()
            .map(|(account_index, _)| *account_index)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter_map(|account_index| {
                provider
                    .key_source(&self.wallet_id, account_index)
                    .map(|ks| (account_index, ks))
            })
            .collect();
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            for (account_index, address) in named {
                let Some(balance) = provider.seed_balance(&self.wallet_id, account_index, &address)
                else {
                    continue;
                };
                if let Some(account) = ChildIndex::new(account_index).ok().and_then(|index| {
                    info.core_wallet
                        .platform_payment_managed_account_at_index_mut(index)
                }) {
                    account.set_address_credit_balance(
                        address,
                        balance,
                        key_sources.get(&account_index),
                    );
                }
            }
        }
        Ok(outcome)
    }

    /// Takes the provider write lock for a replay
    /// ([`PlatformWallet::apply`](crate::wallet::PlatformWallet::apply)),
    /// which has to hold it before it takes the wallet-manager lock: the
    /// order every writer of platform address balances takes the two in.
    /// A sync pass holds this lock while it runs, so a replay waits for
    /// one.
    pub(crate) async fn lock_provider_for_replay(
        &self,
    ) -> tokio::sync::RwLockWriteGuard<'_, Option<PlatformPaymentAddressProvider>> {
        self.provider.write().await
    }

    /// Takes the platform address part of a replayed changeset: its
    /// `P2pkh` balances, its `P2pqkh` entries and its sync cursor, under
    /// the provider lock the caller took with
    /// [`Self::lock_provider_for_replay`] and the wallet-manager write
    /// lock it applies the rest of the changeset under (`wm`).
    ///
    /// So the whole changeset is applied under one hold of the
    /// wallet-manager lock, with no point to wait at: a replay that is
    /// dropped has applied all of it or none, and a reader that takes the
    /// wallet-manager lock (`total_credits`) sees both sides of a
    /// transfer between the wallet's two kinds of addresses, or neither.
    /// The cursor moves last: a wallet resumed from a replayed cursor must
    /// already hold the addresses it is to keep watching.
    ///
    /// The balances are published by the height rule
    /// ([`Self::publish_balances`]): an entry older than what the wallet
    /// holds is not taken, so a replay of an old changeset does not roll a
    /// balance back. The cursor moves forward only. An entry of an account
    /// the provider keeps no seed for, and every entry of a wallet without
    /// a provider, is written to the managed account alone, as a replay
    /// always did: there is no seed to disagree with it.
    ///
    /// Nothing is taken, and [`NotRegistered`] is returned, when the wallet
    /// is no longer the one registered under its id.
    pub(crate) fn publish_replayed(
        &self,
        provider: &mut Option<PlatformPaymentAddressProvider>,
        wm: &mut WalletManager<PlatformWalletInfo>,
        entries: Vec<crate::PlatformAddressBalanceEntry>,
        p2pqkh_entries: &[P2pqkhAddressEntry],
        cursor: Option<(Option<u64>, Option<u64>, Option<u64>)>,
    ) -> Result<(), NotRegistered> {
        if !self.is_registered(wm) {
            return Err(NotRegistered);
        }
        self.apply_p2pqkh_entries(p2pqkh_entries);
        let (tracked, untracked): (Vec<_>, Vec<_>) = entries.into_iter().partition(|entry| {
            provider.as_ref().is_some_and(|provider| {
                provider.tracks_account(&self.wallet_id, entry.account_index)
            })
        });
        if let Some(provider) = provider.as_mut() {
            self.publish_balances(provider, wm, tracked)?;
        }
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            for entry in untracked {
                if let Some(account) = ChildIndex::new(entry.account_index).ok().and_then(|index| {
                    info.core_wallet
                        .platform_payment_managed_account_at_index_mut(index)
                }) {
                    account.set_address_credit_balance(entry.address, entry.funds.balance, None);
                }
            }
        }
        if let (Some(provider), Some((height, timestamp, last_known_recent_block))) =
            (provider.as_mut(), cursor)
        {
            provider.raise_stored_sync_state(height, timestamp, last_known_recent_block);
        }
        Ok(())
    }

    /// The wallet's `P2pqkh` address book, for reading. A panic while the
    /// book was held leaves it as the last completed write made it, so the
    /// poison flag is not a reason to stop reading it.
    pub(crate) fn p2pqkh_book(&self) -> RwLockReadGuard<'_, P2pqkhAddressBook> {
        self.p2pqkh.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// The wallet's `P2pqkh` address book, for writing. See
    /// [`Self::p2pqkh_book`] for the poison flag.
    pub(crate) fn p2pqkh_book_mut(&self) -> RwLockWriteGuard<'_, P2pqkhAddressBook> {
        self.p2pqkh.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Enumerate the candidate address SET for `account_index`: the union of
    /// the account's transient derived pool (`addresses.addresses`) and the
    /// hydrated `address_balances` map.
    ///
    /// The union is what lets input selection survive a fresh relaunch — the
    /// derived pool is empty until a platform sync repopulates it, while
    /// `address_balances` is hydrated synchronously on wallet load from the
    /// persisted `platform_addresses` rows (the same source Platform Balance
    /// reads). Enumerating only the pool made selection find no candidates and
    /// fail right after launch even though the balances were on disk and
    /// on-chain.
    ///
    /// Balances are NOT read here — every caller re-reads the authoritative
    /// on-chain balance via `AddressInfo::fetch_many`, keeping the submit gate
    /// and the spend path in lockstep and immune to a stale/zero cache. The
    /// wallet-manager read lock is released before returning so a concurrent
    /// sync/reconcile is never blocked behind a caller's proof round-trip.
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

    /// Build (or rebuild) the unified address provider covering every
    /// platform payment account on the wallet.
    ///
    /// Safe to call multiple times — later invocations re-scan the
    /// current account set from the wallet manager, picking up any
    /// accounts added since the last call. Sync state (watermark,
    /// `found`, `known_balances`) is **not** preserved across a
    /// rebuild; callers that need to preserve it should use
    /// [`restore_sync_state`] on the fresh provider.
    pub async fn initialize(&self) {
        match PlatformPaymentAddressProvider::from_wallets(
            Arc::clone(&self.wallet_manager),
            [self.wallet_id],
        )
        .await
        {
            Ok(mut provider) => {
                provider.bind_to(self.registration.clone());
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

    /// Takes a stored state into the wallet.
    ///
    /// **On a wallet without a provider** (startup, registration, when a
    /// persister returned a non-empty
    /// [`PlatformAddressSyncStartState`](crate::PlatformAddressSyncStartState))
    /// the provider is built from it — delegates to
    /// [`PlatformPaymentAddressProvider::from_persisted`] so xpubs,
    /// `found`, and `absent` are restored verbatim while `addresses`
    /// and `pending` are rebuilt from the live `AddressPool`.
    ///
    /// **On a wallet that is running** the provider is kept, and the
    /// stored rows are published into it by the height rule
    /// (`publish_balances`): a row the wallet holds a later state
    /// of changes nothing, in the seed or in the managed account, and the
    /// sync cursor moves forward only. So loading a state stored before
    /// the wallet's last payment does not bring the balance from before
    /// that payment back. One limit: an address the wallet has since seen
    /// proven absent, or forgot in a reset, is held without a height, so
    /// an older stored row of it is taken.
    ///
    /// Either way this waits for a sync pass that is running: it takes the
    /// provider lock, which a pass holds, before it writes anything. It
    /// must not be called from inside a persistence callback, which runs
    /// under that lock.
    ///
    /// Without a provider it also pushes each persisted balance back onto the matching
    /// `ManagedPlatformAccount` via `set_address_credit_balance` so
    /// the transfer/withdrawal `auto_select_inputs` paths see a
    /// non-zero balance immediately after restore — without this,
    /// they'd report "available 0 credits" until a fresh BLAST sync
    /// round fired `on_address_found` for every known address.
    /// Mirrors the `set_address_credit_balance(.., None)` shape in
    /// [apply.rs](crate::wallet::apply): `None` for the key-source
    /// argument because the gap-limit pool is already restored from
    /// `account_state.addresses` inside `from_persisted`.
    // TODO(CMT-004): no direct regression test for balance hydration via
    // initialize_from_persisted; future refactor could silently regress
    // restart visibility.
    pub async fn initialize_from_persisted(
        &self,
        persisted: crate::PlatformAddressSyncStartState,
    ) -> Result<(), PlatformWalletError> {
        // The provider lock first, then the wallet-manager lock: the order
        // every writer of platform address balances takes the two in. A
        // sync pass holds the provider lock while it runs, so this waits
        // for one, and nothing it writes can land between a pass's
        // callbacks and the pass's commit.
        let mut guard = self.provider.write().await;
        let stored_p2pqkh = persisted.p2pqkh;

        if let Some(live) = guard.as_mut() {
            // The wallet is running. Its provider is not replaced: that
            // would put the stored balances, the stored cursor and nothing
            // of what the wallet has learned since in its place. The stored
            // rows are published by the height rule instead, so a row the
            // wallet holds a later state of stays as it is, in the seed
            // and in the managed account, and the cursor moves forward
            // only. The stored state of an account the provider does not
            // track is taken whole.
            let mut wm = self.wallet_manager.write().await;
            // A wallet removed while this waited for the provider lock, or
            // registered again under the id, has nothing of this handle's
            // to load into.
            let removed = || PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id));
            if !self.is_registered(&wm) {
                return Err(removed());
            }
            let mut entries = Vec::new();
            for (account_index, account_state) in persisted.per_account {
                if !live.tracks_account(&self.wallet_id, account_index) {
                    // Without a managed account to hold the balances the
                    // account is not taken: the seed would hold them and
                    // nothing could spend them, and a later load would find
                    // them unchanged and leave it so.
                    if Self::hydrate_account(
                        &mut wm,
                        &self.wallet_id,
                        account_index,
                        &account_state,
                    ) {
                        live.adopt_account(self.wallet_id, account_index, account_state);
                    } else {
                        tracing::warn!(
                            wallet_id = %hex::encode(self.wallet_id),
                            account_index,
                            "the stored platform address state of an account the wallet has \
                             no managed account for was not loaded; load it again once the \
                             account exists"
                        );
                    }
                    continue;
                }
                // An address the stored state knows stays watched, also
                // when it has no balance row and the live pool no longer
                // derives it.
                live.adopt_addresses(&self.wallet_id, account_index, account_state.addresses());
                for (address, funds) in account_state.found() {
                    // The stored index, or the one the wallet pairs the
                    // address with: a zero row can be stored without one.
                    let address_index = account_state
                        .addresses()
                        .get_by_right(address)
                        .copied()
                        .or_else(|| live.address_index(&self.wallet_id, account_index, address));
                    let Some(address_index) = address_index else {
                        // A zero row nothing pairs with an index has
                        // nothing to clear. Any other row cannot be placed.
                        if funds.balance != 0 || funds.nonce != 0 {
                            tracing::warn!(
                                wallet_id = %hex::encode(self.wallet_id),
                                account_index,
                                address = %address,
                                "a stored platform address balance has no derivation \
                                 index, in the stored state or in the wallet; it was not loaded"
                            );
                        }
                        continue;
                    };
                    entries.push(crate::PlatformAddressBalanceEntry {
                        wallet_id: self.wallet_id,
                        account_index,
                        address_index,
                        address: *address,
                        funds: *funds,
                    });
                }
            }
            // The step writes each row's managed account from the seed,
            // also where the stored row changed nothing or lost: a load
            // is what a host does to put the wallet right.
            self.publish_balances(live, &mut wm, entries)
                .map_err(|NotRegistered| removed())?;
            // Under the same hold of the wallet-manager lock as the `P2pkh`
            // balances: a reader of the total sees both kinds as they were
            // or as they are now.
            self.restore_stored_p2pqkh(&stored_p2pqkh);
            drop(wm);
            live.raise_stored_sync_state(
                Some(persisted.sync_height),
                Some(persisted.sync_timestamp),
                Some(persisted.last_known_recent_block),
            );
            return Ok(());
        }

        // No provider yet (startup, registration): there is nothing to
        // compare with, so every stored balance goes onto its managed
        // account and the provider is built from the stored state.
        //
        // Hydrate `account.address_credit_balance` BEFORE constructing
        // the provider. `from_persisted` holds a read lock on
        // `wallet_manager` for its duration, and Tokio's `RwLock` has
        // no upgrade, so the write is taken and released first.
        {
            let mut wm = self.wallet_manager.write().await;
            if !self.is_registered(&wm) {
                return Err(PlatformWalletError::WalletNotFound(hex::encode(
                    self.wallet_id,
                )));
            }
            for (account_index, account_state) in &persisted.per_account {
                // A stored account without a managed account is caught
                // below: `from_persisted` fails for it.
                Self::hydrate_account(&mut wm, &self.wallet_id, *account_index, account_state);
            }
        }

        let mut per_wallet = std::collections::BTreeMap::new();
        per_wallet.insert(self.wallet_id, persisted.per_account);
        let mut provider = PlatformPaymentAddressProvider::from_persisted(
            Arc::clone(&self.wallet_manager),
            per_wallet,
            persisted.sync_height,
            persisted.sync_timestamp,
            persisted.last_known_recent_block,
        )
        .await?;
        provider.bind_to(self.registration.clone());
        self.restore_stored_p2pqkh(&stored_p2pqkh);
        *guard = Some(provider);
        Ok(())
    }

    /// Writes every stored balance of one account onto its managed
    /// account, and says whether there is one. `None` for the key source:
    /// the gap-limit pool is restored from the stored addresses, not
    /// extended here.
    fn hydrate_account(
        wm: &mut WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
        account_index: u32,
        account_state: &super::provider::PerAccountPlatformAddressState,
    ) -> bool {
        let Some(account) = wm.get_wallet_info_mut(wallet_id).and_then(|info| {
            let index = ChildIndex::new(account_index).ok()?;
            info.core_wallet
                .platform_payment_managed_account_at_index_mut(index)
        }) else {
            return false;
        };
        for (p2pkh, funds) in account_state.found() {
            account.set_address_credit_balance(*p2pkh, funds.balance, None);
        }
        true
    }

    /// The second half of [`Self::initialize_from_persisted`], for the
    /// wallet's `P2pqkh` addresses. The caller holds the provider write
    /// lock.
    fn restore_stored_p2pqkh(&self, stored_p2pqkh: &P2pqkhAddressBook) {
        // The stored `P2pqkh` addresses join the ones the wallet holds: the
        // ones it derived while it had its seed, or everything it holds when
        // this runs on a wallet that is already running. Under the provider
        // lock, which a reconciliation writes the book under, and by the
        // rule it writes it by: a state the wallet proved after
        // the snapshot was stored is not rolled back.
        //
        // Only on a backend that stores these addresses: a snapshot handed
        // in on any other holds addresses the wallet would show now and no
        // longer watch after a restart, so it holds none of them.
        let left_out = if self.persister.persists_p2pqkh_addresses() {
            self.p2pqkh_book_mut().restore_from(stored_p2pqkh)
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
    }

    /// Reconcile platform-address balances from the proof-attested
    /// `address_infos` an address-funds state transition returns (transfer,
    /// withdrawal, asset-lock funding, identity registration / top-up /
    /// credit transfer). This is the single apply-and-persist seam every
    /// flow routes through.
    ///
    /// Each address's `(account_index, address_index)` is resolved through
    /// the provider's persisted `index <-> address` bijection — covering
    /// addresses restored from disk that are no longer in a live derived
    /// pool — with the live pools as fallback for addresses derived since
    /// the last sync (e.g. a fresh change address). Non-P2PKH addresses and
    /// addresses the wallet doesn't own (external recipients) are skipped.
    ///
    /// For each surviving entry the in-memory account balance is set to the
    /// proof's attested value, the provider's committed `found` seed is
    /// updated (so the background sync's diff baseline agrees with what we
    /// just applied), and a `PlatformAddressChangeSet` is persisted so the
    /// displayed balance and the next input selection both reflect on-chain
    /// reality. Without this, local balances stay frozen at their
    /// pre-transition values: the wallet displays a stale "Platform
    /// Balance" and the next input selection over-selects drained
    /// addresses, which Drive rejects with "Insufficient combined address
    /// balances".
    ///
    /// A freshness guard protects against racing the 15s background sync:
    /// height-pin authority (see `AddressFunds::as_of_height`) — entries
    /// whose pin is below the committed seed's are dropped (a fresher
    /// absolute was already committed; the nonce breaks same-block ties),
    /// see [`PlatformPaymentAddressProvider::commit_entries`]. The
    /// provider write lock is held across the provider commit, the
    /// account-balance write, AND the persist — mirroring
    /// [`sync_balances`](Self::sync_balances), so the two writers' stores
    /// are totally ordered by the lock and a sync pass can never
    /// interleave between (or persist across) the seam's steps; the lock
    /// order (provider → wallet manager) matches the sync callbacks.
    ///
    /// # `as_of_height` — the height pin
    ///
    /// `as_of_height` is the block height of the proof that attested
    /// `address_infos` (the broadcast result's quorum-authenticated
    /// `metadata.height`). Every committed entry carries it as its
    /// balance pin, which is what makes the optimistic absolute write
    /// safe against delta replay: the transition's on-chain
    /// `AddBalanceToAddress` credit is recorded as a DELTA
    /// (`AddToCredits`) at this same height in Drive's
    /// recent-address-balance-changes tree, and the sync's apply loops
    /// drop any delta at or below an entry's pin. This replaces the
    /// former watermark-invalidation gate (`credited_outputs`), which
    /// forced a full rescan but could not stop the rescan itself from
    /// replaying the same delta on top of the fresh absolute.
    ///
    /// Persistence errors are logged rather than propagated — Platform
    /// already accepted the transition, and a later sync reconciles.
    ///
    /// [`PlatformPaymentAddressProvider::commit_entries`]:
    /// super::provider::PlatformPaymentAddressProvider::commit_entries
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

    /// Like [`Self::reconcile_address_infos`], but also reports whether the
    /// reconciled balance changeset was **durably persisted**.
    ///
    /// `persisted == false` means (and only means) that the in-memory
    /// managed-account balances WERE updated to the proof-attested values
    /// but the durable `persister.store(...)` write failed — so a restart
    /// would reseed from the stale rows. Every early-return path (no
    /// provider, nothing resolved, nothing changed) leaves memory
    /// untouched, so there is no memory-vs-disk divergence and
    /// `persisted` is `true` there. Callers that pair reconciliation with
    /// a one-shot side effect — notably `fund_from_asset_lock` marking an
    /// asset lock `Consumed` — must gate that side effect on
    /// `persisted == true`, or they risk pairing an irreversible
    /// commitment with durable balances that under-report the spend.
    ///
    /// `persisted == false` is also the answer when the wallet is no longer
    /// the one registered under its id, or is being removed: nothing was
    /// applied and nothing was stored then, so a caller must not pair it
    /// with a step it cannot undo either.
    pub(super) async fn reconcile_address_infos_with_persistence(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> (crate::PlatformAddressChangeSet, bool) {
        self.try_reconcile_address_infos(address_infos, as_of_height, context)
            .await
            .unwrap_or_else(|NotRegistered| (crate::PlatformAddressChangeSet::default(), false))
    }

    /// [`Self::reconcile_address_infos_with_persistence`] for a caller that
    /// has to tell a refusal from a store that failed: [`NotRegistered`]
    /// when the wallet is no longer the one registered under its id, or is
    /// being removed, and nothing was applied or stored.
    pub(super) async fn try_reconcile_address_infos(
        &self,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> Result<(crate::PlatformAddressChangeSet, bool), NotRegistered> {
        self.reconcile_address_infos_in_gate(None, address_infos, as_of_height, context)
            .await
    }

    /// [`Self::reconcile_address_infos`] for a payment operation that holds
    /// the wallet's lifecycle gate already, `gate` being the proof. A
    /// removal of the wallet waits for such an operation, so its
    /// reconciliation is made though a removal is waiting: the transition
    /// was accepted, and the balances it proves have to be recorded.
    pub(crate) async fn reconcile_address_infos_holding_gate(
        &self,
        gate: &HeldPaymentGate<'_>,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> crate::PlatformAddressChangeSet {
        self.reconcile_address_infos_in_gate(Some(gate), address_infos, as_of_height, context)
            .await
            .map(|(changeset, _)| changeset)
            .unwrap_or_default()
    }

    /// The reconciliation behind
    /// [`Self::reconcile_address_infos_with_persistence`]. `held` is the
    /// caller's proof that it holds the wallet's lifecycle gate, if it
    /// does ([`Self::enter_gate`]).
    async fn reconcile_address_infos_in_gate(
        &self,
        held: Option<&HeldPaymentGate<'_>>,
        address_infos: &AddressInfos,
        as_of_height: u64,
        context: &'static str,
    ) -> Result<(crate::PlatformAddressChangeSet, bool), NotRegistered> {
        if address_infos.is_empty() {
            return Ok((crate::PlatformAddressChangeSet::default(), true));
        }

        let mut guard = self.provider.write().await;
        // The gate is held from here through the store, so a removal of
        // the wallet cannot run between the registration check below and
        // the store: what is stored is stored for a wallet that is still
        // registered.
        let not_registered = || {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation refused: the wallet is no longer registered \
                 under its id, or is being removed; nothing was applied or stored"
            );
            NotRegistered
        };
        let Ok(_gate) = self.enter_gate(held) else {
            return Err(not_registered());
        };
        let Some(provider) = guard.as_mut() else {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation skipped: no platform-address \
                 provider for this wallet; local balances stay stale \
                 until the next platform-address sync"
            );
            return Ok((crate::PlatformAddressChangeSet::default(), true));
        };
        if provider.per_wallet_state(&self.wallet_id).is_none() {
            tracing::warn!(
                wallet_id = ?self.wallet_id,
                context,
                "Address reconciliation skipped: no platform-address \
                 provider state for this wallet; local balances stay \
                 stale until the next platform-address sync"
            );
            return Ok((crate::PlatformAddressChangeSet::default(), true));
        }

        // Live-pool fallback indexes for addresses derived since the last
        // sync (not yet merged into the provider bijection). Taking the
        // wallet-manager read lock while holding the provider write lock
        // follows the provider → wallet-manager order the sync callbacks
        // use.
        let pool_indexes: BTreeMap<PlatformP2PKHAddress, (u32, u32)> = {
            let wm = self.wallet_manager.read().await;
            let mut out = BTreeMap::new();
            if let Some(info) = wm.get_wallet_info(&self.wallet_id) {
                for account in info.core_wallet.all_platform_payment_managed_accounts() {
                    // The provider tracks key-class-0 accounts only; other
                    // key classes have no per-account provider state to
                    // reconcile against.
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

        // The wallet-manager write lock is taken BEFORE the seed is
        // written, and held until the managed accounts are. A caller that
        // drops this call while it waits for the lock has written nothing;
        // were the seed written first, it could hold a balance the
        // accounts never got, which a later pass that only confirms it
        // would not repair.
        let mut wm = self.wallet_manager.write().await;
        // Both kinds of addresses are written under this one hold of the
        // wallet-manager write lock: the `P2pkh` entries, into the seed and
        // the managed accounts (`publish_balances`), and the wallet's
        // `P2pqkh` addresses among the proof's, into their book. A transfer
        // from one kind to the other is one proof with both sides in it,
        // and a reader that takes the wallet-manager lock (`total_credits`)
        // sees neither side or both, never the credit without the debit.
        //
        // Still under the provider write lock, so a background sync can't
        // interleave between the seed commit and the account write.
        let entries = provider.resolve_reconciliation(
            &self.wallet_id,
            address_infos,
            &pool_indexes,
            as_of_height,
        );
        let Ok(outcome) = self.publish_balances(provider, &mut wm, entries) else {
            return Err(not_registered());
        };
        let p2pqkh =
            self.p2pqkh_book_mut()
                .apply_address_infos(self.wallet_id, address_infos, as_of_height);
        drop(wm);

        if outcome.resolved == 0 && p2pqkh.resolved == 0 {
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
        // The rows of earlier proven states that did not reach the store go
        // with this write: no sync rewrites a `P2pqkh` row, so the wallet
        // keeps trying until one write takes them.
        let mut p2pqkh_entries = p2pqkh.entries;
        let recorded_now: BTreeSet<P2pqkhAddressHash> =
            p2pqkh_entries.iter().map(|entry| entry.hash).collect();
        let earlier: BTreeSet<P2pqkhAddressHash> = self
            .p2pqkh_unstored()
            .difference(&recorded_now)
            .copied()
            .collect();
        p2pqkh_entries.extend(
            self.p2pqkh_book()
                .entries(self.wallet_id)
                .into_iter()
                .filter(|entry| earlier.contains(&entry.hash)),
        );
        if outcome.entries.is_empty() && p2pqkh_entries.is_empty() {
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
            addresses: outcome.entries,
            p2pqkh_addresses: p2pqkh_entries,
            ..Default::default()
        };

        let persisted = match self.persister.store(cs.clone().into()) {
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
        drop(guard);
        Ok((cs, persisted))
    }

    /// Get the network from the SDK.
    pub fn network(&self) -> key_wallet::Network {
        self.sdk.network
    }

    /// The per-input minimum credit amount enforced by the chain for
    /// address-funds transitions, read from the wallet's **current**
    /// platform version
    /// (`platform_version.dpp.state_transitions.address_funds.min_input_amount`).
    ///
    /// This is the same constant the transfer/withdraw auto-selectors use
    /// to drop sub-minimum "dust" inputs (see
    /// [`select_withdrawable_inputs`](super::withdrawal) and
    /// [`build_auto_select_candidates`](super::transfer)): DPP rejects any
    /// address-funds input below this floor, so an address whose balance is
    /// under it cannot be spent on its own. Exposed so UI gating can sum
    /// only spendable (≥ this) balances instead of every funded row,
    /// keeping the enabled/disabled decision in step with what the Rust
    /// selectors will actually consume.
    ///
    /// The version is resolved from the wallet's SDK
    /// ([`dash_sdk::Sdk::version`]), the same network-floored,
    /// protocol-version-tracking source the spend paths run under — so the
    /// figure is version-locked rather than a hardcoded mirror of the
    /// constant.
    pub fn min_input_amount(&self) -> Credits {
        self.sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_input_amount
    }

    /// The per-output minimum credit amount enforced by the chain for
    /// address-funds transitions, read from the wallet's **current**
    /// platform version
    /// (`platform_version.dpp.state_transitions.address_funds.min_output_amount`).
    ///
    /// DPP rejects any address-funds *output* below this floor, so a transfer
    /// that sends a single output under it deterministically fails structure
    /// validation after submit. Exposed so UI gating can disable submit (and
    /// explain why) when the requested amount is below the minimum, keeping
    /// the enabled/disabled decision in step with what DPP will accept —
    /// rather than mirroring the protocol constant in Swift, which would
    /// drift if the version changed it.
    ///
    /// The version is resolved from the wallet's SDK
    /// ([`dash_sdk::Sdk::version`]), the same network-floored,
    /// protocol-version-tracking source the spend paths run under, so the
    /// figure is version-locked. Companion to [`min_input_amount`](Self::min_input_amount).
    pub fn min_output_amount(&self) -> Credits {
        self.sdk
            .version()
            .dpp
            .state_transitions
            .address_funds
            .min_output_amount
    }

    /// Wallet id this `PlatformAddressWallet` operates on. Exposed so
    /// FFI callers that build a `MnemonicResolverCoreSigner` on demand
    /// can thread the wallet id through to the resolver callback.
    /// Mirrors [`AssetLockManager::wallet_id`].
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// Rebuild the provider so it covers a newly added account.
    ///
    /// Equivalent to [`initialize`]: the unified provider is rebuilt
    /// from the current account set in the wallet manager. The name
    /// is kept for API continuity with per-account-provider call sites.
    pub async fn add_provider(&self, _account_index: u32) -> Result<(), PlatformWalletError> {
        self.initialize().await;
        Ok(())
    }

    /// Restore the incremental-sync watermark on the unified provider.
    ///
    /// Called during persisted-state replay so the next `sync_balances`
    /// call resumes from where the previous session left off instead of
    /// doing a full rescan. Zero-valued arguments are ignored (they mean
    /// "no stored watermark" — the provider keeps its fresh-start state).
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
    ///
    /// Call this after `initialize()` and before the first sync to resume
    /// incremental mode instead of doing a full trunk/branch/compact rescan.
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

    /// Reset the platform-address sync watermark and drop every cached
    /// balance for this wallet, forcing a full trunk/branch/compact
    /// rescan on the next `sync_balances`.
    ///
    /// Backs the host's "Clear" flow. Clears BOTH in-memory balance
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
    /// in one step that happens whole or not at all, and memory is cleared
    /// only when it did. So a reset that returns `Ok` is in the store and
    /// in memory, and a wallet opened again does not come back with what
    /// the reset dropped; one that returns an error reset neither.
    ///
    /// A backend that keeps the trait's default does nothing in that step.
    /// The FFI callbacks carry no reset, so for a host that stores through
    /// them this clears what Rust holds and the host clears its own rows
    /// after it returns, as the example apps do; until it has, a restart
    /// reloads them.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::PersisterStore`] when the store refused the
    /// reset, with the backend's own error kind: no part of the reset was
    /// applied or kept for later, and nothing was cleared in memory, so
    /// the call can be made again, and a transient failure says it is
    /// worth making again. Writes that were pending in the store may have
    /// been committed or dropped on the way, by the store's rules for a
    /// flush.
    ///
    /// Does NOT route through [`apply_sync_state`] — that helper's
    /// all-None early-return guard is meant for persisted-state replay
    /// and is irrelevant here. The wallet-manager write is nested
    /// INSIDE the provider write (provider → wallet-manager, the same
    /// order `reconcile_address_infos` uses) so the store's reset and the
    /// two clears are atomic with respect to a concurrent sync or
    /// reconciliation.
    ///
    /// [`PlatformWalletError::WalletNotFound`] when the wallet is no longer
    /// the one registered under its id, or is being removed. Nothing is
    /// reset then: the store's rows and the managed accounts under the id
    /// would be those of another registration.
    pub async fn reset_sync_state(&self) -> Result<(), PlatformWalletError> {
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
        let mut guard = self.provider.write().await;
        // The reset names the store's rows and the managed accounts by
        // wallet id, so it is made for this handle's registration only,
        // and the gate is held through it: a removal waits for the reset
        // instead of running between the check and the store.
        let removed = || PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id));
        let _gate = self.enter_gate(None).map_err(|NotRegistered| removed())?;
        let mut wm = self.wallet_manager.write().await;
        if !self.is_registered(&wm) {
            return Err(removed());
        }
        // The store first, whole or not at all. A refusal is definite:
        // no part of the reset was applied or kept for later, so memory
        // keeps what it holds. The backend's error kind is kept as it is
        // for that reason: a plain `store` that fails transiently may have
        // kept its changeset, which is why such a failure is otherwise not
        // offered for a retry, and this operation keeps nothing.
        self.persister
            .reset_platform_address_state()
            .map_err(PlatformWalletError::from_unstaged_store_failure)?;
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            for account in info.core_wallet.all_platform_payment_managed_accounts_mut() {
                account.clear_balances();
            }
        }
        // The `P2pqkh` addresses stay, their proven states go, like
        // every other cached balance: a host resets when what Platform
        // was proven to hold no longer counts (a chain started again),
        // and a state kept from before would stand against every later
        // proof at a lower height. A sync pass does not cover these
        // addresses, so they read as not proven until the wallet's next
        // transition proves them, or the host refreshes them.
        //
        // Under the wallet-manager write lock, which `total_credits`
        // reads both kinds of balances under: a reader sees both
        // cleared or neither.
        self.p2pqkh_book_mut().clear_funds();
        self.p2pqkh_unstored().clear();
        drop(wm);
        if let Some(provider) = guard.as_mut() {
            provider.reset_sync_state();
        }
        Ok(())
    }

    /// Internal accessor for the diagnostic snapshot path on
    /// [`crate::manager::PlatformWalletManager`]. The provider lock is
    /// otherwise crate-private — the manager-level snapshot needs to
    /// `blocking_read` it, which requires re-exposing the `Arc`.
    pub(crate) fn provider_for_diagnostics(
        &self,
    ) -> Arc<RwLock<Option<super::provider::PlatformPaymentAddressProvider>>> {
        Arc::clone(&self.provider)
    }
}

impl PlatformAddressWallet {
    /// Get the next unused platform payment receive address from the
    /// HD address pool for the given account key. Generates a new
    /// address if the pool is exhausted, maintaining the gap limit.
    ///
    /// DIP-17 derivation: `m/9'/coin_type'/17'/account'/key_class'/index`
    /// - `account_key.account` selects the HD account
    /// - `account_key.key_class` selects the key purpose (0 = clear funds)
    ///
    /// The address is derived from the wallet's public key material
    /// via dashcore's `AddressPool::next_unused` — no seed access or
    /// caller-side derivation needed.
    pub async fn next_unused_receive_address(
        &self,
        account_key: key_wallet::account::account_collection::PlatformPaymentAccountKey,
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
    ///
    /// Returns the balances from the last call to [`sync_balances`](Self::sync_balances),
    /// [`transfer`](Self::transfer), or [`withdraw`](Self::withdraw).
    ///
    /// Lists `P2pkh` addresses only; the wallet's `P2pqkh` addresses are read with
    /// [`p2pqkh_addresses`](Self::p2pqkh_addresses), and
    /// [`total_credits`](Self::total_credits) covers both.
    ///
    /// Resolves against the **first** platform-payment account (account index 0,
    /// key class 0). This is a read-only display query; account-scoped input
    /// selection for transfers/withdrawals happens inside
    /// [`transfer`](Self::transfer) / [`withdraw`](Self::withdraw) via
    /// [`InputSelection::Auto`](super::InputSelection::Auto), which resolves the
    /// requested account on the Rust side.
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

    /// Current incremental-sync watermark (`last_known_recent_block`)
    /// from the unified platform-address provider.
    ///
    /// Returns `None` when the provider hasn't been initialised yet or
    /// when no incremental sync has produced a watermark. A zero-valued
    /// watermark is reported as `None` to match the "no stored watermark"
    /// convention used by [`Self::apply_sync_state`]. Intended for
    /// progress checks where the precise "uninitialised vs. zero"
    /// distinction is not material.
    pub async fn sync_watermark(&self) -> Option<u64> {
        let guard = self.provider.read().await;
        let raw = guard.as_ref().map(|p| p.last_known_recent_block())?;
        (raw > 0).then_some(raw)
    }

    /// Get total platform credits across all addresses.
    ///
    /// Returns the sum of all cached balances: those of the first platform
    /// payment account's `P2pkh` addresses, and those Platform is proven to
    /// hold at the wallet's `P2pqkh` addresses. A `P2pqkh` address no proof
    /// has spoken for yet adds nothing, though it may hold credits:
    /// [`p2pqkh_balance`](Self::p2pqkh_balance) says whether any is left.
    ///
    /// Both sums are read under one hold of the wallet-manager lock, which a
    /// transition's reconciliation writes both under, so a transfer between
    /// the wallet's own addresses of the two kinds is never counted on both
    /// sides.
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
    use super::{merge_platform_payment_candidate_addresses, PlatformAddressWallet};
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

    /// Build a `PlatformAddressWallet` on a mock SDK for getter tests that
    /// touch no I/O. Mirrors `transfer::tests::build_short_circuit_wallet`,
    /// duplicated here because that helper is private to the transfer
    /// module's `tests`.
    fn build_test_wallet() -> PlatformAddressWallet {
        use crate::broadcaster::SpvBroadcaster;
        use crate::events::PlatformEventManager;
        use crate::spv::SpvRuntime;
        use crate::wallet::asset_lock::manager::AssetLockManager;
        use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
        use std::sync::Arc;
        use tokio::sync::{Notify, RwLock};

        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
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
        ));
        PlatformAddressWallet::new_unbound(sdk, wallet_manager, [0u8; 32], asset_locks, persister)
    }

    /// `min_input_amount()` must return the constant from the wallet's own
    /// SDK-resolved `PlatformVersion`, i.e. exactly
    /// `version.dpp.state_transitions.address_funds.min_input_amount` — the
    /// same floor the auto-selectors use to drop dust. Pins the getter to
    /// the version's value rather than a hardcoded literal, so the UI gate
    /// stays version-locked.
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

    /// `min_output_amount()` must likewise return the constant from the
    /// wallet's own SDK-resolved `PlatformVersion`, i.e. exactly
    /// `version.dpp.state_transitions.address_funds.min_output_amount` — the
    /// per-output floor DPP enforces on address-funds transitions. Pins the
    /// getter to the version's value rather than a hardcoded literal so the
    /// transfer UI gate stays version-locked.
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
