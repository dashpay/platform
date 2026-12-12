//! Bidirectional DashPay contact request state machine for [`ManagedIdentity`].

use std::collections::btree_map::Entry;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use dashcore::hashes::{sha256, HashEngine};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, Purpose};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;
use platform_encryption::account_reference_version;
use sha2::{Digest, Sha256};

use super::dashpay::{PendingPrivateReply, UnconfirmedPublicRequest};
use super::ManagedIdentity;
use crate::changeset::{
    ContactChangeSet, ContactRequestEntry, PersistenceError, PrivateContactRequestsPosition,
    ReceivedContactRequestKey, SentContactRequestKey,
};
use crate::wallet::identity::crypto::contact_info::ContactInfoPrivateData;
use crate::wallet::persister::WalletPersister;
use crate::{ContactRequest, EstablishedContact};

/// Process-wide attempt id counter for private reservations and public claims.
static NEXT_CONTACT_REQUEST_ATTEMPT: AtomicU64 = AtomicU64::new(0);

fn next_contact_request_attempt() -> u64 {
    NEXT_CONTACT_REQUEST_ATTEMPT.fetch_add(1, Ordering::Relaxed)
}

/// Outcome of [`ManagedIdentity::track_sent_contact_request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SentContactRequestOutcome {
    Recorded,
    AlreadyTracked,
    Superseded,
}

/// Whether `candidate` is older than `tracked` (version first, then timestamp, then ref).
pub(crate) fn predates(candidate: &ContactRequest, tracked: &ContactRequest) -> bool {
    freshness(candidate) < freshness(tracked)
}

/// Freshness tuple `(version, created_at, account_reference)` for ordering a pair's requests.
pub(crate) fn freshness(request: &ContactRequest) -> (u32, u64, u32) {
    (
        account_reference_version(request.account_reference),
        request.created_at,
        request.account_reference,
    )
}

fn store_established(
    persister: &WalletPersister,
    owner_id: Identifier,
    recipient_id: Identifier,
    contact: EstablishedContact,
) -> Result<(), PersistenceError> {
    let mut cs = ContactChangeSet::default();
    cs.established.insert(
        SentContactRequestKey {
            owner_id,
            recipient_id,
        },
        contact,
    );
    persister.store(cs.into())
}

fn store_sent_entry(
    persister: &WalletPersister,
    owner_id: Identifier,
    recipient_id: Identifier,
    request: ContactRequest,
) -> Result<(), PersistenceError> {
    let mut cs = ContactChangeSet::default();
    cs.sent_requests.insert(
        SentContactRequestKey {
            owner_id,
            recipient_id,
        },
        ContactRequestEntry { request },
    );
    persister.store(cs.into())
}

fn store_incoming_entry(
    persister: &WalletPersister,
    owner_id: Identifier,
    sender_id: Identifier,
    request: ContactRequest,
) -> Result<(), PersistenceError> {
    let mut cs = ContactChangeSet::default();
    cs.incoming_requests.insert(
        ReceivedContactRequestKey {
            owner_id,
            sender_id,
        },
        ContactRequestEntry { request },
    );
    persister.store(cs.into())
}

impl ManagedIdentity {
    /// Most recent masked `accountReference` sent to `recipient` (pending or established).
    pub fn prior_sent_account_reference(&self, recipient: &Identifier) -> Option<u32> {
        self.dashpay
            .sent_contact_requests
            .get(recipient)
            .map(|r| r.account_reference)
            .or_else(|| {
                self.dashpay
                    .established_contacts
                    .get(recipient)
                    .map(|c| c.outgoing_request.account_reference)
            })
    }

    /// Outgoing `(recipient, account_reference)` pairs for all contacts other than `recipient`
    /// (pending, established, and unconfirmed public requests).
    #[cfg(any(feature = "shielded", test))]
    pub(crate) fn other_sent_account_references(
        &self,
        recipient: &Identifier,
    ) -> Vec<(Identifier, u32)> {
        self.dashpay
            .sent_contact_requests
            .values()
            .chain(
                self.dashpay
                    .established_contacts
                    .values()
                    .map(|c| &c.outgoing_request),
            )
            .map(|r| (r.recipient_id, r.account_reference))
            .chain(
                self.dashpay
                    .unconfirmed_public_requests
                    .iter()
                    .map(|(to, req)| (*to, req.account_reference)),
            )
            .filter(|(to, _)| to != recipient)
            .collect()
    }

