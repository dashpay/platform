//! The one way a wallet's changes reach its backend, in the order they were made.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use crate::changeset::changeset::PlatformWalletChangeSet;
use crate::changeset::merge::Merge;
use crate::changeset::traits::{PersistenceError, PlatformWalletPersistence};
use crate::wallet::platform_wallet::WalletId;

/// The changes of one wallet the backend refused for now, oldest first.
type Owed = Arc<Mutex<VecDeque<PlatformWalletChangeSet>>>;

/// Commits changes to a backend, holding the ones it owes.
///
/// A backend commits a change or keeps nothing of it
/// ([`PlatformWalletPersistence::store`]). Some callers can take their change back when it is
/// refused ([`Self::commit`]). Others already hold it in memory and cannot
/// ([`Self::commit_or_owe`]): after a transient failure theirs is owed, and written before
/// anything later of that wallet, so an older state never lands over a newer one and a sync
/// position never lands before owed rows it covers. A change the backend refuses for good, at once
/// or when it is written again, is dropped: the same call would keep failing, and would block
/// everything after it.
///
/// What is owed is in memory only; a restart forgets it, as it forgets the positions that would
/// have covered it.
pub(crate) struct CommitQueue {
    backend: Arc<dyn PlatformWalletPersistence>,
    wallets: Mutex<BTreeMap<WalletId, Owed>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CommitQueue {
    pub(crate) fn new(backend: Arc<dyn PlatformWalletPersistence>) -> Self {
        Self {
            backend,
            wallets: Mutex::default(),
        }
    }

    /// The backend, for reads. A write goes through the queue, or it could overtake what is owed.
    pub(crate) fn backend(&self) -> &dyn PlatformWalletPersistence {
        self.backend.as_ref()
    }

    fn owed(&self, wallet_id: WalletId) -> Owed {
        Arc::clone(locked(&self.wallets).entry(wallet_id).or_default())
    }

    /// Commit `changeset`: on `Ok` it is on disk, on `Err` nothing of it is, now or later.
    pub(crate) fn commit(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.in_order(wallet_id, |backend| backend.store(wallet_id, changeset))
    }

    /// Commit `changeset`, or owe it when the backend fails transiently. The failure is returned
    /// either way, for a log.
    pub(crate) fn commit_or_owe(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.commit_or_owe_part(wallet_id, changeset, |changeset| changeset)
    }

    /// [`Self::commit_or_owe`], owing only the `part` of `changeset` that stays true when it is
    /// written later.
    pub(crate) fn commit_or_owe_part(
        &self,
        wallet_id: WalletId,
        changeset: PlatformWalletChangeSet,
        part: impl FnOnce(PlatformWalletChangeSet) -> PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let owed = self.owed(wallet_id);
        let mut owed = locked(&owed);
        let refused = match self.write_owed(wallet_id, &mut owed) {
            Ok(()) => self.backend.store(wallet_id, changeset.clone()),
            blocked => blocked,
        };
        if refused.as_ref().is_err_and(PersistenceError::is_transient) {
            let part = part(changeset);
            if !part.is_empty() {
                owed.push_back(part);
            }
        }
        refused
    }

    /// Run a write of the backend's own once everything owed is on disk. When it cannot be put
    /// there now, that failure is the answer and `write` does not run.
    pub(crate) fn in_order(
        &self,
        wallet_id: WalletId,
        write: impl FnOnce(&dyn PlatformWalletPersistence) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        let owed = self.owed(wallet_id);
        let mut owed = locked(&owed);
        self.write_owed(wallet_id, &mut owed)?;
        write(self.backend.as_ref())
    }

    /// Write what is owed for `wallet_id`: `Ok` once nothing is.
    pub(crate) fn settle(&self, wallet_id: WalletId) -> Result<(), PersistenceError> {
        self.in_order(wallet_id, |_| Ok(()))
    }

    /// [`Self::settle`] every wallet that owes something, logging what stays owed. A wallet whose
    /// store is still running is left alone, as it may never return: `false` when there is one.
    pub(crate) fn settle_all(&self) -> bool {
        let mut all_returned = true;
        let wallets: Vec<(WalletId, Owed)> = locked(&self.wallets)
            .iter()
            .map(|(wallet_id, owed)| (*wallet_id, Arc::clone(owed)))
            .collect();
        for (wallet_id, owed) in wallets {
            let mut owed = match owed.try_lock() {
                Ok(owed) => owed,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => {
                    tracing::error!(
                        wallet_id = %hex::encode(wallet_id),
                        "a store of this wallet has not returned; what it owes is not stored"
                    );
                    all_returned = false;
                    continue;
                }
            };
            if let Err(error) = self.write_owed(wallet_id, &mut owed) {
                tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    %error,
                    "changes the store refused are still not stored"
                );
            }
        }
        all_returned
    }

    /// Try once more to write what is owed for `wallet_id`, then forget it: the wallet is being
    /// removed, and a later write would bring its rows back.
    pub(crate) fn retire(&self, wallet_id: WalletId) {
        let owed = locked(&self.wallets).remove(&wallet_id);
        if let Some(owed) = owed {
            let mut owed = locked(&owed);
            if let Err(error) = self.write_owed(wallet_id, &mut owed) {
                tracing::warn!(
                    wallet_id = %hex::encode(wallet_id),
                    dropped = owed.len(),
                    %error,
                    "changes the store refused are dropped with the removed wallet"
                );
                owed.clear();
            }
        }
    }

    fn write_owed(
        &self,
        wallet_id: WalletId,
        owed: &mut VecDeque<PlatformWalletChangeSet>,
    ) -> Result<(), PersistenceError> {
        // Taken out while it is written, so one whose store panics is not tried again.
        while let Some(changeset) = owed.pop_front() {
            match self.backend.store(wallet_id, changeset.clone()) {
                Ok(()) => {}
                Err(error) if error.is_transient() => {
                    owed.push_front(changeset);
                    return Err(error);
                }
                Err(error) => tracing::error!(
                    wallet_id = %hex::encode(wallet_id),
                    %error,
                    "a change the store refused before is now refused for good, and is dropped"
                ),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
