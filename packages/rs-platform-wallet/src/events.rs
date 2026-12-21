//! Event handling for the platform wallet.

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use arc_swap::ArcSwap;

use dash_spv::{SyncEvent, SyncProgress};

pub use dash_spv::EventHandler;
pub use key_wallet_manager::WalletEvent;

use crate::manager::dpns_sync::DpnsSyncPassSummary;
use crate::manager::platform_address_sync::PlatformAddressSyncSummary;
#[cfg(feature = "shielded")]
use crate::manager::shielded_sync::ShieldedSyncPassSummary;
use crate::outbox::view::PendingOperationInfo;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::ShieldedBalanceUpdate;

/// Extension of [`EventHandler`] for platform-wallet consumers.
pub trait PlatformEventHandler: EventHandler {
    /// Fired after each [`PlatformAddressSyncManager`] pass completes,
    /// including passes that produced no updates.
    ///
    /// [`PlatformAddressSyncManager`]: crate::manager::platform_address_sync::PlatformAddressSyncManager
    fn on_platform_address_sync_completed(&self, _summary: &PlatformAddressSyncSummary) {}

    /// Fired after each [`DpnsSyncManager`] marketplace pass completes,
    /// including passes that produced no delta.
    ///
    /// [`DpnsSyncManager`]: crate::manager::dpns_sync::DpnsSyncManager
    fn on_dpns_marketplace_sync_completed(&self, _summary: &DpnsSyncPassSummary) {}

    /// Fired once a pending operation is closed: its outcome was found and written to the
    /// wallet's state, or the user gave up on it. `operation` is the record as it was closed, so
    /// its status is the outcome ([`PendingOperationStatus`](crate::PendingOperationStatus)).
    ///
    /// Fired by whichever found the outcome first: the resume loop, the operation's own sender,
    /// or a later request that met the record. It may be called while the wallet's lifecycle
    /// gate is held, from inside a pass a shutdown waits for: hand the event on and return, and
    /// do not wait here for a wallet operation.
    ///
    /// Default impl is a no-op.
    fn on_pending_operation_resolved(&self, _operation: &PendingOperationInfo) {}

    /// Fired after each [`ShieldedSyncManager`] pass completes, including passes that produced no
    /// updates or skipped every wallet because none had a bound shielded sub-wallet yet.
    ///
    /// Called from inside the pass, before it counts as finished, so a stop or a Clear that drains
    /// the pass waits for this to return: hand the event on and return. Do not wait here for a
    /// shielded operation (a bind, an added account, a transfer): during a Clear it waits for the
    /// Clear while the Clear waits for this handler, until `PlatformWalletManager::clear_shielded`
    /// returns `ShutdownIncomplete` with the sync loop stopped.
    ///
    /// [`ShieldedSyncManager`]: crate::manager::shielded_sync::ShieldedSyncManager
    #[cfg(feature = "shielded")]
    fn on_shielded_sync_completed(&self, _summary: &ShieldedSyncPassSummary) {}

    /// Fired periodically during a shielded sync pass — once per
    /// completed chunk inside `sync_shielded_notes`.
    ///
    /// Called from inside the pass, like
    /// [`on_shielded_sync_completed`](Self::on_shielded_sync_completed): hand the event on and
    /// return, and do not wait here for a shielded operation, for the reason given there.
    #[cfg(feature = "shielded")]
    fn on_shielded_sync_progress(&self, _cumulative_scanned: u64, _block_height: u64) {}

    /// Fired periodically during a shielded sync pass — once per committed batch as decrypted
    /// commitments are appended to the local Orchard commitment tree.
    ///
    /// Called from inside the pass, like
    /// [`on_shielded_sync_completed`](Self::on_shielded_sync_completed): hand the event on and
    /// return, and do not wait here for a shielded operation, for the reason given there.
    #[cfg(feature = "shielded")]
    fn on_shielded_tree_progress(&self, _leaves_committed: u64, _total_target: u64) {}

