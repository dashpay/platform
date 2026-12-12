//! Storage and management of Dash Platform identities associated with a platform wallet.

mod accessors;
mod apply;
mod lifecycle;

use std::collections::{BTreeMap, BTreeSet};

use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;

pub(crate) use lifecycle::NewIdentityKeyOrigin;

use super::managed_identity::ManagedIdentity;
use crate::changeset::{IdentityManagerStartState, IdentityScanStateEntry};
use crate::wallet::platform_wallet::WalletId;

/// BIP-9 HD identity registration index.
pub type RegistrationIndex = u32;

/// Bucket location of an identity inside [`IdentityManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityLocation {
    OutOfWallet,
    InWallet {
        wallet_id: WalletId,
        registration_index: RegistrationIndex,
    },
}

/// Manages wallet-owned and observed identities plus O(log n) lookup and scan state.
#[derive(Debug, Clone, Default)]
pub struct IdentityManager {
    pub out_of_wallet_identities: BTreeMap<Identifier, ManagedIdentity>,
    pub wallet_identities: BTreeMap<WalletId, BTreeMap<RegistrationIndex, ManagedIdentity>>,
    location_index: BTreeMap<Identifier, IdentityLocation>,
    identity_scan_states: BTreeMap<WalletId, IdentityScanStateEntry>,
    retained_private_payment_markers: BTreeSet<Identifier>,
}

impl From<IdentityManagerStartState> for IdentityManager {
    fn from(state: IdentityManagerStartState) -> Self {
        let IdentityManagerStartState {
            out_of_wallet_identities,
            wallet_identities,
            scan_states,
        } = state;

        let mut location_index = BTreeMap::new();
        for id in out_of_wallet_identities.keys() {
            location_index.insert(*id, IdentityLocation::OutOfWallet);
        }
        for (wallet_id, inner) in &wallet_identities {
            for (registration_index, managed) in inner {
                location_index.insert(
                    managed.identity.id(),
                    IdentityLocation::InWallet {
                        wallet_id: *wallet_id,
                        registration_index: *registration_index,
                    },
                );
            }
        }

        Self {
            out_of_wallet_identities,
            wallet_identities,
            location_index,
            identity_scan_states: scan_states,
            retained_private_payment_markers: BTreeSet::new(),
        }
    }
}

impl IdentityManager {
    #[inline]
    pub(super) fn location_index(&self) -> &BTreeMap<Identifier, IdentityLocation> {
        &self.location_index
    }

    #[inline]
    pub(super) fn location_index_insert(&mut self, id: Identifier, location: IdentityLocation) {
        self.location_index.insert(id, location);
    }

    #[inline]
    pub(super) fn location_index_remove(&mut self, id: &Identifier) -> Option<IdentityLocation> {
        self.location_index.remove(id)
    }

    pub(crate) fn locate_mut(&mut self, identity_id: &Identifier) -> Option<&mut ManagedIdentity> {
        match self.location_index.get(identity_id).copied()? {
            IdentityLocation::InWallet {
                wallet_id,
                registration_index,
            } => self
                .wallet_identities
                .get_mut(&wallet_id)?
                .get_mut(&registration_index),
            IdentityLocation::OutOfWallet => self.out_of_wallet_identities.get_mut(identity_id),
        }
    }

