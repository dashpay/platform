//! Session-scoped private contact request & shielded-journal state shared across clones of a
//! [`WalletPersister`].

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "shielded")]
use std::future::Future;
#[cfg(feature = "shielded")]
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(feature = "shielded")]
use std::sync::Arc;
use std::sync::Mutex;

use dpp::prelude::Identifier;

use crate::util::lock_unpoisoned;
#[cfg(feature = "shielded")]
use crate::wallet::persister::WalletPersister;

/// One more restoration of a wallet's private payments, invoked with a cloned `WalletPersister`
/// so the persister does not retain an `Arc` cycle to itself.
#[cfg(feature = "shielded")]
pub(crate) type PrivatePaymentRestoreRetry =
    Arc<dyn Fn(WalletPersister) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Default)]
struct PrivateSessionInner {
    #[cfg(feature = "shielded")]
    read_back: BTreeSet<[u8; 32]>,
    #[cfg(feature = "shielded")]
    unflushed_read_back: BTreeSet<[u8; 32]>,
    discharged_unreleased: BTreeSet<[u8; 32]>,
    discharged_session: BTreeSet<[u8; 32]>,
    journaled: BTreeMap<[u8; 32], (Identifier, Identifier)>,
    stored_markers: BTreeMap<Identifier, bool>,
    stored_markers_losses: u64,
    restore_failure: Option<String>,
    #[cfg(feature = "shielded")]
    restore_retry: Option<PrivatePaymentRestoreRetry>,
}

impl PrivateSessionInner {
    fn sync_marker_losses(&mut self, losses: u64) {
        if losses > self.stored_markers_losses {
            self.stored_markers.clear();
            self.stored_markers_losses = losses;
        }
    }
}

/// Consolidated private-contact session state behind a single `Arc` on [`WalletPersister`].
#[derive(Default)]
pub(super) struct PrivateContactSession {
    held_request_dispatch: tokio::sync::RwLock<()>,
    private_payments_unrestored: AtomicBool,
    private_store_size_proved: AtomicU64,
    inner: Mutex<PrivateSessionInner>,
}

impl PrivateContactSession {
    #[cfg(feature = "shielded")]
    pub(super) fn note_restore(&self, failure: Option<String>) {
        lock_unpoisoned(&self.inner).restore_failure = failure;
    }

    pub(super) fn restore_failure(&self) -> Option<String> {
        lock_unpoisoned(&self.inner).restore_failure.clone()
    }

    #[cfg(feature = "shielded")]
    pub(super) fn set_restore_retry(&self, retry: PrivatePaymentRestoreRetry) {
        lock_unpoisoned(&self.inner).restore_retry = Some(retry);
    }

    #[cfg(feature = "shielded")]
    pub(super) fn restore_retry(&self) -> Option<PrivatePaymentRestoreRetry> {
        lock_unpoisoned(&self.inner).restore_retry.clone()
    }

    pub(super) fn note_marker_stored(&self, owner: Identifier, marker: Option<bool>, losses: u64) {
        let mut s = lock_unpoisoned(&self.inner);
        s.sync_marker_losses(losses);
        match marker {
            Some(v) => s.stored_markers.insert(owner, v),
            None => s.stored_markers.remove(&owner),
        };
    }

    pub(super) fn finish_marker_store(
        &self,
        owner: Identifier,
        marker: bool,
        ok: bool,
        losses_before: u64,
        losses_after: u64,
    ) {
        let mut s = lock_unpoisoned(&self.inner);
        s.sync_marker_losses(losses_after);
        if ok && s.stored_markers_losses == losses_before {
            s.stored_markers.insert(owner, marker);
        } else {
            s.stored_markers.remove(&owner);
        }
    }

    pub(super) fn marker_stored(&self, owner: &Identifier, losses: u64) -> Option<bool> {
        let mut s = lock_unpoisoned(&self.inner);
        s.sync_marker_losses(losses);
        s.stored_markers.get(owner).copied()
    }

    #[cfg(feature = "shielded")]
    pub(super) fn note_read_back(&self, commitments: impl IntoIterator<Item = [u8; 32]>) {
        lock_unpoisoned(&self.inner).read_back.extend(commitments);
    }

    #[cfg(feature = "shielded")]
    pub(super) fn take_read_back(&self) -> BTreeSet<[u8; 32]> {
        std::mem::take(&mut lock_unpoisoned(&self.inner).read_back)
    }

