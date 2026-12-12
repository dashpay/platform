//! Read-only accessors and UTXO/diagnostic snapshots on [`PlatformWalletManager`].

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Bound;
use std::sync::Arc;

use dash_sdk::Sdk;
use dashcore::eddsa::{EddsaPkBytes, EddsaPkHash};
use dashcore::{Network, OutPoint, ScriptBuf, Transaction, Txid};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::{AssetLockProof, Identifier};
use key_wallet::account::AccountType;
use key_wallet::managed_account::address_pool::{
    AddressInfo, AddressPool, AddressPoolType, AddressState, PublicKeyType,
};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::managed_account::{ManagedAccountRef, ManagedCoreFundsAccount};
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::utxo::Utxo;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::WalletCoreBalance;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::changeset::{PersistenceCapabilities, PlatformWalletPersistence};
use crate::manager::dashpay_sync::DashPaySyncManager;
use crate::manager::dpns_sync::DpnsSyncManager;
use crate::manager::identity_sync::IdentitySyncManager;
use crate::manager::platform_address_sync::PlatformAddressSyncManager;
#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::ShieldedSyncManager;
use crate::manager::state_transition_watch::StateTransitionWatch;
use crate::spv::SpvRuntime;
use crate::wallet::asset_lock::tracked::AssetLockStatus;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use crate::wallet::provider_key_at_index::{ProviderKeyKind, PROVIDER_KEY_WINDOW};
use crate::wallet::PlatformWallet;

use super::PlatformWalletManager;

/// Result of [`PlatformWalletManager::provider_masternode_txs_blocking`]:
/// `(network, provider_txs[(height, in_block_pos, tx)], dml_validity, operator_bls_to_idx, platform_node_id_to_idx)`.
pub type ProviderMasternodeTxs = (
    Network,
    Vec<(u32, u32, Transaction)>,
    Option<HashMap<[u8; 32], bool>>,
    HashMap<[u8; 48], u32>,
    HashMap<[u8; 20], u32>,
);

/// Snapshot of [`PlatformAddressSyncManager`] tunables and last-event counters.
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressSyncConfigSnapshot {
    pub interval_seconds: u64,
    pub watch_list_size: usize,
    pub last_event_unix_seconds: u64,
}

/// One row of the account-balance snapshot returned by
/// [`PlatformWalletManager::account_balances_blocking`].
#[derive(Debug, Clone, Copy)]
pub struct AccountBalanceRow {
    pub account_type: AccountType,
    /// Live UTXO balance (zero for keys-only and contact-owned watch-only accounts).
    pub balance: WalletCoreBalance,
    pub keys_used: u32,
    pub keys_total: u32,
}

/// Snapshot of [`IdentitySyncManager`] tunables and queue depth.
#[derive(Debug, Clone, Copy)]
pub struct IdentitySyncConfigSnapshot {
    pub interval_seconds: u64,
    pub queue_depth: usize,
}

/// Snapshot of the core SPV state for a single wallet.
#[derive(Debug, Clone, Copy)]
pub struct CoreWalletStateSnapshot {
    pub synced_height: u32,
    pub last_processed_height: u32,
}

/// Snapshot of the identity-wallet scan state for a single wallet.
#[derive(Debug, Clone, Copy)]
pub struct IdentityWalletStateSnapshot {
    pub last_scanned_index: u32,
    pub scan_pending: bool,
}

/// Snapshot of the platform-address provider state for a single wallet.
#[derive(Debug, Clone, Copy)]
pub struct PlatformAddressProviderStateSnapshot {
    pub initialized: bool,
    pub accounts_watched: usize,
    pub found_count: usize,
    pub known_balances_count: usize,
    pub watermark_height: u32,
}

/// One row of the tracked-asset-lock list.
#[derive(Debug, Clone, Copy)]
pub struct TrackedAssetLockSnapshot {
    pub outpoint: OutPoint,
    pub lock_type: u8,
    pub status: u8,
    pub registration_index: u32,
    pub instant_lock_present: bool,
    pub chain_lock_height: u32,
}

/// Snapshot of per-account metadata for a single account.
#[derive(Debug, Clone, Copy)]
pub struct AccountMetadataSnapshot {
    pub total_transactions: u64,
    pub total_utxos: u64,
}

/// Snapshot of one address-pool slot for the per-account drill-down.
#[derive(Debug, Clone)]
pub struct AccountAddressPoolSnapshot {
    /// 0=External, 1=Internal, 2=Absent, 3=AbsentHardened.
    pub pool_type: u8,
    pub gap_limit: u32,
    /// `-1` signals no addresses used yet.
    pub last_used_index: i64,
    pub addresses: Vec<AccountAddressInfoSnapshot>,
}

/// Snapshot of a single derived address inside an [`AccountAddressPoolSnapshot`].
#[derive(Debug, Clone)]
pub struct AccountAddressInfoSnapshot {
    pub pubkey_hash: [u8; 20],
    pub address_index: u32,
    pub is_used: bool,
    pub address: String,
    pub public_key_bytes: Vec<u8>,
}

/// Snapshot of one UTXO row inside an account.
#[derive(Debug, Clone)]
pub struct AccountUtxoSnapshot {
    pub outpoint: OutPoint,
    pub value_duffs: u64,
    pub script_pubkey: Vec<u8>,
    pub height: u32,
    pub is_locked: bool,
}

/// One row of a wallet's UTXO inventory page — see [`wallet_utxos_page`].
#[derive(Debug, Clone)]
pub struct WalletUtxoRow {
    pub account_type: AccountType,
    pub outpoint: OutPoint,
    pub value_duffs: u64,
    pub script_pubkey: Vec<u8>,
    pub address: String,
    pub height: u32,
    pub is_confirmed: bool,
    pub is_instantlocked: bool,
    pub is_coinbase: bool,
    pub is_locked: bool,
}

/// Cursor for [`wallet_utxos_page`]: the last row of the previous page.
pub type WalletUtxoCursor = (AccountType, OutPoint);

/// Page size [`wallet_utxos_page`] uses when the caller passes 0.
pub const WALLET_UTXO_PAGE_DEFAULT: usize = 512;
/// Maximum page size enforced by [`wallet_utxos_page`].
pub const WALLET_UTXO_PAGE_MAX: usize = 4096;

/// One store row the store asks the engine to classify — see [`classify_outpoints`].
#[derive(Debug, Clone)]
pub struct OutpointOwnershipQuery {
    pub account_type: AccountType,
    pub outpoint: OutPoint,
    pub script_pubkey: Vec<u8>,
}

/// Engine classification for an [`OutpointOwnershipQuery`].
///
/// Only [`Self::KnownUncredited`] is durable spend evidence a reconciler may act
/// on: the owning account knows the funding txid, monitors the script, does not
/// hold the coin, and a final (ChainLock-covered or already-finalized) spend
/// consumes the outpoint.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutpointClass {
    Unknown = 0,
    Unspent = 1,
    KnownUncredited = 2,
    NotOwned = 3,
}

