//! The one way a wallet's changes reach its backend, in the order they were made.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use dashcore::{OutPoint, Txid};

use crate::changeset::changeset::{
    AssetLockChangeSet, AssetLockEntry, ChainTruncation, PlatformWalletChangeSet,
};
use crate::changeset::merge::Merge;
use crate::changeset::traits::{PersistenceError, PersistenceErrorKind, PlatformWalletPersistence};
use crate::wallet::platform_wallet::WalletId;

/// The changes of every wallet on one backend: a [`WalletCommits`] each.
pub(crate) struct CommitQueue {
    backend: Arc<dyn PlatformWalletPersistence>,
    wallets: Mutex<BTreeMap<WalletId, Arc<WalletCommits>>>,
    /// Per wallet id, held while a store of it runs. Kept when the wallet is removed, so a store
    /// that outlives its registration still comes before those of the next one, and is still seen
    /// by [`Self::settle_all`].
    turns: Mutex<BTreeMap<WalletId, Turn>>,
}

type Turn = Arc<Mutex<()>>;

/// Commits one registration's changes to the backend, holding the ones it owes.
///
/// A backend commits a change or keeps nothing of it
/// ([`PlatformWalletPersistence::store`]). Some callers can take their change back when it is
/// refused ([`Self::commit`]). Others already hold it in memory and cannot
/// ([`Self::commit_or_owe`]): after a failure that allows the same change again
/// ([`PersistenceError::is_reissuable`]) theirs is owed, and written before
/// anything later of that wallet, so an older state never lands over a newer one and a sync
/// position never lands before owed rows it covers. A change the backend refuses for good, at once
/// or when it is written again, is dropped: the same call would keep failing, and would block
/// everything after it. Only what a registration must store first is kept, and does block it
/// ([`CommitQueue::register_owing`]).
///
/// What is owed is in memory only; a restart forgets it, as it forgets the positions that would
/// have covered it.
pub(crate) struct WalletCommits {
    wallet_id: WalletId,
    backend: Arc<dyn PlatformWalletPersistence>,
    turn: Turn,
    /// Set when the wallet is removed: no store starts after it, except of a fork it owes. One
    /// already in the backend still lands.
    retired: AtomicBool,
    /// Oldest first. Taken with the turn held.
    owed: Mutex<VecDeque<Owed>>,
    /// Set when an owed change was dropped, because the backend refused it for good or panicked:
    /// memory holds what the disk never will, until the wallet is loaded again.
    lost: AtomicBool,
    /// The identity slot a resume took for a registration lock, once it is stored
    /// ([`Self::commit_registration_slot`]). Read and written with the turn held.
    registration_slots: Mutex<BTreeMap<OutPoint, u32>>,
    /// Transactions the backend removed with a fork, until the wallet follows in memory
    /// ([`Self::forget_unmined`]). A snapshot of an identity carries its payments, and one from
    /// before then would store a payment as confirmed again, so until then every change is stored
    /// and owed without those confirmations.
    unmined: Mutex<BTreeSet<Txid>>,
}

/// A write a wallet owes its backend.
enum Owed {
    Changes(Box<PlatformWalletChangeSet>),
    /// What nothing later of the wallet may be stored without ([`CommitQueue::register_owing`]).
    /// Stays owed after every refusal, also one for good.
    First(Box<PlatformWalletChangeSet>),
    /// Kept apart from the changes, which could not be merged across it.
    Truncation(ChainTruncation),
}

