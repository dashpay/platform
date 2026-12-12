//! Event handler updating lock-free `WalletBalance` atomics from balance-bearing `WalletEvent`s.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use arc_swap::ArcSwap;
use dash_spv::EventHandler;

use crate::events::{PlatformEventHandler, WalletEvent};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Routes balance-bearing upstream `WalletEvent`s into each wallet's lock-free
/// [`WalletBalance`](super::WalletBalance).
///
/// Holds a [`Weak`] reference to the manager's [`ArcSwap`] wallets map rather
/// than the SPV-contended `wallet_manager` lock: reads are wait-free and
/// infallible (never dropping a balance-lowering `TransactionsSwept` snapshot
/// during a lifecycle write), and the weak ref breaks the
/// wallet → broadcaster → SPV → event-manager → handler cycle on shutdown.
pub struct BalanceUpdateHandler {
    wallets: Weak<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
}

impl BalanceUpdateHandler {
    /// Caller must keep `wallets` alive for as long as updates should apply.
    pub fn new(wallets: &Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>) -> Self {
        Self {
            wallets: Arc::downgrade(wallets),
        }
    }
}

impl EventHandler for BalanceUpdateHandler {
    fn on_wallet_event(&self, event: &WalletEvent) {
        let (wallet_id, balance) = match event {
            WalletEvent::TransactionDetected {
                wallet_id, balance, ..
            }
            | WalletEvent::TransactionInstantLocked {
                wallet_id, balance, ..
            }
            | WalletEvent::BlockProcessed {
                wallet_id, balance, ..
            }
            | WalletEvent::TransactionsSwept {
                wallet_id, balance, ..
            }
            | WalletEvent::ChainTruncated {
                wallet_id, balance, ..
            } => (wallet_id, balance),
            WalletEvent::SyncHeightAdvanced { .. } | WalletEvent::ChainLockProcessed { .. } => {
                return;
            }
        };

        let Some(wallets) = self.wallets.upgrade() else {
            return;
        };
        if let Some(pw) = wallets.load().get(wallet_id) {
            pw.balance().set(
                balance.confirmed(),
                balance.unconfirmed(),
                balance.immature(),
                balance.locked(),
            );
        }
    }
}

impl PlatformEventHandler for BalanceUpdateHandler {}
