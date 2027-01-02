//! Asset lock lifecycle manager.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dashcore::OutPoint;
use tokio::sync::Notify;
#[cfg(test)]
use tokio::sync::RwLock;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::changeset::{AssetLockChangeSet, PlatformWalletChangeSet};
use crate::changeset::{DurableCursors, Merge};
use crate::wallet::core::CoreWallet;
#[cfg(test)]
use crate::wallet::core::WalletGeneration;
use crate::wallet::persister::WalletPersister;
#[cfg(test)]
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::platform_wallet::WalletId;

use super::catch_up::InterruptedLocks;
use super::sync::locate::{MinedHeightLocator, NoMinedHeightLocator};
use super::tracked::TrackedAssetLock;
#[cfg(test)]
use key_wallet_manager::WalletManager;

/// Manages the full asset lock lifecycle: build, broadcast, proof, and tracking.
pub struct AssetLockManager<B: TransactionBroadcaster + ?Sized> {
    pub(in crate::wallet) core: Arc<CoreWallet<B>>,
    pub(super) lock_notify: Arc<Notify>,
    pub(in crate::wallet) persister: WalletPersister,
    pub(super) mined_height_locator: Arc<dyn MinedHeightLocator>,
    pub(super) operations: Arc<AssetLockOperations>,
    /// What the host holds of each wallet's scan position. Taken before the wallet manager's lock.
    pub(in crate::wallet) durable_cursors: DurableCursors,
}

