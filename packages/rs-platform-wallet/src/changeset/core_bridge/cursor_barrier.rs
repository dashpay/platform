//! Durable sync-height cursor tracking and rewind-barrier ordering.
//!
//! Two writers update a wallet's durable `synced_height`: the wallet-event
//! adapter (forward advances) and the DashPay rescan reconcile (deliberate
//! rewinds). [`DurableCursors`] orders both under one mutex (lock order:
//! `DurableCursors`, then `WalletManager` — never the reverse), and
//! [`RewindBarrier`] counts in-flight `SyncHeightAdvanced` emissions so an
//! advance queued before a rewind is dropped even after the rescan climbs
//! back past its height.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use key_wallet_manager::WalletId;

use crate::util::lock_unpoisoned;

/// Shared durable `synced_height` map and writer ordering lock.
///
/// Entries outlive wallet removal so a same-id successor inherits the host's
/// last durable cursor and any [`RetiredBarrier`] left by its predecessor.
pub type DurableCursors = Arc<DurableCursorState>;

/// Shared state behind [`DurableCursors`].
#[derive(Debug, Default)]
pub struct DurableCursorState {
    /// Per wallet, what its host holds. The ordering lock.
    pub cursors: Arc<tokio::sync::Mutex<BTreeMap<WalletId, DurableCursor>>>,
    /// Retired barriers for removed wallet ids (leaf lock, never held across `.await`).
    pub retired: Mutex<BTreeMap<WalletId, RetiredBarrier>>,
}

impl DurableCursorState {
    /// Lock the cursor map for a short, non-blocking critical section.
    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, BTreeMap<WalletId, DurableCursor>> {
        self.cursors.lock().await
    }

    /// Lock the retired-barrier map, recovering from lock poisoning.
    pub fn retired(&self) -> MutexGuard<'_, BTreeMap<WalletId, RetiredBarrier>> {
        lock_unpoisoned(&self.retired)
    }
}

/// Barrier state a removed wallet leaves for a same-id successor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RetiredBarrier {
    /// Advances emitted by the removed wallet not yet projected by the adapter.
    pub in_flight: u64,
    /// Removed wallet's rewind epoch.
    pub epoch: u64,
    /// Removed wallet's final `account_generation`; successor starts above it.
    pub account_generation: u64,
}

/// Durable `synced_height` recorded by [`DurableCursors`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurableCursor {
    /// The `synced_height` the host last accepted.
    pub height: u32,
    /// [`RewindBarrier`] epoch of the scan advance that wrote `height`, or
    /// `None` for cursors seeded at load/creation or written by a backfill rewind.
    pub advance_epoch: Option<u64>,
}

impl DurableCursor {
    /// A cursor the host holds without a known scan advance behind it.
    pub fn at(height: u32) -> Self {
        Self {
            height,
            advance_epoch: None,
        }
    }
}

/// Orders one wallet's `SyncHeightAdvanced` events against in-memory rewinds.
///
/// The engine calls [`note_emitted`](Self::note_emitted) under the manager
/// write lock whenever it emits an advance; the adapter decrements via
/// [`take_next`](Self::take_next). A rewind calls [`arm`](Self::arm) under
/// that same write lock, marking all in-flight advances stale and bumping
/// `epoch` so already-projected advances are stripped at commit.
#[derive(Debug, Default)]
pub struct RewindBarrier {
    in_flight: u64,
    stale: u64,
    epoch: u64,
    generation_base: u64,
    account_registrations: u64,
}

impl RewindBarrier {
    /// The engine is about to emit a `SyncHeightAdvanced` for this wallet.
    pub(crate) fn note_emitted(&mut self) {
        self.in_flight = self.in_flight.saturating_add(1);
    }

    /// The scan cursor was lowered in memory: every in-flight advance predates it.
    pub(crate) fn arm(&mut self) {
        self.stale = self.in_flight;
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Classify the next advance: `None` if emitted before the latest rewind,
    /// else `Some(epoch)`.
    pub(crate) fn take_next(&mut self) -> Option<u64> {
        self.in_flight = self.in_flight.saturating_sub(1);
        if self.stale > 0 {
            self.stale -= 1;
            None
        } else {
            Some(self.epoch)
        }
    }

    /// Current rewind epoch.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Snapshot state for a same-id successor on wallet removal.
    pub(crate) fn retire(&self, account_generation: u64) -> RetiredBarrier {
        RetiredBarrier {
            in_flight: self.in_flight,
            epoch: self.epoch,
            account_generation,
        }
    }

    /// Inherit a removed predecessor's barrier state so its queued/projected
    /// advances are dropped and its filter batches cannot certify this wallet.
    pub(crate) fn inherit(&mut self, retired: RetiredBarrier) {
        self.in_flight = self.in_flight.saturating_add(retired.in_flight);
        self.stale = self.stale.saturating_add(retired.in_flight);
        self.epoch = self.epoch.wrapping_add(retired.epoch).wrapping_add(1);
        self.generation_base = self
            .generation_base
            .max(retired.account_generation.saturating_add(1));
    }

    /// Account-generation offset inherited from a removed predecessor.
    pub(crate) fn generation_base(&self) -> u64 {
        self.generation_base
    }

    /// A receival account was inserted outside key-wallet's account-add API.
    pub(crate) fn note_account_registered(&mut self) {
        self.account_registrations = self.account_registrations.wrapping_add(1);
    }

    /// Count of directly-inserted receival accounts folded into `account_generation`.
    pub(crate) fn account_registrations(&self) -> u64 {
        self.account_registrations
    }
}
