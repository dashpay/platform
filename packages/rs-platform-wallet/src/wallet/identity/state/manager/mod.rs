//! Identity management for platform wallets.

mod accessors;
mod apply;
mod lifecycle;

pub(crate) use lifecycle::NewIdentityKeyOrigin;

use super::managed_identity::ManagedIdentity;
use crate::changeset::{IdentityManagerStartState, IdentityScanStateEntry};
use crate::wallet::platform_wallet::WalletId;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::prelude::Identifier;
use std::collections::{BTreeMap, BTreeSet};

/// Plain alias for the BIP-9 HD identity index used as the inner-bucket key for wallet-owned
/// identities. Keeps the type signatures readable without adding a newtype.
pub type RegistrationIndex = u32;

/// Where in [`IdentityManager`] an identity lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityLocation {
    /// The identity lives in `out_of_wallet_identities` — no wallet,
    /// no derivation context.
    OutOfWallet,
    /// The identity lives in `wallet_identities[wallet_id][registration_index]`.
    InWallet {
        wallet_id: WalletId,
        registration_index: RegistrationIndex,
    },
}

/// Manages identities for a platform wallet.
///
/// See the module docs for the bucket layout.
#[derive(Debug, Clone, Default)]
pub struct IdentityManager {
    /// Identities the wallet observes but cannot sign for, keyed by
    /// identity id.
    pub out_of_wallet_identities: BTreeMap<Identifier, ManagedIdentity>,

    /// Wallet-owned, signing-capable identities.
    pub wallet_identities: BTreeMap<WalletId, BTreeMap<RegistrationIndex, ManagedIdentity>>,

    /// Reverse index for O(log n) lookup by [`Identifier`]. Maintained as an invariant alongside
    /// `out_of_wallet_identities` and `wallet_identities` — every mutation that adds/removes an
    /// identity must update this map. See [`IdentityLocation`] for the shape; the enum makes the
    /// bucket discriminant explicit and removes the placeholder-vs-real-index ambiguity the
    /// previous `(Option<WalletId>, u32)` tuple carried.
    location_index: BTreeMap<Identifier, IdentityLocation>,

    identity_scan_states: BTreeMap<WalletId, IdentityScanStateEntry>,

    retained_private_payment_markers: BTreeSet<Identifier>,

    /// How many times each identity was removed from this manager, by either removal path
    /// ([`Self::remove_identity`], and [`Self::remove_for_apply`], which counts an identity
    /// not held too). An identity added again has a
    /// higher count than before its removal, so state kept for it can tell it is new.
    removals: BTreeMap<Identifier, u64>,
}

impl From<IdentityManagerStartState> for IdentityManager {
    fn from(state: IdentityManagerStartState) -> Self {
        let IdentityManagerStartState {
            out_of_wallet_identities,
            wallet_identities,
            scan_states,
        } = state;

        let mut location_index: BTreeMap<Identifier, IdentityLocation> = BTreeMap::new();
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
            removals: BTreeMap::new(),
        }
    }
}

impl IdentityManager {
    #[inline]
    pub(super) fn location_index(&self) -> &BTreeMap<Identifier, IdentityLocation> {
        &self.location_index
    }

    /// Insert a new entry in the location index. Must be called from the same code path that just
    /// inserted into one of the buckets (or that's about to). Restricted to sibling modules.
    #[inline]
    pub(super) fn location_index_insert(&mut self, id: Identifier, location: IdentityLocation) {
        self.location_index.insert(id, location);
    }

    #[inline]
    pub(super) fn location_index_remove(&mut self, id: &Identifier) -> Option<IdentityLocation> {
        let location = self.location_index.remove(id);
        if location.is_some() {
            *self.removals.entry(*id).or_default() += 1;
        }
        location
    }

    /// How many times `identity_id` was removed from this manager; see the field.
    pub(crate) fn removals_of(&self, identity_id: &Identifier) -> u64 {
        self.removals.get(identity_id).copied().unwrap_or_default()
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

    pub(crate) fn remove_for_apply(&mut self, identity_id: &Identifier) -> bool {
        // Counted even for an identity not held: the host deletes what it keeps for a removed
        // identity, so a height kept for one found later is stale.
        *self.removals.entry(*identity_id).or_default() += 1;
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
mod tests;
