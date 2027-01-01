//! The durable store a caller attached for the batches a wallet signs, the store the wallet's
//! manager configured for all its wallets, and the order between replacing the wallet's store
//! and writing a batch's record into the store it replaces.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use tokio::sync::{OwnedMutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use super::{PendingBatch, PendingBatchStore};
use crate::error::PlatformWalletError;

/// The store a caller attached for a wallet's batches, shared by every cloned handle of the
/// wallet.
///
/// Once a store is attached, the wallet's unresolved records are written only there
/// ([`Self::admit`]). A replacement holds the gate exclusively from its check that the store it
/// replaces keeps no unresolved batch of the wallet until the new store is attached; a write of
/// an unresolved record holds it shared. So a replacement sees every record written before it,
/// and none is written after it into any other store: not the one it replaced, and not one
/// that became the wallet's while the replacement ran (the store its manager configured, or
/// the one of a coordinator it was bound on), where nothing reads it after a restart.
#[derive(Default)]
pub(crate) struct AttachedBatchStore {
    store: Mutex<Option<Arc<dyn PendingBatchStore>>>,
    gate: RwLock<()>,
    /// One lock per batch being sent or written ([`Self::sending`]), by intent id, while
    /// someone holds or awaits it.
    sends: Mutex<BTreeMap<[u8; 32], Weak<tokio::sync::Mutex<()>>>>,
}

/// Every change under these locks leaves the value whole at each step, so the lock of a holder
/// that panicked is taken over.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why an unresolved record is not written into a store other than the one attached to the
/// wallet.
pub(crate) fn other_store_error() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "the wallet keeps its batches in the store attached to it, not in this one".into(),
    )
}

/// The store `PlatformWalletManager::configure_shielded` opened, as each wallet of that manager
/// reads it for the batches it signs. The manager and every wallet it builds share one of these,
/// so a wallet added before the store is configured and one added after read the same store,
/// with no shielded binding.
///
/// It holds the store weakly, so no wallet handle keeps the store or its database file open by
/// itself. The store stays reachable through it while anything else holds it: the manager's
/// shielded coordinator, or a caller that kept the `Arc` a wallet returned.
///
/// It also orders a configuration against the binds of the manager's wallets, so that no wallet
/// ends up with two shielded stores ([`Self::claim`], [`Self::admit_bind_on`]).
#[cfg(feature = "shielded")]
#[derive(Default)]
pub(crate) struct ConfiguredBatchStore(Mutex<Configuration>);

#[cfg(feature = "shielded")]
#[derive(Default)]
enum Configuration {
    #[default]
    None,
    /// A configuration is running. No wallet reads its store yet.
    Claimed,
    Published(Weak<dyn PendingBatchStore>),
}

/// A configuration that is running ([`ConfiguredBatchStore::claim`]). Dropped before
/// [`Self::publish`], it leaves the manager with no configured store, as before it.
#[cfg(feature = "shielded")]
pub(crate) struct ConfigurationClaim<'a>(&'a ConfiguredBatchStore);

#[cfg(feature = "shielded")]
impl ConfigurationClaim<'_> {
    /// Make `store` the one every wallet sharing the cell keeps its batches in.
    pub(crate) fn publish(self, store: &Arc<dyn PendingBatchStore>) {
        *lock(&self.0 .0) = Configuration::Published(Arc::downgrade(store));
    }
}

#[cfg(feature = "shielded")]
impl Drop for ConfigurationClaim<'_> {
    fn drop(&mut self) {
        let mut configuration = lock(&self.0 .0);
        if matches!(*configuration, Configuration::Claimed) {
            *configuration = Configuration::None;
        }
    }
}

