//! Asset lock lifecycle manager.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dashcore::OutPoint;
use tokio::sync::Notify;
#[cfg(test)]
use tokio::sync::RwLock;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::changeset::AssetLockChangeSet;
use crate::wallet::core::CoreWallet;
use crate::wallet::persister::WalletPersister;
#[cfg(test)]
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::platform_wallet::WalletId;

use super::sync::locate::{MinedHeightLocator, NoMinedHeightLocator};
use super::tracked::TrackedAssetLock;
#[cfg(test)]
use key_wallet_manager::WalletManager;

pub(crate) const DEFAULT_FEE_PER_KB: u64 = 1000;

/// Manages the full asset lock lifecycle: build, broadcast, proof, and tracking.
pub struct AssetLockManager<B: TransactionBroadcaster + ?Sized> {
    pub(in crate::wallet) core: Arc<CoreWallet<B>>,
    pub(super) lock_notify: Arc<Notify>,
    /// Per-wallet persistence handle. Cloned from the parent
    /// `PlatformWallet` at construction so asset lock mutations can
    /// queue their own `AssetLockChangeSet`s into the changeset flush
    /// boundary without round-tripping through the parent wallet.
    pub(in crate::wallet) persister: WalletPersister,
    pub(super) mined_height_locator: Arc<dyn MinedHeightLocator>,
    pub(super) operations: Arc<AssetLockOperations>,
}

#[derive(Default)]
pub(super) struct AssetLockOperations {
    /// Serializes the funding-index-critical section of
    /// [`AssetLockManager::broadcast_funded_asset_lock`] —
    /// build (index allocation + in-memory mark-used) through the address-pool
    /// persist/flush. Without it, two concurrent builds can interleave so that
    /// the FIRST build's pool snapshot (collected before the second build
    /// marked its index) is persisted LAST, rolling the durable snapshot back
    /// to a state where the second index reads unused — after a restart the
    /// next invitation re-selects that index and re-exports the same bearer
    /// voucher key. A dedicated mutex (never held while awaiting
    /// `wallet_manager`'s lock from outside this section, and never acquired
    /// by code that already holds it) avoids the self-deadlock a
    /// `wallet_manager.write()` guard would cause across the build→persist
    /// span. Deliberately NOT held across the broadcast/proof-wait — only the
    /// snapshot ordering needs serialization.
    pub(super) build_persist_serial: tokio::sync::Mutex<()>,
    /// Outpoints whose `Built` row is excluded from rejected-build cleanup,
    /// counted so concurrent resumes of the same lock each hold their own
    /// claim. A live resume releases its claim on pre-dispatch exit. Once a
    /// send may have had side effects or local finality has been observed,
    /// cancellation leaves the claim sticky until the row advances beyond
    /// `Built`.
    pub(super) resume_dispatch_claims: std::sync::Mutex<BTreeMap<OutPoint, usize>>,
    pub(super) drain_operations:
        Arc<std::sync::Mutex<BTreeMap<[u8; 16], Arc<super::AssetLockOperationContext>>>>,
    /// Outpoints whose resume gave up on the broadcast transport and now has
    /// a readiness-deferred retry in flight — see
    /// [`AssetLockManager::resume_when_transport_ready`].
    /// Membership is what keeps a lock the host resumes repeatedly (launch,
    /// foreground, reconnect) from stacking up one retry per attempt: a
    /// second deferral while the first is still waiting is a no-op. Held
    /// only for set arithmetic, never across an await.
    pub(super) deferred_resumes: Arc<std::sync::Mutex<BTreeSet<OutPoint>>>,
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
    ) -> Self {
        let generation = wallet_manager
            .try_read()
            .expect("test wallet manager unlocked during setup")
            .get_wallet_info(&wallet_id)
            .map(|info| Arc::clone(&info.generation))
            .unwrap_or_default();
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

    pub(super) fn shared_handle(&self) -> Self {
        Self {
            core: Arc::clone(&self.core),
            lock_notify: Arc::clone(&self.lock_notify),
            persister: self.persister.clone(),
            operations: Arc::clone(&self.operations),
            mined_height_locator: Arc::clone(&self.mined_height_locator),
        }
    }

    pub(crate) fn queue_asset_lock_changeset(&self, cs: AssetLockChangeSet) {
        if <AssetLockChangeSet as crate::changeset::Merge>::is_empty(&cs) {
            return;
        }
        if let Err(e) = self
            .persister
            .store(crate::changeset::PlatformWalletChangeSet {
                asset_locks: Some(cs),
                ..Default::default()
            })
        {
            tracing::error!(
                error = %e,
                "AssetLockManager: failed to queue changeset for persistence"
            );
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Wallet id this manager operates on. Exposed so FFI callers that
    /// build a `MnemonicResolverCoreSigner` (or similar) on demand can
    /// thread the wallet id through to the resolver callback without
    /// reaching into private fields.
    pub fn wallet_id(&self) -> WalletId {
        self.core.wallet_id
    }

    /// Network the SDK was constructed with. Same rationale as
    /// [`Self::wallet_id`] — needed by FFI callers that build a
    /// `key_wallet::signer::Signer` per call.
    pub fn network(&self) -> dashcore::Network {
        self.core.sdk.network
    }

    /// List all tracked asset locks (blocking version for UI / synchronous contexts).
    ///
    /// Uses `tokio::sync::RwLock::blocking_read` — must NOT be called from
    /// within a tokio async context.
    pub fn list_tracked_locks_blocking(&self) -> Vec<TrackedAssetLock> {
        let wm = self.core.wallet_manager.blocking_read();
        wm.get_wallet_info(&self.core.wallet_id)
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    /// List all tracked asset locks (async version).
    pub async fn list_tracked_locks(&self) -> Vec<TrackedAssetLock> {
        let wm = self.core.wallet_manager.read().await;
        wm.get_wallet_info(&self.core.wallet_id)
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }
}

impl<B: TransactionBroadcaster + ?Sized> std::fmt::Debug for AssetLockManager<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetLockManager")
            .field("network", &self.core.sdk.network)
            .finish()
    }
}
