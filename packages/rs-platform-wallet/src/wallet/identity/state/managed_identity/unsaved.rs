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
//! it is given. When the store refuses them they stay owed, on the identity,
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
//! Four paths store the snapshot themselves, because each answers for its own store: the
//! balance refresh, a DPNS give-up and the contact-profile sweep store it durably, and a recorded
//! payment is taken back when its store fails so that the sweep which found it records it again.

use std::collections::{BTreeMap, BTreeSet};

use dpp::identity::KeyID;

use super::identity_ops::pubkey_hash_of;
use super::ManagedIdentity;
use crate::changeset::{
    IdentityKeyEntry, IdentityKeysChangeSet, PersistenceError, PlatformWalletChangeSet,
};
use crate::wallet::persister::WalletPersister;
use dpp::identity::accessors::IdentityGettersV0;

/// What of a [`ManagedIdentity`] the store has not taken.
#[derive(Debug, Clone, Default)]
pub(super) struct Unsaved {
    /// The store holds an older snapshot of the identity than the wallet, or none.
    record: bool,
    /// Key rows the store has not taken. Each keeps the derivation breadcrumb it was first
    /// handed over with: a later row for the same key that carries none (a disable, a raised
    /// limit) relies on the store already holding it, which it does not while the row is owed.
    keys: BTreeMap<KeyID, IdentityKeyEntry>,
    /// Key rows whose removal the store has not taken.
    removed_keys: BTreeSet<KeyID>,
}

impl Unsaved {
    fn is_empty(&self) -> bool {
        !self.record && self.keys.is_empty() && self.removed_keys.is_empty()
    }

    fn owe_keys(&mut self, keys: IdentityKeysChangeSet) {
        for (_, key_id) in keys.removed {
            self.keys.remove(&key_id);
            self.removed_keys.insert(key_id);
        }
        for ((_, key_id), mut entry) in keys.upserts {
            if let Some(owed) = self.keys.get(&key_id) {
                entry.wallet_id = entry.wallet_id.or(owed.wallet_id);
                entry.derivation_indices = entry.derivation_indices.or(owed.derivation_indices);
            }
            self.removed_keys.remove(&key_id);
            self.keys.insert(key_id, entry);
        }
    }

    /// A store took the identity's snapshot by a path of its own (the balance refresh stores it
    /// durably): the record is no longer owed, the key rows still are.
    pub(super) fn record_stored(&mut self) {
        self.record = false;
    }
}

impl ManagedIdentity {
    /// Whether the store holds less of this identity than the wallet does.
    pub(crate) fn has_unsaved_changes(&self) -> bool {
        !self.unsaved.is_empty()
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
            ..Default::default()
        })?;
        self.unsaved = Unsaved::default();
        Ok(())
    }

    /// The owed key rows, each with the key as the identity holds it now. A row whose key the
    /// identity no longer holds is left out: the key was removed since, and storing the row would
    /// bring it back.
    fn owed_keys(&self) -> IdentityKeysChangeSet {
        let identity_id = self.id();
        let held = self.identity.public_keys();
        let upserts = self
            .unsaved
            .keys
            .iter()
            .filter_map(|(key_id, owed)| {
                let key = held.get(key_id)?;
                let mut entry = owed.clone();
                entry.public_key_hash = pubkey_hash_of(key);
                entry.public_key = key.clone();
                Some(((identity_id, *key_id), entry))
            })
            .collect();
        let removed = self
            .unsaved
            .removed_keys
            .iter()
            .filter(|key_id| !held.contains_key(key_id))
            .map(|key_id| (identity_id, *key_id))
            .collect();
        IdentityKeysChangeSet { upserts, removed }
    }
}

#[cfg(test)]
mod tests;
