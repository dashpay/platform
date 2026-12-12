//! Startup snapshot types returned by [`PlatformWalletPersistence::load`] so the wallet boots
//! without re-syncing from scratch.
//!
//! [`PlatformWalletPersistence::load`]: crate::changeset::PlatformWalletPersistence::load

use std::collections::BTreeMap;

use dashcore::{OutPoint, Transaction};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

use crate::changeset::changeset::PrivateContactRequestsPosition;
use crate::changeset::dashpay_backfill::DashPayBackfillRecord;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use crate::wallet::identity::{ManagedIdentity, RegistrationIndex};
use crate::wallet::platform_addresses::{P2pqkhAddressBook, PerWalletPlatformAddressState};
use crate::wallet::platform_wallet::WalletId;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::{
    ShieldedActivityEntry, ShieldedNote, ShieldedOutgoingNote, SubwalletId,
};

/// Whole-client snapshot returned by [`PlatformWalletPersistence::load`].
///
/// [`PlatformWalletPersistence::load`]: crate::changeset::PlatformWalletPersistence::load
#[derive(Debug, Default)]
pub struct ClientStartState {
    /// Restored platform-address provider state per wallet.
    pub platform_addresses: BTreeMap<WalletId, PlatformAddressSyncStartState>,
    /// Per-wallet startup slices (key-wallet, identity manager, asset locks, unconfirmed sends).
    pub wallets: BTreeMap<WalletId, ClientWalletStartState>,
    /// Restored shielded sub-wallet notes, viewing keys, and sync watermarks.
    #[cfg(feature = "shielded")]
    pub shielded: ShieldedSyncStartState,
    /// Private contact request scan states retained for removed wallets while
    /// `private_payments_unresolved` is set, keyed by `(wallet_id -> owner_id)`.
    pub retained_private_contact_scan_states:
        BTreeMap<WalletId, BTreeMap<Identifier, PrivateContactRequestsPosition>>,
}

impl ClientStartState {
    pub fn is_empty(&self) -> bool {
        let core_empty = self.platform_addresses.is_empty()
            && self.wallets.is_empty()
            && self.retained_private_contact_scan_states.is_empty();
        #[cfg(feature = "shielded")]
        {
            core_empty && self.shielded.is_empty()
        }
        #[cfg(not(feature = "shielded"))]
        {
            core_empty
        }
    }
}

/// Per-wallet slice of [`ClientStartState`].
#[derive(Debug)]
pub struct ClientWalletStartState {
    /// Key-wallet [`Wallet`] carrying HD key material and account configuration.
    pub wallet: Wallet,
    /// Managed wallet info holding non-key-material Core state (balances, UTXOs, metadata).
    pub wallet_info: ManagedWalletInfo,
    /// Restored [`IdentityManager`](crate::wallet::identity::IdentityManager) state.
    pub identity_manager: IdentityManagerStartState,
    /// Unused asset locks keyed by `account_index -> outpoint`.
    pub unused_asset_locks: BTreeMap<u32, BTreeMap<OutPoint, TrackedAssetLock>>,
    /// Unconfirmed outgoing transactions in `first_seen` order, replayed asynchronously at load
    /// through `check_core_transaction(..., Mempool, ...)` so in-memory spent inputs match live
    /// state.
    pub unconfirmed_outgoing_txs: Vec<Transaction>,
    /// Durable DashPay coreHeight backfill record (default/empty if never stored).
    pub dashpay_backfill: DashPayBackfillRecord,
    /// Funding accounts whose restored pool could not reach a persisted row; no key at or below
    /// the floor index may fund an asset lock.
    pub funding_issuance_floors: BTreeMap<AccountType, u32>,
}

/// Restored [`IdentityManager`](crate::wallet::identity::IdentityManager) buckets and scan state.
#[derive(Debug, Default)]
pub struct IdentityManagerStartState {
    /// Observed (out-of-wallet) identities keyed by identity id.
    pub out_of_wallet_identities: BTreeMap<Identifier, ManagedIdentity>,
    /// Wallet-owned identities keyed by `wallet_id -> registration_index`.
    pub wallet_identities: BTreeMap<WalletId, BTreeMap<RegistrationIndex, ManagedIdentity>>,
    /// Per-wallet verdict of the last gap-limit identity scan. Absent means no verdict restored.
    pub scan_states: BTreeMap<WalletId, IdentityScanStateEntry>,
}