    /// Add a sent contact request, auto-establishing if an incoming request exists
    /// and superseding rotated outgoing references (persisted before mutating memory).
    pub fn add_sent_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        self.track_sent_contact_request(request, persister)
            .map(|_| ())
    }

    /// Like [`Self::add_sent_contact_request`], returning [`SentContactRequestOutcome`].
    pub(crate) fn track_sent_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<SentContactRequestOutcome, PersistenceError> {
        let owner_id = self.id();
        let recipient_id = request.recipient_id;

        if self
            .dashpay
            .outgoing_request(&recipient_id)
            .is_some_and(|tracked| {
                tracked.account_reference != request.account_reference
                    && predates(&request, tracked)
            })
        {
            return Ok(SentContactRequestOutcome::Superseded);
        }

        if let Some(existing) = self.dashpay.established_contacts.get(&recipient_id) {
            if existing.outgoing_request.account_reference == request.account_reference {
                return Ok(SentContactRequestOutcome::AlreadyTracked);
            }
            let mut updated = existing.clone();
            updated.outgoing_request = request;
            store_established(persister, owner_id, recipient_id, updated.clone())?;
            self.dashpay
                .established_contacts
                .insert(recipient_id, updated);
            self.dashpay.rescan_triggered.remove(&recipient_id);
            return Ok(SentContactRequestOutcome::Recorded);
        }

        if let Some(existing) = self.dashpay.sent_contact_requests.get(&recipient_id) {
            if existing.account_reference == request.account_reference {
                return Ok(SentContactRequestOutcome::AlreadyTracked);
            }
            store_sent_entry(persister, owner_id, recipient_id, request.clone())?;
            self.dashpay
                .sent_contact_requests
                .insert(recipient_id, request);
            self.dashpay.rescan_triggered.remove(&recipient_id);
            return Ok(SentContactRequestOutcome::Recorded);
        }

        if let Some(incoming) = self
            .dashpay
            .incoming_contact_requests
            .get(&recipient_id)
            .cloned()
        {
            let contact = match self.dashpay.established_contacts.get(&recipient_id) {
                Some(existing) => {
                    EstablishedContact::reestablish_preserving_metadata(existing, request, incoming)
                }
                None => EstablishedContact::new(recipient_id, request, incoming),
            };
            store_established(persister, owner_id, recipient_id, contact.clone())?;
            self.dashpay.incoming_contact_requests.remove(&recipient_id);
            self.dashpay
                .established_contacts
                .insert(recipient_id, contact);
            self.dashpay.rescan_triggered.remove(&recipient_id);
        } else {
            store_sent_entry(persister, owner_id, recipient_id, request.clone())?;
            self.dashpay
                .sent_contact_requests
                .insert(recipient_id, request);
        }
        Ok(SentContactRequestOutcome::Recorded)
    }

    /// Ignore `sender_id` (per-sender local mute), dropping any pending incoming
    /// entry and emitting `removed_incoming` only when one was actually removed.
    pub fn ignore_sender(&mut self, sender_id: &Identifier) -> ContactChangeSet {
        let owner_id = self.id();
        let removed = self
            .dashpay
            .incoming_contact_requests
            .remove(sender_id)
            .is_some();
        self.dashpay.ignored_senders.insert(*sender_id);

        let mut cs = ContactChangeSet::default();
        if removed {
            cs.removed_incoming.insert(ReceivedContactRequestKey {
                owner_id,
                sender_id: *sender_id,
            });
        }
        cs.ignored.insert((owner_id, *sender_id));
        cs
    }

    /// Whether `sender_id` is ignored (suppresses original and rotated requests).
    pub fn is_sender_ignored(&self, sender_id: &Identifier) -> bool {
        self.dashpay.ignored_senders.contains(sender_id)
    }

    /// `SHA256(sender_id || proof_bytes)` key for [`Self::mark_auto_accept_verify_failed`].
    pub fn auto_accept_verify_failed_key(sender_id: &Identifier, proof: &[u8]) -> [u8; 32] {
        let mut engine = sha256::Hash::engine();
        engine.input(&sender_id.to_buffer());
        engine.input(proof);
        sha256::Hash::from_engine(engine).to_byte_array()
    }

    /// Hard memory cap on verify-failed proof keys.
    pub const AUTO_ACCEPT_VERIFY_FAILED_CAP: usize = 1024;

    /// Record a permanent auto-accept proof verification failure (in-memory, bounded).
    pub fn mark_auto_accept_verify_failed(&mut self, sender_id: &Identifier, proof: &[u8]) {
        while self.dashpay.auto_accept_verify_failed.len() >= Self::AUTO_ACCEPT_VERIFY_FAILED_CAP {
            self.dashpay.auto_accept_verify_failed.pop_first();
        }
        self.dashpay
            .auto_accept_verify_failed
            .insert(Self::auto_accept_verify_failed_key(sender_id, proof));
    }

    /// Whether `(sender_id, proof)` already failed verification this launch.
    pub fn is_auto_accept_verify_failed(&self, sender_id: &Identifier, proof: &[u8]) -> bool {
        self.dashpay
            .auto_accept_verify_failed
            .contains(&Self::auto_accept_verify_failed_key(sender_id, proof))
    }

    /// Signerless pre-check for queuing a DIP-15 `AutoAccept` op.
    pub fn should_enqueue_auto_accept(
        &self,
        sender_id: &Identifier,
        request: &ContactRequest,
    ) -> bool {
        if self.dashpay.established_contacts.contains_key(sender_id) {
            return false;
        }
        let Some(proof) = request.auto_accept_proof.as_deref() else {
            return false;
        };
        if !((70..=102).contains(&proof.len()) && proof[0] == 0x00) {
            return false;
        }
        !self.is_auto_accept_verify_failed(sender_id, proof)
    }

    /// Reverse [`Self::ignore_sender`], rewinding public and private receive cursors.
    pub fn unignore_sender(&mut self, sender_id: &Identifier) -> ContactChangeSet {
        let owner_id = self.id();
        if !self.dashpay.ignored_senders.remove(sender_id) {
            return ContactChangeSet::default();
        }
        self.dashpay.high_water_received_ms = None;
        self.rewind_private_store_read();

        let mut cs = ContactChangeSet::default();
        cs.unignored.insert((owner_id, *sender_id));
        cs
    }

    /// Remove a pending sent contact request and return a tombstone changeset.
    pub fn remove_sent_contact_request(
        &mut self,
        recipient_id: &Identifier,
    ) -> (Option<ContactRequest>, ContactChangeSet) {
        let removed = self.dashpay.sent_contact_requests.remove(recipient_id);
        let mut cs = ContactChangeSet::default();
        if removed.is_some() {
            cs.removed_sent.insert(SentContactRequestKey {
                owner_id: self.id(),
                recipient_id: *recipient_id,
            });
        }
        (removed, cs)
    }

    /// Add an incoming contact request, auto-establishing if a sent request exists
    /// (persisted before mutating memory so retries are never masked).
    pub fn add_incoming_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<(), PersistenceError> {
        let owner_id = self.id();
        let sender_id = request.sender_id;

        if let Some(outgoing) = self.dashpay.sent_contact_requests.get(&sender_id).cloned() {
            let contact = match self.dashpay.established_contacts.get(&sender_id) {
                Some(existing) => {
                    EstablishedContact::reestablish_preserving_metadata(existing, outgoing, request)
                }
                None => EstablishedContact::new(sender_id, outgoing, request),
            };
            store_established(persister, owner_id, sender_id, contact.clone())?;
            self.dashpay.sent_contact_requests.remove(&sender_id);
            self.dashpay.established_contacts.insert(sender_id, contact);
        } else {
            store_incoming_entry(persister, owner_id, sender_id, request.clone())?;
            self.dashpay
                .incoming_contact_requests
                .insert(sender_id, request);
        }
        Ok(())
    }

    /// Set owner-private metadata (alias/note/hidden) on an established contact,
    /// persisting before mutating memory.
    pub fn set_contact_metadata(
        &mut self,
        contact_id: &Identifier,
        metadata: ContactInfoPrivateData,
        persister: &WalletPersister,
    ) -> Result<bool, PersistenceError> {
        let owner_id = self.id();
        let Some(contact) = self.dashpay.established_contacts.get(contact_id) else {
            return Ok(false);
        };
        if contact.alias == metadata.alias_name
            && contact.note == metadata.note
            && contact.is_hidden == metadata.display_hidden
        {
            return Ok(true);
        }
        let mut updated = contact.clone();
        updated.alias = metadata.alias_name;
        updated.note = metadata.note;
        updated.is_hidden = metadata.display_hidden;

        store_established(persister, owner_id, *contact_id, updated.clone())?;
        self.dashpay
            .established_contacts
            .insert(*contact_id, updated);
        Ok(true)
    }

    /// Apply a rotated incoming request (idempotent; persists before mutating).
    /// Returns `true` when an established contact was re-keyed.
    pub fn apply_rotated_incoming_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<bool, PersistenceError> {
        let owner_id = self.id();
        let sender_id = request.sender_id;

        let already_applied = self
            .dashpay
            .established_contacts
            .get(&sender_id)
            .map(|c| c.incoming_request == request)
            .or_else(|| {
                self.dashpay
                    .incoming_contact_requests
                    .get(&sender_id)
                    .map(|r| *r == request)
            })
            .unwrap_or(false);
        if already_applied {
            return Ok(false);
        }

        if let Some(contact) = self.dashpay.established_contacts.get(&sender_id) {
            tracing::info!(
                owner = %owner_id,
                sender = %sender_id,
                old_reference = contact.incoming_request.account_reference,
                new_reference = request.account_reference,
                "Contact rotated their addresses — re-keying established contact"
            );
            let mut updated = contact.clone();
            updated.incoming_request = request;
            updated.payment_channel_broken = false;
            updated.contact_account_label = None;
            updated.contact_shielded_address = None;
            updated.external_account_reference = None;
            store_established(persister, owner_id, sender_id, updated.clone())?;
            self.dashpay.established_contacts.insert(sender_id, updated);
            Ok(true)
        } else if let Entry::Occupied(mut entry) =
            self.dashpay.incoming_contact_requests.entry(sender_id)
        {
            store_incoming_entry(persister, owner_id, sender_id, request.clone())?;
            entry.insert(request);
            Ok(false)
        } else {
            Ok(false)
        }
    }

    /// Remove a pending incoming contact request and return a tombstone changeset.
    pub fn remove_incoming_contact_request(
        &mut self,
        sender_id: &Identifier,
    ) -> (Option<ContactRequest>, ContactChangeSet) {
        let removed = self.dashpay.incoming_contact_requests.remove(sender_id);
        let mut cs = ContactChangeSet::default();
        if removed.is_some() {
            cs.removed_incoming.insert(ReceivedContactRequestKey {
                owner_id: self.id(),
                sender_id: *sender_id,
            });
        }
        (removed, cs)
    }

    /// Establish a contact when both incoming and sent pending requests exist.
    pub fn accept_incoming_request(
        &mut self,
        sender_id: &Identifier,
    ) -> (Option<EstablishedContact>, ContactChangeSet) {
        if !self
            .dashpay
            .incoming_contact_requests
            .contains_key(sender_id)
            || !self.dashpay.sent_contact_requests.contains_key(sender_id)
        {
            return (None, ContactChangeSet::default());
        }
        let Some(incoming) = self.dashpay.incoming_contact_requests.remove(sender_id) else {
            return (None, ContactChangeSet::default());
        };
        let Some(outgoing) = self.dashpay.sent_contact_requests.remove(sender_id) else {
            return (None, ContactChangeSet::default());
        };

        let contact = EstablishedContact::new(*sender_id, outgoing, incoming);
        self.dashpay
            .established_contacts
            .insert(*sender_id, contact.clone());
        let mut cs = ContactChangeSet::default();
        cs.established.insert(
            SentContactRequestKey {
                owner_id: self.id(),
                recipient_id: *sender_id,
            },
            contact.clone(),
        );
        (Some(contact), cs)
    }
}

