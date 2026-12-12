//! Per-identity DashPay social state carried by [`ManagedIdentity`](super::ManagedIdentity).

use std::collections::{BTreeMap, BTreeSet};

use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;

use crate::changeset::PendingContactCrypto;
use crate::wallet::identity::{
    ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact, PaymentEntry,
};

/// How an identity and a contact exchanged private contact requests (protocol v15).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivateContact {
    /// Contact's tracked request to us came privately.
    pub received_privately: bool,
    /// Our tracked request to the contact went privately.
    pub sent_privately: bool,
    /// Orchard payment address (43 bytes) carried by the contact's private request.
    pub shielded_address: Option<[u8; 43]>,
}

/// In-flight private request to one recipient, owned by `attempt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingPrivateReply {
    pub(crate) attempt: u64,
    pub(crate) commitment: Option<[u8; 32]>,
}

/// Broadcast public contact request awaiting proof settlement, owned by `attempt`.
#[derive(Debug, Clone)]
pub(crate) struct UnconfirmedPublicRequest {
    pub(crate) attempt: u64,
    pub(crate) transition: StateTransition,
    pub(crate) account_reference: u32,
    pub(crate) account_index: u32,
    pub(crate) contact_xpub: ExtendedPubKey,
}

/// DashPay social state carried by one [`ManagedIdentity`](super::ManagedIdentity).
#[derive(Debug, Clone, Default)]
pub struct DashPayState {
    pub(super) established_contacts: BTreeMap<Identifier, EstablishedContact>,
    pub(super) sent_contact_requests: BTreeMap<Identifier, ContactRequest>,
    pub(super) incoming_contact_requests: BTreeMap<Identifier, ContactRequest>,
    pub(super) ignored_senders: BTreeSet<Identifier>,
    /// `SHA256(sender_id || proof_bytes)` for permanently failed DIP-15 auto-accept proofs.
    pub(super) auto_accept_verify_failed: BTreeSet<[u8; 32]>,
    pub(super) high_water_received_ms: Option<u64>,
    pub(super) high_water_sent_ms: Option<u64>,
    pub(super) private_contact_requests_position: u64,
    pub(super) private_contact_requests_read: bool,
    pub(super) private_store_read_height: Option<u64>,
    pub(super) private_store_read_floor: Option<u64>,
    pub(super) private_scan_keys: Option<[u8; 32]>,
    pub(super) private_shielded_addresses: BTreeMap<Identifier, [u8; 43]>,
    pub(super) pending_private_replies: BTreeMap<Identifier, PendingPrivateReply>,
    pub(super) public_contact_request_claims: BTreeMap<Identifier, u64>,
    pub(super) unconfirmed_public_requests: BTreeMap<Identifier, UnconfirmedPublicRequest>,
    pub(super) private_payments_unrestored: bool,
    pub(super) earliest_sent_core_heights: BTreeMap<Identifier, u32>,
    pub(super) sent_sweep_completed: bool,
    /// Published DashPay profile cached for this identity.
    pub profile: Option<DashPayProfile>,
    /// DashPay payment history keyed by hex txid.
    pub payments: BTreeMap<String, PaymentEntry>,
    /// Persisted-tx table digest last swept per contact for sent-payment reconstruction.
    pub sent_payment_reconcile_swept_table: BTreeMap<Identifier, [u8; 32]>,
    /// Cached public profiles of established contacts and pending incoming senders.
    pub contact_profiles: BTreeMap<Identifier, ContactProfileEntry>,
    /// Contacts handled by this process's historical-payment rescan reconciliation.
    pub rescan_triggered: BTreeSet<Identifier>,
    /// Deferred contact-crypto ops queued while key material was unavailable.
    pub pending_contact_crypto: Vec<PendingContactCrypto>,
}

impl DashPayState {
    pub fn established_contacts(&self) -> &BTreeMap<Identifier, EstablishedContact> {
        &self.established_contacts
    }

