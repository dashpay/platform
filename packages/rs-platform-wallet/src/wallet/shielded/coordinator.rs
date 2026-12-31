//! Network-scoped shielded coordinator.

use crate::WalletResult;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::changeset::merge::Merge;
use crate::changeset::{PlatformWalletChangeSet, ShieldedChangeSet};

/// Callback fired once per chunk during a coordinator sync pass — the **"downloaded"** progress
/// signal. Arguments: `(cumulative_scanned, latest_block_height)`. Forwarded straight from the SDK
/// stream's per-chunk download completion.
pub type ShieldedProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Callback fired as commitments are committed to the coordinator's local Merkle tree — the
/// **"checked / committed-to-tree"** progress signal, distinct from [`ShieldedProgressCallback`]
/// (network download). Fired once per appended batch during the interleaved stream consume in
/// [`sync_notes_across`].
///
/// [`sync_notes_across`]: super::sync::sync_notes_across
pub type ShieldedTreeProgressCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;
use std::time::Instant;

use tokio::sync::{watch, RwLock, RwLockReadGuard};

use super::activity::{FirstSeen, ShieldedActivityStatus};
use super::activity_recorder::{
    changeset_for_entry, identity_redrive_output_cmxs, with_status, IdentityRecoveryError,
};
use super::anchor_cache::RecordedAnchorCache;
use super::balance::{
    ShieldedBalanceSource, ShieldedLocalBalanceSnapshot, ShieldedLocalBalanceState,
};
use super::dispatch::ShieldedDispatch;
use super::file_store::{
    raise_balance_change, BalanceChangeSignal, FileBackedShieldedStore, FileShieldedStoreError,
};
use super::keys::AccountViewingKeys;
use super::store::{
    IdentityDebitRecoveryRecord, IdentityDebitRecoveryStatus, PendingRedrive, PrivatePaymentRecord,
    SavedTransfer, ShieldedStore, StalePendingSpend, SubwalletId,
};

use super::sync::{EpochWatch, MultiSyncNotesResult, NoteSyncOutcome, StoreEpoch};
use super::token_pool::{
    sync_token_pools, ShieldedTokenPoolBalance, ShieldedTokenPoolWatch, TokenPoolConnection,
};
use super::token_pool_identity_spend::settle_identity_signed_token_spends;
use super::tree_check::TreeCheckState;
use super::CAUGHT_UP_COOLDOWN;
use crate::error::PlatformWalletError;
use crate::manager::shielded_sync::{ShieldedSyncPassSummary, WalletShieldedOutcome};
use crate::wallet::identity::network::{dashpay_contract, PendingBatchStore, StoreBatchNonces};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use dash_sdk::platform::dashpay::PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME;
use dash_sdk::platform::private_document_scan::MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES;
use dash_sdk::platform::transition::batch::PersistedBatchNonceSource;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::TokenContractPosition;
use dpp::prelude::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::tokens::calculate_token_id;
use dpp::version::PlatformVersion;
use futures::StreamExt;

/// Network-scoped shielded coordinator.
pub struct NetworkShieldedCoordinator {
    pub(super) sdk: Arc<dash_sdk::Sdk>,

    /// Network this coordinator operates on. Pinned at construction and never mutated — networks
    /// each get their own coordinator instance.
    network: dashcore::Network,

    db_path: PathBuf,

    store: Arc<RwLock<FileBackedShieldedStore>>,

    /// `store` as the SDK reads it for the batches it keeps, before it hands out an
    /// identity-contract nonce. One per store, so registering it again changes nothing.
    batch_nonces: Arc<dyn PersistedBatchNonceSource>,

    anchor_cache: RecordedAnchorCache,

    accounts: Arc<RwLock<BTreeMap<SubwalletId, AccountViewingKeys>>>,

    /// A sync pass reaches a persister only through [`Self::pass_delivery`] (and the fan-out of
    /// its own changeset, [`Self::queue_pass_changeset`]).
    persisters: Arc<RwLock<BTreeMap<WalletId, WalletPersister>>>,

    last_caught_up_at: std::sync::Mutex<Option<Instant>>,

    landed_private_payments: std::sync::Mutex<BTreeSet<(WalletId, [u8; 32])>>,

    /// Per subwallet, the sightings of the passes that resumed a completed
    /// scan ([`FirstSeen`]) whose notes have no derived activity rows yet,
    /// ascending by watermark. A pass adds its own after the scan commits
    /// and the subwallet's entry is cleared once its derivation saves every
    /// entry; a pass that ends before derivation or whose derivation leaves
    /// an entry unsaved keeps them, so a later pass in this process still
    /// dates the notes by when a sync first saw them. A first scan (no
    /// scan evidence) drops the entry. A restart of the scan keeps them: the
    /// notes it reads again are held already, and a pass starts its
    /// sighting past the last note the store holds. In memory only,
    /// which is enough because the pass that sights a receipt saves its
    /// dated row with its watermark: derivation retries a raced write,
    /// skips only an entry whose redrive it cannot retire (the one durable
    /// write it makes; every other store call of the file store it runs on
    /// is in memory and cannot fail), and a pass that ends before
    /// derivation flushes nothing, so after a relaunch a pass sees those
    /// notes again. What a relaunch loses is the date of a receipt whose
    /// row such a skipped entry held: it is derived undated.
    undated_sightings: std::sync::Mutex<BTreeMap<SubwalletId, Vec<FirstSeen>>>,

    /// Runs once on the store between a derivation's snapshot and its
    /// write phase, as a live recorder's save can.
    #[cfg(test)]
    pub(super) before_derivation_write: std::sync::Mutex<Option<StoreHook>>,

    progress_handler: std::sync::Mutex<Option<ShieldedProgressCallback>>,

    tree_progress_handler: std::sync::Mutex<Option<ShieldedTreeProgressCallback>>,

    lifecycle: tokio::sync::Mutex<()>,

    /// Wallets whose per-subwallet store state has been successfully hydrated from the host's
    /// persisted snapshot this session (`restore_for_wallet` completed without error after the
    /// wallet's current registration was installed). A matching registration alone does NOT imply
    /// hydration: the first bind registers before restoring, and a transient persister load/restore
    /// failure leaves the store unhydrated — without this flag a later re-bind would see matching
    /// keys, take the idempotent fast path, and silently skip the restore that could now succeed,
    /// leaving notes and the watermark absent until a full rescan or restart. Cleared on
    /// unregister, and whenever a re-bind replaces the registration with a different account set.
    hydrated: RwLock<std::collections::BTreeSet<WalletId>>,

    store_epoch: StoreEpoch,

    sync_pass: tokio::sync::Mutex<()>,

    /// Makes a sync pass's changeset fan-out atomic with the lifecycle operations that purge store
    /// state (unregister, a re-bind that drops or re-keys accounts) or rewind it
    /// ([`restart_scan`](Self::restart_scan)): either the purge, its
    /// persister change and its [`StoreEpoch::bump_purged`] land before the fan-out checks them, or
    /// after its last delivery. Not the `lifecycle` mutex itself, so store-free lifecycle reads
    /// such as [`local_balance_snapshot`](Self::local_balance_snapshot) never wait out a host
    /// write. Lock order is `lifecycle` → `sync_pass` → `fan_out` → `store`.
    fan_out: tokio::sync::Mutex<()>,
    balance_change: BalanceChangeSignal,
    /// Rows [`Self::fail_unresolvable_pending_spends`] failed whose Failed status the host's
    /// persister refused: sent again on each later pass until one is taken.
    undelivered_failed_rows: std::sync::Mutex<BTreeSet<(SubwalletId, [u8; 32])>>,
    /// Pending rows [`Self::fail_unresolvable_pending_spends`] found an output of in the commitment
    /// tree, by entry id. They stay Pending until a scan reads that output again, and the search
    /// reads the whole tree, so it is made once for each and not on every pass. An id commits to
    /// the row's outputs, and an output on chain stays there: nothing has to clear it.
    executed_pending_rows: std::sync::Mutex<BTreeSet<[u8; 32]>>,
    tree_check: std::sync::Mutex<TreeCheckState>,
    /// Cancelled once, when a pass reaches its tree check.
    #[cfg(test)]
    cancel_before_tree_check: std::sync::Mutex<Option<CancellationToken>>,
    /// Accounts whose activity derivation a test makes fail
    /// ([`Self::derive_activity_into_changeset`]).
    #[cfg(test)]
    failing_derivations: std::sync::Mutex<BTreeSet<SubwalletId>>,
    /// The host's dispatch hook, set once by
    /// [`set_shielded_dispatch`](Self::set_shielded_dispatch).
    dispatch: OnceLock<Arc<dyn ShieldedDispatch>>,
}

fn is_token_pool_spend(kind: &super::activity::ShieldedActivityKind) -> bool {
    matches!(
        kind,
        super::activity::ShieldedActivityKind::TokenShieldedTransfer
            | super::activity::ShieldedActivityKind::TokenUnshield { .. }
    )
}

fn fail_released_spend_row<S: ShieldedStore>(
    store: &mut S,
    id: SubwalletId,
    entry_id: &[u8; 32],
) -> Option<super::activity::ShieldedActivityEntry> {
    let entry = match store.get_activity_by_entry_id(id, entry_id) {
        Ok(entry) => entry?,
        Err(e) => {
            tracing::warn!(
                entry_id = %hex::encode(entry_id),
                error = %e,
                "shielded reservation release: the spend's row was not read; it is not failed"
            );
            return None;
        }
    };
    if is_token_pool_spend(&entry.kind) || !entry.status.may_become(ShieldedActivityStatus::Failed)
    {
        return None;
    }
    let failed = with_status(&entry, ShieldedActivityStatus::Failed, None);
    if let Err(e) = store.save_activity(id, &failed) {
        tracing::warn!(
            entry_id = %hex::encode(entry_id),
            error = %e,
            "shielded reservation release: the failed row was not saved; the host is still told"
        );
    }
    Some(failed)
}

/// What the token note sweep does with an orphaned hold: whether to mark its
/// spend's pending row failed, and whether to release its notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OrphanedHoldSettlement {
    fail_row: bool,
    release: bool,
}

fn settle_orphaned_token_hold(
    orphan: &super::token_pool::OrphanedReservation,
) -> OrphanedHoldSettlement {
    let partly_spent = orphan.any_spent && !orphan.all_spent;
    let (fail_row, release) = if !orphan.record_saved || partly_spent {
        (true, true)
    } else if orphan.signed_bound {
        (orphan.fee_anchor_pruned || !orphan.any_spent, true)
    } else if orphan.any_spent {
        (false, true)
    } else {
        let binds = scan_binds_token_fee_bundles(orphan);
        (binds, binds)
    };
    OrphanedHoldSettlement { fail_row, release }
}

fn scan_binds_token_fee_bundles(orphan: &super::token_pool::OrphanedReservation) -> bool {
    orphan
        .scanned_protocol_version
        .and_then(|version| PlatformVersion::get(version).ok())
        .is_some_and(|version| version.dpp.methods.token_pool_paid_fee_binding.is_some())
}

/// The most sightings [`NetworkShieldedCoordinator::record_sightings`]
/// keeps per subwallet while its derivation keeps leaving entries unsaved.
pub(super) const MAX_UNDATED_SIGHTINGS: usize = 64;

/// A test's write to the store at a fixed point of a pass.
#[cfg(test)]
pub(super) type StoreHook = Box<dyn FnOnce(&mut FileBackedShieldedStore) + Send>;

/// How one subwallet's activity derivation ended.
enum SubwalletDerivation {
    /// Every derived entry was saved.
    Saved,
    /// A live recorder's row made the write pass skip a derived entry.
    Raced,
    /// An entry waits for a redrive a later pass must retire.
    Unsaved,
}

const MAX_SUPERSEDED_SYNC_RETRIES: usize = 2;

/// Exclusive handle on one wallet's shielded install transaction, returned by
/// [`begin_install`](NetworkShieldedCoordinator::begin_install).
pub(crate) struct ShieldedInstall<'a> {
    coordinator: &'a NetworkShieldedCoordinator,
    wallet_id: WalletId,
    _lifecycle: tokio::sync::MutexGuard<'a, ()>,
}