    #[cfg(feature = "shielded")]
    pub(super) fn has_read_back(&self) -> bool {
        !lock_unpoisoned(&self.inner).read_back.is_empty()
    }

    #[cfg(feature = "shielded")]
    pub(super) fn extend_and_take_unflushed(
        &self,
        commitments: impl IntoIterator<Item = [u8; 32]>,
    ) -> BTreeSet<[u8; 32]> {
        let mut s = lock_unpoisoned(&self.inner);
        s.unflushed_read_back.extend(commitments);
        std::mem::take(&mut s.unflushed_read_back)
    }

    #[cfg(feature = "shielded")]
    pub(super) fn requeue_unflushed(&self, commitments: BTreeSet<[u8; 32]>) {
        lock_unpoisoned(&self.inner)
            .unflushed_read_back
            .extend(commitments);
    }

    #[cfg(feature = "shielded")]
    pub(super) fn read_back_awaiting_flush(&self, commitment: &[u8; 32]) -> bool {
        lock_unpoisoned(&self.inner)
            .unflushed_read_back
            .contains(commitment)
    }

    #[cfg(feature = "shielded")]
    pub(super) fn note_discharged(&self, commitments: impl IntoIterator<Item = [u8; 32]>) {
        let mut s = lock_unpoisoned(&self.inner);
        for c in commitments {
            s.discharged_unreleased.insert(c);
            s.discharged_session.insert(c);
            s.journaled.remove(&c);
        }
    }

    #[cfg(feature = "shielded")]
    pub(super) fn note_journaled(
        &self,
        payments: impl IntoIterator<Item = ([u8; 32], Identifier, Identifier)>,
    ) {
        let mut s = lock_unpoisoned(&self.inner);
        for (commitment, sender, recipient) in payments {
            if !s.discharged_session.contains(&commitment) {
                s.journaled.insert(commitment, (sender, recipient));
            }
        }
    }

    #[cfg(feature = "shielded")]
    pub(super) fn forget_journaled(&self, commitments: &[[u8; 32]]) {
        let mut s = lock_unpoisoned(&self.inner);
        for c in commitments {
            s.journaled.remove(c);
        }
    }

    pub(super) fn private_sender_journaled(&self, sender: &Identifier) -> Option<Identifier> {
        lock_unpoisoned(&self.inner)
            .journaled
            .values()
            .find(|(s, _)| s == sender)
            .map(|(_, r)| *r)
    }

    pub(super) fn private_pair_journaled(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> bool {
        lock_unpoisoned(&self.inner)
            .journaled
            .values()
            .any(|pair| *pair == (*sender, *recipient))
    }

    pub(super) fn private_entry_discharged(&self, commitment: &[u8; 32]) -> bool {
        lock_unpoisoned(&self.inner)
            .discharged_session
            .contains(commitment)
    }

    pub(super) fn has_unreleased_discharged(&self) -> bool {
        !lock_unpoisoned(&self.inner)
            .discharged_unreleased
            .is_empty()
    }

    pub(super) fn take_unreleased_discharged(&self) -> BTreeSet<[u8; 32]> {
        std::mem::take(&mut lock_unpoisoned(&self.inner).discharged_unreleased)
    }

    #[cfg(feature = "shielded")]
    pub(super) async fn hold_until_restored_while<G>(
        &self,
        still_unrestored: impl FnOnce() -> Option<G>,
    ) {
        if self.payments_unrestored() {
            return;
        }
        let _no_repeat_broadcast = self.held_request_dispatch.write().await;
        let Some(_not_overtaken) = still_unrestored() else {
            return;
        };
        self.private_payments_unrestored
            .store(true, Ordering::Release);
    }

    pub(super) async fn held_request_dispatch(&self) -> tokio::sync::RwLockReadGuard<'_, ()> {
        self.held_request_dispatch.read().await
    }

    #[cfg(feature = "shielded")]
    pub(super) fn mark_restored(&self) {
        self.private_payments_unrestored
            .store(false, Ordering::Release);
    }

    pub(super) fn payments_unrestored(&self) -> bool {
        self.private_payments_unrestored.load(Ordering::Acquire)
    }

    pub(super) fn note_store_size_proved(&self, size: u64) {
        self.private_store_size_proved
            .fetch_max(size, Ordering::SeqCst);
    }

    pub(super) fn store_size_proved(&self) -> u64 {
        self.private_store_size_proved.load(Ordering::SeqCst)
    }
}
