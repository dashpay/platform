//! DIP-17 platform payment address provider for HD wallet scanning.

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

/// DIP-17 address coordinates used as both the pending-bimap key and the SDK sync engine's `Tag`.
/// Having the SDK carry these three identifiers through its callback means `on_address_found` /
/// `on_address_absent` don't need to reverse-lookup by [`PlatformP2PKHAddress`] to find which
/// wallet and account an address belongs to.
pub type PlatformAddressTag = (WalletId, u32, AddressIndex);

const DEFAULT_GAP_LIMIT: u32 = 20;

/// Per-account bookkeeping. The wallet-level container is a plain `BTreeMap<u32,
/// PerAccountPlatformAddressState>` keyed by DIP-17 account index — each value holds the xpub plus
/// the post-pass artifacts for that account.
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

    /// Rebuild from persisted state — xpub + known derived addresses
    /// + known balances from prior syncs.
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
    /// A zero-balance/zero-nonce row can't be told apart from a legitimate freshly-derived,
    /// never-funded address by its funds alone (both are `{0, 0}`), and the latter must still
    /// restore into `found` and the bijection. So `found` is seeded for *every* row exactly as
    /// before; the guard is only on the bijection, and only bites on a collision: a zeroed row
    /// inserts via `insert_no_overwrite` (it can never evict an incumbent pairing), while a funded
    /// row keeps overwrite semantics (it wins its slot, displacing a stale zero remnant that
    /// grabbed it first — that remnant's dangling `found` entry is inert, since `current_balances`
    /// only yields addresses still paired in the bijection). For the common case of unique indices
    /// this is identical to the previous unconditional insert.
    pub fn insert_persisted_entry(
        &mut self,
        address_index: AddressIndex,
        address: PlatformP2PKHAddress,
        funds: AddressFunds,
    ) {
        self.found.insert(address, funds);
        if funds.balance == 0 && funds.nonce == 0 {
            let _ = self.addresses.insert_no_overwrite(address_index, address);
        } else {
            self.addresses.insert(address_index, address);
        }
    }

    /// Read-only view of the persisted `(address, funds)` entries.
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

/// Per-account scratch state accumulated during a single sync pass. Lives in
/// [`PlatformPaymentAddressProvider::per_wallet_in_sync`] while the SDK is calling our callbacks;
/// [`sync_finished`] flushes it into the committed [`PerAccountPlatformAddressState`] and clears
/// it.
#[derive(Default)]
pub(crate) struct PerAccountInSyncPlatformAddressState {
    pub(crate) found: BTreeMap<PlatformP2PKHAddress, AddressFunds>,
    pub(crate) absent: BTreeSet<PlatformP2PKHAddress>,
}

pub(crate) type PerWalletInSyncPlatformAddressState =
    BTreeMap<u32, PerAccountInSyncPlatformAddressState>;

/// Address provider covering every platform payment account of the wallets it is built for. A
/// registered wallet builds one for itself alone.
pub(crate) struct PlatformPaymentAddressProvider {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    per_wallet: BTreeMap<WalletId, PerWalletPlatformAddressState>,
    per_wallet_in_sync: BTreeMap<WalletId, PerWalletInSyncPlatformAddressState>,
    pending: BiBTreeMap<PlatformAddressTag, PlatformP2PKHAddress>,
    sync_height: u64,
    sync_timestamp: u64,
    last_known_recent_block: u64,
    /// The registration of the wallet this provider was built for ([`Self::bind_to`]). A sync
    /// pass's callbacks find the managed account by wallet id in the shared wallet manager; when
    /// the wallet was removed while the pass waited on the network and registered again, that id
    /// names another registration, and the callbacks must not write into it. `None` only for a
    /// provider built without a registered wallet, as unit tests build them: there is nothing to
    /// compare with.
    registration: Option<Arc<WalletGeneration>>,
}

impl PlatformPaymentAddressProvider {
    pub(crate) fn per_wallet_state(
        &self,
        wallet_id: &WalletId,
    ) -> Option<&PerWalletPlatformAddressState> {
        self.per_wallet.get(wallet_id)
    }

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

    /// Rebuild a provider from persisted per-wallet state and an incremental-sync watermark. Used
    /// on startup when a persister has state to restore — the caller supplies the xpubs, known
    /// derived addresses, and the `found` balance map per account. This constructor preserves the
    /// persisted address map and merges in any newer addresses currently present in the live
    /// managed-account pools.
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
        self.per_wallet_in_sync.clear();

        let wallet_ids: Vec<WalletId> = self.per_wallet.keys().copied().collect();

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