impl ShieldedInstall<'_> {
    /// See
    /// [`wallet_registration_matches`](NetworkShieldedCoordinator::wallet_registration_matches).
    pub async fn registration_matches(
        &self,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        self.coordinator
            .registration_matches_locked(self.wallet_id, account_views)
            .await
    }

    /// The first account of `account_views` that is already registered
    /// on this wallet under a DIFFERENT full viewing key, if any.
    pub async fn conflicting_account(
        &self,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> Option<u32> {
        let accounts = self.coordinator.accounts.read().await;
        account_views.iter().find_map(|(account, views)| {
            let id = SubwalletId::new(self.wallet_id, *account);
            accounts
                .get(&id)
                .filter(|registered| registered.to_fvk_bytes() != views.to_fvk_bytes())
                .map(|_| *account)
        })
    }

    /// See [`register_wallet`](NetworkShieldedCoordinator::register_wallet).
    pub async fn register(
        &self,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> WalletResult<()> {
        self.coordinator
            .register_locked(self.wallet_id, account_views, persister)
            .await
    }

    /// See [`restore_for_wallet`](NetworkShieldedCoordinator::restore_for_wallet).
    pub async fn restore(
        &self,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> WalletResult<()> {
        self.coordinator
            .restore_locked(self.wallet_id, snapshot)
            .await
    }

    /// See [`is_hydrated`](NetworkShieldedCoordinator::is_hydrated).
    pub async fn is_hydrated(&self) -> bool {
        self.coordinator.is_hydrated_locked(self.wallet_id).await
    }

    /// See [`mark_hydrated`](NetworkShieldedCoordinator::mark_hydrated).
    pub async fn mark_hydrated(&self, hydrated: bool) {
        self.coordinator
            .mark_hydrated_locked(self.wallet_id, hydrated)
            .await
    }
}

impl NetworkShieldedCoordinator {
    /// Build a new coordinator. Called by `PlatformWalletManager::configure_shielded` (Phase 1) on
    /// the first shielded use on this network manager. The `db_path` is opened immediately;
    /// subsequent `configure_shielded` calls on the same manager verify the path matches and error
    /// otherwise (open question (a) from the design doc).
    pub fn new(
        sdk: Arc<dash_sdk::Sdk>,
        network: dashcore::Network,
        db_path: PathBuf,
        store: FileBackedShieldedStore,
    ) -> Self {
        let anchor_cache = RecordedAnchorCache::new();
        let _ = anchor_cache.for_sdk(&sdk);
        let balance_change = store.balance_change_signal();
        let store = Arc::new(RwLock::new(store));
        let batch_store: Arc<dyn PendingBatchStore> = store.clone();
        let batch_nonces: Arc<dyn PersistedBatchNonceSource> =
            Arc::new(StoreBatchNonces::of(&batch_store));
        // A batch the store kept before a restart may still execute: the SDK holds its
        // nonces before it hands out the next one.
        sdk.register_persisted_batch_source(Arc::clone(&batch_nonces));
        Self {
            sdk,
            network,
            db_path,
            store,
            batch_nonces,
            anchor_cache,
            accounts: Arc::new(RwLock::new(BTreeMap::new())),
            persisters: Arc::new(RwLock::new(BTreeMap::new())),
            last_caught_up_at: std::sync::Mutex::new(None),
            landed_private_payments: std::sync::Mutex::new(BTreeSet::new()),
            undated_sightings: std::sync::Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            before_derivation_write: std::sync::Mutex::new(None),
            progress_handler: std::sync::Mutex::new(None),
            tree_progress_handler: std::sync::Mutex::new(None),
            lifecycle: tokio::sync::Mutex::new(()),
            hydrated: RwLock::new(std::collections::BTreeSet::new()),
            balance_change,
            store_epoch: StoreEpoch::default(),
            sync_pass: tokio::sync::Mutex::new(()),
            fan_out: tokio::sync::Mutex::new(()),
            undelivered_failed_rows: std::sync::Mutex::new(BTreeSet::new()),
            executed_pending_rows: std::sync::Mutex::new(BTreeSet::new()),
            tree_check: std::sync::Mutex::new(TreeCheckState::default()),
            #[cfg(test)]
            cancel_before_tree_check: std::sync::Mutex::new(None),
            #[cfg(test)]
            failing_derivations: std::sync::Mutex::new(BTreeSet::new()),
            dispatch: OnceLock::new(),
        }
    }

    /// The store as the SDK reads it for the batches it keeps
    /// ([`dash_sdk::Sdk::register_persisted_batch_source`]).
    pub(crate) fn batch_nonce_source(&self) -> Arc<dyn PersistedBatchNonceSource> {
        Arc::clone(&self.batch_nonces)
    }

    pub(crate) fn subscribe_balance_changes(&self) -> watch::Receiver<u64> {
        self.balance_change.subscribe()
    }

    fn signal_balance_change(&self) {
        raise_balance_change(&self.balance_change);
    }

    pub(crate) async fn registered_wallets(&self) -> BTreeSet<WalletId> {
        self.accounts
            .read()
            .await
            .keys()
            .map(|id| id.wallet_id)
            .collect()
    }

    /// Network this coordinator is pinned to. Used by hosts that need to assert their
    /// `PlatformWalletManager` and the coordinator agree on the network.
    pub fn network(&self) -> dashcore::Network {
        self.network
    }

    /// Refuse a wallet of another network. A bind derives the wallet's viewing keys for the
    /// wallet's network: registered on this coordinator they would be scanned for on another
    /// network's chain, so the bind would succeed and the wallet would never see a note.
    pub(crate) fn ensure_network(&self, wallet_network: dashcore::Network) -> WalletResult<()> {
        if self.network != wallet_network || self.sdk.network != wallet_network {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "the shielded coordinator is for {:?} (its SDK for {:?}), this wallet for {:?}",
                self.network, self.sdk.network, wallet_network
            )));
        }
        Ok(())
    }

    /// Install (or replace) the per-chunk progress handler.
    pub fn install_progress_handler(&self, handler: Option<ShieldedProgressCallback>) {
        if let Ok(mut slot) = self.progress_handler.lock() {
            *slot = handler;
        }
    }

    pub(super) fn progress_handler(&self) -> Option<ShieldedProgressCallback> {
        self.progress_handler.lock().ok().and_then(|g| g.clone())
    }

    /// Install (or replace) the tree-progress handler — the "checked / committed-to-tree" signal
    /// fired as commitments are appended to the local Merkle tree during the interleaved sync.
    pub fn install_tree_progress_handler(&self, handler: Option<ShieldedTreeProgressCallback>) {
        if let Ok(mut slot) = self.tree_progress_handler.lock() {
            *slot = handler;
        }
    }

    pub(super) fn tree_progress_handler(&self) -> Option<ShieldedTreeProgressCallback> {
        self.tree_progress_handler
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    /// Set the host's dispatch hook for this network's shielded note spends
    /// ([`ShieldedDispatch`]): every note spend started from then on through a
    /// `PlatformWallet` of this network is shown to it, with its record
    /// saved, before its first broadcast, and is sent only once it returns
    /// `Ok`. The free functions of [`operations`](super::operations) never
    /// call it: a host that sets one spends through the wallet.
    ///
    /// The hook is held in memory only: set it after every open, before the
    /// first wallet is bound and before shielded sync starts. A sync pass
    /// that runs before it is set re-broadcasts saved spends without asking
    /// [`ShieldedDispatch::admit`]. It can't be replaced or removed; a second
    /// call is refused with [`PlatformWalletError::InvalidParameter`] and
    /// changes nothing. A spend reads it just before it reserves its notes, so
    /// one already in progress when it is set may or may not be shown to it.
    pub fn set_shielded_dispatch(&self, hook: Arc<dyn ShieldedDispatch>) -> WalletResult<()> {
        self.dispatch.set(hook).map_err(|_| {
            PlatformWalletError::InvalidParameter(
                "a shielded dispatch hook is already set; it can't be replaced".to_owned(),
            )
        })
    }

    /// The host's dispatch hook, once set.
    pub(crate) fn shielded_dispatch(&self) -> Option<&dyn ShieldedDispatch> {
        self.dispatch.get().map(|hook| hook.as_ref())
    }

    /// The on-disk SQLite path the coordinator opened. Used by
    /// `PlatformWalletManager::configure_shielded` to verify subsequent calls pass the same path.
    pub fn db_path(&self) -> &std::path::Path {
        &self.db_path
    }

    pub(crate) fn may_journal_private_payments_of(&self, wallet_id: WalletId) -> bool {
        self.store.try_read().map_or(true, |store| {
            store
                .private_payment_journal(wallet_id)
                .map_or(true, |records| !records.is_empty())
        })
    }

    /// A watch of the store's purge and rewind generations, as a sync pass takes one.
    #[cfg(test)]
    pub(crate) fn epoch_watch(&self) -> EpochWatch<'_> {
        self.store_epoch.watch()
    }

    #[cfg(test)]
    pub(super) fn store_epoch(&self) -> &StoreEpoch {
        &self.store_epoch
    }

    /// Reference to the shared store.
    pub fn store(&self) -> &Arc<RwLock<FileBackedShieldedStore>> {
        &self.store
    }

    /// The recorded-anchor cache the spend operations take alongside
    /// [`store`](Self::store).
    pub fn anchor_cache(&self) -> &RecordedAnchorCache {
        &self.anchor_cache
    }

    /// Register every account of a newly-bound shielded wallet so future [`sync`](Self::sync)
    /// passes iterate it, and attach the wallet's [`WalletPersister`] so the coordinator can queue
    /// per-wallet slices of the consolidated changeset.
    ///
    /// Idempotent: a second call with the same `wallet_id` replaces every previously-registered
    /// account and the persister handle for that wallet (so a re-bind is consistent).
    /// A re-bind never removes the persister (it only ever replaces it), so a sync pass finishing
    /// during a re-bind always finds a persister for its changeset. Store state is purged ONLY for
    /// subwallets the new registration drops or re-keys: an account that was registered before but
    /// is absent from `account_views`, or whose full viewing key changed (its stored notes were
    /// decrypted under — and belong to — the old key). Accounts that remain bound with the same key
    /// keep their in-memory notes and watermark across the re-bind, so a registration replacement
    /// racing an in-flight sync pass can no longer wipe the pass's results.
    pub async fn register_wallet(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> WalletResult<()> {
        self.begin_install(wallet_id)
            .await
            .register(account_views, persister)
            .await
    }

    /// List active and explicitly abandoned identity debits, including those
    /// whose original account cannot currently be bound.
    pub async fn identity_debit_recovery_records(
        &self,
        wallet_id: WalletId,
    ) -> WalletResult<Vec<IdentityDebitRecoveryRecord>> {
        let store = self.store.read().await;
        Ok(store
            .pending_redrives_for_wallet(wallet_id)
            .map_err(PlatformWalletError::from)?
            .into_iter()
            .filter(|(_, record)| record.nullifiers.is_empty())
            .map(|(id, record)| {
                let transition =
                    match StateTransition::deserialize_from_bytes_trusted(&record.st_bytes) {
                        Ok(StateTransition::ShieldFromIdentity(transition)) => Some(transition),
                        _ => None,
                    };
                IdentityDebitRecoveryRecord {
                    account_index: id.account_index,
                    activity_id: record.activity_id,
                    identity_id: transition.as_ref().map(|st| st.identity_id().to_buffer()),
                    nonce: transition.as_ref().map(|st| st.nonce()),
                    amount: transition.as_ref().map(|st| st.amount()),
                    status: if record.identity_user_abandoned {
                        IdentityDebitRecoveryStatus::Unknown
                    } else if record.identity_nonce_finalized {
                        IdentityDebitRecoveryStatus::Parked
                    } else {
                        IdentityDebitRecoveryStatus::Retrying
                    },
                }
            })
            .collect())
    }

    /// Explicitly stop automatic retries and release the selected debit's guard. This does NOT
    /// cancel the signed transaction: it may already have executed or may execute later (including
    /// a request already in flight). The host must obtain the user's acknowledgement before passing
    /// `true`. A separately authorized new payment can therefore debit the identity again.
    pub async fn abandon_identity_debit(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
        acknowledge_possible_execution: bool,
    ) -> WalletResult<()> {
        if !acknowledge_possible_execution {
            return Err(PlatformWalletError::InvalidParameter(
                "recovery requires acknowledgement that the original payment may already have executed or could still execute".to_owned()));
        }
        let _lifecycle = self.lifecycle.lock().await;
        let persister = self.persisters.read().await.get(&wallet_id).cloned();
        let id = SubwalletId::new(wallet_id, account_index);
        let mut store = self.store.write().await;
        let mut record = store.pending_redrives(id).map_err(PlatformWalletError::from)?
            .into_iter().find(|record| record.activity_id == activity_id && record.nullifiers.is_empty())
            .ok_or_else(|| PlatformWalletError::InvalidParameter("identity debit recovery record not found for this wallet, account, and activity".to_owned()))?;
        if !record.identity_user_abandoned {
            record.identity_user_abandoned = true;
            store
                .arm_redrive(id, record)
                .map_err(PlatformWalletError::from)?;
        }
        if let Some(mut entry) = store
            .get_activity_by_entry_id(id, &activity_id)
            .map_err(PlatformWalletError::from)?
        {
            if entry.status != ShieldedActivityStatus::Confirmed {
                entry.status = ShieldedActivityStatus::Unknown;
                store
                    .save_activity(id, &entry)
                    .map_err(PlatformWalletError::from)?;
                super::operations::queue_shielded_changeset(
                    persister.as_ref(),
                    wallet_id,
                    super::activity_recorder::changeset_for_entry(id, entry),
                );
            }
        }
        Ok(())
    }

    /// Release the hold that `wallet_id`'s shielded transfer `(account_index, activity_id)` puts
    /// on it (`transfer_hold`), on the user's word. The transfer is not cancelled: it may have
    /// executed, or may still. Its record and the reservations of its notes stay until a proof
    /// settles it, no sending of it starts once this has returned, and its history row reads
    /// unknown until then. A
    /// transfer already settled, or one that is not this wallet's, is no error: nothing holds
    /// for it.
    pub(crate) async fn release_transfer_hold(
        &self,
        wallet_id: WalletId,
        account_index: u32,
        activity_id: [u8; 32],
    ) -> WalletResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        let persister = self.persisters.read().await.get(&wallet_id).cloned();
        let id = SubwalletId::new(wallet_id, account_index);
        let mut store = self.store.write().await;
        let is_open_transfer = store
            .pending_redrives(id)
            .map_err(PlatformWalletError::from)?
            .iter()
            .any(|record| {
                record.activity_id == activity_id
                    && matches!(record.saved_transfer(), SavedTransfer::Open(_))
            });
        if !is_open_transfer
            || !store
                .release_transfer(id, &activity_id)
                .map_err(PlatformWalletError::from)?
        {
            return Ok(());
        }
        self.store_epoch.bump_released(&mut store, id);
        if let Some(mut entry) = store
            .get_activity_by_entry_id(id, &activity_id)
            .map_err(PlatformWalletError::from)?
        {
            if entry.status == ShieldedActivityStatus::Pending {
                entry.status = ShieldedActivityStatus::Unknown;
                store
                    .save_activity(id, &entry)
                    .map_err(PlatformWalletError::from)?;
                super::operations::queue_shielded_changeset(
                    persister.as_ref(),
                    wallet_id,
                    super::activity_recorder::changeset_for_entry(id, entry),
                );
            }
        }
        Ok(())
    }

    /// Release the hold that `wallet_id`'s saved shielded spends that do not read back put on it
    /// (`transfer_hold`), on the user's word. Nothing can settle such a record by reading it, so
    /// this is the one way out. The records stay as they are.
    pub(crate) async fn release_unreadable_transfer_hold(
        &self,
        wallet_id: WalletId,
    ) -> WalletResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.store
            .write()
            .await
            .release_unreadable_transfers(wallet_id)
            .map_err(PlatformWalletError::from)
    }

    pub(crate) async fn begin_install(&self, wallet_id: WalletId) -> ShieldedInstall<'_> {
        ShieldedInstall {
            coordinator: self,
            wallet_id,
            _lifecycle: self.lifecycle.lock().await,
        }
    }

    async fn register_locked(
        &self,
        wallet_id: WalletId,
        account_views: BTreeMap<u32, AccountViewingKeys>,
        persister: WalletPersister,
    ) -> WalletResult<()> {
        let stale: Vec<(SubwalletId, AccountViewingKeys)> = {
            let accounts = self.accounts.read().await;
            accounts
                .iter()
                .filter(|(id, _)| id.wallet_id == wallet_id)
                .filter(|(id, views)| {
                    account_views
                        .get(&id.account_index)
                        .map(|new_views| new_views.to_fvk_bytes() != views.to_fvk_bytes())
                        .unwrap_or(true)
                })
                .map(|(id, views)| (*id, views.clone()))
                .collect()
        };
        let registered_count = self
            .accounts
            .read()
            .await
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .count();
        let shape_changed = !stale.is_empty() || registered_count != account_views.len();

        // Do not change the owner/key of an unresolved payment. Inspect durable
        // wallet-wide guards as well as `stale`: after restart the old account
        // may not yet be in the registry. An initial registration must cover
        // those durable owners. Later binds that only retain/add accounts cannot
        // displace an owner, so they keep their store-lock-free fast path.
        if !stale.is_empty() || registered_count == 0 {
            let store = self.store.read().await;
            if !stale.is_empty() && store.has_unloaded_note_spends(wallet_id) {
                return Err(PlatformWalletError::ShieldedRecoveryCorrupted {
                    account_index: None,
                    reason: "a damaged record of an unresolved shielded spend is kept, and \
                             dropping or re-keying an account could drop it"
                        .to_owned(),
                });
            }
            if !stale.is_empty() {
                let spending = store.with_token_pool_conn(|conn| {
                    super::token_pool_identity_spend::accounts_with_open_spends(conn, wallet_id)
                })?;
                if let Some((id, _)) = stale
                    .iter()
                    .find(|(id, _)| spending.contains(&id.account_index))
                {
                    return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                        account_index: id.account_index,
                        reason: "an unresolved token pool spend holds its notes, and dropping or \
                                 re-keying the account would drop the spend's record; a shielded \
                                 sync resolves the spend"
                            .to_owned(),
                    });
                }
            }
            let guards = store
                .pending_redrives_for_wallet(wallet_id)
                .map_err(PlatformWalletError::shielded_store)?;
            // A shielded transfer that outlived its wallet's removal does not ask a first bind
            // for its account: the wallet added again does not know yet which accounts it had
            // (an identity's account is bound once the identity is found again). The transfer
            // holds the wallet meanwhile, and is settled once its account is bound or its anchor
            // is pruned. Read only for a record that would be refused, and a read that fails
            // exempts none.
            let mut of_removed_wallet = None;
            let mut outlived_its_wallet = |id: SubwalletId, activity_id: [u8; 32]| {
                registered_count == 0
                    && of_removed_wallet
                        .get_or_insert_with(|| {
                            store.transfers_of_removed_wallets().unwrap_or_default()
                        })
                        .contains(&(id, activity_id))
            };
            for (id, redrive) in guards {
                if redrive.identity_user_abandoned {
                    continue;
                }
                if !redrive.nullifiers.is_empty() {
                    if stale.iter().any(|(stale_id, _)| *stale_id == id) {
                        return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "an unresolved shielded spend was paid from it, and dropping \
                                     or re-keying the account would drop the spend's record; a \
                                     shielded sync resolves the spend"
                                .to_owned(),
                        });
                    }
                    if registered_count == 0
                        && !account_views.contains_key(&id.account_index)
                        && !outlived_its_wallet(id, redrive.activity_id)
                    {
                        return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "an unresolved shielded spend was paid from it; bind the \
                                     account so a shielded sync can resolve the spend"
                                .to_owned(),
                        });
                    }
                    continue;
                }
                // Kept because it does not read back, so it is no debit this bind could settle.
                if outlived_its_wallet(id, redrive.activity_id) {
                    continue;
                }
                let Some(views) = account_views.get(&id.account_index) else {
                    return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                        account_index: id.account_index,
                        reason: "the account owning an unresolved debit is missing".to_owned(),
                    });
                };
                if stale.iter().any(|(stale_id, _)| *stale_id == id) {
                    return Err(PlatformWalletError::ShieldedRecoveryKeysRequired {
                        account_index: id.account_index,
                        reason: "the proposed viewing keys replace those of an unresolved debit"
                            .to_owned(),
                    });
                }
                if registered_count == 0 {
                    identity_redrive_output_cmxs(&redrive, views).map_err(|error| match error {
                        IdentityRecoveryError::Malformed(reason) => PlatformWalletError::ShieldedRecoveryCorrupted {
                            account_index: Some(id.account_index), reason,
                        },
                        IdentityRecoveryError::OutputsUnrecoverable => PlatformWalletError::ShieldedRecoveryKeysRequired {
                            account_index: id.account_index,
                            reason: "these keys cannot recover the original output set; use the original viewing keys, or restore a backup if ciphertext or output metadata is damaged".to_owned(),
                        },
                    })?;
                }
            }
        }

        // A purge must not land between a pass's fan-out check and its
        // delivery — see the `fan_out` field doc.
        let _fan_out = if stale.is_empty() {
            None
        } else {
            Some(self.fan_out.lock().await)
        };

        let rekeyed: BTreeSet<u32> = stale
            .iter()
            .map(|(id, _)| id.account_index)
            .filter(|account_index| account_views.contains_key(account_index))
            .collect();
        self.persisters.write().await.insert(wallet_id, persister);
        {
            let mut accounts = self.accounts.write().await;
            accounts.retain(|id, _| id.wallet_id != wallet_id);
            for (account_index, views) in account_views {
                accounts.insert(SubwalletId::new(wallet_id, account_index), views);
            }
        }

        if shape_changed {
            self.hydrated.write().await.remove(&wallet_id);
        }
        self.signal_balance_change();

        if !stale.is_empty() {
            let mut store = self.store.write().await;
            let mut purged = Vec::with_capacity(stale.len());
            for (id, _) in stale {
                let holds_a_spend = !rekeyed.contains(&id.account_index)
                    && store
                        .pending_redrives(id)
                        .map(|records| records.iter().any(|record| !record.nullifiers.is_empty()))
                        .unwrap_or(true);
                if holds_a_spend {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        "a shielded spend from a dropped account saved its record while the \
                         account was dropped; its store state is kept"
                    );
                    continue;
                }
                // A dropped account whose purge failed keeps its state, and a
                // pass that committed it still delivers it. A re-keyed one is
                // marked purged either way: what is left is the old key's,
                // and the replacement persister must not receive it.
                let purge = store.purge_subwallet(id);
                if purge.is_ok() || rekeyed.contains(&id.account_index) {
                    purged.push(id);
                }
                if let Err(e) = purge {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "Failed to purge dropped subwallet store state on re-register"
                    );
                }
            }
            self.forget_undelivered_failed_rows(|id| purged.contains(id));
            self.store_epoch
                .bump_purged(&mut store, purged.iter().copied());
            self.store_epoch
                .bump_removed(&mut store, purged.iter().copied());
            self.forget_sightings(|id| purged.contains(id));
            self.store_epoch.bump_wallet(&mut store, wallet_id);
        }
        Ok(())
    }

    /// Whether `wallet_id`'s per-subwallet store state has been successfully hydrated from the host
    /// snapshot this session (see [`mark_hydrated`](Self::mark_hydrated)).
    pub async fn is_hydrated(&self, wallet_id: WalletId) -> bool {
        self.begin_install(wallet_id).await.is_hydrated().await
    }

    /// Whether an address of the account `id` may be given: the account is registered, and what its
    /// wallet stored was restored since. Where that is not so, an install that is running is waited
    /// for, since its end decides it.
    ///
    /// It holds for the moment it is asked; a bind can begin right after. An account whose restore
    /// failed is scanned all the same, so no payment to it is lost: the wallet's balance only counts
    /// as incomplete until a scan or another bind has finished.
    pub(crate) async fn watches(&self, id: SubwalletId) -> bool {
        if self.watches_now(id).await {
            return true;
        }
        let _install = self.begin_install(id.wallet_id).await;
        self.watches_now(id).await
    }

    async fn watches_now(&self, id: SubwalletId) -> bool {
        self.accounts.read().await.contains_key(&id) && self.is_hydrated_locked(id.wallet_id).await
    }

    /// [`Self::watches`] for a caller that holds the store, which must wait for nothing here: others
    /// hold the install lock or the registry while they wait for the store. So the answer is also
    /// false while an install is running, whose end decides it.
    pub(in crate::wallet::shielded) fn watches_without_waiting(&self, id: SubwalletId) -> bool {
        let Ok(_no_install) = self.lifecycle.try_lock() else {
            return false;
        };
        let registered = self
            .accounts
            .try_read()
            .is_ok_and(|accounts| accounts.contains_key(&id));
        registered
            && self
                .hydrated
                .try_read()
                .is_ok_and(|hydrated| hydrated.contains(&id.wallet_id))
    }

    async fn is_hydrated_locked(&self, wallet_id: WalletId) -> bool {
        self.hydrated.read().await.contains(&wallet_id)
    }

    /// Record whether `wallet_id`'s hydration ([`restore_for_wallet`](Self::restore_for_wallet)
    /// after the current registration was installed) succeeded.
    pub async fn mark_hydrated(&self, wallet_id: WalletId, hydrated: bool) {
        self.begin_install(wallet_id)
            .await
            .mark_hydrated(hydrated)
            .await
    }

    async fn mark_hydrated_locked(&self, wallet_id: WalletId, hydrated: bool) {
        let mut set = self.hydrated.write().await;
        if hydrated {
            set.insert(wallet_id);
        } else {
            set.remove(&wallet_id);
        }
        drop(set);
        self.signal_balance_change();
    }

    /// Whether `wallet_id` is currently registered with exactly `account_views` — the same account
    /// indices, each bound to the same full viewing key (compared by the canonical 96-byte FVK
    /// encoding; IVK / OVK / default address are pure functions of the FVK, so FVK equality covers
    /// the whole viewing set).
    ///
    /// Used by `PlatformWallet::install_shielded_views` to detect an idempotent re-bind (same
    /// wallet, same accounts, same keys): together with [`is_hydrated`](Self::is_hydrated) it gates
    /// the fast path that skips reloading and re-applying the persister snapshot. On a
    /// matching-and-hydrated re-bind the in-memory store is strictly fresher than any snapshot, and
    /// skipping the restore keeps the bind free of the store lock — it must never queue behind an
    /// in-flight sync pass (the pre-fix full-purge re-bind did exactly that and then wiped the
    /// pass's freshly-saved notes and watermark; observed on iOS as "note discovered by sync is not
    /// spendable until app restart" plus a full rescan on every subsequent pass).
    pub async fn wallet_registration_matches(
        &self,
        wallet_id: WalletId,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        self.begin_install(wallet_id)
            .await
            .registration_matches(account_views)
            .await
    }

    async fn registration_matches_locked(
        &self,
        wallet_id: WalletId,
        account_views: &BTreeMap<u32, AccountViewingKeys>,
    ) -> bool {
        let accounts = self.accounts.read().await;
        let registered: BTreeMap<u32, [u8; 96]> = accounts
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, views)| (id.account_index, views.to_fvk_bytes()))
            .collect();
        registered.len() == account_views.len()
            && account_views
                .iter()
                .all(|(account, views)| registered.get(account) == Some(&views.to_fvk_bytes()))
    }

    /// Remove every account belonging to `wallet_id` from the coordinator's registry, drop the
    /// persister handle, and purge the wallet's per-subwallet store state (decrypted notes, spent
    /// marks, `last_synced_note_index`, nullifier checkpoints).
    pub async fn unregister_wallet(&self, wallet_id: WalletId) {
        // Same lifecycle serialization as an install transaction —
        // without it a concurrent register could interleave between the
        // two map mutations and end up with visible accounts whose
        // persister this removal just deleted, and an in-flight bind's
        // restore could repopulate (and re-mark hydrated) the state
        // purged below after the purge ran.
        let _lifecycle = self.lifecycle.lock().await;
        let _fan_out = self.fan_out.lock().await;
        let removed: Vec<SubwalletId> = {
            let mut accounts = self.accounts.write().await;
            let removed = accounts
                .keys()
                .filter(|id| id.wallet_id == wallet_id)
                .copied()
                .collect();
            accounts.retain(|id, _| id.wallet_id != wallet_id);
            removed
        };
        self.persisters.write().await.remove(&wallet_id);
        self.hydrated.write().await.remove(&wallet_id);
        self.signal_balance_change();
        let mut store = self.store.write().await;
        self.store_epoch.bump_wallet(&mut store, wallet_id);
        self.store_epoch.bump_purged(&mut store, removed);
        self.forget_undelivered_failed_rows(|id| id.wallet_id == wallet_id);
        // The sightings go with the store state they date: a failed purge
        // keeps both, for a re-register in this session. Wallet-wide, since
        // the purge also removed accounts dropped earlier with a failed purge.
        match store.purge_wallet(wallet_id) {
            Ok(()) => {
                self.store_epoch.bump_removed_wallet(&mut store, wallet_id);
                self.forget_sightings(|id| id.wallet_id == wallet_id);
            }
            Err(e) => tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "Failed to purge per-subwallet store state on unregister"
            ),
        }
    }

    /// Watch the shielded pool of the token at `token_contract_position` of
    /// `data_contract_id` for `wallet_id`: every later sync pass scans it for
    /// the wallet's accounts ([`super::token_pool`]).
    pub async fn watch_token_pool(
        &self,
        wallet_id: WalletId,
        data_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
    ) -> WalletResult<ShieldedTokenPoolWatch> {
        self.ensure_registered(wallet_id).await?;
        super::operations::ensure_token_has_shielded_pool(
            &self.sdk,
            data_contract_id,
            token_contract_position,
        )
        .await?;
        let watch = ShieldedTokenPoolWatch {
            token_id: Identifier::from(calculate_token_id(
                &data_contract_id.to_buffer(),
                token_contract_position,
            )),
            data_contract_id,
            token_contract_position,
        };
        self.record_token_pool_watch(wallet_id, watch).await?;
        Ok(watch)
    }

    pub(crate) async fn record_token_pool_watch(
        &self,
        wallet_id: WalletId,
        watch: ShieldedTokenPoolWatch,
    ) -> WalletResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.ensure_registered(wallet_id).await?;
        self.store.read().await.with_token_pool_conn(|conn| {
            super::token_pool::insert_watch(conn, wallet_id, &watch)
        })?;
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            *guard = None;
        }
        Ok(())
    }

    /// Stop watching `token_id`'s pool for `wallet_id`, dropping the wallet's notes and scan state
    /// there. Unwatching a pool not watched changes nothing.
    pub async fn unwatch_token_pool(
        &self,
        wallet_id: WalletId,
        token_id: Identifier,
    ) -> WalletResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.store
            .read()
            .await
            .with_token_pool_conn(|conn| super::token_pool::remove_watch(conn, wallet_id, token_id))
    }

    /// `wallet_id`'s tokens in every pool it watches, one row per watched
    /// pool and registered account, from the local scan alone.
    pub async fn token_pool_balances(
        &self,
        wallet_id: WalletId,
    ) -> WalletResult<Vec<ShieldedTokenPoolBalance>> {
        let accounts: Vec<u32> = self
            .accounts
            .read()
            .await
            .keys()
            .filter(|id| id.wallet_id == wallet_id)
            .map(|id| id.account_index)
            .collect();
        if accounts.is_empty() {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        self.store
            .read()
            .await
            .with_token_pool_conn(|conn| super::token_pool::balances(conn, wallet_id, &accounts))
    }

    /// Judges and delivers under one [`Self::pass_delivery`], for the accounts whose state `epoch`
    /// (the watch `subwallets` was read under) still holds.
    async fn release_orphaned_token_reservations(
        &self,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        scanned: &BTreeSet<Identifier>,
        scanned_from: Option<u64>,
    ) {
        let Some(scanned_from) = scanned_from else {
            return;
        };
        // The credit scan's height is kept even when no token pool completed:
        // a record it dropped stays dropped, and a later pass answered from
        // below must not lower the height a token scan has to reach.
        let floor = match self
            .store
            .read()
            .await
            .with_token_pool_conn(|conn| super::token_pool::raise_sweep_height(conn, scanned_from))
        {
            Ok(floor) => floor,
            Err(e) => {
                tracing::warn!(error = %e, "token note reservations kept: the sweep height was not kept");
                return;
            }
        };
        if scanned.is_empty() {
            return;
        }
        let delivery = self.pass_delivery(epoch).await;
        let (orphaned, pending_rows) = {
            let store = self.store.read().await;
            let mut owners = BTreeSet::new();
            let mut live = BTreeSet::new();
            for (id, _) in subwallets {
                if !delivery.holds(id) || store.has_unloaded_note_spends(id.wallet_id) {
                    continue;
                }
                match store.pending_redrives(*id) {
                    Ok(records) => {
                        live.extend(records.into_iter().map(|record| record.activity_id));
                        owners.insert(*id);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "token note reservations kept: a saved record does not read");
                        return;
                    }
                }
            }
            let orphaned = match store.with_token_pool_conn(|conn| {
                live.extend(super::token_pool_identity_spend::open_spend_markers(conn)?);
                super::token_pool::orphaned_reservations(conn, &owners, scanned, floor, &live)
            }) {
                Ok(orphaned) => orphaned,
                Err(e) => {
                    tracing::warn!(error = %e, "reading orphaned token note reservations failed");
                    return;
                }
            };
            let pending_rows: Vec<(SubwalletId, [u8; 32])> = orphaned
                .iter()
                .filter(|orphan| settle_orphaned_token_hold(orphan).fail_row)
                .filter(|orphan| {
                    store
                        .get_activity_by_entry_id(orphan.id, &orphan.marker)
                        .ok()
                        .flatten()
                        .is_some_and(|entry| {
                            is_token_pool_spend(&entry.kind)
                                && entry.status == ShieldedActivityStatus::Pending
                        })
                })
                .map(|orphan| (orphan.id, orphan.marker))
                .collect();
            (orphaned, pending_rows)
        };
        if orphaned.is_empty() {
            return;
        }
        if !pending_rows.is_empty() {
            for (id, entry_id) in &pending_rows {
                super::operations::record_activity_status_by_id(
                    &self.store,
                    delivery.persister(id),
                    id.wallet_id,
                    *id,
                    entry_id,
                    ShieldedActivityStatus::Failed,
                )
                .await;
            }
        }
        let releases: Vec<&super::token_pool::OrphanedReservation> = orphaned
            .iter()
            .filter(|orphan| settle_orphaned_token_hold(orphan).release)
            .collect();
        if releases.is_empty() {
            return;
        }
        let released = releases.len();
        match self.store.read().await.with_token_pool_conn(|conn| {
            super::token_pool::release_reservations(conn, releases.iter().copied())
        }) {
            Ok(()) => tracing::info!(
                spends = released,
                "released the token notes of token pool spends that cannot execute"
            ),
            Err(e) => {
                tracing::warn!(error = %e, "releasing orphaned token note reservations failed")
            }
        }
    }

    async fn ensure_registered(&self, wallet_id: WalletId) -> WalletResult<()> {
        if self
            .accounts
            .read()
            .await
            .keys()
            .any(|id| id.wallet_id == wallet_id)
        {
            Ok(())
        } else {
            Err(PlatformWalletError::ShieldedNotBound)
        }
    }

    /// Currently-registered subwallet ids (snapshot, ascending `(wallet_id, account_index)` order).
    /// Exposed for tests and for the sync coordinator's pass enumeration.
    pub async fn registered_subwallets(&self) -> Vec<SubwalletId> {
        self.accounts.read().await.keys().copied().collect()
    }

    /// Read a wallet's local ledger without networking.
    pub async fn local_balance_snapshot(
        &self,
        wallet_id: WalletId,
    ) -> WalletResult<ShieldedLocalBalanceState> {
        Ok(self.local_ledger(wallet_id).await?.0)
    }

    /// [`Self::local_balance_snapshot`] with the store it was read from, still held, for what else
    /// has to stand for the same moment. No store for a wallet with no account registered. Do not
    /// wait for anything while holding it.
    pub(super) async fn local_ledger(
        &self,
        wallet_id: WalletId,
    ) -> WalletResult<(
        ShieldedLocalBalanceState,
        Option<RwLockReadGuard<'_, FileBackedShieldedStore>>,
    )> {
        loop {
            let install = self.begin_install(wallet_id).await;
            let account_ids: Vec<SubwalletId> = self
                .accounts
                .read()
                .await
                .keys()
                .filter(|id| id.wallet_id == wallet_id)
                .copied()
                .collect();
            if account_ids.is_empty() {
                return Ok((ShieldedLocalBalanceState::Unbound, None));
            }
            let Ok(store) = self.store.try_read() else {
                // The store writer may be busy (a sync pass's append slice or
                // final commit, a restore, a restarted scan). Do not make store-free
                // lifecycle operations wait behind this read.
                drop(install);
                // Wait only for readiness, then drop the temporary store guard
                // BEFORE reacquiring lifecycle. Keeping it would invert the
                // lifecycle -> store order a bind uses and deadlock.
                drop(self.store.read().await);
                continue;
            };
            let hydrated = self.is_hydrated_locked(wallet_id).await;
            let mut accounts = BTreeMap::new();
            for id in account_ids {
                let balance = store
                    .local_account_balance(id)
                    .map_err(PlatformWalletError::shielded_store)?;
                // A restore that failed leaves the wallet registered but not hydrated. A complete
                // scan can establish each live account's ledger independently. Do not mark host
                // hydration complete here: a later bind must still be able to restore host-only
                // metadata, and a newly added/unscanned account cannot inherit another's coverage.
                if !hydrated && balance.source != ShieldedBalanceSource::ScannedThisSession {
                    return Ok((ShieldedLocalBalanceState::RestoreIncomplete, Some(store)));
                }
                accounts.insert(id.account_index, balance);
            }
            let snapshot = ShieldedLocalBalanceSnapshot { accounts };
            return Ok((ShieldedLocalBalanceState::Ready(snapshot), Some(store)));
        }
    }

    /// Rehydrate per-subwallet state from a host-persisted snapshot for the wallet identified by
    /// `wallet_id`. Should be called after [`register_wallet`](Self::register_wallet) and before
    /// the first sync pass so the in-memory store matches what the host already has on disk (notes,
    /// spent marks, sync watermarks, nullifier checkpoints).
    ///
    /// Filters the supplied [`ShieldedSyncStartState`] in three
    /// ways:
    /// - **By `wallet_id`**: only entries whose `SubwalletId`
    ///   belongs to `wallet_id` are restored. The startup
    ///   snapshot is keyed globally by `SubwalletId` but a single
    ///   `restore_for_wallet` call only owns one wallet's slice;
    ///   the host typically loops over registered wallets and
    ///   calls this once per wallet so each per-wallet `bind`
    ///   flow drops in its own state.
    /// - **By registered account**: subwallets whose
    ///   `account_index` isn't currently registered on this
    ///   coordinator are skipped — they'd accumulate state we
    ///   can never spend (no `OrchardKeySet` for them on the
    ///   per-wallet side).
    /// - **By viewing key**: a subwallet whose snapshot carries a
    ///   viewing key that differs from the registered one is skipped.
    ///   Durable notes, activity and watermarks are keyed by
    ///   `(wallet_id, account_index)` only, so nothing else
    ///   distinguishes rows produced under a since-replaced key; they
    ///   describe funds the current key cannot spend, and their
    ///   watermark would make the pass that should find the current
    ///   key's history skip straight past it. Snapshots with no viewing
    ///   key for a subwallet (persistence predating those rows) are
    ///   restored as before. This guards state written by builds that
    ///   predated the bind-time refusal of a key change — the bind paths
    ///   themselves can no longer present a mismatched pair — so it is
    ///   a floor, not the primary defense.
    ///
    /// No-op on empty snapshots.
    pub async fn restore_for_wallet(
        &self,
        wallet_id: WalletId,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> WalletResult<()> {
        self.begin_install(wallet_id).await.restore(snapshot).await
    }

    async fn restore_locked(
        &self,
        wallet_id: WalletId,
        snapshot: &crate::changeset::ShieldedSyncStartState,
    ) -> WalletResult<()> {
        if snapshot.is_empty() {
            return Ok(());
        }
        let registered: BTreeMap<SubwalletId, [u8; 96]> = {
            let accounts = self.accounts.read().await;
            accounts
                .iter()
                .filter(|(id, _)| id.wallet_id == wallet_id)
                .map(|(id, views)| (*id, views.to_fvk_bytes()))
                .collect()
        };
        if registered.is_empty() {
            return Ok(());
        }

        let mut store = self.store.write().await;
        for (id, sub) in &snapshot.per_subwallet {
            let Some(registered_fvk) = registered.get(id) else {
                continue;
            };
            if let Some(snapshot_fvk) = snapshot.viewing_keys.get(id) {
                if snapshot_fvk.as_slice() != registered_fvk.as_slice() {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        "Skipping shielded snapshot restore: it was produced under a \
                         different viewing key than the one registered"
                    );
                    continue;
                }
            }
            self.store_epoch.bump_wallet(&mut store, wallet_id);
            // Nullifiers the store already tracks for this subwallet.
            // The in-memory state is always at least as fresh as the
            // host snapshot (the snapshot's rows were produced from
            // it via the persister changesets), so a note the store
            // already knows must NOT be overwritten from the
            // snapshot: `save_note` is overwrite-by-nullifier, and a
            // stale snapshot copy could flip a spent note back to
            // unspent (re-offering it to selection = double-spend
            // attempt) or roll back a fresher block height. Restore
            // is additive-only: it fills in notes the store has never
            // seen (the cold-start case, where this set is empty).
            let known_nullifiers: std::collections::BTreeSet<[u8; 32]> = store
                .get_all_notes(*id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
                .into_iter()
                .map(|n| n.nullifier)
                .collect();
            for note in &sub.notes {
                if known_nullifiers.contains(&note.nullifier) {
                    continue;
                }
                store
                    .save_note(*id, note)
                    .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
                if note.is_spent {
                    store
                        .mark_spent(*id, &note.nullifier)
                        .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
                }
            }
            for out in &sub.outgoing_notes {
                store
                    .record_outgoing_note(*id, out)
                    .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            }
            let records = store
                .pending_redrives(*id)
                .map_err(PlatformWalletError::from)?;
            let ids_of = |given_up: fn(&PendingRedrive) -> bool| -> HashSet<[u8; 32]> {
                records
                    .iter()
                    .filter(|record| given_up(record))
                    .map(|record| record.activity_id)
                    .collect()
            };
            let abandoned = ids_of(|record| record.identity_user_abandoned);
            let released = ids_of(PendingRedrive::is_released);
            for entry in &sub.activity {
                let mut entry = entry.clone();
                if abandoned.contains(&entry.id)
                    && entry.status != ShieldedActivityStatus::Confirmed
                {
                    entry.status = ShieldedActivityStatus::Unknown;
                }
                // A released transfer's row reads unknown, also where the host lost that write.
                if entry.status == ShieldedActivityStatus::Pending && released.contains(&entry.id) {
                    entry.status = ShieldedActivityStatus::Unknown;
                }
                store
                    .save_activity(*id, &entry)
                    .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            }
            store
                .restore_balance_metadata(
                    *id,
                    sub.last_synced_index,
                    sub.has_sync_state,
                    !sub.notes.is_empty(),
                )
                .map_err(PlatformWalletError::shielded_store)?;
        }
        Ok(())
    }

    /// Read the shielded pools again from their first note and rebuild the shared commitment tree.
    ///
    /// The tree belongs to the network, so the scan restarts for every wallet registered here.
    /// Notes, spent marks, activity, viewing keys and unresolved spends all stay: the next pass
    /// saves each note again over the one held, which never un-spends it. A balance keeps its value
    /// meanwhile, but a note cannot be spent until the rebuilt tree covers it.
    ///
    /// Safe at any time, and to repeat after an error or an interruption. A pass in flight is
    /// superseded and starts over. The restart is marked due before a host stores the first
    /// position, and the mark goes once the trees are empty. No pass starts while it stands: the next
    /// one, also in a new process, first finishes a restart that failed or died half way. A
    /// position a bind read from a host earlier is never taken past the tree's end.
    pub async fn restart_scan(&self) -> WalletResult<()> {
        let _lifecycle = self.lifecycle.lock().await;
        self.restart_scan_under_lifecycle().await
    }

    async fn finish_due_restart(&self) -> WalletResult<()> {
        if !self.is_restart_due().await? {
            return Ok(());
        }
        let _lifecycle = self.lifecycle.lock().await;
        if !self.is_restart_due().await? {
            return Ok(());
        }
        self.restart_scan_under_lifecycle().await
    }

    async fn restart_scan_under_lifecycle(&self) -> WalletResult<()> {
        let _fan_out = self.fan_out.lock().await;
        self.mark_restart_due().await?;
        let mut changeset = ShieldedChangeSet::default();
        let scanned = self.store.read().await.scanned_subwallets();
        for id in scanned {
            changeset.record_synced_index(id, 0);
        }
        for (wallet_id, shielded) in changeset.split_by_wallet_id() {
            if let Some(persister) = self.persisters.read().await.get(&wallet_id) {
                persister
                    .store(PlatformWalletChangeSet {
                        shielded: Some(shielded),
                        ..PlatformWalletChangeSet::default()
                    })
                    .map_err(PlatformWalletError::from_store_failure)?;
            }
        }
        let reset = {
            let mut store = self.store.write().await;
            self.store_epoch.bump_all(&mut store);
            store.rewind_scan_positions();
            store.restart_trees()
        };
        self.anchor_cache.invalidate();
        if let Ok(mut caught_up) = self.last_caught_up_at.lock() {
            *caught_up = None;
        }
        reset.map_err(PlatformWalletError::shielded_store)
    }

    /// Have the next pass restart the scan, unless [`restart_scan`](Self::restart_scan) is called
    /// first. For a caller that rewinds a position in a host itself before it restarts.
    pub(crate) async fn mark_restart_due(&self) -> WalletResult<()> {
        self.store
            .read()
            .await
            .mark_restart_due()
            .map_err(PlatformWalletError::shielded_store)
    }

    #[cfg(test)]
    pub(super) fn cancel_before_tree_check(&self, stop: CancellationToken) {
        *self.cancel_before_tree_check.lock().unwrap() = Some(stop);
    }

    pub(super) fn tree_check(&self) -> std::sync::MutexGuard<'_, TreeCheckState> {
        self.tree_check
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn is_restart_due(&self) -> WalletResult<bool> {
        self.store
            .read()
            .await
            .is_restart_due()
            .map_err(PlatformWalletError::shielded_store)
    }

    pub(crate) async fn discharge_read_back_private_payments(&self) {
        let noted: Vec<(WalletId, WalletPersister)> = self
            .persisters
            .read()
            .await
            .iter()
            .filter(|(_, persister)| persister.has_read_back_private_entries())
            .map(|(wallet_id, persister)| (*wallet_id, persister.clone()))
            .collect();
        if noted.is_empty() {
            return;
        }
        let mut store = self.store.write().await;
        for (wallet_id, persister) in &noted {
            super::operations::discharge_read_back_private_payments(
                &mut *store,
                persister,
                *wallet_id,
            );
        }
    }

    /// Run one shielded sync pass for every registered wallet on this coordinator's network.
    /// Returns a per-wallet outcome summary suitable for emission to UI / persistence layers via
    /// [`PlatformEventManager::on_shielded_sync_completed`].
    ///
    /// `force=false` honors the coordinator-scoped caught-up cooldown — a sync pass that observed
    /// nothing new on any registered subwallet suppresses subsequent background passes for
    /// [`CAUGHT_UP_COOLDOWN`]. `force=true` (the user-initiated "Sync Now" path) bypasses the
    /// cooldown and always walks Platform.
    ///
    /// Phase-2b shape: the union of every registered subwallet's [`AccountViewingKeys`] drives a
    /// **single** SDK fetch via [`sync_notes_across`]; the SDK's `all_notes` is locally
    /// trial-decrypted against every other subwallet's IVK in the same pass. The consolidated
    /// changeset is then split per-[`WalletId`] and queued through each registered
    /// [`WalletPersister`].
    ///
    /// Cancellation: `cancel` is checked before every network step and between note batches. A scan
    /// cut short keeps the commitments it appended to the local tree and publishes nothing else
    /// (see [`sync_notes_across`]): the pass then returns the empty summary, so the manager reports
    /// no completion and the host sees no partial ledger. A stop that lands after the scan
    /// completed skips the remaining network work (spend re-drives, stranded releases,
    /// identity-shield re-drives) but still runs the store-only steps and flushes the completed
    /// scan to the host persisters. The caught-up cooldown is never stamped by a cancelled pass.
    ///
    /// A scan that stops at a gap between two fetched ranges ends the pass the same way: its tree
    /// progress is kept, nothing else is published, the empty summary is returned and the caught-up
    /// cooldown is cleared, so the next pass reads the pool again at once.
    ///
    /// A pass cut short either way returns the default summary: no wallet results and a
    /// `sync_unix_seconds` of 0, which means no pass ran. Every pass that completed, a skipped or
    /// failed one included, sets the timestamp.
    ///
    /// Token pools: every pass that is not cancelled scans the watched token pools, one whose
    /// credit pool scan failed, stopped at a gap or was superseded too often included. The token
    /// pools keep their own scan state in the wallet's store and publish nothing to the host
    /// persisters, so a credit pool read that failed does not hold back a token pool spend.
    ///
    /// A restart that is due ([`restart_scan`](Self::restart_scan)) is finished first. While it
    /// cannot be, the pass fails for every wallet and reads no pool, the token pools included.
    ///
    /// A completed pass ends by comparing the tree's root with the chain's
    /// ([`check_tree`](Self::check_tree)). A tree that differs makes a restart due, so the next
    /// pass rebuilds it.
    ///
    /// [`sync_notes_across`]: super::sync::sync_notes_across
    /// [`PlatformEventManager::on_shielded_sync_completed`]:
    ///     crate::events::PlatformEventManager::on_shielded_sync_completed
    pub async fn sync(&self, force: bool, cancel: &CancellationToken) -> ShieldedSyncPassSummary {
        if cancel.is_cancelled() {
            tracing::debug!("Coordinator sync cancelled before it started");
            return ShieldedSyncPassSummary::default();
        }

        self.discharge_read_back_private_payments().await;

        if self.within_cooldown(force) {
            return Self::cooldown_skip_summary(self).await;
        }

        let registered = self.subwallet_snapshot().await;
        if !registered.is_empty() {
            // Before the pass lock, which comes after `lifecycle`. Cancelled half way, it stays due.
            match cancel.run_until_cancelled(self.finish_due_restart()).await {
                Some(Ok(())) => {}
                Some(Err(e)) => return self.fail_all_wallets(&registered, &e),
                None => return self.cut_short_pass_summary("cancelled before a due restart"),
            }
        }

        let Some(_pass) = cancel.run_until_cancelled(self.sync_pass.lock()).await else {
            tracing::debug!("Coordinator sync cancelled while waiting for the pass in flight");
            return ShieldedSyncPassSummary::default();
        };
        if cancel.is_cancelled() {
            return ShieldedSyncPassSummary::default();
        }
        if self.within_cooldown(force) {
            return Self::cooldown_skip_summary(self).await;
        }

        let mut epoch = self.store_epoch.watch();
        let mut subwallets = self.subwallet_snapshot().await;

        // Before the pass looks at its accounts: it runs with none registered too.
        if cancel
            .run_until_cancelled(self.drop_expired_transfers_of_removed_wallets(&subwallets))
            .await
            .is_none()
        {
            return self.cut_short_pass_summary("cancelled");
        }

        let mut summary = ShieldedSyncPassSummary::default();
        if subwallets.is_empty() {
            summary.sync_unix_seconds = Self::now_unix();
            return summary;
        }

        let stranded_release = cancel
            .run_until_cancelled(self.prefetch_stranded_release(&subwallets))
            .await
            .flatten();

        let on_progress = self.progress_handler();
        let on_tree_progress = self.tree_progress_handler();
        let mut superseded_retries = 0;
        // Read before the scan snapshots the watermarks, and again for each
        // retry: no other pass can complete a scan in between (`sync_pass`),
        // and a restore that adds evidence supersedes the scan.
        let Some(mut scanned_before) = self
            .subwallets_with_a_completed_scan(&subwallets, cancel)
            .await
        else {
            return self.cut_short_pass_summary("cancelled");
        };
        let notes = loop {
            match super::sync::sync_notes_across(
                &self.sdk,
                &self.store,
                &epoch,
                &subwallets,
                on_progress.as_ref(),
                on_tree_progress.as_ref(),
                cancel,
            )
            .await
            {
                Ok(NoteSyncOutcome::Completed(r)) => break r,
                Ok(NoteSyncOutcome::Cancelled) => {
                    return self.cut_short_pass_summary("cancelled");
                }
                Ok(NoteSyncOutcome::StoppedAtGap) => {
                    self.sync_token_pools_after_incomplete_scan(cancel).await;
                    return self.cut_short_pass_summary("stopped at a gap between fetched ranges");
                }
                Ok(NoteSyncOutcome::Superseded) if cancel.is_cancelled() => {
                    return self.cut_short_pass_summary("cancelled after a supersession");
                }
                Ok(NoteSyncOutcome::Superseded)
                    if superseded_retries < MAX_SUPERSEDED_SYNC_RETRIES =>
                {
                    superseded_retries += 1;
                    epoch = self.store_epoch.watch();
                    subwallets = self.subwallet_snapshot().await;
                    let Some(scanned) = self
                        .subwallets_with_a_completed_scan(&subwallets, cancel)
                        .await
                    else {
                        return self.cut_short_pass_summary("cancelled after a supersession");
                    };
                    scanned_before = scanned;
                    if subwallets.is_empty() {
                        summary.sync_unix_seconds = Self::now_unix();
                        return summary;
                    }
                }
                Ok(NoteSyncOutcome::Superseded) => {
                    let e = PlatformWalletError::ShieldedSyncFailed(
                        "shielded sync was repeatedly superseded by concurrent wallet \
                         lifecycle changes; it will run again on the next pass"
                            .to_string(),
                    );
                    self.sync_token_pools_after_incomplete_scan(cancel).await;
                    return self.fail_all_wallets(&subwallets, &e);
                }
                Err(e) => {
                    self.sync_token_pools_after_incomplete_scan(cancel).await;
                    return self.fail_all_wallets(&subwallets, &e);
                }
            }
        };
        // The scan committed: record this pass's sightings before any step
        // that can end the pass ahead of activity derivation.
        let first_seen = self.record_sightings(&notes, &scanned_before, &epoch);
        let cancelled = cancel.is_cancelled();
        let newly_spent_per_sub = notes.per_subwallet_newly_spent.clone();

        if let Some(PreScanEvidence {
            judged,
            stale,
            journal,
            recorded,
            recorded_height,
            heightless,
        }) = stranded_release.filter(|_| !cancelled)
        {
            for (id, _) in &subwallets {
                if cancel.is_cancelled() {
                    break;
                }
                super::operations::redrive_pending_spends(
                    &self.sdk,
                    &self.store,
                    self.shielded_dispatch(),
                    *id,
                    &recorded,
                    recorded_height,
                    // Watched since before the pass read its accounts.
                    &|| epoch.may_send_again(id),
                    cancel,
                )
                .await;
            }
            if !cancel.is_cancelled() {
                let evidence = PrunedAnchorEvidence {
                    recorded: &recorded,
                    height: recorded_height,
                    scan_covered_height: notes.covered_height,
                    heightless: heightless.as_ref(),
                };
                self.release_stranded_spends(&judged, stale, evidence).await;
                self.discharge_expired_private_payments(&judged, &journal, evidence)
                    .await;
            }
        }

        let token_pool_activity = self
            .sync_watched_token_pools(&epoch, &subwallets, notes.covered_height, cancel)
            .await;

        let balances_per_sub = match super::sync::balances_across(&self.store, &subwallets).await {
            Ok(r) => r,
            Err(e) => return self.fail_all_wallets(&subwallets, &e),
        };

        // Restore-path activity derivation: reconstruct per-operation
        // activity entries best-effort from the notes / outgoing notes
        // this pass (and earlier passes) persisted. Runs every pass so it
        // doubles as the one-time backfill over an already-populated
        // store — `derive_activity_from_scan_data` skips clusters whose
        // id a live entry already owns, and `save_activity` upserts by
        // id, so re-running is idempotent. Failures are logged and
        // swallowed: a derivation miss must never fail a sync pass.
        //
        // Only a completed scan reaches this point (a cut-short one
        // returned above), which matters here: derived entries are
        // immutable clusters keyed by the discovering chunk's proof
        // height, so deriving over a consumed prefix would freeze a
        // cluster that a later note at the same height could only
        // confirm, never extend.
        let mut notes = notes;
        self.settle_activity(
            &epoch,
            &subwallets,
            &first_seen,
            &notes.received_memos,
            &mut notes.changeset,
            notes.covered_height,
            cancel,
        )
        .await;

        let wallet_ids: HashSet<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        for wallet_id in wallet_ids {
            if cancel.is_cancelled() {
                break;
            }
            super::operations::redrive_pending_identity_shields(
                &self.sdk,
                &self.store,
                wallet_id,
                cancel,
            )
            .await;
        }

        let changeset = std::mem::take(&mut notes.changeset);
        self.queue_pass_changeset(&epoch, changeset).await;

        #[cfg(test)]
        if let Some(stop) = self.cancel_before_tree_check.lock().unwrap().take() {
            stop.cancel();
        }
        let restart_due = cancel
            .run_until_cancelled(self.check_tree(&epoch))
            .await
            .unwrap_or(false);

        let any_activity = restart_due
            || notes.total_scanned > 0
            || newly_spent_per_sub.values().any(|&n| n > 0)
            || token_pool_activity;
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            if any_activity {
                *guard = None;
            // Read again: a stop during the tree check leaves the check unfinished.
            } else if !cancel.is_cancelled() && epoch.tree_kept() {
                *guard = Some(Instant::now());
            }
        }
        tracing::debug!(
            cancelled,
            total_scanned = notes.total_scanned,
            "Coordinator sync pass finished"
        );

        summary =
            build_per_wallet_summary(&subwallets, &notes, &newly_spent_per_sub, &balances_per_sub);
        summary.sync_unix_seconds = Self::now_unix();
        summary
    }

    async fn queue_pass_changeset(&self, epoch: &EpochWatch<'_>, mut changeset: ShieldedChangeSet) {
        let _fan_out = self.fan_out.lock().await;
        changeset.retain_subwallets(|id| epoch.not_purged(id));
        // What the pass found stays true when the scan was restarted meanwhile. Only its position
        // does not.
        if !epoch.tree_kept() {
            changeset.synced_indices.clear();
        }
        if Merge::is_empty(&changeset) {
            return;
        }
        let delivered_unspent: Vec<(SubwalletId, [u8; 32])> = changeset
            .notes_saved
            .iter()
            .flat_map(|(id, notes)| {
                let spent_here: HashSet<&[u8; 32]> = changeset
                    .nullifiers_spent
                    .get(id)
                    .into_iter()
                    .flatten()
                    .collect();
                notes
                    .iter()
                    .filter(move |note| !note.is_spent && !spent_here.contains(&note.nullifier))
                    .map(|note| (*id, note.nullifier))
            })
            .collect();
        let delivered_rows = changeset.activity_entries.clone();
        let persisters = self.persisters.read().await;
        Self::deliver(&persisters, changeset);
        if delivered_unspent.is_empty() && delivered_rows.is_empty() {
            return;
        }
        let mut correction = ShieldedChangeSet::default();
        {
            let store = self.store.read().await;
            Self::correct_delivered_rows(&store, delivered_rows, &mut correction);
            for (id, nullifier) in delivered_unspent {
                let spent = store.is_note_spent(id, &nullifier).unwrap_or_else(|e| {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "Could not re-check a synced note's spent flag after queueing it"
                    );
                    false
                });
                if !spent {
                    continue;
                }
                match store.get_note(id, &nullifier) {
                    Ok(Some(note)) => correction.record_note(id, note),
                    Ok(None) => {}
                    Err(e) => tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "Could not read a synced note to save it spent after queueing it"
                    ),
                }
                correction.record_nullifier_spent(id, nullifier);
            }
            // Under the store's read guard: a row written after it was read here reaches the host
            // from its own writer, after this.
            if !correction.is_empty() {
                Self::deliver(&persisters, correction);
            }
        }
    }

    /// Add to `correction` each row the pass delivered that the store holds changed by now. The
    /// pass copied its rows when it derived them, and a fee or a status written since reached the
    /// host before the copy did.
    fn correct_delivered_rows(
        store: &FileBackedShieldedStore,
        delivered: BTreeMap<SubwalletId, Vec<super::activity::ShieldedActivityEntry>>,
        correction: &mut ShieldedChangeSet,
    ) {
        for (id, rows) in delivered {
            // The last copy of a row is the one the host is left with.
            let last: BTreeMap<_, _> = rows.into_iter().map(|row| (row.id, row)).collect();
            for (entry_id, delivered) in last {
                match store.get_activity_by_entry_id(id, &entry_id) {
                    Ok(Some(held)) if held != delivered => {
                        correction.record_activity_entry(id, held);
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!(
                        entry_id = %hex::encode(entry_id),
                        error = %e,
                        "Could not re-read an activity row after queueing it"
                    ),
                }
            }
        }
    }

    fn deliver(persisters: &BTreeMap<WalletId, WalletPersister>, changeset: ShieldedChangeSet) {
        for (wallet_id, cs) in changeset.split_by_wallet_id() {
            let Some(persister) = persisters.get(&wallet_id) else {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    "Shielded sync changeset dropped: no persister registered (host inconsistency)"
                );
                continue;
            };
            let full = PlatformWalletChangeSet {
                shielded: Some(cs),
                ..Default::default()
            };
            if let Err(e) = persister.store_or_owe(full) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    error = %e,
                    "Failed to store shielded changeset from coordinator"
                );
            }
        }
    }

    /// The token pool step of a pass whose credit pool scan completed: scan the watched token pools
    /// ([`sync_token_pools`]), settle the identity-paid token pool spends, and release the token
    /// note reservations of spends that can no longer execute, once the token scans reach the
    /// height the credit scan covered (`credit_covered_height`). Returns whether the scan found
    /// anything or failed for a pool.
    ///
    /// `epoch` is the watch taken before `subwallets` was read: an account purged or re-keyed
    /// since gets nothing more from the scan.
    async fn sync_watched_token_pools(
        &self,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        credit_covered_height: Option<u64>,
        cancel: &CancellationToken,
    ) -> bool {
        if cancel.is_cancelled() {
            return false;
        }
        let token_pools = sync_token_pools(
            &*self.sdk,
            &self.store,
            subwallets,
            &|id| epoch.state_kept(&id),
            cancel,
        )
        .await;
        cancel
            .run_until_cancelled(settle_identity_signed_token_spends(
                &self.sdk,
                &self.store,
                self.shielded_dispatch(),
                cancel,
            ))
            .await;
        self.release_orphaned_token_reservations(
            epoch,
            subwallets,
            &token_pools.completed,
            credit_covered_height,
        )
        .await;
        token_pools.found_activity()
    }

    /// The token pool step of a pass whose credit pool scan did not complete (a failed read, a gap
    /// between ranges, or repeated supersession). The token pools do not depend on that scan, so
    /// the notes a confirmed token pool spend used leave the reserved balance in this pass rather
    /// than in the first later pass whose credit scan completes.
    ///
    /// It only scans. Settling identity-paid token spends (which reads nonces and may send their
    /// transitions again) and releasing reservations wait for a completed pass, so a pass that
    /// already failed on the network does not spend longer failing. The accounts are read again,
    /// under a new epoch watch: a superseded scan's snapshot is out of date. Activity found here
    /// keeps the next background pass from being skipped as caught up.
    async fn sync_token_pools_after_incomplete_scan(&self, cancel: &CancellationToken) {
        if cancel.is_cancelled() {
            return;
        }
        let epoch = self.store_epoch.watch();
        let subwallets = self.subwallet_snapshot().await;
        let token_pools = sync_token_pools(
            &*self.sdk,
            &self.store,
            &subwallets,
            &|id| epoch.state_kept(&id),
            cancel,
        )
        .await;
        if token_pools.found_activity() {
            if let Ok(mut guard) = self.last_caught_up_at.lock() {
                *guard = None;
            }
        }
    }

    fn cut_short_pass_summary(&self, reason: &'static str) -> ShieldedSyncPassSummary {
        if let Ok(mut guard) = self.last_caught_up_at.lock() {
            *guard = None;
        }
        tracing::debug!(
            reason,
            "Coordinator sync cut short; the scan published nothing"
        );
        ShieldedSyncPassSummary::default()
    }

    fn within_cooldown(&self, force: bool) -> bool {
        if force {
            return false;
        }
        let remaining = self
            .last_caught_up_at
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .map(|when| CAUGHT_UP_COOLDOWN.saturating_sub(when.elapsed()))
            .filter(|remaining| !remaining.is_zero());
        if let Some(remaining) = remaining {
            tracing::debug!(
                cooldown_remaining_secs = remaining.as_secs(),
                cooldown_total_secs = CAUGHT_UP_COOLDOWN.as_secs(),
                "Coordinator sync skipped — within caught-up cooldown"
            );
        }
        remaining.is_some()
    }

    async fn subwallet_snapshot(&self) -> Vec<(SubwalletId, AccountViewingKeys)> {
        let accounts = self.accounts.read().await;
        accounts.iter().map(|(id, v)| (*id, v.clone())).collect()
    }

    fn fail_all_wallets(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        e: &crate::error::PlatformWalletError,
    ) -> ShieldedSyncPassSummary {
        let mut wallet_ids: Vec<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
        wallet_ids.sort_unstable();
        wallet_ids.dedup();
        let mut summary = ShieldedSyncPassSummary::default();
        for wallet_id in wallet_ids {
            tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                error = %e,
                "Network-wide shielded sync failed"
            );
            summary
                .wallet_results
                .insert(wallet_id, WalletShieldedOutcome::Err(e.to_string()));
        }
        summary.sync_unix_seconds = Self::now_unix();
        summary
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    /// Drop the shielded transfer records that outlived their wallet's removal
    /// ([`ShieldedStore::purge_wallet`]) and whose account is not registered, once their anchor
    /// is proven pruned: such a transfer can never execute any more, and nothing here scans for
    /// it, so nothing else would ever settle its record. Whether it executed before that is not
    /// asked: the wallet's own scan shows it when the wallet is added again.
    ///
    /// Reads Platform's recorded anchor set only when there is such a record. A read that fails
    /// leaves them for the next pass. A record of a registered account is left to the pass's own
    /// release ([`Self::release_stranded_spends`]), which also knows what the scan covered.
    async fn drop_expired_transfers_of_removed_wallets(
        &self,
        registered: &[(SubwalletId, AccountViewingKeys)],
    ) {
        let away = match self.transfers_of_wallets_away(registered).await {
            Ok(away) if away.is_empty() => return,
            Ok(away) => away,
            Err(e) => {
                tracing::warn!(error = %e, "the transfers of removed wallets were not read");
                return;
            }
        };
        use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
        use dash_sdk::query_types::ShieldedAnchors;
        match ShieldedAnchors::fetch_current_with_metadata(&self.sdk).await {
            Ok((ShieldedAnchors(anchors), metadata)) => {
                let recorded: HashSet<[u8; 32]> = anchors.into_iter().collect();
                self.drop_transfers_pruned_by(away, &recorded, metadata.height)
                    .await;
            }
            Err(e) => tracing::warn!(
                error = %e,
                "the recorded anchor set was not read; the transfers of removed wallets stay \
                 this pass"
            ),
        }
    }

    /// The reservations of the records that outlived their wallet's removal and whose account is
    /// not among `registered`, each with the anchor its spend was built on.
    pub(crate) async fn transfers_of_wallets_away(
        &self,
        registered: &[(SubwalletId, AccountViewingKeys)],
    ) -> Result<Vec<(SubwalletId, StalePendingSpend)>, FileShieldedStoreError> {
        let store = self.store.read().await;
        let mut away = Vec::new();
        for (id, activity_id) in store.transfers_of_removed_wallets()? {
            if registered.iter().any(|(bound, _)| *bound == id) {
                continue;
            }
            away.extend(
                store
                    .stale_pending_spends(id)?
                    .into_iter()
                    .filter(|(_, _, spend, _)| *spend == Some(activity_id))
                    .map(|spend| (id, spend)),
            );
        }
        Ok(away)
    }

    /// Drop each of `away` whose anchor was in Platform's recorded set at a known height at or
    /// below `height`, the proved height of `recorded`, and is in it no more, with the record it
    /// belongs to: a pruned root never re-enters the set. One whose anchor was read above
    /// `height` stays. So does one whose anchor height is not known (a record an older build
    /// saved) until a set is seen holding its anchor, and one whose account was registered since
    /// `away` was read: its own scan settles it.
    pub(crate) async fn drop_transfers_pruned_by(
        &self,
        away: Vec<(SubwalletId, StalePendingSpend)>,
        recorded: &HashSet<[u8; 32]>,
        height: u64,
    ) {
        // Held until the last one is dropped, so that no bind registers an account in between.
        // Nothing waits for the registry while it holds the store.
        let accounts = self.accounts.read().await;
        let mut store = self.store.write().await;
        for (id, spend) in away {
            if accounts.contains_key(&id) {
                continue;
            }
            let (nullifier, anchor, _, anchor_height) = spend;
            let settled = if recorded.contains(&anchor) {
                if anchor_height.is_some() {
                    continue;
                }
                store.note_anchor_recorded(id, &anchor, height)
            } else if anchor_height.is_some_and(|read| read <= height)
                // Only the reservation read above: one made since is another spend's.
                && store
                    .stale_pending_spends(id)
                    .is_ok_and(|current| current.contains(&spend))
            {
                tracing::info!(
                    wallet_id = %hex::encode(id.wallet_id),
                    account = id.account_index,
                    nullifier = %hex::encode(nullifier),
                    "dropping a removed wallet's shielded transfer: its anchor was pruned, so \
                     it can never execute any more"
                );
                store.clear_pending(id, &nullifier).map(drop)
            } else {
                continue;
            };
            if let Err(e) = settled {
                tracing::warn!(
                    wallet_id = %hex::encode(id.wallet_id),
                    account = id.account_index,
                    error = %e,
                    "a removed wallet's transfer was not updated; the next pass retries"
                );
            }
        }
    }

    async fn prefetch_stranded_release(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
    ) -> Option<PreScanEvidence<'_>> {
        let judged = self.store_epoch.watch();
        let (stale, journal, tree_bounds, tree_size) = {
            let store = self.store.read().await;
            let mut stale: Vec<(SubwalletId, StalePendingSpend)> = Vec::new();
            for (id, _) in subwallets {
                match store.stale_pending_spends(*id) {
                    Ok(entries) => stale.extend(entries.into_iter().map(|entry| (*id, entry))),
                    Err(e) => tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "shielded reservation release: stale_pending_spends failed; skipping subwallet"
                    ),
                }
            }
            let journal = private_payment_journal_snapshot(
                &*store,
                subwallets.iter().map(|(id, _)| id.wallet_id),
            );
            if stale.is_empty() && journal.is_empty() {
                return None;
            }
            let tree_bounds = heightless_tree_bounds(&*store, &stale, &journal);
            (stale, journal, tree_bounds, store.tree_size().ok())
        };

        use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
        let heightless = match tree_bounds {
            Some((tree_bound, anchor_floors)) => {
                match dash_sdk::query_types::ShieldedNotesCount::fetch_current_with_metadata(
                    &self.sdk,
                )
                .await
                {
                    Ok((dash_sdk::query_types::ShieldedNotesCount(pool_leaves), metadata)) => {
                        Some(HeightlessAnchorEvidence {
                            tree_bound,
                            pool_leaves,
                            pool_height: metadata.height,
                            anchor_floors,
                        })
                    }
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "shielded reservation release: failed to fetch the pool's leaf \
                             count; records without an anchor height stay this pass"
                        );
                        None
                    }
                }
            }
            None => None,
        };
        let fetch_started = self.anchor_cache.stamp();
        match dash_sdk::query_types::ShieldedAnchors::fetch_current_with_metadata(&self.sdk).await {
            Ok((dash_sdk::query_types::ShieldedAnchors(anchors), metadata)) => {
                let recorded: HashSet<[u8; 32]> = anchors.into_iter().collect();
                if let Some(tree_size) = tree_size {
                    self.anchor_cache.insert(
                        Arc::new(recorded.clone()),
                        fetch_started,
                        tree_size,
                        metadata.height,
                    );
                }
                Some(PreScanEvidence {
                    judged,
                    stale,
                    journal,
                    recorded,
                    recorded_height: metadata.height,
                    heightless,
                })
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "shielded reservation release: failed to fetch the recorded anchor set; \
                     skipping this pass"
                );
                None
            }
        }
    }

    /// Releases and delivers under one [`Self::pass_delivery`], for the accounts whose state
    /// `judged` (the watch `snapshot` was read under) still holds.
    async fn release_stranded_spends(
        &self,
        judged: &EpochWatch<'_>,
        snapshot: Vec<(SubwalletId, StalePendingSpend)>,
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        let delivery = self.pass_delivery(judged).await;
        let mut flipped: HashSet<[u8; 32]> = HashSet::new();
        let mut seen_recorded: std::collections::BTreeSet<(SubwalletId, [u8; 32])> =
            std::collections::BTreeSet::new();
        for (id, (nullifier, anchor, activity_id, anchor_height)) in snapshot {
            if !delivery.holds(&id) {
                continue;
            }
            if anchor_height.is_none() && evidence.recorded.contains(&anchor) {
                seen_recorded.insert((id, anchor));
            }
            // Fund-safety invariant: release ONLY on proof the anchor was
            // pruned with the scan covering it. A still-recorded anchor may
            // yet land; an absent one read above H may be newer than the set.
            if !evidence.proves_pruned(&anchor, anchor_height) {
                continue;
            }
            // Check-and-clear under ONE write acquisition: the snapshot
            // entry is released only while the nullifier is still armed
            // with the SAME anchor + activity. A reservation cleared
            // mid-scan and re-armed by a retry (same note, fresh anchor
            // and activity) must not be judged against the pre-scan set —
            // its anchor may postdate the fetch; it gets checked next pass.
            let failed_row = {
                let mut store = self.store.write().await;
                let still_same = match store.stale_pending_spends(id) {
                    Ok(current) => current.iter().any(|(n, a, act, height)| {
                        *n == nullifier
                            && *a == anchor
                            && *act == activity_id
                            && *height == anchor_height
                    }),
                    Err(e) => {
                        tracing::warn!(
                            wallet_id = %hex::encode(id.wallet_id),
                            account = id.account_index,
                            error = %e,
                            "shielded reservation release: stale_pending_spends failed; skipping entry"
                        );
                        continue;
                    }
                };
                if !still_same {
                    tracing::debug!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        nullifier = %hex::encode(nullifier),
                        "shielded reservation release: reservation resolved or re-armed; skipping"
                    );
                    continue;
                }
                if let Some(entry_id) = activity_id {
                    if let Err(e) = store.with_token_pool_conn(|conn| {
                        super::token_pool::mark_fee_anchor_pruned(conn, id, &entry_id)
                    }) {
                        tracing::warn!(
                            wallet_id = %hex::encode(id.wallet_id),
                            account = id.account_index,
                            error = %e,
                            "shielded reservation release: the token note hold was not marked; \
                             the spend's record stays until it is"
                        );
                        continue;
                    }
                }
                match store.clear_pending(id, &nullifier) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        tracing::warn!(
                            wallet_id = %hex::encode(id.wallet_id),
                            account = id.account_index,
                            error = %e,
                            "shielded reservation release: clear_pending failed"
                        );
                        continue;
                    }
                }
                activity_id
                    .filter(|entry_id| flipped.insert(*entry_id))
                    .and_then(|entry_id| fail_released_spend_row(&mut *store, id, &entry_id))
            };
            tracing::info!(
                wallet_id = %hex::encode(id.wallet_id),
                account = id.account_index,
                nullifier = %hex::encode(nullifier),
                anchor = %hex::encode(anchor),
                "shielded reservation released: its recorded anchor was pruned, so the stranded \
                 spend can never execute; freeing the notes"
            );
            if let Some(failed) = failed_row {
                super::operations::queue_shielded_changeset(
                    delivery.persister(&id),
                    id.wallet_id,
                    changeset_for_entry(id, failed),
                );
            }
        }
        if !seen_recorded.is_empty() {
            let mut store = self.store.write().await;
            for (id, anchor) in seen_recorded {
                if let Err(e) = store.note_anchor_recorded(id, &anchor, evidence.height) {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        error = %e,
                        "shielded reservation release: the anchor's recorded height was not \
                         kept; its reservations stay until it is"
                    );
                }
            }
        }
    }

    /// Discharges and tells the host under one [`Self::pass_delivery`], taken after the network
    /// read, for the accounts whose state `judged` (the watch `journal` was read under) still
    /// holds.
    pub(crate) async fn discharge_expired_private_payments(
        &self,
        judged: &EpochWatch<'_>,
        journal: &[(WalletId, PrivatePaymentRecord)],
        evidence: PrunedAnchorEvidence<'_>,
    ) {
        let recorded_height = evidence.height;
        let landed: BTreeSet<(WalletId, [u8; 32])> = {
            let mut landed = self
                .landed_private_payments
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            landed.retain(|(wallet_id, commitment)| {
                journal
                    .iter()
                    .any(|(owner, record)| owner == wallet_id && record.commitment == *commitment)
            });
            landed.clone()
        };
        let pruned: Vec<&(WalletId, PrivatePaymentRecord)> = journal
            .iter()
            .filter(|(wallet_id, record)| !landed.contains(&(*wallet_id, record.commitment)))
            .filter(|(_, record)| evidence.proves_pruned(&record.anchor, record.anchor_height))
            .collect();
        if pruned.is_empty() {
            return;
        }
        let candidates: Vec<(WalletId, PrivatePaymentRecord)> = {
            let store = self.store.read().await;
            pruned
                .into_iter()
                .filter(|(wallet_id, record)| unchanged(&*store, *wallet_id, record))
                .cloned()
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let commitments: BTreeMap<[u8; 32], Option<[u8; 32]>> = candidates
            .iter()
            .map(|(_, record)| (record.commitment, record.entry_hash))
            .collect();
        let start = candidates
            .iter()
            .map(|(_, record)| record.store_position)
            .try_fold(u64::MAX, |lowest, position| position.map(|p| lowest.min(p)))
            .unwrap_or(0);
        let held = match self
            .private_contact_requests_held(&commitments, start, recorded_height)
            .await
        {
            Ok(held) => held,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "private payment expiry: the private contact request store was not read at \
                     the anchor set's height; retried next pass"
                );
                return;
            }
        };
        self.landed_private_payments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(
                candidates
                    .iter()
                    .filter(|(_, record)| held.contains(&record.commitment))
                    .map(|(wallet_id, record)| (*wallet_id, record.commitment)),
            );
        let delivery = self.pass_delivery(judged).await;
        let mut store = self.store.write().await;
        for (wallet_id, record) in candidates {
            let owner = SubwalletId::new(wallet_id, record.account_index);
            if !delivery.holds(&owner)
                || held.contains(&record.commitment)
                || !unchanged(&*store, wallet_id, &record)
            {
                continue;
            }
            match store.discharge_private_payment(wallet_id, &record.commitment) {
                Ok(_) => {
                    tracing::info!(
                        wallet_id = %hex::encode(wallet_id),
                        commitment = %hex::encode(record.commitment),
                        "a private payment's anchor was pruned and its entry is absent from the \
                         store: it never executed and never can, its pair is freed"
                    );
                    if let Some(persister) = delivery.persister(&owner) {
                        persister.note_discharged_private_entries([record.commitment]);
                    }
                }
                Err(error) => tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    %error,
                    "an expired private payment's journal record was not discharged; retried \
                     next pass"
                ),
            }
        }
    }

    /// Which of `candidates` DashPay's private contact request store holds, read now from `start`
    /// through the end its first page shows, raw: an entry starts with its commitment, and is taken
    /// as the candidate's only when the whole entry hashes to the hash the candidate's journal
    /// record kept (`PrivatePaymentRecord::entry_hash`), as anyone who saw the commitment can
    /// append an entry starting with it; a record saved before the hash was kept matches on the
    /// commitment. Only the matches are kept, though every entry is read to show the others absent.
    /// Every page must be proved at or above `floor`, the first page's end with it: a page below
    /// fails the read, as the store it shows may predate the floor.
    pub(crate) async fn private_contact_requests_held(
        &self,
        candidates: &BTreeMap<[u8; 32], Option<[u8; 32]>>,
        start: u64,
        floor: u64,
    ) -> WalletResult<HashSet<[u8; 32]>> {
        let contract_id = dashpay_contract()?.id();
        let mut pages = std::pin::pin!(self.sdk.private_document_pages_with_heights(
            contract_id,
            PRIVATE_CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
            start,
            MAX_CONCURRENT_PRIVATE_DOCUMENT_PAGE_FETCHES,
        ));
        let mut held = HashSet::new();
        let mut read = false;
        while let Some(page) = pages.next().await {
            let (page, heights) = page?;
            let height = heights.min;
            if height < floor {
                return Err(PlatformWalletError::ShieldedSyncFailed(format!(
                    "the private contact request store's page from position {} is proved at \
                     height {height}, below {floor}",
                    page.start_position
                )));
            }
            read = true;
            for entry in page.entries.entries {
                let Some(commitment) = entry
                    .data
                    .get(..32)
                    .and_then(|commitment| <[u8; 32]>::try_from(commitment).ok())
                else {
                    continue;
                };
                let matches = candidates.get(&commitment).is_some_and(|hash| match hash {
                    Some(hash) => <[u8; 32]>::from(Sha256::digest(&entry.data)) == *hash,
                    None => true,
                });
                if matches {
                    held.insert(commitment);
                }
            }
        }
        if !read {
            return Err(PlatformWalletError::ShieldedSyncFailed(
                "the private contact request store returned no page".to_string(),
            ));
        }
        Ok(held)
    }

    /// The subwallets whose store holds evidence of a completed scan (see
    /// `FileBackedShieldedStore::has_completed_a_scan`). A watermark of 0
    /// alone does not tell, since a completed scan of an empty pool leaves
    /// it there. `None` when `cancel` trips while waiting for the store.
    async fn subwallets_with_a_completed_scan(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        cancel: &CancellationToken,
    ) -> Option<BTreeSet<SubwalletId>> {
        let store = cancel.run_until_cancelled(self.store.read()).await?;
        Some(
            subwallets
                .iter()
                .filter(|(id, _)| store.has_completed_a_scan(*id))
                .map(|(id, _)| *id)
                .collect(),
        )
    }

    /// Drop the sightings of the subwallets `purged` selects. Every caller
    /// drops only sightings that can no longer date a payment:
    /// - an unregister whose `purge_wallet` succeeded, and an account dropped
    ///   at re-register whose purge succeeded: their state is gone (called
    ///   after [`StoreEpoch::bump_removed`](super::sync::StoreEpoch::bump_removed)
    ///   or `bump_removed_wallet`, under the store write guard). A failed
    ///   purge keeps both the state and its sightings;
    /// - a re-keyed account, even when its purge failed: what is left belongs
    ///   to keys no longer registered (same bump, same guard);
    /// - a derivation that saved every row of the subwallets it names.
    pub(super) fn forget_sightings(&self, purged: impl Fn(&SubwalletId) -> bool) {
        self.undated_sightings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|id, _| !purged(id));
    }

    /// Record a completed scan's sightings in [`Self::undated_sightings`]
    /// and return every still-undated one, per subwallet. A subwallet in
    /// `scanned_before` had completed a scan when this pass started (its
    /// store holds scan evidence: a completed pass, or a restored sync
    /// state), so the notes it found at or past its start watermark are
    /// seen now. One without is on its first scan, which stays undated
    /// (even an interrupted and resumed one: a cut-short pass records no
    /// evidence), so its earlier sightings go. So do those of a subwallet
    /// whose store state a purge removed since `epoch` was taken
    /// ([`EpochWatch::state_removed`]; a failed purge keeps them): checked
    /// under the sightings lock, so a purge that forgets them after its
    /// removed-bump cannot have them put back.
    pub(super) fn record_sightings(
        &self,
        notes: &MultiSyncNotesResult,
        scanned_before: &BTreeSet<SubwalletId>,
        epoch: &EpochWatch<'_>,
    ) -> BTreeMap<SubwalletId, Vec<FirstSeen>> {
        let mut sightings = self
            .undated_sightings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, &from) in &notes.start_watermarks {
            if !scanned_before.contains(id) || epoch.state_removed(id) {
                sightings.remove(id);
                continue;
            }
            let list = sightings.entry(*id).or_default();
            // An earlier sighting at or past this watermark saw nothing
            // there: this pass is the first to see those positions.
            list.retain(|seen| seen.from_position < from);
            // A pass that found no note of the subwallet has nothing to
            // date, so the list grows only with payments still undated.
            if notes.per_subwallet_new_notes.get(id).copied().unwrap_or(0) > 0 {
                if list.len() < MAX_UNDATED_SIGHTINGS {
                    list.push(FirstSeen {
                        from_position: from,
                        at_ms: notes.committed_at_ms,
                    });
                } else if let Some(last) = list.last_mut() {
                    // A derivation that keeps leaving entries unsaved: the
                    // newest notes share the last sighting, at this pass.
                    last.at_ms = notes.committed_at_ms;
                }
            }
            if list.is_empty() {
                sightings.remove(id);
            }
        }
        sightings.clone()
    }

    /// Derive activity entries from each subwallet's persisted scan data
    /// and add the new ones to `changeset`.
    ///
    /// `first_seen` holds, per subwallet, the sightings of the passes that
    /// found notes after a completed scan; their entries are dated by them
    /// (see [`FirstSeen`]). A subwallet missing from it is derived
    /// undated. A subwallet whose derivation fails is logged and skipped;
    /// it runs again next pass. Returns the subwallets whose derived
    /// entries were all saved.
    async fn derive_activity_into_changeset(
        &self,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        first_seen: &BTreeMap<SubwalletId, Vec<FirstSeen>>,
        received_memos: &BTreeMap<SubwalletId, BTreeMap<[u8; 32], Vec<u8>>>,
        changeset: &mut ShieldedChangeSet,
    ) -> BTreeSet<SubwalletId> {
        let mut saved = BTreeSet::new();
        for (id, views) in subwallets {
            #[cfg(test)]
            if self
                .failing_derivations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(id)
            {
                continue;
            }
            let sightings = first_seen.get(id).cloned().unwrap_or_default();
            let mut outcome = self
                .derive_subwallet_activity(
                    id,
                    views,
                    sightings.clone(),
                    received_memos.get(id),
                    changeset,
                )
                .await;
            if matches!(outcome, Ok(SubwalletDerivation::Raced)) {
                // A live recorder's row raced the write: derive once more,
                // so the receipts it left unowned get their rows in this
                // pass's changeset, together with its watermark.
                outcome = self
                    .derive_subwallet_activity(
                        id,
                        views,
                        sightings,
                        received_memos.get(id),
                        changeset,
                    )
                    .await;
            }
            match outcome {
                Ok(SubwalletDerivation::Saved) => {
                    saved.insert(*id);
                }
                Ok(SubwalletDerivation::Raced | SubwalletDerivation::Unsaved) => {}
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "Shielded activity derivation failed for a subwallet; it runs again next pass"
                    );
                }
            }
        }
        saved
    }

    /// [`Self::derive_activity_into_changeset`] for one subwallet.
    async fn derive_subwallet_activity(
        &self,
        id: &SubwalletId,
        views: &AccountViewingKeys,
        first_seen: Vec<FirstSeen>,
        received_memos: Option<&BTreeMap<[u8; 32], Vec<u8>>>,
        changeset: &mut ShieldedChangeSet,
    ) -> WalletResult<SubwalletDerivation> {
        use super::activity::{derive_activity_with_sightings, ScanDeriveInput};

        let mut raced = false;
        let mut unsaved = false;

        {
            let mut store = self.store.write().await;
            for record in store
                .pending_redrives(*id)
                .map_err(PlatformWalletError::from)?
            {
                let released = record.is_released();
                if !record.identity_user_abandoned && !released {
                    continue;
                }
                if let Some(mut entry) = store
                    .get_activity_by_entry_id(*id, &record.activity_id)
                    .map_err(PlatformWalletError::from)?
                {
                    // A released transfer's row can read unknown here and pending at the host,
                    // which had no row or no persister when the user released it.
                    let given_up = match entry.status {
                        ShieldedActivityStatus::Confirmed => false,
                        ShieldedActivityStatus::Failed => record.identity_user_abandoned,
                        _ => true,
                    };
                    if given_up {
                        entry.status = ShieldedActivityStatus::Unknown;
                        store
                            .save_activity(*id, &entry)
                            .map_err(PlatformWalletError::from)?;
                        changeset.record_activity_entry(*id, entry);
                    }
                }
            }
        }
        let (input, existing_cmxs, redrives) = {
            let store = self.store.read().await;
            let notes = store
                .get_all_notes(*id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            let outgoing = store
                .get_outgoing_notes(*id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            if notes.is_empty() && outgoing.is_empty() {
                return Ok(SubwalletDerivation::Saved);
            }

            let own_addresses: Vec<Vec<u8>> = outgoing
                .iter()
                .filter(|o| views.is_own_recipient(&o.recipient))
                .map(|o| o.recipient.clone())
                .collect();

            let existing_cmxs: BTreeMap<[u8; 32], [u8; 32]> = store
                .get_activity(*id, 0, usize::MAX)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
                .into_iter()
                .flat_map(|entry| entry.note_cmxs.into_iter().map(move |c| (c, entry.id)))
                .collect();

            (
                ScanDeriveInput {
                    notes,
                    outgoing,
                    own_addresses,
                    received_memos: received_memos.cloned().unwrap_or_default(),
                },
                existing_cmxs,
                store
                    .pending_redrives(*id)
                    .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?,
            )
        };

        let derived = derive_activity_with_sightings(&input, &existing_cmxs, &first_seen);
        let observed_cmxs: HashSet<[u8; 32]> = input
            .notes
            .iter()
            .map(|note| note.cmx)
            .chain(input.outgoing.iter().map(|note| note.cmx))
            .collect();
        let confirmed_identity_debits: Vec<([u8; 32], Vec<[u8; 32]>)> = redrives
            .iter()
            .filter_map(|redrive| {
                let cmxs = identity_redrive_output_cmxs(redrive, views).ok()?;
                cmxs.iter()
                    .all(|cmx| observed_cmxs.contains(cmx))
                    .then_some((redrive.activity_id, cmxs))
            })
            .collect();
        if derived.new_entries.is_empty()
            && derived.confirmations.is_empty()
            && confirmed_identity_debits.is_empty()
        {
            return Ok(SubwalletDerivation::Saved);
        }

        let mut store = self.store.write().await;
        // Taken first, so the hook does not run under its own mutex.
        #[cfg(test)]
        let before_write = self
            .before_derivation_write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        #[cfg(test)]
        if let Some(hook) = before_write {
            hook(&mut store);
        }
        // A failed clear holds back only that debit's own row, for the next
        // pass to retry from the observed outputs; the pass's other rows
        // still reach the host.
        // Held back are the debit's row and any row holding one of its
        // outputs (a lost live row's outputs derive under other ids).
        let mut unretired_debits: BTreeSet<[u8; 32]> = BTreeSet::new();
        let mut unretired_outputs: BTreeSet<[u8; 32]> = BTreeSet::new();
        for (activity_id, cmxs) in confirmed_identity_debits {
            if let Err(e) = store.clear_redrive(*id, &activity_id) {
                tracing::warn!(error = %e, "Clearing a confirmed identity debit's guard failed; retried next pass");
                unretired_debits.insert(activity_id);
                unretired_outputs.extend(cmxs);
            }
        }
        let current_cmxs: BTreeMap<[u8; 32], [u8; 32]> = store
            .get_activity(*id, 0, usize::MAX)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
            .into_iter()
            .flat_map(|entry| entry.note_cmxs.into_iter().map(move |c| (c, entry.id)))
            .collect();
        // The derivation holds only for the ownership it read: a row a live
        // recorder saved since can own an output that made a receipt of a
        // shared cluster look like change, and that receipt was left out.
        // Derive again against the new rows.
        if current_cmxs != existing_cmxs {
            raced = true;
        }
        // Tips whose saved spend a note seen spent deleted undecided. Their own
        // outputs on chain, below, prove they executed.
        let undecided_tips = store
            .undecided_tip_spends(id.wallet_id)
            .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
        let undecided_tips_of = |entry_id: [u8; 32]| {
            undecided_tips
                .iter()
                .filter(move |(_, activity_id)| *activity_id == entry_id)
                .map(|(owner, _)| *owner)
        };
        let confirmations = derived.confirmations;
        for entry in derived.new_entries {
            let overlapped: std::collections::BTreeSet<[u8; 32]> = entry
                .note_cmxs
                .iter()
                .filter_map(|c| current_cmxs.get(c))
                .copied()
                .collect();
            if unretired_debits.contains(&entry.id)
                || entry
                    .note_cmxs
                    .iter()
                    .any(|cmx| unretired_outputs.contains(cmx))
            {
                unsaved = true;
                continue;
            }
            if !overlapped.is_empty() {
                raced = true;
                continue;
            }
            let owners: Vec<SubwalletId> = store
                .pending_redrives_for_wallet(id.wallet_id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
                .into_iter()
                .filter_map(|(owner, redrive)| {
                    (!redrive.nullifiers.is_empty() && redrive.activity_id == entry.id)
                        .then_some(owner)
                })
                .chain(undecided_tips_of(entry.id))
                .collect();
            // The clear comes before the save, or the redrive is never
            // retired: a failed clear skips only this entry, for the next
            // pass to retry.
            if let Err(e) = owners
                .into_iter()
                .try_for_each(|owner| store.clear_redrive(owner, &entry.id))
            {
                tracing::warn!(error = %e, "Retiring a derived entry's redrive failed; retried next pass");
                unsaved = true;
                continue;
            }
            store
                .save_activity(*id, &entry)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            changeset.record_activity_entry(*id, entry);
        }
        for (entry_id, height) in confirmations {
            let stored = store
                .get_activity_by_entry_id(*id, &entry_id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            if unretired_debits.contains(&entry_id)
                || stored.as_ref().is_some_and(|stored| {
                    stored
                        .note_cmxs
                        .iter()
                        .any(|cmx| unretired_outputs.contains(cmx))
                })
            {
                unsaved = true;
                continue;
            }
            // Whatever the row says already: a row confirmed another way must not
            // leave its tip reading as possibly paid.
            if let Err(e) = undecided_tips_of(entry_id)
                .try_for_each(|owner| store.clear_redrive(owner, &entry_id))
            {
                tracing::warn!(error = %e, "Settling a confirmed tip's recipient failed; retried next pass");
                unsaved = true;
                continue;
            }
            let Some(stored) = stored else { continue };
            // Chain evidence can upgrade a failed live row and supply its missing height.
            // A scan-derived row a pass dated by its sighting (`FirstSeen`) already took its
            // batch's height when it was created, so it is not upgraded here.
            // Never stamp an undated scan-derived row (`created_at_ms == 0`) with the scan tip: its
            // actual inclusion height is unknown.
            let is_scan_derived = stored.created_at_ms == 0;
            let needs_upgrade = stored.status == ShieldedActivityStatus::Pending
                || (stored.block_height.is_none() && !is_scan_derived);
            if !needs_upgrade {
                continue;
            }
            let upgraded = with_status(&stored, ShieldedActivityStatus::Confirmed, Some(height));
            let owners: Vec<SubwalletId> = store
                .pending_redrives_for_wallet(id.wallet_id)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?
                .into_iter()
                .filter_map(|(owner, redrive)| {
                    (!redrive.nullifiers.is_empty() && redrive.activity_id == entry_id)
                        .then_some(owner)
                })
                .collect();
            if let Err(e) = owners
                .into_iter()
                .try_for_each(|owner| store.clear_redrive(owner, &entry_id))
            {
                tracing::warn!(error = %e, "Retiring a confirmed entry's redrive failed; retried next pass");
                unsaved = true;
                continue;
            }
            store
                .save_activity(*id, &upgraded)
                .map_err(|e| PlatformWalletError::ShieldedStoreError(e.to_string()))?;
            changeset.record_activity_entry(*id, upgraded);
        }
        Ok(if raced {
            SubwalletDerivation::Raced
        } else if unsaved {
            SubwalletDerivation::Unsaved
        } else {
            SubwalletDerivation::Saved
        })
    }

    /// The end of a completed scan: derive each account's activity from it, dated by `first_seen`
    /// ([`Self::derive_activity_into_changeset`]), then fail the pending note spends nothing
    /// resolves ([`Self::fail_unresolvable_pending_spends`]), in every account whose derived rows
    /// were all saved. One account's failed, raced or partly saved derivation skips only that
    /// account, and keeps its sightings for the next pass. `epoch` is the pass's watch: an account
    /// purged or re-keyed since gets no Failed row from it.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::wallet::shielded) async fn settle_activity(
        &self,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        first_seen: &BTreeMap<SubwalletId, Vec<FirstSeen>>,
        received_memos: &BTreeMap<SubwalletId, BTreeMap<[u8; 32], Vec<u8>>>,
        changeset: &mut ShieldedChangeSet,
        covered_height: Option<u64>,
        cancel: &CancellationToken,
    ) {
        let saved = self
            .derive_activity_into_changeset(subwallets, first_seen, received_memos, changeset)
            .await;
        self.forget_sightings(|id| saved.contains(id));
        if !cancel.is_cancelled() {
            let derived: Vec<_> = subwallets
                .iter()
                .filter(|(id, _)| saved.contains(id))
                .cloned()
                .collect();
            self.fail_unresolvable_pending_spends(epoch, &derived, covered_height)
                .await;
        }
    }

    /// Fail every live Pending note-spend row of `subwallets` that nothing can resolve any more,
    /// after a completed scan whose activity deriver ran for the account. Such a row has no saved
    /// record and no reserved note, the store knows every note it spent, and none of its own
    /// output cmxs was seen. Each of its notes is then unspent, so the spend never executed, or
    /// spent by another transition. Neither counts before the scan read whole every block a scan
    /// marked a note spent in: a pass whose `covered_height` (the height of a chunk that read the
    /// whole tree) reaches the store's [`ShieldedStore::spend_scan_height`]. A transition's
    /// nullifiers and outputs land in one block, so a spend that executed then shows its outputs,
    /// and the deriver confirms its row. Before that:
    ///
    /// - a spent note may be the row's own: a spend whose actions straddle chunks proved at
    ///   different heights may show its nullifier and not yet its outputs;
    /// - an unspent note may be spent already. A scan drops a landed spend's record durably as it
    ///   commits, and the host learns of the spend only at the end of that pass. After a stop in
    ///   between, the host hands back the Pending row and the unspent note, and a first scan
    ///   answered by a node behind that block sees neither the nullifier nor the outputs.
    ///
    /// Such a row stays Pending for a later pass. Notes a host hands back may also be out of date
    /// for good: a host that refused the changeset of the pass that saw the spend land, or wrote
    /// only part of it, may not be sent it again ([`Self::deliver`]), and takes a later scan position
    /// from the next pass. So a row is failed only when the commitment tree, which this store keeps
    /// itself, holds none of its outputs either ([`FileBackedShieldedStore::tree_holds_any`]). A row
    /// whose output it holds executed and stays Pending: only a restarted scan
    /// ([`Self::restart_scan`]) reads what the host lost again, and confirms it.
    ///
    /// A row that qualifies was left by a spend stopped before its record was saved, by a build
    /// that handed its row to the host before the record, or by a stop between a record's
    /// retirement and its row's flip.
    ///
    /// Only the status changes, and it reaches the host at once, not with the pass's changeset,
    /// which a superseded pass drops. It is handed to the host before any other writer gets the
    /// store: a live status write saves under the write guard and queues to the host after it, so
    /// the host takes a later status of the row after the Failed one, as the store does. A reader
    /// gets in meanwhile as long as no writer is waiting. The sweep holds `fan_out` across its
    /// deliveries, as the pass's own changeset does, and fails rows only of accounts whose state
    /// `epoch` still holds: a purge or re-key, which installs the replacement persister and drops
    /// the old account's state under `fan_out`, lands either before the sweep reads (the account
    /// is skipped) or after its last delivery (the old account's row reaches the old persister).
    ///
    /// Skipped: a wallet with a damaged record not loaded (it may be that row's), a token pool
    /// spend (its token note sweep settles it), a row with no spent note (a shield or
    /// ShieldFromIdentity, never a note spend), and a scan-derived row (never Pending).
    async fn fail_unresolvable_pending_spends(
        &self,
        epoch: &EpochWatch<'_>,
        subwallets: &[(SubwalletId, AccountViewingKeys)],
        covered_height: Option<u64>,
    ) {
        let delivery = self.pass_delivery(epoch).await;
        self.redeliver_failed_rows(&delivery).await;
        for (id, _) in subwallets {
            if !delivery.holds(id) {
                continue;
            }
            self.fail_unresolvable_rows(&delivery, *id, covered_height)
                .await;
        }
    }

    /// Fail, save and hand to the host each row of `id` [`Self::fail_unresolvable_pending_spends`]
    /// fails. Reads the account's notes only when a row could qualify and the scan reached far
    /// enough to judge it, and the commitment tree only for a row nothing else keeps, once.
    async fn fail_unresolvable_rows(
        &self,
        delivery: &PassDelivery<'_, '_>,
        id: SubwalletId,
        covered_height: Option<u64>,
    ) {
        let mut store = self.store.write().await;
        if store.has_unloaded_note_spends(id.wallet_id) {
            return;
        }
        let read = (|| {
            let recorded: HashSet<[u8; 32]> = store
                .pending_redrives_for_wallet(id.wallet_id)?
                .into_iter()
                .map(|(_, record)| record.activity_id)
                .collect();
            let executed = self
                .executed_pending_rows
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let candidates: Vec<_> = store
                .get_activity(id, 0, usize::MAX)?
                .into_iter()
                .filter(|row| {
                    row.status == ShieldedActivityStatus::Pending
                        && row.created_at_ms != 0
                        && !row.spent_nullifiers.is_empty()
                        && !is_token_pool_spend(&row.kind)
                        && !recorded.contains(&row.id)
                        && !executed.contains(&row.id)
                })
                .collect();
            drop(executed);
            if candidates.is_empty() {
                return Ok::<_, PlatformWalletError>(None);
            }
            let spend_height = store.spend_scan_height()?;
            if covered_height.unwrap_or(0) < spend_height {
                tracing::debug!(
                    account = id.account_index,
                    ?covered_height,
                    spend_height,
                    "unresolvable pending spends: this scan did not reach the last block a note \
                     was seen spent in; none is failed"
                );
                return Ok(None);
            }
            let free: HashSet<[u8; 32]> = store
                .get_unspent_notes(id)?
                .into_iter()
                .map(|note| note.nullifier)
                .collect();
            let notes = store.get_all_notes(id)?;
            let spent: BTreeMap<[u8; 32], bool> = notes
                .iter()
                .map(|note| (note.nullifier, note.is_spent))
                .collect();
            let seen: HashSet<[u8; 32]> = notes
                .iter()
                .map(|note| note.cmx)
                .chain(
                    store
                        .get_outgoing_notes(id)?
                        .into_iter()
                        .map(|note| note.cmx),
                )
                .collect();
            Ok(Some((candidates, spend_height, free, spent, seen)))
        })();
        let (candidates, spend_height, free, spent, seen) = match read {
            Ok(Some(read)) => read,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(
                    account = id.account_index,
                    error = %e,
                    "unresolvable pending spends: the store was not read; none is failed"
                );
                return;
            }
        };
        // A note the store does not know, or one a spend holds, may still be this row's.
        let settled = |nullifier: &[u8; 32]| match spent.get(nullifier) {
            Some(true) => spend_height > 0,
            Some(false) => free.contains(nullifier),
            None => false,
        };
        let mut failed_rows = Vec::new();
        for row in candidates {
            if !row.spent_nullifiers.iter().all(settled)
                || row.note_cmxs.iter().any(|cmx| seen.contains(cmx))
            {
                continue;
            }
            match store.tree_holds_any(&row.note_cmxs) {
                Ok(false) => {}
                Ok(true) => {
                    tracing::warn!(
                        account = id.account_index,
                        entry_id = %hex::encode(row.id),
                        "a pending spend executed, but the host lost what the scan found of it; \
                         its row stays pending until the scan is restarted"
                    );
                    self.executed_pending_rows
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(row.id);
                    continue;
                }
                Err(e) => {
                    tracing::warn!(
                        entry_id = %hex::encode(row.id),
                        error = %e,
                        "unresolvable pending spend: the scanned outputs were not read; it stays \
                         pending and the next pass retries"
                    );
                    continue;
                }
            }
            let failed = with_status(&row, ShieldedActivityStatus::Failed, None);
            if let Err(e) = store.save_activity(id, &failed) {
                tracing::warn!(
                    entry_id = %hex::encode(row.id),
                    error = %e,
                    "unresolvable pending spend: the failed row was not saved; it stays \
                     pending and the next pass retries"
                );
                continue;
            }
            tracing::info!(
                account = id.account_index,
                entry_id = %hex::encode(row.id),
                "a pending spend with no record, no held note and no output seen is failed"
            );
            failed_rows.push(failed);
        }
        let _store = store.downgrade();
        for failed in failed_rows {
            let entry_id = failed.id;
            if !Self::deliver_failed_row(delivery, id, failed) {
                self.undelivered_failed_rows
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert((id, entry_id));
            }
        }
    }

    /// The one way a sync pass step hands what it judged to a host persister: holds `fan_out`, so
    /// no purge, re-key or rewind lands until the step's last delivery, and gives a persister
    /// only for an account whose state `judged` (the watch the step's data was read under)
    /// still holds.
    async fn pass_delivery<'a, 'e>(&'a self, judged: &'a EpochWatch<'e>) -> PassDelivery<'a, 'e> {
        let fan_out = self.fan_out.lock().await;
        let persisters = self.persisters.read().await;
        PassDelivery {
            _fan_out: fan_out,
            persisters,
            judged,
        }
    }

    /// Drop the redelivery of every failed row of a purged or re-keyed account: what the store
    /// keeps of it is the old key's, and the replacement persister must not receive it. Runs
    /// under `fan_out`, with the purge.
    fn forget_undelivered_failed_rows(&self, purged: impl Fn(&SubwalletId) -> bool) {
        self.undelivered_failed_rows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _)| !purged(id));
    }

    /// Send again each failed row whose Failed status the host refused, while the store still
    /// holds it Failed.
    async fn redeliver_failed_rows(&self, delivery: &PassDelivery<'_, '_>) {
        // The store is read before the queue is taken, so no await sits between taking the
        // queue and putting back what is not sent: a dropped pass loses none of it.
        let store = self.store.read().await;
        let undelivered = std::mem::take(
            &mut *self
                .undelivered_failed_rows
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        if undelivered.is_empty() {
            return;
        }
        for (id, entry_id) in undelivered {
            // A rewound scan (a purge drops the entry) is not this pass's to deliver: kept for
            // the next pass's watch.
            if !delivery.holds(&id) {
                self.undelivered_failed_rows
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert((id, entry_id));
                continue;
            }
            let row = match store.get_activity_by_entry_id(id, &entry_id) {
                Ok(Some(row)) if row.status == ShieldedActivityStatus::Failed => row,
                Ok(_) => continue,
                Err(e) => {
                    tracing::warn!(
                        entry_id = %hex::encode(entry_id),
                        error = %e,
                        "a failed row the host refused was not read; sent again next pass"
                    );
                    self.undelivered_failed_rows
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert((id, entry_id));
                    continue;
                }
            };
            if !Self::deliver_failed_row(delivery, id, row) {
                self.undelivered_failed_rows
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert((id, entry_id));
            }
        }
    }

    /// Hand a failed row to its wallet's persister. False when the persister refused it; a
    /// wallet with no persister has no host left to tell.
    fn deliver_failed_row(
        delivery: &PassDelivery<'_, '_>,
        id: SubwalletId,
        row: super::activity::ShieldedActivityEntry,
    ) -> bool {
        let Some(persister) = delivery.persister(&id) else {
            return true;
        };
        let entry_id = row.id;
        let full = PlatformWalletChangeSet {
            shielded: Some(changeset_for_entry(id, row)),
            ..Default::default()
        };
        match persister.store(full) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(
                    entry_id = %hex::encode(entry_id),
                    error = %e,
                    "the host refused a failed pending spend row; it is sent again next pass"
                );
                false
            }
        }
    }

    async fn cooldown_skip_summary(&self) -> ShieldedSyncPassSummary {
        use super::sync::{ShieldedSyncSummary, SyncNotesResult};

        let registered_wallet_ids: Vec<WalletId> = {
            let accounts = self.accounts.read().await;
            let mut ids: Vec<WalletId> = accounts.keys().map(|id| id.wallet_id).collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };

        let mut summary = ShieldedSyncPassSummary::default();
        for wallet_id in registered_wallet_ids {
            summary.wallet_results.insert(
                wallet_id,
                WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                    notes_result: SyncNotesResult::default(),
                    newly_spent_per_account: BTreeMap::new(),
                    balances: BTreeMap::new(),
                    is_cooldown_skip: true,
                }),
            );
        }
        summary.sync_unix_seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        summary
    }
}

