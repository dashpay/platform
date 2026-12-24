//! Replay path — apply persisted
//! [`IdentityEntry`](crate::changeset::IdentityEntry) rows back onto
//! an in-memory [`IdentityManager`].

use super::{IdentityLocation, IdentityManager};
use crate::changeset::{IdentityEntry, IdentityKeyEntry};
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, KeyID};
use dpp::prelude::Identifier;
use key_wallet::Network;
use std::collections::BTreeMap;

impl IdentityManager {
    pub(crate) fn apply_identity_entry(&mut self, entry: IdentityEntry) {
        use dpp::identity::accessors::IdentitySettersV0;

        let id = entry.id;

        // Observed first and taken into the wallet later: the later row says where it belongs.
        if let (Some(IdentityLocation::OutOfWallet), Some(wallet_id), Some(identity_index)) = (
            self.location_index().get(&id).copied(),
            entry.wallet_id,
            entry.identity_index,
        ) {
            if let Err(error) = self.take_observed_into_wallet(&id, identity_index, wallet_id) {
                tracing::warn!(
                    identity = %id,
                    identity_index,
                    %error,
                    "an identity entry of the wallet leaves the identity observed during apply"
                );
            }
        }

        if let Some(existing) = self.locate_mut(&id) {
            if entry.revision >= existing.identity.revision() {
                existing.restore_persisted_balance(
                    entry.balance,
                    entry.last_updated_balance_block_time,
                );
                existing.identity.set_revision(entry.revision);
            }
            existing.last_synced_keys_block_time = entry.last_synced_keys_block_time;
            existing.status = entry.status;
            *existing.dashpay_profile_mut() = entry.dashpay_profile;
            existing.dpns_names = entry.dpns_names;
            existing.contested_dpns_names = entry.contested_dpns_names;
            existing
                .dashpay_payments_mut()
                .extend(entry.dashpay_payments);
            // Restored through `restore_dashpay_contact_profile`.
            for (contact_id, persisted) in entry.contact_profiles {
                existing.restore_dashpay_contact_profile(contact_id, persisted);
            }
            for sender in entry.ignored_senders {
                existing.apply_ignored_sender(sender);
            }
            return;
        }

        let identity = Identity::V0(IdentityV0 {
            id: entry.id,
            public_keys: BTreeMap::new(),
            balance: entry.balance,
            revision: entry.revision,
        });

        match entry.wallet_id {
            Some(wallet_id) => {
                // Wallet-owned entries must carry a registration index;
                // the manager's invariant is that every entry in
                // `wallet_identities[wallet_id]` has a real bucket key.
                // A missing index here is a persistence bug — log and
                // skip rather than silently coercing to `0` (which would
                // collide with a real index-0 identity).
                let Some(registration_index) = entry.identity_index else {
                    tracing::warn!(
                        identity = %id,
                        wallet_id = %hex::encode(wallet_id),
                        "skipping wallet-owned identity entry with no identity_index during apply",
                    );
                    return;
                };

                let mut managed = ManagedIdentity::new(identity, registration_index);
                managed.last_updated_balance_block_time = entry.last_updated_balance_block_time;
                managed.last_synced_keys_block_time = entry.last_synced_keys_block_time;
                managed.status = entry.status;
                managed.wallet_id = Some(wallet_id);
                managed.dpns_names = entry.dpns_names;
                managed.contested_dpns_names = entry.contested_dpns_names;
                *managed.dashpay_profile_mut() = entry.dashpay_profile;
                *managed.dashpay_payments_mut() = entry.dashpay_payments;
                for (contact_id, persisted) in entry.contact_profiles {
                    managed.restore_dashpay_contact_profile(contact_id, persisted);
                }
                for sender in entry.ignored_senders {
                    managed.apply_ignored_sender(sender);
                }

                self.wallet_identities
                    .entry(wallet_id)
                    .or_default()
                    .insert(registration_index, managed);
                // Lockstep with the bucket insert above so the
                // side-index invariant holds across the replay path.
                self.location_index_insert(
                    id,
                    IdentityLocation::InWallet {
                        wallet_id,
                        registration_index,
                    },
                );
            }
            None => {
                let mut managed = ManagedIdentity::new_out_of_wallet(identity);
                managed.last_updated_balance_block_time = entry.last_updated_balance_block_time;
                managed.last_synced_keys_block_time = entry.last_synced_keys_block_time;
                managed.status = entry.status;
                managed.dpns_names = entry.dpns_names;
                managed.contested_dpns_names = entry.contested_dpns_names;
                *managed.dashpay_profile_mut() = entry.dashpay_profile;
                *managed.dashpay_payments_mut() = entry.dashpay_payments;
                for (contact_id, persisted) in entry.contact_profiles {
                    managed.restore_dashpay_contact_profile(contact_id, persisted);
                }
                for sender in entry.ignored_senders {
                    managed.apply_ignored_sender(sender);
                }

                self.out_of_wallet_identities.insert(id, managed);
                self.location_index_insert(id, IdentityLocation::OutOfWallet);
            }
        }
        self.unsaved_removals.remove(&id);
    }