impl IdentityManagerStartState {
    /// Drop private contact request scan state on every restored identity (keeping unresolved
    /// payment holds) when the backend does not attest `PRIVATE_CONTACT_REQUEST_SCAN_STATE`.
    pub(crate) fn forget_private_contact_scan_state(&mut self) {
        for managed in self
            .wallet_identities
            .values_mut()
            .flat_map(BTreeMap::values_mut)
            .chain(self.out_of_wallet_identities.values_mut())
        {
            managed.forget_private_contact_scan_state();
        }
    }
}

/// Verdict of the last gap-limit identity scan: coverage range, unanswered indices, and whether an
/// unlocated gap remains.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct IdentityScanStateEntry {
    /// True iff every probed index was answered and no earlier gap remains outstanding.
    pub complete: bool,
    /// Lowest index probed by this scan (inclusive).
    pub probed_from: u32,
    /// One past the highest index probed by this scan (exclusive).
    pub probed_through: u32,
    /// Ascending indices whose probe went unanswered (this scan plus uncovered prior gaps).
    pub failed_indices: Vec<u32>,
    /// True when an earlier scan ended without naming where its gap was (e.g. startup timeout)
    /// and no complete scan starting at index `0` has superseded it since.
    pub unlocated_gap: bool,
}

impl IdentityScanStateEntry {
    /// A scan that answered every index in `probed_from..probed_through`.
    pub fn completed(probed_from: u32, probed_through: u32) -> Self {
        Self {
            complete: true,
            probed_from,
            probed_through,
            failed_indices: Vec::new(),
            unlocated_gap: false,
        }
    }

    /// A scan that left unanswered indices or was abandoned (`failed_indices.is_empty()` sets
    /// `unlocated_gap`).
    pub fn incomplete(probed_from: u32, probed_through: u32, failed_indices: Vec<u32>) -> Self {
        Self {
            complete: false,
            unlocated_gap: failed_indices.is_empty(),
            probed_from,
            probed_through,
            failed_indices,
        }
    }

    /// Fold this scan's verdict over `previous`. Preserves prior gaps outside
    /// `probed_from..probed_through`, and clears `previous.unlocated_gap` only on a complete scan
    /// starting from index `0`.
    pub fn superseding(mut self, previous: &Self) -> Self {
        let covered = self.probed_from..self.probed_through;
        for index in &previous.failed_indices {
            if !covered.contains(index) && !self.failed_indices.contains(index) {
                self.failed_indices.push(*index);
            }
        }
        self.failed_indices.sort_unstable();

        let supersedes_unlocated_gap = self.complete && self.probed_from == 0;
        self.unlocated_gap =
            self.unlocated_gap || (previous.unlocated_gap && !supersedes_unlocated_gap);

        self.complete = self.complete && self.failed_indices.is_empty() && !self.unlocated_gap;
        self
    }
}

/// Platform-address provider state restored from storage for one wallet.
#[derive(Debug, Default)]
pub struct PlatformAddressSyncStartState {
    /// Per-account committed state.
    pub per_account: PerWalletPlatformAddressState,
    /// Persisted `P2pqkh` addresses and their proven states.
    pub p2pqkh: P2pqkhAddressBook,
    /// Height the next sync pass catches up from.
    pub sync_height: u64,
    /// Block time (Unix seconds) of the last pass; `0` forces a tree scan.
    pub sync_timestamp: u64,
    /// Last block height with recent address changes (compaction marker).
    pub last_known_recent_block: u64,
}

/// Per-subwallet shielded snapshot (all known notes, outgoing notes, activity, sync watermark).
#[cfg(feature = "shielded")]
#[derive(Debug, Default, Clone)]
pub struct ShieldedSubwalletStartState {
    pub notes: Vec<ShieldedNote>,
    pub outgoing_notes: Vec<ShieldedOutgoingNote>,
    pub activity: Vec<ShieldedActivityEntry>,
    pub last_synced_index: u64,
    /// Whether persistence supplied an explicit sync-watermark row (restore metadata only).
    pub has_sync_state: bool,
}

/// Whole-client shielded restore state keyed by [`SubwalletId`].
#[cfg(feature = "shielded")]
#[derive(Debug, Default)]
pub struct ShieldedSyncStartState {
    pub per_subwallet: BTreeMap<SubwalletId, ShieldedSubwalletStartState>,
    /// Persisted per-subwallet 96-byte Orchard FVK encodings.
    pub viewing_keys: BTreeMap<SubwalletId, Vec<u8>>,
}

#[cfg(feature = "shielded")]
impl ShieldedSyncStartState {
    pub fn is_empty(&self) -> bool {
        self.per_subwallet.is_empty() && self.viewing_keys.is_empty()
    }
}