fn build_per_wallet_summary(
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    notes: &MultiSyncNotesResult,
    newly_spent_per_sub: &BTreeMap<SubwalletId, usize>,
    balances_per_sub: &BTreeMap<SubwalletId, u64>,
) -> ShieldedSyncPassSummary {
    use super::sync::{ShieldedSyncSummary, SyncNotesResult};

    let mut wallet_ids: Vec<WalletId> = subwallets.iter().map(|(id, _)| id.wallet_id).collect();
    wallet_ids.sort_unstable();
    wallet_ids.dedup();

    let mut summary = ShieldedSyncPassSummary::default();
    for wallet_id in wallet_ids {
        let new_notes_per_account: BTreeMap<u32, usize> = notes
            .per_subwallet_new_notes
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &c)| (id.account_index, c))
            .collect();
        let newly_spent_per_account: BTreeMap<u32, usize> = newly_spent_per_sub
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &c)| (id.account_index, c))
            .collect();
        let balances: BTreeMap<u32, u64> = balances_per_sub
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .map(|(id, &v)| (id.account_index, v))
            .collect();

        summary.wallet_results.insert(
            wallet_id,
            WalletShieldedOutcome::Ok(ShieldedSyncSummary {
                notes_result: SyncNotesResult {
                    new_notes_per_account,
                    total_scanned: notes.total_scanned,
                },
                newly_spent_per_account,
                balances,
                is_cooldown_skip: false,
            }),
        );
    }
    summary
}

