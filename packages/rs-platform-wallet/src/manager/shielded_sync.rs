//! Periodic shielded (Orchard) note sync coordinator.
//!
//! Drives [`NetworkShieldedCoordinator::sync`] on a fixed cadence and
//! dispatches [`PlatformEventManager::on_shielded_sync_completed`]. Lifecycle
//! and quiesce semantics are owned by [`SyncLoop`], extended with a rotatable
//! per-pass [`CancellationToken`] so `stop()` interrupts in-flight scans.
//! Feature-gated behind `shielded`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use dash_async::ThreadRegistry;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::error::PlatformWalletError;
use crate::events::PlatformEventManager;
use crate::manager::sync_loop::{delegate_sync_loop, Admission, SyncLoop};
use crate::manager::WalletWorker;
use crate::util::lock_unpoisoned;
use crate::wallet::platform_wallet::{PlatformWallet, WalletId};
use crate::wallet::shielded::{NetworkShieldedCoordinator, ShieldedSyncSummary};

/// Default cadence (60s, conservative for chunked Orchard trial decryption).
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;

/// Outcome of syncing a single wallet in a shielded sync pass.
#[derive(Debug)]
pub enum WalletShieldedOutcome {
    Ok(ShieldedSyncSummary),
    Skipped,
    Err(String),
}

impl WalletShieldedOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletShieldedOutcome::Ok(_))
    }

    pub fn is_skipped(&self) -> bool {
        matches!(self, WalletShieldedOutcome::Skipped)
    }
}

/// Summary of one full shielded sync pass across registered wallets.
#[derive(Debug, Default)]
pub struct ShieldedSyncPassSummary {
    pub wallet_results: BTreeMap<WalletId, WalletShieldedOutcome>,
    /// Unix seconds at pass completion (`0` means skipped or cut short).
    pub sync_unix_seconds: u64,
}

impl ShieldedSyncPassSummary {
    pub fn is_empty(&self) -> bool {
        self.wallet_results.is_empty()
    }

    pub fn success_count(&self) -> usize {
        self.wallet_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn skipped_count(&self) -> usize {
        self.wallet_results
            .values()
            .filter(|o| o.is_skipped())
            .count()
    }

    pub fn error_count(&self) -> usize {
        self.wallet_results.len() - self.success_count() - self.skipped_count()
    }
}

/// Periodic shielded sync coordinator.
pub struct ShieldedSyncManager {
    event_manager: Arc<PlatformEventManager>,
    coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
    sync: SyncLoop,
    /// Parent cancellation token rotated on every `stop()` so in-flight passes
    /// cancel while post-stop passes start fresh.
    pass_cancel: Mutex<CancellationToken>,
}

impl ShieldedSyncManager {
    pub fn new(
        event_manager: Arc<PlatformEventManager>,
        coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            event_manager,
            coordinator_slot,
            sync: SyncLoop::new(
                WalletWorker::ShieldedSync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
            pass_cancel: Mutex::new(CancellationToken::new()),
        }
    }

    /// Child of the current pass-cancellation parent (cancelled by `stop()`).
    pub(crate) fn pass_token(&self) -> CancellationToken {
        lock_unpoisoned(&self.pass_cancel).child_token()
    }

    fn cancel_and_rotate_pass_token(&self) {
        let previous = {
            let mut parent = lock_unpoisoned(&self.pass_cancel);
            std::mem::replace(&mut *parent, CancellationToken::new())
        };
        previous.cancel();
    }

    /// Spawn a best-effort forced background sync pass on the ambient Tokio
    /// runtime without waiting for it. A pass already in flight takes its
    /// place; outside a runtime, a later scheduled pass picks it up.
    pub(crate) fn request_background_sync(self: &Arc<Self>, label: &'static str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::debug!("{label}: no runtime to start a sync on; a later pass looks for it");
            return;
        };
        let sync = Arc::clone(self);
        runtime.spawn(async move {
            let summary = sync.sync_now(true).await;
            tracing::debug!(
                ran = summary.sync_unix_seconds != 0,
                wallets = summary.wallet_results.len(),
                "{label}: background shielded sync finished"
            );
        });
    }

