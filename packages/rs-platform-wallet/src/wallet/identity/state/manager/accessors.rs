//! Read accessors for [`IdentityManager`].

use std::collections::BTreeMap;

use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;

use super::{IdentityLocation, IdentityManager, RegistrationIndex};
use crate::changeset::IdentityScanStateEntry;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::platform_wallet::WalletId;

impl IdentityManager {
    /// Look up an identity only when it is signing-capable and owned by `wallet_id`.
    pub fn wallet_identity(
        &self,
        wallet_id: &WalletId,
        identity_id: &Identifier,
    ) -> Option<&ManagedIdentity> {
        let IdentityLocation::InWallet {
            wallet_id: located_wallet,
            registration_index,
        } = self.location_index().get(identity_id).copied()?
        else {
            return None;
        };
        (located_wallet == *wallet_id)
            .then(|| {
                self.wallet_identities
                    .get(wallet_id)?
                    .get(&registration_index)
            })
            .flatten()
    }

    /// Mutable counterpart to [`Self::wallet_identity`].
    pub fn wallet_identity_mut(
        &mut self,
        wallet_id: &WalletId,
        identity_id: &Identifier,
    ) -> Option<&mut ManagedIdentity> {
        let IdentityLocation::InWallet {
            wallet_id: located_wallet,
            registration_index,
        } = self.location_index().get(identity_id).copied()?
        else {
            return None;
        };
        if located_wallet != *wallet_id {
            return None;
        }
        self.wallet_identities
            .get_mut(wallet_id)?
            .get_mut(&registration_index)
    }

    /// Iterate only identities owned by `wallet_id`.
    pub fn wallet_managed_identities(
        &self,
        wallet_id: &WalletId,
    ) -> impl Iterator<Item = &ManagedIdentity> {
        self.wallet_identities
            .get(wallet_id)
            .into_iter()
            .flat_map(|identities| identities.values())
    }

    /// Snapshot the identifiers owned by `wallet_id`.
    pub fn wallet_identity_ids(&self, wallet_id: &WalletId) -> Vec<Identifier> {
        self.wallet_managed_identities(wallet_id)
            .map(|m| m.identity.id())
            .collect()
    }

    /// Look up a managed identity by id across both buckets in O(log n).
    pub fn identity(&self, identity_id: &Identifier) -> Option<&ManagedIdentity> {
        match self.location_index().get(identity_id).copied()? {
            IdentityLocation::InWallet {
                wallet_id,
                registration_index,
            } => self
                .wallet_identities
                .get(&wallet_id)?
                .get(&registration_index),
            IdentityLocation::OutOfWallet => self.out_of_wallet_identities.get(identity_id),
        }
    }

    /// Mutable counterpart to [`Self::identity`].
    pub fn identity_mut(&mut self, identity_id: &Identifier) -> Option<&mut ManagedIdentity> {
        self.locate_mut(identity_id)
    }

    /// Snapshot every managed identity across both buckets.
    pub fn all_identities(&self) -> Vec<&Identity> {
        self.managed_identities().map(|m| &m.identity).collect()
    }

    /// Iterate every [`ManagedIdentity`] across both buckets.
    pub fn managed_identities(&self) -> impl Iterator<Item = &ManagedIdentity> {
        self.out_of_wallet_identities.values().chain(
            self.wallet_identities
                .values()
                .flat_map(|inner| inner.values()),
        )
    }

    pub fn managed_identity(&self, identity_id: &Identifier) -> Option<&ManagedIdentity> {
        self.identity(identity_id)
    }

    pub fn managed_identity_mut(
        &mut self,
        identity_id: &Identifier,
    ) -> Option<&mut ManagedIdentity> {
        self.identity_mut(identity_id)
    }

    /// Total credit balance across every identity in either bucket.
    pub fn total_credit_balance(&self) -> u64 {
        self.managed_identities()
            .map(|m| m.identity.balance())
            .sum()
    }

    /// Total number of managed identities across both buckets.
    pub fn identity_count(&self) -> usize {
        self.out_of_wallet_identities.len()
            + self
                .wallet_identities
                .values()
                .map(BTreeMap::len)
                .sum::<usize>()
    }

    /// Snapshot of every managed identity's `Identifier` across both buckets.
    pub fn identity_ids(&self) -> Vec<Identifier> {
        self.managed_identities().map(|m| m.identity.id()).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.out_of_wallet_identities.is_empty() && self.wallet_identities.is_empty()
    }

    /// Highest BIP-9 identity index registered for `wallet_id`, if any.
    pub fn highest_registration_index(&self, wallet_id: &WalletId) -> Option<RegistrationIndex> {
        self.wallet_identities
            .get(wallet_id)
            .and_then(|m| m.keys().last().copied())
    }

    /// Identity `wallet_id` holds at `identity_index`, if any.
    pub fn identity_id_at_index(
        &self,
        wallet_id: &WalletId,
        identity_index: RegistrationIndex,
    ) -> Option<Identifier> {
        self.wallet_identities
            .get(wallet_id)?
            .get(&identity_index)
            .map(|m| m.identity.id())
    }

    pub fn identity_scan_state(&self, wallet_id: &WalletId) -> Option<&IdentityScanStateEntry> {
        self.identity_scan_states.get(wallet_id)
    }

    /// True only when a recorded scan verdict explicitly marks the scan incomplete.
    pub fn identity_scan_is_incomplete(&self, wallet_id: &WalletId) -> bool {
        self.identity_scan_states
            .get(wallet_id)
            .is_some_and(|state| !state.complete)
    }

    /// Record a gap-limit scan verdict folded over any prior verdict, returning the folded state.
    pub fn record_identity_scan(
        &mut self,
        wallet_id: WalletId,
        state: IdentityScanStateEntry,
    ) -> IdentityScanStateEntry {
        let recorded = match self.identity_scan_states.get(&wallet_id) {
            Some(previous) => state.superseding(previous),
            None => state,
        };
        self.identity_scan_states
            .insert(wallet_id, recorded.clone());
        recorded
    }
}