// --- High-water sync cursors & private contact request state ---

fn advance_if_unchanged(
    current: Option<u64>,
    snapshot: Option<u64>,
    max_fetched: Option<u64>,
) -> Option<u64> {
    if current != snapshot {
        return current;
    }
    match (snapshot, max_fetched) {
        (Some(c), Some(m)) => Some(c.max(m)),
        (None, m) => m,
        (cur, None) => cur,
    }
}

impl ManagedIdentity {
    /// Compare-and-advance the received-direction high-water cursor.
    pub fn advance_high_water_received(&mut self, snapshot: Option<u64>, max_fetched: Option<u64>) {
        self.dashpay.high_water_received_ms =
            advance_if_unchanged(self.dashpay.high_water_received_ms, snapshot, max_fetched);
    }

    /// Compare-and-advance the sent-direction high-water cursor.
    pub fn advance_high_water_sent(&mut self, snapshot: Option<u64>, max_fetched: Option<u64>) {
        self.dashpay.high_water_sent_ms =
            advance_if_unchanged(self.dashpay.high_water_sent_ms, snapshot, max_fetched);
    }

    /// Record that a private sync read to the store's end at `end_height`.
    pub(crate) fn note_private_contact_requests_read(&mut self, end_height: u64) -> bool {
        let counted = self
            .dashpay
            .private_store_read_floor
            .is_none_or(|floor| end_height >= floor);
        if counted {
            self.dashpay.private_contact_requests_read = true;
        }
        counted
    }

    /// Rewind this identity's private store read to 0, preserving its floor height.
    pub(crate) fn rewind_private_store_read(&mut self) {
        let dashpay = &mut self.dashpay;
        dashpay.private_contact_requests_position = 0;
        dashpay.private_contact_requests_read = false;
        if let Some(read) = dashpay.private_store_read_height.take() {
            dashpay.private_store_read_floor = Some(
                dashpay
                    .private_store_read_floor
                    .map_or(read, |floor| floor.max(read)),
            );
        }
    }

    /// Rewind this identity's private store read to `position` if currently past it.
    #[cfg(any(feature = "shielded", test))]
    pub(crate) fn rewind_private_store_read_to(&mut self, position: u64) -> bool {
        if self.dashpay.private_contact_requests_position <= position {
            return false;
        }
        self.rewind_private_store_read();
        self.dashpay.private_contact_requests_position = position;
        true
    }

    /// Record the max proof height of a private store page read for this identity.
    pub(crate) fn note_private_store_page_read(&mut self, height: u64) {
        let read = &mut self.dashpay.private_store_read_height;
        *read = Some(read.map_or(height, |r| r.max(height)));
    }

    /// Mark private store as read (for external tests).
    #[cfg(any(test, feature = "test-utils"))]
    pub fn note_private_contact_requests_read_for_tests(&mut self) {
        self.dashpay.private_contact_requests_read = true;
    }

    /// Compare-and-advance the private contact request read cursor.
    pub(crate) fn advance_private_contact_requests_position(
        &mut self,
        snapshot: u64,
        next_position: u64,
    ) {
        let position = &mut self.dashpay.private_contact_requests_position;
        if *position == snapshot && next_position > snapshot {
            *position = next_position;
        }
    }

