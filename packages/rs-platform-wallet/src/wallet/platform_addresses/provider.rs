//! DIP-17 platform payment address provider for HD wallet scanning.
//!
//! A single [`PlatformPaymentAddressProvider`] covers **every** platform
//! payment account across **every** wallet registered on the platform
//! wallet manager, so that one call into
//! [`Sdk::sync_address_balances`] performs a single
//! trunk/branch/compact scan covering the union of all tracked
//! addresses (the "BLAST sync"). One big scan instead of N per-wallet
//! × M per-account scans lets the GroveDB proof cover many addresses
//! with one round of queries and reuses network round trips across
//! wallets.
//!
//! The pending set is a single [`bimap::BiBTreeMap`] keyed by
//! `(wallet_id, account_index, address_index)` on the left and the
//! [`PlatformP2PKHAddress`] on the right. That bijection lets
//! `on_address_found` / `on_address_absent` resolve the SDK's flat
//! `AddressIndex` callback back to a `(wallet, account, index)` triple
//! in one `remove_by_right`. The bijection is sound because different
//! accounts (even across wallets) derive from different xpubs — a given
//! address belongs to at most one `(wallet, account, index)` slot.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bimap::BiBTreeMap;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use key_wallet::managed_account::address_pool::KeySource;
use key_wallet::PlatformP2PKHAddress;

use async_trait::async_trait;
use key_wallet_manager::WalletManager;

use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::PlatformAddressBalanceEntry;
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressIndex, AddressProvider, AddressSyncResult,
};
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use tokio::sync::RwLock;

/// DIP-17 address coordinates used as both the pending-bimap key and
/// the SDK sync engine's `Tag`. Having the SDK carry these three
/// identifiers through its callback means `on_address_found` /
/// `on_address_absent` don't need to reverse-lookup by
/// [`PlatformP2PKHAddress`] to find which wallet and account an
/// address belongs to.
pub type PlatformAddressTag = (WalletId, u32, AddressIndex);

/// Gap limit used across every platform payment account until we
/// plumb per-account gap limits through again. Matches the default
/// key-wallet AddressPool setting.
const DEFAULT_GAP_LIMIT: u32 = 20;

/// Per-account bookkeeping. The wallet-level container is a plain
/// `BTreeMap<u32, PerAccountPlatformAddressState>` keyed by DIP-17
/// account index — each value holds the xpub plus the post-pass
/// artifacts for that account.
#[derive(Debug)]
pub struct PerAccountPlatformAddressState {
    /// Public-key material for this account — the xpub that
    /// gap-limit extension (inside
    /// [`PlatformPaymentAddressProvider::on_address_found`]) needs to
    /// produce a [`KeySource::Public`] on demand.
    extended_public_key: ExtendedPubKey,
    /// Every address this account has derived, as a bijection between
    /// the DIP-17 derivation index and the P2PKH address. Lets
    /// `found` / `absent` store bare [`PlatformP2PKHAddress`]
    /// values and still recover the index when building
    /// `current_balances` tuples.
    addresses: BiBTreeMap<AddressIndex, PlatformP2PKHAddress>,
    /// Addresses proven present with their balance. Persists across
    /// syncs — `on_address_found` overwrites entries when balances
    /// change, unchanged entries simply stay current, and the SDK
    /// reads directly from here via `current_balances()` to seed the
    /// next incremental pass.
    found: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
    /// Addresses proven absent in the most recent sync pass. Cleared
    /// at the start of every pass — "absent" is point-in-time; an
    /// address may be present next time.
    absent: BTreeSet<PlatformP2PKHAddress>,
}

impl PerAccountPlatformAddressState {
    fn new(extended_public_key: ExtendedPubKey) -> Self {
        Self {
            extended_public_key,
            addresses: BiBTreeMap::new(),
            found: BTreeMap::new(),
            absent: BTreeSet::new(),
        }
    }

    /// Rebuild from persisted state — xpub + known derived addresses
    /// + known balances from prior syncs. `absent` starts empty
    /// because it's point-in-time per-pass information.
    pub fn from_persisted(
        extended_public_key: ExtendedPubKey,
        addresses: BiBTreeMap<AddressIndex, PlatformP2PKHAddress>,
        found: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
    ) -> Self {
        Self {
            extended_public_key,
            addresses,
            found,
            absent: BTreeSet::new(),
        }
    }

    /// Seed one persisted address/funds entry into the account state.
    ///
    /// Guards the `index <-> address` bijection against an
    /// index-conflicting *removal remnant*.
    /// [`commit_reconciliation`](PlatformPaymentAddressProvider::commit_reconciliation)
    /// can zero an address whose pool-resolved `address_index` equals a
    /// *funded* address's true index; it leaves the in-memory bijection
    /// untouched but still emits the zero, so the durable store can hold
    /// two rows claiming one index. On restore those rows seed the account
    /// one at a time, and a plain [`BiBTreeMap::insert`] drops conflicting
    /// pairs — so, depending on fetch order, the zeroed row could evict the
    /// funded `(index -> address)` pairing and orphan its balance from
    /// [`current_balances`](AddressProvider::current_balances).
    ///
    /// A zero-balance/zero-nonce row can't be told apart from a legitimate
    /// freshly-derived, never-funded address by its funds alone (both are
    /// `{0, 0}`), and the latter must still restore into `found` and the
    /// bijection. So `found` is seeded for *every* row exactly as before;
    /// the guard is only on the bijection, and only bites on a collision:
    /// a zeroed row inserts via `insert_no_overwrite` (it can never evict
    /// an incumbent pairing), while a funded row keeps overwrite semantics
    /// (it wins its slot, displacing a stale zero remnant that grabbed it
    /// first — that remnant's dangling `found` entry is inert, since
    /// `current_balances` only yields addresses still paired in the
    /// bijection). For the common case of unique indices this is identical
    /// to the previous unconditional insert.
    pub fn insert_persisted_entry(
        &mut self,
        address_index: AddressIndex,
        address: PlatformP2PKHAddress,
        funds: AddressFunds,
    ) {
        self.found.insert(address, funds);
        if funds.balance == 0 && funds.nonce == 0 {
            // Never evict an incumbent pairing (funded, or another zero).
            let _ = self.addresses.insert_no_overwrite(address_index, address);
        } else {
            // Funded rows are authoritative for their index.
            self.addresses.insert(address_index, address);
        }
    }

