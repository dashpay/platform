//! Periodic DashPay (contact-request + profile + payment-reconcile) sync
//! coordinator.
//!
//! Wallet-driven (visits every registered wallet regardless of watched tokens)
//! with log-and-continue per wallet and across the independent per-wallet
//! DashPay steps. Lifecycle and quiesce semantics are owned by [`SyncLoop`].

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::Arc;

use arc_swap::ArcSwap;
use dash_async::ThreadRegistry;

use crate::error::PlatformWalletError;
use crate::manager::sync_loop::{delegate_sync_loop, SyncLoop};
use crate::manager::WalletWorker;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Default cadence for the DashPay sync loop (tunable via `set_interval`).
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 15;

/// Deep OS-thread stack for GroveDB document-query proof verification.
const DASHPAY_SYNC_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Outcome of syncing a single wallet's DashPay state in a pass.
#[derive(Debug)]
pub enum WalletDashPaySyncOutcome {
    Ok,
    Err(String),
}

impl WalletDashPaySyncOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, WalletDashPaySyncOutcome::Ok)
    }
}

/// Summary of one full DashPay sync pass across every registered wallet.
#[derive(Debug, Default)]
pub struct DashPaySyncSummary {
    pub wallet_results: BTreeMap<WalletId, WalletDashPaySyncOutcome>,
    /// Unix seconds at pass completion (`0` means skipped).
    pub sync_unix_seconds: u64,
}

impl DashPaySyncSummary {
    pub fn is_empty(&self) -> bool {
        self.wallet_results.is_empty()
    }

    pub fn success_count(&self) -> usize {
        self.wallet_results.values().filter(|o| o.is_ok()).count()
    }

    pub fn error_count(&self) -> usize {
        self.wallet_results.len() - self.success_count()
    }
}

/// Periodic DashPay sync coordinator.
pub struct DashPaySyncManager {
    wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
    sync: SyncLoop,
}

impl DashPaySyncManager {
    pub fn new(
        wallets: Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
        registry: Arc<ThreadRegistry<WalletWorker>>,
    ) -> Self {
        Self {
            wallets,
            sync: SyncLoop::new(
                WalletWorker::DashPaySync,
                registry,
                DEFAULT_SYNC_INTERVAL_SECS,
            ),
        }
    }

    /// Run one DashPay sync pass across every registered wallet.
    pub async fn sync_now(&self) -> DashPaySyncSummary {
        let Some((wallet_results, sync_unix_seconds, _permit)) = self
            .sync
            .run_wallet_sweep(&self.wallets, |wallet_id, wallet| async move {
                match Self::sync_wallet_dashpay(&wallet).await {
                    Ok(()) => WalletDashPaySyncOutcome::Ok,
                    Err(e) => {
                        tracing::warn!(
                            wallet_id = %hex::encode(wallet_id),
                            error = %e,
                            "DashPay sync failed for wallet; continuing with the rest"
                        );
                        WalletDashPaySyncOutcome::Err(e.to_string())
                    }
                }
            })
            .await
        else {
            return DashPaySyncSummary::default();
        };

        DashPaySyncSummary {
            wallet_results,
            sync_unix_seconds,
        }
    }

    /// Run one wallet's DashPay steps independently (log-and-continue),
    /// surfacing the first error among the four load-bearing steps
    /// (`sync_contact_requests`, `sync_profiles`,
    /// `reconcile_sent_payments_from_tx_history`, `reconcile_sent_payments`).
    async fn sync_wallet_dashpay(wallet: &Arc<PlatformWallet>) -> Result<(), PlatformWalletError> {
        let identity = wallet.identity();
        let dashpay = identity.dashpay();
        let wid = hex::encode(wallet.wallet_id());

        let log_err = |step: &str, err: &PlatformWalletError| {
            tracing::warn!(wallet_id = %wid, error = %err, "DashPay {step} failed");
        };

        // Contact requests first so newly established contact accounts exist
        // before the incoming-payment reconcile.
        let contact_result = dashpay.sync_contact_requests().await;
        if let Err(e) = &contact_result {
            log_err("contact-request sync", e);
        }

        let profile_result = dashpay.sync_profiles().await;
        if let Err(e) = &profile_result {
            log_err("profile sync", e);
        }

        if let Err(e) = dashpay.sync_contact_profiles().await {
            log_err("contact-profile sync", &e);
        }

        if let Err(e) = dashpay.sync_contact_infos().await {
            log_err("contactInfo sync", &e);
        }

        if let Err(e) = dashpay.reconcile_incoming_payments().await {
            log_err("incoming-payment reconcile", &e);
        }

        // Runs after incoming reconcile so an existing received entry under the
        // same txid wins the dedup guard.
        let reconstruct_result = dashpay.reconcile_sent_payments_from_tx_history().await;
        if let Err(e) = &reconstruct_result {
            log_err("sent-payment reconstruction", e);
        }

        if let Err(e) = dashpay.reconcile_dashpay_rescan().await {
            log_err("rescan reconcile", &e);
        }

        let confirm_result = dashpay.reconcile_sent_payments().await;
        if let Err(e) = &confirm_result {
            log_err("sent-payment reconcile", e);
        }

        contact_result?;
        profile_result?;
        reconstruct_result?;
        confirm_result?;
        Ok(())
    }
}

delegate_sync_loop! {
    DashPaySyncManager,
    label: "dashpay",
    stack_size: NonZeroUsize::new(DASHPAY_SYNC_STACK_BYTES),
    background_pass: |this| this.sync_now().await,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use super::*;
    use crate::events::PlatformEventHandler;
    use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
    use crate::test_support::persisters::RecordingPersister;
    use crate::PlatformWalletManager;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn make_manager() -> Arc<PlatformWalletManager<RecordingPersister>> {
        let sdk = Arc::new(mock_testnet_sdk());
        let persister = Arc::new(RecordingPersister::new());
        let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        Arc::new(PlatformWalletManager::new(sdk, persister, event_handler))
    }

    async fn register_test_wallet(
        manager: &Arc<PlatformWalletManager<RecordingPersister>>,
    ) -> WalletId {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        let seed_bytes = mnemonic.to_seed("");
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed_bytes,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet registration")
            .wallet_id()
    }

    #[tokio::test]
    async fn recurring_pass_syncs_every_wallet_including_zero_token_identities() {
        let manager = make_manager();
        let wallet_id = register_test_wallet(&manager).await;

        assert_eq!(manager.identity_sync().try_queue_depth().unwrap_or(0), 0);

        let summary = manager.dashpay_sync().sync_now().await;
        assert!(summary.wallet_results.contains_key(&wallet_id));
        assert_eq!(summary.success_count(), 1);
        assert_eq!(summary.error_count(), 0);
        assert!(manager.dashpay_sync().last_sync_unix_seconds().is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn should_wire_sync_loop_start_stop_and_quiesce() {
        let manager = make_manager();
        let mgr = manager.dashpay_sync_arc();

        let guard = mgr
            .quiesce_held_within(Duration::from_secs(1))
            .await
            .expect("idle drain");
        assert_eq!(mgr.sync_now().await.sync_unix_seconds, 0);
        drop(guard);

        Arc::clone(&mgr).start();
        assert!(mgr.is_running());
        assert!(mgr.quiesce().await);
        assert!(manager.shutdown().await.all_clean());
    }
}
