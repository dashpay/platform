//! Established contact management for ManagedIdentity

use super::ManagedIdentity;
use crate::EstablishedContact;
use dpp::prelude::Identifier;
use key_wallet::bip32::ExtendedPubKey;
use key_wallet::managed_account::ManagedCoreFundsAccount;

#[allow(dead_code)]
impl ManagedIdentity {
    /// Add an established contact
    pub(crate) fn add_established_contact(&mut self, contact: EstablishedContact) {
        self.dashpay
            .established_contacts
            .insert(contact.contact_identity_id, contact);
    }

    /// Remove an established contact by identity ID
    pub(crate) fn remove_established_contact(
        &mut self,
        contact_id: &Identifier,
    ) -> Option<EstablishedContact> {
        self.dashpay.established_contacts.remove(contact_id)
    }

    /// Get an established contact by identity ID
    pub(crate) fn established_contact(
        &self,
        contact_id: &Identifier,
    ) -> Option<&EstablishedContact> {
        self.dashpay.established_contacts.get(contact_id)
    }

    /// Get a mutable established contact by identity ID.
    ///
    /// Escape hatch for per-contact sub-field mutation (channel-broken
    /// flag, account labels, external-account registration). Callers that
    /// mutate through it own the persistence step (a hand-built
    /// [`ContactChangeSet`](crate::changeset::ContactChangeSet)) — map
    /// *membership* still only changes through the invariant-holding
    /// methods and their `apply_*` replay counterparts.
    pub fn established_contact_mut(
        &mut self,
        contact_id: &Identifier,
    ) -> Option<&mut EstablishedContact> {
        self.dashpay.established_contacts.get_mut(contact_id)
    }

    /// Keeps the external account of `contact_id` that a rebuild tore down, with the xpub it
    /// was built from, so a rebuild from the same xpub takes it back
    /// ([`Self::retired_external_account`]). A later teardown of the same contact replaces it.
    pub(crate) fn retire_external_account(
        &mut self,
        contact_id: Identifier,
        xpub: ExtendedPubKey,
        account: ManagedCoreFundsAccount,
    ) {
        self.dashpay
            .retired_external_accounts
            .insert(contact_id, (xpub, account));
    }

    /// The external account of `contact_id` a rebuild tore down, when it was built from
    /// `xpub`: the account a rebuild from that xpub may take back, address pool and records
    /// included. `None` when none was kept or it was built from another xpub. The tag is
    /// only a filter: the rebuild derives every address of its pool from `xpub`, keeps the
    /// rows that match with their state and drops the rows that don't
    /// (`retired_account_for_rebuild`).
    pub(crate) fn retired_external_account(
        &self,
        contact_id: &Identifier,
        xpub: &ExtendedPubKey,
    ) -> Option<&ManagedCoreFundsAccount> {
        self.dashpay
            .retired_external_accounts
            .get(contact_id)
            .filter(|(retired_xpub, _)| retired_xpub == xpub)
            .map(|(_, account)| account)
    }

    /// Forgets the external account kept for `contact_id`, once the rebuild that read it is
    /// stored.
    pub(crate) fn forget_retired_external_account(&mut self, contact_id: &Identifier) {
        self.dashpay.retired_external_accounts.remove(contact_id);
    }
}