    /// Read-only view of the persisted `(address, funds)` entries.
    ///
    /// Used by `PlatformAddressWallet::initialize_from_persisted` to
    /// push the persisted balances onto each `ManagedPlatformAccount`
    /// before the provider takes over — without this, spend paths
    /// that enumerate funded addresses (e.g.
    /// `shielded_shield_from_account`) read `available = 0` after a
    /// restart until the first BLAST sync repopulates the in-memory
    /// `address_balances` map.
    pub fn found(&self) -> &BTreeMap<PlatformP2PKHAddress, AddressFunds> {
        &self.found
    }

    /// Read-only view of the `index <-> address` bijection this account
    /// has derived.
    pub fn addresses(&self) -> &BiBTreeMap<AddressIndex, PlatformP2PKHAddress> {
        &self.addresses
    }

    /// The account xpub used to extend the gap window on demand.
    pub fn extended_public_key(&self) -> &ExtendedPubKey {
        &self.extended_public_key
    }
}

/// Per-wallet account map — keys are DIP-17 account indexes (hardened
/// level), values carry the account-level state.
pub type PerWalletPlatformAddressState = BTreeMap<u32, PerAccountPlatformAddressState>;

/// Per-account scratch state accumulated during a single sync pass.
/// Lives in [`PlatformPaymentAddressProvider::per_wallet_in_sync`]
/// while the SDK is calling our callbacks; [`sync_finished`] flushes
/// it into the committed [`PerAccountPlatformAddressState`] and
/// clears it.
///
/// Keeping found/absent writes out of the committed state until the
/// SDK signals success means a mid-sync abort leaves
/// `per_wallet.{found,absent}` intact.
#[derive(Default)]
pub(crate) struct PerAccountInSyncPlatformAddressState {
    /// Addresses the current sync pass has proven present, with
    /// their fresh funds.
    pub(crate) found: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
    /// Addresses the current sync pass has proven absent.
    pub(crate) absent: BTreeSet<PlatformP2PKHAddress>,
}

/// Per-wallet in-sync scratch map, shape-parallel to
/// [`PerWalletPlatformAddressState`].
pub(crate) type PerWalletInSyncPlatformAddressState =
    BTreeMap<u32, PerAccountInSyncPlatformAddressState>;

/// Address provider covering every platform payment account of the
/// wallets it is built for. A registered wallet builds one for itself
/// alone.
///
/// Implements the SDK's [`AddressProvider`] trait by presenting a flat
/// view of pending addresses spanning those accounts.
pub(crate) struct PlatformPaymentAddressProvider {
    /// Shared wallet manager for gap-limit extension.
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Committed per-wallet tracked state — xpub + `addresses` bimap
    /// + `found` + `absent` from the last successful sync. `found`
    /// here is what [`current_balances`](Self::current_balances)
    /// hands back to the SDK to seed the next incremental pass.
    per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState>,
    /// Scratch `found`/`absent` for the sync pass currently in
    /// flight. The SDK's `on_address_found` / `on_address_absent`
    /// callbacks mutate this map instead of [`per_wallet`]; on
    /// [`sync_finished`](AddressProvider::sync_finished) the engine
    /// flushes the scratch into the committed state and clears it.
    /// If a sync aborts mid-way, `per_wallet` stays clean.
    per_wallet_in_sync: BTreeMap<WalletId, PerWalletInSyncPlatformAddressState>,
    /// Pending addresses across every wallet/account, stored as a
    /// bijection so `on_address_found` can resolve the flat
    /// `AddressIndex` callback back to the full
    /// `(wallet, account, index)` triple in one lookup.
    pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress>,
    /// The sync cursor of this provider: one for every account it covers,
    /// since a pass is one pass across the combined pending set. Each
    /// wallet has a provider of its own (`PlatformAddressWallet::initialize`
    /// builds it for that wallet alone), so this is the wallet's cursor.
    sync_height: u64,
    sync_timestamp: u64,
    last_known_recent_block: u64,
    /// The registration of the wallet this provider was built for
    /// ([`Self::bind_to`]). A sync pass's callbacks find the managed
    /// account by wallet id in the shared wallet manager; when the wallet
    /// was removed while the pass waited on the network and registered
    /// again, that id names another registration, and the callbacks must
    /// not write into it. `None` only for a provider built without a
    /// registered wallet, as unit tests build them: there is nothing to
    /// compare with.
    registration: Option<Arc<WalletGeneration>>,
}

impl PlatformPaymentAddressProvider {
    /// The committed per-account index/balance state for one wallet, or
    /// `None` if the provider doesn't cover it. Exposes the full persisted
    /// `index <-> address` bijection — including addresses restored from
    /// disk that are no longer in a live derived pool — so callers can map a
    /// spent address back to its derivation index.
    pub(crate) fn per_wallet_state(
        &self,
        wallet_id: &WalletId,
    ) -> Option<&PerWalletPlatformAddressState> {
        self.per_wallet.get(wallet_id)
    }

