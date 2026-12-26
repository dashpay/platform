//! Per-identity DashPay social state.

use super::contact_requests::{predates, same_request};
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
    /// ([`ContactRequest::came_privately`]), so accepting it replies privately too.
    pub received_privately: bool,
    /// This identity's tracked request to the contact went privately.
    pub sent_privately: bool,
    /// The Orchard address the contact asked to be paid at privately: an
    /// 11-byte diversifier and a 32-byte transmission key.
    pub shielded_address: Option<[u8; 43]>,
}

/// The private request to one recipient that may be in flight: the attempt that reserved it and,
/// once sealed, the commitment of its entry. Only that attempt notes the commitment or releases it;
/// the private sync settles it by the commitment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingPrivateReply {
    pub(crate) attempt: u64,
    pub(crate) commitment: Option<[u8; 32]>,
}

/// A public contact request to one recipient whose broadcast may have been delivered, and whose
/// outcome no proof settled yet ([`DashPayState::public_contact_request_unconfirmed`]): the signed
/// transition, which a retry broadcasts again, and what recording the request takes once it is
/// proved on Platform. Only the attempt that held it settles it.
///
/// Held in memory only: a restart, or removing the wallet, drops it. After a restart nothing holds
/// back a private request to the pair while this one may still execute and publish it. One that
/// never lands and whose nonce is never used holds the pair, and the sender's removal, until then.
#[derive(Debug, Clone)]
pub(crate) struct UnconfirmedPublicRequest {
    pub(crate) attempt: u64,
    pub(crate) transition: StateTransition,
    pub(crate) account_reference: u32,
    pub(crate) account_index: u32,
    pub(crate) contact_xpub: ExtendedPubKey,
}

/// The request through a key exchange to one recipient that is being paid for, or was and is not
/// read back: the attempt that holds the recipient and the hash of its entry, by which a read of
/// DashPay's store settles it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PendingKeyExchangeRequest {
    pub(crate) attempt: u64,
    pub(crate) entry_hash: [u8; 32],
}

/// How far this process has read an identity's contact requests through key exchanges. A wallet
/// restored from its seed, or one of two devices, knows of a request it sent only once it read
/// it, so what goes to a contact next is not decided before. In memory only, as
/// [`DashPayState::private_contact_requests_read`] is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct KeyExchangeRequestsRead {
    /// The block every exchange of the identity is read to.
    exchanges_to: Option<u64>,
    /// Per bucket of DashPay's store read to its end, the block every request in it is read to.
    buckets_to: BTreeMap<u16, u64>,
}

impl KeyExchangeRequestsRead {
    /// The block every request in `buckets` is read to, with the exchanges they are under: `None`
    /// before the exchanges and each of those buckets were read to their end.
    pub(crate) fn read_to(&self, buckets: impl IntoIterator<Item = u16>) -> Option<u64> {
        buckets
            .into_iter()
            .map(|bucket| self.buckets_to.get(&bucket).copied())
            .fold(self.exchanges_to, Ord::min)
    }

    /// Notes what a later read got to. A height does not move back. `None` for the exchanges, or for
    /// a bucket, says that the read saw one it left unread: they count as not read until a read gets
    /// past it.
    pub(crate) fn note(
        &mut self,
        exchanges_to: Option<u64>,
        buckets_to: BTreeMap<u16, Option<u64>>,
    ) {
        self.exchanges_to = exchanges_to.map(|height| {
            self.exchanges_to
                .map_or(height, |read_to| read_to.max(height))
        });
        for (bucket, height) in buckets_to {
            match height {
                Some(height) => {
                    let read_to = self.buckets_to.entry(bucket).or_default();
                    *read_to = height.max(*read_to);
                }
                None => {
                    self.buckets_to.remove(&bucket);
                }
            }
        }
    }
}

/// DashPay social state carried by one [`ManagedIdentity`](super::ManagedIdentity).
#[derive(Debug, Clone, Default)]
pub struct DashPayState {
    pub(super) established_contacts: BTreeMap<Identifier, EstablishedContact>,

    pub(super) sent_contact_requests: BTreeMap<Identifier, ContactRequest>,

    pub(super) incoming_contact_requests: BTreeMap<Identifier, ContactRequest>,

    pub(super) ignored_senders: BTreeSet<Identifier>,

    pub(super) auto_accept_verify_failed: BTreeSet<[u8; 32]>,

    /// Incremental-sync high-water marks (`$createdAt` ms of the newest `contactRequest` fetched)
    /// per direction. `None` ⇒ never synced; the next sweep does a full fetch. Held in memory: it
    /// survives across sweeps within a session but resets to `None` on cold restart, triggering one
    /// full re-fetch (safe — ingest is a fixpoint, so under-shoot is free). Durable cross-relaunch
    /// persistence is a follow-up; when added, restore must tolerate only under-shoot — never a
    /// value higher than the contact state justifies.
    pub(super) high_water_received_ms: Option<u64>,
    pub(super) high_water_sent_ms: Option<u64>,

