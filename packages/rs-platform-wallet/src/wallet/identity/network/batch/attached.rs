//! The durable store a caller attached for the batches a wallet signs, the store the wallet's
//! manager configured for all its wallets, and the order between replacing the wallet's store
//! and writing a batch's record into the store it replaces.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tokio::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::{PendingBatch, PendingBatchStore};
use crate::error::PlatformWalletError;

/// The store a caller attached for a wallet's batches, shared by every cloned handle of the
/// wallet, with the stores a replacement moved the wallet's batches away from.
///
/// A replacement holds the gate exclusively from its check that the store it replaces keeps
/// no unresolved batch of the wallet until the new store is attached; a write of an
/// unresolved record holds it shared ([`Self::admit`]). So a replacement sees every record
/// written before it, and none is written after it into the store it replaced, where nothing
/// reads it after a restart.
#[derive(Default)]
pub(crate) struct AttachedBatchStore {
    store: Mutex<Option<Arc<dyn PendingBatchStore>>>,
    /// Held weakly, so none is kept open.
    replaced: Mutex<Vec<Weak<dyn PendingBatchStore>>>,
    gate: RwLock<()>,
}

/// Whether `held` is `store`, whatever type each is seen through. A store closed since holds
/// its address while `held` lives, so no other store is taken for it.
fn is_store(
    held: &Weak<dyn PendingBatchStore>,
    store: *const (dyn PendingBatchStore + '_),
) -> bool {
    std::ptr::addr_eq(held.as_ptr(), store)
}

/// Every change under these locks is a single assignment, push or retain, so a holder that
/// panicked left the value whole and its lock is taken over.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why an unresolved record is not written into a store the wallet's batches moved away from.
pub(crate) fn replaced_store_error() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "the wallet keeps its batches in another store since this one was replaced".into(),
    )
}

/// The store `PlatformWalletManager::configure_shielded` opened, as each wallet of that manager
/// reads it for the batches it signs. The manager and every wallet it builds share one of these,
/// so a wallet added before the store is configured and one added after read the same store,
/// with no shielded binding.
///
/// Held weakly: the manager's shielded coordinator owns the store, and a wallet handle that
/// outlives its manager keeps neither the store nor its database file open.
#[cfg(feature = "shielded")]
#[derive(Default)]
pub(crate) struct ConfiguredBatchStore(Mutex<Option<Weak<dyn PendingBatchStore>>>);

#[cfg(feature = "shielded")]
impl ConfiguredBatchStore {
    /// Record `store` as the one every wallet sharing this keeps its batches in.
    pub(crate) fn configure(&self, store: &Arc<dyn PendingBatchStore>) {
        *lock(&self.0) = Some(Arc::downgrade(store));
    }

    /// The configured store, while its owner keeps it open.
    pub(crate) fn get(&self) -> Option<Arc<dyn PendingBatchStore>> {
        lock(&self.0).as_ref().and_then(Weak::upgrade)
    }
}

impl AttachedBatchStore {
    /// The attached store, if any.
    pub(crate) fn get(&self) -> Option<Arc<dyn PendingBatchStore>> {
        lock(&self.store).clone()
    }

    /// The gate, held exclusively by a replacement from its check to [`Self::attach`].
    pub(crate) async fn replacing(&self) -> RwLockWriteGuard<'_, ()> {
        self.gate.write().await
    }

    /// Attach `store` in place of `previous`, the store the wallet kept its batches in until
    /// now, under the guard of [`Self::replacing`].
    pub(crate) fn attach(
        &self,
        store: Arc<dyn PendingBatchStore>,
        previous: Option<&Arc<dyn PendingBatchStore>>,
    ) {
        let mut replaced = lock(&self.replaced);
        replaced.retain(|held| held.strong_count() > 0 && !is_store(held, Arc::as_ptr(&store)));
        if let Some(previous) = previous.filter(|previous| !Arc::ptr_eq(previous, &store)) {
            replaced.push(Arc::downgrade(previous));
        }
        *lock(&self.store) = Some(store);
    }

    /// Whether a replacement moved the wallet's batches away from `store`.
    pub(crate) fn is_replaced(&self, store: &dyn PendingBatchStore) -> bool {
        lock(&self.replaced)
            .iter()
            .any(|held| is_store(held, store))
    }

    /// Admit a write of `record` into `store`, returning the guard to hold across it. An
    /// unresolved record is refused in a store a replacement moved the wallet's batches away
    /// from; a resolved one leaves whatever store holds it, and takes no guard.
    pub(crate) async fn admit(
        &self,
        store: &dyn PendingBatchStore,
        record: &PendingBatch,
    ) -> Result<Option<RwLockReadGuard<'_, ()>>, PlatformWalletError> {
        if record.is_resolved() {
            return Ok(None);
        }
        let admitted = self.gate.read().await;
        if self.is_replaced(store) {
            return Err(replaced_store_error());
        }
        Ok(Some(admitted))
    }
}