/// The evidence a sync pass has that an anchor was pruned: Platform's recorded anchor set
/// `recorded`, proved at `height` (H) and read before the pass's note scan, the height that scan
/// covers (`scan_covered_height`, `MultiSyncNotesResult::covered_height`), and, for records that
/// carry no anchor height, what bounds the trees their anchors came from (`heightless`). The one
/// rule the note release ([`NetworkShieldedCoordinator::release_stranded_spends`]) and the private
/// payment expiry ([`NetworkShieldedCoordinator::discharge_expired_private_payments`]) judge an
/// anchor by.
#[derive(Clone, Copy)]
pub(crate) struct PrunedAnchorEvidence<'a> {
    pub(crate) recorded: &'a HashSet<[u8; 32]>,
    pub(crate) height: u64,
    pub(crate) scan_covered_height: Option<u64>,
    /// `None` when the pass gathered none: a record without an anchor height is then never proven
    /// pruned, unless a set is seen holding its anchor ([`ShieldedStore::note_anchor_recorded`]).
    pub(crate) heightless: Option<&'a HeightlessAnchorEvidence>,
}

impl PrunedAnchorEvidence<'_> {
    /// Whether a spend built on `anchor`, which was in Platform's recorded
    /// set at `anchor_height`, is proven unable to execute above H, with all
    /// it could have done at or below H seen by the note scan:
    ///
    /// 1. the anchor was recorded at or below H: `anchor_height` is known and
    ///    at or below H, or, for one not known, the pool is proved to have
    ///    reached the tree the anchor is a root of at or below H
    ///    ([`HeightlessAnchorEvidence::recorded_by`]). Then the set at H holds
    ///    the anchor unless it was pruned, and the set lacks it: a pruned root
    ///    never re-enters the set, so the spend cannot execute above H. An
    ///    anchor read above H, or at an unknown height without that proof,
    ///    may simply be newer than the set.
    /// 2. the scan covers H: a spend that executed at or below H spent its
    ///    nullifiers where the scan replayed them.
    pub(crate) fn proves_pruned(&self, anchor: &[u8; 32], anchor_height: Option<u64>) -> bool {
        let recorded_by_the_set = match anchor_height {
            Some(read) => read <= self.height,
            None => self
                .heightless
                .is_some_and(|heightless| heightless.recorded_by(anchor, self.height)),
        };
        recorded_by_the_set
            && !self.recorded.contains(anchor)
            && self
                .scan_covered_height
                .is_some_and(|covered| covered >= self.height)
    }
}

