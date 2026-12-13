//! Per-wallet portion of [`ClientStartState`](crate::changeset::ClientStartState).
//!
//! Everything a single wallet contributes to the startup snapshot: the
//! key-wallet [`Wallet`] + [`ManagedWalletInfo`] pair, a lean
//! identity-manager snapshot, and still-unused asset locks bucketed by
//! account index.

use std::collections::{BTreeMap, BTreeSet};

use crate::changeset::dashpay_backfill::DashPayBackfillRecord;
use crate::changeset::identity_manager_start_state::IdentityManagerStartState;
use crate::wallet::asset_lock::tracked::TrackedAssetLock;
use dashcore::{OutPoint, Transaction};
use key_wallet::account::AccountType;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

/// Accounting-only credit ownership evidence produced alongside
/// [`ClientWalletStartState::unused_asset_locks`].
///
/// Separates historical credit accounting from active asset-lock restoration:
/// consumed locks stay absent from `unused_asset_locks` while retaining
/// validated `(txid, vout)` ownership for history rescanning, and unconsumed
/// locks tolerated for active recovery despite typed-column or status drift
/// are explicitly excluded from accounting until removed or superseded by a
/// fresh live entry.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AssetLockCreditAccountingState {
    /// Validated historical owned credit outpoints (`(txid, vout)`) that are
    /// absent from `unused_asset_locks` (e.g. terminal `Consumed` rows without
    /// an operation ID) so they never resurrect into active tracking yet still
    /// vouch for credit ownership on rescan.
    pub historic_owned_credits: BTreeSet<OutPoint>,
    /// Outpoints restored into `unused_asset_locks` for active recovery even
    /// though their persisted row failed strict accounting validation (corrupt
    /// typed `identity_index` / `amount_duffs` or recovery-tolerated status
    /// drift), so live accounting excludes them until removed or superseded by
    /// a fresh live entry.
    pub excluded_restored_locks: BTreeSet<OutPoint>,
}

impl AssetLockCreditAccountingState {
    /// Whether neither historic owned credits nor restored-lock exclusions are
    /// present.
    pub fn is_empty(&self) -> bool {
        self.historic_owned_credits.is_empty() && self.excluded_restored_locks.is_empty()
    }

    /// Whether a restored active lock at `out_point` is excluded from live
    /// credit ownership accounting.
    pub(crate) fn is_excluded_restored_lock(&self, out_point: &OutPoint) -> bool {
        self.excluded_restored_locks.contains(out_point)
    }

    /// Whether `out_point` has validated accounting-only historic credit
    /// ownership evidence.
    pub(crate) fn has_historic_owned_credit(&self, out_point: &OutPoint) -> bool {
        self.historic_owned_credits.contains(out_point)
    }

    /// Clear any load-time exclusion when a fresh live tracked entry replaces
    /// or supersedes `out_point`.
    pub(crate) fn note_live_entry(&mut self, out_point: &OutPoint) {
        self.excluded_restored_locks.remove(out_point);
    }

    /// Clear any load-time exclusion when `out_point` is removed from active
    /// tracking so no stale exclusion survives removal.
    pub(crate) fn note_untracked(&mut self, out_point: &OutPoint) {
        self.excluded_restored_locks.remove(out_point);
    }
}

/// Per-wallet slice of the startup snapshot.
///
/// Used as the value type in [`ClientStartState::wallets`](crate::changeset::ClientStartState::wallets).
#[derive(Debug)]
pub struct ClientWalletStartState {
    /// The key-wallet [`Wallet`] to rehydrate on startup. Carries the
    /// HD key material and account configuration the rest of the
    /// per-wallet state hangs off of.
    pub wallet: Wallet,
    /// Managed wallet info holding non-key-material state (balances,
    /// account metadata, UTXO set, etc.) for this wallet.
    pub wallet_info: ManagedWalletInfo,
    /// Lean snapshot of this wallet's
    /// [`IdentityManager`](crate::wallet::identity::IdentityManager):
    /// owned + watched identities, primary selection, and the
    /// gap-limit scan watermark.
    pub identity_manager: IdentityManagerStartState,
    /// Asset locks that have not yet been consumed by an identity
    /// registration / top-up, keyed by account index → outpoint.
    pub unused_asset_locks: BTreeMap<u32, BTreeMap<OutPoint, TrackedAssetLock>>,
    /// Outgoing transactions the host still has as unconfirmed, in
    /// `first_seen` order (a parent send precedes a child that spends
    /// its change).
    ///
    /// These are decoded here but deliberately NOT applied here: the
    /// spend has to travel through the normal
    /// `check_core_transaction(.., Mempool, ..)` path so `update_utxos`
    /// runs — dropping the input from `utxos` and recording it in
    /// `spent_outpoints`. That call is async and needs the `Wallet` and
    /// the `ManagedWalletInfo` together, so the replay happens at the
    /// async boundary in
    /// [`load_from_persistor`](crate::manager::load), not while this
    /// snapshot is being built.
    ///
    /// # Why the replay exists
    ///
    /// The spend effect of an unconfirmed outgoing transaction is never
    /// persisted: `isSpent` deliberately stays `false` on the input row
    /// until the spending transaction reaches a block, because a
    /// mempool-only sighting is reversible by eviction. A running app is
    /// still correct — the effect lives in memory. Across a restart it
    /// used to be recovered only by re-observing the transaction on the
    /// network, which is impossible for one that never got there: the
    /// input came back as spendable and the balance re-counted it,
    /// permanently. Replaying the record at load restores exactly the
    /// state the live process held.
    pub unconfirmed_outgoing_txs: Vec<Transaction>,
    /// Durable record of the DashPay coreHeight backfill, as the host last
    /// stored it — which receival contacts the historical rescan already
    /// covers, from which height each. Empty (the default) when the host
    /// never stored one, or does not persist the slot at all; the first
    /// rescan sweep then behaves exactly as before and writes one. See
    /// [`DashPayBackfillRecord`].
    pub dashpay_backfill: DashPayBackfillRecord,
    /// Funding accounts whose restored pool could not reach a persisted row:
    /// no key at or below the index may fund an asset lock. See
    /// [`AddressPoolRestoreStats::funding_issuance_floors`](crate::manager::AddressPoolRestoreStats::funding_issuance_floors).
    ///
    /// A persister that restores pools with
    /// [`restore_account_address_pools`](crate::manager::restore_account_address_pools)
    /// must forward the returned stats' `funding_issuance_floors` here; an
    /// empty map drops that guard. Leave it empty only when the restore
    /// reported no floors or no address rows were restored.
    pub funding_issuance_floors: BTreeMap<AccountType, u32>,
    /// Accounting-only asset-lock credit ownership evidence produced alongside
    /// [`Self::unused_asset_locks`]. Backends that do not perform strict
    /// per-row credit accounting validation leave this empty.
    pub asset_lock_credit_accounting: AssetLockCreditAccountingState,
}