    /// Fired when a wallet's local shielded balance state changes: the coordinator's balance
    /// emitter read `NetworkShieldedCoordinator::local_balance_snapshot` for the wallet and found a
    /// state that differs from the one it last delivered, or saw the wallet for the first time.
    ///
    /// A panic in this method is caught and logged by
    /// [`PlatformEventManager::on_shielded_balance_changed`], so it does not
    /// stop later updates; where panics abort the process it is not caught.
    #[cfg(feature = "shielded")]
    fn on_shielded_balance_changed(&self, _update: &ShieldedBalanceUpdate) {}
}

/// Dispatches events to all registered [`PlatformEventHandler`]s.
pub struct PlatformEventManager {
    handlers: ArcSwap<Vec<Arc<dyn PlatformEventHandler>>>,
}

impl PlatformEventManager {
    /// Create a new event manager with initial handlers.
    pub fn new(handlers: Vec<Arc<dyn PlatformEventHandler>>) -> Self {
        Self {
            handlers: ArcSwap::from_pointee(handlers),
        }
    }

    /// Register an additional handler. Lock-free for readers.
    pub fn add_handler(&self, handler: Arc<dyn PlatformEventHandler>) {
        self.handlers.rcu(|current| {
            let mut new = (**current).clone();
            new.push(handler.clone());
            new
        });
    }

    /// Dispatch a platform-address sync completion to every handler.
    ///
    /// Not on the SPV hot path — called once per sync pass (~15s).
    pub fn on_platform_address_sync_completed(&self, summary: &PlatformAddressSyncSummary) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_platform_address_sync_completed(summary);
        }
    }

    /// Dispatch a DPNS marketplace sync completion to every handler.
    ///
    /// Not on the SPV hot path — called once per DPNS sync pass
    /// (~60s by default).
    pub fn on_dpns_marketplace_sync_completed(&self, summary: &DpnsSyncPassSummary) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_dpns_marketplace_sync_completed(summary);
        }
    }

    /// Dispatch a closed pending operation to every handler.
    ///
    /// A handler that panics is contained: the operation is closed in the
    /// store before this is called and is announced once, so the other
    /// handlers must still hear of it, and the resume loop that called must
    /// go on to the next operation.
    pub fn on_pending_operation_resolved(&self, operation: &PendingOperationInfo) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            let delivered = catch_unwind(AssertUnwindSafe(|| {
                h.on_pending_operation_resolved(operation)
            }));
            if let Err(payload) = delivered {
                tracing::error!(
                    wallet_id = %hex::encode(operation.wallet_id),
                    operation = %hex::encode(operation.id),
                    panic = panic_message(payload.as_ref()),
                    "a pending operation handler panicked; the other handlers still receive \
                     this event"
                );
                dispose_panic_payload(payload);
            }
        }
    }

    /// Dispatch a shielded sync completion to every handler.
    ///
    /// Not on the SPV hot path — called once per shielded sync pass
    /// (~60s by default).
    #[cfg(feature = "shielded")]
    pub fn on_shielded_sync_completed(&self, summary: &ShieldedSyncPassSummary) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_shielded_sync_completed(summary);
        }
    }

    /// Dispatch a shielded sync progress event to every handler.
    #[cfg(feature = "shielded")]
    pub fn on_shielded_sync_progress(&self, cumulative_scanned: u64, block_height: u64) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_shielded_sync_progress(cumulative_scanned, block_height);
        }
    }

    /// Dispatch a shielded tree-progress ("checked / committed-to-tree")
    /// event to every handler.
    #[cfg(feature = "shielded")]
    pub fn on_shielded_tree_progress(&self, leaves_committed: u64, total_target: u64) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_shielded_tree_progress(leaves_committed, total_target);
        }
    }

    /// Dispatch a shielded balance update to every handler.
    ///
    /// Each handler call is isolated: the emitter is the only task that delivers balance updates,
    /// for every wallet, so a handler that panics must not unwind it. The panic is logged and the
    /// remaining handlers still receive the update.
    #[cfg(feature = "shielded")]
    pub fn on_shielded_balance_changed(&self, update: &ShieldedBalanceUpdate) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            let delivered =
                catch_unwind(AssertUnwindSafe(|| h.on_shielded_balance_changed(update)));
            if let Err(payload) = delivered {
                tracing::error!(
                    wallet_id = %hex::encode(update.wallet_id),
                    revision = update.revision,
                    panic = panic_message(payload.as_ref()),
                    "a shielded balance handler panicked; the other handlers still receive \
                     this update and later ones are delivered"
                );
                dispose_panic_payload(payload);
            }
        }
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("non-string panic payload")
}

