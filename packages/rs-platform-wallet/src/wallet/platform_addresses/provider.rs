//! DIP-17 platform payment address provider for HD wallet scanning.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use bimap::BiBTreeMap;
use dash_sdk::platform::address_sync::{
    AddressFunds, AddressIndex, AddressProvider, AddressSyncResult,
};
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use key_wallet::managed_account::address_pool::KeySource;
use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
use key_wallet::PlatformP2PKHAddress;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use super::{compare_funds_freshness, is_height_at_least_as_fresh, is_zero_funds, FundsFreshness};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::PlatformAddressBalanceEntry;

/// DIP-17 address coordinates `(wallet_id, account_index, address_index)` carried as the SDK
/// sync engine's `Tag`.
pub type PlatformAddressTag = (WalletId, u32, AddressIndex);

const DEFAULT_GAP_LIMIT: u32 = 20;

/// Per-account DIP-17 platform payment address bookkeeping.
#[derive(Debug)]
pub struct PerAccountPlatformAddressState {
    extended_public_key: ExtendedPubKey,
    addresses: BiBTreeMap<AddressIndex, PlatformP2PKHAddress>,
    found: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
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

    /// Rebuild from persisted state (`absent` starts empty — point-in-time per pass).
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

    /// Seed one persisted `(index, address, funds)` entry while guarding the bijection against a
    /// zeroed removal remnant evicting a funded pairing at the same index regardless of load order.
    pub fn insert_persisted_entry(
        &mut self,
        address_index: AddressIndex,
        address: PlatformP2PKHAddress,
        funds: AddressFunds,
    ) {
        self.found.insert(address, funds);
        if is_zero_funds(funds) {
            let _ = self.addresses.insert_no_overwrite(address_index, address);
        } else {
            self.addresses.insert(address_index, address);
        }
    }

    /// Read-only view of proven-present `(address, funds)` entries.
    pub fn found(&self) -> &BTreeMap<PlatformP2PKHAddress, AddressFunds> {
        &self.found
    }

    /// Read-only view of the `index <-> address` bijection.
    pub fn addresses(&self) -> &BiBTreeMap<AddressIndex, PlatformP2PKHAddress> {
        &self.addresses
    }

    /// Account xpub used for on-demand gap-limit extension.
    pub fn extended_public_key(&self) -> &ExtendedPubKey {
        &self.extended_public_key
    }
}

/// Per-wallet account map keyed by DIP-17 account index.
pub type PerWalletPlatformAddressState = BTreeMap<u32, PerAccountPlatformAddressState>;

/// Per-account scratch state staged during an in-flight sync pass and flushed on `sync_finished`.
#[derive(Default)]
pub(crate) struct PerAccountInSyncPlatformAddressState {
    pub(crate) found: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
    pub(crate) absent: BTreeSet<PlatformP2PKHAddress>,
}

/// Per-wallet in-sync scratch map, keyed by account index.
pub(crate) type PerWalletInSyncPlatformAddressState =
    BTreeMap<u32, PerAccountInSyncPlatformAddressState>;

/// Single-wallet [`AddressProvider`] covering every DIP-17 platform payment account on the wallet.
pub(crate) struct PlatformPaymentAddressProvider {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// Tracked wallet ID (`None` if initialized when the wallet was absent from the manager).
    wallet_id: Option<WalletId>,
    /// Committed per-account state (`xpub`, `addresses`, `found`, `absent`).
    accounts: PerWalletPlatformAddressState,
    /// Scratch `found`/`absent` for the pass in flight; flushed on `sync_finished`.
    in_sync: PerWalletInSyncPlatformAddressState,
    /// Flat pending set across every tracked account.
    pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress>,
    sync_height: u64,
    sync_timestamp: u64,
    last_known_recent_block: u64,
    /// Generation of the wallet this provider was built for (`None` for unbound test providers).
    registration: Option<Arc<WalletGeneration>>,
}

impl PlatformPaymentAddressProvider {
    /// Committed per-account state for `wallet_id`, or `None` if not covered.
    pub(crate) fn per_wallet_state(
        &self,
        wallet_id: &WalletId,
    ) -> Option<&PerWalletPlatformAddressState> {
        (self.wallet_id == Some(*wallet_id)).then_some(&self.accounts)
    }