#[derive(Default)]
pub(super) struct AssetLockOperations {
    /// Serialize funding index allocation through pool persistence. Reordered snapshots could
    /// reuse an exported voucher key after restart. Take before the manager lock; release before
    /// broadcast or proof waits.
    pub(super) build_persist_serial: Arc<tokio::sync::Mutex<()>>,
    /// Serializes recipient assignments
    /// ([`assign_identity_top_up_recipient`](AssetLockManager::assign_identity_top_up_recipient))
    /// from the check through the backend's assignment and the in-memory
    /// publication, so two assignments of one lock cannot interleave their
    /// publications. Taken after the generation's lifecycle gate and never
    /// while holding the wallet manager's lock.
    pub(super) recipient_assignment_serial: tokio::sync::Mutex<()>,
    pub(super) resume_dispatch_claims: std::sync::Mutex<BTreeMap<OutPoint, usize>>,
    /// Locks whose refund is proved and not stored yet, see
    /// [`AssetLockManager::record_asset_lock_refund`].
    pub(super) refunds_awaiting_storage: std::sync::Mutex<BTreeSet<OutPoint>>,
    /// Unfinished locks the user agreed to pay beside, see
    /// [`IdentityWallet::acknowledge_unfinished_lock`](crate::IdentityWallet::acknowledge_unfinished_lock).
    /// In memory only: a wallet loaded again asks again.
    pub(super) acknowledged_locks: std::sync::Mutex<BTreeSet<OutPoint>>,
    /// Locks a refusal has named since they were built: the ones the user can agree to pay beside.
    /// In memory only, as the agreement is.
    pub(super) refused_beside: std::sync::Mutex<BTreeSet<OutPoint>>,
    /// Locks a node reported used when this wallet submitted them, without a proof. Their rows are
    /// [`RecoveredFromChain`](super::AssetLockStatus::RecoveredFromChain) since, as those of locks
    /// rebuilt from the chain are, and nothing stored tells the two apart. In memory only.
    pub(super) reported_used: std::sync::Mutex<BTreeSet<OutPoint>>,
    /// Those of [`Self::reported_used`] whose report is stored, so that the resume told the user of
    /// it, and that no proof contradicted since. In memory only.
    pub(super) told_used: std::sync::Mutex<BTreeSet<OutPoint>>,
    pub(super) drain_operations:
        Arc<std::sync::Mutex<BTreeMap<[u8; 16], Arc<super::AssetLockOperationContext>>>>,
    /// Outpoints whose resume gave up on the broadcast transport and now has a readiness-deferred
    /// retry in flight — see [`AssetLockManager::resume_when_transport_ready`]. Membership is what
    /// keeps a lock the host resumes repeatedly (launch, foreground, reconnect) from stacking up
    /// one retry per attempt: a second deferral while the first is still waiting is a no-op. Held
    /// only for set arithmetic, never across an await.
    pub(super) deferred_resumes: Arc<std::sync::Mutex<BTreeSet<OutPoint>>>,
    /// The locks this wallet was loaded with that still need a proof, for the catch-up loop.
    pub(super) interrupted_locks: InterruptedLocks,
    #[cfg(test)]
    pub(super) build_serial_gate: std::sync::atomic::AtomicUsize,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) fn for_core(
        core: Arc<CoreWallet<B>>,
        lock_notify: Arc<Notify>,
        persister: WalletPersister,
    ) -> Self {
        Self {
            core,
            lock_notify,
            persister,
            operations: Arc::default(),
            durable_cursors: DurableCursors::default(),
            mined_height_locator: Arc::new(NoMinedHeightLocator),
        }
    }

    #[cfg(test)]
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        lock_notify: Arc<Notify>,
        broadcaster: Arc<B>,
        persister: WalletPersister,
        generation: Arc<WalletGeneration>,
    ) -> Self {
        let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, generation);
        Self::for_core(Arc::new(core), lock_notify, persister)
    }

    pub(crate) fn with_mined_height_locator(
        mut self,
        locator: Arc<dyn MinedHeightLocator>,
    ) -> Self {
        self.mined_height_locator = locator;
        self
    }

    /// Shares `durable_cursors` with the adapter that stores scan advances.
    pub(crate) fn with_durable_cursors(mut self, durable_cursors: DurableCursors) -> Self {
        self.durable_cursors = durable_cursors;
        self
    }

    pub(super) fn shared_handle(&self) -> Self {
        Self {
            core: Arc::clone(&self.core),
            lock_notify: Arc::clone(&self.lock_notify),
            persister: self.persister.clone(),
            operations: Arc::clone(&self.operations),
            durable_cursors: Arc::clone(&self.durable_cursors),
            mined_height_locator: Arc::clone(&self.mined_height_locator),
        }
    }

    pub(crate) fn queue_asset_lock_changeset(&self, cs: AssetLockChangeSet) {
        self.queue_changeset(PlatformWalletChangeSet {
            asset_locks: Some(cs),
            ..Default::default()
        });
    }

    pub(super) fn queue_changeset(&self, changes: PlatformWalletChangeSet) {
        if changes.is_empty() {
            return;
        }
        if let Err(e) = self.persister.store_or_owe(changes) {
            tracing::error!(
                error = %e,
                "AssetLockManager: failed to store changeset"
            );
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Wallet id this manager operates on. Exposed so FFI callers that build a
    /// `MnemonicResolverCoreSigner` (or similar) on demand can thread the wallet id through to the
    /// resolver callback without reaching into private fields.
    pub fn wallet_id(&self) -> WalletId {
        self.core.wallet_id
    }

    /// Network the SDK was constructed with. Same rationale as [`Self::wallet_id`] — needed by FFI
    /// callers that build a `key_wallet::signer::Signer` per call.
    pub fn network(&self) -> dashcore::Network {
        self.core.sdk.network
    }

    /// List all tracked asset locks (blocking version for UI / synchronous contexts).
    ///
    /// Uses `tokio::sync::RwLock::blocking_read` — must NOT be called from
    /// within a tokio async context.
    pub fn list_tracked_locks_blocking(&self) -> Vec<TrackedAssetLock> {
        self.core
            .ledger()
            .blocking_read()
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    /// List all tracked asset locks (async version).
    pub async fn list_tracked_locks(&self) -> Vec<TrackedAssetLock> {
        self.core
            .read_info()
            .await
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_lock_amount(&self, out_point: &OutPoint) -> Option<u64> {
        self.core
            .read_info()
            .await
            .ok()?
            .tracked_asset_locks
            .get(out_point)
            .map(|lock| lock.amount)
    }
}

impl<B: TransactionBroadcaster + ?Sized> std::fmt::Debug for AssetLockManager<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetLockManager")
            .field("network", &self.core.sdk.network)
            .finish()
    }
}