    pub fn sent_contact_requests(&self) -> &BTreeMap<Identifier, ContactRequest> {
        &self.sent_contact_requests
    }

    pub fn incoming_contact_requests(&self) -> &BTreeMap<Identifier, ContactRequest> {
        &self.incoming_contact_requests
    }

    pub fn ignored_senders(&self) -> &BTreeSet<Identifier> {
        &self.ignored_senders
    }

    pub fn high_water_received_ms(&self) -> Option<u64> {
        self.high_water_received_ms
    }

    pub fn high_water_sent_ms(&self) -> Option<u64> {
        self.high_water_sent_ms
    }

    pub fn outgoing_request(&self, contact: &Identifier) -> Option<&ContactRequest> {
        self.established_contacts
            .get(contact)
            .map(|established| &established.outgoing_request)
            .or_else(|| self.sent_contact_requests.get(contact))
    }

    pub fn incoming_request(&self, contact: &Identifier) -> Option<&ContactRequest> {
        self.established_contacts
            .get(contact)
            .map(|established| &established.incoming_request)
            .or_else(|| self.incoming_contact_requests.get(contact))
    }

    pub fn private_contact_requests_position(&self) -> u64 {
        self.private_contact_requests_position
    }

    pub fn private_reply_pending(&self, contact: &Identifier) -> bool {
        self.pending_private_replies.contains_key(contact)
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn private_replies_pending(&self) -> bool {
        !self.pending_private_replies.is_empty()
    }

    pub fn contact_request_in_flight(&self) -> Option<Identifier> {
        self.pending_private_replies
            .keys()
            .chain(self.public_contact_request_claims.keys())
            .chain(self.unconfirmed_public_requests.keys())
            .next()
            .copied()
    }

    pub fn public_contact_request_unconfirmed(&self, contact: &Identifier) -> bool {
        self.unconfirmed_public_requests.contains_key(contact)
    }

    pub(crate) fn unconfirmed_public_request(
        &self,
        contact: &Identifier,
    ) -> Option<&UnconfirmedPublicRequest> {
        self.unconfirmed_public_requests.get(contact)
    }

    pub(crate) fn unconfirmed_public_request_recipients(&self) -> Vec<Identifier> {
        self.unconfirmed_public_requests.keys().copied().collect()
    }

    pub fn private_payments_unrestored(&self) -> bool {
        self.private_payments_unrestored
    }

    pub fn private_payments_unresolved(&self) -> bool {
        !self.pending_private_replies.is_empty() || self.private_payments_unrestored
    }

    pub(crate) fn private_shielded_address(&self, contact: &Identifier) -> Option<[u8; 43]> {
        self.private_shielded_addresses.get(contact).copied()
    }

    pub fn public_contact_request_claimed(&self, contact: &Identifier) -> bool {
        self.public_contact_request_claims.contains_key(contact)
    }

    pub fn private_contact_requests_read(&self) -> bool {
        self.private_contact_requests_read
    }

    pub(crate) fn private_store_read_height(&self) -> Option<u64> {
        self.private_store_read_height
    }

    pub(crate) fn private_store_read_rewound(&self) -> bool {
        !self.private_contact_requests_read && self.private_store_read_floor.is_some()
    }

    pub fn private_contact(&self, contact: &Identifier) -> Option<PrivateContact> {
        let received_privately = self
            .incoming_request(contact)
            .is_some_and(ContactRequest::came_privately);
        let sent_privately = self
            .outgoing_request(contact)
            .is_some_and(ContactRequest::came_privately);
        (received_privately || sent_privately).then(|| PrivateContact {
            received_privately,
            sent_privately,
            shielded_address: self
                .private_shielded_addresses
                .get(contact)
                .copied()
                .filter(|_| received_privately),
        })
    }

    pub fn sent_sweep_completed(&self) -> bool {
        self.sent_sweep_completed
    }

    pub fn earliest_sent_core_height(&self, recipient: &Identifier) -> Option<u32> {
        self.earliest_sent_core_heights.get(recipient).copied()
    }
}