    /// Build a provider covering every platform payment account on
    /// each wallet in `wallet_ids`.
    ///
    /// Reads pre-generated addresses from each account's `AddressPool`;
    /// no key derivation happens here. `wallet_ids` not found in the
    /// wallet manager are silently skipped.
    pub(crate) async fn from_wallets(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_ids: impl IntoIterator<Item = WalletId>,
    ) -> Result<Self, PlatformWalletError> {
        let mut per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState> = BTreeMap::new();
        let mut pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress> = BiBTreeMap::new();

        {
            let wm = wallet_manager.read().await;
            for wallet_id in wallet_ids {
                let Some((wallet, info)) = wm.get_wallet_and_info(&wallet_id) else {
                    tracing::warn!(
                        "from_wallets: wallet {:?} not found, skipping",
                        hex::encode(wallet_id)
                    );
                    continue;
                };

                let mut state = PerWalletPlatformAddressState::new();

                for (&account_key, account_xpub) in wallet
                    .accounts
                    .platform_payment_accounts
                    .iter()
                    .map(|(k, v)| (k, v.account_xpub))
                {
                    let account_index = account_key.account.get();
                    if state.contains_key(&account_index) {
                        continue;
                    }

                    let Some(managed) = info
                        .core_wallet
                        .platform_payment_managed_account_at_index(account_key.account)
                    else {
                        // Missing managed state shouldn't happen if the
                        // key is in the HD account map, but skip
                        // defensively.
                        continue;
                    };

                    let mut account_state = PerAccountPlatformAddressState::new(account_xpub);
                    for (&index, addr_info) in managed.addresses.addresses() {
                        let Ok(p2pkh) = PlatformP2PKHAddress::from_address(&addr_info.address)
                        else {
                            continue;
                        };
                        pending.insert((wallet_id, account_index, index), p2pkh);
                        account_state.addresses.insert(index, p2pkh);
                    }

                    state.insert(account_index, account_state);
                }

                per_wallet.insert(wallet_id, state);
            }
        }

        Ok(Self {
            wallet_manager,
            per_wallet,
            per_wallet_in_sync: BTreeMap::new(),
            registration: None,
            pending,
            sync_height: 0,
            sync_timestamp: 0,
            last_known_recent_block: 0,
        })
    }

