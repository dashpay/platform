//! Read accessors for [`IdentityManager`].

use super::{IdentityLocation, IdentityManager, RegistrationIndex};
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::identity::BookIncarnation;
use crate::wallet::platform_wallet::WalletId;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID};
use dpp::prelude::Identifier;
use std::collections::BTreeMap;

impl IdentityManager {
    /// Look up an identity only when it is signing-capable and belongs to
    /// `wallet_id`. Observed identities deliberately do not match.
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
        if located_wallet != *wallet_id {
            return None;
        }
        self.wallet_identities
            .get(wallet_id)?
            .get(&registration_index)
    }

    /// Whether the registration lock that paid for `identity_id` has nothing left to do for it:
    /// `wallet_id` holds the identity with its keys, and the last attempt to store it whole did not
    /// fail. Until then the lock stays unconsumed, so that a resume can take the identity in or
    /// store it.
    ///
    /// The keys tell after a restart, which forgets a failed attempt: a later store of the
    /// identity's row alone, such as a balance refresh, leaves it on disk without any key, and
    /// every identity on Platform has some.
    pub(crate) fn is_done_with_its_lock(
        &self,
        wallet_id: &WalletId,
        identity_id: &Identifier,
    ) -> bool {
        self.wallet_identity(wallet_id, identity_id)
            .is_some_and(|held| {
                !held.is_unstored_for_its_lock() && !held.identity.public_keys().is_empty()
            })
    }

    /// A claim belongs to this wallet only when both the registration slot
    /// and the managed identity identify the wallet. Observed contacts do not count.
    pub(crate) fn holds_invitation_identity(
        &self,
        wallet_id: &WalletId,
        identity_id: &Identifier,
    ) -> bool {
        self.wallet_identity(wallet_id, identity_id)
            .is_some_and(|managed| managed.wallet_id == Some(*wallet_id))
    }

    /// Whether `wallet_id` still holds `identity_id` with the key exchange book `book`, the one a
    /// reader or a call started from: neither removed nor removed and loaded again since, which
    /// gives the identity a new book. The one rule every key exchange reader, the keep step and
    /// a secret's use apply.
    pub(crate) fn holds_key_exchange_book(
        &self,
        wallet_id: &WalletId,
        identity_id: &Identifier,
        book: &BookIncarnation,
    ) -> bool {
        self.wallet_identity(wallet_id, identity_id)
            .is_some_and(|managed| managed.key_exchanges().incarnation().is(book))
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

    /// Iterate only identities owned by `wallet_id`. Unlike
    /// [`Self::managed_identities`], this never includes observed contacts.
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
            .map(|managed| managed.identity.id())
            .collect()
    }

    /// Look up a managed identity by id across both buckets.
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

    /// The keys to store with `fetched`: its own, and the ones it lacks of a newer revision held
    /// here.
    ///
    /// A node behind an update the wallet already holds answers without that update's keys. The
    /// wallet may hold them in memory only (an identity it observed is stored without its keys, and
    /// a store may have failed), and the row stored with them carries the newer revision.
    pub(crate) fn keys_to_store_with(
        &self,
        fetched: &Identity,
    ) -> BTreeMap<KeyID, IdentityPublicKey> {
        let mut keys = self
            .identity(&fetched.id())
            .filter(|held| held.identity.revision() > fetched.revision())
            .map(|held| held.identity.public_keys().clone())
            .unwrap_or_default();
        keys.extend(fetched.public_keys().clone());
        keys
    }

    /// Mutable counterpart to [`Self::identity`]. Same O(log n) shape.
    pub fn identity_mut(&mut self, identity_id: &Identifier) -> Option<&mut ManagedIdentity> {
        match self.location_index().get(identity_id).copied()? {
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

    /// Snapshot every managed identity (both buckets) into an owned `Vec<&Identity>`. Used by
    /// callers that want a flat list without caring about which bucket each identity lives in.
    pub fn all_identities(&self) -> Vec<&Identity> {
        let mut out: Vec<&Identity> = self
            .out_of_wallet_identities
            .values()
            .map(|m| &m.identity)
            .collect();
        for inner in self.wallet_identities.values() {
            for managed in inner.values() {
                out.push(&managed.identity);
            }
        }
        out
    }

    /// Iterate every managed identity (both buckets) as `&ManagedIdentity`.
    pub fn managed_identities(&self) -> impl Iterator<Item = &ManagedIdentity> {
        self.out_of_wallet_identities.values().chain(
            self.wallet_identities
                .values()
                .flat_map(|inner| inner.values()),
        )
    }

    /// Backwards-compatible name used by FFI / external callers — same
    /// as [`Self::managed_identity`].
    pub fn managed_identity(&self, identity_id: &Identifier) -> Option<&ManagedIdentity> {
        self.identity(identity_id)
    }

    /// Mutable counterpart to [`Self::managed_identity`].
    pub fn managed_identity_mut(
        &mut self,
        identity_id: &Identifier,
    ) -> Option<&mut ManagedIdentity> {
        self.identity_mut(identity_id)
    }

    /// Total credit balance across every identity in either bucket.
    pub fn total_credit_balance(&self) -> u64 {
        let out_of_wallet: u64 = self
            .out_of_wallet_identities
            .values()
            .map(|m| m.identity.balance())
            .sum();
        let in_wallet: u64 = self
            .wallet_identities
            .values()
            .flat_map(|inner| inner.values().map(|m| m.identity.balance()))
            .sum();
        out_of_wallet + in_wallet
    }

    /// Total number of managed identities across both buckets.
    pub fn identity_count(&self) -> usize {
        self.out_of_wallet_identities.len()
            + self
                .wallet_identities
                .values()
                .map(|m| m.len())
                .sum::<usize>()
    }

    /// Snapshot of every managed identity's `Identifier` across both buckets. Order is unspecified
    /// — callers that need a stable order should sort the returned `Vec`.
    pub fn identity_ids(&self) -> Vec<Identifier> {
        let mut out: Vec<Identifier> = Vec::with_capacity(self.identity_count());
        out.extend(self.out_of_wallet_identities.keys().copied());
        for inner in self.wallet_identities.values() {
            for managed in inner.values() {
                out.push(managed.identity.id());
            }
        }
        out
    }

    /// `true` iff both buckets are empty.
    pub fn is_empty(&self) -> bool {
        self.out_of_wallet_identities.is_empty() && self.wallet_identities.is_empty()
    }

    /// Highest BIP-9 identity index ever registered for `wallet_id`,
    /// or `None` if the wallet has no identities yet.
    pub fn highest_registration_index(&self, wallet_id: &WalletId) -> Option<RegistrationIndex> {
        self.wallet_identities
            .get(wallet_id)
            .and_then(|m| m.keys().last().copied())
    }

    /// The identity `wallet_id` holds at `identity_index`, if it holds one there. A wallet
    /// holds one identity at an index.
    pub fn identity_id_at_index(
        &self,
        wallet_id: &WalletId,
        identity_index: RegistrationIndex,
    ) -> Option<Identifier> {
        self.wallet_identities
            .get(wallet_id)?
            .get(&identity_index)
            .map(|managed| managed.identity.id())
    }

    /// Verdict of the last gap-limit identity scan for `wallet_id`, if one is
    /// known.
    pub fn identity_scan_state(
        &self,
        wallet_id: &WalletId,
    ) -> Option<&crate::changeset::IdentityScanStateEntry> {
        self.identity_scan_states.get(wallet_id)
    }

    /// Whether a scan is known to have left indices unanswered.
    pub fn identity_scan_is_incomplete(&self, wallet_id: &WalletId) -> bool {
        self.identity_scan_states
            .get(wallet_id)
            .is_some_and(|state| !state.complete)
    }

    /// Record the verdict of a gap-limit scan for `wallet_id`, folded over
    /// whatever verdict is already on record, and return what was stored.
    ///
    /// Folding rather than replacing is what stops a scan from clearing a gap it never probed — see
    /// [`IdentityScanStateEntry::superseding`](crate::changeset::IdentityScanStateEntry::superseding).
    /// It happens here, on the one path every writer takes, rather than in each of them.
    pub fn record_identity_scan(
        &mut self,
        wallet_id: WalletId,
        state: crate::changeset::IdentityScanStateEntry,
    ) -> crate::changeset::IdentityScanStateEntry {
        let recorded = match self.identity_scan_states.get(&wallet_id) {
            Some(previous) => state.superseding(previous),
            None => state,
        };
        self.identity_scan_states
            .insert(wallet_id, recorded.clone());
        recorded
    }
}