/// What became of the changes a wallet owed. Ordered from best to worst.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Settlement {
    /// Nothing is owed.
    Stored,
    /// Nothing is owed any more, but a change that was is lost: the backend refused it for good.
    Lost,
    /// The backend still refuses them.
    Owed,
    /// A store of the wallet has not returned, and may never.
    Running,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl CommitQueue {
    pub(crate) fn new(backend: Arc<dyn PlatformWalletPersistence>) -> Self {
        Self {
            backend,
            wallets: Mutex::default(),
            turns: Mutex::default(),
        }
    }

    /// The backend, for reads. A write goes through the queue, or it could overtake what is owed.
    pub(crate) fn backend(&self) -> &dyn PlatformWalletPersistence {
        self.backend.as_ref()
    }

    /// The commits of a wallet as it is registered under `wallet_id`: called where the wallet
    /// manager takes the wallet in, under the same lock, as [`Self::retire`] is where it goes out.
    pub(crate) fn register(&self, wallet_id: WalletId) -> Arc<WalletCommits> {
        self.register_owing(wallet_id, PlatformWalletChangeSet::default())
    }

    /// [`Self::register`] a wallet that stores nothing until `first` is on disk, because something
    /// stored before it would do harm. Writes nothing itself.
    ///
    /// For as long as the backend refuses `first`, every other write of the wallet fails as
    /// [`PersistenceErrorKind::Transient`], which is what it is for that write, and the ones that
    /// can be owed are. Nothing bounds those, as nothing does while a backend answers every write
    /// that way: they are dropped with the process or the wallet. A wallet that is removed
    /// meanwhile forgets `first` too, so whoever registers the wallet next has to find it again.
    pub(crate) fn register_owing(
        &self,
        wallet_id: WalletId,
        first: PlatformWalletChangeSet,
    ) -> Arc<WalletCommits> {
        let commits = self.unregistered(wallet_id);
        if !first.is_empty() {
            locked(&commits.owed).push_back(Owed::First(Box::new(first)));
        }
        let commits = Arc::new(commits);
        locked(&self.wallets).insert(wallet_id, Arc::clone(&commits));
        commits
    }

    /// The commits of the wallet registered under `wallet_id` now.
    pub(crate) fn registered(&self, wallet_id: &WalletId) -> Option<Arc<WalletCommits>> {
        locked(&self.wallets).get(wallet_id).map(Arc::clone)
    }

    /// Commits under an id no wallet is registered for yet, to be dropped by the caller.
    pub(crate) fn unregistered(&self, wallet_id: WalletId) -> WalletCommits {
        WalletCommits {
            wallet_id,
            backend: Arc::clone(&self.backend),
            turn: Arc::clone(locked(&self.turns).entry(wallet_id).or_default()),
            retired: AtomicBool::new(false),
            owed: Mutex::default(),
            lost: AtomicBool::new(false),
            registration_slots: Mutex::default(),
            unmined: Mutex::default(),
        }
    }

    /// [`WalletCommits::try_settle`] every wallet, and answer with the worst outcome. A store of a
    /// removed wallet that has not returned counts too.
    pub(crate) fn settle_all(&self) -> Settlement {
        let turns: Vec<_> = locked(&self.turns)
            .iter()
            .map(|(wallet_id, turn)| (*wallet_id, Arc::clone(turn)))
            .collect();
        turns
            .iter()
            .map(|(wallet_id, turn)| match self.registered(wallet_id) {
                Some(commits) => commits.try_settle(),
                None if matches!(turn.try_lock(), Err(TryLockError::WouldBlock)) => {
                    Settlement::Running
                }
                None => Settlement::Stored,
            })
            .max()
            .unwrap_or(Settlement::Stored)
    }

    /// Start no more stores of the wallet being removed, and forget what it owes. A fork is the
    /// exception: the store holds the replaced blocks for whoever loads the wallet next. Never
    /// waits for the backend: the caller holds the wallet manager.
    pub(crate) fn retire(&self, wallet_id: &WalletId) {
        if let Some(commits) = locked(&self.wallets).remove(wallet_id) {
            commits.retired.store(true, Ordering::SeqCst);
        }
    }
}

impl WalletCommits {
    pub(crate) fn wallet_id(&self) -> WalletId {
        self.wallet_id
    }

    pub(crate) fn backend(&self) -> &dyn PlatformWalletPersistence {
        self.backend.as_ref()
    }

    /// Commit `changeset`: on `Ok` it is on disk, on `Err` nothing of it is, now or later. The
    /// exceptions are [`PersistenceErrorKind::Unsettled`] and a [`PersistenceErrorKind::Fatal`]
    /// from a host whose commit or rollback failed: a restart may find it.
    pub(crate) fn commit(
        &self,
        mut changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.in_order(|backend| {
            self.keep_registration_slots(&mut changeset);
            self.unconfirm_unmined(&mut changeset);
            backend.store(self.wallet_id, changeset)
        })
    }

    /// The transactions the backend removed with a fork and the wallet has not followed yet.
    pub(crate) fn unmined(&self) -> BTreeSet<Txid> {
        locked(&self.unmined).clone()
    }

    /// `txids` are unconfirmed in memory now. Called with the wallet manager held, as every
    /// snapshot is taken and committed, so none from before is still on its way.
    pub(crate) fn forget_unmined(&self, txids: &BTreeSet<Txid>) {
        locked(&self.unmined).retain(|txid| !txids.contains(txid));
    }