    /// Rebuild a provider from persisted per-wallet state and an
    /// incremental-sync watermark. Used on startup when a persister
    /// has state to restore — the caller supplies the xpubs, known
    /// derived addresses, and the `found` balance map per account.
    /// This constructor preserves the persisted address map and
    /// merges in any newer addresses currently present in the live
    /// managed-account pools.
    ///
    /// Returns an error if the persisted state references a wallet
    /// or platform payment account that isn't in the live wallet
    /// manager. Those shouldn't drift in practice; if they do, it
    /// means the wallet store and the persisted BLAST state are out
    /// of sync and the caller needs to reconcile rather than silently
    /// continue with stale data.
    pub async fn from_persisted(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState>,
        sync_height: u64,
        sync_timestamp: u64,
        last_known_recent_block: u64,
    ) -> Result<Self, PlatformWalletError> {
        let mut new_per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState> = BTreeMap::new();
        let mut pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress> = BiBTreeMap::new();

        {
            let wm = wallet_manager.read().await;
            for (wallet_id, wallet_state) in per_wallet {
                let info = wm.get_wallet_info(&wallet_id).ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(format!(
                        "from_persisted: wallet {} not found in wallet manager",
                        hex::encode(wallet_id)
                    ))
                })?;

                let mut new_wallet_state = PerWalletPlatformAddressState::new();
                for (account_index, mut account_state) in wallet_state {
                    let managed = ChildIndex::new(account_index)
                        .ok()
                        .and_then(|index| {
                            info.core_wallet
                                .platform_payment_managed_account_at_index(index)
                        })
                        .ok_or_else(|| {
                            PlatformWalletError::AddressSync(format!(
                                "from_persisted: wallet {} has no platform payment account {}",
                                hex::encode(wallet_id),
                                account_index
                            ))
                        })?;

                    // Preserve the persisted address map, then merge
                    // any newer live-pool addresses on top so startup
                    // doesn't lose addresses that fell out of the
                    // current in-memory gap window.
                    for (&index, &p2pkh) in account_state.addresses.iter() {
                        pending.insert((wallet_id, account_index, index), p2pkh);
                    }
                    for (&index, addr_info) in managed.addresses.addresses() {
                        let Ok(p2pkh) = PlatformP2PKHAddress::from_address(&addr_info.address)
                        else {
                            continue;
                        };
                        pending.insert((wallet_id, account_index, index), p2pkh);
                        account_state.addresses.insert(index, p2pkh);
                    }

                    new_wallet_state.insert(account_index, account_state);
                }
                new_per_wallet.insert(wallet_id, new_wallet_state);
            }
        }

        Ok(Self {
            wallet_manager,
            per_wallet: new_per_wallet,
            per_wallet_in_sync: BTreeMap::new(),
            registration: None,
            pending,
            sync_height,
            sync_timestamp,
            last_known_recent_block,
        })
    }

    /// Public-key source for a given `(wallet, account)`, built on
    /// demand from the stored extended public key. Returns `None` if
    /// the `(wallet, account)` isn't tracked.
    pub(crate) fn key_source(&self, wallet_id: &WalletId, account_index: u32) -> Option<KeySource> {
        self.per_wallet
            .get(wallet_id)
            .and_then(|s| s.get(&account_index))
            .map(|a| KeySource::Public(a.extended_public_key))
    }

    /// The last sync timestamp, or `None` if never synced.
    pub(crate) fn last_sync_timestamp(&self) -> Option<u64> {
        if self.sync_timestamp == 0 {
            None
        } else {
            Some(self.sync_timestamp)
        }
    }

    /// Re-populate `pending` for every tracked wallet and account
    /// from their persisted address map plus any additional live-pool
    /// addresses, then clear the per-pass `absent` set. `found` is
    /// intentionally preserved across syncs — it doubles as the
    /// `current_balances()` seed for the next incremental round.
    ///
    /// Call before each sync round.
    pub(crate) async fn prepare_for_sync(&mut self) -> Result<(), PlatformWalletError> {
        // Drop any scratch left over from an aborted pass. The SDK only
        // calls `sync_finished` on success, so a sync that errored after
        // staging found/absent entries leaves them here — and a stale
        // staged absent would make the next successful `sync_finished`
        // remove a committed balance the new pass never re-proved
        // absent.
        self.per_wallet_in_sync.clear();

        let wallet_ids: Vec<WalletId> = self.per_wallet.keys().copied().collect();

        // Refresh provider-level pending and merge in any new
        // addresses the managed account has derived since the last
        // pass. Persisted addresses remain tracked even if the live
        // pool no longer exposes them.
        let fresh_pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress> = {
            let wm = self.wallet_manager.read().await;
            let mut out: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress> = BiBTreeMap::new();
            for wallet_id in wallet_ids {
                let Some(info) = wm.get_wallet_info(&wallet_id) else {
                    continue;
                };
                let Some(state) = self.per_wallet.get_mut(&wallet_id) else {
                    continue;
                };
                let account_indexes: Vec<u32> = state.keys().copied().collect();
                for account_index in account_indexes {
                    let Some(managed) = ChildIndex::new(account_index).ok().and_then(|index| {
                        info.core_wallet
                            .platform_payment_managed_account_at_index(index)
                    }) else {
                        continue;
                    };
                    let Some(account_state) = state.get_mut(&account_index) else {
                        continue;
                    };
                    for (&index, addr_info) in managed.addresses.addresses() {
                        let Ok(p2pkh) = PlatformP2PKHAddress::from_address(&addr_info.address)
                        else {
                            continue;
                        };
                        account_state.addresses.insert(index, p2pkh);
                    }
                    for (&index, &p2pkh) in account_state.addresses.iter() {
                        out.insert((wallet_id, account_index, index), p2pkh);
                    }
                }
            }
            out
        };

        self.pending = fresh_pending;
        for state in self.per_wallet.values_mut() {
            for account_state in state.values_mut() {
                account_state.absent.clear();
            }
        }
        Ok(())
    }

    /// Update incremental sync state from a completed sync result.
    pub(crate) fn update_sync_state(
        &mut self,
        result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
    ) {
        self.sync_height = result.new_sync_height;
        self.sync_timestamp = result.new_sync_timestamp;
        self.last_known_recent_block = result.last_known_recent_block;
    }

    /// Current `last_known_recent_block` watermark.
    ///
    /// Crate-visible mirror of the field used by the `AddressProvider`
    /// trait implementation, so wallet-level helpers (notably
    /// [`super::wallet::PlatformAddressWallet::sync_watermark`]) can
    /// read the value without going through the trait.
    pub(crate) fn last_known_recent_block(&self) -> u64 {
        self.last_known_recent_block
    }

    /// Restore incremental-sync watermark from persisted state.
    pub(crate) fn set_stored_sync_state(
        &mut self,
        height: u64,
        timestamp: u64,
        last_known_recent_block: u64,
    ) {
        self.sync_height = height;
        self.sync_timestamp = timestamp;
        self.last_known_recent_block = last_known_recent_block;
    }

    /// Binds the provider to `registration`, the generation of the wallet
    /// it was built for.
    pub(crate) fn bind_to(&mut self, registration: Option<Arc<WalletGeneration>>) {
        self.registration = registration;
    }

    /// Whether `info`, the wallet the manager holds under this provider's
    /// wallet id, is the registration the provider was built for.
    fn is_bound_to(&self, info: &PlatformWalletInfo) -> bool {
        self.registration
            .as_ref()
            .is_none_or(|registration| Arc::ptr_eq(&info.generation, registration))
    }

    /// Reset the incremental-sync watermark and drop every cached
    /// balance so the next `sync_balances` performs a full
    /// trunk/branch/compact rescan from genesis instead of an
    /// incremental catch-up.
    ///
    /// Backs the host's "Clear" flow. Zeroing the three watermark
    /// scalars alone is not enough: `found` doubles as the
    /// `current_balances()` seed for the next pass (and the `before`
    /// snapshot for the persistence diff), so a non-empty `found`
    /// would re-seed the very balances Clear is meant to wipe.
    /// `sync_timestamp == 0` is what flips `last_sync_timestamp()`
    /// back to `None` and the SDK back into full-scan mode.
    ///
    /// The `addresses` bijection is intentionally preserved —
    /// `prepare_for_sync` rebuilds `pending` from it each pass, so
    /// keeping it avoids needless re-derivation while still forcing a
    /// full rescan.
    pub(crate) fn reset_sync_state(&mut self) {
        self.sync_height = 0;
        self.sync_timestamp = 0;
        self.last_known_recent_block = 0;
        self.per_wallet_in_sync.clear();
        for state in self.per_wallet.values_mut() {
            for account_state in state.values_mut() {
                account_state.found.clear();
                account_state.absent.clear();
            }
        }
    }

    /// Diagnostic snapshot counts used by the read-only memory
    /// explorer surface on
    /// [`crate::manager::PlatformWalletManager::platform_address_provider_state_blocking`].
    /// Returns `(accounts_watched, found_count, known_balances_count)`
    /// for `wallet_id`. Reading both `found.len()` and `addresses.len()`
    /// from the same per-account state captures the two concepts the
    /// explorer wants to surface separately.
    pub fn diagnostic_counts(&self, wallet_id: &WalletId) -> (usize, usize, usize) {
        let Some(state) = self.per_wallet.get(wallet_id) else {
            return (0, 0, 0);
        };
        let accounts_watched = state.len();
        let mut found_count = 0;
        let mut known_balances_count = 0;
        for account_state in state.values() {
            // `found` holds proven-present addresses with balances —
            // this is exactly the "currently has a balance" set the
            // SDK seeds the next pass with.
            found_count += account_state.found.len();
            // `addresses` is the bijection of every derivation index
            // we've ever tracked for this account, so its size is the
            // "known balances slot count" the explorer reports.
            known_balances_count += account_state.addresses.len();
        }
        (accounts_watched, found_count, known_balances_count)
    }

    /// Diagnostic getter — the unified-pass watermark height as a
    /// `u32` (the SDK exposes it as `u64` internally; the diagnostic
    /// surface is `u32` to match the rest of the explorer's height
    /// fields). Saturates at `u32::MAX` rather than silently wrapping
    /// — Dash core heights never reach that range in practice, so
    /// any value that would truncate is corruption / a sentinel that
    /// should surface visibly in the diagnostic panel.
    pub fn diagnostic_sync_height_u32(&self) -> u32 {
        u32::try_from(self.sync_height).unwrap_or(u32::MAX)
    }
}