    /// Replay a persisted private contact request position record.
    pub fn apply_private_contact_requests_position(
        &mut self,
        position: PrivateContactRequestsPosition,
    ) {
        self.dashpay.private_contact_requests_position = position.position;
        self.dashpay.private_scan_keys = Some(position.key_fingerprint);
        self.dashpay.private_payments_unrestored = position.private_payments_unresolved;
    }

    /// Hold this identity due to a retained unresolved-payment marker.
    pub(crate) fn hold_for_retained_private_payment_marker(&mut self) {
        self.dashpay.private_payments_unrestored = true;
    }

    /// Clear the load-time private payment hold once restored from the shielded store.
    #[cfg(feature = "shielded")]
    pub(crate) fn note_private_payments_restored(&mut self) -> bool {
        std::mem::take(&mut self.dashpay.private_payments_unrestored)
    }

    /// SHA-256 fingerprint of this identity's HD index and ECDSA encryption/decryption keys.
    pub fn private_scan_key_fingerprint(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        match self.identity_index {
            Some(index) => {
                hasher.update([1]);
                hasher.update(index.to_le_bytes());
            }
            None => hasher.update([0]),
        }
        for (key_id, key) in self.identity.public_keys() {
            if key.key_type() != KeyType::ECDSA_SECP256K1
                || !matches!(key.purpose(), Purpose::ENCRYPTION | Purpose::DECRYPTION)
            {
                continue;
            }
            let data = key.data().as_slice();
            hasher.update(key_id.to_le_bytes());
            hasher.update([key.purpose() as u8]);
            hasher.update((data.len() as u64).to_le_bytes());
            hasher.update(data);
        }
        hasher.finalize().into()
    }

    /// Rewind private read state if the identity's scanning keys changed.
    pub(crate) fn reconcile_private_scan_keys(&mut self) -> Option<PrivateContactRequestsPosition> {
        let key_fingerprint = self.private_scan_key_fingerprint();
        if self.dashpay.private_scan_keys == Some(key_fingerprint) {
            return None;
        }
        if self.dashpay.private_scan_keys.is_some()
            || self.dashpay.private_contact_requests_position > 0
        {
            self.rewind_private_store_read();
        }
        self.dashpay.private_scan_keys = Some(key_fingerprint);
        Some(self.private_contact_requests_position_record())
    }

    /// Current private read position record for persistence.
    pub(crate) fn private_contact_requests_position_record(
        &self,
    ) -> PrivateContactRequestsPosition {
        PrivateContactRequestsPosition {
            position: self.dashpay.private_contact_requests_position,
            key_fingerprint: self
                .dashpay
                .private_scan_keys
                .unwrap_or_else(|| self.private_scan_key_fingerprint()),
            private_payments_unresolved: self.dashpay.private_payments_unresolved(),
        }
    }

    /// Replay a persisted private shielded address.
    pub fn apply_private_shielded_address(&mut self, contact: Identifier, address: [u8; 43]) {
        self.dashpay
            .private_shielded_addresses
            .insert(contact, address);
    }

    /// Replay a persisted removal of a private shielded address.
    pub fn apply_removed_private_shielded_address(&mut self, contact: &Identifier) {
        self.dashpay.private_shielded_addresses.remove(contact);
    }

    /// Drop restored private scan state (position/keys/addresses) while keeping any
    /// `private_payments_unrestored` hold.
    pub(crate) fn forget_private_contact_scan_state(&mut self) {
        self.dashpay.private_contact_requests_position = 0;
        self.dashpay.private_scan_keys = None;
        self.dashpay.private_shielded_addresses.clear();
    }

    /// Record `shielded_address` if `request` matches the currently tracked incoming private request.
    pub(crate) fn note_private_shielded_address(
        &mut self,
        request: &ContactRequest,
        shielded_address: Option<[u8; 43]>,
    ) {
        let tracked = self
            .dashpay
            .incoming_request(&request.sender_id)
            .is_some_and(|t| {
                t.came_privately()
                    && t.account_reference == request.account_reference
                    && t.encrypted_public_key == request.encrypted_public_key
            });
        if !tracked {
            return;
        }
        match shielded_address {
            Some(addr) => {
                self.dashpay
                    .private_shielded_addresses
                    .insert(request.sender_id, addr);
            }
            None => {
                self.dashpay
                    .private_shielded_addresses
                    .remove(&request.sender_id);
            }
        }
    }

    /// Reserve `recipient` for an in-flight private request (returns `None` if held).
    pub(crate) fn reserve_private_reply(&mut self, recipient: Identifier) -> Option<u64> {
        if self
            .dashpay
            .pending_private_replies
            .contains_key(&recipient)
            || self
                .dashpay
                .public_contact_request_claims
                .contains_key(&recipient)
            || self
                .dashpay
                .unconfirmed_public_requests
                .contains_key(&recipient)
        {
            return None;
        }
        Some(self.insert_private_reply(recipient, None))
    }

    /// Claim `recipient` for an in-flight public send.
    pub(crate) fn claim_public_contact_request(&mut self, recipient: Identifier) -> Option<u64> {
        if self
            .dashpay
            .public_contact_request_claims
            .contains_key(&recipient)
        {
            return None;
        }
        let attempt = next_contact_request_attempt();
        self.dashpay
            .public_contact_request_claims
            .insert(recipient, attempt);
        Some(attempt)
    }

    /// Release `attempt`'s public send claim on `recipient`.
    pub(crate) fn release_public_contact_request(&mut self, recipient: &Identifier, attempt: u64) {
        if self
            .dashpay
            .public_contact_request_claims
            .get(recipient)
            .is_some_and(|c| *c == attempt)
        {
            self.dashpay.public_contact_request_claims.remove(recipient);
        }
    }

