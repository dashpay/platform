//! Asset lock lifecycle manager shared across sub-wallets via `Arc<AssetLockManager>`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};

use dashcore::{Network, OutPoint};
use key_wallet_manager::WalletManager;
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock};

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::changeset::AssetLockChangeSet;
use crate::changeset::{Merge, PlatformWalletChangeSet};
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

use super::sync::locate::{MinedHeightLocator, NoMinedHeightLocator};
use super::tracked::TrackedAssetLock;
use super::AssetLockOperationContext;

/// Manages the full asset lock lifecycle: build, broadcast, proof, and tracking.
pub struct AssetLockManager<B: TransactionBroadcaster + ?Sized> {
    pub(super) sdk: Arc<dash_sdk::Sdk>,
    pub(super) wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    pub(super) wallet_id: WalletId,
    /// Woken on InstantLock / ChainLock events by `LockNotifyHandler`.
    pub(super) lock_notify: Arc<Notify>,
    pub(super) broadcaster: Arc<B>,
    pub(super) persister: WalletPersister,
    /// Serializes build → address-pool persist so concurrent builds cannot
    /// persist an older used-index snapshot over a newer one. Never held
    /// across broadcast or proof waits.
    pub(super) build_persist_serial: Arc<AsyncMutex<()>>,
    /// Ref-counted outpoints excluded from rejected-build cleanup while a
    /// resume is in flight (or sticky after an ambiguous cancellation).
    /// Synchronized against `untrack_asset_lock` via `wallet_manager` lock.
    pub(super) resume_dispatch_claims: Arc<Mutex<BTreeMap<OutPoint, usize>>>,
    pub(super) drain_operations: Arc<Mutex<BTreeMap<[u8; 16], Arc<AssetLockOperationContext>>>>,
    /// Outpoints that already have a readiness-deferred retry task in flight.
    pub(super) deferred_resumes: Arc<Mutex<BTreeSet<OutPoint>>>,
    /// Fallback mined-height locator consulted during ChainLock waits.
    pub(super) mined_height_locator: Arc<dyn MinedHeightLocator>,
    /// Test-only occupancy gauge at the `build_persist_serial` gate.
    #[cfg(test)]
    pub(super) build_serial_gate: Arc<AtomicUsize>,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Create a new `AssetLockManager`.
    pub(crate) fn new(
        sdk: Arc<dash_sdk::Sdk>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        lock_notify: Arc<Notify>,
        broadcaster: Arc<B>,
        persister: WalletPersister,
    ) -> Self {
        Self {
            sdk,
            wallet_manager,
            wallet_id,
            lock_notify,
            broadcaster,
            persister,
            build_persist_serial: Arc::new(AsyncMutex::new(())),
            resume_dispatch_claims: Arc::new(Mutex::new(BTreeMap::new())),
            drain_operations: Arc::new(Mutex::new(BTreeMap::new())),
            deferred_resumes: Arc::new(Mutex::new(BTreeSet::new())),
            mined_height_locator: Arc::new(NoMinedHeightLocator),
            #[cfg(test)]
            build_serial_gate: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Replace the mined-height locator consulted during ChainLock waits.
    pub(crate) fn with_mined_height_locator(
        mut self,
        locator: Arc<dyn MinedHeightLocator>,
    ) -> Self {
        self.mined_height_locator = locator;
        self
    }

    /// Second handle sharing every synchronization primitive with `self`, for
    /// background tasks spawned from `&self` methods (deliberately not `Clone`).
    pub(super) fn shared_handle(&self) -> Self {
        Self {
            sdk: Arc::clone(&self.sdk),
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            lock_notify: Arc::clone(&self.lock_notify),
            broadcaster: Arc::clone(&self.broadcaster),
            persister: self.persister.clone(),
            build_persist_serial: Arc::clone(&self.build_persist_serial),
            resume_dispatch_claims: Arc::clone(&self.resume_dispatch_claims),
            drain_operations: Arc::clone(&self.drain_operations),
            deferred_resumes: Arc::clone(&self.deferred_resumes),
            mined_height_locator: Arc::clone(&self.mined_height_locator),
            #[cfg(test)]
            build_serial_gate: Arc::clone(&self.build_serial_gate),
        }
    }

    /// Queue a non-empty `AssetLockChangeSet` onto the per-wallet persister.
    pub(crate) fn queue_asset_lock_changeset(&self, cs: AssetLockChangeSet) {
        if Merge::is_empty(&cs) {
            return;
        }
        if let Err(e) = self.persister.store(PlatformWalletChangeSet {
            asset_locks: Some(cs),
            ..Default::default()
        }) {
            tracing::error!(
                error = %e,
                "AssetLockManager: failed to queue changeset for persistence"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Public read accessors
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Wallet id this manager operates on.
    pub fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    /// Network the SDK was constructed with.
    pub fn network(&self) -> Network {
        self.sdk.network
    }

    /// List all tracked asset locks (blocking; do not call from a tokio context).
    pub fn list_tracked_locks_blocking(&self) -> Vec<TrackedAssetLock> {
        let wm = self.wallet_manager.blocking_read();
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    /// List all tracked asset locks.
    pub async fn list_tracked_locks(&self) -> Vec<TrackedAssetLock> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Amount in duffs of the tracked asset lock at `out_point`.
    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_lock_amount(&self, out_point: &OutPoint) -> Option<u64> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .map(|lock| lock.amount)
    }
}

impl<B: TransactionBroadcaster + ?Sized> fmt::Debug for AssetLockManager<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssetLockManager")
            .field("network", &self.sdk.network)
            .finish()
    }
}