    /// Run one network-wide shielded sync pass. `force = false` honors the
    /// caught-up cooldown (background loop); `force = true` bypasses it.
    pub async fn sync_now(&self, force: bool) -> ShieldedSyncPassSummary {
        // Take the pass token BEFORE slot admission so a concurrent `stop()`
        // always cancels this lineage rather than rotating past it.
        let pass_cancel = self.pass_token();
        let Admission::Admitted(_permit) = self.sync.admit_sweep() else {
            return ShieldedSyncPassSummary::default();
        };

        let coordinator_snapshot = self.coordinator_slot.read().await.clone();
        let ran_coordinator_pass = coordinator_snapshot.is_some();
        let mut summary = if let Some(coordinator) = coordinator_snapshot {
            coordinator.sync(force, &pass_cancel).await
        } else {
            ShieldedSyncPassSummary::default()
        };

        // Cut short by stop or by a range gap: unstamped, no completion event.
        if (pass_cancel.is_cancelled() && summary.is_empty())
            || (ran_coordinator_pass && summary.is_empty() && summary.sync_unix_seconds == 0)
        {
            return summary;
        }

        if summary.sync_unix_seconds == 0 {
            summary.sync_unix_seconds = SyncLoop::unix_now();
        }
        self.sync.record_completed(summary.sync_unix_seconds);

        // Dispatch while `_permit` still holds `is_syncing` so `quiesce()` waits out callbacks.
        self.event_manager.on_shielded_sync_completed(&summary);
        summary
    }

    /// Sync a single wallet on demand, returning its slice of the network-wide
    /// coordinator pass (or `Ok(None)` if unconfigured, unbound, busy, or cut short).
    pub async fn sync_wallet(
        &self,
        wallet_id: &WalletId,
        force: bool,
    ) -> Result<Option<ShieldedSyncSummary>, PlatformWalletError> {
        let pass_cancel = self.pass_token();
        let Some(coordinator) = self.coordinator_slot.read().await.clone() else {
            return Ok(None);
        };
        let Admission::Admitted(_permit) = self.sync.admit() else {
            return Ok(None);
        };

        let pass = coordinator.sync(force, &pass_cancel).await;
        match pass
            .wallet_results
            .into_iter()
            .find(|(id, _)| id == wallet_id)
        {
            Some((_, WalletShieldedOutcome::Ok(summary))) => Ok(Some(summary)),
            Some((_, WalletShieldedOutcome::Skipped)) | None => Ok(None),
            Some((_, WalletShieldedOutcome::Err(e))) => {
                Err(PlatformWalletError::ShieldedSyncFailed(e))
            }
        }
    }
}

delegate_sync_loop! {
    ShieldedSyncManager,
    label: "shielded",
    stack_size: None,
    background_pass: |this| this.sync_now(false).await,
    on_stop: |this| this.cancel_and_rotate_pass_token(),
}

/// Shared handle context for owned shielded operations (`ShieldedTipSender`,
/// `ShieldedTokenPurchaser`) so callers run proving without holding the manager.
pub(super) struct ShieldedOpContext {
    pub(super) wallet: Arc<PlatformWallet>,
    pub(super) coordinator: Arc<NetworkShieldedCoordinator>,
    pub(super) sync: Arc<ShieldedSyncManager>,
}