    /// Tombstone-only removal for replay (`crate::wallet::apply`), keeping `location_index` in sync.
    pub(crate) fn remove_for_apply(&mut self, identity_id: &Identifier) -> bool {
        let Some(location) = self.location_index.remove(identity_id) else {
            return false;
        };
        match location {
            IdentityLocation::InWallet {
                wallet_id,
                registration_index,
            } => {
                if let Some(inner) = self.wallet_identities.get_mut(&wallet_id) {
                    inner.remove(&registration_index);
                    if inner.is_empty() {
                        self.wallet_identities.remove(&wallet_id);
                    }
                }
            }
            IdentityLocation::OutOfWallet => {
                self.out_of_wallet_identities.remove(identity_id);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;

    use super::*;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};

    fn noop_persister() -> WalletPersister {
        WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
    }

    fn create_test_identity(id: Identifier) -> Identity {
        Identity::V0(IdentityV0 {
            id,
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    #[test]
    fn test_wallet_and_out_of_wallet_buckets_and_location_index() {
        let mut manager = IdentityManager::new();
        let wallet_id: WalletId = [9u8; 32];
        let owned = Identifier::from([1u8; 32]);
        let observed = Identifier::from([2u8; 32]);
        let p = noop_persister();

        manager
            .add_identity(create_test_identity(owned), 7, wallet_id, &p)
            .unwrap();
        assert_eq!(
            manager.wallet_identities.get(&wallet_id).map(|m| m.len()),
            Some(1)
        );
        assert!(manager.out_of_wallet_identities.is_empty());
        assert_eq!(
            manager.location_index().get(&owned).copied(),
            Some(IdentityLocation::InWallet {
                wallet_id,
                registration_index: 7
            })
        );
        let m = manager.identity(&owned).expect("present");
        assert_eq!((m.identity_index, m.wallet_id), (Some(7), Some(wallet_id)));
        assert_eq!(manager.identity_index(&owned), Some(7));
        assert_eq!(manager.highest_registration_index(&wallet_id), Some(7));

        manager
            .add_out_of_wallet_identity(create_test_identity(observed), &p)
            .unwrap();
        assert_eq!(manager.out_of_wallet_identities.len(), 1);
        assert_eq!(
            manager.location_index().get(&observed).copied(),
            Some(IdentityLocation::OutOfWallet)
        );
        let obs = manager.identity(&observed).expect("present");
        assert_eq!(
            (
                obs.wallet_id,
                obs.identity_index,
                manager.identity_index(&observed)
            ),
            (None, None, None)
        );

        // Wallet-scoped accessors exclude observed & other wallets.
        assert!(manager.wallet_identity(&wallet_id, &owned).is_some());
        assert!(manager.wallet_identity(&wallet_id, &observed).is_none());
        assert!(manager.wallet_identity(&[43u8; 32], &owned).is_none());
        assert_eq!(manager.wallet_identity_ids(&wallet_id), vec![owned]);
        assert!(manager.wallet_identity_mut(&wallet_id, &observed).is_none());
        assert!(manager.identity(&Identifier::from([0xFFu8; 32])).is_none());

        // Removals keep buckets & location_index in sync.
        assert_eq!(manager.remove_identity(&owned, &p).unwrap().id(), owned);
        assert!(!manager.wallet_identities.contains_key(&wallet_id));
        assert!(manager.location_index().get(&owned).is_none());
        assert!(manager.identity(&owned).is_none());
        assert!(manager.identity(&observed).is_some());

        assert_eq!(
            manager.remove_identity(&observed, &p).unwrap().id(),
            observed
        );
        assert!(manager.out_of_wallet_identities.is_empty());
        assert!(manager.location_index().is_empty());
        assert_eq!(manager.identity_count(), 0);
    }

    #[test]
    fn test_highest_registration_index_advances() {
        let mut manager = IdentityManager::new();
        let wallet_id: WalletId = [7u8; 32];
        let p = noop_persister();
        for (byte, idx) in [(1u8, 0), (2, 5), (3, 3)] {
            manager
                .add_identity(
                    create_test_identity(Identifier::from([byte; 32])),
                    idx,
                    wallet_id,
                    &p,
                )
                .unwrap();
        }
        assert_eq!(manager.highest_registration_index(&wallet_id), Some(5));
    }

    #[test]
    fn scan_verdicts_restore_and_fold_gaps_correctly() {
        let wallet: WalletId = [10u8; 32];
        // Unknown is not incomplete.
        let empty = IdentityManager::new();
        assert!(!empty.identity_scan_is_incomplete(&[42u8; 32]));
        assert!(empty.identity_scan_state(&[42u8; 32]).is_none());

        // Incomplete & complete verdicts survive restore.
        let mut s = IdentityManagerStartState::default();
        s.scan_states
            .insert(wallet, IdentityScanStateEntry::incomplete(0, 5, vec![1]));
        let mgr = IdentityManager::from(s);
        assert!(mgr.identity_scan_is_incomplete(&wallet));
        assert_eq!(
            mgr.identity_scan_state(&wallet).unwrap().failed_indices,
            vec![1]
        );

        let mut s = IdentityManagerStartState::default();
        s.scan_states
            .insert(wallet, IdentityScanStateEntry::completed(0, 6));
        assert!(!IdentityManager::from(s).identity_scan_is_incomplete(&wallet));

        // Suffix scan cannot erase an unresolved index; covering scan clears it.
        let mut mgr = IdentityManager::new();
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 3, vec![1]));
        let recorded = mgr.record_identity_scan(wallet, IdentityScanStateEntry::completed(3, 9));
        assert!(mgr.identity_scan_is_incomplete(&wallet));
        assert_eq!(recorded.failed_indices, vec![1]);
        assert_eq!(mgr.identity_scan_state(&wallet), Some(&recorded));
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 9));
        assert!(!mgr.identity_scan_is_incomplete(&wallet));

        // Abandoned scan (unlocated gap) survives suffix scans and incomplete from-zero scans,
        // and clears only on a clean scan starting at index 0.
        let mut mgr = IdentityManager::new();
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 0, Vec::new()));
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::completed(3, 9));
        assert!(mgr.identity_scan_is_incomplete(&wallet));
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(3, 5, vec![4]));
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::completed(4, 6));
        assert!(mgr.identity_scan_is_incomplete(&wallet));
        let rec =
            mgr.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 2, vec![1]));
        assert!(rec.unlocated_gap && mgr.identity_scan_is_incomplete(&wallet));
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::completed(1, 3));
        assert!(mgr.identity_scan_is_incomplete(&wallet));
        mgr.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 9));
        assert!(!mgr.identity_scan_is_incomplete(&wallet));
    }

    #[test]
    fn from_start_state_rebuilds_location_index() {
        let (wallet_a, wallet_b) = ([10u8; 32], [11u8; 32]);
        let (a0, a3, b1, obs) = (
            Identifier::from([0xA0; 32]),
            Identifier::from([0xA3; 32]),
            Identifier::from([0xB1; 32]),
            Identifier::from([0xC0; 32]),
        );
        let mk_owned = |id, idx, wid| {
            let mut m = ManagedIdentity::new(create_test_identity(id), idx);
            m.wallet_id = Some(wid);
            m
        };
        let mut start = IdentityManagerStartState::default();
        start.out_of_wallet_identities.insert(
            obs,
            ManagedIdentity::new_out_of_wallet(create_test_identity(obs)),
        );
        start.wallet_identities.insert(
            wallet_a,
            BTreeMap::from([
                (0, mk_owned(a0, 0, wallet_a)),
                (3, mk_owned(a3, 3, wallet_a)),
            ]),
        );
        start
            .wallet_identities
            .insert(wallet_b, BTreeMap::from([(1, mk_owned(b1, 1, wallet_b))]));

        let manager = IdentityManager::from(start);
        assert_eq!(
            manager.location_index().get(&a0).copied(),
            Some(IdentityLocation::InWallet {
                wallet_id: wallet_a,
                registration_index: 0
            })
        );
        assert_eq!(
            manager.location_index().get(&a3).copied(),
            Some(IdentityLocation::InWallet {
                wallet_id: wallet_a,
                registration_index: 3
            })
        );
        assert_eq!(
            manager.location_index().get(&b1).copied(),
            Some(IdentityLocation::InWallet {
                wallet_id: wallet_b,
                registration_index: 1
            })
        );
        assert_eq!(
            manager.location_index().get(&obs).copied(),
            Some(IdentityLocation::OutOfWallet)
        );
        assert_eq!(manager.identity_count(), 4);
        for id in [a0, a3, b1, obs] {
            assert!(manager.identity(&id).is_some());
        }
    }
}
