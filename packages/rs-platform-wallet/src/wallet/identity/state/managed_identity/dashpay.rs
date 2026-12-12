//! Per-identity DashPay social state.

use crate::wallet::identity::{
    ContactProfileEntry, ContactRequest, DashPayProfile, EstablishedContact, PaymentEntry,
};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;
use std::collections::{BTreeMap, BTreeSet};

/// How an identity and a contact exchanged private contact requests (protocol
/// version 15), and what those carry beyond what a [`ContactRequest`] holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrivateContact {
    /// The contact's tracked request to this identity came privately
    /// ([`ContactRequest::came_privately`]), so accepting it replies privately
    /// too.
    pub received_privately: bool,
    /// This identity's tracked request to the contact went privately.
    pub sent_privately: bool,
    /// The Orchard address the contact asked to be paid at privately: an
    /// 11-byte diversifier and a 32-byte transmission key.
    pub shielded_address: Option<[u8; 43]>,
}

/// The private request to one recipient that may be in flight: the attempt
/// that reserved it and, once sealed, the commitment of its entry. Only that
/// attempt notes the commitment or releases it; the private sync settles it
/// by the commitment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingPrivateReply {
    pub(crate) attempt: u64,
    pub(crate) commitment: Option<[u8; 32]>,
}

