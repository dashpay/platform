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
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::PlatformAddressBalanceEntry;

use super::sync::AcceptedPassBalance;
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
    /// syncs — a pass that has succeeded overwrites the entries it has a
    /// state for that is not older
    /// ([`PlatformPaymentAddressProvider::commit_pass`]), unchanged
    /// entries simply stay current, and the SDK reads directly from here
    /// via `current_balances()` to seed the next incremental pass.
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

/// Address provider covering every platform payment account across
/// every registered wallet.
///
/// Implements the SDK's [`AddressProvider`] trait by presenting a flat
/// view of pending addresses spanning all wallets.
pub(crate) struct PlatformPaymentAddressProvider {
    /// Shared wallet manager for gap-limit extension.
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Committed per-wallet tracked state — xpub + `addresses` bimap
    /// + `found` + `absent` from the last successful sync. `found`
    /// here is what [`current_balances`](Self::current_balances)
    /// hands back to the SDK to seed the next incremental pass.
    ///
    /// A pass writes no balance here while it runs: the SDK's
    /// `on_address_found` / `on_address_absent` callbacks only keep the
    /// pending set and the gap limit going, and
    /// [`commit_pass`](Self::commit_pass) writes what the wallet takes of
    /// a pass once it has succeeded. If a sync aborts mid-way, this
    /// stays as it was.
    per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState>,
    /// Pending addresses across every wallet/account, stored as a
    /// bijection so `on_address_found` can resolve the flat
    /// `AddressIndex` callback back to the full
    /// `(wallet, account, index)` triple in one lookup.
    pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress>,
    /// Incremental watermark — one global value shared across every
    /// wallet and account, since the SDK scan is one pass across the
    /// combined pending set.
    sync_height: u64,
    sync_timestamp: u64,
    last_known_recent_block: u64,
    /// Balance rows this provider committed to its seed that the store has
    /// not taken yet: each address's latest such row. See
    /// [`Self::rows_to_store`].
    unstored: BTreeMap<(WalletId, PlatformP2PKHAddress), PlatformAddressBalanceEntry>,
    /// The addresses the pass in flight has spoken for itself: those the
    /// SDK called [`on_address_found`](AddressProvider::on_address_found)
    /// or [`on_address_absent`](AddressProvider::on_address_absent) for,
    /// from its scan or from a change it applied. A pass's result also
    /// holds the balances this provider handed it and it learned nothing
    /// about; those are not here. [`Self::commit_pass`] writes a managed
    /// account only for an address in this set. Emptied when a pass is
    /// prepared and when one is committed.
    spoken_for: BTreeSet<(WalletId, PlatformP2PKHAddress)>,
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
            pending,
            sync_height: 0,
            sync_timestamp: 0,
            last_known_recent_block: 0,
            unstored: BTreeMap::new(),
            spoken_for: BTreeSet::new(),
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
            pending,
            sync_height,
            sync_timestamp,
            last_known_recent_block,
            unstored: BTreeMap::new(),
            spoken_for: BTreeSet::new(),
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
        // What a pass that failed spoke for is not what the next one does.
        self.spoken_for.clear();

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
        self.unstored.clear();
        self.spoken_for.clear();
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
        self.spoken_for.insert((wallet_id, p2pkh));

        // No balance is written here: what the pass says is taken, or
        // not, once it has succeeded (`commit_pass`). A balance written
        // now would stand even if the pass failed, and would overwrite a
        // state the wallet holds from a later block when the pass ran
        // against a lagging node.
        //
        // What cannot wait is the gap limit: the scan goes on to the
        // addresses this find exposes. So an address found used
        // (`AddressFunds::shows_use`: it holds credits, or it has spent
        // and is empty now) is marked used in key-wallet's managed
        // account, and its AddressPool generates the addresses needed to
        // maintain the gap limit. An emptied address counts: a wallet
        // restored from its seed must look past it for the funded
        // addresses after it. Collect the new addresses under the write
        // lock, then release it before mutating our own maps.
        let new_addresses: Vec<(AddressIndex, PlatformP2PKHAddress)> = {
            let mut wm = self.wallet_manager.write().await;
            let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
                tracing::warn!(
                    "on_address_found: wallet {} not in wallet manager",
                    hex::encode(wallet_id)
                );
                return;
            };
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

            if funds.shows_use() {
                account.mark_platform_address_used(&p2pkh);
                // Best effort, as when a balance write extends the gap.
                let _ = account.maintain_gap_limit(&key_source);
            }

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
        // The address is no longer pending and the pass has spoken for
        // it. That it is absent is taken, or not, once the pass has
        // succeeded (`commit_pass`), together with every other balance of
        // the pass.
        self.spoken_for.insert((wallet_id, *address));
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
    /// Takes over from `previous`, the provider this one replaces, the
    /// balances of the accounts both track: each address's funds with
    /// their height pin, and the address's place in the account's index
    /// bijection when the live pool no longer holds it.
    ///
    /// A provider is rebuilt when the wallet's account set changes
    /// (`PlatformAddressWallet::initialize`). The managed accounts and
    /// the stored rows keep their balances across that, so the seed has
    /// to as well: it is what a pass is compared with, and a pass against
    /// a lagging node would otherwise meet no pin and put a balance from
    /// before a later one back into the account and the store.
    ///
    /// The watermark is not taken over. The rebuild is there for accounts
    /// the previous provider did not track, and their addresses are only
    /// found by a scan from the start.
    pub(crate) fn carry_over_balances_from(&mut self, previous: &Self) {
        // A row the store has not taken is still owed to it.
        self.unstored = previous
            .unstored
            .iter()
            .filter(|((wallet_id, _), _)| self.per_wallet.contains_key(wallet_id))
            .map(|(key, entry)| (*key, *entry))
            .collect();
        for (wallet_id, state) in &mut self.per_wallet {
            let Some(previous_state) = previous.per_wallet.get(wallet_id) else {
                continue;
            };
            for (account_index, account_state) in state.iter_mut() {
                let Some(previous_account) = previous_state.get(account_index) else {
                    continue;
                };
                // The same index under another key is another account.
                if previous_account.extended_public_key != account_state.extended_public_key {
                    continue;
                }
                for (address, funds) in &previous_account.found {
                    if account_state.addresses.get_by_right(address).is_none() {
                        let Some(&index) = previous_account.addresses.get_by_right(address) else {
                            continue;
                        };
                        // Never evict a pairing the live pool gave: the
                        // funds of an address without an index could not
                        // be handed to a pass.
                        if account_state.addresses.contains_left(&index) {
                            continue;
                        }
                        account_state.addresses.insert(index, *address);
                    }
                    account_state.found.insert(*address, *funds);
                }
            }
        }
    }

    /// The rows to hand the store when `entries` were just committed to
    /// the seed: those, and every row an earlier store did not take, one
    /// row per address, the latest.
    ///
    /// A store can fail and keep nothing, or fail and still hold the
    /// changeset in a write buffer that a later flush writes. The wallet
    /// cannot tell which, so it does not wait for the store: what a pass or
    /// a transition's proof says is committed in memory, and a row the
    /// store did not take is kept here and sent again with the next write.
    /// Two things follow:
    ///
    /// * the seed is never behind a row the store may still write, so a
    ///   later pass is compared with what the wallet really knows;
    /// * a sync cursor reaches the store only in a changeset that also
    ///   carries every row not stored so far, so no stored cursor is ahead
    ///   of a balance that never reached the store.
    ///
    /// Call [`Self::rows_stored`] or [`Self::rows_not_stored`] with the
    /// store's answer.
    pub(crate) fn rows_to_store(
        &self,
        entries: &[PlatformAddressBalanceEntry],
    ) -> Vec<PlatformAddressBalanceEntry> {
        let mut rows = self.unstored.clone();
        for entry in entries {
            rows.insert((entry.wallet_id, entry.address), *entry);
        }
        rows.into_values().collect()
    }

    /// The store took the rows last handed out by [`Self::rows_to_store`].
    pub(crate) fn rows_stored(&mut self) {
        self.unstored.clear();
    }

    /// The store did not take `rows`, the rows last handed out by
    /// [`Self::rows_to_store`]: they go with the next write.
    pub(crate) fn rows_not_stored(&mut self, rows: &[PlatformAddressBalanceEntry]) {
        self.unstored = rows
            .iter()
            .map(|entry| ((entry.wallet_id, entry.address), *entry))
            .collect();
    }

    /// Writes what the wallet takes of a sync pass that has succeeded:
    /// `accepted`, as decided by
    /// [`accept_pass_balances`](super::sync::accept_pass_balances) against
    /// the balances this provider held before the pass.
    ///
    /// Both in-memory holders of a `P2pkh` balance are written here, and
    /// nowhere else for a pass:
    ///
    /// * the committed `found` seed, which
    ///   [`current_balances`](AddressProvider::current_balances) hands the
    ///   SDK for the next pass: every accepted address found is recorded
    ///   with its funds, and every accepted address proven absent is
    ///   REMOVED. The removal is what stops a balance from an earlier chain
    ///   (a devnet started again) from seeding the next incremental pass;
    /// * each managed account's balance, which `total_credits` and the
    ///   spend paths read: the balance found, or zero for an address proven
    ///   absent, for the accepted addresses the pass itself spoke for
    ///   (`spoken_for`: the ones the SDK called back for).
    ///
    /// The second set is narrower on purpose. A pass's result also holds
    /// the balances the provider handed it and it learned nothing about.
    /// A managed account can hold another state than the seed for such an
    /// address (a replayed changeset writes the account and not the seed),
    /// and writing the seed's copy back would undo it. And the pass can
    /// speak for an address the seed holds nothing for, or holds the same
    /// state for, where the account still has to be written: an address
    /// proven absent that a replay had funded, a balance a scan confirms
    /// after a reconciliation that never reached the account. So the
    /// account is written exactly where the SDK's callbacks used to write
    /// it, with two differences: after the pass instead of during it, and
    /// not where the wallet holds a state from a later block.
    ///
    /// An entry the wallet did not take is in neither holder, and is not
    /// handed to the store.
    ///
    /// Everything is written under one hold of the wallet-manager lock,
    /// taken first: a caller whose future is dropped while it waits for
    /// that lock has written nothing, and after it there is no point to
    /// wait at until the caller has handed the rows to the store.
    ///
    /// `absent` is replaced by the addresses this pass proved absent: it
    /// is point-in-time per pass.
    ///
    /// Callers must hold the provider write lock (i.e. call through
    /// `&mut self`) from before the pass until its changeset is stored, as
    /// `sync_balances` does, so that no reconciliation interleaves.
    pub(crate) async fn commit_pass(&mut self, accepted: &[AcceptedPassBalance]) {
        let mut wm = self.wallet_manager.write().await;
        let spoken_for = std::mem::take(&mut self.spoken_for);
        for AcceptedPassBalance {
            entry,
            proven_absent,
            ..
        } in accepted
        {
            let Some(account_state) = self
                .per_wallet
                .get_mut(&entry.wallet_id)
                .and_then(|state| state.get_mut(&entry.account_index))
            else {
                continue;
            };
            if *proven_absent {
                account_state.found.remove(&entry.address);
                account_state.absent.insert(entry.address);
            } else {
                account_state.found.insert(entry.address, entry.funds);
            }

            if !spoken_for.contains(&(entry.wallet_id, entry.address)) {
                continue;
            }
            let Some(account) = wm.get_wallet_info_mut(&entry.wallet_id).and_then(|info| {
                let index = ChildIndex::new(entry.account_index).ok()?;
                info.core_wallet
                    .platform_payment_managed_account_at_index_mut(index)
            }) else {
                tracing::warn!(
                    "commit_pass: no platform payment account {} in wallet {}",
                    entry.account_index,
                    hex::encode(entry.wallet_id)
                );
                continue;
            };
            // The key source lets an address that became funded be marked
            // used and the gap limit kept. `on_address_found` has done
            // both already; this changes nothing where it was done.
            let key_source = KeySource::Public(account_state.extended_public_key);
            account.set_address_credit_balance(
                entry.address,
                entry.funds.balance,
                (!*proven_absent).then_some(&key_source),
            );
        }
    }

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
mod tests {
    use super::*;
    use crate::wallet::platform_addresses::sync::accept_pass_balances;
    use crate::PlatformAddressChangeSet;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::Network;
    use key_wallet_manager::WalletManager;