#[async_trait]
impl AddressProvider for PlatformPaymentAddressProvider {
    /// The engine carries full `(wallet, account, derivation index)`
    /// coordinates through its callbacks, so we don't need to reverse-
    /// lookup from address back to wallet/account ourselves.
    type Tag = PlatformAddressTag;
    /// Platform payment accounts only derive P2PKH, so the provider
    /// uses the narrow address type directly — no enum wrap/unwrap at
    /// trait boundaries.
    type Address = PlatformP2PKHAddress;

    /// Fixed at [`DEFAULT_GAP_LIMIT`] (20) until we plumb per-account
    /// gap limits through the unified provider again.
    fn gap_limit(&self) -> AddressIndex {
        DEFAULT_GAP_LIMIT
    }

    fn pending_addresses(
        &self,
    ) -> impl Iterator<Item = (PlatformAddressTag, PlatformP2PKHAddress)> + '_ {
        self.pending.iter().map(|(&tag, &p2pkh)| (tag, p2pkh))
    }

    fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    async fn on_address_found(
        &mut self,
        tag: PlatformAddressTag,
        address: &PlatformP2PKHAddress,
        funds: AddressFunds,
    ) {
        let p2pkh = *address;
        let (wallet_id, account_index, address_index) = tag;

        // Consume the pending entry. Missing is fine — the engine can
        // call this on incremental-catch-up hits that were never
        // pending in the first place.
        self.pending.remove_by_left(&tag);

        // Validate against committed state: the SDK's tag can only
        // name an address we previously registered as pending, so if
        // the account bimap is missing it our state has drifted.
        let Some(committed) = self
            .per_wallet
            .get(&wallet_id)
            .and_then(|s| s.get(&account_index))
        else {
            tracing::warn!(
                "on_address_found: no tracked state for wallet {} account {}",
                hex::encode(wallet_id),
                account_index
            );
            return;
        };
        if !committed.addresses.contains_left(&address_index) {
            tracing::error!(
                "on_address_found: (wallet={}, account={}, index={}) missing from account bimap — state drift",
                hex::encode(wallet_id),
                account_index,
                address_index
            );
            return;
        }
        let key_source = KeySource::Public(committed.extended_public_key);
        // A scan answers as of a checkpoint, which can lie before a proof
        // the wallet already holds for the address. The account then keeps
        // the balance of that proof, as the seed does when the pass ends
        // (`sync_finished`): the checkpoint's would stay in the account
        // when the pass fails, or its catch-up query does, before it
        // reaches the later block.
        let balance = match committed.found.get(&p2pkh) {
            Some(held) if held.as_of_height > funds.as_of_height => held.balance,
            _ => funds.balance,
        };

        // Stage the balance update in the in-sync scratch map —
        // `sync_finished` flushes it to the committed `per_wallet`.
        self.per_wallet_in_sync
            .entry(wallet_id)
            .or_default()
            .entry(account_index)
            .or_default()
            .found
            .insert(p2pkh, funds);

        // Update key-wallet's managed account: mark the address used,
        // set its balance, and let the AddressPool generate any new
        // addresses needed to maintain the gap limit. Collect the
        // new addresses under the write lock, then release it before
        // mutating our own maps.
        let new_addresses: Vec<(AddressIndex, PlatformP2PKHAddress)> = {
            let mut wm = self.wallet_manager.write().await;
            let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
                tracing::warn!(
                    "on_address_found: wallet {} not in wallet manager",
                    hex::encode(wallet_id)
                );
                return;
            };
            // The id can name another registration of the wallet by now.
            if !self.is_bound_to(info) {
                return;
            }
            let Some(account) = ChildIndex::new(account_index).ok().and_then(|index| {
                info.core_wallet
                    .platform_payment_managed_account_at_index_mut(index)
            }) else {
                tracing::warn!(
                    "on_address_found: no platform payment account {} in wallet {}",
                    account_index,
                    hex::encode(wallet_id)
                );
                return;
            };

            account.set_address_credit_balance(p2pkh, balance, Some(&key_source));

            account
                .addresses
                .addresses()
                .iter()
                .filter_map(|(&index, addr_info)| {
                    let key = (wallet_id, account_index, index);
                    if self.pending.contains_left(&key) {
                        return None;
                    }
                    let new_p2pkh = PlatformP2PKHAddress::from_address(&addr_info.address).ok()?;
                    Some((index, new_p2pkh))
                })
                .collect()
        };

        for (index, new_p2pkh) in new_addresses {
            self.pending
                .insert((wallet_id, account_index, index), new_p2pkh);
            if let Some(account_state) = self
                .per_wallet
                .get_mut(&wallet_id)
                .and_then(|s| s.get_mut(&account_index))
            {
                account_state.addresses.insert(index, new_p2pkh);
            }
        }
    }

    async fn on_address_absent(&mut self, tag: PlatformAddressTag, address: &PlatformP2PKHAddress) {
        let p2pkh = *address;
        let (wallet_id, account_index, address_index) = tag;

        self.pending.remove_by_left(&tag);

        let Some(committed) = self
            .per_wallet
            .get(&wallet_id)
            .and_then(|s| s.get(&account_index))
        else {
            tracing::warn!(
                "on_address_absent: no tracked state for wallet {} account {}",
                hex::encode(wallet_id),
                account_index
            );
            return;
        };
        if !committed.addresses.contains_left(&address_index) {
            tracing::error!(
                "on_address_absent: (wallet={}, account={}, index={}) missing from account bimap — state drift",
                hex::encode(wallet_id),
                account_index,
                address_index
            );
            return;
        }
        self.per_wallet_in_sync
            .entry(wallet_id)
            .or_default()
            .entry(account_index)
            .or_default()
            .absent
            .insert(p2pkh);

        // Mirror `on_address_found`'s managed-account write: zero the
        // in-memory credit balance for this address so spend paths that
        // enumerate funded addresses (notably identity-creation funding)
        // stop offering a stale balance proven absent from state. Pass
        // `None` for the key source — `set_address_credit_balance` only
        // triggers gap-limit extension when an address transitions from
        // unfunded to funded, and zeroing never does, so there is no
        // gap-limit work to drive here.
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
            tracing::warn!(
                "on_address_absent: wallet {} not in wallet manager",
                hex::encode(wallet_id)
            );
            return;
        };
        // The id can name another registration of the wallet by now.
        if !self.is_bound_to(info) {
            return;
        }
        let Some(account) = ChildIndex::new(account_index).ok().and_then(|index| {
            info.core_wallet
                .platform_payment_managed_account_at_index_mut(index)
        }) else {
            tracing::warn!(
                "on_address_absent: no platform payment account {} in wallet {}",
                account_index,
                hex::encode(wallet_id)
            );
            return;
        };
        account.set_address_credit_balance(p2pkh, 0, None);
    }

    async fn sync_finished(&mut self) {
        // Flush scratch state accumulated during the pass into the
        // committed per-wallet state. `found` is merged entry-by-entry
        // (new/changed balances overwrite prior values), then every
        // address proven absent this pass is REMOVED from the committed
        // `found` map; `absent` itself is replaced wholesale since it's
        // point-in-time per-pass.
        //
        // The absent-removal is what stops a stale balance from a prior
        // chain (e.g. after a devnet reset) from being re-seeded into the
        // next incremental pass and the diagnostic surface: `found` is
        // the seed `current_balances()` hands back to the SDK, so a
        // proven-absent address that lingers there keeps reporting the
        // old balance forever.
        //
        // The two scratch sets are NOT guaranteed disjoint: the full
        // scan can prove an address absent at the trunk/branch
        // checkpoint, then incremental catch-up re-finds it (a credit op
        // between checkpoint and tip stages a fresh `found` entry
        // without retracting the earlier absent proof). The catch-up
        // find reflects the chain tip, so it wins — such addresses are
        // dropped from the absent set before it drives any removal.
        let drained = std::mem::take(&mut self.per_wallet_in_sync);
        for (wallet_id, wallet_scratch) in drained {
            let Some(wallet_state) = self.per_wallet.get_mut(&wallet_id) else {
                continue;
            };
            for (account_index, mut account_scratch) in wallet_scratch {
                let Some(account_state) = wallet_state.get_mut(&account_index) else {
                    continue;
                };
                let PerAccountInSyncPlatformAddressState { found, absent } = &mut account_scratch;
                absent.retain(|addr| !found.contains_key(addr));
                // Height-pin freshness on the merge: a pass that ran
                // against a lagging node can stage a stale-but-valid
                // absolute for a row a fresher reconcile already
                // committed (its pin is older). Keeping the fresher
                // committed entry mirrors `commit_reconciliation`'s
                // rule AND `compute_address_balance_diff`'s persist
                // guard, so the in-memory seed and the durable rows
                // never diverge over which of the two is truth.
                for (addr, incoming) in account_scratch.found {
                    match account_state.found.get(&addr) {
                        Some(existing) if existing.as_of_height > incoming.as_of_height => {}
                        _ => {
                            account_state.found.insert(addr, incoming);
                        }
                    }
                }
                // Absence carries no per-entry height, so a stale pass's
                // removal is NOT pin-guarded here; the persist diff skips
                // the durable zero for fresher-pinned rows, and the next
                // pass reconstructs the in-memory entry from a full
                // replay (base 0, pin 0 → every delta applies).
                for absent_addr in &account_scratch.absent {
                    account_state.found.remove(absent_addr);
                }
                account_state.absent = account_scratch.absent;
            }
        }
    }

    fn current_balances(
        &self,
    ) -> impl Iterator<Item = (PlatformAddressTag, PlatformP2PKHAddress, AddressFunds)> + '_ {
        self.per_wallet.iter().flat_map(|(wallet_id, state)| {
            state
                .iter()
                .flat_map(move |(&account_index, account_state)| {
                    account_state
                        .found
                        .iter()
                        .filter_map(move |(p2pkh, &funds)| {
                            let &address_index = account_state.addresses.get_by_right(p2pkh)?;
                            Some(((*wallet_id, account_index, address_index), *p2pkh, funds))
                        })
                })
        })
    }

    fn last_sync_height(&self) -> u64 {
        self.sync_height
    }

    fn last_known_recent_block_height(&self) -> u64 {
        self.last_known_recent_block
    }
}