    pub(super) private_contact_requests_position: u64,

    pub(super) private_contact_requests_read: bool,

    pub(super) private_store_read_height: Option<u64>,

    /// The highest `private_store_read_height` a rewind of the read reset: the store was seen at
    /// that height, so a read since, with the keys the rewind was for, counts as read to the end
    /// (`private_contact_requests_read`) only once it reaches it. A read from a node behind it
    /// would otherwise pass over entries the wallet already saw, which the earlier keys could not
    /// open. `None` before any rewind of a read. In memory only; never lowered.
    pub(super) private_store_read_floor: Option<u64>,

    pub(super) private_scan_keys: Option<[u8; 32]>,

    pub(super) private_shielded_addresses: BTreeMap<Identifier, [u8; 43]>,

    pub(super) pending_private_replies: BTreeMap<Identifier, PendingPrivateReply>,

    /// The recipients of a request through a key exchange that is being paid for, or was and is
    /// not read back. After a restart it is restored from the saved spends, whose records name the
    /// two (`PaidContactRequest::ThroughKeyExchange`). One whose record a scan dropped, because the
    /// spend was seen to execute, is not (dashpay/platform#7030).
    pub(super) pending_key_exchange_requests: BTreeMap<Identifier, PendingKeyExchangeRequest>,

    /// The contacts whose latest request from this identity is a rotation that a read found and no
    /// call has given to its caller. The app that asked for it was ended, no node answered, or
    /// another device of the seed sent it, so the user may still see the one before it: the next
    /// rotation they ask for is answered with this one, and nothing is paid. Each with its account
    /// reference: another request tracked for the contact is not it. The shielded store keeps them
    /// too (`shielded::untold_rotations`), and gives them back when the wallet is bound to it.
    pub(super) unanswered_rotations: BTreeMap<Identifier, u32>,

    pub(super) key_exchange_requests_read: KeyExchangeRequestsRead,

    pub(super) public_contact_request_claims: BTreeMap<Identifier, u64>,

    pub(super) unconfirmed_public_requests: BTreeMap<Identifier, UnconfirmedPublicRequest>,

    pub(super) private_payments_unrestored: bool,

    pub(super) earliest_sent_core_heights: BTreeMap<Identifier, u32>,

    pub(super) sent_sweep_completed: bool,

    /// DashPay profile (display name, bio, avatar, public message) published via the DashPay data
    /// contract. `None` until the profile has been fetched or set.
    pub profile: Option<DashPayProfile>,

    /// DashPay payment history keyed by transaction id (hex string).
    pub payments: BTreeMap<String, PaymentEntry>,

    /// Digest of the persisted transaction table against which each
    /// contact's historical sent-payment reconstruction sweep last completed.
    ///
    /// Hence a digest of the enumerated `(txid, wallet-funded)` rows, not a flag and not a chain
    /// height. The sweep stamps exactly the snapshot it scanned, so any change to the table — a
    /// rescan backfill delivering rows, the wallet-event adapter committing rows asynchronously
    /// behind the in-memory height, a mempool transaction with no height advance, a host fixing a
    /// row's funded attribution — changes the digest and makes the contact eligible again. Nothing
    /// has to know whether the host has "finished" delivering history (an answer no callback
    /// provides), no ordering between this sweep and the rescan reconcile has to hold, and a
    /// chain-height advance with no new wallet rows does NOT re-trigger the scan. A height stamp
    /// had both failure modes: it certified rows the pass never saw (committed later at the same
    /// height, or delivered by a backfill running below an already-stamped height) and re-ran the
    /// full scan on every block.
    ///
    /// In-memory only (never persisted): a relaunch re-sweeps once per contact,
    /// which is safe and far cheaper than re-scanning every pass forever.
    pub sent_payment_reconcile_swept_table: BTreeMap<Identifier, [u8; 32]>,

    /// Cached **contact** profiles keyed by the contact's identity id — established contacts,
    /// pending incoming-request senders, and (later) ignored senders, independent of relationship
    /// state. Populated by `sync_contact_profiles`; public-data only (never `contactInfo`-derived).
    pub contact_profiles: BTreeMap<Identifier, ContactProfileEntry>,

    /// The block height of the proof each entry of `contact_profiles` was
    /// taken from, so a proof from a node behind it is refused rather than
    /// reverting a newer profile. In-memory only: a relaunch starts empty and
    /// takes the first answer.
    pub(crate) contact_profile_heights: BTreeMap<Identifier, u64>,

    /// The block a state transition stream reported each contact's profile
    /// to have changed in, the latest per contact, until a profile read is
    /// proved at that height or above. Such a contact is due at every
    /// contact-profile sweep, whatever its check time. In-memory only, and
    /// only ever holds contacts of this identity.
    pub(crate) contact_profile_changes: BTreeMap<Identifier, u64>,