    const WALLET: WalletId = [3u8; 32];
    const ACCOUNT: u32 = 0;

    fn test_xpub() -> ExtendedPubKey {
        let seed = [42u8; 32];
        let xprv = ExtendedPrivKey::new_master(Network::Testnet, &seed).expect("master xprv");
        ExtendedPubKey::from_priv(&xprv)
    }

    fn p2pkh(byte: u8) -> PlatformP2PKHAddress {
        PlatformP2PKHAddress::new([byte; 20])
    }

    fn funds(balance: u64, nonce: u32) -> AddressFunds {
        AddressFunds {
            balance,
            nonce,
            as_of_height: 0,
        }
    }

    fn funds_at(balance: u64, nonce: u32, as_of_height: u64) -> AddressFunds {
        AddressFunds {
            balance,
            nonce,
            as_of_height,
        }
    }

    /// Regression for the top-up reconciliation: a spent platform address
    /// that exists only in the persisted index bijection (restored from
    /// disk — not in any live derived pool) must still be resolved to its
    /// derivation index and recorded with the proof's post-spend balance.
    /// The original fix scanned only the live pool, so it left restored
    /// rows stale, preserving the phantom Platform Balance the PR targets.
    #[test]
    fn build_entries_resolves_restored_address_outside_live_pool() {
        use dash_sdk::query_types::AddressInfo;

        // Present in the persisted bijection at index 3, but NOT in a live
        // derived address pool.
        let restored = p2pkh(0x11);
        let mut bimap: BiBTreeMap<AddressIndex, PlatformP2PKHAddress> = BiBTreeMap::new();
        bimap.insert(3, restored);

        // The top-up spent it; the proof attests post-spend balance 5,
        // nonce bumped to 4.
        let restored_addr = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            restored_addr,
            Some(AddressInfo {
                address: restored_addr,
                nonce: 4,
                balance: 5,
            }),
        );

        let entries = build_address_balance_entries(
            WALLET,
            |p2pkh| bimap.get_by_right(p2pkh).map(|&idx| (ACCOUNT, idx)),
            &address_infos,
            42,
        );

        assert_eq!(
            entries.len(),
            1,
            "a restored spent address must still be reconciled"
        );
        let e = &entries[0];
        assert_eq!(e.address, restored);
        assert_eq!(e.account_index, ACCOUNT);
        assert_eq!(
            e.address_index, 3,
            "index resolved from the persisted bijection, not the live pool"
        );
        assert_eq!(
            e.funds.balance, 5,
            "records the proof's post-spend balance, not a stale value"
        );
        assert_eq!(e.funds.nonce, 4, "records the bumped nonce");
    }

    /// `transfer_address_funds` returns address info for the full
    /// `inputs ∪ outputs` set, including external recipients the wallet
    /// does not own. The builder must keep entries only for addresses the
    /// resolver recognises — persisting a recipient under a fabricated
    /// derivation index would poison the account's address map on restore.
    /// Missing per-address info maps to zero funds (the post-transition
    /// state for a fully consumed input elided from the proved set).
    #[test]
    fn build_entries_drops_unresolved_and_zeroes_missing_info() {
        use dash_sdk::query_types::AddressInfo;

        let owned = p2pkh(0x01);
        let mut bimap: BiBTreeMap<AddressIndex, PlatformP2PKHAddress> = BiBTreeMap::new();
        bimap.insert(7, owned);

        let owned_addr = PlatformAddress::P2pkh([0x01; 20]);
        let external_addr = PlatformAddress::P2pkh([0xEE; 20]);
        let mut address_infos = AddressInfos::new();
        // Fully consumed input: drive elides the info.
        address_infos.insert(owned_addr, None);
        // External recipient: resolver won't know it.
        address_infos.insert(
            external_addr,
            Some(AddressInfo {
                address: external_addr,
                nonce: 0,
                balance: 5_000_000,
            }),
        );

        let entries = build_address_balance_entries(
            WALLET,
            |p2pkh| bimap.get_by_right(p2pkh).map(|&idx| (ACCOUNT, idx)),
            &address_infos,
            42,
        );

        assert_eq!(entries.len(), 1, "external recipient must be filtered out");
        let e = &entries[0];
        assert_eq!(e.address, owned);
        assert_eq!(e.address_index, 7);
        assert_eq!(e.funds.balance, 0, "missing info means removed from state");
        assert_eq!(e.funds.nonce, 0);
    }

    /// Build a provider whose committed `per_wallet` tracks a single
    /// account on `wallet_id` with one funded address (index 0), backed
    /// by the supplied wallet manager.
    fn provider_tracking_address(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        addr: PlatformP2PKHAddress,
        f: AddressFunds,
    ) -> PlatformPaymentAddressProvider {
        let mut account_state = PerAccountPlatformAddressState::from_persisted(
            test_xpub(),
            BiBTreeMap::new(),
            BTreeMap::new(),
        );
        account_state.insert_persisted_entry(0, addr, f);

        let mut wallet_state = PerWalletPlatformAddressState::new();
        wallet_state.insert(ACCOUNT, account_state);

        let mut per_wallet = BTreeMap::new();
        per_wallet.insert(wallet_id, wallet_state);

        let mut pending = BiBTreeMap::new();
        pending.insert((wallet_id, ACCOUNT, 0u32), addr);

        PlatformPaymentAddressProvider {
            wallet_manager,
            per_wallet,
            pending,
            sync_height: 0,
            sync_timestamp: 0,
            last_known_recent_block: 0,
            unstored: BTreeMap::new(),
            spoken_for: BTreeSet::new(),
        }
    }