/// What shows that an anchor a record names without its height was recorded
/// by a given height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeightlessAnchorEvidence {
    pub(crate) tree_bound: u64,
    pub(crate) pool_leaves: u64,
    pub(crate) pool_height: u64,
    pub(crate) anchor_floors: BTreeMap<[u8; 32], u64>,
}

impl HeightlessAnchorEvidence {
    pub(crate) fn recorded_by(&self, anchor: &[u8; 32], height: u64) -> bool {
        let floor = self.anchor_floors.get(anchor).copied().unwrap_or(0);
        self.pool_height <= height && self.pool_leaves >= self.tree_bound.max(floor)
    }
}

pub(crate) fn heightless_tree_bounds<S: ShieldedStore>(
    store: &S,
    stale: &[(SubwalletId, StalePendingSpend)],
    journal: &[(WalletId, PrivatePaymentRecord)],
) -> Option<(u64, BTreeMap<[u8; 32], u64>)> {
    let heightless = stale
        .iter()
        .any(|(_, (_, _, _, anchor_height))| anchor_height.is_none())
        || journal
            .iter()
            .any(|(_, record)| record.anchor_height.is_none());
    if !heightless {
        return None;
    }
    let tree_bound = store.legacy_anchor_tree_bound()?;
    Some((tree_bound, heightless_anchor_floors(store, stale, journal)))
}

