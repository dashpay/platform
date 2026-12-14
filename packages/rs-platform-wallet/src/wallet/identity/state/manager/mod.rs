//! Identity management for platform wallets.
//!
//! Storage and management of Dash Platform identities associated
//! with a single wallet. Implementation is split across several
//! sibling files by responsibility:
//!
//! - [`lifecycle`] — construction, add / remove, HD index lookup.
//! - [`accessors`] — read/write access to managed identities
//!   (getters, total balance).
//! - [`apply`] — replay path for persisted
//!   [`IdentityEntry`](crate::changeset::IdentityEntry)s.
//!
//! # Storage shape
//!
//! Identities are bucketed by ownership:
//!
//! - `wallet_identities[wallet_id][registration_index]` — wallet-owned,
//!   signing-capable. Inner key is the BIP-9 HD identity index used
//!   during registration; outer key is the wallet identifier.
//! - `out_of_wallet_identities[identity_id]` — observed read-only.
//!   No wallet → no signing keys derivable. Replaces the previous
//!   `WatchedIdentity` collection; the read-only-ness is enforced
//!   naturally by the absence of a `wallet_id`.
//!
//! Each `ManagedIdentity` denormalizes both keys (`identity_index`,
//! `wallet_id`) onto its own struct so callers that iterate values
//! don't need to re-thread the bucket key through.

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

/// Plain alias for the BIP-9 HD identity index used as the inner-bucket
/// key for wallet-owned identities. Keeps the type signatures readable
/// without adding a newtype.
pub type RegistrationIndex = u32;

/// Where in [`IdentityManager`] an identity lives.
///
/// The two-bucket invariant is encoded in the type — there's no way to
/// construct an `InWallet` without both pieces, and `OutOfWallet` carries
/// nothing. Replaces the previous `(Option<WalletId>, RegistrationIndex)`
/// tuple, which had two non-meaningful representable states (a `None`
/// wallet paired with a non-zero index, or a `Some` wallet paired with
/// the sentinel `0`).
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
    /// identity id. Replaces the old `WatchedIdentity` bucket — the
    /// "read-only" property is implied by `wallet_id == None`.
    pub out_of_wallet_identities: BTreeMap<Identifier, ManagedIdentity>,

    /// Wallet-owned, signing-capable identities. Outer map keyed by
    /// `wallet_id`; inner map keyed by the BIP-9 registration index.
    /// Both keys are denormalized onto each `ManagedIdentity` value
    /// (`wallet_id`, `identity_index`) so iterating values is enough.
    pub wallet_identities: BTreeMap<WalletId, BTreeMap<RegistrationIndex, ManagedIdentity>>,

    /// Reverse index for O(log n) lookup by [`Identifier`]. Maintained
    /// as an invariant alongside `out_of_wallet_identities` and
    /// `wallet_identities` — every mutation that adds/removes an
    /// identity must update this map. See [`IdentityLocation`] for the
    /// shape; the enum makes the bucket discriminant explicit and
    /// removes the placeholder-vs-real-index ambiguity the previous
    /// `(Option<WalletId>, u32)` tuple carried.
    ///
    /// Private on purpose — this is derived state, and any code path
    /// outside this module that mutated it directly would risk
    /// breaking the invariant. All bucket-mutating helpers in the
    /// module (`add_identity`, `add_out_of_wallet_identity`,
    /// `remove_identity`, `apply_identity_entry`, `remove_for_apply`)
    /// update this index in lockstep with the buckets, and external
    /// callers that need to drop an identity reach the buckets through
    /// `remove_for_apply` so the index stays in sync.
    location_index: BTreeMap<Identifier, IdentityLocation>,

    /// Per-wallet verdict of the last gap-limit identity scan, keyed by wallet
    /// id because a scan is a wallet-scoped act even though its result is a
    /// set of identities.
    ///
    /// Consulted by the startup sequence before it takes the warm-launch
    /// shortcut: a scan that could not answer every index must not let a
    /// later launch conclude the identity set is settled. An absent entry
    /// means no verdict is known — see
    /// [`IdentityManagerStartState::scan_states`] for why that is deliberately
    /// not read as "complete".
    identity_scan_states: BTreeMap<WalletId, IdentityScanStateEntry>,

    /// The identities whose private contact request scan state record a
    /// persister kept marked, for a wallet removed or registered again, that
    /// this manager does not hold yet
    /// (`ClientStartState::retained_private_contact_scan_states`): each is held
    /// as it is added ([`Self::retain_private_payment_markers`]).
    retained_private_payment_markers: BTreeSet<Identifier>,
}

impl From<IdentityManagerStartState> for IdentityManager {
    fn from(state: IdentityManagerStartState) -> Self {
        let IdentityManagerStartState {
            out_of_wallet_identities,
            wallet_identities,
            scan_states,
        } = state;

        // Rebuild the side-index from the two buckets — `IdentityManagerStartState`
        // is the persistable two-bucket shape and intentionally doesn't carry the
        // index, since it's runtime-only computed state.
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
        }
    }
}

impl IdentityManager {
    /// Read-only view onto the location index. Exposed to sibling
    /// modules (`accessors`, `lifecycle`, `apply`) so the lookup helpers
    /// can hop directly into the right bucket without re-scanning. Not
    /// `pub` — see the field doc for why.
    #[inline]
    pub(super) fn location_index(&self) -> &BTreeMap<Identifier, IdentityLocation> {
        &self.location_index
    }

    /// Insert a new entry in the location index. Must be called from
    /// the same code path that just inserted into one of the buckets
    /// (or that's about to). Restricted to sibling modules.
    #[inline]
    pub(super) fn location_index_insert(&mut self, id: Identifier, location: IdentityLocation) {
        self.location_index.insert(id, location);
    }

    /// Drop an entry from the location index. Returns the prior
    /// location if any, so the caller can use it to know which bucket
    /// to remove from. Restricted to sibling modules.
    #[inline]
    pub(super) fn location_index_remove(&mut self, id: &Identifier) -> Option<IdentityLocation> {
        self.location_index.remove(id)
    }

    /// Helper for the apply path — find a managed identity in either
    /// bucket. Uses the side-index for O(log n) lookup. Internal use
    /// only; public callers go through [`Self::identity`] /
    /// [`Self::identity_mut`].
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

    /// Tombstone-only removal for the apply path
    /// ([`crate::wallet::apply`]). Removes the identity from whichever
    /// bucket holds it AND drops the corresponding entry from the
    /// side-index, without persisting (the persister has already
    /// recorded the removal that triggered this replay).
    ///
    /// Returns `true` iff something was removed.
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
mod tests;