    /// Hold an unconfirmed public contact request transition for `recipient`.
    pub(crate) fn hold_unconfirmed_public_request(
        &mut self,
        recipient: Identifier,
        transition: StateTransition,
        account_reference: u32,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> u64 {
        let attempt = next_contact_request_attempt();
        self.dashpay.unconfirmed_public_requests.insert(
            recipient,
            UnconfirmedPublicRequest {
                attempt,
                transition,
                account_reference,
                account_index,
                contact_xpub,
            },
        );
        attempt
    }

    /// Release `attempt`'s unconfirmed public request hold on `recipient`.
    pub(crate) fn settle_unconfirmed_public_request(
        &mut self,
        recipient: &Identifier,
        attempt: u64,
    ) {
        if self
            .dashpay
            .unconfirmed_public_requests
            .get(recipient)
            .is_some_and(|h| h.attempt == attempt)
        {
            self.dashpay.unconfirmed_public_requests.remove(recipient);
        }
    }

    fn insert_private_reply(&mut self, recipient: Identifier, commitment: Option<[u8; 32]>) -> u64 {
        let attempt = next_contact_request_attempt();
        self.dashpay.pending_private_replies.insert(
            recipient,
            PendingPrivateReply {
                attempt,
                commitment,
            },
        );
        attempt
    }

    /// Record the sealed entry commitment for `attempt`'s private reservation.
    pub(crate) fn note_private_reply_commitment(
        &mut self,
        recipient: Identifier,
        attempt: u64,
        commitment: [u8; 32],
    ) {
        if let Some(pending) = self
            .dashpay
            .pending_private_replies
            .get_mut(&recipient)
            .filter(|p| p.attempt == attempt)
        {
            pending.commitment = Some(commitment);
        }
    }

    /// Release `attempt`'s private reservation on `recipient`.
    pub(crate) fn release_private_reply(&mut self, recipient: &Identifier, attempt: u64) {
        if self
            .dashpay
            .pending_private_replies
            .get(recipient)
            .is_some_and(|p| p.attempt == attempt)
        {
            self.dashpay.pending_private_replies.remove(recipient);
        }
    }

    /// Release all pending private requests whose commitments were discharged.
    pub(crate) fn release_discharged_private_replies(&mut self, commitments: &BTreeSet<[u8; 32]>) {
        self.dashpay
            .pending_private_replies
            .retain(|_, p| p.commitment.is_none_or(|c| !commitments.contains(&c)));
    }

    /// Settle the pending private request matching `commitment`.
    pub(crate) fn settle_private_reply(&mut self, recipient: &Identifier, commitment: &[u8; 32]) {
        if self
            .dashpay
            .pending_private_replies
            .get(recipient)
            .is_some_and(|p| p.commitment == Some(*commitment))
        {
            self.dashpay.pending_private_replies.remove(recipient);
        }
    }

    /// Restore a reservation for `commitment`, filling in only a missing commitment.
    pub(crate) fn restore_private_reply(&mut self, recipient: Identifier, commitment: [u8; 32]) {
        match self.dashpay.pending_private_replies.get_mut(&recipient) {
            Some(pending) => {
                pending.commitment.get_or_insert(commitment);
            }
            None => {
                self.insert_private_reply(recipient, Some(commitment));
            }
        }
    }

    /// Retarget `recipient`'s reservation to `commitment`.
    pub(crate) fn retarget_private_reply(&mut self, recipient: Identifier, commitment: [u8; 32]) {
        match self.dashpay.pending_private_replies.get_mut(&recipient) {
            Some(pending) => pending.commitment = Some(commitment),
            None => {
                self.insert_private_reply(recipient, Some(commitment));
            }
        }
    }

    /// Mark that a sent-request sweep completed cleanly.
    pub(crate) fn mark_sent_sweep_completed(&mut self) {
        self.dashpay.sent_sweep_completed = true;
    }

    /// Track the minimum `$createdAtCoreBlockHeight` seen for sent requests to `recipient`,
    /// re-arming rescan if an older height is discovered.
    pub(crate) fn note_sent_request_core_height(
        &mut self,
        recipient: Identifier,
        core_height: u32,
    ) {
        let applied = self
            .dashpay
            .earliest_sent_core_height(&recipient)
            .or_else(|| {
                self.dashpay
                    .outgoing_request(&recipient)
                    .filter(|r| account_reference_version(r.account_reference) == 0)
                    .map(|r| r.core_height_created_at)
            });
        if applied.is_some_and(|a| core_height < a) {
            self.dashpay.rescan_triggered.remove(&recipient);
        }
        self.dashpay
            .earliest_sent_core_heights
            .entry(recipient)
            .and_modify(|e| *e = (*e).min(core_height))
            .or_insert(core_height);
    }
}

// --- Apply (replay persisted changesets / cold load without re-deciding invariants) ---

impl ManagedIdentity {
    /// Replay an established contact, dropping any matching pending sent/incoming rows.
    pub fn apply_established_contact(&mut self, contact: EstablishedContact) {
        let contact_id = contact.contact_identity_id;
        self.dashpay.sent_contact_requests.remove(&contact_id);
        self.dashpay.incoming_contact_requests.remove(&contact_id);
        self.dashpay
            .established_contacts
            .insert(contact_id, contact);
    }

    /// Replay a persisted sent contact request.
    pub fn apply_sent_contact_request(&mut self, request: ContactRequest) {
        self.dashpay
            .sent_contact_requests
            .insert(request.recipient_id, request);
    }

    /// Replay a persisted incoming contact request.
    pub fn apply_incoming_contact_request(&mut self, request: ContactRequest) {
        self.dashpay
            .incoming_contact_requests
            .insert(request.sender_id, request);
    }

    /// Replay a persisted sent-request tombstone.
    pub(crate) fn apply_removed_sent(&mut self, recipient_id: &Identifier) {
        self.dashpay.sent_contact_requests.remove(recipient_id);
    }

    /// Replay a persisted incoming-request tombstone.
    pub(crate) fn apply_removed_incoming(&mut self, sender_id: &Identifier) {
        self.dashpay.incoming_contact_requests.remove(sender_id);
    }

    /// Replay a persisted ignore marker.
    pub fn apply_ignored_sender(&mut self, sender_id: Identifier) {
        self.dashpay.ignored_senders.insert(sender_id);
    }