    fn unconfirm_unmined(&self, changeset: &mut PlatformWalletChangeSet) {
        let unmined = locked(&self.unmined);
        if unmined.is_empty() {
            return;
        }
        let snapshots = changeset
            .identities
            .iter_mut()
            .flat_map(|identities| identities.identities.values_mut())
            .map(|identity| &mut identity.dashpay_payments);
        let overlays = changeset
            .dashpay_payments_overlay
            .iter_mut()
            .flat_map(BTreeMap::values_mut);
        for payments in snapshots.chain(overlays) {
            for txid in unmined.iter() {
                if let Some(payment) = payments.get_mut(&txid.to_string()) {
                    payment.unconfirm();
                }
            }
        }
    }

    fn store_truncation(
        &self,
        truncation: &ChainTruncation,
    ) -> Result<Option<Vec<Txid>>, PersistenceError> {
        let removed = self
            .backend
            .store_chain_truncation(self.wallet_id, truncation)?;
        locked(&self.unmined).extend(removed.iter().flatten());
        Ok(removed)
    }

    /// Run a `write` that is dropped, and so lost, if the backend panics in it. Called with the
    /// turn held.
    fn lost_if_it_panics<T>(&self, write: impl FnOnce() -> T) -> T {
        let lost = self.lost.swap(true, Ordering::SeqCst);
        let written = write();
        self.lost.store(lost, Ordering::SeqCst);
        written
    }

    /// [`Self::commit`] `lock`, a registration lock with the identity slot a resume takes for it.
    ///
    /// A chain event read before may still be on its way here with a snapshot of the lock from
    /// before it had this slot. Once this is on disk, every snapshot is stored with it.
    pub(crate) fn commit_registration_slot(
        &self,
        lock: AssetLockEntry,
    ) -> Result<(), PersistenceError> {
        let (out_point, slot) = (lock.out_point, lock.identity_index);
        let mut locks = AssetLockChangeSet::default();
        locks.asset_locks.insert(out_point, lock);
        self.in_order(|backend| {
            backend.store(
                self.wallet_id,
                PlatformWalletChangeSet {
                    asset_locks: Some(locks),
                    ..Default::default()
                },
            )?;
            locked(&self.registration_slots).insert(out_point, slot);
            Ok(())
        })
    }

    fn keep_registration_slots(&self, changeset: &mut PlatformWalletChangeSet) {
        let Some(locks) = changeset.asset_locks.as_mut() else {
            return;
        };
        let slots = locked(&self.registration_slots);
        for (out_point, lock) in locks.asset_locks.iter_mut() {
            if let Some(slot) = slots.get(out_point) {
                lock.identity_index = *slot;
            }
        }
    }

    /// Commit `changeset`, or owe it when the backend may take it later. The failure is returned
    /// either way, for a log.
    pub(crate) fn commit_or_owe(
        &self,
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        self.commit_or_owe_part(changeset, |changeset| changeset)
    }

    /// [`Self::commit_or_owe`], owing only the `part` of `changeset` that stays true when it is
    /// written later.
    pub(crate) fn commit_or_owe_part(
        &self,
        mut changeset: PlatformWalletChangeSet,
        part: impl FnOnce(PlatformWalletChangeSet) -> PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        let _turn = locked(&self.turn);
        self.keep_registration_slots(&mut changeset);
        let mut owed = locked(&self.owed);
        let refused = self.write_after_owed(&mut owed, |backend| {
            self.unconfirm_unmined(&mut changeset);
            backend.store(self.wallet_id, changeset.clone())
        });
        if refused.as_ref().is_err_and(PersistenceError::is_reissuable) {
            // Not done above when an older change was refused again. This one may wait until the
            // wallet has followed the fork.
            self.unconfirm_unmined(&mut changeset);
            let part = part(changeset);
            if !part.is_empty() {
                owed.push_back(Owed::Changes(Box::new(part)));
            }
        }
        refused
    }

    /// [`Self::commit_or_owe`] for a fork: the wallet already follows it in memory. The answer is
    /// the one of [`PlatformWalletPersistence::store_chain_truncation`], also once the wallet is
    /// removed.
    pub(crate) fn commit_or_owe_truncation(
        &self,
        truncation: ChainTruncation,
    ) -> Result<Option<Vec<Txid>>, PersistenceError> {
        let _turn = locked(&self.turn);
        let mut owed = locked(&self.owed);
        let answer = self
            .write_owed(&mut owed)
            .and_then(|()| self.lost_if_it_panics(|| self.store_truncation(&truncation)));
        match &answer {
            Ok(_) => {}
            Err(error) if error.is_reissuable() => owed.push_back(Owed::Truncation(truncation)),
            // The backend keeps the records of blocks that are gone, as when it drops an owed fork.
            Err(_) => self.lost.store(true, Ordering::SeqCst),
        }
        answer
    }