fn heightless_anchor_floors<S: ShieldedStore>(
    store: &S,
    stale: &[(SubwalletId, StalePendingSpend)],
    journal: &[(WalletId, PrivatePaymentRecord)],
) -> BTreeMap<[u8; 32], u64> {
    let spends = stale
        .iter()
        .filter(|(_, (_, _, _, anchor_height))| anchor_height.is_none())
        .map(|(id, (nullifier, anchor, _, _))| (*id, *anchor, std::slice::from_ref(nullifier)))
        .chain(
            journal
                .iter()
                .filter(|(_, record)| record.anchor_height.is_none())
                .map(|(wallet_id, record)| {
                    (
                        SubwalletId::new(*wallet_id, record.account_index),
                        record.anchor,
                        record.nullifiers.as_slice(),
                    )
                }),
        );
    let mut positions: BTreeMap<SubwalletId, BTreeMap<[u8; 32], u64>> = BTreeMap::new();
    let mut floors: BTreeMap<[u8; 32], u64> = BTreeMap::new();
    for (id, anchor, nullifiers) in spends {
        let notes = positions
            .entry(id)
            .or_insert_with(|| match store.get_all_notes(id) {
                Ok(notes) => notes
                    .into_iter()
                    .map(|note| (note.nullifier, note.position))
                    .collect(),
                Err(error) => {
                    tracing::warn!(
                        wallet_id = %hex::encode(id.wallet_id),
                        account = id.account_index,
                        %error,
                        "shielded reservation release: the notes do not read; they raise no tree \
                         floor for anchors without a height"
                    );
                    BTreeMap::new()
                }
            });
        for position in nullifiers
            .iter()
            .filter_map(|nullifier| notes.get(nullifier))
        {
            let floor = floors.entry(anchor).or_insert(0);
            *floor = (*floor).max(position.saturating_add(1));
        }
    }
    floors
}