    fn merge_pool_addresses(
        wallet_id: WalletId,
        account_index: u32,
        managed: &ManagedPlatformAccount,
        addresses: &mut BiBTreeMap<AddressIndex, PlatformP2PKHAddress>,
        pending: &mut BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress>,
    ) {
        for (&index, addr_info) in managed.addresses.addresses() {
            if let Ok(p2pkh) = PlatformP2PKHAddress::from_address(&addr_info.address) {
                addresses.insert(index, p2pkh);
                pending.insert((wallet_id, account_index, index), p2pkh);
            }
        }
    }

    /// Build a provider from live wallet-manager pools (no key derivation). Missing wallet IDs are
    /// skipped.
    pub(crate) async fn from_wallets(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_ids: impl IntoIterator<Item = WalletId>,
    ) -> Result<Self, PlatformWalletError> {
        let mut wallet_id = None;
        let mut accounts = PerWalletPlatformAddressState::new();
        let mut pending = BiBTreeMap::new();
        {
            let wm = wallet_manager.read().await;
            for wid in wallet_ids {
                let Some((wallet, info)) = wm.get_wallet_and_info(&wid) else {
                    tracing::warn!(
                        "from_wallets: wallet {:?} not found, skipping",
                        hex::encode(wid)
                    );
                    continue;
                };
                wallet_id = Some(wid);
                for (&key, account) in &wallet.accounts.platform_payment_accounts {
                    let idx = key.account.get();
                    if accounts.contains_key(&idx) {
                        continue;
                    }
                    let Some(m) = info
                        .core_wallet
                        .platform_payment_managed_account_at_index(key.account)
                    else {
                        continue;
                    };
                    let mut st = PerAccountPlatformAddressState::new(account.account_xpub);
                    Self::merge_pool_addresses(wid, idx, m, &mut st.addresses, &mut pending);
                    accounts.insert(idx, st);
                }
            }
        }
        Ok(Self {
            wallet_manager,
            wallet_id,
            accounts,
            in_sync: BTreeMap::new(),
            pending,
            sync_height: 0,
            sync_timestamp: 0,
            last_known_recent_block: 0,
            registration: None,
        })
    }

    /// Rebuild a provider from persisted state, merging any newer live-pool addresses on top.
    /// Errors if a persisted wallet or platform payment account is missing from `wallet_manager`.
    pub async fn from_persisted(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState>,
        sync_height: u64,
        sync_timestamp: u64,
        last_known_recent_block: u64,
    ) -> Result<Self, PlatformWalletError> {
        let mut wallet_id = None;
        let mut accounts = PerWalletPlatformAddressState::new();
        let mut pending = BiBTreeMap::new();
        {
            let wm = wallet_manager.read().await;
            for (wid, wallet_state) in per_wallet {
                let info = wm.get_wallet_info(&wid).ok_or_else(|| {
                    PlatformWalletError::WalletNotFound(format!(
                        "from_persisted: wallet {} not found in wallet manager",
                        hex::encode(wid)
                    ))
                })?;
                wallet_id = Some(wid);
                for (idx, mut st) in wallet_state {
                    let m = ChildIndex::new(idx)
                        .ok()
                        .and_then(|i| {
                            info.core_wallet
                                .platform_payment_managed_account_at_index(i)
                        })
                        .ok_or_else(|| {
                            PlatformWalletError::AddressSync(format!(
                                "from_persisted: wallet {} has no platform payment account {idx}",
                                hex::encode(wid)
                            ))
                        })?;
                    for (&i, &p2pkh) in st.addresses.iter() {
                        pending.insert((wid, idx, i), p2pkh);
                    }
                    Self::merge_pool_addresses(wid, idx, m, &mut st.addresses, &mut pending);
                    accounts.insert(idx, st);
                }
            }
        }
        Ok(Self {
            wallet_manager,
            wallet_id,
            accounts,
            in_sync: BTreeMap::new(),
            pending,
            sync_height,
            sync_timestamp,
            last_known_recent_block,
            registration: None,
        })
    }

    /// Public key source for `(wallet_id, account_index)`, if tracked.
    pub(crate) fn key_source(&self, wallet_id: &WalletId, account_index: u32) -> Option<KeySource> {
        self.per_wallet_state(wallet_id)
            .and_then(|s| s.get(&account_index))
            .map(|a| KeySource::Public(a.extended_public_key))
    }

    /// Last sync timestamp, or `None` if never synced (`sync_timestamp == 0`).
    pub(crate) fn last_sync_timestamp(&self) -> Option<u64> {
        (self.sync_timestamp > 0).then_some(self.sync_timestamp)
    }