/// Translate a state transition's proof-attested `address_infos` into
/// persistence-changeset entries, resolving each address's
/// `(account_index, address_index)` through `resolve_index`.
///
/// Non-P2PKH addresses and addresses the resolver doesn't recognise
/// (external recipients, or addresses the wallet doesn't own) are skipped.
/// Missing per-address info (`None`) maps to zero balance / zero nonce —
/// the on-chain post-transition state for an address removed from state
/// (e.g. a fully consumed input). Pure and lock-free so every caller's
/// translation is unit-testable.
///
/// `as_of_height` is the proof's block height: every produced entry is an
/// absolute attested at that height, so its funds carry it as the height
/// pin (see `AddressFunds::as_of_height`) — including removals, which are
/// equally height-attested statements.
///
/// Callers supply the resolver so every reconciliation path can resolve
/// through the provider's persisted `index <-> address` bijection —
/// covering addresses restored from disk that are no longer in a live
/// derived pool — with the live pool as fallback for addresses derived
/// since the last sync (see
/// [`PlatformPaymentAddressProvider::commit_reconciliation`]).
pub(crate) fn build_address_balance_entries(
    wallet_id: WalletId,
    resolve_index: impl Fn(&PlatformP2PKHAddress) -> Option<(u32, AddressIndex)>,
    address_infos: &AddressInfos,
    as_of_height: u64,
) -> Vec<PlatformAddressBalanceEntry> {
    let mut entries = Vec::new();
    for (addr, maybe_info) in address_infos.iter() {
        let PlatformAddress::P2pkh(hash) = addr else {
            continue;
        };
        let p2pkh = PlatformP2PKHAddress::new(*hash);
        let Some((account_index, address_index)) = resolve_index(&p2pkh) else {
            continue;
        };
        let funds = match maybe_info {
            Some(ai) => AddressFunds {
                balance: ai.balance,
                nonce: ai.nonce,
                as_of_height,
            },
            None => AddressFunds {
                balance: 0,
                nonce: 0,
                as_of_height,
            },
        };
        entries.push(PlatformAddressBalanceEntry {
            wallet_id,
            account_index,
            address_index,
            address: p2pkh,
            funds,
        });
    }
    entries
}