/// A public contact request to one recipient whose broadcast may have been
/// delivered, and whose outcome no proof settled yet
/// ([`DashPayState::public_contact_request_unconfirmed`]): the signed
/// transition, which a retry broadcasts again, and what recording the request
/// takes once it is proved on Platform. Only the attempt that held it settles
/// it.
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

    /// DIP-15 auto-accept proofs that failed cryptographic verification (or
    /// were expired / malformed) during a `drain_auto_accepts` pass, keyed by
    /// `SHA256(sender_id ‖ proof_bytes)`. Consulted by the sync sweep's
    /// auto-accept enqueue gate so a structurally-valid but cryptographically
    /// bogus `autoAcceptProof` on an attacker-published contact request is not
    /// re-enqueued every sweep (which would keep the "waiting to finish setup"
    /// banner permanently tripped).
    pub(super) auto_accept_verify_failed: BTreeSet<[u8; 32]>,

    /// Incremental-sync high-water marks (`$createdAt` ms of the newest
    /// `contactRequest` fetched) per direction. `None` ⇒ never synced; the
    /// next sweep does a full fetch. Held in memory: it survives across sweeps
    /// within a session but resets to `None` on cold restart, triggering one
    /// full re-fetch (safe — ingest is a fixpoint, so under-shoot is free).
    /// Durable cross-relaunch persistence is a follow-up; when added, restore
    /// must tolerate only under-shoot — never a value higher than the contact
    /// state justifies.
    pub(super) high_water_received_ms: Option<u64>,
    pub(super) high_water_sent_ms: Option<u64>,

    pub(super) private_contact_requests_position: u64,

    pub(super) private_contact_requests_read: bool,

    pub(super) private_store_read_height: Option<u64>,

    /// The highest `private_store_read_height` a rewind of the read reset:
    /// the store was seen at that height, so a read since, with the keys the
    /// rewind was for, counts as read to the end
    /// (`private_contact_requests_read`) only once it reaches it. A read from
    /// a node behind it would otherwise pass over entries the wallet already
    /// saw, which the earlier keys could not open. `None` before any rewind of
    /// a read. In memory only; never lowered.
    pub(super) private_store_read_floor: Option<u64>,

    pub(super) private_scan_keys: Option<[u8; 32]>,

    pub(super) private_shielded_addresses: BTreeMap<Identifier, [u8; 43]>,

    pub(super) pending_private_replies: BTreeMap<Identifier, PendingPrivateReply>,

    pub(super) public_contact_request_claims: BTreeMap<Identifier, u64>,

    pub(super) unconfirmed_public_requests: BTreeMap<Identifier, UnconfirmedPublicRequest>,

    pub(super) private_payments_unrestored: bool,

    /// Lowest Platform-assigned `$createdAtCoreBlockHeight` among OUR sent
    /// `contactRequest` docs to each recipient seen by a sweep this process.
    pub(super) earliest_sent_core_heights: BTreeMap<Identifier, u32>,

    pub(super) sent_sweep_completed: bool,

    /// DashPay profile (display name, bio, avatar, public message)
    /// published via the DashPay data contract. `None` until the
    /// profile has been fetched or set.
    pub profile: Option<DashPayProfile>,

    /// DashPay payment history keyed by transaction id (hex string).
    /// Each entry records a single Dash payment to or from a contact
    /// identity, with direction, amount, memo, and status.
    pub payments: BTreeMap<String, PaymentEntry>,

    /// Digest of the persisted transaction table against which each
    /// contact's historical sent-payment reconstruction sweep last completed.
    ///
    /// Hence a digest of the enumerated `(txid, wallet-funded)` rows, not a
    /// flag and not a chain height. The sweep stamps exactly the snapshot it
    /// scanned, so any change to the table — a rescan backfill delivering
    /// rows, the wallet-event adapter committing rows asynchronously behind
    /// the in-memory height, a mempool transaction with no height advance, a
    /// host fixing a row's funded attribution — changes the digest and makes
    /// the contact eligible again. Nothing has to know whether the host has
    /// "finished" delivering history (an answer no callback provides), no
    /// ordering between this sweep and the rescan reconcile has to hold, and
    /// a chain-height advance with no new wallet rows does NOT re-trigger the
    /// scan. A height stamp had both failure modes: it certified rows the
    /// pass never saw (committed later at the same height, or delivered by a
    /// backfill running below an already-stamped height) and re-ran the full
    /// scan on every block.
    ///
    /// In-memory only (never persisted): a relaunch re-sweeps once per contact,
    /// which is safe and far cheaper than re-scanning every pass forever.
    pub sent_payment_reconcile_swept_table: BTreeMap<Identifier, [u8; 32]>,

    /// Cached **contact** profiles keyed by the contact's identity id —
    /// established contacts, pending incoming-request senders, and (later)
    /// ignored senders, independent of relationship state. Populated by
    /// `sync_contact_profiles`; public-data only (never `contactInfo`-derived).
    pub contact_profiles: BTreeMap<Identifier, ContactProfileEntry>,

    /// Contacts handled by this process's historical-payment reconciliation.
    /// Only outgoing request changes clear the mark. Durable coverage decides
    /// whether to rewind; a process-local mark alone never certifies a scan.
    ///
    /// This set is the in-memory half of the guard and is never persisted: a
    /// relaunch clears it. Its durable half is the wallet's
    /// [`DashPayBackfillRecord`](crate::changeset::DashPayBackfillRecord),
    /// which the rescan reconcile writes on the same persistence round as the
    /// lowered cursor and consults on the next launch — the cursor it lowers
    /// is durable too (the host persists every height the rescan climbs
    /// through), so without the record every fresh process restored a cursor
    /// inside the climb and rewound again (dashpay/platform#4302). The two
    /// compose per contact: a mark here says "handled this process", an entry
    /// there says "covered from this height"; the request-state transitions
    /// that clear a mark here leave the record alone, and the reconcile
    /// re-arms a recorded contact only when its checkpoint has dropped below
    /// the height it was recorded at.
    pub rescan_triggered: BTreeSet<Identifier>,

    /// DashPay contact-crypto ops the unattended background sweep enqueued for
    /// THIS identity but could not perform because key material was unavailable
    /// (watch-only / signer locked). Drained when a signer is available
    /// (Keychain unlock, or any signer-present action). Secret-free — only
    /// on-chain ciphertext + public-key indices; each entry still carries its
    /// `owner_identity_id` (== this identity) as the drain's routing key and the
    /// SQLite key column. In-memory only for the live session: the queue is
    /// persisted to the changeset (SQLite backend), but `load()` does not
    /// restore it (nothing blocks that any more; see the storage crate's
    /// `pending_contact_crypto` reader), so after a restart the sweep
    /// re-enqueues what it needs. Deliberately NOT captured by
    /// `IdentityEntry::from_managed` — persistence rides the flat changeset
    /// delta, not a per-identity snapshot.
    /// See [`PendingContactCrypto`](crate::changeset::PendingContactCrypto).
    pub pending_contact_crypto: Vec<crate::changeset::PendingContactCrypto>,
}

// Read access to the guarded relationship/cursor fields. Mutation goes
// through the invariant-holding methods on `ManagedIdentity` (or their
// `apply_*` replay counterparts) — the fields themselves are sealed to
// this module tree so no caller can insert a relationship without the
// auto-establish / tombstone / compare-and-advance rules running.
impl DashPayState {
    /// Established contacts (bidirectional relationships) keyed by
    /// contact identity id.
    pub fn established_contacts(&self) -> &BTreeMap<Identifier, EstablishedContact> {
        &self.established_contacts
    }

    /// Sent contact requests (outgoing, not yet reciprocated) keyed by
    /// recipient id.
    pub fn sent_contact_requests(&self) -> &BTreeMap<Identifier, ContactRequest> {
        &self.sent_contact_requests
    }

    /// Incoming contact requests (not yet accepted) keyed by sender id.
    pub fn incoming_contact_requests(&self) -> &BTreeMap<Identifier, ContactRequest> {
        &self.incoming_contact_requests
    }

