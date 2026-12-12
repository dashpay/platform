//! Lock-free wallet balance using atomics, readable without locking `ManagedWalletInfo`.

use std::sync::atomic::{AtomicU64, Ordering};

/// Lock-free wallet balance updated on SPV block/mempool events and RPC refreshes.
#[derive(Debug)]
pub struct WalletBalance {
    confirmed: AtomicU64,
    unconfirmed: AtomicU64,
    immature: AtomicU64,
    locked: AtomicU64,
}

impl Clone for WalletBalance {
    fn clone(&self) -> Self {
        Self {
            confirmed: AtomicU64::new(self.confirmed()),
            unconfirmed: AtomicU64::new(self.unconfirmed()),
            immature: AtomicU64::new(self.immature()),
            locked: AtomicU64::new(self.locked()),
        }
    }
}

impl Default for WalletBalance {
    fn default() -> Self {
        Self::new()
    }
}

impl WalletBalance {
    pub fn new() -> Self {
        Self {
            confirmed: AtomicU64::new(0),
            unconfirmed: AtomicU64::new(0),
            immature: AtomicU64::new(0),
            locked: AtomicU64::new(0),
        }
    }

    pub fn confirmed(&self) -> u64 {
        self.confirmed.load(Ordering::Relaxed)
    }

    pub fn unconfirmed(&self) -> u64 {
        self.unconfirmed.load(Ordering::Relaxed)
    }

    pub fn immature(&self) -> u64 {
        self.immature.load(Ordering::Relaxed)
    }

    pub fn locked(&self) -> u64 {
        self.locked.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.confirmed() + self.unconfirmed() + self.immature() + self.locked()
    }

    /// Set from raw values (used by `BalanceUpdateHandler` from event data).
    pub(crate) fn set(&self, confirmed: u64, unconfirmed: u64, immature: u64, locked: u64) {
        self.confirmed.store(confirmed, Ordering::Relaxed);
        self.unconfirmed.store(unconfirmed, Ordering::Relaxed);
        self.immature.store(immature, Ordering::Relaxed);
        self.locked.store(locked, Ordering::Relaxed);
    }
}