    /// Drop any aborted-pass scratch, merge live-pool addresses into `pending`, and clear `absent`.
    pub(crate) async fn prepare_for_sync(&mut self) -> Result<(), PlatformWalletError> {
        self.in_sync.clear();

        let fresh_pending = if let Some(wallet_id) = self.wallet_id {
            let wm = self.wallet_manager.read().await;
            let mut out = BiBTreeMap::new();
            if let Some(info) = wm.get_wallet_info(&wallet_id) {
                for (&account_index, account_state) in &mut self.accounts {
                    let Some(managed) = ChildIndex::new(account_index).ok().and_then(|index| {
                        info.core_wallet
                            .platform_payment_managed_account_at_index(index)
                    }) else {
                        continue;
                    };
                    for (&index, &p2pkh) in account_state.addresses.iter() {
                        out.insert((wallet_id, account_index, index), p2pkh);
                    }
                    Self::merge_pool_addresses(
                        wallet_id,
                        account_index,
                        managed,
                        &mut account_state.addresses,
                        &mut out,
                    );
                }
            }
            out
        } else {
            BiBTreeMap::new()
        };

        self.pending = fresh_pending;
        for account_state in self.accounts.values_mut() {
            account_state.absent.clear();
        }
        Ok(())
    }

    pub(crate) fn update_sync_state(
        &mut self,
        result: &AddressSyncResult<PlatformAddressTag, PlatformP2PKHAddress>,
    ) {
        self.sync_height = result.new_sync_height;
        self.sync_timestamp = result.new_sync_timestamp;
        self.last_known_recent_block = result.last_known_recent_block;
    }

    pub(crate) fn last_known_recent_block(&self) -> u64 {
        self.last_known_recent_block
    }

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

    pub(crate) fn bind_to(&mut self, registration: Option<Arc<WalletGeneration>>) {
        self.registration = registration;
    }

    fn is_bound_to(&self, info: &PlatformWalletInfo) -> bool {
        self.registration
            .as_ref()
            .is_none_or(|registration| Arc::ptr_eq(&info.generation, registration))
    }

    async fn with_bound_account_mut<R>(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        op: &str,
        f: impl FnOnce(&mut ManagedPlatformAccount) -> R,
    ) -> Option<R> {
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
            tracing::warn!(
                "{op}: wallet {} not in wallet manager",
                hex::encode(wallet_id)
            );
            return None;
        };
        if !self.is_bound_to(info) {
            return None;
        }
        let Some(account) = ChildIndex::new(account_index).ok().and_then(|i| {
            info.core_wallet
                .platform_payment_managed_account_at_index_mut(i)
        }) else {
            tracing::warn!(
                "{op}: no platform payment account {account_index} in wallet {}",
                hex::encode(wallet_id)
            );
            return None;
        };
        Some(f(account))
    }

    /// Zero sync watermark and clear cached `found`/`absent` seeds while keeping the `addresses`
    /// bijection intact.
    pub(crate) fn reset_sync_state(&mut self) {
        self.sync_height = 0;
        self.sync_timestamp = 0;
        self.last_known_recent_block = 0;
        self.in_sync.clear();
        for account_state in self.accounts.values_mut() {
            account_state.found.clear();
            account_state.absent.clear();
        }
    }

    /// Diagnostic `(accounts_watched, found_count, known_balances_count)` for `wallet_id`.
    pub fn diagnostic_counts(&self, wallet_id: &WalletId) -> (usize, usize, usize) {
        let Some(state) = self.per_wallet_state(wallet_id) else {
            return (0, 0, 0);
        };
        let found_count = state.values().map(|a| a.found.len()).sum();
        let known_balances_count = state.values().map(|a| a.addresses.len()).sum();
        (state.len(), found_count, known_balances_count)
    }

    /// Diagnostic sync watermark height, saturating at `u32::MAX`.
    pub fn diagnostic_sync_height_u32(&self) -> u32 {
        u32::try_from(self.sync_height).unwrap_or(u32::MAX)
    }

    fn lookup_committed_account(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        address_index: AddressIndex,
        op: &str,
    ) -> Option<&PerAccountPlatformAddressState> {
        let Some(committed) = self
            .per_wallet_state(&wallet_id)
            .and_then(|s| s.get(&account_index))
        else {
            tracing::warn!(
                "{op}: no tracked state for wallet {} account {}",
                hex::encode(wallet_id),
                account_index
            );
            return None;
        };
        if !committed.addresses.contains_left(&address_index) {
            tracing::error!(
                "{op}: (wallet={}, account={}, index={}) missing from account bimap — state drift",
                hex::encode(wallet_id),
                account_index,
                address_index
            );
            return None;
        }
        Some(committed)
    }
}