    /// Replay a persisted un-ignore without rewinding the live cursor.
    pub(crate) fn apply_unignored_sender(&mut self, sender_id: &Identifier) {
        self.dashpay.ignored_senders.remove(sender_id);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use dpp::state_transition::batch_transition::BatchTransition;
    use key_wallet::bip32::ExtendedPrivKey;
    use key_wallet::Network;

    use super::*;
    use crate::changeset::{Merge, PersistenceErrorKind};
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::persister::NoPlatformPersistence;

    fn noop_persister() -> WalletPersister {
        WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
    }

    fn failing_persister() -> WalletPersister {
        let backend = Arc::new(RecordingPersister::new());
        for _ in 0..4 {
            backend.fail_next_store(PersistenceErrorKind::Fatal);
        }
        WalletPersister::new([0u8; 32], backend)
    }

    fn test_identity(b: u8) -> ManagedIdentity {
        ManagedIdentity::new(
            Identity::V0(IdentityV0 {
                id: Identifier::from([b; 32]),
                public_keys: BTreeMap::new(),
                balance: 1000,
                revision: 1,
            }),
            0,
        )
    }

    fn id(b: u8) -> Identifier {
        Identifier::from([b; 32])
    }

    fn req(sender: Identifier, recipient: Identifier, timestamp: u64) -> ContactRequest {
        ContactRequest::new(
            sender,
            recipient,
            0,
            0,
            0,
            vec![0u8; 96],
            100_000,
            timestamp,
        )
    }

    fn req_ref(
        sender: Identifier,
        recipient: Identifier,
        ts: u64,
        reference: u32,
    ) -> ContactRequest {
        let mut r = req(sender, recipient, ts);
        r.account_reference = reference;
        r
    }

    #[test]
    fn should_take_the_last_replayed_private_payment_marker() {
        let mut m = test_identity(0x31);
        let base = test_identity(0x32).private_contact_requests_position_record();
        m.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            private_payments_unresolved: true,
            ..base
        });
        assert!(m.dashpay().private_payments_unrestored());
        m.apply_private_contact_requests_position(PrivateContactRequestsPosition {
            private_payments_unresolved: false,
            ..base
        });
        assert!(!m.dashpay().private_payments_unrestored());
    }

    #[test]
    fn basic_sent_incoming_auto_establish_remove_and_accept_flows() {
        let p = noop_persister();

        // Sent-only, then reciprocal incoming -> auto-establish.
        let mut m = test_identity(1);
        m.add_sent_contact_request(req(id(1), id(2), 10), &p)
            .unwrap();
        assert_eq!(m.dashpay.sent_contact_requests.len(), 1);
        assert!(m.dashpay.established_contacts.is_empty());
        // Idempotent re-ingest of same sent request.
        m.add_sent_contact_request(req(id(1), id(2), 10), &p)
            .unwrap();
        assert_eq!(m.dashpay.sent_contact_requests.len(), 1);
        m.add_incoming_contact_request(req(id(2), id(1), 11), &p)
            .unwrap();
        assert!(m.dashpay.sent_contact_requests.is_empty());
        assert!(m.dashpay.incoming_contact_requests.is_empty());
        assert!(m.dashpay.established_contacts.contains_key(&id(2)));

        // Incoming-only, then sent -> auto-establish; multiple requests stay isolated.
        let mut m = test_identity(1);
        m.add_incoming_contact_request(req(id(2), id(1), 10), &p)
            .unwrap();
        m.add_sent_contact_request(req(id(1), id(3), 11), &p)
            .unwrap();
        m.add_incoming_contact_request(req(id(4), id(1), 12), &p)
            .unwrap();
        m.add_sent_contact_request(req(id(1), id(2), 13), &p)
            .unwrap();
        assert_eq!(m.dashpay.established_contacts.len(), 1);
        assert_eq!(m.dashpay.sent_contact_requests.len(), 1);
        assert_eq!(m.dashpay.incoming_contact_requests.len(), 1);

        // Remove sent & incoming tombstones (present vs nonexistent).
        let (r_sent, cs_s) = m.remove_sent_contact_request(&id(3));
        assert!(r_sent.is_some());
        assert!(cs_s.removed_sent.contains(&SentContactRequestKey {
            owner_id: id(1),
            recipient_id: id(3),
        }));
        let (r_none, cs_none) = m.remove_sent_contact_request(&id(99));
        assert!(r_none.is_none() && cs_none.removed_sent.is_empty());

        let (r_in, cs_i) = m.remove_incoming_contact_request(&id(4));
        assert!(r_in.is_some());
        assert!(cs_i.removed_incoming.contains(&ReceivedContactRequestKey {
            owner_id: id(1),
            sender_id: id(4),
        }));
        let (r_none, cs_none) = m.remove_incoming_contact_request(&id(99));
        assert!(r_none.is_none() && cs_none.removed_incoming.is_empty());

        // accept_incoming_request requires both sides; succeeds when both present.
        let mut m = test_identity(1);
        m.dashpay
            .sent_contact_requests
            .insert(id(2), req(id(1), id(2), 1));
        let (res, cs) = m.accept_incoming_request(&id(2));
        assert!(res.is_none() && <ContactChangeSet as Merge>::is_empty(&cs));
        m.dashpay.sent_contact_requests.clear();
        m.dashpay
            .incoming_contact_requests
            .insert(id(2), req(id(2), id(1), 2));
        let (res, cs) = m.accept_incoming_request(&id(2));
        assert!(res.is_none() && <ContactChangeSet as Merge>::is_empty(&cs));
        m.dashpay
            .sent_contact_requests
            .insert(id(2), req(id(1), id(2), 1));
        let (res, cs) = m.accept_incoming_request(&id(2));
        assert_eq!(res.unwrap().contact_identity_id, id(2));
        assert!(cs.removed_sent.is_empty() && cs.removed_incoming.is_empty());
        assert!(cs.established.contains_key(&SentContactRequestKey {
            owner_id: id(1),
            recipient_id: id(2),
        }));
    }

    #[test]
    fn ignore_and_unignore_tombstones_and_cursor_rewinds() {
        let p = noop_persister();
        let mut m = test_identity(1);

        // Pending incoming -> emits both ignored and removed_incoming.
        m.add_incoming_contact_request(req(id(2), id(1), 1), &p)
            .unwrap();
        let cs = m.ignore_sender(&id(2));
        assert!(m.is_sender_ignored(&id(2)));
        assert!(m.dashpay.incoming_contact_requests.is_empty());
        assert!(cs.ignored.contains(&(id(1), id(2))));
        assert!(cs.removed_incoming.contains(&ReceivedContactRequestKey {
            owner_id: id(1),
            sender_id: id(2),
        }));

        // Unignore clears cursor and emits unignored; second unignore is no-op.
        m.dashpay.high_water_received_ms = Some(123_456);
        let cs = m.unignore_sender(&id(2));
        assert!(!m.is_sender_ignored(&id(2)));
        assert!(cs.unignored.contains(&(id(1), id(2))));
        assert_eq!(m.dashpay.high_water_received_ms, None);
        m.dashpay.high_water_received_ms = Some(999);
        let cs2 = m.unignore_sender(&id(2));
        assert!(<ContactChangeSet as Merge>::is_empty(&cs2));
        assert_eq!(m.dashpay.high_water_received_ms, Some(999));

        // Established contact with no pending incoming -> emits ignored, NO removed_incoming tombstone.
        m.add_incoming_contact_request(req(id(3), id(1), 1), &p)
            .unwrap();
        m.add_sent_contact_request(req(id(1), id(3), 2), &p)
            .unwrap();
        let cs = m.ignore_sender(&id(3));
        assert!(cs.ignored.contains(&(id(1), id(3))));
        assert!(cs.removed_incoming.is_empty());
        assert_eq!(m.dashpay.established_contacts.len(), 1);
    }

