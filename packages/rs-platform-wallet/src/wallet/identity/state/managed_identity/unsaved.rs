//! The one place a [`ManagedIdentity`]'s record reaches the store, and what
//! the store still owes it.
//!
//! An identity's record is mostly what Platform already holds: a key an
//! update added, a name a registration acquired, a profile a write published.
//! The wallet keeps such a change in memory whether or not the store takes
//! it, since forgetting it would have the wallet act on an older state than
//! the network's. What it must not do is forget that the store is behind.
//!
//! [`ManagedIdentity::save`] stores the identity's snapshot and the key rows
//! it is given, and names the profile when that changed, since a snapshot
//! without one reads the same for a removed profile and for one never read.
//! When the store refuses them they stay owed, on the identity,
//! and go with the next save of that identity or the next
//! [`ManagedIdentity::save_owed`], which the wallet calls as it refreshes
//! balances. What is owed is a list of what to store, never a copy of it: the
//! values are read from the identity when they are stored, so a retry writes
//! the identity as it is then and cannot put an older state over a newer one.
//!
//! The wallet's commit queue ([`WalletPersister::store_or_owe`]) already writes a change the store
//! refused for now before anything later, and drops one the store refused for good. A save goes
//! through it, for that order, and stays owed here after either refusal until a store succeeds. A
//! retry does not queue another copy ([`WalletPersister::store`]).
//!
//! Seven paths store the snapshot themselves, because each answers for its own store. The balance
//! refresh and the contact-profile sweep keep a debt of their own. A DPNS give-up and a payment a
//! sweep found take their change back when it is refused. A DPNS name update and a sent payment
//! take it back when it is refused for good, and leave it to the commit queue when it is refused
//! for now. An identity adopted from an asset lock is stored again while its lock stays unconsumed.
//! A payment history stored again for a host reports a refusal to that host, and settles nothing.

use std::collections::BTreeMap;

use super::ManagedIdentity;
use crate::changeset::{IdentityKeysChangeSet, Merge, PersistenceError, PlatformWalletChangeSet};
use crate::wallet::persister::WalletPersister;
use dpp::identity::accessors::IdentityGettersV0;

/// What of a [`ManagedIdentity`] the store has not taken.
#[derive(Debug, Clone, Default)]
pub(super) struct Unsaved {
    /// The store holds an older snapshot of the identity than the wallet, or none.
    record: bool,
    /// The store was not told of the last change of the profile, which it hears of only from a
    /// changeset that names it ([`PlatformWalletChangeSet::dashpay_profiles`]).
    profile: bool,
    /// Key rows and key removals the store has not taken. A later row for the same key that
    /// carries no derivation breadcrumb (a disable, a raised limit) relies on the store already
    /// holding it, which it does not while the row is owed: merging the two keeps it.
    keys: IdentityKeysChangeSet,
}

impl Unsaved {
    fn is_empty(&self) -> bool {
        !self.record && !self.profile && self.keys.is_empty()
    }

    fn owe_keys(&mut self, keys: IdentityKeysChangeSet) {
        for row in &keys.removed {
            self.keys.upserts.remove(row);
        }
        for row in keys.upserts.keys() {
            self.keys.removed.remove(row);
        }
        self.keys.merge(keys);
    }
}

impl ManagedIdentity {
    /// Whether the store holds less of this identity than the wallet does.
    pub(crate) fn has_unsaved_changes(&self) -> bool {
        !self.unsaved.is_empty()
    }

    /// The store took this identity's snapshot by a path of its own: the record is no longer owed,
    /// the key rows and the change of the profile still are.
    pub(crate) fn note_snapshot_stored(&mut self) {
        self.unsaved.record = false;
    }

    /// Store this identity's snapshot and `keys`, with whatever an earlier save was refused.
    ///
    /// The change is already in memory and stays there. On `Err` the store took none of this
    /// round, and all of it is owed: the next save of this identity, or
    /// [`Self::save_owed`], stores it again.
    pub(crate) fn save(
        &mut self,
        keys: Option<IdentityKeysChangeSet>,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.save_by(keys, |changeset| persister.store_or_owe(changeset))
    }

    /// [`Self::save`] through `store`.
    pub(super) fn save_by(
        &mut self,
        keys: Option<IdentityKeysChangeSet>,
        store: impl FnOnce(PlatformWalletChangeSet) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        let with_keys = keys.is_some();
        self.unsaved.record = true;
        self.unsaved.owe_keys(keys.unwrap_or_default());
        self.store_owed(with_keys, store)
    }

    /// [`Self::save`] for a change whose caller has no error to return: a refusal is logged.
    pub(super) fn save_or_log(&mut self, persister: &WalletPersister) {
        if let Err(error) = self.save(None, persister) {
            tracing::error!(
                identity = %self.id(),
                %error,
                "Failed to persist changeset; the change is kept and stored again later"
            );
        }
    }

    /// [`Self::save_or_log`] for a changed profile, which the changeset names.
    pub(super) fn save_profile_or_log(&mut self, persister: &WalletPersister) {
        self.unsaved.profile = true;
        self.save_or_log(persister);
    }

    /// Store what an earlier save was refused, if anything.
    pub(crate) fn save_owed(
        &mut self,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        if self.unsaved.is_empty() {
            return Ok(());
        }
        self.store_owed(false, |changeset| persister.store(changeset))
    }

    fn store_owed(
        &mut self,
        with_keys: bool,
        store: impl FnOnce(PlatformWalletChangeSet) -> Result<(), PersistenceError>,
    ) -> Result<(), PersistenceError> {
        let keys = self.owed_keys();
        store(PlatformWalletChangeSet {
            identities: Some(self.snapshot_changeset()),
            identity_keys: (with_keys || !keys.upserts.is_empty() || !keys.removed.is_empty())
                .then_some(keys),
            dashpay_profiles: self
                .unsaved
                .profile
                .then(|| BTreeMap::from([(self.id(), self.dashpay.profile.clone())])),
            ..Default::default()
        })?;
        self.unsaved = Unsaved::default();
        Ok(())
    }

    /// The owed key rows, each with the key as the identity holds it now. A row whose key the
    /// identity no longer holds is left out: the key was removed since, and storing the row would
    /// bring it back.
    fn owed_keys(&self) -> IdentityKeysChangeSet {
        let held = self.identity.public_keys();
        let mut owed = self.unsaved.keys.clone();
        owed.upserts
            .retain(|(_, key_id), _| held.contains_key(key_id));
        owed.removed
            .retain(|(_, key_id)| !held.contains_key(key_id));
        if !owed.upserts.is_empty() {
            let mut current = self.keys_snapshot_changeset();
            current
                .upserts
                .retain(|row, _| owed.upserts.contains_key(row));
            owed.merge(current);
        }
        owed
    }
}

#[cfg(test)]
mod tests;