impl OutpointClass {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Whether `account_type` is a contact's watch-only chain (`DashpayExternalAccount`).
pub fn is_watch_only_contact(account_type: &AccountType) -> bool {
    account_type.is_contact_owned()
}

fn funds_accounts(info: &PlatformWalletInfo) -> Vec<(AccountType, &ManagedCoreFundsAccount)> {
    info.core_wallet
        .accounts
        .all_accounts()
        .iter()
        .filter_map(|a| {
            a.as_funds()
                .map(|funds| (a.managed_account_type().to_account_type(), funds))
        })
        .collect()
}

/// One page of `wallet_id`'s UTXO inventory across non-contact funds accounts
/// in `(AccountType, OutPoint)` order strictly after `after`.
pub fn wallet_utxos_page(
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    after: Option<&WalletUtxoCursor>,
    limit: usize,
) -> (Vec<WalletUtxoRow>, bool) {
    let limit = if limit == 0 {
        WALLET_UTXO_PAGE_DEFAULT
    } else {
        limit.min(WALLET_UTXO_PAGE_MAX)
    };
    let Some(info) = wm.get_wallet_info(wallet_id) else {
        return (Vec::new(), false);
    };
    let mut accounts: Vec<_> = funds_accounts(info)
        .into_iter()
        .filter(|(account_type, _)| !is_watch_only_contact(account_type))
        .collect();
    accounts.sort_by_key(|account| account.0);

    let mut rows = Vec::with_capacity(limit);
    let mut has_more = false;
    'accounts: for (account_type, funds) in accounts {
        let start = match after {
            Some((cursor_account, cursor_outpoint)) => match account_type.cmp(cursor_account) {
                Ordering::Less => continue,
                Ordering::Equal => Bound::Excluded(*cursor_outpoint),
                Ordering::Greater => Bound::Unbounded,
            },
            None => Bound::Unbounded,
        };
        for (outpoint, utxo) in funds.utxos.range((start, Bound::Unbounded)) {
            if rows.len() == limit {
                has_more = true;
                break 'accounts;
            }
            rows.push(WalletUtxoRow {
                account_type,
                outpoint: *outpoint,
                value_duffs: utxo.txout.value,
                script_pubkey: utxo.txout.script_pubkey.as_bytes().to_vec(),
                address: utxo.address.to_string(),
                height: utxo.height,
                is_confirmed: utxo.is_confirmed,
                is_instantlocked: utxo.is_instantlocked,
                is_coinbase: utxo.is_coinbase,
                is_locked: utxo.is_locked,
            });
        }
    }
    (rows, has_more)
}

/// Classify each query's outpoint for `wallet_id` (positional).
/// Unknown wallets answer [`OutpointClass::Unknown`] for every query.
pub fn classify_outpoints(
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    queries: &[OutpointOwnershipQuery],
) -> Vec<OutpointClass> {
    let Some(info) = wm.get_wallet_info(wallet_id) else {
        return vec![OutpointClass::Unknown; queries.len()];
    };
    let accounts = funds_accounts(info);

    let mut candidates = Vec::new();
    let mut classes: Vec<OutpointClass> = queries
        .iter()
        .enumerate()
        .map(|(position, query)| {
            if is_watch_only_contact(&query.account_type) {
                return OutpointClass::Unknown;
            }
            if accounts
                .iter()
                .filter(|(account_type, _)| !is_watch_only_contact(account_type))
                .any(|(_, funds)| funds.utxos.contains_key(&query.outpoint))
            {
                return OutpointClass::Unspent;
            }
            let Some((_, owner)) = accounts
                .iter()
                .find(|(account_type, _)| *account_type == query.account_type)
            else {
                return OutpointClass::Unknown;
            };
            let script = ScriptBuf::from_bytes(query.script_pubkey.clone());
            if !owner.contains_script_pub_key(&script) {
                return OutpointClass::NotOwned;
            }
            let txid = &query.outpoint.txid;
            if owner.has_transaction(txid) || owner.transaction_is_finalized(txid) {
                candidates.push(position);
            }
            OutpointClass::Unknown
        })
        .collect();

    let (dropped, rest): (Vec<usize>, Vec<usize>) = candidates
        .into_iter()
        .partition(|&position| info.finalized_spends.contains(&queries[position].outpoint));
    for position in dropped {
        classes[position] = OutpointClass::KnownUncredited;
    }
    if rest.is_empty() {
        return classes;
    }
    let Some(chain_locked) = info.last_applied_chain_lock().map(|lock| lock.block_height) else {
        return classes;
    };
    let funds: Vec<_> = accounts.iter().map(|(_, funds)| *funds).collect();
    let spent = final_spends_among(
        &funds,
        rest.iter()
            .map(|&position| queries[position].outpoint)
            .collect(),
        chain_locked,
    );
    for position in rest {
        if spent.contains(&queries[position].outpoint) {
            classes[position] = OutpointClass::KnownUncredited;
        }
    }
    classes
}

/// Subset of `wanted` spent by a transaction in `accounts` at or below `chain_locked`.
fn final_spends_among(
    accounts: &[&ManagedCoreFundsAccount],
    mut wanted: HashSet<OutPoint>,
    chain_locked: u32,
) -> HashSet<OutPoint> {
    let mut spent = HashSet::new();
    let final_records = accounts
        .iter()
        .flat_map(|funds| funds.transactions().values())
        .filter(|record| {
            record
                .context
                .block_info()
                .is_some_and(|block| block.height() <= chain_locked)
        });
    for record in final_records {
        for input in &record.transaction.input {
            if wanted.remove(&input.previous_output) {
                spent.insert(input.previous_output);
            }
        }
        if wanted.is_empty() {
            break;
        }
    }
    spent
}

/// Snapshot of one transaction row inside an account.
#[derive(Debug, Clone, Copy)]
pub struct AccountTransactionSnapshot {
    pub txid: Txid,
    pub height: u32,
    pub timestamp: u64,
    pub value_delta_duffs: i64,
    pub fee_duffs: u64,
    pub is_coinbase: bool,
}

/// One row of the wallet-bound identity list.
#[derive(Debug, Clone, Copy)]
pub struct WalletIdentityRowSnapshot {
    pub registration_index: u32,
    pub identity_id: [u8; 32],
}

/// One row of the DAPI address ban-list snapshot.
#[derive(Debug, Clone)]
pub struct AddressBanInfoSnapshot {
    pub uri: String,
    pub banned: bool,
    pub ban_count: usize,
    pub banned_until_ms: Option<i64>,
    pub reason: Option<String>,
}