    #[test]
    fn other_sent_account_references_includes_pending_established_and_unconfirmed() {
        let p = noop_persister();
        let mut m = test_identity(1);
        for c in [id(2), id(3)] {
            m.add_sent_contact_request(req(id(1), c, 1), &p).unwrap();
        }
        m.add_incoming_contact_request(req(id(3), id(1), 2), &p)
            .unwrap();
        let mut others = m.other_sent_account_references(&id(9));
        others.sort();
        assert_eq!(others, vec![(id(2), 0), (id(3), 0)]);
        assert_eq!(m.other_sent_account_references(&id(3)), vec![(id(2), 0)]);

        let master = ExtendedPrivKey::new_master(Network::Testnet, &[42u8; 32]).unwrap();
        m.hold_unconfirmed_public_request(
            id(4),
            StateTransition::Batch(BatchTransition::V0(Default::default())),
            7,
            0,
            ExtendedPubKey::from_priv(&master),
        );
        assert!(m
            .other_sent_account_references(&id(9))
            .contains(&(id(4), 7)));
        assert!(!m
            .other_sent_account_references(&id(4))
            .iter()
            .any(|(to, _)| *to == id(4)));
    }

    #[test]
    fn rotation_resets_incoming_derived_fields_and_supersedes_sent_preserving_metadata() {
        let p = noop_persister();
        let mut m = test_identity(1);
        m.add_incoming_contact_request(req(id(2), id(1), 1), &p)
            .unwrap();
        m.add_sent_contact_request(req_ref(id(1), id(2), 2, 100), &p)
            .unwrap();
        {
            let est = m.dashpay.established_contacts.get_mut(&id(2)).unwrap();
            est.set_alias("Carol".into());
            est.set_note("note".into());
            est.hide();
            est.contact_account_label = Some("Old".into());
            est.contact_shielded_address = Some([9u8; 43]);
            est.payment_channel_broken = true;
        }
        m.dashpay.rescan_triggered.insert(id(2));

        // Incoming rotation drops label/shielded/broken.
        assert!(m
            .apply_rotated_incoming_request(req(id(2), id(1), 2000), &p)
            .unwrap());
        let est = &m.dashpay.established_contacts[&id(2)];
        assert_eq!(est.contact_account_label, None);
        assert_eq!(est.contact_shielded_address, None);
        assert!(!est.payment_channel_broken);

        // Outgoing rotation advances reference, clears rescan guard, preserves user metadata.
        m.add_sent_contact_request(req_ref(id(1), id(2), 3, 101), &p)
            .unwrap();
        assert_eq!(
            m.dashpay.established_contacts[&id(2)]
                .outgoing_request
                .account_reference,
            101
        );
        assert!(!m.dashpay.rescan_triggered.contains(&id(2)));
        assert_eq!(
            m.dashpay.established_contacts[&id(2)].alias.as_deref(),
            Some("Carol")
        );
        assert!(m.dashpay.established_contacts[&id(2)].is_hidden);

        // Same-ref re-ingest is a metadata- and rescan-guard-preserving no-op.
        m.dashpay.rescan_triggered.insert(id(2));
        m.add_sent_contact_request(req_ref(id(1), id(2), 4, 101), &p)
            .unwrap();
        assert!(m.dashpay.rescan_triggered.contains(&id(2)));

        // Pending-branch rotation advances reference before reciprocal establishes.
        let mut m2 = test_identity(1);
        m2.add_sent_contact_request(req_ref(id(1), id(2), 1, 100), &p)
            .unwrap();
        m2.add_sent_contact_request(req_ref(id(1), id(2), 2, 101), &p)
            .unwrap();
        assert_eq!(m2.prior_sent_account_reference(&id(2)), Some(101));
        assert!(m2.dashpay.established_contacts.is_empty());
        m2.add_incoming_contact_request(req(id(2), id(1), 3), &p)
            .unwrap();
        assert_eq!(
            m2.dashpay.established_contacts[&id(2)]
                .outgoing_request
                .account_reference,
            101
        );

        // Re-establishing via incoming preserves existing alias.
        m2.dashpay
            .established_contacts
            .get_mut(&id(2))
            .unwrap()
            .set_alias("Bob".into());
        m2.dashpay
            .sent_contact_requests
            .insert(id(2), req(id(1), id(2), 4));
        m2.add_incoming_contact_request(req(id(2), id(1), 5), &p)
            .unwrap();
        assert_eq!(
            m2.dashpay.established_contacts[&id(2)].alias.as_deref(),
            Some("Bob")
        );
    }

    #[test]
    fn persist_before_commit_keeps_memory_clean_for_retries_and_passes_over_older_sent() {
        let p = noop_persister();
        let mut m = test_identity(1);
        m.dashpay.established_contacts.insert(
            id(2),
            EstablishedContact::new(id(2), req_ref(id(1), id(2), 10, 100), req(id(2), id(1), 11)),
        );

        // Failed metadata persist surfaces Err and retry actually stores.
        let meta = ContactInfoPrivateData {
            alias_name: Some("New alias".into()),
            note: None,
            display_hidden: false,
            accepted_accounts: Vec::new(),
        };
        assert!(m
            .set_contact_metadata(&id(2), meta.clone(), &failing_persister())
            .is_err());
        let backend = Arc::new(RecordingPersister::new());
        let working = WalletPersister::new([0u8; 32], backend.clone());
        assert!(m.set_contact_metadata(&id(2), meta, &working).unwrap());
        assert_eq!(backend.stored().len(), 1);
        assert_eq!(
            m.dashpay.established_contacts[&id(2)].alias.as_deref(),
            Some("New alias")
        );

        // Failed sent rotation supersede leaves old ref in memory so retry succeeds.
        let rotated = req_ref(id(1), id(2), 12, 101);
        assert!(m
            .add_sent_contact_request(rotated.clone(), &failing_persister())
            .is_err());
        assert_eq!(
            m.dashpay.established_contacts[&id(2)]
                .outgoing_request
                .account_reference,
            100
        );
        m.add_sent_contact_request(rotated, &p).unwrap();
        assert_eq!(
            m.dashpay.established_contacts[&id(2)]
                .outgoing_request
                .account_reference,
            101
        );

        // Older sent requests are passed over in both pending and established states.
        for established in [false, true] {
            let mut m = test_identity(1);
            if established {
                m.add_incoming_contact_request(req(id(2), id(1), 1), &p)
                    .unwrap();
            }
            assert_eq!(
                m.track_sent_contact_request(req_ref(id(1), id(2), 5, 101), &p)
                    .unwrap(),
                SentContactRequestOutcome::Recorded
            );
            assert_eq!(
                m.track_sent_contact_request(req_ref(id(1), id(2), 4, 100), &p)
                    .unwrap(),
                SentContactRequestOutcome::Superseded
            );
            assert_eq!(
                m.track_sent_contact_request(req_ref(id(1), id(2), 5, 101), &p)
                    .unwrap(),
                SentContactRequestOutcome::AlreadyTracked
            );
            assert_eq!(
                m.track_sent_contact_request(req_ref(id(1), id(2), 6, 102), &p)
                    .unwrap(),
                SentContactRequestOutcome::Recorded
            );
            assert_eq!(m.prior_sent_account_reference(&id(2)), Some(102));
        }
    }