fn dispose_panic_payload(payload: Box<dyn Any + Send>) {
    if let Err(second) = catch_unwind(AssertUnwindSafe(move || drop(payload))) {
        tracing::error!("a shielded balance handler's panic payload panicked when dropped");
        std::mem::forget(second);
    }
}

impl EventHandler for PlatformEventManager {
    fn on_sync_event(&self, event: &SyncEvent) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_sync_event(event);
        }
    }

    fn on_network_event(&self, event: &dash_spv::network::NetworkEvent) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_network_event(event);
        }
    }

    fn on_progress(&self, progress: &SyncProgress) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_progress(progress);
        }
    }

    fn on_wallet_event(&self, event: &WalletEvent) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_wallet_event(event);
        }
    }

    fn on_error(&self, error: &str) {
        let handlers = self.handlers.load();
        for h in handlers.iter() {
            h.on_error(error);
        }
    }
}

#[cfg(all(test, feature = "shielded"))]
mod tests {
    use super::*;

    use std::sync::Mutex;

    use crate::wallet::shielded::ShieldedLocalBalanceState;

    struct PanickingHandler;

    impl EventHandler for PanickingHandler {}

    impl PlatformEventHandler for PanickingHandler {
        fn on_shielded_balance_changed(&self, _update: &ShieldedBalanceUpdate) {
            panic!("host handler failed");
        }
    }

    #[derive(Default)]
    struct RecordingHandler {
        revisions: Mutex<Vec<u64>>,
    }

    impl EventHandler for RecordingHandler {}

    impl PlatformEventHandler for RecordingHandler {
        fn on_shielded_balance_changed(&self, update: &ShieldedBalanceUpdate) {
            self.revisions.lock().unwrap().push(update.revision);
        }
    }

    /// A panic payload whose own `Drop` panics.
    struct PanicOnDrop;

    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("panic payload dropped");
        }
    }

    struct PanicOnDropHandler;

    impl EventHandler for PanicOnDropHandler {}

    impl PlatformEventHandler for PanicOnDropHandler {
        fn on_shielded_balance_changed(&self, _update: &ShieldedBalanceUpdate) {
            std::panic::panic_any(PanicOnDrop);
        }
    }

    #[test]
    fn should_keep_delivering_past_a_handler_whose_panic_payload_panics_when_dropped() {
        let recorder = Arc::new(RecordingHandler::default());
        let manager = PlatformEventManager::new(vec![
            Arc::new(PanicOnDropHandler) as Arc<dyn PlatformEventHandler>,
            Arc::new(PanickingHandler) as Arc<dyn PlatformEventHandler>,
            Arc::clone(&recorder) as Arc<dyn PlatformEventHandler>,
        ]);
        for revision in [1, 2] {
            manager.on_shielded_balance_changed(&ShieldedBalanceUpdate {
                wallet_id: [2; 32],
                revision,
                state: ShieldedLocalBalanceState::Unbound,
            });
        }
        assert_eq!(*recorder.revisions.lock().expect("recorder"), vec![1, 2]);
    }

    #[test]
    fn should_keep_delivering_balance_updates_past_a_panicking_handler() {
        let recorder = Arc::new(RecordingHandler::default());
        let manager = PlatformEventManager::new(vec![
            Arc::new(PanickingHandler) as Arc<dyn PlatformEventHandler>,
            Arc::clone(&recorder) as Arc<dyn PlatformEventHandler>,
        ]);
        for revision in [1, 2] {
            manager.on_shielded_balance_changed(&ShieldedBalanceUpdate {
                wallet_id: [1; 32],
                revision,
                state: ShieldedLocalBalanceState::Unbound,
            });
        }
        assert_eq!(*recorder.revisions.lock().expect("recorder"), vec![1, 2]);
    }
}