    /// Like [`provider_tracking_address`] but with an empty wallet
    /// manager, for what only touches the in-memory `per_wallet` map.
    fn provider_with_one_funded_address(
        addr: PlatformP2PKHAddress,
        f: AddressFunds,
    ) -> PlatformPaymentAddressProvider {
        let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
            Network::Testnet,
        )));
        provider_tracking_address(wallet_manager, WALLET, addr, f)
    }

    /// A wallet manager holding one wallet with a platform payment account
    /// whose pool was generated from [`test_xpub`], the key the providers
    /// of these tests derive from, and that wallet's id.
    fn manager_with_platform_account() -> (Arc<RwLock<WalletManager<PlatformWalletInfo>>>, WalletId)
    {
        use key_wallet::bip32::{ChildNumber, DerivationPath};
        use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType};
        use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;

        let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let wallet_id = wm
            .create_wallet_with_random_mnemonic(WalletAccountCreationOptions::None)
            .expect("create wallet");
        let info = wm.get_wallet_info_mut(&wallet_id).expect("wallet info");
        let base_path = DerivationPath::from(vec![
            ChildNumber::Hardened(ChildIndex::new_const(9)),
            ChildNumber::Hardened(ChildIndex::new_const(1)),
            ChildNumber::Hardened(ChildIndex::new_const(17)),
            ChildNumber::Hardened(ChildIndex::ZERO),
            ChildNumber::Hardened(ChildIndex::ZERO),
        ]);
        let pool = AddressPool::new(
            base_path,
            AddressPoolType::Absent,
            DEFAULT_GAP_LIMIT,
            Network::Testnet,
            &KeySource::Public(test_xpub()),
        )
        .expect("a pool generated from the public key");
        info.core_wallet
            .accounts
            .insert_platform_account(ManagedPlatformAccount::new(
                ChildIndex::ZERO,
                ChildIndex::ZERO,
                pool,
                false,
            ));
        (Arc::new(RwLock::new(wm)), wallet_id)
    }

    /// The address at `index` of the pool [`manager_with_platform_account`]
    /// generated.
    async fn pool_address(
        wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
        wallet_id: &WalletId,
        index: AddressIndex,
    ) -> PlatformP2PKHAddress {
        let wm = wallet_manager.read().await;
        let account = wm
            .get_wallet_info(wallet_id)
            .expect("wallet info")
            .core_wallet
            .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
            .expect("platform payment account");
        PlatformP2PKHAddress::from_address(&account.addresses.addresses()[&index].address)
            .expect("a P2PKH address")
    }

    /// What the managed account holds for `address`, and how many
    /// addresses its pool has.
    async fn managed_account_state(
        wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
        wallet_id: &WalletId,
        address: &PlatformP2PKHAddress,
    ) -> (u64, usize) {
        let wm = wallet_manager.read().await;
        let account = wm
            .get_wallet_info(wallet_id)
            .expect("wallet info")
            .core_wallet
            .platform_payment_managed_account_at_index(ChildIndex::new_const(ACCOUNT))
            .expect("platform payment account");
        (
            account.address_credit_balance(address),
            account.addresses.addresses().len(),
        )
    }

    /// Sets what the managed account holds for `address`.
    async fn set_managed_balance(
        wallet_manager: &RwLock<WalletManager<PlatformWalletInfo>>,
        wallet_id: &WalletId,
        address: PlatformP2PKHAddress,
        balance: u64,
    ) {
        let mut wm = wallet_manager.write().await;
        wm.get_wallet_info_mut(wallet_id)
            .expect("wallet info")
            .core_wallet
            .platform_payment_managed_account_at_index_mut(ChildIndex::new_const(ACCOUNT))
            .expect("platform payment account")
            .set_address_credit_balance(address, balance, None);
    }

    /// What `sync_balances` does with a finished pass that spoke for every
    /// address in `found` and `absent` itself (the SDK called back for
    /// each, as a scan does): decide once, from the provider's balances
    /// before the pass, and commit what is taken.
    async fn commit_a_pass(
        provider: &mut PlatformPaymentAddressProvider,
        found: &[(PlatformAddressTag, PlatformP2PKHAddress, AddressFunds)],
        absent: &[(PlatformAddressTag, PlatformP2PKHAddress)],
        checkpoint: u64,
    ) -> Vec<AcceptedPassBalance> {
        for (tag, address) in found
            .iter()
            .map(|(tag, address, _)| (tag, address))
            .chain(absent.iter().map(|(tag, address)| (tag, address)))
        {
            provider.spoken_for.insert((tag.0, *address));
        }
        commit_a_carried_pass(provider, found, absent, checkpoint).await
    }

    /// As [`commit_a_pass`], for a pass that did not speak for what its
    /// result holds: the result only carries balances the provider handed
    /// it, as an incremental pass does for every address without a change.
    async fn commit_a_carried_pass(
        provider: &mut PlatformPaymentAddressProvider,
        found: &[(PlatformAddressTag, PlatformP2PKHAddress, AddressFunds)],
        absent: &[(PlatformAddressTag, PlatformP2PKHAddress)],
        checkpoint: u64,
    ) -> Vec<AcceptedPassBalance> {
        let before: BTreeMap<PlatformAddressTag, AddressFunds> = provider
            .current_balances()
            .map(|(tag, _, funds)| (tag, funds))
            .collect();
        let accepted = accept_pass_balances(
            &before,
            &found
                .iter()
                .map(|&(tag, address, funds)| ((tag, address), funds))
                .collect(),
            &absent.iter().copied().collect(),
            checkpoint,
        );
        provider.commit_pass(&accepted).await;
        accepted
    }

    /// A pass against a lagging node reports a balance from before one the
    /// wallet already holds from a later block (a transition's proof). The
    /// wallet keeps the later one everywhere: in the seed of the next pass
    /// and in the managed account, which `total_credits` and input
    /// selection read. A pass that is not older replaces it in both.
    #[tokio::test]
    async fn should_keep_a_later_proven_balance_when_a_pass_reports_an_older_one() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        // Committed by the reconcile seam at the funding proof height.
        let funded = funds_at(9_985_071_720, 0, 379_731);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, funded);
        set_managed_balance(&wallet_manager, &wallet_id, addr, funded.balance).await;

        // The pre-funding state, found at an older checkpoint.
        let accepted = commit_a_pass(
            &mut provider,
            &[(tag, addr, funds_at(0, 0, 379_728))],
            &[],
            379_728,
        )
        .await;
        assert!(accepted.is_empty(), "the older statement is not taken");
        assert_eq!(provider.current_balances().next().expect("seed").2, funded);
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            funded.balance
        );

        // So is an absence proven at that older checkpoint.
        let accepted = commit_a_pass(&mut provider, &[], &[(tag, addr)], 379_728).await;
        assert!(accepted.is_empty(), "the older absence is not taken");
        assert_eq!(provider.current_balances().next().expect("seed").2, funded);
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            funded.balance
        );

        // A pass at a later block replaces it in both.
        let later = funds_at(5, 1, 379_740);
        commit_a_pass(&mut provider, &[(tag, addr, later)], &[], 379_740).await;
        assert_eq!(provider.current_balances().next().expect("seed").2, later);
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            5
        );
    }

    /// A pass writes no balance while it runs: what its callbacks report
    /// reaches neither the seed nor the managed account until the pass has
    /// succeeded and is committed. A pass that fails after its callbacks
    /// ran therefore changes no balance.
    #[tokio::test]
    async fn should_write_no_balance_while_a_pass_runs() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let funded_addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let gone_addr = pool_address(&wallet_manager, &wallet_id, 1).await;
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            wallet_id,
            funded_addr,
            funds(100, 1),
        );
        provider
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .insert_persisted_entry(1, gone_addr, funds(999, 3));
        set_managed_balance(&wallet_manager, &wallet_id, funded_addr, 100).await;
        set_managed_balance(&wallet_manager, &wallet_id, gone_addr, 999).await;

        provider
            .on_address_found((wallet_id, ACCOUNT, 0), &funded_addr, funds(150, 2))
            .await;
        provider
            .on_address_absent((wallet_id, ACCOUNT, 1), &gone_addr)
            .await;

        // The pass ends here without a commit, as one that failed does.
        let seed: BTreeMap<_, _> = provider
            .current_balances()
            .map(|(_, address, funds)| (address, funds))
            .collect();
        assert_eq!(seed[&funded_addr], funds(100, 1));
        assert_eq!(seed[&gone_addr], funds(999, 3));
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &funded_addr)
                .await
                .0,
            100
        );
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &gone_addr)
                .await
                .0,
            999
        );
    }

    /// A committed pass writes the seed and the managed account from the
    /// same entries: a found address with its funds, and an address proven
    /// absent as removed from the seed and zero in the managed account,
    /// which is what keeps a balance from an earlier chain from surviving
    /// a chain started again.
    #[tokio::test]
    async fn should_write_the_seed_and_the_managed_account_from_one_committed_pass() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let kept = pool_address(&wallet_manager, &wallet_id, 0).await;
        let dropped = pool_address(&wallet_manager, &wallet_id, 1).await;
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, kept, funds(100, 1));
        provider
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .insert_persisted_entry(1, dropped, funds(999, 3));
        set_managed_balance(&wallet_manager, &wallet_id, kept, 100).await;
        set_managed_balance(&wallet_manager, &wallet_id, dropped, 999).await;

        let accepted = commit_a_pass(
            &mut provider,
            &[((wallet_id, ACCOUNT, 0), kept, funds(150, 2))],
            &[((wallet_id, ACCOUNT, 1), dropped)],
            0,
        )
        .await;
        assert_eq!(accepted.len(), 2);
        assert!(accepted.iter().all(|accepted| accepted.changed));

        let account_state = provider
            .per_wallet
            .get(&wallet_id)
            .and_then(|state| state.get(&ACCOUNT))
            .expect("account state");
        assert_eq!(account_state.found().get(&kept), Some(&funds(150, 2)));
        assert!(!account_state.found().contains_key(&dropped));
        // The point-in-time absent set carries it for this pass.
        assert!(account_state.absent.contains(&dropped));
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(seed.len(), 1, "the absent address no longer seeds a pass");
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &kept)
                .await
                .0,
            150
        );
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &dropped)
                .await
                .0,
            0
        );
    }

    /// An address can land in BOTH per-pass sets: proven absent at the
    /// full-scan checkpoint, then re-found by incremental catch-up. The
    /// find reflects the chain tip, so it must win — the committed
    /// `found` keeps the fresh funds, the committed `absent` must not
    /// list the address, and the managed account holds the balance.
    #[tokio::test]
    async fn should_take_the_find_when_a_pass_also_proved_the_address_absent() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, funds(100, 1));

        commit_a_pass(
            &mut provider,
            &[(tag, addr, funds(250, 2))],
            &[(tag, addr)],
            0,
        )
        .await;

        let account_state = provider
            .per_wallet
            .get(&wallet_id)
            .and_then(|state| state.get(&ACCOUNT))
            .expect("account state");
        assert_eq!(account_state.found().get(&addr), Some(&funds(250, 2)));
        assert!(!account_state.absent.contains(&addr));
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            250
        );
    }

    /// The scan goes on to the addresses a find exposes, so a find keeps
    /// the gap limit going while the pass runs, without writing the
    /// balance: the address is marked used, the pool grows, and the new
    /// address is pending for the same pass.
    #[tokio::test]
    async fn should_extend_the_gap_on_a_find_without_writing_its_balance() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, funds(0, 0));
        let (_, pool_before) = managed_account_state(&wallet_manager, &wallet_id, &addr).await;
        assert_eq!(pool_before, DEFAULT_GAP_LIMIT as usize);

        provider
            .on_address_found((wallet_id, ACCOUNT, 0), &addr, funds(700, 0))
            .await;

        let (balance, pool_after) = managed_account_state(&wallet_manager, &wallet_id, &addr).await;
        assert_eq!(balance, 0, "no balance is written while the pass runs");
        assert_eq!(
            pool_after,
            pool_before + 1,
            "one address further than the gap after the used one"
        );
        let exposed = pool_address(&wallet_manager, &wallet_id, DEFAULT_GAP_LIMIT).await;
        assert!(
            provider.pending_addresses().any(|(tag, address)| tag
                == (wallet_id, ACCOUNT, DEFAULT_GAP_LIMIT)
                && address == exposed),
            "the exposed address is pending for the same pass"
        );

        // An address in Platform's state that neither holds credits nor
        // has spent exposes none.
        let unused = pool_address(&wallet_manager, &wallet_id, 3).await;
        provider
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .addresses
            .insert(3, unused);
        provider
            .on_address_found((wallet_id, ACCOUNT, 3), &unused, funds(0, 0))
            .await;
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .1,
            pool_after
        );
    }

    /// An address that was paid and then emptied keeps its nonce in
    /// Platform's state. Found that way it is a used address like a funded
    /// one, and the scan goes on past it: a wallet restored from its seed
    /// whose first addresses are all drained must still reach the funded
    /// ones after them.
    #[tokio::test]
    async fn should_extend_the_gap_on_a_find_of_a_drained_address() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let last = DEFAULT_GAP_LIMIT - 1;
        let drained = pool_address(&wallet_manager, &wallet_id, last).await;
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            wallet_id,
            pool_address(&wallet_manager, &wallet_id, 0).await,
            funds(0, 0),
        );
        provider
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .addresses
            .insert(last, drained);

        provider
            .on_address_found((wallet_id, ACCOUNT, last), &drained, funds(0, 4))
            .await;

        let (balance, pool) = managed_account_state(&wallet_manager, &wallet_id, &drained).await;
        assert_eq!(balance, 0);
        assert_eq!(
            pool as u32,
            last + DEFAULT_GAP_LIMIT + 1,
            "a full gap after the drained address"
        );
        assert!(
            provider
                .pending_addresses()
                .any(|(tag, _)| tag == (wallet_id, ACCOUNT, DEFAULT_GAP_LIMIT)),
            "the address after the first pool is pending for the same pass"
        );
    }

    /// The one rule of the commit: the managed account is written for the
    /// addresses the pass spoke for, where the wallet takes what it said.
    /// "The entry changed the seed" is a different question (it decides
    /// what is stored), and the two differ in both directions. Every row
    /// below is one address in one pass:
    ///
    /// | the pass                                   | changed | account written |
    /// | ------------------------------------------ | ------- | --------------- |
    /// | carried the seed's balance                 | no      | no              |
    /// | carried it under a pin the SDK filled in   | yes     | no              |
    /// | found what the seed already holds          | no      | yes             |
    /// | proved absent what the seed never held     | no      | yes, to zero    |
    /// | found another balance                      | yes     | yes             |
    /// | found a balance from before the seed's pin | not taken | no            |
    #[tokio::test]
    async fn should_write_the_account_for_what_the_pass_spoke_for_not_for_what_changed() {
        struct Case {
            name: &'static str,
            /// What the seed holds of the address, if anything.
            seed: Option<AddressFunds>,
            /// What the pass's result holds: funds found, or `None` for an
            /// address proven absent at the checkpoint.
            result: Option<AddressFunds>,
            spoken_for: bool,
            /// Whether the wallet takes it, and whether it then changes the
            /// seed.
            taken_and_changed: Option<bool>,
            /// The managed account afterwards. It held 999 before.
            account: u64,
        }
        const CHECKPOINT: u64 = 60;
        let cases = [
            Case {
                name: "carried the seed's balance",
                seed: Some(funds_at(100, 1, 50)),
                result: Some(funds_at(100, 1, 50)),
                spoken_for: false,
                taken_and_changed: Some(false),
                account: 999,
            },
            Case {
                name: "carried it under a pin the SDK filled in",
                seed: Some(funds_at(100, 1, 0)),
                result: Some(funds_at(100, 1, 50)),
                spoken_for: false,
                taken_and_changed: Some(true),
                account: 999,
            },
            Case {
                name: "found what the seed already holds",
                seed: Some(funds_at(100, 1, 50)),
                result: Some(funds_at(100, 1, 50)),
                spoken_for: true,
                taken_and_changed: Some(false),
                account: 100,
            },
            Case {
                name: "proved absent what the seed never held",
                seed: None,
                result: None,
                spoken_for: true,
                taken_and_changed: Some(false),
                account: 0,
            },
            Case {
                name: "found another balance",
                seed: Some(funds_at(100, 1, 50)),
                result: Some(funds_at(40, 2, 55)),
                spoken_for: true,
                taken_and_changed: Some(true),
                account: 40,
            },
            Case {
                name: "found a balance from before the seed's pin",
                seed: Some(funds_at(100, 1, 50)),
                result: Some(funds_at(70, 0, 45)),
                spoken_for: true,
                taken_and_changed: None,
                account: 999,
            },
        ];

        for case in cases {
            let (wallet_manager, wallet_id) = manager_with_platform_account();
            let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
            let tag = (wallet_id, ACCOUNT, 0);
            let mut provider = provider_tracking_address(
                Arc::clone(&wallet_manager),
                wallet_id,
                addr,
                case.seed.unwrap_or(funds(1, 0)),
            );
            if case.seed.is_none() {
                provider
                    .per_wallet
                    .get_mut(&wallet_id)
                    .and_then(|state| state.get_mut(&ACCOUNT))
                    .expect("account state")
                    .found
                    .clear();
            }
            set_managed_balance(&wallet_manager, &wallet_id, addr, 999).await;
            let found: Vec<_> = case
                .result
                .iter()
                .map(|funds| (tag, addr, *funds))
                .collect();
            let absent: Vec<_> = case
                .result
                .is_none()
                .then_some((tag, addr))
                .into_iter()
                .collect();

            let accepted = if case.spoken_for {
                commit_a_pass(&mut provider, &found, &absent, CHECKPOINT).await
            } else {
                commit_a_carried_pass(&mut provider, &found, &absent, CHECKPOINT).await
            };

            assert_eq!(
                accepted.first().map(|accepted| accepted.changed),
                case.taken_and_changed,
                "{}: taken, and changed",
                case.name
            );
            assert_eq!(
                managed_account_state(&wallet_manager, &wallet_id, &addr)
                    .await
                    .0,
                case.account,
                "{}: the managed account",
                case.name
            );
        }
    }

    /// A pass hands back every balance the provider gave it, also for an
    /// address it learned nothing about. Such an entry is not written to
    /// the managed account: the account can hold a later state than the
    /// seed (a replayed changeset writes the account and not the seed),
    /// and writing the seed's copy back would bring spent credits back
    /// although the address received nothing.
    #[tokio::test]
    async fn should_not_write_back_a_balance_the_pass_only_carried() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        let seed = funds_at(100, 1, 50);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, seed);
        // A changeset replayed into the wallet drained the address at a
        // later block: the account says so, the seed does not.
        set_managed_balance(&wallet_manager, &wallet_id, addr, 0).await;

        let accepted = commit_a_carried_pass(&mut provider, &[(tag, addr, seed)], &[], 0).await;

        assert_eq!(accepted.len(), 1);
        assert!(!accepted[0].changed);
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            0,
            "the pass said nothing new about the address"
        );
    }

    /// The SDK hands a balance the wallet stored without a height pin back
    /// with one it filled in (the block before the pass's start). That is
    /// the same balance, not news about the address, although its funds now
    /// differ from the seed's. The seed takes the pin; the managed account
    /// is not written, so a state a replayed changeset put there stands.
    #[tokio::test]
    async fn should_not_write_a_carried_balance_whose_pin_the_sdk_filled_in() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            wallet_id,
            addr,
            funds_at(100, 1, 0),
        );
        set_managed_balance(&wallet_manager, &wallet_id, addr, 0).await;

        let pinned = funds_at(100, 1, 50);
        let accepted = commit_a_carried_pass(&mut provider, &[(tag, addr, pinned)], &[], 0).await;

        assert!(accepted[0].changed, "the pin is new, and is stored");
        assert_eq!(provider.current_balances().next().expect("seed").2, pinned);
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            0
        );
    }

    /// A pass that speaks for an address writes the managed account also
    /// where the seed has nothing to change:
    ///
    /// * an address the seed holds nothing for, which a replayed changeset
    ///   funded in the account, proven absent: the account goes to zero;
    /// * a balance the seed already holds (a reconciliation wrote the seed
    ///   and never reached the account), confirmed by a scan: the account
    ///   gets it.
    ///
    /// Both are what the SDK's callbacks used to write while the pass ran.
    #[tokio::test]
    async fn should_write_the_account_for_what_the_pass_spoke_for_though_the_seed_does_not_change()
    {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let confirmed = pool_address(&wallet_manager, &wallet_id, 0).await;
        let gone = pool_address(&wallet_manager, &wallet_id, 1).await;
        let held = funds_at(30, 2, 70);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, confirmed, held);
        provider
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .addresses
            .insert(1, gone);
        set_managed_balance(&wallet_manager, &wallet_id, confirmed, 100).await;
        set_managed_balance(&wallet_manager, &wallet_id, gone, 100).await;

        let accepted = commit_a_pass(
            &mut provider,
            &[((wallet_id, ACCOUNT, 0), confirmed, held)],
            &[((wallet_id, ACCOUNT, 1), gone)],
            70,
        )
        .await;

        assert!(
            accepted.iter().all(|accepted| !accepted.changed),
            "nothing for the store: the seed held the one and knew nothing of the other"
        );
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &confirmed)
                .await
                .0,
            30
        );
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &gone)
                .await
                .0,
            0
        );
    }

    /// An address proven absent leaves the seed whether or not the store
    /// has anything to hear of it: a row that already held nothing would
    /// otherwise be handed to the next pass as found.
    #[tokio::test]
    async fn should_remove_an_absent_address_from_the_seed_though_nothing_changed() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            wallet_id,
            addr,
            funds_at(100, 1, 50),
        );
        provider
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .found
            .insert(addr, funds_at(0, 0, 50));

        let accepted = commit_a_pass(&mut provider, &[], &[(tag, addr)], 60).await;

        assert_eq!(accepted.len(), 1);
        assert!(!accepted[0].changed, "already empty: no zeroing row");
        assert_eq!(provider.current_balances().count(), 0);
    }

    /// What a pass spoke for is forgotten when the pass is over, committed
    /// or not: a later pass that only carries a balance does not write the
    /// account because an earlier one, or one that failed, spoke for the
    /// address.
    #[tokio::test]
    async fn should_forget_what_a_pass_spoke_for_when_it_is_over() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        let seed = funds_at(100, 1, 50);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, seed);

        // A pass that fails after its callbacks ran.
        provider.on_address_found(tag, &addr, seed).await;
        assert!(!provider.spoken_for.is_empty());
        provider.prepare_for_sync().await.expect("prepare");
        assert!(provider.spoken_for.is_empty());

        // A pass that is committed.
        commit_a_pass(&mut provider, &[(tag, addr, seed)], &[], 0).await;
        assert!(provider.spoken_for.is_empty());
        set_managed_balance(&wallet_manager, &wallet_id, addr, 0).await;
        commit_a_carried_pass(&mut provider, &[(tag, addr, seed)], &[], 0).await;
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            0
        );
    }

    /// A provider rebuilt for a changed account set keeps what the wallet
    /// held of the accounts that are still there, pins included, so the
    /// first pass after the rebuild is still compared with it: a scan
    /// that only reaches a block before a reconciled spend does not put
    /// the balance from before the spend back. The watermark starts over.
    #[tokio::test]
    async fn should_keep_balances_and_pins_across_a_provider_rebuild() {
        let (wallet_manager, wallet_id) = manager_with_platform_account();
        let addr = pool_address(&wallet_manager, &wallet_id, 0).await;
        let tag = (wallet_id, ACCOUNT, 0);
        // An address the live pool no longer holds, kept by its index.
        let outside_pool = p2pkh(0x77);
        let after_spend = funds_at(40, 2, 105);
        let mut previous =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, after_spend);
        previous
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .insert_persisted_entry(900, outside_pool, funds_at(7, 0, 90));
        previous.set_stored_sync_state(105, 1_700_000_000, 100);
        set_managed_balance(&wallet_manager, &wallet_id, addr, 40).await;

        // What `PlatformAddressWallet::initialize` does: a fresh provider
        // of the same account, taking over from the one it replaces.
        let mut rebuilt =
            provider_tracking_address(Arc::clone(&wallet_manager), wallet_id, addr, funds(0, 0));
        rebuilt
            .per_wallet
            .get_mut(&wallet_id)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .found
            .clear();
        rebuilt.carry_over_balances_from(&previous);

        let seed: BTreeMap<_, _> = rebuilt
            .current_balances()
            .map(|(tag, address, funds)| (address, (tag, funds)))
            .collect();
        assert_eq!(seed[&addr], (tag, after_spend));
        assert_eq!(
            seed[&outside_pool],
            ((wallet_id, ACCOUNT, 900), funds_at(7, 0, 90))
        );
        assert_eq!(rebuilt.last_sync_height(), 0, "the next pass scans");

        // The first scan after the rebuild only reaches block 103.
        let accepted = commit_a_pass(
            &mut rebuilt,
            &[(tag, addr, funds_at(100, 1, 103))],
            &[],
            103,
        )
        .await;
        assert!(accepted.is_empty(), "the balance from before the spend");
        assert_eq!(
            managed_account_state(&wallet_manager, &wallet_id, &addr)
                .await
                .0,
            40
        );
    }

    /// The wallet's own rebuild (`initialize`, which `add_provider` calls
    /// when an account is added) takes the balances over: after it, the
    /// provider still holds the state a transition's proof showed, with
    /// its pin, and starts its watermark over.
    #[tokio::test]
    async fn should_keep_a_reconciled_balance_when_the_wallet_rebuilds_its_provider() {
        use crate::test_support::{mnemonic_wallet_manager, platform_address_wallet_in};
        use dash_sdk::query_types::AddressInfo;

        let (wallet_manager, wallet_id, _, _) = mnemonic_wallet_manager(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon \
             abandon about",
        )
        .await;
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let wallet = platform_address_wallet_in(sdk, Arc::clone(&wallet_manager), wallet_id);
        wallet.initialize().await;
        let (account_index, address) = {
            let guard = wallet.provider.read().await;
            let state = guard
                .as_ref()
                .expect("a provider")
                .per_wallet_state(&wallet_id)
                .expect("the wallet's state");
            let (&account_index, account_state) =
                state.iter().next().expect("a platform payment account");
            let (_, &address) = account_state
                .addresses()
                .iter()
                .next()
                .expect("a derived address");
            (account_index, address)
        };
        let spent = PlatformAddress::P2pkh(address.to_bytes());
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            spent,
            Some(AddressInfo {
                address: spent,
                nonce: 2,
                balance: 40,
            }),
        );
        wallet
            .reconcile_address_infos(&address_infos, 105, "test spend")
            .await;

        wallet.add_provider(account_index).await.expect("rebuilds");

        let guard = wallet.provider.read().await;
        let provider = guard.as_ref().expect("a provider");
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(seed.len(), 1);
        assert_eq!(seed[0].1, address);
        assert_eq!(seed[0].2, funds_at(40, 2, 105));
        assert_eq!(provider.last_sync_height(), 0, "the next pass scans");
    }

    /// Another account under the same index (another key) takes nothing
    /// over.
    #[tokio::test]
    async fn should_carry_nothing_over_to_an_account_of_another_key() {
        let wallet_manager = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
            Network::Testnet,
        )));
        let addr = p2pkh(1);
        let previous = provider_tracking_address(
            Arc::clone(&wallet_manager),
            WALLET,
            addr,
            funds_at(40, 2, 105),
        );
        let mut rebuilt =
            provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(0, 0));
        let account_state = rebuilt
            .per_wallet
            .get_mut(&WALLET)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state");
        account_state.found.clear();
        let other_seed = [43u8; 32];
        account_state.extended_public_key = ExtendedPubKey::from_priv(
            &ExtendedPrivKey::new_master(Network::Testnet, &other_seed).expect("master xprv"),
        );

        rebuilt.carry_over_balances_from(&previous);

        assert_eq!(rebuilt.current_balances().count(), 0);
    }

    /// Records every changeset handed to `store`, so a test can assert what
    /// the reconciliation actually persisted.
    #[derive(Default)]
    struct CapturingPersister {
        stored: std::sync::Mutex<Vec<crate::changeset::PlatformWalletChangeSet>>,
    }

    impl crate::changeset::PlatformWalletPersistence for CapturingPersister {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            self.stored.lock().expect("persister mutex").push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }

        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(crate::changeset::ClientStartState::default())
        }
    }

    /// Wallet wired to a capturing persister — the shared fixture for the
    /// reconciliation-seam tests below. `reconcile_address_infos` only
    /// touches provider / wallet_manager / persister; the rest mirrors the
    /// short-circuit fixture.
    async fn reconcile_seam_wallet(
        recorder: Arc<dyn crate::changeset::PlatformWalletPersistence>,
    ) -> (
        crate::wallet::platform_addresses::PlatformAddressWallet,
        Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    ) {
        use crate::broadcaster::SpvBroadcaster;
        use crate::events::PlatformEventManager;
        use crate::spv::SpvRuntime;
        use crate::wallet::asset_lock::manager::AssetLockManager;
        use crate::wallet::persister::WalletPersister;
        use crate::wallet::platform_addresses::PlatformAddressWallet;
        use tokio::sync::Notify;

        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let wallet_manager = Arc::new(RwLock::new(WalletManager::new(sdk.network)));
        let persister = WalletPersister::new(WALLET, recorder);
        let event_manager = Arc::new(PlatformEventManager::new(Vec::new()));
        let spv = Arc::new(SpvRuntime::new(Arc::clone(&wallet_manager), event_manager));
        let broadcaster = Arc::new(SpvBroadcaster::new(spv));
        let asset_locks = Arc::new(AssetLockManager::new(
            Arc::clone(&sdk),
            Arc::clone(&wallet_manager),
            WALLET,
            Arc::new(Notify::new()),
            broadcaster,
            persister.clone(),
        ));
        let wallet = PlatformAddressWallet::new(
            sdk,
            Arc::clone(&wallet_manager),
            WALLET,
            asset_locks,
            persister,
        );
        (wallet, wallet_manager)
    }

    /// How a [`ModelStore`] answers the next store.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    enum StoreMode {
        /// Takes the changeset, after everything it still holds buffered.
        #[default]
        Accept,
        /// Fails and keeps nothing of the changeset.
        RefuseAndDrop,
        /// Fails and keeps the changeset in its write buffer, to be written
        /// before the next changeset it takes, as SQLite does after a
        /// write that failed for a reason that can pass.
        RefuseAndKeep,
    }

    /// What reached the disk of a [`ModelStore`].
    #[derive(Default)]
    struct ModelDisk {
        rows: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
        sync_height: u64,
        buffered: Vec<PlatformAddressChangeSet>,
    }

    /// A store of platform address rows as the SQLite store keeps them:
    /// changesets are applied in the order they were handed in, a row is
    /// replaced by a later row of its address without comparing heights,
    /// and the sync height only moves up.
    #[derive(Default)]
    struct ModelStore {
        mode: std::sync::Mutex<StoreMode>,
        disk: std::sync::Mutex<ModelDisk>,
    }

    impl ModelStore {
        fn answer_with(&self, mode: StoreMode) {
            *self.mode.lock().expect("mode") = mode;
        }

        /// The balance rows on disk that hold anything, and the sync
        /// height on disk.
        fn on_disk(&self) -> (BTreeMap<PlatformP2PKHAddress, AddressFunds>, u64) {
            let disk = self.disk.lock().expect("disk");
            (
                disk.rows
                    .iter()
                    .filter(|(_, funds)| funds.balance != 0 || funds.nonce != 0)
                    .map(|(address, funds)| (*address, *funds))
                    .collect(),
                disk.sync_height,
            )
        }
    }

    impl crate::changeset::PlatformWalletPersistence for ModelStore {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            let Some(changeset) = changeset.platform_addresses else {
                return Ok(());
            };
            let refused = || {
                Err(crate::changeset::PersistenceError::backend(
                    std::io::Error::other("the store refuses"),
                ))
            };
            let mut disk = self.disk.lock().expect("disk");
            match *self.mode.lock().expect("mode") {
                StoreMode::RefuseAndDrop => refused(),
                StoreMode::RefuseAndKeep => {
                    disk.buffered.push(changeset);
                    refused()
                }
                StoreMode::Accept => {
                    let mut batch = std::mem::take(&mut disk.buffered);
                    batch.push(changeset);
                    for changeset in batch {
                        for entry in changeset.addresses {
                            disk.rows.insert(entry.address, entry.funds);
                        }
                        if let Some(height) = changeset.sync_height {
                            disk.sync_height = disk.sync_height.max(height);
                        }
                    }
                    Ok(())
                }
            }
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }

        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(crate::changeset::ClientStartState::default())
        }
    }

    /// A finished pass that found `found` and moved the cursor to
    /// `new_sync_height`.
    fn pass_result(
        found: &[(PlatformAddressTag, PlatformP2PKHAddress, AddressFunds)],
        new_sync_height: u64,
    ) -> AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress> {
        let mut result = AddressSyncResult::new();
        for &(tag, address, funds) in found {
            result.found.insert((tag, address), funds);
        }
        result.new_sync_height = new_sync_height;
        result
    }

    /// What `sync_balances` does once the SDK has returned `result`.
    async fn take_a_pass(
        wallet: &crate::wallet::platform_addresses::PlatformAddressWallet,
        provider: &mut PlatformPaymentAddressProvider,
        result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
    ) {
        let before: BTreeMap<PlatformAddressTag, AddressFunds> = provider
            .current_balances()
            .map(|(tag, _, funds)| (tag, funds))
            .collect();
        wallet.take_pass(provider, &before, result).await;
    }

    /// The seed of `provider`, by address.
    fn seed_of(
        provider: &PlatformPaymentAddressProvider,
    ) -> BTreeMap<PlatformP2PKHAddress, AddressFunds> {
        provider
            .current_balances()
            .map(|(_, address, funds)| (address, funds))
            .collect()
    }

    /// A pass the store does not take is taken by the wallet all the same:
    /// the seed and the cursor move. Its rows are owed to the store and go
    /// with the next write, in the changeset that carries the next cursor,
    /// so no cursor is stored past a change whose balance did not reach
    /// the store.
    #[tokio::test]
    async fn should_send_the_rows_of_a_pass_the_store_refused_with_the_next_write() {
        let store = Arc::new(ModelStore::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(store.clone()).await;
        let (paid_addr, other_addr) = (p2pkh(0x11), p2pkh(0x22));
        let (paid_tag, other_tag) = ((WALLET, ACCOUNT, 0), (WALLET, ACCOUNT, 1));
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            WALLET,
            paid_addr,
            funds_at(100, 1, 50),
        );
        provider
            .per_wallet
            .get_mut(&WALLET)
            .and_then(|state| state.get_mut(&ACCOUNT))
            .expect("account state")
            .insert_persisted_entry(1, other_addr, funds_at(7, 0, 50));
        provider.set_stored_sync_state(51, 0, 0);

        store.answer_with(StoreMode::RefuseAndDrop);
        let paid = funds_at(60, 2, 70);
        take_a_pass(
            &wallet,
            &mut provider,
            &pass_result(&[(paid_tag, paid_addr, paid)], 71),
        )
        .await;
        assert_eq!(seed_of(&provider)[&paid_addr], paid, "the wallet took it");
        assert_eq!(provider.last_sync_height(), 71);
        assert_eq!(store.on_disk(), (BTreeMap::new(), 0), "the store did not");

        // The next pass changes another address only.
        store.answer_with(StoreMode::Accept);
        let other = funds_at(9, 0, 80);
        take_a_pass(
            &wallet,
            &mut provider,
            &pass_result(&[(other_tag, other_addr, other)], 81),
        )
        .await;
        assert_eq!(
            store.on_disk(),
            (BTreeMap::from([(paid_addr, paid), (other_addr, other)]), 81)
        );
        assert!(provider.unstored.is_empty());
    }

    /// A store can refuse a pass and still hold it in its write buffer.
    /// The pass saw a credit at 55 and a spend at 60. The next pass is
    /// answered by a node that has only seen the credit. The wallet took
    /// the first pass, so the second is older than what it holds and is
    /// not taken, and what reaches the disk in the end is the balance
    /// after the spend with the cursor past it, never the balance from
    /// before the spend under that cursor.
    #[tokio::test]
    async fn should_not_store_a_balance_from_before_a_spend_after_a_refused_write() {
        let store = Arc::new(ModelStore::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(store.clone()).await;
        let addr = p2pkh(0x11);
        let tag = (WALLET, ACCOUNT, 0);
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            WALLET,
            addr,
            funds_at(100, 1, 50),
        );
        provider.set_stored_sync_state(51, 0, 0);

        store.answer_with(StoreMode::RefuseAndKeep);
        let after_spend = funds_at(20, 2, 60);
        take_a_pass(
            &wallet,
            &mut provider,
            &pass_result(&[(tag, addr, after_spend)], 61),
        )
        .await;

        store.answer_with(StoreMode::Accept);
        let after_credit_only = funds_at(150, 1, 55);
        take_a_pass(
            &wallet,
            &mut provider,
            // A pass never returns a cursor below the one it started from.
            &pass_result(&[(tag, addr, after_credit_only)], 61),
        )
        .await;

        assert_eq!(seed_of(&provider)[&addr], after_spend);
        assert_eq!(store.on_disk(), (BTreeMap::from([(addr, after_spend)]), 61));
    }

    /// A pass can take the very state a transition's proof later shows and
    /// fail to store it. The proof then changes nothing, and its row is
    /// still owed to the store. The reconciliation stores the owed row and
    /// says whether the store took it: its caller marks an asset lock
    /// consumed on that answer, which cannot be undone, so "nothing
    /// changed" must not read as "stored" while the balance is only in
    /// memory.
    #[tokio::test]
    async fn should_store_owed_rows_and_say_so_when_a_proof_changes_nothing() {
        use dash_sdk::query_types::AddressInfo;

        let store = Arc::new(ModelStore::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(store.clone()).await;
        let addr = p2pkh(0x11);
        let tag = (WALLET, ACCOUNT, 0);
        let provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            WALLET,
            addr,
            funds_at(100, 0, 50),
        );
        *wallet.provider.write().await = Some(provider);
        let credited = funds_at(160, 0, 70);
        let recipient = PlatformAddress::P2pkh([0x11; 20]);
        let mut proof = AddressInfos::new();
        proof.insert(
            recipient,
            Some(AddressInfo {
                address: recipient,
                nonce: credited.nonce,
                balance: credited.balance,
            }),
        );

        // The pass sees the credit first, and the store refuses its write.
        store.answer_with(StoreMode::RefuseAndDrop);
        {
            let mut guard = wallet.provider.write().await;
            let provider = guard.as_mut().expect("provider");
            take_a_pass(
                &wallet,
                provider,
                &pass_result(&[(tag, addr, credited)], 71),
            )
            .await;
        }

        // The proof shows the same state while the store still refuses.
        let (changed, persisted) = wallet
            .reconcile_address_infos_with_persistence(&proof, 70, "top-up")
            .await;
        assert!(changed.addresses.is_empty(), "the proof changed nothing");
        assert!(!persisted, "the credited balance is not in the store");
        assert_eq!(store.on_disk().0, BTreeMap::new());

        // Asked again once the store takes writes.
        store.answer_with(StoreMode::Accept);
        let (_, persisted) = wallet
            .reconcile_address_infos_with_persistence(&proof, 70, "top-up")
            .await;
        assert!(persisted);
        assert_eq!(store.on_disk().0, BTreeMap::from([(addr, credited)]));

        // With nothing changed and nothing owed there is nothing to store.
        store.answer_with(StoreMode::RefuseAndDrop);
        let (_, persisted) = wallet
            .reconcile_address_infos_with_persistence(&proof, 70, "top-up")
            .await;
        assert!(persisted);
    }

    /// The rows of a transition's proof that the store did not take go
    /// with the next write too, a pass's or another proof's.
    #[tokio::test]
    async fn should_send_the_rows_of_a_reconciliation_the_store_refused_with_the_next_write() {
        use dash_sdk::query_types::AddressInfo;

        let store = Arc::new(ModelStore::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(store.clone()).await;
        let addr = p2pkh(0x11);
        let provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            WALLET,
            addr,
            funds_at(100, 1, 50),
        );
        *wallet.provider.write().await = Some(provider);
        let spent = PlatformAddress::P2pkh([0x11; 20]);
        let proof = |balance, nonce| {
            let mut infos = AddressInfos::new();
            infos.insert(
                spent,
                Some(AddressInfo {
                    address: spent,
                    nonce,
                    balance,
                }),
            );
            infos
        };

        store.answer_with(StoreMode::RefuseAndDrop);
        wallet
            .reconcile_address_infos(&proof(5, 2), 60, "spend")
            .await;
        assert_eq!(store.on_disk().0, BTreeMap::new());

        // A pass that changes nothing still has a cursor to store.
        store.answer_with(StoreMode::Accept);
        let mut guard = wallet.provider.write().await;
        let provider = guard.as_mut().expect("provider");
        take_a_pass(&wallet, provider, &pass_result(&[], 61)).await;

        assert_eq!(
            store.on_disk(),
            (BTreeMap::from([(addr, funds_at(5, 2, 60))]), 61)
        );
    }

    /// Whatever the store does with each write (takes it, refuses and
    /// drops it, refuses and writes it later), and whether a pass is
    /// answered by a node at the tip or by one that lags, the disk and the
    /// wallet agree whenever the store has just taken a write: every
    /// balance on disk is the one the wallet holds, and the cursor on disk
    /// is the wallet's. And the wallet never goes back: a balance it holds
    /// is always the latest the chain had when a pass or a proof last
    /// showed it.
    #[tokio::test]
    async fn should_keep_the_disk_and_the_wallet_in_step_whatever_the_store_does() {
        use dash_sdk::query_types::AddressInfo;

        const ADDRESSES: u8 = 4;
        // A small deterministic generator: the test must fail the same way
        // every time.
        struct Lcg(u64);
        impl Lcg {
            fn next(&mut self, below: u64) -> u64 {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (self.0 >> 33) % below
            }
        }

        for seed in 0..400u64 {
            let mut random = Lcg(seed);
            let store = Arc::new(ModelStore::default());
            let (wallet, wallet_manager) = reconcile_seam_wallet(store.clone()).await;
            let address = |index: u8| p2pkh(0x10 + index);
            let tag = |index: u8| (WALLET, ACCOUNT, u32::from(index));
            let mut provider = provider_tracking_address(
                Arc::clone(&wallet_manager),
                WALLET,
                address(0),
                funds(0, 0),
            );
            {
                let account_state = provider
                    .per_wallet
                    .get_mut(&WALLET)
                    .and_then(|state| state.get_mut(&ACCOUNT))
                    .expect("account state");
                account_state.found.clear();
                for index in 1..ADDRESSES {
                    account_state
                        .addresses
                        .insert(u32::from(index), address(index));
                }
            }
            *wallet.provider.write().await = Some(provider);

            // The chain: what each address holds at each height so far.
            let mut height = 10u64;
            let mut chain: BTreeMap<u8, Vec<AddressFunds>> = BTreeMap::new();
            let mut latest_shown: BTreeMap<PlatformP2PKHAddress, AddressFunds> = BTreeMap::new();

            for step in 0..24 {
                height += 1 + random.next(3);
                let index = random.next(u64::from(ADDRESSES)) as u8;
                let nonce = chain
                    .get(&index)
                    .and_then(|states| states.last())
                    .map_or(0, |funds| funds.nonce);
                let state = AddressFunds {
                    balance: 1 + random.next(1_000),
                    nonce: nonce + random.next(2) as u32,
                    as_of_height: height,
                };
                chain.entry(index).or_default().push(state);

                store.answer_with(match random.next(4) {
                    0 => StoreMode::RefuseAndDrop,
                    1 => StoreMode::RefuseAndKeep,
                    _ => StoreMode::Accept,
                });
                let context = format!("seed {seed}, step {step}");
                if random.next(4) == 0 {
                    // The wallet's own transition: a proof of the address.
                    let platform_address = PlatformAddress::P2pkh(address(index).to_bytes());
                    let mut infos = AddressInfos::new();
                    infos.insert(
                        platform_address,
                        Some(AddressInfo {
                            address: platform_address,
                            nonce: state.nonce,
                            balance: state.balance,
                        }),
                    );
                    wallet.reconcile_address_infos(&infos, height, "test").await;
                    latest_shown.insert(address(index), state);
                } else {
                    // A pass, answered at the tip or by a node that lags:
                    // each address as it was at the height the node is at.
                    let lag = if random.next(3) == 0 {
                        1 + random.next(6)
                    } else {
                        0
                    };
                    let node_height = height.saturating_sub(lag);
                    let found: Vec<_> = chain
                        .iter()
                        .filter_map(|(index, states)| {
                            states
                                .iter()
                                .rev()
                                .find(|funds| funds.as_of_height <= node_height)
                                .map(|funds| (tag(*index), address(*index), *funds))
                        })
                        .collect();
                    for (_, address, funds) in &found {
                        let shown = latest_shown.entry(*address).or_insert(*funds);
                        if funds.as_of_height > shown.as_of_height {
                            *shown = *funds;
                        }
                    }
                    let mut guard = wallet.provider.write().await;
                    let provider = guard.as_mut().expect("provider");
                    // A pass never returns a cursor below the one it
                    // started from.
                    let cursor = provider.last_sync_height().max(node_height + 1);
                    take_a_pass(&wallet, provider, &pass_result(&found, cursor)).await;
                }

                let guard = wallet.provider.read().await;
                let provider = guard.as_ref().expect("provider");
                assert_eq!(
                    seed_of(provider),
                    latest_shown,
                    "{context}: the wallet holds the latest state it was shown"
                );
                if *store.mode.lock().expect("mode") == StoreMode::Accept {
                    let (rows, sync_height) = store.on_disk();
                    assert_eq!(
                        rows,
                        seed_of(provider),
                        "{context}: the disk holds what the wallet holds"
                    );
                    assert!(
                        sync_height <= provider.last_sync_height(),
                        "{context}: no cursor on disk ahead of the wallet's"
                    );
                }
            }
        }
    }

    /// Integration regression for the reconciliation *contract* — not
    /// just the pure entry builder. `reconcile_address_infos` must build
    /// AND **persist** a `PlatformAddressChangeSet` carrying the proof's
    /// post-spend balance for a spent address resolved via the provider's
    /// persisted state. The reported bug was the *missing persist* (the SDK's
    /// `address_infos` were discarded), so this pins that `store` actually
    /// fires with the decremented entry — a helper-only test would still pass
    /// if `reconcile_address_infos` stopped persisting.
    #[tokio::test]
    async fn reconcile_address_infos_persists_decremented_balance() {
        use dash_sdk::query_types::AddressInfo;

        let recorder = Arc::new(CapturingPersister::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(recorder.clone()).await;

        // The provider knows the spent address via its persisted bijection
        // (pre-spend balance 100).
        let addr = p2pkh(0x11);
        let provider =
            provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(100, 1));
        *wallet.provider.write().await = Some(provider);

        // The top-up spent it; the proof attests post-spend balance 5, nonce 4.
        let spent = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            spent,
            Some(AddressInfo {
                address: spent,
                nonce: 4,
                balance: 5,
            }),
        );

        wallet
            .reconcile_address_infos(&address_infos, 42, "test top-up")
            .await;

        // The reconciliation must have PERSISTED the decremented entry — the
        // contract the original bug broke by discarding `address_infos`.
        // Scope the std mutex guard so it isn't held across the provider
        // read await below.
        {
            let stored = recorder.stored.lock().expect("persister mutex");
            let entry = stored
                .iter()
                .filter_map(|cs| cs.platform_addresses.as_ref())
                .flat_map(|pa| pa.addresses.iter())
                .find(|e| e.address == addr)
                .expect("a persisted platform-address entry for the spent address");
            assert_eq!(entry.account_index, ACCOUNT);
            assert_eq!(
                entry.funds.balance, 5,
                "persists the proof's post-spend balance, not the stale pre-spend value"
            );
            assert_eq!(entry.funds.nonce, 4, "persists the bumped nonce");
        }

        // ...and the provider's committed `found` seed — the sync-diff
        // baseline and the seed `current_balances()` hands the SDK — must
        // agree with what was just applied, so reconciliation and the
        // background sync stop diverging.
        let guard = wallet.provider.read().await;
        let seed: Vec<_> = guard
            .as_ref()
            .expect("provider present")
            .current_balances()
            .collect();
        assert_eq!(seed.len(), 1);
        assert_eq!(
            seed[0].2,
            funds_at(5, 4, 42),
            "committed found seed must carry the reconciled funds pinned \
             at the proof height"
        );
    }

    /// ADDR-09, credit side: a committed credit is pinned at the proof
    /// height (`AddressFunds::as_of_height`), which is what stops the
    /// sync's delta replay from re-applying the on-chain `AddToCredits`
    /// on top of the just-committed absolute — so the seam does not
    /// need to invalidate the incremental watermark (a forced full
    /// rescan could not protect the rescan itself from the same
    /// replay). The fast incremental cadence is preserved for every
    /// flow.
    #[tokio::test]
    async fn reconcile_pins_committed_credit_and_keeps_watermark() {
        use dash_sdk::query_types::AddressInfo;

        let recorder = Arc::new(CapturingPersister::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(recorder).await;

        // Mid-incremental-sync provider: non-zero watermark, pre-credit
        // seed balance 100 at nonce 1.
        let addr = p2pkh(0x11);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(100, 1));
        provider.set_stored_sync_state(10, 20, 30);
        *wallet.provider.write().await = Some(provider);

        // A transition credited the address (delta on-chain); the proof
        // attests the post-credit ABSOLUTE balance 600. Output credits
        // leave the address nonce untouched, so it stays at 1.
        let credited = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            credited,
            Some(AddressInfo {
                address: credited,
                nonce: 1,
                balance: 600,
            }),
        );
        let cs = wallet
            .reconcile_address_infos(&address_infos, 42, "test credit")
            .await;
        assert_eq!(cs.addresses.len(), 1, "the credit must be committed");
        assert_eq!(
            cs.addresses[0].funds,
            funds_at(600, 1, 42),
            "the persisted entry must carry the proof-height pin — the \
             sync's replay gate reads it to drop the on-chain credit delta"
        );

        let guard = wallet.provider.read().await;
        let provider = guard.as_ref().expect("provider present");
        assert_eq!(
            provider.last_sync_timestamp(),
            Some(20),
            "a committed credit must keep the incremental watermark — the \
             pin, not a forced full rescan, is what prevents the ADDR-09 \
             double-count"
        );
        assert_eq!(provider.last_sync_height(), 10);
        assert_eq!(provider.last_known_recent_block(), 30);
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(seed.len(), 1);
        assert_eq!(
            seed[0].2,
            funds_at(600, 1, 42),
            "the committed found seed must carry the pinned funds"
        );
    }

    /// Drain side: an input-only reconciliation (e.g. an
    /// external-recipient transfer or a withdrawal) keeps the incremental
    /// watermark, exactly as before the pin existed. Inputs are recorded
    /// on-chain as absolute `SetBalanceToAddress` ops; the pin makes them
    /// (and any future change output) replay-safe without touching the
    /// sync cadence.
    #[tokio::test]
    async fn reconcile_keeps_watermark_on_input_only_drain() {
        use dash_sdk::query_types::AddressInfo;

        let recorder = Arc::new(CapturingPersister::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(recorder).await;

        let addr = p2pkh(0x11);
        let mut provider =
            provider_tracking_address(Arc::clone(&wallet_manager), WALLET, addr, funds(100, 1));
        provider.set_stored_sync_state(10, 20, 30);
        *wallet.provider.write().await = Some(provider);

        // A spend drained the address: absolute post-spend balance 5,
        // bumped input nonce 4. No credited outputs declared.
        let spent = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            spent,
            Some(AddressInfo {
                address: spent,
                nonce: 4,
                balance: 5,
            }),
        );

        let cs = wallet
            .reconcile_address_infos(&address_infos, 42, "test drain")
            .await;
        assert_eq!(cs.addresses.len(), 1, "the drain must be committed");

        let guard = wallet.provider.read().await;
        let provider = guard.as_ref().expect("provider present");
        assert_eq!(
            provider.last_sync_timestamp(),
            Some(20),
            "input-only reconciliation must keep the incremental watermark"
        );
        assert_eq!(provider.last_sync_height(), 10);
        assert_eq!(provider.last_known_recent_block(), 30);
    }

    /// No-op skip: a proof entry identical to the committed seed —
    /// including the pin — is dropped (`unchanged_skipped`) instead of
    /// re-committed, avoiding persister churn when a background sync
    /// already applied this credit at the same height.
    #[tokio::test]
    async fn reconcile_skips_entry_identical_to_committed_seed() {
        use dash_sdk::query_types::AddressInfo;

        let recorder = Arc::new(CapturingPersister::default());
        let (wallet, wallet_manager) = reconcile_seam_wallet(recorder).await;

        // Seed already carries the post-credit state (600, nonce 1)
        // pinned at the same height this reconcile will use — the
        // background sync applied the credit before this reconcile ran.
        let addr = p2pkh(0x11);
        let mut provider = provider_tracking_address(
            Arc::clone(&wallet_manager),
            WALLET,
            addr,
            funds_at(600, 1, 42),
        );
        provider.set_stored_sync_state(10, 20, 30);
        *wallet.provider.write().await = Some(provider);

        let credited = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            credited,
            Some(AddressInfo {
                address: credited,
                nonce: 1,
                balance: 600,
            }),
        );
        let cs = wallet
            .reconcile_address_infos(&address_infos, 42, "test unchanged")
            .await;
        assert!(
            cs.addresses.is_empty(),
            "unchanged entry must be skipped, not re-committed"
        );

        let guard = wallet.provider.read().await;
        let provider = guard.as_ref().expect("provider present");
        assert_eq!(
            provider.last_sync_timestamp(),
            Some(20),
            "a no-op reconcile must leave the sync watermark untouched"
        );
    }

    /// Freshness guard: an entry whose nonce is below the committed seed's
    /// (a background sync — or a later transition — already committed
    /// fresher state) must be dropped, not applied over the fresher value.
    #[test]
    fn commit_reconciliation_drops_stale_nonce() {
        use dash_sdk::query_types::AddressInfo;

        let addr = p2pkh(0x11);
        // Committed seed already at nonce 5 (e.g. the 15s background sync
        // landed a fresher state while the proof was in flight).
        let mut provider = provider_with_one_funded_address(addr, funds(700, 5));

        let spent = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            spent,
            Some(AddressInfo {
                address: spent,
                nonce: 3,
                balance: 100,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 0);

        assert_eq!(outcome.resolved, 1);
        assert_eq!(outcome.stale_skipped, 1);
        assert!(
            outcome.entries.is_empty(),
            "stale entry must not be applied"
        );
        // The fresher committed funds survive.
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(seed.len(), 1);
        assert_eq!(seed[0].2, funds(700, 5));
    }

    /// A zero-funds removal that pool-resolves to an `address_index`
    /// already paired to a DIFFERENT address in the bijection must still
    /// zero the in-memory `found` row AND be emitted downstream —
    /// otherwise a durable persister row for the removed address would
    /// resurrect after restart. The bijection stays untouched so the
    /// pre-existing `(index -> other addr)` pairing isn't evicted.
    #[test]
    fn commit_reconciliation_index_conflict_still_emits_removal() {
        let owned = p2pkh(0x11);
        let conflicting = p2pkh(0x77);
        let mut provider = provider_with_one_funded_address(owned, funds(700, 3));
        {
            let state = provider
                .per_wallet
                .get_mut(&WALLET)
                .and_then(|s| s.get_mut(&ACCOUNT))
                .expect("account state present");
            // Pin `conflicting` at index 5 with a balance we must protect.
            state.insert_persisted_entry(5, conflicting, funds(200, 1));
            // Stale `found` row for the address that will be removed,
            // seeded at the SAME index 5 to force the conflict.
            state.found.insert(p2pkh(0x22), funds(999, 4));
        }

        // The removed address pool-resolves to index 5 — a DIFFERENT
        // address than the bijection holds there.
        let removed = p2pkh(0x22);
        let removed_addr = PlatformAddress::P2pkh([0x22; 20]);
        let mut pool_indexes = BTreeMap::new();
        pool_indexes.insert(removed, (ACCOUNT, 5u32));

        let mut address_infos = AddressInfos::new();
        // Fully-consumed input: Drive elides the info → removal entry.
        address_infos.insert(removed_addr, None);

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

        // The removal is emitted so the durable persister writes the zero.
        assert_eq!(outcome.entries.len(), 1, "removal survives the guard");
        assert_eq!(outcome.entries[0].address, removed);
        assert_eq!(outcome.entries[0].funds, funds_at(0, 0, 42));

        let state = provider
            .per_wallet
            .get(&WALLET)
            .and_then(|s| s.get(&ACCOUNT))
            .expect("account state present");
        // In-memory `found` for the removed address is dropped.
        assert!(!state.found.contains_key(&removed));
        // The bijection is unchanged — pre-existing pairing survives.
        assert_eq!(
            state.addresses.get_by_left(&5u32).copied(),
            Some(conflicting)
        );
        assert!(state.addresses.get_by_right(&removed).is_none());
        // The protected address's balance is untouched.
        assert_eq!(state.found.get(&conflicting).copied(), Some(funds(200, 1)));
    }

    /// A CREDIT (non-zero funds) that pool-resolves to an already-taken
    /// derivation index must be dropped outright: neither applied to
    /// `found` nor emitted, and the bijection untouched. Committing it
    /// would either evict the existing pairing or persist a seed
    /// `current_balances` can't round-trip.
    #[test]
    fn commit_reconciliation_index_conflict_drops_credit() {
        use dash_sdk::query_types::AddressInfo;

        let owned = p2pkh(0x11);
        let conflicting = p2pkh(0x77);
        let mut provider = provider_with_one_funded_address(owned, funds(700, 3));
        {
            let state = provider
                .per_wallet
                .get_mut(&WALLET)
                .and_then(|s| s.get_mut(&ACCOUNT))
                .expect("account state present");
            state.insert_persisted_entry(5, conflicting, funds(200, 1));
        }

        // A credit for a fresh address that pool-resolves to the taken
        // index 5.
        let credited = p2pkh(0x33);
        let credited_addr = PlatformAddress::P2pkh([0x33; 20]);
        let mut pool_indexes = BTreeMap::new();
        pool_indexes.insert(credited, (ACCOUNT, 5u32));

        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            credited_addr,
            Some(AddressInfo {
                address: credited_addr,
                nonce: 2,
                balance: 5_000,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

        assert!(
            outcome.entries.is_empty(),
            "a credit under a conflicting index is dropped, not emitted"
        );
        let state = provider
            .per_wallet
            .get(&WALLET)
            .and_then(|s| s.get(&ACCOUNT))
            .expect("account state present");
        // `found` never gained the conflicting credit.
        assert!(!state.found.contains_key(&credited));
        // Bijection untouched: index 5 still → conflicting, and the
        // credited address was not inserted.
        assert_eq!(
            state.addresses.get_by_left(&5u32).copied(),
            Some(conflicting)
        );
        assert!(state.addresses.get_by_right(&credited).is_none());
        assert_eq!(state.found.get(&conflicting).copied(), Some(funds(200, 1)));
    }

    /// Restore-side guard for the index-conflicting removal. The write
    /// side is [`commit_reconciliation`](PlatformPaymentAddressProvider::commit_reconciliation):
    /// when a reconcile removal pool-resolves to an index already owned by
    /// a different, funded address it leaves the in-memory bijection
    /// untouched but still emits the zero so the balance can't resurrect —
    /// which persists a zeroed row that can collide with the funded row on
    /// disk. A durable store can therefore hold a funded row and a zeroed
    /// *removal remnant* that both claim the same derivation index. On
    /// restart the rows load in arbitrary fetch order and seed the account
    /// bijection one at a time; a naive `BiBTreeMap::insert` would let the
    /// zero remnant evict the funded `(index -> address)` pairing,
    /// orphaning its balance from `current_balances` for one of the two
    /// orders. `insert_persisted_entry` must land on the same correct state
    /// in BOTH orders: the funded pairing survives, so the balance the
    /// engine reads back (the intersection of `found` and the bijection,
    /// i.e. what `current_balances` yields) is exactly the funded one — the
    /// remnant's inert zero `found` row is never paired, so it can't be
    /// yielded.
    #[test]
    fn insert_persisted_entry_removal_remnant_never_orphans_funded_pairing() {
        let funded = p2pkh(0x77);
        let remnant = p2pkh(0x22);
        const INDEX: AddressIndex = 5;

        for funded_first in [true, false] {
            let mut state = PerAccountPlatformAddressState::from_persisted(
                test_xpub(),
                BiBTreeMap::new(),
                BTreeMap::new(),
            );

            // Same two durable rows, opposite restore (fetch) order.
            if funded_first {
                state.insert_persisted_entry(INDEX, funded, funds(200, 3));
                state.insert_persisted_entry(INDEX, remnant, funds(0, 0));
            } else {
                state.insert_persisted_entry(INDEX, remnant, funds(0, 0));
                state.insert_persisted_entry(INDEX, funded, funds(200, 3));
            }

            // The funded pairing survives in the bijection...
            assert_eq!(
                state.addresses.get_by_left(&INDEX).copied(),
                Some(funded),
                "funded (index -> address) pairing must survive (funded_first={funded_first})"
            );
            // ...and the zero remnant never holds the slot it would have to
            // evict the funded pairing to take.
            assert!(
                state.addresses.get_by_right(&remnant).is_none(),
                "removal remnant must not hold a bijection slot (funded_first={funded_first})"
            );

            // What the engine actually reads back is the intersection of
            // `found` and the bijection — precisely `current_balances`. It
            // must be exactly the funded balance; the remnant's inert zero
            // `found` row is unpaired and therefore never yielded.
            let restored: Vec<_> = state
                .found
                .iter()
                .filter_map(|(addr, &f)| state.addresses.get_by_right(addr).map(|_| (*addr, f)))
                .collect();
            assert_eq!(
                restored,
                vec![(funded, funds(200, 3))],
                "only the funded balance may round-trip (funded_first={funded_first})"
            );
        }
    }

    /// A zero-balance/zero-nonce row is indistinguishable from a legitimate
    /// freshly-derived, never-funded address (both are `{0, 0}`). With a
    /// free index it must restore *normally* — into both `found` and the
    /// bijection — so the guard against index-conflicting removals never
    /// swallows a real unfunded address. (The `platform-wallet-storage`
    /// SQLite reconstruction test pins the same expectation end to end.)
    #[test]
    fn insert_persisted_entry_unfunded_derived_address_restores_normally() {
        let unfunded = p2pkh(0x22);
        let mut state = PerAccountPlatformAddressState::from_persisted(
            test_xpub(),
            BiBTreeMap::new(),
            BTreeMap::new(),
        );

        state.insert_persisted_entry(7, unfunded, funds(0, 0));

        assert_eq!(
            state.found.get(&unfunded).copied(),
            Some(funds(0, 0)),
            "a never-funded derived address must still seed found (balance 0)"
        );
        assert_eq!(
            state.addresses.get_by_left(&7u32).copied(),
            Some(unfunded),
            "a free-slot row extends the bijection normally"
        );
    }

    /// An entry identical to the committed seed is a no-op and is dropped
    /// to avoid persister churn.
    #[test]
    fn commit_reconciliation_drops_unchanged_entry() {
        use dash_sdk::query_types::AddressInfo;

        let addr = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(addr, funds(700, 5));

        let same = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            same,
            Some(AddressInfo {
                address: same,
                nonce: 5,
                balance: 700,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 0);

        assert_eq!(outcome.resolved, 1);
        assert_eq!(outcome.unchanged_skipped, 1);
        assert!(outcome.entries.is_empty());
    }

    /// A fresh entry (nonce at or above the seed's) is applied and
    /// committed to `found`, replacing the older funds.
    #[test]
    fn commit_reconciliation_commits_fresh_entry_to_found() {
        use dash_sdk::query_types::AddressInfo;

        let addr = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(addr, funds(700, 3));

        let spent = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            spent,
            Some(AddressInfo {
                address: spent,
                nonce: 4,
                balance: 50,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 0);

        assert_eq!(outcome.entries.len(), 1);
        assert_eq!(outcome.entries[0].funds, funds(50, 4));
        assert_eq!(outcome.entries[0].address_index, 0);
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(seed.len(), 1);
        assert_eq!(seed[0].2, funds(50, 4));
    }

    /// Zero funds (balance 0, nonce 0) means the address was removed from
    /// Platform state (fully consumed input). Pinned at a height above the
    /// committed seed's, the removal wins by height authority (nonces
    /// cannot order a "gone" state) and drops the address from the
    /// committed `found` seed, mirroring the sync's absent handling.
    #[test]
    fn commit_reconciliation_zero_funds_removes_from_found() {
        let addr = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(addr, funds(700, 5));

        let consumed = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        // Drive elides the info for a fully consumed input.
        address_infos.insert(consumed, None);

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 42);

        assert_eq!(outcome.entries.len(), 1);
        assert_eq!(outcome.entries[0].funds, funds_at(0, 0, 42));
        assert!(
            provider.current_balances().next().is_none(),
            "consumed address must be dropped from the found seed"
        );
    }

    /// The live-pool fallback must NOT resolve addresses belonging to an
    /// account the provider doesn't track: there is no per-account state
    /// to commit the funds into, so emitting the entry would violate the
    /// contract that every emitted entry is committed to the `found` seed
    /// (the applied balance would silently diverge from the sync-diff
    /// baseline).
    #[test]
    fn commit_reconciliation_pool_fallback_skips_untracked_account() {
        use dash_sdk::query_types::AddressInfo;

        let known = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(known, funds(700, 3));

        // Live-pool address on an account (7) the provider has no state for.
        let untracked = p2pkh(0x33);
        let mut pool_indexes = BTreeMap::new();
        pool_indexes.insert(untracked, (7u32, 0u32));

        let untracked_addr = PlatformAddress::P2pkh([0x33; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            untracked_addr,
            Some(AddressInfo {
                address: untracked_addr,
                nonce: 0,
                balance: 9_999,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

        assert_eq!(
            outcome.resolved, 0,
            "an untracked account's pool address must stay unresolved"
        );
        assert!(outcome.entries.is_empty());
    }

    /// External-recipient asset-lock funding (Alice pays Bob): the
    /// proof carries BOTH Bob's third-party output and Alice's own
    /// remainder/change output. Reconciliation must credit Alice's
    /// address and quietly ignore Bob's — the partial resolve is the
    /// normal, expected outcome, not an error.
    ///
    /// This is the provider-level half of the guarantee that
    /// `fund_from_asset_lock_external` needs no persistence changes:
    /// `resolved > 0`, so
    /// `reconcile_address_infos_with_persistence` takes its normal
    /// apply-and-persist path (and therefore reports `persisted =
    /// true`, which is what gates `consume_asset_lock`), while the
    /// stranger's address never enters the committed seed.
    #[test]
    fn commit_reconciliation_mixed_own_and_external_recipients() {
        use dash_sdk::query_types::AddressInfo;

        // Alice's change address, tracked by the provider.
        let alice = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(alice, funds(700, 3));

        let alice_addr = PlatformAddress::P2pkh([0x11; 20]);
        // Bob: a third party. Not in the provider bijection, not in the
        // live pool — the wallet has never seen this address.
        let bob_addr = PlatformAddress::P2pkh([0xBB; 20]);

        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            alice_addr,
            Some(AddressInfo {
                address: alice_addr,
                nonce: 3,
                balance: 5_000,
            }),
        );
        address_infos.insert(
            bob_addr,
            Some(AddressInfo {
                address: bob_addr,
                nonce: 0,
                balance: 9_000,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 77);

        assert_eq!(
            outcome.resolved, 1,
            "exactly the sender-owned remainder output must resolve"
        );
        assert_eq!(outcome.entries.len(), 1);
        assert_eq!(outcome.entries[0].address, alice);
        assert_eq!(outcome.entries[0].funds, funds_at(5_000, 3, 77));

        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(seed.len(), 1, "the third party must not enter the seed");
        assert_eq!(seed[0].2, funds_at(5_000, 3, 77));
    }

    /// Height authority: an absolute pinned at a LATER height is
    /// authoritative even when it revises the balance DOWNWARD — this is
    /// the ADDR-09 healing property. A poisoned legacy row (e.g. a
    /// double-counted balance persisted before the pin existed, pin 0)
    /// must yield to a proof-attested absolute at any real height.
    #[test]
    fn commit_reconciliation_later_pin_revises_balance_downward() {
        use dash_sdk::query_types::AddressInfo;

        let addr = p2pkh(0x11);
        // Poisoned pre-pin seed: 2X with "unknown provenance" (pin 0).
        let mut provider = provider_with_one_funded_address(addr, funds(19_970_143_440, 0));

        let credited = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            credited,
            Some(AddressInfo {
                address: credited,
                nonce: 0,
                balance: 9_985_071_720,
            }),
        );

        let outcome =
            provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 379_395);

        assert_eq!(outcome.entries.len(), 1, "the downward revision commits");
        assert_eq!(outcome.stale_skipped, 0);
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(
            seed[0].2,
            funds_at(9_985_071_720, 0, 379_395),
            "the later-pinned single-counted absolute replaces the 2x row"
        );
    }

    /// Height authority, stale side: an absolute pinned BELOW the
    /// committed seed's pin is stale — a sync pass or later transition
    /// already committed state attested at a later block — and must be
    /// dropped even though its nonce is not below the seed's (nonces
    /// cannot order receive-only states across blocks).
    #[test]
    fn commit_reconciliation_drops_stale_height() {
        use dash_sdk::query_types::AddressInfo;

        let addr = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(addr, funds_at(1_000, 0, 100));

        let credited = PlatformAddress::P2pkh([0x11; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            credited,
            Some(AddressInfo {
                address: credited,
                nonce: 0,
                balance: 600,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &BTreeMap::new(), 50);

        assert_eq!(outcome.stale_skipped, 1, "older-pinned absolute is stale");
        assert!(outcome.entries.is_empty());
        let seed: Vec<_> = provider.current_balances().collect();
        assert_eq!(
            seed[0].2,
            funds_at(1_000, 0, 100),
            "the fresher committed funds survive"
        );
    }

    /// An address missing from the provider bijection (derived since the
    /// last sync, e.g. a fresh change address) resolves through the
    /// live-pool fallback, and the pair is merged into the bijection so
    /// `current_balances` can yield its committed funds.
    #[test]
    fn commit_reconciliation_pool_fallback_extends_bijection() {
        use dash_sdk::query_types::AddressInfo;

        let known = p2pkh(0x11);
        let mut provider = provider_with_one_funded_address(known, funds(700, 3));

        // Fresh change address: NOT in the bijection, only in the live pool.
        let fresh = p2pkh(0x22);
        let mut pool_indexes = BTreeMap::new();
        pool_indexes.insert(fresh, (ACCOUNT, 9u32));

        let fresh_addr = PlatformAddress::P2pkh([0x22; 20]);
        let mut address_infos = AddressInfos::new();
        address_infos.insert(
            fresh_addr,
            Some(AddressInfo {
                address: fresh_addr,
                nonce: 0,
                balance: 1_234,
            }),
        );

        let outcome = provider.commit_reconciliation(&WALLET, &address_infos, &pool_indexes, 42);

        assert_eq!(outcome.entries.len(), 1);
        assert_eq!(
            outcome.entries[0].address_index, 9,
            "index resolved from the live-pool fallback"
        );
        // The bijection gained the pair, so the committed funds are part
        // of the next sync's seed.
        let seed: Vec<_> = provider.current_balances().collect();
        let fresh_row = seed
            .iter()
            .find(|(_, a, _)| *a == fresh)
            .expect("fresh address must appear in the found seed");
        assert_eq!(fresh_row.0, (WALLET, ACCOUNT, 9));
        assert_eq!(fresh_row.2, funds_at(1_234, 0, 42));
    }

    /// `reset_sync_state` must zero the incremental watermark AND drop
    /// the cached `found` seed, so the next pass is a full rescan rather
    /// than an incremental catch-up. This is the core of the platform
    /// "Clear" fix — without the seed drop, a non-empty `found` would
    /// re-seed the balances the next incremental round, and a non-zero
    /// `sync_timestamp` would keep the SDK out of full-scan mode.
    #[tokio::test]
    async fn reset_sync_state_clears_watermark_and_seed() {
        let addr = p2pkh(1);
        let mut provider = provider_with_one_funded_address(addr, funds(294_627_247_940, 5));

        // Simulate a wallet mid-incremental-sync: non-zero watermark and
        // a populated balance seed.
        provider.set_stored_sync_state(10, 20, 30);
        assert_eq!(provider.last_sync_height(), 10);
        assert_eq!(provider.last_sync_timestamp(), Some(20));
        assert_eq!(provider.last_known_recent_block(), 30);
        assert_eq!(provider.current_balances().count(), 1);

        provider.reset_sync_state();

        // Watermark fully zeroed → SDK drops back to full-scan mode
        // (`last_sync_timestamp() == None` is the full-scan trigger).
        assert_eq!(provider.last_sync_height(), 0);
        assert_eq!(provider.last_sync_timestamp(), None);
        assert_eq!(provider.last_known_recent_block(), 0);
        // Seed emptied → nothing re-seeds the next incremental pass.
        assert_eq!(
            provider.current_balances().count(),
            0,
            "reset must drop the cached `found` seed"
        );
    }
}