    #[test]
    fn auto_accept_verify_failed_cursors_apply_replay_and_private_reservations() {
        let p = noop_persister();

        // Auto-accept verify-failed keys by (sender, proof).
        let mut m = test_identity(1);
        let mk_aa = |fill: u8| {
            let mut r = req(id(2), id(1), 1);
            let mut proof = vec![fill; 70];
            proof[0] = 0x00;
            r.auto_accept_proof = Some(proof);
            r
        };
        let bad = mk_aa(0x11);
        assert!(m.should_enqueue_auto_accept(&id(2), &bad));
        m.mark_auto_accept_verify_failed(&id(2), bad.auto_accept_proof.as_deref().unwrap());
        assert!(!m.should_enqueue_auto_accept(&id(2), &bad));
        assert!(m.should_enqueue_auto_accept(&id(2), &mk_aa(0x22)));

        // High-water cursor never moves backward, preserves 0, respects concurrent reset.
        m.advance_high_water_received(None, Some(100));
        m.advance_high_water_received(Some(100), Some(200));
        m.advance_high_water_received(Some(200), Some(50));
        m.advance_high_water_received(Some(200), None);
        assert_eq!(m.dashpay().high_water_received_ms(), Some(200));
        m.advance_high_water_sent(None, Some(0));
        m.advance_high_water_sent(Some(0), None);
        assert_eq!(m.dashpay().high_water_sent_ms(), Some(0));
        m.add_incoming_contact_request(req(id(9), id(1), 1), &p)
            .unwrap();
        let _ = m.ignore_sender(&id(9));
        let _ = m.unignore_sender(&id(9));
        m.advance_high_water_received(Some(200), Some(300));
        assert_eq!(m.dashpay().high_water_received_ms(), None);
        m.advance_high_water_sent(Some(999), Some(1000));
        assert_eq!(m.dashpay().high_water_sent_ms(), Some(0));

        // apply_* reproduces without re-deciding auto-establish or rewinding cursor.
        let mut m = test_identity(1);
        let sent = req(id(1), id(2), 1);
        let incoming = req(id(2), id(1), 2);
        m.apply_sent_contact_request(sent.clone());
        m.apply_incoming_contact_request(incoming.clone());
        assert!(m.dashpay().established_contacts().is_empty());
        m.apply_removed_sent(&id(2));
        m.apply_removed_incoming(&id(2));
        assert!(m.dashpay().sent_contact_requests().is_empty());
        assert!(m.dashpay().incoming_contact_requests().is_empty());
        m.apply_sent_contact_request(sent.clone());
        m.apply_incoming_contact_request(incoming.clone());
        m.apply_established_contact(EstablishedContact::new(id(2), sent, incoming));
        assert!(m.dashpay().sent_contact_requests().is_empty());
        assert!(m.dashpay().incoming_contact_requests().is_empty());
        assert!(m.dashpay().established_contacts().contains_key(&id(2)));
        let persisted: BTreeSet<Identifier> = [id(3), id(4), id(5)].into();
        for s in &persisted {
            m.apply_ignored_sender(*s);
        }
        assert_eq!(m.dashpay().ignored_senders(), &persisted);
        m.advance_high_water_received(None, Some(100));
        m.apply_unignored_sender(&id(4));
        assert_eq!(m.dashpay().high_water_received_ms(), Some(100));

        // Private reply reservations: attempt isolation + restore + retarget.
        let mut m = test_identity(1);
        let a = m.reserve_private_reply(id(2)).unwrap();
        assert_eq!(m.reserve_private_reply(id(2)), None);
        m.note_private_reply_commitment(id(2), a, [0xA; 32]);
        m.settle_private_reply(&id(2), &[0xA; 32]);
        assert!(!m.dashpay().private_reply_pending(&id(2)));
        let b = m.reserve_private_reply(id(2)).unwrap();
        assert_ne!(a, b);
        m.release_private_reply(&id(2), a);
        m.note_private_reply_commitment(id(2), a, [0xA; 32]);
        m.settle_private_reply(&id(2), &[0xA; 32]);
        assert!(m.dashpay().private_reply_pending(&id(2)));
        m.note_private_reply_commitment(id(2), b, [0xB; 32]);
        m.settle_private_reply(&id(2), &[0xB; 32]);
        assert!(!m.dashpay().private_reply_pending(&id(2)));

        m.restore_private_reply(id(2), [0xB; 32]);
        assert_eq!(m.reserve_private_reply(id(2)), None);
        m.settle_private_reply(&id(2), &[0xB; 32]);
        assert!(!m.dashpay().private_reply_pending(&id(2)));
        let held = m.reserve_private_reply(id(3)).unwrap();
        m.restore_private_reply(id(3), [0xC; 32]);
        m.restore_private_reply(id(3), [0xD; 32]);
        m.release_private_reply(&id(3), held + 1);
        m.settle_private_reply(&id(3), &[0xD; 32]);
        assert!(m.dashpay().private_reply_pending(&id(3)));
        m.retarget_private_reply(id(3), [0xD; 32]);
        m.settle_private_reply(&id(3), &[0xC; 32]);
        assert!(m.dashpay().private_reply_pending(&id(3)));
        m.settle_private_reply(&id(3), &[0xD; 32]);
        assert!(!m.dashpay().private_reply_pending(&id(3)));
    }
}