#[async_trait]
impl AddressProvider for PlatformPaymentAddressProvider {
    type Tag = PlatformAddressTag;
    type Address = PlatformP2PKHAddress;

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
        self.pending.remove_by_left(&tag);

        let Some(committed) = self.lookup_committed_account(
            wallet_id,
            account_index,
            address_index,
            "on_address_found",
        ) else {
            return;
        };
        let key_source = KeySource::Public(committed.extended_public_key);
        // Keep the fresher proof's balance if a checkpoint answer lags what the wallet already holds.
        let balance = committed
            .found
            .get(&p2pkh)
            .filter(|held| !is_height_at_least_as_fresh(Some(held), funds.as_of_height))
            .map_or(funds.balance, |held| held.balance);

        self.in_sync
            .entry(account_index)
            .or_default()
            .found
            .insert(p2pkh, funds);

        let new_addresses = self
            .with_bound_account_mut(wallet_id, account_index, "on_address_found", |account| {
                account.set_address_credit_balance(p2pkh, balance, Some(&key_source));
                account
                    .addresses
                    .addresses()
                    .iter()
                    .filter_map(|(&index, addr_info)| {
                        if self
                            .pending
                            .contains_left(&(wallet_id, account_index, index))
                        {
                            return None;
                        }
                        Some((
                            index,
                            PlatformP2PKHAddress::from_address(&addr_info.address).ok()?,
                        ))
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();

        for (index, new_p2pkh) in new_addresses {
            self.pending
                .insert((wallet_id, account_index, index), new_p2pkh);
            if let Some(account_state) = self.accounts.get_mut(&account_index) {
                account_state.addresses.insert(index, new_p2pkh);
            }
        }
    }

    async fn on_address_absent(&mut self, tag: PlatformAddressTag, address: &PlatformP2PKHAddress) {
        let p2pkh = *address;
        let (wallet_id, account_index, address_index) = tag;
        self.pending.remove_by_left(&tag);

        if self
            .lookup_committed_account(wallet_id, account_index, address_index, "on_address_absent")
            .is_none()
        {
            return;
        }
        self.in_sync
            .entry(account_index)
            .or_default()
            .absent
            .insert(p2pkh);
        let _ = self
            .with_bound_account_mut(wallet_id, account_index, "on_address_absent", |account| {
                account.set_address_credit_balance(p2pkh, 0, None);
            })
            .await;
    }

    async fn sync_finished(&mut self) {
        let drained = std::mem::take(&mut self.in_sync);
        for (account_index, mut scratch) in drained {
            let Some(account_state) = self.accounts.get_mut(&account_index) else {
                continue;
            };
            // Incremental catch-up find wins over an earlier checkpoint absence proof.
            scratch
                .absent
                .retain(|addr| !scratch.found.contains_key(addr));
            for (addr, incoming) in scratch.found {
                if is_height_at_least_as_fresh(
                    account_state.found.get(&addr),
                    incoming.as_of_height,
                ) {
                    account_state.found.insert(addr, incoming);
                }
            }
            for absent_addr in &scratch.absent {
                account_state.found.remove(absent_addr);
            }
            account_state.absent = scratch.absent;
        }
    }

    fn current_balances(
        &self,
    ) -> impl Iterator<Item = (PlatformAddressTag, PlatformP2PKHAddress, AddressFunds)> + '_ {
        self.wallet_id.into_iter().flat_map(|wallet_id| {
            self.accounts
                .iter()
                .flat_map(move |(&account_index, account_state)| {
                    account_state
                        .found
                        .iter()
                        .filter_map(move |(p2pkh, &funds)| {
                            let &address_index = account_state.addresses.get_by_right(p2pkh)?;
                            Some(((wallet_id, account_index, address_index), *p2pkh, funds))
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

/// Translate proof-attested `address_infos` into persistence entries using `resolve_index`.
/// Non-P2PKH and unrecognized addresses are skipped; `None` maps to zero balance/nonce at `as_of_height`.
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
        let funds = AddressFunds {
            balance: maybe_info.as_ref().map_or(0, |ai| ai.balance),
            nonce: maybe_info.as_ref().map_or(0, |ai| ai.nonce),
            as_of_height,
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

/// Result of [`PlatformPaymentAddressProvider::commit_reconciliation`].
#[derive(Default)]
pub(crate) struct ReconciliationOutcome {
    pub(crate) entries: Vec<PlatformAddressBalanceEntry>,
    pub(crate) resolved: usize,
    pub(crate) stale_skipped: usize,
    pub(crate) unchanged_skipped: usize,
}

impl PlatformPaymentAddressProvider {
    /// Resolve proof-attested `address_infos` for `wallet_id` (bijection first, tracked-account
    /// `pool_indexes` fallback), apply height-pin + nonce freshness checks, and commit survivors
    /// to `accounts.found` and the bijection.
    pub(crate) fn commit_reconciliation(
        &mut self,
        wallet_id: &WalletId,
        address_infos: &AddressInfos,
        pool_indexes: &BTreeMap<PlatformP2PKHAddress, (u32, AddressIndex)>,
        as_of_height: u64,
    ) -> ReconciliationOutcome {
        let mut outcome = ReconciliationOutcome::default();
        if self.wallet_id != Some(*wallet_id) {
            return outcome;
        }

        let resolved_entries = build_address_balance_entries(
            *wallet_id,
            |p2pkh| {
                for (&account_index, account_state) in &self.accounts {
                    if let Some(&address_index) = account_state.addresses.get_by_right(p2pkh) {
                        return Some((account_index, address_index));
                    }
                }
                pool_indexes
                    .get(p2pkh)
                    .copied()
                    .filter(|(account_index, _)| self.accounts.contains_key(account_index))
            },
            address_infos,
            as_of_height,
        );
        outcome.resolved = resolved_entries.len();

        for entry in resolved_entries {
            let Some(state) = self.accounts.get_mut(&entry.account_index) else {
                tracing::warn!(
                    account_index = entry.account_index,
                    address = %entry.address,
                    "commit_reconciliation: resolved account has no tracked provider state; dropping entry"
                );
                continue;
            };
            let existing = state.found.get(&entry.address).copied();
            match compare_funds_freshness(existing, entry.funds) {
                FundsFreshness::Stale => {
                    outcome.stale_skipped += 1;
                    continue;
                }
                FundsFreshness::Unchanged => {
                    outcome.unchanged_skipped += 1;
                    continue;
                }
                FundsFreshness::Fresher => {}
            }

            let is_removal = is_zero_funds(entry.funds);
            let index_conflict = state.addresses.get_by_right(&entry.address).is_none()
                && state.addresses.contains_left(&entry.address_index);
            if index_conflict && !is_removal {
                tracing::error!(
                    account_index = entry.account_index,
                    address_index = entry.address_index,
                    address = %entry.address,
                    "commit_reconciliation: derivation index already maps to a different address — dropping credit"
                );
                continue;
            }

            if is_removal {
                state.found.remove(&entry.address);
            } else {
                state.found.insert(entry.address, entry.funds);
            }

            if index_conflict {
                tracing::warn!(
                    account_index = entry.account_index,
                    address_index = entry.address_index,
                    address = %entry.address,
                    "commit_reconciliation: derivation index conflict — applying removal without touching bijection"
                );
            } else if state.addresses.get_by_right(&entry.address).is_none() {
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
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::managed_account::managed_platform_account::ManagedPlatformAccount;
    use key_wallet::Network;

    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::platform_addresses::test_harness::{
        addr_info, build_unbound_wallet, empty_platform_pool, funds, funds_at, p2pkh, p2pkh_raw,
        single_info, wallet_manager_with_empty_wallet,
    };

    const WALLET: WalletId = [3u8; 32];
    const ACCOUNT: u32 = 0;

    fn test_xpub() -> ExtendedPubKey {
        ExtendedPubKey::from_priv(
            &ExtendedPrivKey::new_master(Network::Testnet, &[42u8; 32]).expect("xprv"),
        )
    }

    fn provider_tracking(
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        addr: PlatformP2PKHAddress,
        f: AddressFunds,
    ) -> PlatformPaymentAddressProvider {
        let mut acct = PerAccountPlatformAddressState::new(test_xpub());
        acct.insert_persisted_entry(0, addr, f);
        let mut pending = BiBTreeMap::new();
        pending.insert((wallet_id, ACCOUNT, 0u32), addr);
        PlatformPaymentAddressProvider {
            wallet_manager,
            wallet_id: Some(wallet_id),
            accounts: BTreeMap::from([(ACCOUNT, acct)]),
            in_sync: BTreeMap::new(),
            pending,
            sync_height: 0,
            sync_timestamp: 0,
            last_known_recent_block: 0,
            registration: None,
        }
    }

    fn single_addr_provider(
        addr: PlatformP2PKHAddress,
        f: AddressFunds,
    ) -> PlatformPaymentAddressProvider {
        let wm = Arc::new(RwLock::new(WalletManager::new(Network::Testnet)));
        provider_tracking(wm, WALLET, addr, f)
    }

    fn stage_absent(p: &mut PlatformPaymentAddressProvider, addr: PlatformP2PKHAddress) {
        p.in_sync.entry(ACCOUNT).or_default().absent.insert(addr);
    }

    fn stage_found(
        p: &mut PlatformPaymentAddressProvider,
        addr: PlatformP2PKHAddress,
        f: AddressFunds,
    ) {
        p.in_sync.entry(ACCOUNT).or_default().found.insert(addr, f);
    }

    fn first_funds(p: &PlatformPaymentAddressProvider) -> AddressFunds {
        p.current_balances().next().expect("seed").2
    }

    #[test]
    fn build_entries_resolves_restored_drops_unresolved_and_zeroes_missing() {
        let (restored, owned) = (p2pkh_raw(0x11), p2pkh_raw(0x01));
        let mut bimap = BiBTreeMap::new();
        bimap.insert(3, restored);
        bimap.insert(7, owned);
        let infos: AddressInfos = [
            (p2pkh(0x11), Some(addr_info(p2pkh(0x11), 4, 5))),
            (p2pkh(0x01), None),
            (p2pkh(0xEE), Some(addr_info(p2pkh(0xEE), 0, 5_000_000))),
        ]
        .into_iter()
        .collect();
        let resolve = |p: &PlatformP2PKHAddress| bimap.get_by_right(p).map(|&i| (ACCOUNT, i));
        let mut entries = build_address_balance_entries(WALLET, resolve, &infos, 42);
        entries.sort_by_key(|e| e.address_index);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].address, restored);
        assert_eq!(entries[0].address_index, 3);
        assert_eq!(entries[0].funds, funds_at(5, 4, 42));
        assert_eq!(entries[1].address, owned);
        assert_eq!(entries[1].address_index, 7);
        assert_eq!(entries[1].funds, funds_at(0, 0, 42));
    }

    #[tokio::test]
    async fn sync_finished_height_freshness_absent_removal_and_found_precedence() {
        let addr = p2pkh_raw(1);
        let mut p = single_addr_provider(addr, funds_at(9_985_071_720, 0, 379_731));
        stage_found(&mut p, addr, funds_at(0, 0, 379_728));
        p.sync_finished().await;
        assert_eq!(first_funds(&p), funds_at(9_985_071_720, 0, 379_731));
        stage_found(&mut p, addr, funds_at(5, 1, 379_740));
        p.sync_finished().await;
        assert_eq!(first_funds(&p), funds_at(5, 1, 379_740));

        let dropped = p2pkh_raw(2);
        p.accounts
            .get_mut(&ACCOUNT)
            .expect("acct")
            .insert_persisted_entry(1, dropped, funds(999, 3));
        stage_found(&mut p, addr, funds_at(150, 2, 379_750));
        stage_absent(&mut p, dropped);
        p.sync_finished().await;
        let state = &p.accounts[&ACCOUNT];
        assert_eq!(state.found().get(&addr), Some(&funds_at(150, 2, 379_750)));
        assert!(!state.found().contains_key(&dropped) && state.absent.contains(&dropped));

        // Found wins over absent for the same address; prepare_for_sync drops aborted scratch.
        stage_absent(&mut p, addr);
        stage_found(&mut p, addr, funds_at(250, 3, 379_760));
        p.sync_finished().await;
        assert_eq!(
            p.accounts[&ACCOUNT].found().get(&addr),
            Some(&funds_at(250, 3, 379_760))
        );
        assert!(!p.accounts[&ACCOUNT].absent.contains(&addr));

        stage_absent(&mut p, addr);
        p.prepare_for_sync().await.expect("prepare");
        assert!(p.in_sync.is_empty());
        p.sync_finished().await;
        assert_eq!(first_funds(&p), funds_at(250, 3, 379_760));
    }

    #[tokio::test]
    async fn on_address_absent_zeroes_managed_account_balance() {
        let addr = p2pkh_raw(1);
        let stale = 294_627_247_940u64;
        let (mut wm, wid) = wallet_manager_with_empty_wallet();
        {
            let info = wm.get_wallet_info_mut(&wid).expect("info");
            let pool = empty_platform_pool(ACCOUNT);
            let mut acct =
                ManagedPlatformAccount::new(ChildIndex::ZERO, ChildIndex::ZERO, pool, false);
            acct.set_address_credit_balance(addr, stale, None);
            info.core_wallet.accounts.insert_platform_account(acct);
        }
        let wm = Arc::new(RwLock::new(wm));
        let mut p = provider_tracking(Arc::clone(&wm), wid, addr, funds(stale, 5));
        p.on_address_absent((wid, ACCOUNT, 0), &addr).await;
        assert!(p.in_sync[&ACCOUNT].absent.contains(&addr));
        let guard = wm.read().await;
        let info = guard.get_wallet_info(&wid).expect("i");
        let acct = info
            .core_wallet
            .platform_payment_managed_account_at_index(ChildIndex::ZERO)
            .expect("a");
        assert_eq!(acct.address_credit_balance(&addr), 0);
    }

    #[tokio::test]
    async fn reconcile_address_infos_persists_pins_and_preserves_watermark() {
        let rec = Arc::new(RecordingPersister::new());
        let (wallet, wm) = build_unbound_wallet(WALLET, Arc::clone(&rec) as _);
        let mut provider = provider_tracking(wm, WALLET, p2pkh_raw(0x11), funds(100, 1));
        provider.set_stored_sync_state(10, 20, 30);
        *wallet.provider.write().await = Some(provider);

        let cs = wallet
            .reconcile_address_infos(&single_info(p2pkh(0x11), 600, 1), 42, "c")
            .await;
        assert_eq!(cs.addresses.len(), 1);
        assert_eq!(cs.addresses[0].funds, funds_at(600, 1, 42));
        assert!(wallet
            .reconcile_address_infos(&single_info(p2pkh(0x11), 600, 1), 42, "n")
            .await
            .addresses
            .is_empty());
        let drain = wallet
            .reconcile_address_infos(&single_info(p2pkh(0x11), 5, 4), 43, "d")
            .await;
        assert_eq!(drain.addresses.len(), 1);
        assert_eq!(drain.addresses[0].funds, funds_at(5, 4, 43));

        let persisted: Vec<_> = rec
            .stored()
            .into_iter()
            .filter_map(|(_, cs)| cs.platform_addresses)
            .flat_map(|pa| pa.addresses)
            .collect();
        assert_eq!(persisted.len(), 2);
        assert_eq!(persisted[1].funds, funds_at(5, 4, 43));

        let guard = wallet.provider.read().await;
        let p = guard.as_ref().expect("provider");
        assert_eq!(p.last_sync_height(), 10);
        assert_eq!(p.last_sync_timestamp(), Some(20));
        assert_eq!(p.last_known_recent_block(), 30);
        assert_eq!(first_funds(p), funds_at(5, 4, 43));
    }

    fn commit_one(
        p: &mut PlatformPaymentAddressProvider,
        b: u8,
        bal: u64,
        nonce: u32,
        pool: &BTreeMap<PlatformP2PKHAddress, (u32, u32)>,
        h: u64,
    ) -> ReconciliationOutcome {
        p.commit_reconciliation(&WALLET, &single_info(p2pkh(b), bal, nonce), pool, h)
    }

    #[test]
    fn commit_reconciliation_freshness_guards_conflicts_and_removals() {
        let (owned, conflicting) = (p2pkh_raw(0x11), p2pkh_raw(0x77));
        let empty = BTreeMap::new();
        let mut p = single_addr_provider(owned, funds(700, 5));
        assert_eq!(commit_one(&mut p, 0x11, 100, 3, &empty, 0).stale_skipped, 1);
        assert_eq!(
            commit_one(&mut p, 0x11, 700, 5, &empty, 0).unchanged_skipped,
            1
        );

        let mut p2 = single_addr_provider(owned, funds(19_970_143_440, 0));
        assert_eq!(
            commit_one(&mut p2, 0x11, 9_985_071_720, 0, &empty, 379_395)
                .entries
                .len(),
            1
        );
        assert_eq!(first_funds(&p2), funds_at(9_985_071_720, 0, 379_395));
        assert_eq!(
            commit_one(&mut p2, 0x11, 600, 0, &empty, 50).stale_skipped,
            1
        );
        let rem: AddressInfos = [(p2pkh(0x11), None)].into_iter().collect();
        let out = p2.commit_reconciliation(&WALLET, &rem, &empty, 400_000);
        assert_eq!(out.entries.len(), 1);
        assert_eq!(out.entries[0].funds, funds_at(0, 0, 400_000));
        assert!(p2.current_balances().next().is_none());

        // Index conflict drops credit, allows removal without touching bijection, skips untracked account.
        let mut p = single_addr_provider(owned, funds(700, 3));
        let acct = p.accounts.get_mut(&ACCOUNT).expect("a");
        acct.insert_persisted_entry(5, conflicting, funds(200, 1));
        let map5 = BTreeMap::from([(p2pkh_raw(0x33), (ACCOUNT, 5))]);
        assert!(commit_one(&mut p, 0x33, 5_000, 2, &map5, 42)
            .entries
            .is_empty());
        assert_eq!(
            p.accounts[&ACCOUNT].addresses.get_by_left(&5u32),
            Some(&conflicting)
        );

        let removed = p2pkh_raw(0x22);
        p.accounts
            .get_mut(&ACCOUNT)
            .expect("a")
            .found
            .insert(removed, funds(999, 4));
        let rem: AddressInfos = [(p2pkh(0x22), None)].into_iter().collect();
        let rm_map = BTreeMap::from([(removed, (ACCOUNT, 5))]);
        let out = p.commit_reconciliation(&WALLET, &rem, &rm_map, 42);
        assert_eq!(out.entries.len(), 1);
        assert_eq!(out.entries[0].funds, funds_at(0, 0, 42));
        assert!(!p.accounts[&ACCOUNT].found.contains_key(&removed));
        assert_eq!(
            p.accounts[&ACCOUNT].addresses.get_by_left(&5u32),
            Some(&conflicting)
        );

        let untracked = BTreeMap::from([(p2pkh_raw(0x44), (7, 0))]);
        assert_eq!(
            commit_one(&mut p, 0x44, 9_999, 0, &untracked, 42).resolved,
            0
        );

        let tracked = BTreeMap::from([(p2pkh_raw(0x55), (ACCOUNT, 9))]);
        let out = commit_one(&mut p, 0x55, 1_234, 0, &tracked, 42);
        assert_eq!((out.entries.len(), out.entries[0].address_index), (1, 9));
        assert!(p.current_balances().any(|(t, a, f)| {
            t == (WALLET, ACCOUNT, 9) && a == p2pkh_raw(0x55) && f == funds_at(1_234, 0, 42)
        }));

        let mut mixed = single_info(p2pkh(0x11), 5_000, 3);
        mixed.insert(p2pkh(0xBB), Some(addr_info(p2pkh(0xBB), 0, 9_000)));
        let out = p.commit_reconciliation(&WALLET, &mixed, &empty, 77);
        assert_eq!(
            (out.resolved, out.entries.len(), out.entries[0].address),
            (1, 1, owned)
        );
    }

    #[test]
    fn insert_persisted_entry_and_reset_sync_state() {
        let (funded, remnant) = (p2pkh_raw(0x77), p2pkh_raw(0x22));
        for funded_first in [true, false] {
            let mut s = PerAccountPlatformAddressState::new(test_xpub());
            let pair = if funded_first {
                [(funded, funds(200, 3)), (remnant, funds(0, 0))]
            } else {
                [(remnant, funds(0, 0)), (funded, funds(200, 3))]
            };
            for (a, f) in pair {
                s.insert_persisted_entry(5, a, f);
            }
            assert_eq!(s.addresses.get_by_left(&5u32), Some(&funded));
            assert_eq!(s.addresses.get_by_right(&remnant), None);
        }
        let mut s = PerAccountPlatformAddressState::new(test_xpub());
        s.insert_persisted_entry(7, remnant, funds(0, 0));
        assert_eq!(s.found.get(&remnant), Some(&funds(0, 0)));
        assert_eq!(s.addresses.get_by_left(&7u32), Some(&remnant));

        let mut p = single_addr_provider(p2pkh_raw(1), funds(294_627_247_940, 5));
        p.set_stored_sync_state(10, 20, 30);
        p.reset_sync_state();
        assert_eq!(p.last_sync_height(), 0);
        assert_eq!(p.last_sync_timestamp(), None);
        assert_eq!(p.last_known_recent_block(), 0);
        assert_eq!(p.current_balances().count(), 0);
    }
}