    /// Diagnostic snapshot counts used by the read-only memory explorer surface on
    /// [`crate::manager::PlatformWalletManager::platform_address_provider_state_blocking`]. Returns
    /// `(accounts_watched, found_count, known_balances_count)` for `wallet_id`. Reading both
    /// `found.len()` and `addresses.len()` from the same per-account state captures the two
    /// concepts the explorer wants to surface separately.
    pub fn diagnostic_counts(&self, wallet_id: &WalletId) -> (usize, usize, usize) {
        let Some(state) = self.per_wallet.get(wallet_id) else {
            return (0, 0, 0);
        };
        let accounts_watched = state.len();
        let mut found_count = 0;
        let mut known_balances_count = 0;
        for account_state in state.values() {
            found_count += account_state.found.len();
            known_balances_count += account_state.addresses.len();
        }
        (accounts_watched, found_count, known_balances_count)
    }

    /// Diagnostic getter — the unified-pass watermark height as a `u32` (the SDK exposes it as
    /// `u64` internally; the diagnostic surface is `u32` to match the rest of the explorer's height
    /// fields). Saturates at `u32::MAX` rather than silently wrapping — Dash core heights never
    /// reach that range in practice, so any value that would truncate is corruption / a sentinel
    /// that should surface visibly in the diagnostic panel.
    pub fn diagnostic_sync_height_u32(&self) -> u32 {
        u32::try_from(self.sync_height).unwrap_or(u32::MAX)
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
        let balance = match committed.found.get(&p2pkh) {
            Some(held) if held.as_of_height > funds.as_of_height => held.balance,
            _ => funds.balance,
        };

        self.per_wallet_in_sync
            .entry(wallet_id)
            .or_default()
            .entry(account_index)
            .or_default()
            .found
            .insert(p2pkh, funds);

        let new_addresses: Vec<(AddressIndex, PlatformP2PKHAddress)> = {
            let mut wm = self.wallet_manager.write().await;
            let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
                tracing::warn!(
                    "on_address_found: wallet {} not in wallet manager",
                    hex::encode(wallet_id)
                );
                return;
            };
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

        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
            tracing::warn!(
                "on_address_absent: wallet {} not in wallet manager",
                hex::encode(wallet_id)
            );
            return;
        };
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
                for (addr, incoming) in account_scratch.found {
                    match account_state.found.get(&addr) {
                        Some(existing) if existing.as_of_height > incoming.as_of_height => {}
                        _ => {
                            account_state.found.insert(addr, incoming);
                        }
                    }
                }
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

/// What [`PlatformPaymentAddressProvider::commit_reconciliation`] did with a proof-attested
/// `address_infos` map: the entries that survived the freshness guard (already committed to the
/// provider's `found` seed), plus counters so the caller can log why entries were dropped.
#[derive(Default)]
pub(crate) struct ReconciliationOutcome {
    pub(crate) entries: Vec<PlatformAddressBalanceEntry>,
    pub(crate) resolved: usize,
    pub(crate) stale_skipped: usize,
    pub(crate) unchanged_skipped: usize,
}

impl PlatformPaymentAddressProvider {
    /// The rows of the wallet's addresses that `address_infos` names, as the provider holds them
    /// now. An address it holds nothing for has a row, zeroed at `as_of_height`, only when the
    /// proof shows it drained too.
    pub(crate) fn rows_held(
        &self,
        wallet_id: &WalletId,
        address_infos: &AddressInfos,
        as_of_height: u64,
    ) -> Vec<PlatformAddressBalanceEntry> {
        let Some(wallet_state) = self.per_wallet.get(wallet_id) else {
            return Vec::new();
        };
        build_address_balance_entries(
            *wallet_id,
            |p2pkh| {
                wallet_state.iter().find_map(|(&account_index, state)| {
                    let &address_index = state.addresses.get_by_right(p2pkh)?;
                    Some((account_index, address_index))
                })
            },
            address_infos,
            as_of_height,
        )
        .into_iter()
        .filter_map(|mut row| {
            let held = wallet_state
                .get(&row.account_index)
                .and_then(|state| state.found.get(&row.address));
            match held {
                Some(funds) => row.funds = *funds,
                None if row.funds.balance == 0 && row.funds.nonce == 0 => {}
                None => return None,
            }
            Some(row)
        })
        .collect()
    }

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
                state.addresses.insert(entry.address_index, entry.address);
            }
            outcome.entries.push(entry);
        }
        outcome
    }
}

#[cfg(test)]
mod tests;