impl ShieldedOpContext {
    pub(super) async fn run_and_sync_if<T, Fut>(
        &self,
        label: &'static str,
        op: Fut,
        needs_sync: impl FnOnce(&Result<T, PlatformWalletError>) -> bool,
    ) -> Result<T, PlatformWalletError>
    where
        Fut: Future<Output = Result<T, PlatformWalletError>>,
    {
        let result = op.await;
        if needs_sync(&result) {
            self.sync.request_background_sync(label);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{OnceLock, Weak};
    use std::time::Duration;

    use dash_spv::EventHandler;
    use dashcore::Network;
    use drive_proof_verifier::types::{
        ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
    };

    use super::*;
    use crate::events::PlatformEventHandler;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::shielded::{FileBackedShieldedStore, OrchardKeySet};

    struct CompletionCounter {
        completions: AtomicUsize,
        dispatched_with_slot_held: AtomicUsize,
        manager: OnceLock<Weak<ShieldedSyncManager>>,
    }

    impl EventHandler for CompletionCounter {}
    impl PlatformEventHandler for CompletionCounter {
        fn on_shielded_sync_completed(&self, _summary: &ShieldedSyncPassSummary) {
            self.completions.fetch_add(1, Ordering::SeqCst);
            if self
                .manager
                .get()
                .and_then(Weak::upgrade)
                .is_some_and(|m| m.is_syncing())
            {
                self.dispatched_with_slot_held
                    .fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    struct ManagerParts {
        manager: Arc<ShieldedSyncManager>,
        counter: Arc<CompletionCounter>,
        coordinator_slot: Arc<RwLock<Option<Arc<NetworkShieldedCoordinator>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    }

    fn make_manager_parts() -> ManagerParts {
        let counter = Arc::new(CompletionCounter {
            completions: AtomicUsize::new(0),
            dispatched_with_slot_held: AtomicUsize::new(0),
            manager: OnceLock::new(),
        });
        let event_manager = Arc::new(PlatformEventManager::new(vec![
            Arc::clone(&counter) as Arc<dyn PlatformEventHandler>
        ]));
        let coordinator_slot = Arc::new(RwLock::new(None));
        let registry = ThreadRegistry::<WalletWorker>::new();
        let manager = Arc::new(ShieldedSyncManager::new(
            event_manager,
            Arc::clone(&coordinator_slot),
            Arc::clone(&registry),
        ));
        counter
            .manager
            .set(Arc::downgrade(&manager))
            .expect("set once");
        ManagerParts {
            manager,
            counter,
            coordinator_slot,
            registry,
        }
    }

    fn empty_coordinator(dir: &Path) -> Arc<NetworkShieldedCoordinator> {
        let db_path = dir.join("tree.sqlite");
        let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
        Arc::new(NetworkShieldedCoordinator::new(
            Arc::new(dash_sdk::Sdk::new_mock()),
            Network::Testnet,
            db_path,
            store,
        ))
    }

    async fn make_manager_over_pool(
        dir: &Path,
        gap: bool,
    ) -> (Arc<ShieldedSyncManager>, Arc<CompletionCounter>) {
        let mut sdk = dash_sdk::Sdk::new_mock();
        let count = 2048
            * u32::from(
                sdk.version()
                    .drive_abci
                    .query
                    .shielded_queries
                    .max_query_chunks,
            );
        let opaque = |n: u8| {
            let mut cmx = [0u8; 32];
            cmx[0] = n;
            ShieldedEncryptedNote {
                cmx: cmx.to_vec(),
                nullifier: vec![0xAA; 32],
                cv_net: vec![],
                encrypted_note: vec![],
            }
        };
        let total_count = if gap { u64::from(count) + 1 } else { 2 };
        for range in 0..16u64 {
            let notes = match range {
                0 => vec![opaque(1), opaque(2)],
                1 if gap => vec![opaque(3)],
                _ => Vec::new(),
            };
            sdk.mock()
                .expect_fetch(
                    ShieldedEncryptedNotesQuery {
                        start_index: u64::from(count) * range,
                        count,
                    },
                    Some(ShieldedEncryptedNotes { notes, total_count }),
                )
                .await
                .expect("a pool range");
        }
        let db_path = dir.join("tree.sqlite");
        let coordinator = NetworkShieldedCoordinator::new(
            Arc::new(sdk),
            Network::Testnet,
            db_path.clone(),
            FileBackedShieldedStore::open_path(&db_path, 100).expect("open store"),
        );
        let wallet_id: WalletId = [0x11; 32];
        let views = OrchardKeySet::from_seed(&[0x42u8; 64], Network::Testnet, 0)
            .expect("derive viewing keys")
            .viewing_keys();
        coordinator
            .register_wallet(
                wallet_id,
                BTreeMap::from([(0u32, views)]),
                WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence)),
            )
            .await
            .expect("register wallet");

        let parts = make_manager_parts();
        *parts.coordinator_slot.write().await = Some(Arc::new(coordinator));
        (parts.manager, parts.counter)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_wire_sync_loop_and_dispatch_completion_with_slot_held() {
        let parts = make_manager_parts();
        let mgr = parts.manager;

        let summary = mgr.sync_now(true).await;
        assert_ne!(summary.sync_unix_seconds, 0);
        assert_eq!(
            mgr.last_sync_unix_seconds(),
            Some(summary.sync_unix_seconds)
        );
        assert_eq!(parts.counter.completions.load(Ordering::SeqCst), 1);
        assert_eq!(
            parts
                .counter
                .dispatched_with_slot_held
                .load(Ordering::SeqCst),
            1
        );
        assert!(!mgr.is_syncing());

        // With an empty coordinator installed, still stamps and dispatches completion.
        let dir = tempfile::tempdir().unwrap();
        *parts.coordinator_slot.write().await = Some(empty_coordinator(dir.path()));
        let s2 = mgr.sync_now(true).await;
        assert!(s2.is_empty() && s2.sync_unix_seconds != 0);
        assert_eq!(mgr.last_sync_unix_seconds(), Some(s2.sync_unix_seconds));
        assert_eq!(parts.counter.completions.load(Ordering::SeqCst), 2);

        let guard = mgr.quiesce_held().await.expect("idle drain");
        assert_eq!(mgr.sync_now(true).await.sync_unix_seconds, 0);
        drop(guard);

        Arc::clone(&mgr).start();
        assert!(mgr.is_running());
        assert!(mgr.quiesce().await);
        assert!(parts.registry.shutdown().await.all_clean());
    }

    #[tokio::test]
    async fn should_report_no_completion_for_a_pass_whose_scan_stops_at_a_gap() {
        let dir = tempfile::tempdir().unwrap();
        let (mgr, counter) = make_manager_over_pool(dir.path(), true).await;

        let summary = mgr.sync_now(true).await;
        assert!(summary.is_empty(), "{summary:?}");
        assert_eq!(summary.sync_unix_seconds, 0);
        assert_eq!(mgr.last_sync_unix_seconds(), None);
        assert_eq!(counter.completions.load(Ordering::SeqCst), 0);
        assert!(!mgr.is_syncing());
        assert!(mgr.sync_wallet(&[0x11; 32], true).await.unwrap().is_none());

        let dir = tempfile::tempdir().unwrap();
        let (mgr, counter) = make_manager_over_pool(dir.path(), false).await;

        let summary = mgr.sync_now(true).await;
        assert_eq!(summary.success_count(), 1, "{summary:?}");
        assert!(mgr.last_sync_unix_seconds().is_some());
        assert_eq!(counter.completions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn should_cancel_current_pass_token_on_stop_and_quiesce_and_rotate() {
        let mgr = make_manager_parts().manager;

        let in_flight = mgr.pass_token();
        assert!(!in_flight.is_cancelled());
        mgr.stop();
        assert!(in_flight.is_cancelled());
        assert!(!mgr.pass_token().is_cancelled());

        let next = mgr.pass_token();
        assert!(mgr.quiesce().await);
        assert!(next.is_cancelled());
        assert!(!mgr.pass_token().is_cancelled());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_quiesce_promptly_when_pass_observes_cancellation() {
        let mgr = make_manager_parts().manager;
        let holder = Arc::clone(&mgr);
        let pass = tokio::spawn(async move {
            let pass_cancel = holder.pass_token();
            assert!(holder.wedge_sync_slot_for_test());
            pass_cancel.cancelled().await;
            holder.release_sync_slot_for_test();
        });
        while !mgr.is_syncing() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let drained = tokio::time::timeout(Duration::from_secs(2), mgr.quiesce())
            .await
            .expect("quiesce must not wait out budget");
        assert!(drained);
        assert!(!mgr.is_syncing());
        pass.await.unwrap();
    }

    #[tokio::test]
    async fn should_not_stamp_or_dispatch_when_cancelled_pass_is_empty() {
        let parts = make_manager_parts();
        let mgr = Arc::clone(&parts.manager);

        let slot_writer = parts.coordinator_slot.write().await;
        let pass = mgr.sync_now(true);
        tokio::pin!(pass);
        assert!(futures::poll!(pass.as_mut()).is_pending());
        assert!(mgr.is_syncing());

        mgr.stop();
        drop(slot_writer);
        let summary = tokio::time::timeout(Duration::from_secs(5), pass)
            .await
            .unwrap();

        assert!(summary.is_empty());
        assert_eq!(summary.sync_unix_seconds, 0);
        assert_eq!(mgr.last_sync_unix_seconds(), None);
        assert_eq!(parts.counter.completions.load(Ordering::SeqCst), 0);
        assert!(!mgr.is_syncing());

        mgr.sync_now(true).await;
        assert_eq!(parts.counter.completions.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn should_enforce_admission_and_coordinator_order_in_sync_wallet() {
        let parts = make_manager_parts();
        let mgr = parts.manager;

        // No coordinator: returns Ok(None) before touching admission.
        assert!(mgr.wedge_sync_slot_for_test());
        assert!(!mgr.quiesce_within(Duration::from_millis(50)).await);
        mgr.release_sync_slot_for_test();
        assert!(mgr.sync_wallet(&[7u8; 32], true).await.unwrap().is_none());
        assert!(mgr.sync_admission_closed());

        // With coordinator: clears drained latch and returns None for unbound wallet.
        let dir = tempfile::tempdir().unwrap();
        *parts.coordinator_slot.write().await = Some(empty_coordinator(dir.path()));
        assert!(mgr.sync_wallet(&[7u8; 32], true).await.unwrap().is_none());
        assert!(!mgr.sync_admission_closed());
        assert!(!mgr.is_syncing());
        assert_eq!(parts.counter.completions.load(Ordering::SeqCst), 0);

        // Busy slot: returns Ok(None) without releasing slot.
        assert!(mgr.wedge_sync_slot_for_test());
        assert!(mgr.sync_wallet(&[7u8; 32], true).await.unwrap().is_none());
        assert!(mgr.is_syncing());
        mgr.release_sync_slot_for_test();

        // Shut gate: returns Ok(None) and releases slot.
        let _guard = mgr.quiesce_held().await.expect("drain");
        assert!(mgr.sync_wallet(&[7u8; 32], true).await.unwrap().is_none());
        assert!(!mgr.is_syncing());
        assert!(mgr.sync_admission_closed());
    }
}