#[cfg(feature = "shielded")]
impl ConfiguredBatchStore {
    /// Begin a configuration. From here until the claim is dropped unpublished, no wallet
    /// sharing this starts a bind on a coordinator other than the manager's
    /// ([`Self::admit_bind_on`]). A bind that started before holds its wallet's configuration
    /// lock until it ends, so the manager, having claimed, takes that lock of each wallet it
    /// holds and finds every such bind. The manager runs one configuration at a time.
    pub(crate) fn claim(&self) -> ConfigurationClaim<'_> {
        let mut configuration = lock(&self.0);
        if matches!(*configuration, Configuration::None) {
            *configuration = Configuration::Claimed;
        }
        ConfigurationClaim(self)
    }

    /// The configured store, while something keeps it open.
    pub(crate) fn get(&self) -> Option<Arc<dyn PendingBatchStore>> {
        match &*lock(&self.0) {
            Configuration::Published(store) => store.upgrade(),
            Configuration::None | Configuration::Claimed => None,
        }
    }

    /// Refuse a bind on a coordinator over a store other than the configured one, and any
    /// bind while a configuration runs: the wallet would read that coordinator's store for its
    /// batches and lose sight of the ones it keeps in its manager's. `store` is the store of
    /// the coordinator the bind names. A configured store that has closed refuses nothing.
    pub(crate) fn admit_bind_on(
        &self,
        store: *const dyn PendingBatchStore,
    ) -> Result<(), PlatformWalletError> {
        let refusal = match &*lock(&self.0) {
            Configuration::None => return Ok(()),
            Configuration::Claimed => {
                "this wallet's manager is configuring its shielded coordinator; a wallet binds \
                 on that one once it is configured"
            }
            Configuration::Published(configured) => {
                if configured.strong_count() == 0 || std::ptr::addr_eq(configured.as_ptr(), store) {
                    return Ok(());
                }
                "this wallet's manager configured another shielded coordinator, whose store \
                 keeps the wallet's batches; a wallet has one coordinator"
            }
        };
        Err(PlatformWalletError::InvalidParameter(refusal.to_string()))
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

    /// Attach `store` in place of whatever the wallet kept its batches in until now, under the
    /// guard of [`Self::replacing`].
    pub(crate) fn attach(&self, store: Arc<dyn PendingBatchStore>) {
        *lock(&self.store) = Some(store);
    }

    /// Whether a store other than `store` is attached, whatever type each is seen through: the
    /// wallet then keeps its batches there and not in `store`.
    pub(crate) fn keeps_elsewhere(&self, store: &dyn PendingBatchStore) -> bool {
        lock(&self.store)
            .as_ref()
            .is_some_and(|attached| !std::ptr::addr_eq(Arc::as_ptr(attached), store))
    }

    /// The one lock of the batch `intent_id` in this wallet, over its live handles and its kept
    /// record. The record in the store is the batch's only one: a handle, or a caller, holds a
    /// copy that may be old. So every step that writes the record takes this lock, reads the
    /// record from the store, changes that and writes it, and one that finds no record left,
    /// because a proof settled the batch, does not write it again. Only signing a batch for
    /// the first time adds one.
    ///
    /// What the record says of the batch's sends ([`PendingBatch::refused_on_arrival`])
    /// follows two more rules, so that it never says that every send was refused while one is
    /// under way or after one a node may have admitted:
    ///
    /// - before anything is sent the record is written as one a node may hold, always: no
    ///   answer held in memory, in the record or in the SDK, makes that write unneeded;
    /// - any other write takes the SDK's answer at that moment, not one read before an await.
    ///
    /// Taken before the gate.
    pub(crate) async fn sending(&self, intent_id: [u8; 32]) -> OwnedMutexGuard<()> {
        let of_batch = {
            let mut sends = lock(&self.sends);
            sends.retain(|_, of_batch| of_batch.strong_count() > 0);
            match sends.get(&intent_id).and_then(Weak::upgrade) {
                Some(of_batch) => of_batch,
                None => {
                    let of_batch = Arc::default();
                    sends.insert(intent_id, Arc::downgrade(&of_batch));
                    of_batch
                }
            }
        };
        of_batch.lock_owned().await
    }

    /// Admit a write of `record` into `store`, returning the guard to hold across it. An
    /// unresolved record is refused in a store other than the attached one; a resolved one
    /// leaves whatever store holds it, and takes no guard.
    pub(crate) async fn admit(
        &self,
        store: &dyn PendingBatchStore,
        record: &PendingBatch,
    ) -> Result<Option<RwLockReadGuard<'_, ()>>, PlatformWalletError> {
        if record.is_resolved() {
            return Ok(None);
        }
        let admitted = self.gate.read().await;
        if self.keeps_elsewhere(store) {
            return Err(other_store_error());
        }
        Ok(Some(admitted))
    }
}
