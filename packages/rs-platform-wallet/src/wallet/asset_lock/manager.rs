//! Asset lock lifecycle manager.
//!
//! Encapsulates all asset lock operations: building transactions, broadcasting,
//! waiting for proofs, and tracking lifecycle status. Shared across sub-wallets
//! via `Arc<AssetLockManager>`.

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

/// Manages the full asset lock lifecycle: build, broadcast, proof, and tracking.
///
/// Identity, platform-address and shielded operations use the same manager
/// and its registered [`CoreWallet`] to create and consume asset locks.
///
/// `B` is the concrete broadcaster type; every `broadcast()` call dispatches
/// statically instead of through a `dyn` vtable.
pub struct AssetLockManager<B: TransactionBroadcaster + ?Sized> {
    pub(in crate::wallet) core: Arc<CoreWallet<B>>,
    /// Notified on InstantLock / ChainLock events by `LockNotifyHandler`.
    /// Used by `wait_for_proof()` and `wait_for_chain_lock()`.
    pub(super) lock_notify: Arc<Notify>,
    /// Per-wallet persistence handle. Cloned from the parent
    /// `PlatformWallet` at construction so asset lock mutations can
    /// queue their own `AssetLockChangeSet`s into the changeset flush
    /// boundary without round-tripping through the parent wallet.
    ///
    /// Invariant: no mutation drops its `AssetLockChangeSet` — every
    /// emitted changeset goes straight to `queue_asset_lock_changeset`,
    /// which stores it through this handle.
    pub(in crate::wallet) persister: WalletPersister,
    /// Finds the block a funding transaction was mined in when its wallet
    /// record carries no height, so the ChainLock-proof wait can resolve
    /// without a record promotion. Defaults to a locator that knows nothing;
    /// [`PlatformWallet::new`](crate::wallet::PlatformWallet) installs the
    /// DAPI + SPV one.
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
    ///
    /// Shared so an [`AssetLockManager::shared_handle`] sees the
    /// same gate.
    pub(super) build_persist_serial: tokio::sync::Mutex<()>,
    /// Outpoints whose `Built` row is excluded from rejected-build cleanup,
    /// counted so concurrent resumes of the same lock each hold their own
    /// claim. A live resume releases its claim on pre-dispatch exit. Once a
    /// send may have had side effects or local finality has been observed,
    /// cancellation leaves the claim sticky until the row advances beyond
    /// `Built`.
    ///
    /// The claim is what keeps a parked resume from broadcasting a
    /// transaction whose inputs the rejection cleanup has already released.
    /// A resume snapshots the row, then waits for the broadcast transport,
    /// sends, and only then records the send by advancing the row —
    /// suspension points the whole way. The claim remains after an ambiguous
    /// cancellation in that interval. The initial build's definite
    /// pre-send rejection removes the still-`Built` row and releases both
    /// the funding reservation and the in-broadcast fence, and its
    /// removal-guard (row still `Built`) cannot see a resume that has not
    /// reached its status advance yet. So without a claim the release can
    /// land inside the resume's dispatch window, and the resume then puts
    /// the original transaction on the wire from inputs a rebuild is free
    /// to reselect. [`AssetLockManager::untrack_asset_lock`]
    /// therefore refuses the removal while a claim stands, which leaves the
    /// reservation and fence held and downgrades the build's verdict to the
    /// unknown outcome — exactly what it already reports when its guard
    /// fires on an advanced row.
    ///
    /// Atomicity comes from the wallet lock, not from this mutex: the claim
    /// is taken while the resume still holds the read guard it snapshotted
    /// the row under, and read while the cleanup holds the write guard it
    /// removes the row under. The two guards exclude each other, so either
    /// the cleanup sees the claim and keeps the row, or it removed the row
    /// before the resume could snapshot it and the resume finds nothing to
    /// resume. This mutex is only ever held for map arithmetic — never
    /// across an await.
    ///
    /// Per-manager rather than per-wallet state because a registered wallet
    /// has exactly one `AssetLockManager`, shared as `Arc<AssetLockManager>`
    /// across every sub-wallet, so a build and a resume of the same lock
    /// always meet here — the same reasoning that puts
    /// `build_persist_serial` above on the manager. A manager handle that
    /// outlives its registration keeps its own map, which claims nothing
    /// about outpoints: a re-registration allocates a fresh funding index
    /// and therefore a different funding transaction, so no build and resume
    /// of ONE outpoint can end up on two maps.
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
    /// Test-only gauge of builds currently at or past the
    /// `build_persist_serial` gate within `broadcast_funded_asset_lock`
    /// (incremented before the `lock().await`, RAII-decremented on every
    /// exit from the call). Lets the concurrency regression test
    /// synchronize on "the second build has reached the serialization
    /// gate" instead of assuming a scheduling delay — while the first
    /// build holds the lock, a gauge of 2 proves the second build cannot
    /// yet have collected its pool snapshot.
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

    /// Replace the mined-height locator the ChainLock-proof wait consults.
    pub(crate) fn with_mined_height_locator(
        mut self,
        locator: Arc<dyn MinedHeightLocator>,
    ) -> Self {
        self.mined_height_locator = locator;
        self
    }

    /// A second handle onto the SAME manager: every field is shared, so a
    /// build, a resume or a claim made through either is visible through
    /// the other. This is what a background task spawned from a `&self`
    /// method holds, since such a method has no `Arc<Self>` to clone.
    ///
    /// Deliberately not `impl Clone`: a `Clone` bound invites treating the
    /// value as copyable state, and the whole point of the manager's
    /// per-wallet mutexes and claim maps is that there is exactly one of
    /// each per registered wallet.
    pub(super) fn shared_handle(&self) -> Self {
        Self {
            core: Arc::clone(&self.core),
            lock_notify: Arc::clone(&self.lock_notify),
            persister: self.persister.clone(),
            operations: Arc::clone(&self.operations),
            mined_height_locator: Arc::clone(&self.mined_height_locator),
        }
    }

    /// Queue an `AssetLockChangeSet` onto the per-wallet persister.
    /// No-op when the changeset is empty.
    ///
    /// `pub(crate)` so the orchestrated funding flows in
    /// `wallet::platform_addresses` and `wallet::identity::network`
    /// can pair an `advance_asset_lock_status` call with a flush
    /// without going through the asset-lock module boundary. The
    /// internal-only flag (no `pub`) keeps the API hidden from
    /// crate consumers.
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

// ---------------------------------------------------------------------------
// Public read accessors
// ---------------------------------------------------------------------------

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

    /// The amount, in duffs, of the tracked asset lock at `out_point`, read
    /// in place without cloning the tracked set.
    #[cfg(feature = "shielded")]
    pub(crate) async fn tracked_lock_amount(&self, out_point: &OutPoint) -> Option<u64> {
        let wm = self.core.wallet_manager.read().await;
        wm.get_wallet_info(&self.core.wallet_id)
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