/// What [`PlatformPaymentAddressProvider::commit_reconciliation`] did with
/// a proof-attested `address_infos` map: the entries that survived the
/// freshness guard (already committed to the provider's `found` seed),
/// plus counters so the caller can log why entries were dropped.
#[derive(Default)]
pub(crate) struct ReconciliationOutcome {
    /// Entries to apply to the managed accounts and persist. Already
    /// committed to the provider's `found` map / bijection.
    pub(crate) entries: Vec<PlatformAddressBalanceEntry>,
    /// How many proof addresses resolved to a wallet-owned slot at all
    /// (before the freshness guard). Zero with a non-empty proof means
    /// either every address belongs to a third party or resolution failed.
    pub(crate) resolved: usize,
    /// Resolved entries dropped because the committed `found` seed already
    /// carries a higher nonce — a background sync (or a later transition)
    /// committed fresher state after this proof was produced.
    pub(crate) stale_skipped: usize,
    /// Resolved entries dropped as no-ops (funds identical to the
    /// committed seed) to avoid persister churn.
    pub(crate) unchanged_skipped: usize,
}

impl PlatformPaymentAddressProvider {
    /// Resolve a state transition's proof-attested `address_infos` for
    /// `wallet_id`, apply the freshness guard, and commit the survivors to
    /// the provider's `found` map (the sync-diff baseline and the seed
    /// [`current_balances`](AddressProvider::current_balances) hands the
    /// SDK) so reconciliation and the background sync cannot diverge.
    ///
    /// Resolution goes through the persisted `index <-> address` bijection
    /// first — covering addresses restored from disk that are no longer in
    /// a live derived pool — then falls back to `pool_indexes` (the live
    /// pools, covering addresses derived since the last sync, e.g. a fresh
    /// change address). The fallback is restricted to accounts the
    /// provider tracks: every emitted entry is committed to the `found`
    /// seed, so an account without per-account provider state resolves
    /// to nothing (it reconciles once `initialize` / `add_provider`
    /// re-snapshots the account set and the next sync runs).
    /// Pool-resolved addresses are merged into the bijection so
    /// `current_balances` can yield their committed funds.
    ///
    /// Freshness guard, per resolved entry — height-pin authority (see
    /// `AddressFunds::as_of_height`):
    /// * an entry whose pin is *below* the committed seed's pin is stale —
    ///   a sync pass or later transition already committed state attested
    ///   at a later block — and is dropped. This applies to removals too:
    ///   an older removal proof must not clobber a newer re-credit.
    /// * on equal pins (same block), the nonce breaks the tie — it only
    ///   advances on outgoing ops, so it can order same-block states but
    ///   not receive-only states across blocks (the pin does that);
    /// * entries identical to the committed seed are dropped as no-ops.
    ///
    /// Zero funds (balance 0, nonce 0 — the address was removed from
    /// Platform state, e.g. a fully consumed input) that survive the guard
    /// drop the address from `found`, mirroring the sync's absent handling.
    ///
    /// `as_of_height` is the proof's block height and becomes the pin on
    /// every committed entry.
    ///
    /// Callers must hold the provider write lock (i.e. call through
    /// `&mut self`) across this commit AND the managed-account balance
    /// write that follows, so a background sync — which holds the same
    /// lock across its scan — can never interleave between the two.
    pub(crate) fn commit_reconciliation(
        &mut self,
        wallet_id: &WalletId,
        address_infos: &AddressInfos,
        pool_indexes: &BTreeMap<PlatformP2PKHAddress, (u32, AddressIndex)>,
        as_of_height: u64,
    ) -> ReconciliationOutcome {
        let mut outcome = ReconciliationOutcome::default();
        let Some(wallet_state) = self.per_wallet.get_mut(wallet_id) else {
            return outcome;
        };

        let resolved_entries = build_address_balance_entries(
            *wallet_id,
            |p2pkh| {
                for (&account_index, account_state) in wallet_state.iter() {
                    if let Some(&address_index) = account_state.addresses.get_by_right(p2pkh) {
                        return Some((account_index, address_index));
                    }
                }
                // Pool fallback only for accounts the provider tracks —
                // an account added to the live wallet after the provider
                // snapshot has no per-account state to commit into, so
                // resolving it here would break the contract that every
                // emitted entry is committed to the `found` seed. Such
                // addresses stay unresolved until `initialize` /
                // `add_provider` re-snapshots the account set.
                pool_indexes
                    .get(p2pkh)
                    .copied()
                    .filter(|(account_index, _)| wallet_state.contains_key(account_index))
            },
            address_infos,
            as_of_height,
        );
        outcome.resolved = resolved_entries.len();

        for entry in resolved_entries {
            // The resolver only yields accounts present in `wallet_state`,
            // so a miss here is unreachable; skip defensively rather than
            // emit an entry the seed never committed.
            let Some(state) = wallet_state.get_mut(&entry.account_index) else {
                tracing::warn!(
                    account_index = entry.account_index,
                    address = %entry.address,
                    "commit_reconciliation: resolved account has no tracked \
                     provider state; dropping entry"
                );
                continue;
            };
            let existing = state.found.get(&entry.address).copied();
            // Zero funds = the address no longer exists in Platform state
            // (e.g. a fully consumed input); survivors of the freshness
            // guard drop the address from `found` below.
            let is_removal = entry.funds.balance == 0 && entry.funds.nonce == 0;
            if let Some(existing) = existing {
                // Height-pin authority: a committed absolute pinned at a
                // later block supersedes this proof — removals included
                // (an older removal must not clobber a newer re-credit).
                // Equal pins (same block) fall back to the nonce, which
                // orders same-block outgoing ops. Legacy pin-0 rows lose
                // to any pinned proof, which is the self-healing path for
                // state persisted before the pin existed.
                let stale = existing.as_of_height > entry.funds.as_of_height
                    || (existing.as_of_height == entry.funds.as_of_height
                        && existing.nonce > entry.funds.nonce);
                if stale {
                    outcome.stale_skipped += 1;
                    continue;
                }
                if existing == entry.funds {
                    outcome.unchanged_skipped += 1;
                    continue;
                }
            }
            // Derivation-index conflict: `entry.address` isn't yet in the
            // bijection, but its `address_index` already maps to a
            // DIFFERENT address. Detected BEFORE the `found` mutation
            // because a conflicting credit must not be half-applied.
            let index_conflict = state.addresses.get_by_right(&entry.address).is_none()
                && state.addresses.contains_left(&entry.address_index);

            if index_conflict && !is_removal {
                // A credit under a conflicting index: dropping it outright
                // is the only safe response. Inserting the pairing would
                // evict the existing one (`BiBTreeMap::insert` drops
                // conflicting pairs, orphaning the other address's `found`
                // entry); NOT inserting it would commit a `found` balance
                // downstream can't pair with a derivation index, so
                // `current_balances` couldn't round-trip the committed
                // seed. The address stays unresolved until `initialize` /
                // `add_provider` re-snapshots the account set.
                tracing::error!(
                    account_index = entry.account_index,
                    address_index = entry.address_index,
                    address = %entry.address,
                    "commit_reconciliation: derivation index already maps to a \
                     different address — dropping the credit reconciliation entry \
                     to avoid corrupting the bijection"
                );
                continue;
            }

            if is_removal {
                state.found.remove(&entry.address);
            } else {
                state.found.insert(entry.address, entry.funds);
            }

            if index_conflict {
                // A removal under a conflicting index: the credit case
                // already `continue`d above, so this is a zero-out. It
                // MUST still zero `found` (done) and be emitted (below) so
                // the durable persister writes the zero — otherwise a
                // stale persisted balance for this address resurrects
                // after restart. Only the bijection merge is skipped, so
                // the pre-existing `(index -> other address)` pairing
                // survives.
                tracing::warn!(
                    account_index = entry.account_index,
                    address_index = entry.address_index,
                    address = %entry.address,
                    "commit_reconciliation: derivation index already maps to a \
                     different address — applying the removal without touching \
                     the bijection so a stale persisted balance can't resurrect"
                );
            } else if state.addresses.get_by_right(&entry.address).is_none() {
                // Merge pool-resolved addresses into the bijection so
                // `current_balances` can pair the fresh funds with a
                // derivation index. The conflict guard above ruled out an
                // eviction, so this insert is always a fresh pairing.
                state.addresses.insert(entry.address_index, entry.address);
            }
            outcome.entries.push(entry);
        }
        outcome
    }
}

#[cfg(test)]
mod tests;