macro_rules! arc_accessor {
    ($(#[$meta:meta])* $ref_fn:ident, $arc_fn:ident, $field:ident : $ty:ty) => {
        $(#[$meta])*
        pub fn $ref_fn(&self) -> &$ty {
            &self.$field
        }
        $(#[$meta])*
        pub fn $arc_fn(&self) -> Arc<$ty> {
            Arc::clone(&self.$field)
        }
    };
}

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    fn with_wallet_info_blocking<R>(
        &self,
        wallet_id: &WalletId,
        f: impl FnOnce(&PlatformWalletInfo) -> R,
    ) -> Option<R> {
        let wm = self.wallet_manager.blocking_read();
        wm.get_wallet_info(wallet_id).map(f)
    }

    fn with_account_blocking<R>(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
        f: impl FnOnce(ManagedAccountRef<'_>) -> R,
    ) -> Option<R> {
        self.with_wallet_info_blocking(wallet_id, |info| {
            info.core_wallet
                .accounts
                .all_accounts()
                .into_iter()
                .find(|a| &a.managed_account_type().to_account_type() == target)
                .map(f)
        })
        .flatten()
    }

    /// Persistence contracts attested by this manager's configured backend.
    pub fn persistence_capabilities(&self) -> PersistenceCapabilities {
        self.persister.persistence_capabilities()
    }

    /// Snapshot of every DAPI address' ban state.
    pub fn address_ban_info_blocking(&self) -> Vec<AddressBanInfoSnapshot> {
        self.sdk
            .address_ban_info()
            .into_iter()
            .map(|info| AddressBanInfoSnapshot {
                uri: info.uri,
                banned: info.banned,
                ban_count: info.ban_count,
                banned_until_ms: info.banned_until.map(|t| t.timestamp_millis()),
                reason: info.reason,
            })
            .collect()
    }

    arc_accessor!(sdk, sdk_arc, sdk: Sdk);
    arc_accessor!(spv, spv_arc, spv_manager: SpvRuntime);
    arc_accessor!(
        platform_address_sync,
        platform_address_sync_arc,
        platform_address_sync_manager: PlatformAddressSyncManager
    );
    arc_accessor!(
        identity_sync,
        identity_sync_arc,
        identity_sync_manager: IdentitySyncManager<P>
    );
    arc_accessor!(
        dashpay_sync,
        dashpay_sync_arc,
        dashpay_sync_manager: DashPaySyncManager
    );
    arc_accessor!(dpns_sync, dpns_sync_arc, dpns_sync_manager: DpnsSyncManager);
    arc_accessor!(
        #[cfg(feature = "shielded")]
        shielded_sync,
        shielded_sync_arc,
        shielded_sync_manager: ShieldedSyncManager
    );

    /// Access the state transition stream.
    pub fn state_transition_watch(&self) -> &StateTransitionWatch {
        &self.state_transition_watch
    }

    /// Get a clone of a wallet by its ID (wait-free `ArcSwap` lookup).
    pub async fn get_wallet(&self, wallet_id: &WalletId) -> Option<Arc<PlatformWallet>> {
        self.get_wallet_blocking(wallet_id)
    }

    /// Synchronous wait-free twin of [`Self::get_wallet`].
    pub fn get_wallet_blocking(&self, wallet_id: &WalletId) -> Option<Arc<PlatformWallet>> {
        self.wallets.load().get(wallet_id).cloned()
    }

    /// List all wallet IDs (wait-free `ArcSwap` snapshot).
    pub async fn wallet_ids(&self) -> Vec<WalletId> {
        self.list_wallet_ids_blocking()
    }

    /// Read per-account live UTXO balance and key-usage snapshots for a wallet.
    /// Must NOT be called from within a tokio async task (`blocking_read`).
    pub fn account_balances_blocking(&self, wallet_id: &WalletId) -> Vec<AccountBalanceRow> {
        self.with_wallet_info_blocking(wallet_id, |info| {
            let last_processed_height = info.core_wallet.metadata.last_processed_height;
            info.core_wallet
                .accounts
                .all_accounts()
                .iter()
                .map(|account| {
                    let account_type = account.managed_account_type().to_account_type();
                    let balance = account
                        .as_funds()
                        .filter(|_| !account_type.is_contact_owned())
                        .map(|a| computed_core_balance(a, last_processed_height))
                        .unwrap_or_default();
                    let (keys_used, keys_total) = account
                        .managed_account_type()
                        .address_pools()
                        .iter()
                        .fold((0u32, 0u32), |(used, total), pool| {
                            let pool_used = pool
                                .addresses()
                                .values()
                                .filter(|info| matches!(info.state, AddressState::Used))
                                .count() as u32;
                            (used + pool_used, total + pool.addresses().len() as u32)
                        });
                    AccountBalanceRow {
                        account_type,
                        balance,
                        keys_used,
                        keys_total,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// Atomic snapshot of every registered wallet id.
    pub fn list_wallet_ids_blocking(&self) -> Vec<WalletId> {
        self.wallets.load().keys().copied().collect()
    }

    /// Network a registered wallet belongs to, or `None` if unknown.
    pub fn wallet_network_blocking(&self, wallet_id: &WalletId) -> Option<Network> {
        self.with_wallet_info_blocking(wallet_id, |info| info.core_wallet.network())
    }

    /// Snapshot of [`PlatformAddressSyncManager`] tunables and last-pass timestamp.
    pub fn platform_address_sync_config_blocking(&self) -> PlatformAddressSyncConfigSnapshot {
        PlatformAddressSyncConfigSnapshot {
            interval_seconds: self
                .platform_address_sync_manager
                .interval()
                .as_secs()
                .max(1),
            watch_list_size: self.wallets.load().len(),
            last_event_unix_seconds: self
                .platform_address_sync_manager
                .last_sync_unix_seconds()
                .unwrap_or(0),
        }
    }

    /// Snapshot of [`IdentitySyncManager`] tunables and queue depth.
    pub fn identity_sync_config_blocking(&self) -> IdentitySyncConfigSnapshot {
        IdentitySyncConfigSnapshot {
            interval_seconds: self.identity_sync_manager.interval().as_secs().max(1),
            queue_depth: self
                .identity_sync_manager
                .try_queue_depth()
                .unwrap_or_default(),
        }
    }

    /// Snapshot of the core wallet's SPV heights for a single wallet.
    pub fn core_wallet_state_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<CoreWalletStateSnapshot> {
        self.with_wallet_info_blocking(wallet_id, |info| CoreWalletStateSnapshot {
            synced_height: info.core_wallet.metadata.synced_height,
            last_processed_height: info.core_wallet.metadata.last_processed_height,
        })
    }

    /// Rewind a wallet's in-memory SPV filter-scan checkpoint (`synced_height`)
    /// to `from_height` when strictly below the current checkpoint, arming the
    /// rewind barrier and owed cursor. Returns `false` if `wallet_id` is unknown.
    pub fn spv_rescan_filters_blocking(&self, wallet_id: &WalletId, from_height: u32) -> bool {
        let mut wm = self.wallet_manager.blocking_write();
        let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
            return false;
        };
        let current_height = info.core_wallet.metadata.synced_height;
        if from_height >= current_height {
            tracing::debug!(
                wallet_id = %hex::encode(wallet_id),
                from_height,
                current_height,
                "SPV rescan: ignored non-rewind checkpoint request"
            );
            return true;
        }
        info.core_wallet.update_synced_height(from_height);
        info.rewind_barrier.arm();
        let epoch = info.rewind_barrier.epoch();
        info.dashpay_backfill.owe_cursor(from_height, epoch);
        tracing::info!(
            wallet_id = %hex::encode(wallet_id),
            from_height,
            "SPV rescan: rewound wallet synced_height to arm a filter rescan"
        );
        true
    }

    /// Snapshot of identity-wallet scan state for a single wallet.
    pub fn identity_wallet_state_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<IdentityWalletStateSnapshot> {
        self.with_wallet_info_blocking(wallet_id, |info| IdentityWalletStateSnapshot {
            last_scanned_index: info
                .identity_manager
                .highest_registration_index(wallet_id)
                .unwrap_or(0),
            scan_pending: false,
        })
    }

    /// Snapshot of the platform-address provider state for a single wallet.
    pub fn platform_address_provider_state_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<PlatformAddressProviderStateSnapshot> {
        let wallet = self.wallets.load().get(wallet_id)?.clone();
        let provider_lock = wallet.platform().provider_for_diagnostics();
        let guard = provider_lock.blocking_read();
        let Some(provider) = guard.as_ref() else {
            return Some(PlatformAddressProviderStateSnapshot {
                initialized: false,
                accounts_watched: 0,
                found_count: 0,
                known_balances_count: 0,
                watermark_height: 0,
            });
        };
        let (accounts_watched, found_count, known_balances_count) =
            provider.diagnostic_counts(wallet_id);
        Some(PlatformAddressProviderStateSnapshot {
            initialized: true,
            accounts_watched,
            found_count,
            known_balances_count,
            watermark_height: provider.diagnostic_sync_height_u32(),
        })
    }

    /// Snapshot of the wallet's tracked-asset-lock list.
    pub fn tracked_asset_locks_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Vec<TrackedAssetLockSnapshot> {
        self.with_wallet_info_blocking(wallet_id, |info| {
            info.tracked_asset_locks
                .values()
                .map(|lock| {
                    let status = match &lock.status {
                        AssetLockStatus::Built => 0,
                        AssetLockStatus::Broadcast => 1,
                        AssetLockStatus::InstantSendLocked => 2,
                        AssetLockStatus::ChainLocked => 3,
                        AssetLockStatus::Consumed => 4,
                        AssetLockStatus::RecoveredFromChain => 5,
                        AssetLockStatus::DrainCompleted => 6,
                    };
                    let (instant_lock_present, chain_lock_height) = match &lock.proof {
                        Some(AssetLockProof::Instant(_)) => (true, 0u32),
                        Some(AssetLockProof::Chain(c)) => (false, c.core_chain_locked_height),
                        None => (false, 0u32),
                    };
                    TrackedAssetLockSnapshot {
                        outpoint: lock.out_point,
                        lock_type: asset_lock_funding_type_to_u8(&lock.funding_type),
                        status,
                        registration_index: lock.identity_index,
                        instant_lock_present,
                        chain_lock_height,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// Snapshot of the wallet's InstantSend lock txids.
    pub fn instant_send_locks_blocking(&self, wallet_id: &WalletId) -> Vec<Txid> {
        self.with_wallet_info_blocking(wallet_id, |info| {
            info.core_wallet
                .instant_send_locks()
                .iter()
                .copied()
                .collect()
        })
        .unwrap_or_default()
    }

    /// Snapshot of per-account metadata for one account.
    pub fn account_metadata_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
    ) -> Option<AccountMetadataSnapshot> {
        self.with_account_blocking(wallet_id, target, |account| AccountMetadataSnapshot {
            total_transactions: account.transactions().len() as u64,
            total_utxos: account
                .as_funds()
                .map(|a| a.utxos.len() as u64)
                .unwrap_or(0),
        })
    }

    /// Snapshot of the address pools for one account.
    pub fn account_address_pools_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
    ) -> Vec<AccountAddressPoolSnapshot> {
        self.with_account_blocking(wallet_id, target, |account| {
            account
                .managed_account_type()
                .address_pools()
                .iter()
                .map(|pool| pool_snapshot(pool))
                .collect()
        })
        .unwrap_or_default()
    }

    /// Shared wallet-manager lock for callers taking the read lock outside
    /// another guard (e.g. FFI handle registry).
    pub fn wallet_manager_arc(&self) -> Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
        Arc::clone(&self.wallet_manager)
    }

    /// [`wallet_utxos_page`] under this manager's read lock (blocking).
    pub fn wallet_utxos_page_blocking(
        &self,
        wallet_id: &WalletId,
        after: Option<&WalletUtxoCursor>,
        limit: usize,
    ) -> (Vec<WalletUtxoRow>, bool) {
        let wm = self.wallet_manager.blocking_read();
        wallet_utxos_page(&wm, wallet_id, after, limit)
    }

    /// [`classify_outpoints`] under this manager's read lock (blocking).
    pub fn classify_outpoints_blocking(
        &self,
        wallet_id: &WalletId,
        queries: &[OutpointOwnershipQuery],
    ) -> Vec<OutpointClass> {
        let wm = self.wallet_manager.blocking_read();
        classify_outpoints(&wm, wallet_id, queries)
    }

    /// Snapshot of every UTXO row on one account.
    pub fn account_utxos_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
    ) -> Vec<AccountUtxoSnapshot> {
        self.with_account_blocking(wallet_id, target, |account| {
            let Some(funds) = account.as_funds() else {
                return Vec::new();
            };
            funds
                .utxos
                .values()
                .map(|utxo: &Utxo| AccountUtxoSnapshot {
                    outpoint: utxo.outpoint,
                    value_duffs: utxo.txout.value,
                    script_pubkey: utxo.txout.script_pubkey.as_bytes().to_vec(),
                    height: utxo.height,
                    is_locked: utxo.is_locked,
                })
                .collect()
        })
        .unwrap_or_default()
    }

    /// Paginated snapshot of an account's transaction list (`page_limit == 0` means no limit).
    pub fn account_transactions_blocking(
        &self,
        wallet_id: &WalletId,
        target: &AccountType,
        page_offset: usize,
        page_limit: usize,
    ) -> Vec<AccountTransactionSnapshot> {
        self.with_account_blocking(wallet_id, target, |account| {
            let take = if page_limit == 0 {
                usize::MAX
            } else {
                page_limit
            };
            account
                .transactions()
                .values()
                .skip(page_offset)
                .take(take)
                .map(tx_record_snapshot)
                .collect()
        })
        .unwrap_or_default()
    }

    /// Provider special transactions across all accounts (deduped by txid),
    /// paired with DML validity snapshot and operator/platform-node ownership maps.
    pub fn provider_masternode_txs_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Option<ProviderMasternodeTxs> {
        // Release wallet_manager lock before acquiring SPV / platform_wallet locks.
        let (network, txs, operator_scan_max, platform_index) =
            self.with_wallet_info_blocking(wallet_id, |info| {
                let network = info.core_wallet.network();
                let mut by_txid: BTreeMap<Txid, (u32, u32, Transaction)> = BTreeMap::new();
                for account in info.core_wallet.accounts.all_accounts().iter() {
                    for record in account.transactions().values() {
                        if record.transaction.special_transaction_payload.is_none() {
                            continue;
                        }
                        let height = record.context.block_info().map(|b| b.height()).unwrap_or(0);
                        let position = record
                            .context
                            .block_info()
                            .and_then(|b| b.position())
                            .unwrap_or(0);
                        by_txid
                            .entry(record.txid)
                            .or_insert_with(|| (height, position, record.transaction.clone()));
                    }
                }

                let operator_scan_max = info
                    .core_wallet
                    .accounts
                    .provider_operator_keys
                    .as_ref()
                    .and_then(|acct| {
                        acct.managed_account_type()
                            .address_pools()
                            .iter()
                            .filter_map(|p| p.highest_generated())
                            .max()
                    })
                    .map(|h| h.saturating_add(1))
                    .unwrap_or(PROVIDER_KEY_WINDOW)
                    .max(PROVIDER_KEY_WINDOW);

                let mut platform_index: HashMap<[u8; 20], u32> = HashMap::new();
                if let Some(acct) = info.core_wallet.accounts.provider_platform_keys.as_ref() {
                    for pool in acct.managed_account_type().address_pools() {
                        for entry in pool.addresses().values() {
                            if let Some(PublicKeyType::EdDSA(pk)) = &entry.public_key {
                                if let Ok(pk32) = <[u8; 32]>::try_from(pk.as_slice()) {
                                    let node_id = EddsaPkHash::from(EddsaPkBytes::from_bytes(pk32))
                                        .to_canonical_bytes();
                                    platform_index.insert(node_id, entry.index);
                                }
                            }
                        }
                    }
                }

                (
                    network,
                    by_txid.into_values().collect::<Vec<_>>(),
                    operator_scan_max,
                    platform_index,
                )
            })?;

        let dml = self.spv().masternode_validity_snapshot_blocking();

        let mut operator_index: HashMap<[u8; 48], u32> = HashMap::new();
        if let Some(platform_wallet) = self.wallets.load().get(wallet_id).cloned() {
            for index in 0..operator_scan_max {
                match platform_wallet.derive_provider_key_at_index(
                    ProviderKeyKind::Operator,
                    index,
                    None,
                    false,
                ) {
                    Ok(key) => {
                        if let Some((basic, legacy)) = key.operator_key_forms() {
                            operator_index.insert(basic, index);
                            if let Some(legacy) = legacy {
                                operator_index.insert(legacy, index);
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        }

        Some((network, txs, dml, operator_index, platform_index))
    }

    /// Snapshot of the wallet's `out_of_wallet_identities` keys.
    pub fn identity_manager_out_of_wallet_ids_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Vec<Identifier> {
        self.with_wallet_info_blocking(wallet_id, |info| {
            info.identity_manager
                .out_of_wallet_identities
                .keys()
                .copied()
                .collect()
        })
        .unwrap_or_default()
    }

    /// Ordered `(registration_index, identity_id)` rows for a wallet.
    pub fn identity_manager_wallet_identities_blocking(
        &self,
        wallet_id: &WalletId,
    ) -> Vec<WalletIdentityRowSnapshot> {
        self.with_wallet_info_blocking(wallet_id, |info| {
            info.identity_manager
                .wallet_identities
                .get(wallet_id)
                .map(|inner| {
                    inner
                        .iter()
                        .map(|(reg_idx, managed)| WalletIdentityRowSnapshot {
                            registration_index: *reg_idx,
                            identity_id: managed.identity.id().to_buffer(),
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// Helper conversions
// ---------------------------------------------------------------------------

fn asset_lock_funding_type_to_u8(ty: &AssetLockFundingType) -> u8 {
    match ty {
        AssetLockFundingType::IdentityRegistration => 0,
        AssetLockFundingType::IdentityTopUp => 1,
        AssetLockFundingType::IdentityTopUpNotBound => 2,
        AssetLockFundingType::IdentityInvitation => 3,
        AssetLockFundingType::AssetLockAddressTopUp => 4,
        AssetLockFundingType::AssetLockShieldedAddressTopUp => 5,
    }
}

fn pool_snapshot(pool: &AddressPool) -> AccountAddressPoolSnapshot {
    let pool_type: u8 = match pool.pool_type() {
        AddressPoolType::External => 0,
        AddressPoolType::Internal => 1,
        AddressPoolType::Absent => 2,
        AddressPoolType::AbsentHardened => 3,
    };
    AccountAddressPoolSnapshot {
        pool_type,
        gap_limit: pool.gap_limit(),
        last_used_index: pool.highest_used().map(|i| i as i64).unwrap_or(-1),
        addresses: pool.addresses().values().map(addr_info_snapshot).collect(),
    }
}

fn addr_info_snapshot(info: &AddressInfo) -> AccountAddressInfoSnapshot {
    let mut pubkey_hash = [0u8; 20];
    if let Some(bytes) = info.address.script_pubkey().p2pkh_public_key_hash_bytes() {
        if bytes.len() == 20 {
            pubkey_hash.copy_from_slice(bytes);
        }
    }
    let public_key_bytes = match &info.public_key {
        Some(PublicKeyType::ECDSA(b))
        | Some(PublicKeyType::EdDSA(b))
        | Some(PublicKeyType::BLS(b)) => b.clone(),
        None => Vec::new(),
    };
    AccountAddressInfoSnapshot {
        pubkey_hash,
        address_index: info.index,
        is_used: matches!(info.state, AddressState::Used),
        address: info.address.to_string(),
        public_key_bytes,
    }
}

fn tx_record_snapshot(rec: &TransactionRecord) -> AccountTransactionSnapshot {
    let (height, timestamp) = match &rec.context {
        TransactionContext::Mempool | TransactionContext::InstantSend(_) => (0u32, 0u64),
        TransactionContext::InBlock(bi) | TransactionContext::InChainLockedBlock(bi) => {
            (bi.height(), bi.timestamp() as u64)
        }
    };
    AccountTransactionSnapshot {
        txid: rec.txid,
        height,
        timestamp,
        value_delta_duffs: rec.net_amount,
        fee_duffs: rec.fee.unwrap_or(0),
        is_coinbase: rec.transaction.is_coin_base(),
    }
}

/// Read-only [`WalletCoreBalance`] over an account's live UTXO set, matching
/// `ManagedCoreFundsAccount::update_balance`'s bucket rules.
fn computed_core_balance(
    account: &ManagedCoreFundsAccount,
    last_processed_height: u32,
) -> WalletCoreBalance {
    let mut confirmed = 0u64;
    let mut unconfirmed = 0u64;
    let mut immature = 0u64;
    let mut locked = 0u64;
    for utxo in account.utxos.values() {
        let value = utxo.txout.value;
        if utxo.is_locked {
            locked += value;
        } else if !utxo.is_mature(last_processed_height) {
            immature += value;
        } else if utxo.is_confirmed || utxo.is_instantlocked || utxo.is_trusted {
            confirmed += value;
        } else {
            unconfirmed += value;
        }
    }
    WalletCoreBalance::new(confirmed, unconfirmed, immature, locked)
}

#[cfg(test)]
mod tests {
    use dashcore::{BlockHash, Transaction};
    use key_wallet::account::StandardAccountType;
    use key_wallet::bip32::{ChildIndex, ExtendedPrivKey, ExtendedPubKey};
    #[cfg(not(feature = "keep-finalized-transactions"))]
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::transaction_checking::{
        BlockInfo, TransactionContext, WalletTransactionChecker,
    };
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::Network;
    use key_wallet_manager::WalletManager;
    use tokio::sync::RwLock;

    use super::*;
    use crate::events::PlatformEventHandler;
    use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::{
        funded_wallet_manager_with_contact, funded_wallet_manager_with_outputs,
    };

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn new_test_manager() -> Arc<PlatformWalletManager<RecordingPersister>> {
        Arc::new(PlatformWalletManager::new(
            Arc::new(mock_testnet_sdk()),
            Arc::new(RecordingPersister::new()),
            Arc::new(NoopEventHandler) as Arc<dyn PlatformEventHandler>,
        ))
    }

    fn bip44_account_mut<'a>(
        wm: &'a mut WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
    ) -> (u32, &'a mut ManagedCoreFundsAccount) {
        let info = wm.get_wallet_info_mut(wallet_id).expect("wallet");
        let height = info.core_wallet.metadata.last_processed_height;
        let account = info
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("bip44 account 0");
        (height, account)
    }

    fn folded_buckets(rows: &[AccountBalanceRow]) -> (u64, u64, u64, u64) {
        rows.iter().fold((0, 0, 0, 0), |(c, u, i, l), row| {
            (
                c + row.balance.confirmed(),
                u + row.balance.unconfirmed(),
                i + row.balance.immature(),
                l + row.balance.locked(),
            )
        })
    }

    async fn manager_over_funded_fixture(
        funded: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    ) -> Arc<PlatformWalletManager<RecordingPersister>> {
        let manager = new_test_manager();
        let adopted = std::mem::replace(
            &mut *funded.write().await,
            WalletManager::<PlatformWalletInfo>::new(Network::Testnet),
        );
        *manager.wallet_manager.write().await = adopted;
        manager
    }

    async fn account_buckets(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
        wallet_id: WalletId,
    ) -> (u64, u64, u64, u64) {
        let manager = Arc::clone(manager);
        tokio::task::spawn_blocking(move || {
            folded_buckets(&manager.account_balances_blocking(&wallet_id))
        })
        .await
        .expect("blocking accessor task")
    }

    #[tokio::test]
    async fn spv_rescan_only_rewinds_known_wallets() {
        let manager = new_test_manager();
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let wallet_id = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &mnemonic.to_seed(""),
                WalletAccountCreationOptions::Default,
                Some(100),
            )
            .await
            .expect("wallet registration")
            .wallet_id();

        tokio::task::spawn_blocking(move || {
            let initial_height = manager
                .core_wallet_state_blocking(&wallet_id)
                .expect("known wallet")
                .synced_height;
            let rewound_height = initial_height - 20;
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, rewound_height));
            assert_eq!(
                manager
                    .core_wallet_state_blocking(&wallet_id)
                    .expect("known wallet")
                    .synced_height,
                rewound_height
            );
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, rewound_height));
            assert!(manager.spv_rescan_filters_blocking(&wallet_id, initial_height + 20));
            assert_eq!(
                manager
                    .core_wallet_state_blocking(&wallet_id)
                    .expect("known wallet")
                    .synced_height,
                rewound_height
            );
            assert!(!manager.spv_rescan_filters_blocking(&[0xFF; 32], 40));
        })
        .await
        .expect("blocking accessor task");
    }

    #[tokio::test]
    async fn account_balances_blocking_ignores_the_stale_cache() {
        let (funded, wallet_id, _balance, _signer) = funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[7_000_000, 3_000_000],
        )
        .await;
        let manager = manager_over_funded_fixture(funded).await;

        let cached = {
            let mut wm = manager.wallet_manager.write().await;
            let (height, account) = bip44_account_mut(&mut wm, &wallet_id);
            account.update_balance(height);
            account.balance
        };
        assert_eq!(cached.total(), 10_000_000);
        assert_eq!(
            account_buckets(&manager, wallet_id).await,
            (
                cached.confirmed(),
                cached.unconfirmed(),
                cached.immature(),
                cached.locked()
            )
        );

        let locked_value = {
            let mut wm = manager.wallet_manager.write().await;
            let (_, account) = bip44_account_mut(&mut wm, &wallet_id);
            let first = *account.utxos.keys().next().expect("funded utxo");
            let utxo = account.utxos.get_mut(&first).expect("funded utxo");
            utxo.is_locked = true;
            assert_eq!(account.balance, cached);
            utxo.txout.value
        };
        assert_eq!(
            account_buckets(&manager, wallet_id).await,
            (
                cached.confirmed() - locked_value,
                cached.unconfirmed(),
                cached.immature(),
                locked_value
            )
        );

        {
            let mut wm = manager.wallet_manager.write().await;
            let (_, account) = bip44_account_mut(&mut wm, &wallet_id);
            account.utxos.clear();
            assert_eq!(account.balance.total(), cached.total());
        }
        assert_eq!(account_buckets(&manager, wallet_id).await, (0, 0, 0, 0));
    }

    #[tokio::test]
    async fn should_leave_a_contacts_watch_only_account_out_of_the_account_balances() {
        const BIP44: u64 = 9_000_000;
        const RECEIVED_FROM_CONTACT: u64 = 2_000_000;
        const PAID_TO_CONTACT: u64 = 100_000;

        let (funded, wallet_id, _generation, _signer, receiving_type) =
            funded_wallet_manager_with_contact(&[BIP44], &[RECEIVED_FROM_CONTACT]).await;

        let external_type = AccountType::DashpayExternalAccount {
            index: ChildIndex::ZERO,
            user_identity_id: [0xAA; 32],
            friend_identity_id: [0xBB; 32],
        };
        let wallet_balance = {
            let mut wm = funded.write().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
            let contact_xpub = ExtendedPubKey::from_priv(
                &ExtendedPrivKey::new_master(Network::Testnet, &[7u8; 64])
                    .expect("contact master key"),
            );
            let mut managed = ManagedCoreFundsAccount::from_account(&key_wallet::Account {
                parent_wallet_id: Some(wallet_id),
                account_type: external_type,
                network: Network::Testnet,
                account_xpub: contact_xpub,
                is_watch_only: true,
            })
            .expect("managed contact account");
            let contact_address = managed
                .next_address_with_info(Some(&contact_xpub))
                .expect("contact address")
                .address;
            wallet
                .add_account(external_type, Some(contact_xpub))
                .expect("add external account");
            info.core_wallet
                .accounts
                .insert_funds_bearing_account(managed)
                .expect("insert external account");

            let payment = Transaction::dummy(&contact_address, 2..3, &[PAID_TO_CONTACT]);
            let context = TransactionContext::InChainLockedBlock(BlockInfo::new(
                2,
                BlockHash::all_zeros(),
                1_700_000_100,
            ));
            assert!(
                info.check_core_transaction(&payment, context, wallet, true, true)
                    .await
                    .is_relevant
            );
            let held: u64 = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .values()
                .flat_map(|account| account.utxos.values())
                .map(|utxo| utxo.txout.value)
                .sum();
            assert_eq!(held, PAID_TO_CONTACT);
            info.core_wallet.update_balance();
            info.core_wallet.balance().total()
        };

        let manager = manager_over_funded_fixture(funded).await;
        let rows = {
            let manager = Arc::clone(&manager);
            tokio::task::spawn_blocking(move || manager.account_balances_blocking(&wallet_id))
                .await
                .expect("blocking accessor task")
        };

        let external = rows
            .iter()
            .find(|row| row.account_type == external_type)
            .expect("external row");
        assert_eq!(external.balance.total(), 0);
        assert!(external.keys_total > 0);
        assert_eq!(
            rows.iter()
                .find(|row| row.account_type == receiving_type)
                .expect("receiving row")
                .balance
                .total(),
            RECEIVED_FROM_CONTACT
        );
        let total: u64 = rows.iter().map(|row| row.balance.total()).sum();
        assert_eq!(total, BIP44 + RECEIVED_FROM_CONTACT);
        assert_eq!(total, wallet_balance);
    }

    #[tokio::test]
    async fn computed_core_balance_matches_update_balance_bucket_for_bucket() {
        let (wallet_manager, wallet_id, _balance, _signer) = funded_wallet_manager_with_outputs(
            StandardAccountType::BIP44Account,
            &[7_000_000, 3_000_000],
        )
        .await;

        let mut wm = wallet_manager.write().await;
        let (height, account) = bip44_account_mut(&mut wm, &wallet_id);

        account.update_balance(height);
        let funded = account.balance;
        assert_eq!(funded.total(), 10_000_000);
        assert_eq!(computed_core_balance(account, height), funded);

        let first = *account.utxos.keys().next().expect("funded utxo");
        let locked_value = {
            let utxo = account.utxos.get_mut(&first).expect("funded utxo");
            utxo.is_locked = true;
            utxo.txout.value
        };
        let live = computed_core_balance(account, height);
        assert_eq!(live.locked(), locked_value);
        assert_eq!(live.confirmed(), funded.confirmed() - locked_value);
        assert_eq!(live.total(), funded.total());

        account.utxos.clear();
        assert_eq!(computed_core_balance(account, height).total(), 0);
    }
}

#[cfg(test)]
pub(crate) mod txo_inventory_tests {
    use dashcore::blockdata::script::Builder;
    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use dashcore::opcodes::all::OP_RETURN;
    use dashcore::{
        Address, BlockHash, Network, OutPoint, PublicKey, ScriptBuf, Transaction, TxIn, TxOut,
        Txid, Witness,
    };
    use key_wallet::account::{AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    #[cfg(not(feature = "keep-finalized-transactions"))]
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::transaction_checking::{
        BlockInfo, TransactionContext, WalletTransactionChecker,
    };
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet_manager::WalletManager;

    use super::{
        classify_outpoints, wallet_utxos_page, OutpointClass, OutpointOwnershipQuery,
        WALLET_UTXO_PAGE_MAX,
    };
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

    pub(crate) fn bip44_account_0() -> AccountType {
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        }
    }

    pub(crate) fn in_block(height: u32) -> TransactionContext {
        TransactionContext::InBlock(BlockInfo::new(
            height,
            BlockHash::from_slice(&[6u8; 32]).expect("valid block hash"),
            1_234_567_890,
        ))
    }

    fn input(previous_output: OutPoint) -> TxIn {
        TxIn {
            previous_output,
            script_sig: ScriptBuf::new(),
            sequence: 0xffff_ffff,
            witness: Witness::new(),
        }
    }

    pub(crate) fn funding(script_pubkey: ScriptBuf, seed: u8, value: u64) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![input(OutPoint {
                txid: Txid::from_slice(&[seed; 32]).expect("valid txid"),
                vout: 0,
            })],
            output: vec![TxOut {
                value,
                script_pubkey,
            }],
            special_transaction_payload: None,
        }
    }

    pub(crate) fn collateral_burn(coin: OutPoint) -> Transaction {
        Transaction {
            version: 2,
            lock_time: 0,
            input: vec![input(coin)],
            output: vec![TxOut {
                value: 0,
                script_pubkey: Builder::new().push_opcode(OP_RETURN).into_script(),
            }],
            special_transaction_payload: None,
        }
    }

    fn foreign_script() -> ScriptBuf {
        const TEST_PUBKEY_G: [u8; 33] = [
            0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce,
            0x87, 0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81,
            0x5b, 0x16, 0xf8, 0x17, 0x98,
        ];
        let pubkey = PublicKey::from_slice(&TEST_PUBKEY_G).expect("valid pubkey");
        Address::p2pkh(&pubkey, Network::Testnet).script_pubkey()
    }

    pub(crate) fn manager_with(
        ctx: TestWalletContext,
    ) -> (WalletManager<PlatformWalletInfo>, WalletId) {
        let info = PlatformWalletInfo::from_core(ctx.managed_wallet);
        let mut wm = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
        let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");
        (wm, wallet_id)
    }

    pub(crate) fn query(
        account_type: AccountType,
        outpoint: OutPoint,
        script: &ScriptBuf,
    ) -> OutpointOwnershipQuery {
        OutpointOwnershipQuery {
            account_type,
            outpoint,
            script_pubkey: script.as_bytes().to_vec(),
        }
    }

    async fn fund_coin(
        ctx: &mut TestWalletContext,
        script: &ScriptBuf,
        seed: u8,
        value: u64,
        height: u32,
    ) -> OutPoint {
        let tx = funding(script.clone(), seed, value);
        assert!(
            ctx.check_transaction(&tx, in_block(height))
                .await
                .is_relevant
        );
        OutPoint {
            txid: tx.txid(),
            vout: 0,
        }
    }

    #[tokio::test]
    async fn pages_walk_every_coin_once_in_order_and_terminate() {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        let address = ctx.receive_address.to_string();
        let mut coins = Vec::new();
        for (seed, value) in [(11u8, 1_000u64), (12, 2_000), (13, 3_000)] {
            coins.push(fund_coin(&mut ctx, &script, seed, value, 100_000 + seed as u32).await);
        }
        let (wm, wallet_id) = manager_with(ctx);

        let mut walked = Vec::new();
        let mut cursor = None;
        let mut pages = 0;
        loop {
            let (rows, has_more) = wallet_utxos_page(&wm, &wallet_id, cursor.as_ref(), 2);
            pages += 1;
            for row in &rows {
                assert_eq!(row.account_type, bip44_account_0());
                assert_eq!(row.address, address);
                assert_eq!(row.script_pubkey, script.as_bytes());
                assert!(row.is_confirmed && row.height >= 100_011);
                walked.push(row.outpoint);
            }
            match rows.last() {
                Some(last) if has_more => cursor = Some((last.account_type, last.outpoint)),
                _ => break,
            }
        }
        assert_eq!(pages, 2);
        coins.sort();
        assert_eq!(walked, coins);

        let (all, more) = wallet_utxos_page(&wm, &wallet_id, None, 0);
        assert_eq!((all.len(), more), (3, false));
        assert_eq!(
            wallet_utxos_page(&wm, &wallet_id, None, WALLET_UTXO_PAGE_MAX * 4)
                .0
                .len(),
            3
        );
        let (none, more) = wallet_utxos_page(&wm, &[0xEEu8; 32], None, 10);
        assert!(none.is_empty() && !more);
    }

    #[tokio::test]
    async fn classifies_unspent_known_uncredited_not_owned_and_unknown() {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();

        let held_coin = fund_coin(&mut ctx, &script, 21, 5_000, 100_000).await;

        let burned = funding(script.clone(), 22, 19_549);
        let burned_coin = OutPoint {
            txid: burned.txid(),
            vout: 0,
        };
        assert!(
            !ctx.check_transaction(&collateral_burn(burned_coin), in_block(100_002))
                .await
                .is_relevant
        );
        assert!(
            ctx.check_transaction(&burned, in_block(100_001))
                .await
                .is_relevant
        );

        let spent_coin = fund_coin(&mut ctx, &script, 23, 7_000, 100_003).await;
        assert!(
            ctx.check_transaction(&collateral_burn(spent_coin), in_block(100_004))
                .await
                .is_relevant
        );

        let mempool_spent_coin = fund_coin(&mut ctx, &script, 24, 9_000, 100_005).await;
        assert!(
            ctx.check_transaction(
                &collateral_burn(mempool_spent_coin),
                TransactionContext::Mempool
            )
            .await
            .is_relevant
        );

        ctx.managed_wallet.metadata.last_applied_chain_lock = Some(ChainLock::dummy(100_005));
        let (wm, wallet_id) = manager_with(ctx);
        let never_seen = OutPoint {
            txid: Txid::from_slice(&[0x99u8; 32]).expect("txid"),
            vout: 0,
        };
        let queries = vec![
            query(bip44_account_0(), held_coin, &script),
            query(bip44_account_0(), burned_coin, &script),
            query(bip44_account_0(), spent_coin, &script),
            query(bip44_account_0(), mempool_spent_coin, &script),
            query(bip44_account_0(), burned_coin, &foreign_script()),
            query(bip44_account_0(), never_seen, &script),
            query(
                AccountType::CoinJoin {
                    index: ChildIndex::ZERO,
                },
                burned_coin,
                &script,
            ),
            query(
                AccountType::CoinJoin {
                    index: ChildIndex::new_const(7),
                },
                burned_coin,
                &script,
            ),
            query(
                AccountType::DashpayExternalAccount {
                    index: ChildIndex::ZERO,
                    user_identity_id: [0x11u8; 32],
                    friend_identity_id: [0x22u8; 32],
                },
                held_coin,
                &script,
            ),
        ];
        assert_eq!(
            classify_outpoints(&wm, &wallet_id, &queries),
            vec![
                OutpointClass::Unspent,
                OutpointClass::Unknown,
                OutpointClass::KnownUncredited,
                OutpointClass::Unknown,
                OutpointClass::NotOwned,
                OutpointClass::Unknown,
                OutpointClass::NotOwned,
                OutpointClass::Unknown,
                OutpointClass::Unknown,
            ]
        );
        assert_eq!(
            classify_outpoints(&wm, &[0xEEu8; 32], &queries[..2]),
            vec![OutpointClass::Unknown, OutpointClass::Unknown]
        );
        assert!(classify_outpoints(&wm, &wallet_id, &[]).is_empty());
    }

    async fn wallet_with_a_spent_coin() -> (
        WalletManager<PlatformWalletInfo>,
        WalletId,
        OutpointOwnershipQuery,
        Transaction,
    ) {
        let mut ctx = TestWalletContext::new_random();
        let script = ctx.receive_address.script_pubkey();
        let funded = funding(script.clone(), 41, 6_000);
        assert!(
            ctx.check_transaction(&funded, in_block(100_000))
                .await
                .is_relevant
        );
        let coin = OutPoint {
            txid: funded.txid(),
            vout: 0,
        };
        let spend = collateral_burn(coin);
        let (wm, wallet_id) = manager_with(ctx);
        (
            wm,
            wallet_id,
            query(bip44_account_0(), coin, &script),
            spend,
        )
    }

    #[cfg(not(feature = "keep-finalized-transactions"))]
    fn spend_record_kept(
        wm: &WalletManager<PlatformWalletInfo>,
        wallet_id: &WalletId,
        spend: &Transaction,
    ) -> bool {
        wm.get_wallet_info(wallet_id)
            .expect("wallet")
            .core_wallet
            .accounts
            .all_accounts()
            .into_iter()
            .filter_map(|account| account.as_funds())
            .any(|funds| funds.transactions().contains_key(&spend.txid()))
    }

    #[tokio::test]
    async fn finalized_spends_count_after_chain_lock_or_when_first_seen_chain_locked() {
        for first_seen_chain_locked in [false, true] {
            let (mut wm, wallet_id, coin, spend) = wallet_with_a_spent_coin().await;
            let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
            if first_seen_chain_locked {
                let block = in_block(100_001).block_info().copied().expect("mined");
                assert!(
                    info.check_core_transaction(
                        &spend,
                        TransactionContext::InChainLockedBlock(block),
                        wallet,
                        true,
                        true
                    )
                    .await
                    .is_relevant
                );
            } else {
                assert!(
                    info.check_core_transaction(&spend, in_block(100_001), wallet, true, true)
                        .await
                        .is_relevant
                );
                info.apply_chain_lock(ChainLock::dummy(100_001));
            }

            let expected =
                if first_seen_chain_locked && cfg!(feature = "keep-finalized-transactions") {
                    OutpointClass::Unknown
                } else {
                    #[cfg(not(feature = "keep-finalized-transactions"))]
                    assert!(!spend_record_kept(&wm, &wallet_id, &spend));
                    OutpointClass::KnownUncredited
                };
            assert_eq!(
                classify_outpoints(&wm, &wallet_id, std::slice::from_ref(&coin)),
                vec![expected]
            );
        }
    }
}
