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
#[cfg(test)]
use crate::wallet::core::WalletGeneration;
use crate::wallet::persister::WalletPersister;
#[cfg(test)]
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::platform_wallet::WalletId;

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
    pub(super) drain_operations:
        Arc<std::sync::Mutex<BTreeMap<[u8; 16], Arc<super::AssetLockOperationContext>>>>,
    /// Outpoints whose resume gave up on the broadcast transport and now has a readiness-deferred
    /// retry in flight — see [`AssetLockManager::resume_when_transport_ready`]. Membership is what
    /// keeps a lock the host resumes repeatedly (launch, foreground, reconnect) from stacking up
    /// one retry per attempt: a second deferral while the first is still waiting is a no-op. Held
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
        let wm = self.core.wallet_manager.blocking_read();
        self.core
            .registered_info(&wm)
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    /// List all tracked asset locks (async version).
    pub async fn list_tracked_locks(&self) -> Vec<TrackedAssetLock> {
        let wm = self.core.wallet_manager.read().await;
        self.core
            .registered_info(&wm)
            .map(|info| info.tracked_asset_locks.values().cloned().collect())
            .unwrap_or_default()
    }

    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_lock_amount(&self, out_point: &OutPoint) -> Option<u64> {
        let wm = self.core.wallet_manager.read().await;
        self.core
            .registered_info(&wm)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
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

/// A deterministic header store for cross-crate restart tests with no SPV client.
#[cfg(feature = "test-utils")]
pub mod test_support {
    use std::sync::Arc;

    use async_trait::async_trait;
    use dashcore::{BlockHash, Txid};

    use super::{AssetLockManager, MinedHeightLocator, TransactionBroadcaster};
    use crate::wallet::asset_lock::sync::locate::{HeaderLookup, Located};

    struct SingleHeader(u32, BlockHash);

    #[async_trait]
    impl MinedHeightLocator for SingleHeader {
        async fn locate(&self, _: &Txid) -> Located {
            Located::NotFound
        }

        async fn header_hash_at(&self, height: u32) -> HeaderLookup {
            if height == self.0 {
                HeaderLookup::Found(self.1)
            } else {
                HeaderLookup::Unreadable(format!("no fixture header at {height}"))
            }
        }
    }

    /// Keep the wallet's real state and persistence, substituting only the
    /// header read. A transaction lookup cannot supply a proof on its own.
    pub fn with_header<B: TransactionBroadcaster + ?Sized>(
        manager: &AssetLockManager<B>,
        height: u32,
        hash: BlockHash,
    ) -> AssetLockManager<B> {
        manager
            .shared_handle()
            .with_mined_height_locator(Arc::new(SingleHeader(height, hash)))
    }
}