    pub(crate) fn apply_identity_key_entry(&mut self, entry: IdentityKeyEntry, _network: Network) {
        use dpp::identity::accessors::IdentitySettersV0;

        if let Some(managed) = self.locate_mut(&entry.identity_id) {
            let mut keys = managed.identity.public_keys().clone();
            keys.insert(entry.public_key.id(), entry.public_key.clone());
            managed.identity.set_public_keys(keys);
        } else {
            tracing::warn!(
                identity = %entry.identity_id,
                key_id = entry.key_id,
                "skipping identity key entry during apply: identity not in wallet",
            );
        }
    }

    pub(crate) fn apply_identity_key_removal(&mut self, identity_id: &Identifier, key_id: KeyID) {
        if let Some(managed) = self.locate_mut(identity_id) {
            managed.identity.public_keys_mut().remove(&key_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changeset::IdentityEntry;
    use crate::wallet::identity::state::managed_identity::IdentityStatus;
    use std::collections::{BTreeMap, BTreeSet};

    fn entry(id: Identifier, labels: &[&str]) -> IdentityEntry {
        IdentityEntry {
            id,
            balance: 0,
            revision: 0,
            identity_index: None,
            last_updated_balance_block_time: None,
            last_synced_keys_block_time: None,
            dpns_names: Vec::new(),
            contested_dpns_names: labels.iter().map(|label| (*label).to_owned()).collect(),
            status: IdentityStatus::Unknown,
            wallet_id: None,
            dashpay_profile: None,
            dashpay_payments: BTreeMap::new(),
            contact_profiles: BTreeMap::new(),
            ignored_senders: BTreeSet::new(),
        }
    }

    #[test]
    fn contested_dpns_apply_replaces_canonical_snapshot_and_allows_empty() {
        let id = Identifier::from([0x52; 32]);
        let mut manager = IdentityManager::default();
        manager.apply_identity_entry(entry(id, &["old", "retained"]));
        manager.apply_identity_entry(entry(id, &["retained", "new"]));
        assert_eq!(
            manager
                .locate_mut(&id)
                .expect("identity must exist")
                .contested_dpns_names,
            ["retained", "new"]
        );

        manager.apply_identity_entry(entry(id, &[]));
        assert!(manager
            .locate_mut(&id)
            .expect("identity must exist")
            .contested_dpns_names
            .is_empty());
    }

    #[test]
    fn should_keep_an_owed_removal_when_a_replayed_entry_is_skipped() {
        let id = Identifier::from([0x58; 32]);
        let mut manager = IdentityManager::default();
        manager.unsaved_removals.insert(id);
        let mut without_index = entry(id, &[]);
        without_index.wallet_id = Some([9; 32]);

        manager.apply_identity_entry(without_index);
        assert!(manager.locate_mut(&id).is_none());
        assert!(manager.owes_the_store());

        manager.apply_identity_entry(entry(id, &[]));
        assert!(manager.locate_mut(&id).is_some());
        assert!(!manager.owes_the_store());
    }

    /// A persisted entry that replaces a cached contact profile drops that
    /// contact's proof-height watermark and keeps the others'.
    #[test]
    fn should_drop_the_proof_height_of_a_contact_profile_replaced_from_persistence() {
        use crate::wallet::identity::{ContactProfileEntry, DashPayProfile};

        let id = Identifier::from([0x53; 32]);
        let replaced = Identifier::from([0x54; 32]);
        let kept = Identifier::from([0x55; 32]);
        let mut manager = IdentityManager::default();
        manager.apply_identity_entry(entry(id, &[]));
        let (cache, heights, _) = manager
            .locate_mut(&id)
            .expect("identity must exist")
            .dashpay_contact_profile_sync_mut();
        cache.insert(
            replaced,
            ContactProfileEntry {
                profile: Some(DashPayProfile {
                    display_name: Some("Bobby".to_string()),
                    ..DashPayProfile::default()
                }),
                checked_at_ms: 5,
            },
        );
        heights.insert(replaced, 10);
        heights.insert(kept, 11);

        let mut persisted = entry(id, &[]);
        persisted.contact_profiles.insert(
            replaced,
            ContactProfileEntry {
                profile: Some(DashPayProfile::default()),
                checked_at_ms: 1,
            },
        );
        manager.apply_identity_entry(persisted);

        let (cache, heights, _) = manager
            .locate_mut(&id)
            .expect("identity must exist")
            .dashpay_contact_profile_sync_mut();
        assert_eq!(
            cache.get(&replaced).map(|e| e.checked_at_ms),
            Some(1),
            "a changed profile comes with its own check time"
        );
        assert_eq!(heights.get(&replaced), None);
        assert_eq!(heights.get(&kept), Some(&11));
    }

    /// A persisted entry that carries the cached contact profile unchanged
    /// keeps that contact's proof-height watermark, so a lower proof cannot
    /// revert the profile afterwards, and its later check time, so the
    /// contact is not due again early.
    #[test]
    fn should_keep_the_proof_height_of_a_contact_profile_replayed_unchanged() {
        use crate::wallet::identity::{ContactProfileEntry, DashPayProfile};

        let id = Identifier::from([0x56; 32]);
        let contact = Identifier::from([0x57; 32]);
        let cached = DashPayProfile {
            display_name: Some("Bobby".to_string()),
            ..DashPayProfile::default()
        };
        let mut manager = IdentityManager::default();
        manager.apply_identity_entry(entry(id, &[]));
        let (cache, heights, _) = manager
            .locate_mut(&id)
            .expect("identity must exist")
            .dashpay_contact_profile_sync_mut();
        cache.insert(
            contact,
            ContactProfileEntry {
                profile: Some(cached.clone()),
                checked_at_ms: 5,
            },
        );
        heights.insert(contact, 10);

        let mut persisted = entry(id, &[]);
        persisted.contact_profiles.insert(
            contact,
            ContactProfileEntry {
                profile: Some(cached.clone()),
                checked_at_ms: 1,
            },
        );
        manager.apply_identity_entry(persisted);

        let (cache, heights, _) = manager
            .locate_mut(&id)
            .expect("identity must exist")
            .dashpay_contact_profile_sync_mut();
        assert_eq!(heights.get(&contact), Some(&10));
        assert_eq!(
            cache.get(&contact).and_then(|e| e.profile.clone()),
            Some(cached)
        );
        assert_eq!(cache.get(&contact).map(|e| e.checked_at_ms), Some(5));
    }
}