    /// Offer the backend what the wallet owes again. Whether a fork is still among it.
    pub(crate) fn still_owes_a_fork(&self) -> bool {
        let _turn = locked(&self.turn);
        let mut owed = locked(&self.owed);
        if let Err(error) = self.write_owed(&mut owed) {
            tracing::debug!(
                wallet_id = %hex::encode(self.wallet_id),
                %error,
                "the store still refuses what the wallet owes it"
            );
        }
        owed.iter()
            .any(|write| matches!(write, Owed::Truncation(_)))
    }

    /// Run a write of the backend's own once everything owed is on disk. When it cannot be put
    /// there now, that failure is the answer and `write` does not run.
    pub(crate) fn in_order(
        &self,
        write: impl FnOnce(&dyn PlatformWalletPersistence) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        let _turn = locked(&self.turn);
        self.write_after_owed(&mut locked(&self.owed), write)
    }

    fn write_after_owed<T>(
        &self,
        owed: &mut VecDeque<Owed>,
        write: impl FnOnce(&dyn PlatformWalletPersistence) -> Result<T, PersistenceError>,
    ) -> Result<T, PersistenceError> {
        let settled = self.write_owed(owed);
        self.refuse_once_retired()?;
        settled?;
        write(self.backend.as_ref())
    }

    /// Write what is owed: `Ok` once nothing is, and nothing that was is lost.
    pub(crate) fn settle(&self) -> Result<(), PersistenceError> {
        self.in_order(|_| {
            if self.has_lost_a_change() {
                return Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Fatal,
                    format!(
                        "a change of wallet {} was refused for good after it was to be stored \
                         later, and is lost",
                        hex::encode(self.wallet_id)
                    ),
                ));
            }
            Ok(())
        })
    }

    /// [`Self::settle`] without waiting for a store that is running, logging what stays owed.
    pub(crate) fn try_settle(&self) -> Settlement {
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                tracing::error!(
                    wallet_id = %hex::encode(self.wallet_id),
                    "a store of this wallet has not returned; what it owes is not stored"
                );
                return Settlement::Running;
            }
        };
        let mut owed = locked(&self.owed);
        match self.write_owed(&mut owed) {
            Ok(()) if self.has_lost_a_change() => Settlement::Lost,
            Ok(()) => Settlement::Stored,
            Err(error) => {
                tracing::error!(
                    wallet_id = %hex::encode(self.wallet_id),
                    owed = owed.len(),
                    %error,
                    "changes the store refused are still not stored"
                );
                Settlement::Owed
            }
        }
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::SeqCst)
    }

    fn has_lost_a_change(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    /// Not retryable: the registration does not come back.
    fn refuse_once_retired(&self) -> Result<(), PersistenceError> {
        if self.is_retired() {
            return Err(PersistenceError::backend_with_kind(
                PersistenceErrorKind::Fatal,
                format!(
                    "wallet {} was removed; its handle stores nothing more",
                    hex::encode(self.wallet_id)
                ),
            ));
        }
        Ok(())
    }

    fn write_owed(&self, owed: &mut VecDeque<Owed>) -> Result<(), PersistenceError> {
        // Taken out while it is written, so one whose store panics is not tried again.
        while let Some(write) = owed.pop_front() {
            if self.is_retired() && !matches!(write, Owed::Truncation(_)) {
                continue;
            }
            let written = self.lost_if_it_panics(|| match &write {
                Owed::Changes(changeset) | Owed::First(changeset) => {
                    self.backend.store(self.wallet_id, (**changeset).clone())
                }
                Owed::Truncation(truncation) => self.store_truncation(truncation).map(|_| {
                    // Now, not when they are written: that may be after the wallet has followed.
                    for later in owed.iter_mut() {
                        if let Owed::Changes(changeset) = later {
                            self.unconfirm_unmined(changeset);
                        }
                    }
                }),
            });
            match written {
                Ok(()) => {}
                Err(error) if matches!(write, Owed::First(_)) => {
                    owed.push_front(write);
                    // The caller's own change was not offered: nothing of it is stored, whatever
                    // became of this one, and it is not refused for good.
                    return Err(PersistenceError::backend_with_kind(
                        PersistenceErrorKind::Transient,
                        format!(
                            "the stored copy of an earlier payment could not be deleted, and the \
                             wallet stores nothing new before that: {error}"
                        ),
                    ));
                }
                Err(error) if error.is_reissuable() => {
                    owed.push_front(write);
                    return Err(error);
                }
                Err(error) => {
                    self.lost.store(true, Ordering::SeqCst);
                    tracing::error!(
                        wallet_id = %hex::encode(self.wallet_id),
                        %error,
                        "a change the store refused before is now refused for good, and is dropped"
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