    /// Senders this identity has chosen to ignore (per-sender mute).
    pub fn ignored_senders(&self) -> &BTreeSet<Identifier> {
        &self.ignored_senders
    }

    /// Received-direction incremental-sync cursor (`$createdAt` ms of the
    /// newest fetched `contactRequest`). `None` ⇒ never synced this session.
    pub fn high_water_received_ms(&self) -> Option<u64> {
        self.high_water_received_ms
    }

    /// Sent-direction incremental-sync cursor. `None` ⇒ never synced this
    /// session.
    pub fn high_water_sent_ms(&self) -> Option<u64> {
        self.high_water_sent_ms
    }

    /// Our tracked outgoing request to `contact`: the established contact's
    /// outgoing side, else a pending sent request.
    pub fn outgoing_request(&self, contact: &Identifier) -> Option<&ContactRequest> {
        self.established_contacts
            .get(contact)
            .map(|established| &established.outgoing_request)
            .or_else(|| self.sent_contact_requests.get(contact))
    }

    /// The contact's tracked request to us: the established contact's
    /// incoming side, else a pending incoming request.
    pub fn incoming_request(&self, contact: &Identifier) -> Option<&ContactRequest> {
        self.established_contacts
            .get(contact)
            .map(|established| &established.incoming_request)
            .or_else(|| self.incoming_contact_requests.get(contact))
    }

    /// The position of DashPay's private contact request store to scan from
    /// next for this identity; see the field doc.
    pub fn private_contact_requests_position(&self) -> u64 {
        self.private_contact_requests_position
    }

    /// Whether a private request to `contact` is being paid for, or was paid
    /// for and is not yet read back from the store; see the field doc.
    pub fn private_reply_pending(&self, contact: &Identifier) -> bool {
        self.pending_private_replies.contains_key(contact)
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn private_replies_pending(&self) -> bool {
        !self.pending_private_replies.is_empty()
    }

    /// A recipient this identity holds a contact request in flight to, if
    /// any: a private request it is paying for or has not read back
    /// ([`Self::private_reply_pending`]), or a public one claimed and not yet
    /// recorded ([`Self::public_contact_request_claimed`]) or unconfirmed
    /// ([`Self::public_contact_request_unconfirmed`]).
    pub fn contact_request_in_flight(&self) -> Option<Identifier> {
        self.pending_private_replies
            .keys()
            .chain(self.public_contact_request_claims.keys())
            .chain(self.unconfirmed_public_requests.keys())
            .next()
            .copied()
    }

    /// Whether a public request to `contact` was broadcast and may have been
    /// delivered, with no proof settling its outcome yet; see the field doc.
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

    /// Whether this identity was loaded with a private contact request payment
    /// that may be unresolved, and no restoration from the shielded store has
    /// restored its reservations since: its public contact requests are held.
    pub fn private_payments_unrestored(&self) -> bool {
        self.private_payments_unrestored
    }

    /// Whether a private contact request this identity paid for may still be
    /// unresolved, as its position record stores it
    /// (`PrivateContactRequestsPosition::private_payments_unresolved`): it
    /// holds a private request it is paying for or has not read back, or it
    /// was loaded with one no restoration has restored since.
    pub fn private_payments_unresolved(&self) -> bool {
        !self.pending_private_replies.is_empty() || self.private_payments_unrestored
    }

    pub(crate) fn private_shielded_address(&self, contact: &Identifier) -> Option<[u8; 43]> {
        self.private_shielded_addresses.get(contact).copied()
    }

    /// Whether a public request to `contact` is being sent; see the field
    /// doc.
    pub fn public_contact_request_claimed(&self, contact: &Identifier) -> bool {
        self.public_contact_request_claims.contains_key(contact)
    }

    /// Whether a private sync read DashPay's private contact request store
    /// to its end for this identity since load; see the field doc.
    pub fn private_contact_requests_read(&self) -> bool {
        self.private_contact_requests_read
    }

    pub(crate) fn private_store_read_height(&self) -> Option<u64> {
        self.private_store_read_height
    }

    pub(crate) fn private_store_read_rewound(&self) -> bool {
        !self.private_contact_requests_read && self.private_store_read_floor.is_some()
    }

    /// How this identity and `contact` exchanged private requests, from the
    /// tracked requests either way; `None` when neither went privately.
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

    /// Whether a sent-request sweep completed this process; see the field doc.
    pub fn sent_sweep_completed(&self) -> bool {
        self.sent_sweep_completed
    }

    /// Earliest `$createdAtCoreBlockHeight` a sweep saw this process among our
    /// sent requests to `recipient`; see the field doc.
    pub fn earliest_sent_core_height(&self, recipient: &Identifier) -> Option<u32> {
        self.earliest_sent_core_heights.get(recipient).copied()
    }
}
