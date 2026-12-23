//! Event handler that updates lock-free `WalletBalance` atomics
//! when an upstream `WalletEvent` carries a fresh balance snapshot.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use arc_swap::ArcSwap;
use dash_spv::EventHandler;
use key_wallet::WalletCoreBalance;

use crate::events::{PlatformEventHandler, WalletEvent};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::PlatformWallet;

/// Updates `PlatformWallet`'s lock-free `WalletBalance` atomics when an
/// upstream `WalletEvent` carries a balance snapshot.
///
/// The map is an [`ArcSwap`] so this lookup is wait-free and can never fail: `load()` always
/// returns the latest published map, even while a manager lifecycle write (wallet insert / remove /
/// load) is publishing a new one. That infallibility is load-bearing, not a convenience.
/// `on_wallet_event` is synchronous and the bus neither retries nor coalesces, so a snapshot missed
/// here is gone for good — and `TransactionsSwept` can be the *only* event carrying a corrected
/// (lower) balance, since the winner that settled the inputs need not be wallet-relevant and so may
/// never produce a later balance-bearing event. A fallible lookup (the previous `RwLock::try_read`)
/// dropped exactly that snapshot when it raced a lifecycle write, leaving removed funds on display
/// indefinitely.
///
/// The handler holds the map through a [`Weak`]. The chain wallet → broadcaster → SPV runtime →
/// event manager → this handler leads back to every registered wallet, so a strong clone would keep
/// the wallets, and the persister each one holds, alive after the manager is shut down and dropped.
/// The manager owns the map, and never replaces it, for its whole lifetime, so the upgrade cannot
/// fail while the manager exists. It fails only after the manager, every coordinator and any
/// `TxoReconciler` holding the map have dropped. SPV can still deliver events then only after a
/// dirty drop (no `shutdown`) or a shutdown whose SPV stop did not complete, and a wallet the host
/// still holds then gets no more balance snapshots.
pub struct BalanceUpdateHandler {
    wallets: Weak<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>,
}

impl BalanceUpdateHandler {
    /// The caller must keep `wallets` alive for as long as the handler
    /// should update balances: the handler holds only a [`Weak`] on it.
    pub fn new(wallets: &Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>>) -> Self {
        Self {
            wallets: Arc::downgrade(wallets),
        }
    }
}

/// The wallet and the balance upstream sends `event` with, or `None` for an
/// event that carries no balance.
///
/// The one classification of balance-bearing events: the live wallet balance
/// ([`BalanceUpdateHandler`]) and the stored account balances (the event
/// adapter's `CoreChangeSet::account_balances`) both follow it, so the two
/// cannot disagree on which events change what the wallet holds. Exhaustive
/// on purpose, so a new upstream variant has to be placed.
pub(crate) fn event_balance(event: &WalletEvent) -> Option<(&WalletId, &WalletCoreBalance)> {
    match event {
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
        } => Some((wallet_id, balance)),
        WalletEvent::SyncHeightAdvanced { .. } | WalletEvent::ChainLockProcessed { .. } => None,
    }
}

impl EventHandler for BalanceUpdateHandler {
    fn on_wallet_event(&self, event: &WalletEvent) {
        let Some((wallet_id, balance)) = event_balance(event) else {
            return;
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