    /// `contact_profiles` changed since the last store of it confirmed
    /// durable. A failed or unconfirmed store leaves it set, and every sweep
    /// stores a fresh snapshot until one is confirmed. In-memory only: a
    /// relaunch loads what is persisted.
    pub(crate) contact_profiles_unsettled: bool,

    /// Contacts handled by this process's historical-payment reconciliation.
    /// Only outgoing request changes clear the mark. Durable coverage decides
    /// whether to rewind; a process-local mark alone never certifies a scan.
    ///
    /// This set is the in-memory half of the guard and is never persisted: a relaunch clears it.
    /// Its durable half is the wallet's
    /// [`DashPayBackfillRecord`](crate::changeset::DashPayBackfillRecord), which the rescan
    /// reconcile writes on the same persistence round as the lowered cursor and consults on the
    /// next launch — the cursor it lowers is durable too (the host persists every height the rescan
    /// climbs through), so without the record every fresh process restored a cursor inside the
    /// climb and rewound again (dashpay/platform#4302). The two compose per contact: a mark here
    /// says "handled this process", an entry there says "covered from this height"; the
    /// request-state transitions that clear a mark here leave the record alone, and the reconcile
    /// re-arms a recorded contact only when its checkpoint has dropped below the height it was
    /// recorded at.
    pub rescan_triggered: BTreeSet<Identifier>,

    /// DashPay contact-crypto ops the unattended background sweep enqueued for THIS identity but
    /// could not perform because key material was unavailable (watch-only / signer locked).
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

    /// The identities whose profile the contact-profile sweep keeps for this
    /// identity: established contacts and the senders of pending incoming
    /// requests. One both ways is named twice.
    pub(crate) fn contact_profile_targets(&self) -> impl Iterator<Item = &Identifier> {
        self.established_contacts
            .keys()
            .chain(self.incoming_contact_requests.keys())
    }

    /// Whether a change of `contact_id`'s profile in the block at `height`
    /// leaves a read owed: this identity keeps that profile, and the cached
    /// one was not proved at `height` or above.
    pub(crate) fn owes_contact_profile_read(&self, contact_id: &Identifier, height: u64) -> bool {
        self.contact_profile_targets().any(|id| id == contact_id)
            && self
                .contact_profile_heights
                .get(contact_id)
                .is_none_or(|proved_at| *proved_at < height)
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

    /// Whether a request through a key exchange to `contact` is being paid for, or was paid for
    /// and is not yet read back from DashPay's store.
    pub fn key_exchange_request_pending(&self, contact: &Identifier) -> bool {
        self.pending_key_exchange_requests.contains_key(contact)
    }

    /// Whether the latest request to `contact` is a rotation no call has given to its caller.
    #[cfg(feature = "shielded")]
    pub(crate) fn rotation_unanswered(&self, contact: &Identifier) -> bool {
        self.outgoing_request(contact).is_some_and(|latest| {
            latest.came_through_key_exchange()
                && self.unanswered_rotations.get(contact) == Some(&latest.account_reference)
        })
    }

    /// Whether `sent`, a request of this identity that a read found, takes the place of an earlier one
    /// through a key exchange to the same contact. With none tracked before, nobody was shown an
    /// older one.
    pub(crate) fn is_rotation(&self, sent: &ContactRequest) -> bool {
        sent.came_through_key_exchange()
            && self
                .outgoing_request(&sent.recipient_id)
                .is_some_and(|tracked| {
                    tracked.came_through_key_exchange()
                        && !same_request(tracked, sent)
                        && !predates(sent, tracked)
                })
    }

    /// How far this process has read the identity's requests through key exchanges.
    pub(crate) fn key_exchange_requests_read(&self) -> &KeyExchangeRequestsRead {
        &self.key_exchange_requests_read
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn private_replies_pending(&self) -> bool {
        !self.pending_private_replies.is_empty()
    }

    /// A recipient this identity holds a contact request in flight to, if any: a private request it
    /// is paying for or has not read back ([`Self::private_reply_pending`]), or a public one
    /// claimed and not yet recorded ([`Self::public_contact_request_claimed`]) or unconfirmed
    /// ([`Self::public_contact_request_unconfirmed`]), or one through a key exchange
    /// ([`Self::key_exchange_request_pending`]).
    pub fn contact_request_in_flight(&self) -> Option<Identifier> {
        self.pending_private_replies
            .keys()
            .chain(self.public_contact_request_claims.keys())
            .chain(self.unconfirmed_public_requests.keys())
            .chain(self.pending_key_exchange_requests.keys())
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

    /// Whether a private contact request this identity paid for may still be unresolved, as its
    /// position record stores it (`PrivateContactRequestsPosition::private_payments_unresolved`):
    /// it holds a private request it is paying for or has not read back, or it was loaded with one
    /// no restoration has restored since.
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