/// What [`NetworkShieldedCoordinator::pass_delivery`] hands a sync pass step: `fan_out` held,
/// the persisters, and the watch the step judged under.
struct PassDelivery<'a, 'e> {
    _fan_out: tokio::sync::MutexGuard<'a, ()>,
    persisters: RwLockReadGuard<'a, BTreeMap<WalletId, WalletPersister>>,
    judged: &'a EpochWatch<'e>,
}

impl PassDelivery<'_, '_> {
    /// Whether the account's state is still the one the step judged.
    fn holds(&self, id: &SubwalletId) -> bool {
        self.judged.state_kept(id)
    }

    /// The account's persister, only while [`Self::holds`].
    fn persister(&self, id: &SubwalletId) -> Option<&WalletPersister> {
        self.holds(id)
            .then(|| self.persisters.get(&id.wallet_id))
            .flatten()
    }
}

/// What a sync pass reads before its note scan, for the steps after it that may act only on
/// evidence from before the scan ([`NetworkShieldedCoordinator::prefetch_stranded_release`]).
struct PreScanEvidence<'e> {
    /// The watch `stale` and `journal` were read under: what they judge is delivered only for
    /// accounts it still holds, even after the pass retakes its own watch.
    judged: EpochWatch<'e>,
    stale: Vec<(SubwalletId, StalePendingSpend)>,
    journal: Vec<(WalletId, PrivatePaymentRecord)>,
    recorded: HashSet<[u8; 32]>,
    recorded_height: u64,
    heightless: Option<HeightlessAnchorEvidence>,
}

pub(crate) fn private_payment_journal_snapshot<S: ShieldedStore>(
    store: &S,
    wallet_ids: impl IntoIterator<Item = WalletId>,
) -> Vec<(WalletId, PrivatePaymentRecord)> {
    let wallets: std::collections::BTreeSet<WalletId> = wallet_ids.into_iter().collect();
    let mut journal = Vec::new();
    for wallet_id in wallets {
        match store.private_payment_journal(wallet_id) {
            Ok(records) => journal.extend(records.into_iter().map(|record| (wallet_id, record))),
            Err(error) => tracing::warn!(
                wallet_id = %hex::encode(wallet_id),
                %error,
                "private payment expiry: the journal does not read; no payment of the wallet \
                 is a candidate this pass"
            ),
        }
    }
    journal
}

fn unchanged<S: ShieldedStore>(
    store: &S,
    wallet_id: WalletId,
    record: &PrivatePaymentRecord,
) -> bool {
    store
        .private_payment_journal(wallet_id)
        .is_ok_and(|records| records.contains(record))
}

#[cfg(test)]
mod tests;
