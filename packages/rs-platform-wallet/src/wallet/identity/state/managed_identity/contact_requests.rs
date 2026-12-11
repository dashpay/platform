//! Contact request management for ManagedIdentity
//!
//! This module handles the bidirectional contact request flow:
//! - Sending contact requests (outgoing)
//! - Receiving contact requests (incoming)
//! - Automatically establishing contacts when both parties send requests

use super::dashpay::{PendingPrivateReply, UnconfirmedPublicRequest};
use super::ManagedIdentity;
use crate::changeset::{
    ContactChangeSet, ContactRequestEntry, PrivateContactRequestsPosition,
    ReceivedContactRequestKey, SentContactRequestKey,
};
use crate::wallet::identity::crypto::contact_info::ContactInfoPrivateData;
use crate::wallet::persister::WalletPersister;
use crate::{ContactRequest, EstablishedContact};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, Purpose};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;
use platform_encryption::account_reference_version;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};

/// The attempt id the next private request reservation or public request
/// claim takes. Process-wide, so a handle that outlived its wallet's removal
/// and re-creation under the same id cannot release a reservation or a claim
/// the new wallet made.
static NEXT_CONTACT_REQUEST_ATTEMPT: AtomicU64 = AtomicU64::new(0);

/// A new attempt id ([`NEXT_CONTACT_REQUEST_ATTEMPT`]).
fn next_contact_request_attempt() -> u64 {
    NEXT_CONTACT_REQUEST_ATTEMPT.fetch_add(1, Ordering::Relaxed)
}

/// What became of a request handed to
/// [`ManagedIdentity::track_sent_contact_request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SentContactRequestOutcome {
    /// Recorded: it is the request tracked for its recipient now.
    Recorded,
    /// Already the request tracked for its recipient, by its account
    /// reference: nothing was written.
    AlreadyTracked,
    /// Older than the request tracked for its recipient ([`predates`]),
    /// which stays the one tracked: nothing was written.
    Superseded,
}

/// Whether `candidate` and `tracked`, requests between one pair, are the same
/// request: the same account reference, of the same kind. The two kinds live
/// under separate unique indexes and the reference is the sender's to choose,
/// so a `contactRequestV2` may carry the number a classical request carried:
/// it is then a new request, which supersedes the classical one
/// ([`freshness`]), and never a re-read of it.
pub(crate) fn is_same_request(candidate: &ContactRequest, tracked: &ContactRequest) -> bool {
    candidate.account_reference == tracked.account_reference
        && candidate.names_key_exchange() == tracked.names_key_exchange()
}

/// Whether `candidate` is older than `tracked`, a request between the same
/// pair, as [`freshness`] orders them.
pub(crate) fn predates(candidate: &ContactRequest, tracked: &ContactRequest) -> bool {
    freshness(candidate) < freshness(tracked)
}

/// How fresh a request between one pair is, for collapsing a sweep's requests
/// and for passing over older ones alike.
///
/// First by its format: a request that names a key exchange (a
/// `contactRequestV2`, protocol version 16) is newer than every classical
/// one. The two kinds keep separate rotation sequences, each starting at
/// version 0 (a reference is masked with its kind's own key and lives under
/// its own document type's unique index), so their versions say nothing of
/// each other, and from protocol version 16 no new public classical request
/// can be made. Then, within a kind, by its account reference's version,
/// which a rotation bumps, then by its creation time, then by the reference
/// itself so that equal times order deterministically. A replay of an older
/// request appended again later has a newer time but an older version.
pub(crate) fn freshness(request: &ContactRequest) -> (bool, u32, u64, u32) {
    (
        request.names_key_exchange(),
        account_reference_version(request.account_reference),
        request.created_at,
        request.account_reference,
    )
}

impl ManagedIdentity {
    /// The masked `accountReference` of the most recent request WE sent
    /// to `recipient`, or `None` if we've never sent one.
    ///
    /// Load-bearing for rotation: the next request's rotation version
    /// is derived by un-masking this prior reference and bumping it. The
    /// prior request lives in `sent_contact_requests` while pending but is
    /// moved into `established_contacts[..].outgoing_request` once the
    /// contact establishes — and rotation (re-keying) happens precisely on
    /// an established relationship. Consulting only the pending map would
    /// return `None` for every established contact, resetting the version
    /// to 0 and reproducing the original reference, which the contract's
    /// `($ownerId, toUserId, accountReference)` unique index rejects. So
    /// this checks both maps.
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

    /// [`Self::prior_sent_account_reference`] when the most recent request we
    /// sent to `recipient` is of the kind asked for, one that names a key
    /// exchange (`contactRequestV2`) or a classical one, and `None` when it is
    /// of the other kind.
    ///
    /// The rotation version of a request follows the previous request of its
    /// own kind. A reference of the other kind was masked with another key
    /// (the sender recovery secret for a `contactRequestV2`, the sender's
    /// encryption key for a classical one), so it un-masks to nothing, and it
    /// lives under the other document type's unique index, so it cannot
    /// collide.
    pub fn prior_sent_account_reference_of_kind(
        &self,
        recipient: &Identifier,
        names_key_exchange: bool,
    ) -> Option<u32> {
        self.dashpay
            .sent_contact_requests
            .get(recipient)
            .or_else(|| {
                self.dashpay
                    .established_contacts
                    .get(recipient)
                    .map(|c| &c.outgoing_request)
            })
            .filter(|request| request.names_key_exchange() == names_key_exchange)
            .map(|request| request.account_reference)
    }

    /// The contact requests this identity has sent to contacts other than
    /// `recipient`, as `(recipient, account reference)`.
    ///
    /// Both maps, as for [`Self::prior_sent_account_reference`]: a request
    /// leaves `sent_contact_requests` for
    /// `established_contacts[..].outgoing_request` once its contact
    /// establishes, and what it issued stays issued. A request whose
    /// broadcast is not settled yet counts too: it may already be on
    /// Platform.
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
                    .map(|contact| &contact.outgoing_request),
            )
            .map(|request| (request.recipient_id, request.account_reference))
            .chain(
                self.dashpay
                    .unconfirmed_public_requests
                    .iter()
                    .map(|(to, request)| (*to, request.account_reference)),
            )
            .filter(|(to, _)| to != recipient)
            .collect()
    }

    /// Add a sent contact request.
    ///
    /// If there's already an incoming request from the recipient, the
    /// contact is auto-established. Persists the resulting
    /// [`ContactChangeSet`] via `persister` and returns `()`.
    ///
    /// **Sent-side ingest guard.** A recurring sweep re-ingests the
    /// identity's own sent requests on every pass; without a guard that
    /// would create a phantom pending-sent row + a changeset write per
    /// contact per sweep, and an `EstablishedContact::new` for an
    /// already-established pair would wipe the user's alias / note /
    /// hide-flag / accepted-accounts. So this method is a **no-op** when
    /// the recipient is already tracked — established or pending-sent —
    /// with the SAME outgoing `accountReference` (symmetric to the
    /// received-side dedup in `sync_contact_requests`). When it must
    /// (re-)establish against a pre-existing incoming request, it MERGES
    /// into any existing `EstablishedContact` to preserve metadata.
    ///
    /// **Sent-side rotation supersede.** When we re-send to an
    /// already-established contact with a *different* outgoing
    /// `accountReference` (a re-key: we rotated our own receiving xpub and
    /// broadcast a superseding request), the established contact's
    /// `outgoing_request` is advanced in place — the mirror of
    /// [`Self::apply_rotated_incoming_request`] on the receive side. Without
    /// this the tracked outgoing reference stays frozen at the first send,
    /// so the next rotation re-derives (un-mask → bump) from the stale
    /// version and collides with the already-broadcast reference on the
    /// contract's `($ownerId, toUserId, accountReference)` unique index,
    /// permanently breaking rotation after one use. User metadata is
    /// preserved (only `outgoing_request` moves).
    pub fn add_sent_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<(), crate::changeset::PersistenceError> {
        self.track_sent_contact_request(request, persister)
            .map(|_| ())
    }

    /// [`Self::add_sent_contact_request`], answering what became of the
    /// request.
    ///
    /// **Freshness.** The order of a pair's sent requests is kept here, for
    /// every caller: a request older than the one tracked for its recipient
    /// ([`predates`]) is no rotation, whoever hands it in (a sweep replaying
    /// an old document, a send that looked its request up before a newer one
    /// was read in, a settle of a held request). It is passed over and the
    /// tracked request stays: superseding with it would re-derive the next
    /// rotation from a retired reference.
    pub(crate) fn track_sent_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<SentContactRequestOutcome, crate::changeset::PersistenceError> {
        let owner_id = self.id();
        let recipient_id = request.recipient_id;

        if self
            .dashpay
            .outgoing_request(&recipient_id)
            .is_some_and(|tracked| {
                !is_same_request(&request, tracked) && predates(&request, tracked)
            })
        {
            return Ok(SentContactRequestOutcome::Superseded);
        }

        // Sent-side guard / rotation supersede: already established.
        if let Some(existing) = self.dashpay.established_contacts.get(&recipient_id) {
            // Same outgoing reference → a re-ingest of a doc we already
            // track carries no new information; re-establishing would wipe
            // user metadata, so it's a no-op.
            if is_same_request(&request, &existing.outgoing_request) {
                return Ok(SentContactRequestOutcome::AlreadyTracked);
            }
            // Different outgoing reference → a rotation re-send. Advance
            // `outgoing_request` so the next rotation reads the fresh
            // version, preserving all user metadata. Persist BEFORE
            // committing to memory (same order as `set_contact_metadata`):
            // if the store fails, memory must stay on the old reference so
            // the retry sweep doesn't hit the same-reference no-op guard
            // above and silently lose the rotation from disk for the
            // process lifetime.
            let mut updated = existing.clone();
            updated.outgoing_request = request;
            let mut cs = ContactChangeSet::default();
            cs.established.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id,
                },
                updated.clone(),
            );
            persister.store(cs.into())?;
            self.dashpay
                .established_contacts
                .insert(recipient_id, updated);
            // Our receiving account's scan checkpoint is derived from this
            // outgoing request alone, so a new one invalidates its rescan
            // guard. Incoming-side changes never touch the guard: the contact
            // must not be able to force rescans of our receiving account.
            self.dashpay.rescan_triggered.remove(&recipient_id);
            return Ok(SentContactRequestOutcome::Recorded);
        }
        // Already tracked as a pending sent request. Same outgoing
        // reference → no-op (no phantom row, no redundant changeset
        // write). Different reference → the pending mirror of the
        // established-branch rotation supersede above: we rotated and
        // broadcast a superseding request to a recipient who hasn't
        // reciprocated yet. Without the supersede the pending map stays
        // frozen at the first send's reference, so the NEXT rotation
        // re-derives (un-mask → bump) from the stale version and
        // reproduces an already-broadcast reference — rejected forever
        // by the contract's `($ownerId, toUserId, accountReference)`
        // unique index. Persist BEFORE committing to memory, same as
        // the established branch and for the same retry reason.
        if let Some(existing) = self.dashpay.sent_contact_requests.get(&recipient_id) {
            if is_same_request(&request, existing) {
                return Ok(SentContactRequestOutcome::AlreadyTracked);
            }
            let mut cs = ContactChangeSet::default();
            cs.sent_requests.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id,
                },
                ContactRequestEntry {
                    request: request.clone(),
                },
            );
            persister.store(cs.into())?;
            self.dashpay
                .sent_contact_requests
                .insert(recipient_id, request);
            self.dashpay.rescan_triggered.remove(&recipient_id);
            return Ok(SentContactRequestOutcome::Recorded);
        }

        let mut cs = ContactChangeSet::default();

        // Fresh send. Persist BEFORE committing to memory, as both rotation
        // branches above already do — this branch is what the recurring
        // sweep's sent-side ingest runs, and its retry is gated on these very
        // maps: a store failure that had already committed leaves the
        // established / sent entry in memory, so the next sweep's re-fetch of
        // the held-back range hits the same-reference no-op guard at the top
        // of this method, returns `Ok(())`, reports a complete pass and
        // advances the cursor. The write never reaches the backend and the
        // relationship disappears at the next restart.
        //
        // `get`, not `remove`: the incoming request has to survive a failed
        // store, or the retry can no longer reproduce the auto-establish.
        if let Some(incoming_request) = self
            .dashpay
            .incoming_contact_requests
            .get(&recipient_id)
            .cloned()
        {
            // Automatically establish the contact — per the ContactChangeSet
            // auto-establishment contract, `established` implies the matching
            // pending entries are dropped, so we don't also emit a
            // `removed_incoming` tombstone here. Preserve metadata if a
            // prior `EstablishedContact` exists for this pair.
            let contact = match self.dashpay.established_contacts.get(&recipient_id) {
                Some(existing) => EstablishedContact::reestablish_preserving_metadata(
                    existing,
                    request,
                    incoming_request,
                ),
                None => EstablishedContact::new(recipient_id, request, incoming_request),
            };
            cs.established.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id,
                },
                contact.clone(),
            );
            persister.store(cs.into())?;
            self.dashpay.incoming_contact_requests.remove(&recipient_id);
            self.dashpay
                .established_contacts
                .insert(recipient_id, contact);
            self.dashpay.rescan_triggered.remove(&recipient_id);
        } else {
            // No matching incoming request, just add as sent
            cs.sent_requests.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id,
                },
                ContactRequestEntry {
                    request: request.clone(),
                },
            );
            persister.store(cs.into())?;
            self.dashpay
                .sent_contact_requests
                .insert(recipient_id, request);
        }
        Ok(SentContactRequestOutcome::Recorded)
    }

    /// Ignore `sender_id` (per-sender mute, = block, reversible).
    ///
    /// Drops the sender's pending incoming entry (if present) and records
    /// the sender in `ignored_senders` so the recurring sync ingest path
    /// won't resurrect *any* of that sender's still-on-platform immutable
    /// `contactRequest` documents — including rotated ones with a bumped
    /// `accountReference`. Suppression is per-sender by design (unlike the
    /// old per-`(sender, accountReference)` reject). Returns the
    /// [`ContactChangeSet`] carrying the ignore (the caller is responsible
    /// for persisting it through the same write guard it holds).
    pub fn ignore_sender(&mut self, sender_id: &Identifier) -> ContactChangeSet {
        let owner_id = self.id();
        let removed = self
            .dashpay
            .incoming_contact_requests
            .remove(sender_id)
            .is_some();
        self.dashpay.ignored_senders.insert(*sender_id);

        let mut cs = ContactChangeSet::default();
        // Emit `removed_incoming` too — NOT just the ignore entry. The
        // Rust SQLite contacts writer DELETEs the persisted
        // `state='received'` row only on a `removed_incoming` entry; its
        // `ignored` branch upserts solely the ignored-senders table.
        // Without this the ignored sender's row survives in SQLite and
        // rehydrates as a live incoming entry on the next load — the
        // user's ignore is silently undone on that backend. (The SwiftData
        // persister already deletes the row via its `ignored` handler, so
        // this makes the two backends consistent.)
        //
        // Guarded on an ACTUAL removal — the same `removed.is_some()`
        // discipline as `remove_incoming_contact_request` /
        // `remove_sent_contact_request`. Ignoring a sender who has no
        // pending incoming entry (e.g. an already-established contact, or
        // one that raced auto-establish) must not emit a tombstone: the
        // contacts table is one row per pair, so an unconditional
        // tombstone would DELETE the established row — outgoing/incoming
        // blobs plus the user's alias/note/hidden/accepted-accounts —
        // while memory keeps the contact established.
        if removed {
            cs.removed_incoming.insert(ReceivedContactRequestKey {
                owner_id,
                sender_id: *sender_id,
            });
        }
        cs.ignored.insert((owner_id, *sender_id));
        cs
    }

    /// Whether `sender_id` is ignored (per-sender). When `true`, ALL of
    /// the sender's incoming requests are suppressed from the main pending
    /// list — including rotated (bumped-`accountReference`) ones.
    pub fn is_sender_ignored(&self, sender_id: &Identifier) -> bool {
        self.dashpay.ignored_senders.contains(sender_id)
    }

    /// Marker key for the auto-accept verify-failed set:
    /// `SHA256(sender_id ‖ proof_bytes)`. Keying on the proof bytes (not the
    /// sender alone) means a DIFFERENT proof from the same sender is not
    /// suppressed by a prior bad one.
    pub fn auto_accept_verify_failed_key(sender_id: &Identifier, proof: &[u8]) -> [u8; 32] {
        use dashcore::hashes::{sha256, HashEngine};
        let mut engine = sha256::Hash::engine();
        engine.input(&sender_id.to_buffer());
        engine.input(proof);
        sha256::Hash::from_engine(engine).to_byte_array()
    }

    /// Hard cap on [`Self::auto_accept_verify_failed`] (32 KiB of keys at
    /// most). Every entry is attacker-funded (one distinct malformed
    /// `contactRequest` document per key, each costing platform credits to
    /// publish), so the set stays tiny in any legitimate wallet; the cap only
    /// bounds memory against a griefer willing to keep paying. Evicting an
    /// arbitrary entry over cap is safe — an evicted proof merely re-verifies
    /// (and re-fails) on the next sweep, which the per-launch-retry design
    /// already treats as harmless.
    pub const AUTO_ACCEPT_VERIFY_FAILED_CAP: usize = 1024;

    /// Record that `proof` (from `sender_id`) failed cryptographic verification
    /// permanently, so the sync sweep's enqueue gate does not re-queue it. Only
    /// PERMANENT failures should be marked; transient ones must stay retryable.
    /// In-memory only — cleared on relaunch (retry once per launch). Bounded by
    /// [`Self::AUTO_ACCEPT_VERIFY_FAILED_CAP`]: over cap, an arbitrary existing
    /// entry is evicted to make room (see the cap docs for why that is safe).
    pub fn mark_auto_accept_verify_failed(&mut self, sender_id: &Identifier, proof: &[u8]) {
        while self.dashpay.auto_accept_verify_failed.len() >= Self::AUTO_ACCEPT_VERIFY_FAILED_CAP {
            self.dashpay.auto_accept_verify_failed.pop_first();
        }
        self.dashpay
            .auto_accept_verify_failed
            .insert(Self::auto_accept_verify_failed_key(sender_id, proof));
    }

    /// Whether `proof` (from `sender_id`) has already failed verification this
    /// launch — the enqueue gate consults this before re-queuing an
    /// `AutoAccept` op.
    pub fn is_auto_accept_verify_failed(&self, sender_id: &Identifier, proof: &[u8]) -> bool {
        self.dashpay
            .auto_accept_verify_failed
            .contains(&Self::auto_accept_verify_failed_key(sender_id, proof))
    }

    /// Whether an inbound `request` from `sender_id` should be queued for the
    /// next signer-present auto-accept drain. The signerless sweep can only do
    /// cheap local checks here — the cryptographic verify runs in the drain:
    ///
    /// 1. Not already an established contact.
    /// 2. Carries a structurally-valid `autoAcceptProof` (DIP-15 size band +
    ///    the ECDSA key-type lead byte). The lower bound is the exact ECDSA
    ///    proof length — `key_type(1) + timestamp(4) + sig_size(1) +
    ///    signature(64) = 70` — so a shorter `0x00`-led byte run can't burn a
    ///    drain round-trip before being discarded as malformed.
    /// 3. Not a proof a prior drain already rejected cryptographically this
    ///    launch (see [`Self::is_auto_accept_verify_failed`]). Keyed by
    ///    `(sender, proof)`, so a DIFFERENT proof from the same sender still
    ///    enqueues — only the exact bad blob is suppressed. Without this an
    ///    attacker-published garbage proof would re-enqueue every sweep,
    ///    keeping the "waiting to finish setup" banner permanently tripped.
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

    /// Un-ignore `sender_id` (reverse [`Self::ignore_sender`]).
    ///
    /// Removes the sender from `ignored_senders` AND rewinds the received
    /// high-water cursor to `None`. The rewind is load-bearing: while the
    /// sender was ignored, the recurring sweep kept advancing the cursor
    /// past their on-chain requests, so without resetting it the next
    /// sweep's incremental `$createdAt >` query would never re-fetch them
    /// and the un-ignored sender's request would never reappear. `None`
    /// forces one full re-fetch (safe — ingest is a fixpoint).
    ///
    /// Returns a [`ContactChangeSet`] carrying the ignore tombstone removal
    /// (the caller persists it through its write guard). The cursor reset
    /// is in-memory only (the high-water mark is not itself persisted; it
    /// resets to `None` on cold restart anyway), so no changeset field is
    /// needed for it. A no-op (empty changeset) when the sender wasn't
    /// ignored.
    pub fn unignore_sender(&mut self, sender_id: &Identifier) -> ContactChangeSet {
        let owner_id = self.id();
        let was_ignored = self.dashpay.ignored_senders.remove(sender_id);
        if !was_ignored {
            return ContactChangeSet::default();
        }
        // Rewind the receive cursor so the next sweep re-fetches the
        // now-un-ignored sender's on-chain requests.
        self.dashpay.high_water_received_ms = None;
        // A pass that read the store to its end passed over the sender's
        // private requests: the store is not read for this identity until a
        // pass reads it again from the rewound position, so a send reads it
        // first.
        self.rewind_private_store_read();

        let mut cs = ContactChangeSet::default();
        cs.unignored.insert((owner_id, *sender_id));
        cs
    }

    /// Remove a sent contact request.
    ///
    /// Returns the removed request (if any) and a tombstone changeset.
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

    /// Add an incoming contact request.
    ///
    /// If there's already a sent request to the sender, the contact is
    /// auto-established. Persists the resulting [`ContactChangeSet`] via
    /// `persister` and returns `()`.
    ///
    /// **Persist before committing to memory** — the same order as
    /// [`Self::set_contact_metadata`] and the two rotation branches of
    /// [`Self::add_sent_contact_request`], and for a sharper version of the
    /// same reason. On an `Err` the in-memory maps are left exactly as the
    /// persisted state, because the sync sweep's retry decides what to ingest
    /// by reading *these maps*: `ingest_received_requests` computes the
    /// sender's tracked `accountReference` from `incoming_contact_requests` /
    /// `established_contacts` and `continue`s when it equals the fetched
    /// request's. A committed-but-unpersisted request therefore makes the next
    /// sweep skip the sender as already known, report a complete pass and
    /// advance the cursor — so holding the cursor back buys nothing, the
    /// backend never receives the write, and the contact is gone after a
    /// restart. Holding the cursor only retries the write if memory still
    /// looks like the write never happened.
    pub fn add_incoming_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<(), crate::changeset::PersistenceError> {
        let owner_id = self.id();
        let sender_id = request.sender_id;
        let mut cs = ContactChangeSet::default();

        // Check if there's already a sent request to this sender. `get`, not
        // `remove`: the outgoing request has to survive a failed store, or the
        // retry can no longer reproduce the auto-establish and silently
        // downgrades the pair to a bare incoming request.
        if let Some(outgoing_request) = self.dashpay.sent_contact_requests.get(&sender_id).cloned()
        {
            // Automatically establish the contact — per the ContactChangeSet
            // auto-establishment contract, `established` implies the matching
            // pending entries are dropped, so we don't also emit a
            // `removed_sent` tombstone here. Preserve metadata if a prior
            // `EstablishedContact` exists for this pair (a recurring sweep
            // can re-ingest a reciprocal while the relationship already
            // exists — naive re-establish would wipe the user's metadata).
            let contact = match self.dashpay.established_contacts.get(&sender_id) {
                Some(existing) => EstablishedContact::reestablish_preserving_metadata(
                    existing,
                    outgoing_request,
                    request,
                ),
                None => EstablishedContact::new(sender_id, outgoing_request, request),
            };
            cs.established.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id: sender_id,
                },
                contact.clone(),
            );
            persister.store(cs.into())?;
            self.dashpay.sent_contact_requests.remove(&sender_id);
            self.dashpay.established_contacts.insert(sender_id, contact);
        } else {
            // No matching sent request, just add as incoming
            cs.incoming_requests.insert(
                ReceivedContactRequestKey {
                    owner_id,
                    sender_id,
                },
                ContactRequestEntry {
                    request: request.clone(),
                },
            );
            persister.store(cs.into())?;
            self.dashpay
                .incoming_contact_requests
                .insert(sender_id, request);
        }
        Ok(())
    }

    /// Set the owner-private metadata (alias / note / hidden) on an
    /// established contact and persist the changeset.
    ///
    /// Takes the decrypted [`ContactInfoPrivateData`] payload directly —
    /// the same struct the `contactInfo` codec produces — so callers don't
    /// explode it into positional args. This is the local half of
    /// `contactInfo`: callers route user edits AND decrypted
    /// on-platform `contactInfo` payloads through here so SwiftData mirrors
    /// either source. The wire field names (`alias_name` / `display_hidden`)
    /// map onto the domain names (`alias` / `is_hidden`) on the contact.
    /// `Ok(false)` = no-op (contact isn't established); `Ok(true)` = applied
    /// (or unchanged, skipping the persist). `Err` = the persist failed; the
    /// in-memory contact is left UNCHANGED (we persist before committing to
    /// memory), so a retry is not defeated by the unchanged-equality
    /// short-circuit above. The caller MUST surface it so the drain leaves the
    /// `ContactInfoDecrypt` queue entry in place for that retry.
    pub fn set_contact_metadata(
        &mut self,
        contact_id: &Identifier,
        metadata: ContactInfoPrivateData,
        persister: &WalletPersister,
    ) -> Result<bool, crate::changeset::PersistenceError> {
        let owner_id = self.id();
        let Some(contact) = self.dashpay.established_contacts.get_mut(contact_id) else {
            return Ok(false);
        };
        if contact.alias == metadata.alias_name
            && contact.note == metadata.note
            && contact.is_hidden == metadata.display_hidden
        {
            // Unchanged — skip the persister round (the recurring sync
            // calls this for every decrypted doc on every pass).
            return Ok(true);
        }
        // Persist BEFORE committing to memory: build the changeset from a copy
        // carrying the new metadata, store it, and only apply to the live
        // contact once the store succeeds. On a store failure memory stays
        // equal to the persisted state, so the unchanged-equality short-circuit
        // above does NOT swallow the next retry — the drain's ContactInfoDecrypt
        // entry re-runs and re-persists cleanly.
        let mut updated = contact.clone();
        updated.alias = metadata.alias_name;
        updated.note = metadata.note;
        updated.is_hidden = metadata.display_hidden;

        let mut cs = ContactChangeSet::default();
        cs.established.insert(
            SentContactRequestKey {
                owner_id,
                recipient_id: *contact_id,
            },
            updated.clone(),
        );
        persister.store(cs.into())?;
        *contact = updated;
        Ok(true)
    }

    /// Apply a **rotation** contact request (receive side, DIP-15
    /// §"sender rotated their addresses"): a request from a sender we
    /// already track, carrying a *different* `accountReference` than
    /// the tracked one. The new request supersedes the old —
    /// last-write-wins per pair; simultaneous multi-account
    /// relationships ride `accepted_accounts` later.
    ///
    /// - **Established contact**: replace `incoming_request` (the new
    ///   encrypted xpub + key indices) and clear
    ///   `payment_channel_broken` — a superseding request is exactly
    ///   the "wait for a new request" recovery the broken flag's
    ///   docs promise. The caller is responsible for tearing down the
    ///   stale external account so the build sweep re-registers it
    ///   from the new xpub.
    /// - **Pending incoming** (not yet accepted): replace the entry —
    ///   accepting later uses the freshest key material.
    ///
    /// No-op if the sender isn't tracked at all (callers route fresh
    /// requests through [`Self::add_incoming_contact_request`]).
    /// Persists the resulting changeset. Returns `true` when an
    /// established contact was re-keyed (the caller's signal to tear
    /// down the stale external account).
    pub fn apply_rotated_incoming_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<bool, crate::changeset::PersistenceError> {
        let owner_id = self.id();
        let sender_id = request.sender_id;

        // Idempotency guard: if the incoming request already stored for
        // this sender is byte-identical, this is a re-ingest of a doc we
        // already applied — do NOT persist a changeset or report a re-key.
        // The sync sweep collapses to the newest doc per sender, so this
        // shouldn't normally fire, but the state method must be safe to
        // call repeatedly with the same request without thrashing the
        // persister or re-tearing-down the external account.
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

        let mut cs = ContactChangeSet::default();

        // Which map tracks this sender, settled before either is touched. The
        // `entry` API is deliberately not used for the commits below: a
        // fallible `persister.store` sits between the lookup and the write, and
        // an occupied entry would hold a mutable borrow across it — that borrow
        // is precisely what must not exist until the store has succeeded.
        let tracked_pending = self
            .dashpay
            .incoming_contact_requests
            .contains_key(&sender_id);

        // Persist BEFORE committing to memory, same order and same reason as
        // `add_incoming_contact_request`: on a failed store the rotation must
        // be invisible in memory. Both of the retry's gates read these maps —
        // the sweep's `tracked_reference == Some(new_reference)` skip and this
        // method's own `already_applied` guard above — so a rotation committed
        // to memory but not to disk locks itself out of both, reports a
        // complete pass, advances the cursor, and loses the new key material
        // at the next restart while the caller never tears down the stale
        // external account.
        let rekeyed_established =
            if let Some(contact) = self.dashpay.established_contacts.get(&sender_id) {
                tracing::info!(
                    owner = %owner_id,
                    sender = %sender_id,
                    old_reference = contact.incoming_request.account_reference,
                    new_reference = request.account_reference,
                    "Contact rotated their addresses — re-keying the established contact"
                );
                let mut updated = contact.clone();
                updated.incoming_request = request;
                updated.payment_channel_broken = false;
                // The label belongs to the incoming request being replaced —
                // drop it so the rebuilt external account re-derives it from
                // the new request rather than showing the old label against
                // fresh key material.
                updated.contact_account_label = None;
                // So does the shielded address the old request carried.
                updated.contact_shielded_address = None;
                // The stale external account (built from the old reference)
                // is torn down by the caller — reset the marker so the build
                // sweep re-registers from the new xpub and re-stamps it.
                updated.external_account_reference = None;
                cs.established.insert(
                    SentContactRequestKey {
                        owner_id,
                        recipient_id: sender_id,
                    },
                    updated.clone(),
                );
                persister.store(cs.into())?;
                self.dashpay.established_contacts.insert(sender_id, updated);
                true
            } else if tracked_pending {
                // Pending (not-yet-accepted) incoming request — replace it so
                // a later Accept uses the freshest key material.
                cs.incoming_requests.insert(
                    ReceivedContactRequestKey {
                        owner_id,
                        sender_id,
                    },
                    ContactRequestEntry {
                        request: request.clone(),
                    },
                );
                persister.store(cs.into())?;
                self.dashpay
                    .incoming_contact_requests
                    .insert(sender_id, request);
                false
            } else {
                return Ok(false);
            };

        Ok(rekeyed_established)
    }

    /// Give the incoming request tracked for `request.sender_id` the key exchange id
    /// `request` names, where the tracked one is the same request (the same account
    /// reference and `encryptedPublicKey`), names a key exchange and lacks the id: a row a
    /// store without the column brought back, which cannot be read until the id is known.
    /// Nothing else of the tracked request changes, so this is no rotation: no external
    /// account is torn down and no re-key is reported.
    ///
    /// Persisted before it is committed to memory, as a rotation is. Returns whether the
    /// tracked request was repaired.
    pub(crate) fn fill_incoming_request_key_exchange_id(
        &mut self,
        request: &ContactRequest,
        persister: &WalletPersister,
    ) -> Result<bool, crate::changeset::PersistenceError> {
        let Some(key_exchange_id) = request.key_exchange_id else {
            return Ok(false);
        };
        let owner_id = self.id();
        let sender_id = request.sender_id;
        let lacks_the_id = |tracked: &ContactRequest| {
            tracked.names_key_exchange()
                && tracked.key_exchange_id.is_none()
                && tracked.account_reference == request.account_reference
                && tracked.encrypted_public_key == request.encrypted_public_key
        };
        let mut cs = ContactChangeSet::default();
        if let Some(contact) = self
            .dashpay
            .established_contacts
            .get(&sender_id)
            .filter(|contact| lacks_the_id(&contact.incoming_request))
        {
            let mut updated = contact.clone();
            updated.incoming_request.key_exchange_id = Some(key_exchange_id);
            cs.established.insert(
                SentContactRequestKey {
                    owner_id,
                    recipient_id: sender_id,
                },
                updated.clone(),
            );
            persister.store(cs.into())?;
            self.dashpay.established_contacts.insert(sender_id, updated);
            return Ok(true);
        }
        if let Some(tracked) = self
            .dashpay
            .incoming_contact_requests
            .get(&sender_id)
            .filter(|tracked| lacks_the_id(tracked))
        {
            let mut updated = tracked.clone();
            updated.key_exchange_id = Some(key_exchange_id);
            cs.incoming_requests.insert(
                ReceivedContactRequestKey {
                    owner_id,
                    sender_id,
                },
                ContactRequestEntry {
                    request: updated.clone(),
                },
            );
            persister.store(cs.into())?;
            self.dashpay
                .incoming_contact_requests
                .insert(sender_id, updated);
            return Ok(true);
        }
        Ok(false)
    }

    /// Remove an incoming contact request.
    ///
    /// Returns the removed request (if any) and a tombstone changeset.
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

    /// Accept an incoming contact request and establish the contact.
    ///
    /// Returns the established contact (if both incoming and outgoing
    /// requests exist) and a changeset describing the transition. Returns
    /// `(None, empty)` without modifying state if either request is
    /// missing.
    pub fn accept_incoming_request(
        &mut self,
        sender_id: &Identifier,
    ) -> (Option<EstablishedContact>, ContactChangeSet) {
        // Check both exist before removing either (prevents data loss).
        if !self
            .dashpay
            .incoming_contact_requests
            .contains_key(sender_id)
            || !self.dashpay.sent_contact_requests.contains_key(sender_id)
        {
            return (None, ContactChangeSet::default());
        }
        // Both `remove` calls are guaranteed `Some` by the pre-check above.
        let incoming_request = self
            .dashpay
            .incoming_contact_requests
            .remove(sender_id)
            .expect("incoming request presence checked above");
        let outgoing_request = self
            .dashpay
            .sent_contact_requests
            .remove(sender_id)
            .expect("sent request presence checked above");

        // Create the established contact
        let contact = EstablishedContact::new(*sender_id, outgoing_request, incoming_request);

        // Add to established contacts
        self.dashpay
            .established_contacts
            .insert(*sender_id, contact.clone());

        // Per the ContactChangeSet auto-establishment contract, `established`
        // implies the matching pending requests are dropped — no separate
        // `removed_sent` / `removed_incoming` emission needed here.
        let owner_id = self.id();
        let mut cs = ContactChangeSet::default();
        cs.established.insert(
            SentContactRequestKey {
                owner_id,
                recipient_id: *sender_id,
            },
            contact.clone(),
        );

        (Some(contact), cs)
    }
}

// --- High-water sync cursors (compare-and-advance) ---

/// Advance a high-water cursor to the max `$createdAt` fetched this sweep,
/// never below its current value. `max_fetched` is the max over docs *seen*
/// (including ones ingest later collapses or skips — the cursor records
/// fetch-completeness, not ingest-success), `None` when nothing was fetched (a
/// zero-doc sweep leaves the cursor unchanged).
fn advance_high_water(current: Option<u64>, max_fetched: Option<u64>) -> Option<u64> {
    match (current, max_fetched) {
        (Some(c), Some(m)) => Some(c.max(m)), // never move backward
        (None, m) => m,                       // first sweep: adopt what was fetched
        (current, None) => current,           // zero-doc sweep: leave unchanged
    }
}

/// Advance the cursor only if it still holds `snapshot` — the value read at the
/// start of the sweep. If it changed mid-sweep (an `unignore_sender` resets it
/// to `None` to force a re-fetch of a sender whose docs predate the cursor),
/// this sweep's `max_fetched` is stale — its fetch ran before the reset and
/// excluded that sender — so leave the new value rather than clobber the rewind.
/// Without this, a concurrent un-ignore is lost and the sender stays invisible
/// until a cold restart.
fn advance_if_unchanged(
    current: Option<u64>,
    snapshot: Option<u64>,
    max_fetched: Option<u64>,
) -> Option<u64> {
    if current == snapshot {
        advance_high_water(snapshot, max_fetched)
    } else {
        current
    }
}

impl ManagedIdentity {
    /// Compare-and-advance the received-direction sync cursor to
    /// `max_fetched` (never below its current value), ONLY if the cursor
    /// still holds `snapshot` — the value read at sweep start. A mid-sweep
    /// [`Self::unignore_sender`] rewind (reset to `None`) must not be
    /// clobbered by a stale sweep max, or the un-ignored sender stays
    /// invisible until a cold restart.
    ///
    /// Caller contract (unchanged from when this lived at the sweep call
    /// site): invoke only when the paginate exhausted without error AND
    /// every ingest reached disk — fetch/persist-success gating stays at
    /// the call site.
    pub fn advance_high_water_received(&mut self, snapshot: Option<u64>, max_fetched: Option<u64>) {
        self.dashpay.high_water_received_ms =
            advance_if_unchanged(self.dashpay.high_water_received_ms, snapshot, max_fetched);
    }

    /// Note that a private sync read DashPay's private contact request store
    /// to its end for this identity, with nothing held back, the page that
    /// reached the end proved at `end_height` or above (the lowest height of
    /// its reads): counted only when that is at or above the height a rewind
    /// left as its floor (`DashPayState::private_store_read_floor`), so a read
    /// whose end comes from a node behind the store already seen does not
    /// count, whatever the heights of the pages before it. Returns whether it
    /// counted.
    pub(crate) fn note_private_contact_requests_read(&mut self, end_height: u64) -> bool {
        let dashpay = &mut self.dashpay;
        let counted = dashpay
            .private_store_read_floor
            .is_none_or(|floor| end_height >= floor);
        if counted {
            dashpay.private_contact_requests_read = true;
        }
        counted
    }

    /// Rewind this identity's read of DashPay's private contact request
    /// store to its start: the position goes back to 0, the read is no longer
    /// read to the end, and the height it rested on is reset, kept as the
    /// floor a read since must reach (`DashPayState::private_store_read_floor`).
    fn rewind_private_store_read(&mut self) {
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

    /// Rewind this identity's read of DashPay's private contact request
    /// store to `position` when it is past it, as
    /// [`Self::rewind_private_store_read`] rewinds it to 0: the read is no
    /// longer to the end, and the height it rested on becomes the floor a
    /// read since must reach. Returns whether it moved. A restoration rewinds
    /// to the position a journal record kept, so a private payment whose
    /// request the identity does not track has its entry read again.
    #[cfg(feature = "shielded")]
    pub(crate) fn rewind_private_store_read_to(&mut self, position: u64) -> bool {
        if self.dashpay.private_contact_requests_position <= position {
            return false;
        }
        self.rewind_private_store_read();
        self.dashpay.private_contact_requests_position = position;
        true
    }

    /// Note that a private sync read a page of DashPay's private contact
    /// request store, proved at `height`, for this identity
    /// (`DashPayState::private_store_read_height`).
    pub(crate) fn note_private_store_page_read(&mut self, height: u64) {
        let read = &mut self.dashpay.private_store_read_height;
        *read = Some(read.map_or(height, |read| read.max(height)));
    }

    /// [`Self::note_private_contact_requests_read`], for tests outside this
    /// crate that read an identity's state after a private sync.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn note_private_contact_requests_read_for_tests(&mut self) {
        self.dashpay.private_contact_requests_read = true;
    }

    /// Advance the private contact request cursor to `next_position` once
    /// every entry before it was read and what it held for this identity
    /// ingested. Never moves it back, and leaves it where a concurrent
    /// [`Self::unignore_sender`] rewound it from `snapshot`.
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

    /// Restore the position of DashPay's private contact request store this
    /// identity reads from next, as a backend persisted it
    /// (`ContactChangeSet::private_contact_requests_positions`): the loader's
    /// replay, for a backend attesting
    /// [`PRIVATE_CONTACT_REQUEST_SCAN_STATE`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE).
    /// The record replayed last decides the identity's load-time hold, so a
    /// later record cleared lifts an earlier marked one; the live
    /// per-recipient reservations are left alone, and a restoration from
    /// the shielded store's journal holds every pair whose payment may still
    /// execute whatever the marker says.
    pub fn apply_private_contact_requests_position(
        &mut self,
        position: PrivateContactRequestsPosition,
    ) {
        self.dashpay.private_contact_requests_position = position.position;
        self.dashpay.private_scan_keys = Some(position.key_fingerprint);
        self.dashpay.private_payments_unrestored = position.private_payments_unresolved;
    }

    /// Hold this identity as a load holds one whose position record is
    /// marked (`DashPayState::private_payments_unrestored`): a persister kept
    /// its record marked though the identity was added afresh, with no
    /// reservation or record of the payment the marker stands for, as after
    /// its wallet was removed and registered again. Only the hold is taken:
    /// the record's read position covers requests that went with the wallet's
    /// other rows, so the store is read for the identity from its start.
    pub(crate) fn hold_for_retained_private_payment_marker(&mut self) {
        self.dashpay.private_payments_unrestored = true;
    }

    /// The reservations of this identity's private payments from an earlier
    /// process are restored from the shielded store: release the hold a load
    /// set ([`DashPayState::private_payments_unrestored`]). Returns whether it
    /// was set, so the caller stores the record it changed.
    ///
    /// [`DashPayState::private_payments_unrestored`]: super::DashPayState::private_payments_unrestored
    #[cfg(feature = "shielded")]
    pub(crate) fn note_private_payments_restored(&mut self) -> bool {
        std::mem::take(&mut self.dashpay.private_payments_unrestored)
    }

    /// The fingerprint of the keys a private sync scans DashPay's private
    /// contact request store with for this identity: SHA-256 over its HD
    /// index and each `ECDSA_SECP256K1` `ENCRYPTION` or `DECRYPTION` key, by
    /// id, purpose and data, in key id order. Disabled keys count, as an
    /// entry sealed before a key was disabled still opens with it.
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

    /// Tie the private read position and the read-to-the-end flag to the
    /// identity's scanning keys: when the keys no longer match the ones they
    /// hold for, entries to or from a key added since were never opened, so
    /// both are rewound to read the store again from 0. Returns the position
    /// record to store when it changed.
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

    /// The private read position as a backend stores it: with the
    /// fingerprint of the keys it holds for, and whether a private payment of
    /// this identity may be unresolved
    /// ([`DashPayState::private_payments_unresolved`]).
    ///
    /// [`DashPayState::private_payments_unresolved`]: super::DashPayState::private_payments_unresolved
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

    /// Restore the shielded address `contact`'s tracked private request to
    /// this identity carries, as a backend persisted it
    /// (`ContactChangeSet::private_shielded_addresses`): the loader's replay.
    pub fn apply_private_shielded_address(&mut self, contact: Identifier, address: [u8; 43]) {
        self.dashpay
            .private_shielded_addresses
            .insert(contact, address);
    }

    /// Replay a persisted removal of `contact`'s shielded address
    /// (`ContactChangeSet::removed_private_shielded_addresses`).
    pub fn apply_removed_private_shielded_address(&mut self, contact: &Identifier) {
        self.dashpay.private_shielded_addresses.remove(contact);
    }

    /// Drop the private contact request scan state a load restored, for a
    /// backend that does not attest it persists it: the store is read from
    /// its start, and the addresses come back with the requests that carry
    /// them. A restored hold on an unresolved private payment
    /// ([`DashPayState::private_payments_unrestored`]) is kept: a backend that
    /// handed one back kept it when it attested the capability, and dropping
    /// it would let the identity publish the pair while the payment may still
    /// execute. Kept, it holds until a restoration clears it.
    ///
    /// [`DashPayState::private_payments_unrestored`]: super::DashPayState::private_payments_unrestored
    pub(crate) fn forget_private_contact_scan_state(&mut self) {
        self.dashpay.private_contact_requests_position = 0;
        self.dashpay.private_scan_keys = None;
        self.dashpay.private_shielded_addresses.clear();
    }

    /// Record the shielded address `request`, a private request from
    /// `request.sender_id`, carries, when it is the request tracked from that
    /// contact: an older request ingest passed over does not replace the
    /// address of the newer one.
    pub(crate) fn note_private_shielded_address(
        &mut self,
        request: &ContactRequest,
        shielded_address: Option<[u8; 43]>,
    ) {
        let tracked = self
            .dashpay
            .incoming_request(&request.sender_id)
            .is_some_and(|tracked| {
                tracked.came_privately()
                    && tracked.account_reference == request.account_reference
                    && tracked.encrypted_public_key == request.encrypted_public_key
            });
        if !tracked {
            return;
        }
        match shielded_address {
            Some(address) => {
                self.dashpay
                    .private_shielded_addresses
                    .insert(request.sender_id, address);
            }
            None => {
                self.dashpay
                    .private_shielded_addresses
                    .remove(&request.sender_id);
            }
        }
    }

    /// Reserve the one private request to `recipient` that may be in flight,
    /// returning the attempt that holds it; `None` when one already is. See
    /// [`DashPayState::private_reply_pending`](super::DashPayState::private_reply_pending).
    pub(crate) fn reserve_private_reply(&mut self, recipient: Identifier) -> Option<u64> {
        // A public request being sent to the recipient, or one unconfirmed,
        // holds the pair too.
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

    /// Claim the pair with `recipient` for the one public request that may
    /// be being sent to it, under a new attempt it returns; `None` when
    /// another send holds the claim. Until that attempt releases it
    /// ([`Self::release_public_contact_request`]), no private request to the
    /// recipient is reserved and no other public one is signed: two sends
    /// built from the same tracked requests would each sign one.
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

    /// Release the claim `attempt` took ([`Self::claim_public_contact_request`]);
    /// a claim another attempt took on the pair since stays.
    pub(crate) fn release_public_contact_request(&mut self, recipient: &Identifier, attempt: u64) {
        if self
            .dashpay
            .public_contact_request_claims
            .get(recipient)
            .is_some_and(|claimed| *claimed == attempt)
        {
            self.dashpay.public_contact_request_claims.remove(recipient);
        }
    }

    /// Hold the pair with `recipient` for the public request `transition`
    /// signs, whose broadcast may have been delivered, under a new attempt it
    /// returns: until that attempt settles it
    /// ([`Self::settle_unconfirmed_public_request`]), no other request to the
    /// recipient is signed, public or private. A request already held for the
    /// recipient is replaced, as only one can be signed while another is held.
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

    /// Settle the unconfirmed public request `attempt` holds to `recipient`:
    /// a proved read showed its document on Platform, or showed the
    /// transition can no longer write it. Nothing when another attempt holds
    /// the recipient by now.
    pub(crate) fn settle_unconfirmed_public_request(
        &mut self,
        recipient: &Identifier,
        attempt: u64,
    ) {
        if self
            .dashpay
            .unconfirmed_public_requests
            .get(recipient)
            .is_some_and(|held| held.attempt == attempt)
        {
            self.dashpay.unconfirmed_public_requests.remove(recipient);
        }
    }

    /// Reserve `recipient` under a new attempt, `commitment` its entry's.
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

    /// Note the commitment of the entry `attempt` sealed its request to
    /// `recipient` as, which the private sync settles it by. Nothing when the
    /// recipient is not reserved by that attempt.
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
            .filter(|pending| pending.attempt == attempt)
        {
            pending.commitment = Some(commitment);
        }
    }

    /// Drop the reservation `attempt` holds on `recipient`: its request was
    /// never paid for, or its payment definitely failed. Nothing when another
    /// attempt holds the recipient by now.
    pub(crate) fn release_private_reply(&mut self, recipient: &Identifier, attempt: u64) {
        if self
            .dashpay
            .pending_private_replies
            .get(recipient)
            .is_some_and(|pending| pending.attempt == attempt)
        {
            self.dashpay.pending_private_replies.remove(recipient);
        }
    }

    /// Release every pending request sealed as one of `commitments`, whose
    /// payments' journal records were discharged (read back elsewhere, never
    /// delivered, or proven expired), whichever attempt holds it.
    pub(crate) fn release_discharged_private_replies(
        &mut self,
        commitments: &std::collections::BTreeSet<[u8; 32]>,
    ) {
        self.dashpay.pending_private_replies.retain(|_, pending| {
            pending
                .commitment
                .is_none_or(|commitment| !commitments.contains(&commitment))
        });
    }

    /// Settle the pending request to `recipient` sealed as `commitment`: the
    /// private sync read that entry back and recorded it.
    pub(crate) fn settle_private_reply(&mut self, recipient: &Identifier, commitment: &[u8; 32]) {
        if self
            .dashpay
            .pending_private_replies
            .get(recipient)
            .is_some_and(|pending| pending.commitment == Some(*commitment))
        {
            self.dashpay.pending_private_replies.remove(recipient);
        }
    }

    /// Reserve `recipient` again for the entry sealed as `commitment`, whose
    /// payment is unconfirmed since before a restart. A recipient already
    /// reserved keeps its attempt, and gets the commitment only when it has
    /// none yet.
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

    /// Hold `recipient` for the entry sealed as `commitment`, whose payment is
    /// unconfirmed since before a restart, instead of the one the attempt
    /// reserving it sealed: that one is not paid for, so only this entry can
    /// settle the reservation.
    pub(crate) fn retarget_private_reply(&mut self, recipient: Identifier, commitment: [u8; 32]) {
        match self.dashpay.pending_private_replies.get_mut(&recipient) {
            Some(pending) => pending.commitment = Some(commitment),
            None => {
                self.insert_private_reply(recipient, Some(commitment));
            }
        }
    }

    /// Sent-direction counterpart of [`Self::advance_high_water_received`];
    /// same compare-and-advance semantics and caller contract.
    pub fn advance_high_water_sent(&mut self, snapshot: Option<u64>, max_fetched: Option<u64>) {
        self.dashpay.high_water_sent_ms =
            advance_if_unchanged(self.dashpay.high_water_sent_ms, snapshot, max_fetched);
    }

    /// Record that a sync sweep fetched and ingested all of this identity's
    /// sent requests, making the earliest-height map authoritative. Call only
    /// when the sent fetch succeeded and every ingest reached disk.
    pub(crate) fn mark_sent_sweep_completed(&mut self) {
        self.dashpay.sent_sweep_completed = true;
    }

    /// Record the Platform-assigned `$createdAtCoreBlockHeight` of one of our
    /// sent requests to `recipient`, as fetched by a sync sweep. Keeps the
    /// minimum; see `DashPayState::earliest_sent_core_heights`.
    ///
    /// When the height predates the receiving checkpoint already applied (the
    /// previously known earliest height, else a version-0 tracked request's
    /// own height), the rescan guard is cleared so the next
    /// `reconcile_dashpay_rescan` backfills the gap. A rotated tracked request
    /// was checkpointed at wallet birth, which nothing predates.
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
                    .filter(|request| account_reference_version(request.account_reference) == 0)
                    .map(|request| request.core_height_created_at)
            });
        if applied.is_some_and(|applied| core_height < applied) {
            self.dashpay.rescan_triggered.remove(&recipient);
        }
        self.dashpay
            .earliest_sent_core_heights
            .entry(recipient)
            .and_modify(|earliest| *earliest = (*earliest).min(core_height))
            .or_insert(core_height);
    }
}

// --- Apply (restore from changeset / cold load) ---
//
// These methods reproduce persisted or already-decided state and skip the
// business invariants (auto-establish, ignore tombstones, persist-on-mutate)
// ON PURPOSE: the establishment / ignore decisions were made before the data
// was persisted, and replay must reproduce state, not re-decide it. They are
// for the changeset-apply path (`wallet/apply.rs`), the cold-load restore
// paths (FFI loader, storage test helpers), and test fixtures — live
// mutations go through the invariant-holding methods above.

impl ManagedIdentity {
    /// Promote a contact to established during apply, also dropping any
    /// matching pending requests per the [`ContactChangeSet`](crate::changeset::ContactChangeSet)
    /// auto-establishment contract: when `established` is populated for
    /// `(owner, contact)`, the apply path MUST drop the matching
    /// entries from both `sent_contact_requests` and
    /// `incoming_contact_requests`. (On cold-load paths that emit at most
    /// one of {established, sent, incoming} per contact into fresh maps,
    /// the removes are no-ops.)
    pub fn apply_established_contact(&mut self, contact: EstablishedContact) {
        let contact_id = contact.contact_identity_id;
        self.dashpay.sent_contact_requests.remove(&contact_id);
        self.dashpay.incoming_contact_requests.remove(&contact_id);
        self.dashpay
            .established_contacts
            .insert(contact_id, contact);
    }

    /// Reproduce a persisted sent contact request, keyed by its
    /// `recipient_id` (last write wins).
    pub fn apply_sent_contact_request(&mut self, request: ContactRequest) {
        self.dashpay
            .sent_contact_requests
            .insert(request.recipient_id, request);
    }

    /// Reproduce a persisted incoming contact request, keyed by its
    /// `sender_id` (last write wins).
    pub fn apply_incoming_contact_request(&mut self, request: ContactRequest) {
        self.dashpay
            .incoming_contact_requests
            .insert(request.sender_id, request);
    }

    /// Reproduce a persisted sent-request tombstone.
    pub(crate) fn apply_removed_sent(&mut self, recipient_id: &Identifier) {
        self.dashpay.sent_contact_requests.remove(recipient_id);
    }

    /// Reproduce a persisted incoming-request tombstone.
    pub(crate) fn apply_removed_incoming(&mut self, sender_id: &Identifier) {
        self.dashpay.incoming_contact_requests.remove(sender_id);
    }

    /// Reproduce a persisted ignore marker. Does NOT drop pending incoming
    /// requests or emit a tombstone changeset — that already happened in
    /// [`Self::ignore_sender`] before the marker was persisted.
    pub fn apply_ignored_sender(&mut self, sender_id: Identifier) {
        self.dashpay.ignored_senders.insert(sender_id);
    }

    /// Reproduce a persisted un-ignore. Does NOT rewind the receive cursor —
    /// the live [`Self::unignore_sender`] already did, and on a cold load the
    /// cursor starts at `None` anyway.
    pub(crate) fn apply_unignored_sender(&mut self, sender_id: &Identifier) {
        self.dashpay.ignored_senders.remove(sender_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use dpp::identity::v0::IdentityV0;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn noop_persister() -> WalletPersister {
        WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
    }

    /// A persister whose every `store` fails — pins that a mutator surfaces the
    /// failure instead of swallowing it.
    fn failing_persister() -> WalletPersister {
        use crate::changeset::{
            ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
        };
        use crate::wallet::platform_wallet::WalletId;
        struct Failing;
        impl PlatformWalletPersistence for Failing {
            fn store(
                &self,
                _wallet_id: WalletId,
                _changeset: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                Err(PersistenceError::backend("store armed to fail"))
            }
            fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(ClientStartState::default())
            }
        }
        WalletPersister::new([0u8; 32], Arc::new(Failing))
    }

    /// The private scan state replayed last decides an identity's load-time
    /// hold: a later record cleared lifts an earlier marked one.
    #[test]
    fn should_take_the_last_replayed_private_payment_marker() {
        let mut managed = create_test_identity([0x31; 32]);
        let marked = |unresolved: bool| PrivateContactRequestsPosition {
            private_payments_unresolved: unresolved,
            ..managed_position()
        };
        managed.apply_private_contact_requests_position(marked(true));
        assert!(managed.dashpay().private_payments_unrestored());
        managed.apply_private_contact_requests_position(marked(false));
        assert!(!managed.dashpay().private_payments_unrestored());
    }

    /// A private scan state record with nothing marked.
    fn managed_position() -> PrivateContactRequestsPosition {
        create_test_identity([0x32; 32]).private_contact_requests_position_record()
    }

    fn create_test_identity(id_bytes: [u8; 32]) -> ManagedIdentity {
        let identity_v0 = IdentityV0 {
            id: Identifier::from(id_bytes),
            public_keys: BTreeMap::new(),
            balance: 1000,
            revision: 1,
        };
        ManagedIdentity::new(dpp::identity::Identity::V0(identity_v0), 0)
    }

    fn create_contact_request(
        sender_id: Identifier,
        recipient_id: Identifier,
        timestamp: u64,
    ) -> ContactRequest {
        ContactRequest::new(
            sender_id,
            recipient_id,
            0,
            0,
            0,
            vec![0u8; 96],
            100000,
            timestamp,
        )
    }

    /// A `contactRequestV2` restored from a store that does not keep the key exchange id
    /// gets it from the same request fetched again: on a pending incoming request and on an
    /// established contact's, with nothing else changed, no re-key reported and the external
    /// account marker left as it was. A different request, one that already has the id, or a
    /// store that fails, changes nothing.
    #[test]
    fn should_fill_in_the_key_exchange_id_of_a_restored_request() {
        use crate::wallet::identity::types::dashpay::contact_request::KEY_EXCHANGE_REQUEST_KEY_INDEX;

        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let exchange_id = Identifier::from([9u8; 32]);
        let v2 = |key_exchange_id: Option<Identifier>| {
            let mut request = create_contact_request(contact_id, our_id, 1001);
            request.sender_key_index = KEY_EXCHANGE_REQUEST_KEY_INDEX;
            request.recipient_key_index = KEY_EXCHANGE_REQUEST_KEY_INDEX;
            request.key_exchange_id = key_exchange_id;
            request
        };
        let fetched = v2(Some(exchange_id));

        // Pending.
        let mut managed = create_test_identity([1u8; 32]);
        managed
            .dashpay
            .incoming_contact_requests
            .insert(contact_id, v2(None));
        assert!(!managed
            .fill_incoming_request_key_exchange_id(&fetched, &failing_persister())
            .is_ok_and(|filled| filled));
        assert_eq!(
            managed.dashpay.incoming_contact_requests[&contact_id].key_exchange_id, None,
            "a failed store changes nothing in memory"
        );
        assert!(managed
            .fill_incoming_request_key_exchange_id(&fetched, &noop_persister())
            .expect("the repair persists"));
        assert_eq!(
            managed.dashpay.incoming_contact_requests[&contact_id],
            fetched
        );
        assert!(!managed
            .fill_incoming_request_key_exchange_id(&fetched, &noop_persister())
            .expect("nothing to repair"));

        // Established.
        let mut managed = create_test_identity([1u8; 32]);
        let mut established = EstablishedContact::new(
            contact_id,
            create_contact_request(our_id, contact_id, 1000),
            v2(None),
        );
        established.external_account_reference = Some(5);
        managed
            .dashpay
            .established_contacts
            .insert(contact_id, established);
        assert!(managed
            .fill_incoming_request_key_exchange_id(&fetched, &noop_persister())
            .expect("the repair persists"));
        let contact = &managed.dashpay.established_contacts[&contact_id];
        assert_eq!(contact.incoming_request, fetched);
        assert_eq!(contact.external_account_reference, Some(5));

        // Another request from the same sender is not this one.
        let mut managed = create_test_identity([1u8; 32]);
        managed
            .dashpay
            .incoming_contact_requests
            .insert(contact_id, v2(None));
        let mut other = fetched.clone();
        other.encrypted_public_key = vec![7u8; 96];
        assert!(!managed
            .fill_incoming_request_key_exchange_id(&other, &noop_persister())
            .expect("nothing to repair"));
        assert_eq!(
            managed.dashpay.incoming_contact_requests[&contact_id].key_exchange_id,
            None
        );
    }

    #[test]
    fn test_add_sent_contact_request_without_reciprocal() {
        let mut managed = create_test_identity([1u8; 32]);
        let recipient_id = Identifier::from([2u8; 32]);
        let sender_id = Identifier::from([1u8; 32]);
        let p = noop_persister();

        let request = create_contact_request(sender_id, recipient_id, 1234567890);

        managed
            .add_sent_contact_request(request.clone(), &p)
            .expect("setup persists");

        // Should be in sent requests
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
        assert!(managed
            .dashpay
            .sent_contact_requests
            .contains_key(&recipient_id));
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.established_contacts.len(), 0);
    }

    /// **Blocking — ignore must DELETE the persisted incoming row, not only
    /// record the suppression.** The Rust SQLite contacts writer issues
    /// `DELETE FROM contacts` only on a `removed_incoming` changeset entry;
    /// its `ignored` branch upserts solely the ignored-senders table. So if
    /// `ignore_sender` emits only `ignored`, the `state='received'` row
    /// survives in SQLite and the ignored request rehydrates as live on the
    /// next load — the user's ignore silently undone on that backend. Pin
    /// that BOTH are emitted.
    #[test]
    fn ignore_sender_emits_removed_incoming_so_sqlite_deletes_the_row() {
        let mut managed = create_test_identity([1u8; 32]);
        let owner_id = managed.id();
        let sender_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        managed
            .add_incoming_contact_request(create_contact_request(sender_id, owner_id, 1234), &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);

        let cs = managed.ignore_sender(&sender_id);

        // The per-sender ignore is recorded...
        assert!(
            cs.ignored.contains(&(owner_id, sender_id)),
            "ignore must record the per-sender suppression"
        );
        // ...AND the incoming-row deletion is emitted, so the SQLite writer
        // actually removes the persisted `state='received'` row.
        assert!(
            cs.removed_incoming.contains(&ReceivedContactRequestKey {
                owner_id,
                sender_id,
            }),
            "ignore must emit removed_incoming so the persisted contacts row is DELETEd"
        );
    }

    /// **Ignore of a sender with NO pending incoming entry must not emit a
    /// `removed_incoming` tombstone.** The contacts table is one row per
    /// pair, so a tombstone for an ESTABLISHED contact (ignore tapped after
    /// auto-establish, or on an established pair directly) would DELETE the
    /// established row — both request blobs plus the user's
    /// alias/note/hidden/accepted-accounts — while memory keeps the contact
    /// established. Mirrors the `removed.is_some()` guard already used by
    /// `remove_incoming_contact_request`. Was red against the unconditional
    /// emission.
    #[test]
    fn ignore_sender_without_pending_incoming_emits_no_tombstone() {
        let mut managed = create_test_identity([1u8; 32]);
        let owner_id = managed.id();
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // Establish the pair (incoming + sent → auto-establish), leaving NO
        // pending incoming entry.
        managed
            .add_incoming_contact_request(create_contact_request(contact_id, owner_id, 1), &p)
            .expect("setup persists");
        managed
            .add_sent_contact_request(create_contact_request(owner_id, contact_id, 2), &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
        assert!(managed.dashpay.incoming_contact_requests.is_empty());

        let cs = managed.ignore_sender(&contact_id);

        // The suppression is recorded...
        assert!(
            cs.ignored.contains(&(owner_id, contact_id)),
            "ignore must record the per-sender suppression"
        );
        // ...but NO row tombstone is emitted — nothing pending was removed,
        // and an unconditional tombstone would destroy the established row.
        assert!(
            cs.removed_incoming.is_empty(),
            "no pending incoming entry was removed, so no tombstone may be emitted"
        );
        // The established contact survives in memory untouched.
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
    }

    #[test]
    fn test_add_incoming_contact_request_without_reciprocal() {
        let mut managed = create_test_identity([1u8; 32]);
        let sender_id = Identifier::from([2u8; 32]);
        let recipient_id = Identifier::from([1u8; 32]);
        let p = noop_persister();

        let request = create_contact_request(sender_id, recipient_id, 1234567890);

        managed
            .add_incoming_contact_request(request.clone(), &p)
            .expect("setup persists");

        // Should be in incoming requests
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
        assert!(managed
            .dashpay
            .incoming_contact_requests
            .contains_key(&sender_id));
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.established_contacts.len(), 0);
    }

    /// A request's account reference stays issued once its contact
    /// establishes, when the request moves out of the pending map.
    #[test]
    fn should_list_the_references_sent_to_pending_and_established_contacts() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let pending_id = Identifier::from([2u8; 32]);
        let established_id = Identifier::from([3u8; 32]);
        let p = noop_persister();
        for contact in [pending_id, established_id] {
            managed
                .add_sent_contact_request(create_contact_request(our_id, contact, 1), &p)
                .expect("setup persists");
        }
        managed
            .add_incoming_contact_request(create_contact_request(established_id, our_id, 2), &p)
            .expect("setup persists");
        assert!(managed
            .dashpay
            .established_contacts
            .contains_key(&established_id));

        let mut others = managed.other_sent_account_references(&Identifier::from([9u8; 32]));
        others.sort();
        assert_eq!(others, vec![(pending_id, 0), (established_id, 0)]);
        assert_eq!(
            managed.other_sent_account_references(&established_id),
            vec![(pending_id, 0)]
        );
        assert_eq!(
            managed.other_sent_account_references(&pending_id),
            vec![(established_id, 0)]
        );
    }

    /// A request held after its broadcast, with no proof of the outcome yet,
    /// may already be on Platform: its account reference counts as issued.
    #[test]
    fn should_list_the_reference_of_a_request_whose_broadcast_is_not_settled() {
        use dpp::state_transition::batch_transition::BatchTransition;
        use key_wallet::bip32::ExtendedPrivKey;
        use key_wallet::Network;
        let mut managed = create_test_identity([1u8; 32]);
        let unsettled_id = Identifier::from([4u8; 32]);
        let master = ExtendedPrivKey::new_master(Network::Testnet, &[42u8; 32]).expect("a key");
        managed.hold_unconfirmed_public_request(
            unsettled_id,
            StateTransition::Batch(BatchTransition::V0(Default::default())),
            7,
            0,
            ExtendedPubKey::from_priv(&master),
        );

        assert_eq!(
            managed.other_sent_account_references(&Identifier::from([9u8; 32])),
            vec![(unsettled_id, 7)]
        );
        assert!(managed
            .other_sent_account_references(&unsettled_id)
            .is_empty());
    }

    #[test]
    fn test_add_sent_then_incoming_auto_establishes() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // Add sent request first
        let outgoing = create_contact_request(our_id, contact_id, 1234567890);
        managed
            .add_sent_contact_request(outgoing, &p)
            .expect("setup persists");

        assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);
        assert_eq!(managed.dashpay.established_contacts.len(), 0);

        // Add incoming request - should auto-establish
        let incoming = create_contact_request(contact_id, our_id, 1234567891);
        managed
            .add_incoming_contact_request(incoming, &p)
            .expect("setup persists");

        // Requests should be moved to established contacts
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
        assert!(managed
            .dashpay
            .established_contacts
            .contains_key(&contact_id));
    }

    /// DIP-15 §8.5 receive-side label: a contact's account label is derived
    /// from their incoming request, so a rotation (new incoming request →
    /// new key material, stale external account torn down + rebuilt) MUST
    /// drop the old label — otherwise the rebuilt channel would show the old
    /// contact's label. Pins that the in-place rotation path clears
    /// `contact_account_label` where it clears `payment_channel_broken` (the
    /// constructor-based reset is unreachable for an already-established
    /// contact, so this is the load-bearing reset).
    #[test]
    fn rotation_resets_contact_account_label() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // An established contact carrying a stale label and a broken channel.
        let outgoing = create_contact_request(our_id, contact_id, 1000);
        let incoming = create_contact_request(contact_id, our_id, 1001);
        let mut established = EstablishedContact::new(contact_id, outgoing, incoming);
        established.contact_account_label = Some("Old label".to_string());
        established.contact_shielded_address = Some([9u8; 43]);
        established.payment_channel_broken = true;
        managed
            .dashpay
            .established_contacts
            .insert(contact_id, established);

        // A superseding incoming request rotates the relationship.
        let rotated = create_contact_request(contact_id, our_id, 2000);
        let rekeyed = managed
            .apply_rotated_incoming_request(rotated, &p)
            .expect("rotation persists in test");

        assert!(
            rekeyed,
            "a superseding incoming request must re-key the established contact"
        );
        let contact = managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .expect("still established after rotation");
        assert_eq!(
            contact.contact_account_label, None,
            "rotation must drop the stale label so it re-derives from the new request"
        );
        assert_eq!(
            contact.contact_shielded_address, None,
            "rotation must drop the shielded address the replaced request carried"
        );
        assert!(
            !contact.payment_channel_broken,
            "rotation clears the broken flag (existing behavior, regression guard)"
        );
    }

    /// A failed metadata persist must SURFACE as `Err`, not return `Ok(true)` —
    /// else the alias/note is lost on restart AND the drain clears the only
    /// retry hook. The pre-fix `set_contact_metadata` logged + returned `true`.
    #[test]
    fn set_contact_metadata_surfaces_persist_failure() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let outgoing = create_contact_request(our_id, contact_id, 1000);
        let incoming = create_contact_request(contact_id, our_id, 1001);
        managed.dashpay.established_contacts.insert(
            contact_id,
            EstablishedContact::new(contact_id, outgoing, incoming),
        );

        let result = managed.set_contact_metadata(
            &contact_id,
            ContactInfoPrivateData {
                alias_name: Some("New alias".to_string()),
                note: None,
                display_hidden: false,
                accepted_accounts: Vec::new(),
            },
            &failing_persister(),
        );
        assert!(
            result.is_err(),
            "a failed metadata persist must surface, not report success"
        );
    }

    /// A rotation supersede whose persist fails must leave the in-memory
    /// `outgoing_request` on the OLD reference — else the retry hits the
    /// same-reference no-op guard and the rotation is silently lost from disk
    /// for the process lifetime (only a restart re-fetching from platform
    /// would heal it). Mirror of the `set_contact_metadata` persist-order
    /// tests below.
    #[test]
    fn rotation_supersede_failed_persist_leaves_memory_on_old_reference() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let outgoing = create_contact_request(our_id, contact_id, 1000);
        let incoming = create_contact_request(contact_id, our_id, 1001);
        managed.dashpay.established_contacts.insert(
            contact_id,
            EstablishedContact::new(contact_id, outgoing.clone(), incoming),
        );

        // A superseding re-send with a bumped account_reference.
        let mut rotated = create_contact_request(our_id, contact_id, 1002);
        rotated.account_reference = outgoing.account_reference + 1;

        let result = managed.add_sent_contact_request(rotated.clone(), &failing_persister());
        assert!(result.is_err(), "a failed supersede persist must surface");
        assert_eq!(
            managed.dashpay.established_contacts[&contact_id]
                .outgoing_request
                .account_reference,
            outgoing.account_reference,
            "memory must stay on the old reference so the retry re-persists"
        );

        // The retry against a working persister must take the supersede path
        // (not the same-reference no-op) and commit the rotation.
        managed
            .add_sent_contact_request(rotated.clone(), &noop_persister())
            .expect("retry persists");
        assert_eq!(
            managed.dashpay.established_contacts[&contact_id]
                .outgoing_request
                .account_reference,
            rotated.account_reference,
            "the retried rotation must land in memory"
        );
    }

    /// A retry after a failed metadata persist must actually re-store — it must
    /// NOT be swallowed by the unchanged-equality short-circuit. Pre-fix,
    /// `set_contact_metadata` mutated memory BEFORE persisting, so a failed
    /// store left memory == metadata; the next retry hit the equality
    /// short-circuit and returned `Ok(true)` WITHOUT persisting, permanently
    /// losing the alias/note.
    #[test]
    fn set_contact_metadata_retry_after_failed_persist_actually_persists() {
        use crate::changeset::{
            ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
        };
        use crate::wallet::platform_wallet::WalletId;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Counting(Arc<AtomicUsize>);
        impl PlatformWalletPersistence for Counting {
            fn store(
                &self,
                _w: WalletId,
                _cs: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn flush(&self, _w: WalletId) -> Result<(), PersistenceError> {
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(ClientStartState::default())
            }
        }

        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let outgoing = create_contact_request(our_id, contact_id, 1000);
        let incoming = create_contact_request(contact_id, our_id, 1001);
        managed.dashpay.established_contacts.insert(
            contact_id,
            EstablishedContact::new(contact_id, outgoing, incoming),
        );
        let meta = ContactInfoPrivateData {
            alias_name: Some("New alias".to_string()),
            note: None,
            display_hidden: false,
            accepted_accounts: Vec::new(),
        };

        // First attempt fails to persist → surfaces as Err.
        let r1 = managed.set_contact_metadata(&contact_id, meta.clone(), &failing_persister());
        assert!(
            r1.is_err(),
            "first attempt must surface the persist failure"
        );

        // Retry with the SAME metadata against a working persister. The fix
        // (persist-before-commit) leaves memory unchanged on the failed
        // attempt, so this retry must NOT short-circuit — it must re-store.
        let count = Arc::new(AtomicUsize::new(0));
        let working = WalletPersister::new([0u8; 32], Arc::new(Counting(count.clone())));
        let r2 = managed.set_contact_metadata(&contact_id, meta, &working);
        assert!(r2.is_ok(), "retry must succeed");
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "retry after a failed persist must actually re-store, not be swallowed \
             by the unchanged-equality short-circuit"
        );
        assert_eq!(
            managed
                .dashpay
                .established_contacts
                .get(&contact_id)
                .unwrap()
                .alias
                .as_deref(),
            Some("New alias"),
            "memory must reflect the persisted alias after a successful retry"
        );
    }

    #[test]
    fn test_add_incoming_then_sent_auto_establishes() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // Add incoming request first
        let incoming = create_contact_request(contact_id, our_id, 1234567890);
        managed
            .add_incoming_contact_request(incoming, &p)
            .expect("setup persists");

        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
        assert_eq!(managed.dashpay.established_contacts.len(), 0);

        // Add sent request - should auto-establish
        let outgoing = create_contact_request(our_id, contact_id, 1234567891);
        managed
            .add_sent_contact_request(outgoing, &p)
            .expect("setup persists");

        // Requests should be moved to established contacts
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
        assert!(managed
            .dashpay
            .established_contacts
            .contains_key(&contact_id));
    }

    #[test]
    fn test_remove_sent_contact_request() {
        let mut managed = create_test_identity([1u8; 32]);
        let recipient_id = Identifier::from([2u8; 32]);
        let sender_id = Identifier::from([1u8; 32]);
        let p = noop_persister();

        let request = create_contact_request(sender_id, recipient_id, 1234567890);
        managed
            .add_sent_contact_request(request.clone(), &p)
            .expect("setup persists");

        assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);

        // Remove the request
        let (removed, cs) = managed.remove_sent_contact_request(&recipient_id);
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().recipient_id, recipient_id);
        assert!(cs.removed_sent.contains(&SentContactRequestKey {
            owner_id: managed.id(),
            recipient_id
        }));
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
    }

    #[test]
    fn test_remove_nonexistent_sent_request() {
        let mut managed = create_test_identity([1u8; 32]);
        let nonexistent_id = Identifier::from([99u8; 32]);

        let (removed, cs) = managed.remove_sent_contact_request(&nonexistent_id);
        assert!(removed.is_none());
        assert!(cs.removed_sent.is_empty());
    }

    #[test]
    fn test_remove_incoming_contact_request() {
        let mut managed = create_test_identity([1u8; 32]);
        let sender_id = Identifier::from([2u8; 32]);
        let recipient_id = Identifier::from([1u8; 32]);
        let p = noop_persister();

        let request = create_contact_request(sender_id, recipient_id, 1234567890);
        managed
            .add_incoming_contact_request(request.clone(), &p)
            .expect("setup persists");

        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);

        // Remove the request
        let (removed, cs) = managed.remove_incoming_contact_request(&sender_id);
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().sender_id, sender_id);
        assert!(cs.removed_incoming.contains(&ReceivedContactRequestKey {
            owner_id: managed.id(),
            sender_id
        }));
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
    }

    #[test]
    fn test_remove_nonexistent_incoming_request() {
        let mut managed = create_test_identity([1u8; 32]);
        let nonexistent_id = Identifier::from([99u8; 32]);

        let (removed, cs) = managed.remove_incoming_contact_request(&nonexistent_id);
        assert!(removed.is_none());
        assert!(cs.removed_incoming.is_empty());
    }

    #[test]
    fn test_accept_incoming_request_success() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);

        // Add both requests without auto-establishment
        let outgoing = create_contact_request(our_id, contact_id, 1234567890);
        let incoming = create_contact_request(contact_id, our_id, 1234567891);

        managed
            .dashpay
            .sent_contact_requests
            .insert(contact_id, outgoing);
        managed
            .dashpay
            .incoming_contact_requests
            .insert(contact_id, incoming);

        // Accept the incoming request
        let (result, cs) = managed.accept_incoming_request(&contact_id);
        assert!(result.is_some());

        let contact = result.unwrap();
        assert_eq!(contact.contact_identity_id, contact_id);
        assert!(cs.established.contains_key(&SentContactRequestKey {
            owner_id: our_id,
            recipient_id: contact_id
        }));
        // Per the auto-establishment contract, `established` implies the
        // matching pending requests are dropped — no separate tombstones.
        assert!(cs.removed_sent.is_empty());
        assert!(cs.removed_incoming.is_empty());

        // Verify requests were removed and contact established
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
        assert!(managed
            .dashpay
            .established_contacts
            .contains_key(&contact_id));
    }

    #[test]
    fn test_accept_incoming_request_missing_incoming() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);

        // Only add outgoing request
        let outgoing = create_contact_request(our_id, contact_id, 1234567890);
        managed
            .dashpay
            .sent_contact_requests
            .insert(contact_id, outgoing);

        // Accept should fail - no incoming request
        let (result, cs) = managed.accept_incoming_request(&contact_id);
        assert!(result.is_none());
        assert!(<ContactChangeSet as crate::changeset::Merge>::is_empty(&cs));
    }

    #[test]
    fn test_accept_incoming_request_missing_outgoing() {
        let mut managed = create_test_identity([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let our_id = Identifier::from([1u8; 32]);

        // Only add incoming request
        let incoming = create_contact_request(contact_id, our_id, 1234567891);
        managed
            .dashpay
            .incoming_contact_requests
            .insert(contact_id, incoming);

        // Accept should fail - no outgoing request
        let (result, cs) = managed.accept_incoming_request(&contact_id);
        assert!(result.is_none());
        assert!(<ContactChangeSet as crate::changeset::Merge>::is_empty(&cs));
    }

    /// Re-ingesting one's own already-tracked sent request must be a
    /// no-op — no phantom pending-sent row, no second changeset write. The
    /// sent-side guard mirrors the received-side dedup.
    #[test]
    fn test_add_sent_contact_request_is_idempotent_when_already_tracked() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let recipient_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        let request = create_contact_request(our_id, recipient_id, 1234567890);
        managed
            .add_sent_contact_request(request.clone(), &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);

        // Re-ingest the SAME sent request (recurring sweep). It must not
        // create a duplicate / phantom row.
        managed
            .add_sent_contact_request(request, &p)
            .expect("setup persists");
        assert_eq!(
            managed.dashpay.sent_contact_requests.len(),
            1,
            "re-ingesting an already-tracked sent request must not duplicate it"
        );
        assert_eq!(managed.dashpay.established_contacts.len(), 0);
    }

    /// Re-ingesting a sent request to an ALREADY-established contact
    /// must be a no-op — it must NOT wipe the existing contact's user
    /// metadata (alias/note/is_hidden/accepted_accounts).
    #[test]
    fn test_add_sent_contact_request_preserves_established_metadata() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // Establish a contact and attach user metadata.
        managed
            .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
            .expect("setup persists");
        managed
            .add_sent_contact_request(create_contact_request(our_id, contact_id, 2), &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
        let established = managed
            .dashpay
            .established_contacts
            .get_mut(&contact_id)
            .unwrap();
        established.set_alias("Alice".to_string());
        established.set_note("from work".to_string());
        established.hide();

        // Recurring sweep re-ingests our own sent request for an already
        // established contact — must not reset metadata.
        managed
            .add_sent_contact_request(create_contact_request(our_id, contact_id, 3), &p)
            .expect("setup persists");

        let established = managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .unwrap();
        assert_eq!(established.alias, Some("Alice".to_string()));
        assert_eq!(established.note, Some("from work".to_string()));
        assert_eq!(established.is_hidden, true);
    }

    /// Sent-side rotation supersede: re-sending to an already-established
    /// contact with a DIFFERENT outgoing `accountReference` must advance
    /// the established contact's `outgoing_request` in place (mirroring the
    /// receive-side `apply_rotated_incoming_request`) while preserving user
    /// metadata. Without this the tracked outgoing reference freezes at the
    /// first send and the next rotation re-derives the same reference,
    /// colliding on the contract's unique index. Two consecutive rotation
    /// re-sends must therefore be tracked with DISTINCT references, and the
    /// tracked reference must match the newest re-send.
    #[test]
    fn add_sent_contact_request_rotation_supersedes_outgoing_reference() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // Establish, then attach user metadata.
        managed
            .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
            .expect("setup persists");
        let mut first_send = create_contact_request(our_id, contact_id, 2);
        first_send.account_reference = 100; // R0
        managed
            .add_sent_contact_request(first_send, &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay.established_contacts.len(), 1);
        let est = managed
            .dashpay
            .established_contacts
            .get_mut(&contact_id)
            .unwrap();
        est.set_alias("Carol".to_string());
        assert_eq!(est.outgoing_request.account_reference, 100);
        managed.dashpay.rescan_triggered.insert(contact_id);

        // Rotation #1: re-send with a bumped reference R1.
        let mut rotation1 = create_contact_request(our_id, contact_id, 3);
        rotation1.account_reference = 101; // R1
        managed
            .add_sent_contact_request(rotation1, &p)
            .expect("rotation #1 persists");
        assert_eq!(
            managed
                .dashpay
                .established_contacts
                .get(&contact_id)
                .unwrap()
                .outgoing_request
                .account_reference,
            101,
            "rotation #1 must advance the tracked outgoing reference (not freeze at R0)"
        );
        assert!(
            !managed.dashpay.rescan_triggered.contains(&contact_id),
            "a new outgoing request must make the receiving account eligible for rescan"
        );

        // Rotation #2: re-send with another bumped reference R2.
        let mut rotation2 = create_contact_request(our_id, contact_id, 4);
        rotation2.account_reference = 102; // R2
        managed
            .add_sent_contact_request(rotation2, &p)
            .expect("rotation #2 persists");
        let est = managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .unwrap();
        assert_eq!(
            est.outgoing_request.account_reference, 102,
            "rotation #2 must advance to the newest reference — distinct across sends"
        );
        // User metadata survives the rotations.
        assert_eq!(est.alias, Some("Carol".to_string()));
        // Re-ingesting the SAME (newest) reference is a metadata-preserving
        // no-op (the same-reference guard).
        managed.dashpay.rescan_triggered.insert(contact_id);
        let mut resend_same = create_contact_request(our_id, contact_id, 5);
        resend_same.account_reference = 102;
        managed
            .add_sent_contact_request(resend_same, &p)
            .expect("same-reference re-ingest is a no-op");
        let est = managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .unwrap();
        assert_eq!(est.outgoing_request.account_reference, 102);
        assert_eq!(est.alias, Some("Carol".to_string()));
        assert!(
            managed.dashpay.rescan_triggered.contains(&contact_id),
            "duplicate ingestion must preserve the completed-rescan guard"
        );
    }

    /// A `contactRequestV2` that carries the number a classical request to the
    /// same contact carried is a new request, not the classical one again: it is
    /// recorded over it, pending and established alike, and only the same request
    /// of the same kind answers as already tracked.
    #[test]
    fn should_record_a_contact_request_v2_with_a_classical_requests_reference() {
        use crate::wallet::identity::types::dashpay::contact_request::KEY_EXCHANGE_REQUEST_KEY_INDEX;

        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();
        let classical = || {
            let mut request = create_contact_request(our_id, contact_id, 5);
            request.account_reference = 101;
            request
        };
        let v2 = || {
            let mut request = classical();
            request.sender_key_index = KEY_EXCHANGE_REQUEST_KEY_INDEX;
            request.recipient_key_index = KEY_EXCHANGE_REQUEST_KEY_INDEX;
            request.key_exchange_id = Some(Identifier::from([9u8; 32]));
            request.encrypted_public_key = vec![3u8; 96];
            request
        };
        assert!(!is_same_request(&v2(), &classical()));
        assert!(is_same_request(&v2(), &v2()));

        for established in [false, true] {
            let mut managed = create_test_identity([1u8; 32]);
            if established {
                managed
                    .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
                    .expect("setup persists");
            }
            assert_eq!(
                managed
                    .track_sent_contact_request(classical(), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::Recorded,
                "established: {established}"
            );
            assert_eq!(
                managed
                    .track_sent_contact_request(v2(), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::Recorded,
                "the V2 is recorded over the classical one, established: {established}"
            );
            assert!(
                managed
                    .dashpay()
                    .outgoing_request(&contact_id)
                    .is_some_and(|tracked| tracked.names_key_exchange()),
                "established: {established}"
            );
            assert_eq!(
                managed
                    .track_sent_contact_request(v2(), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::AlreadyTracked,
                "established: {established}"
            );
        }
    }

    /// The identity keeps the order of a pair's sent requests itself: a
    /// request older than the one tracked for its recipient is passed over,
    /// whoever hands it in, while the recipient is pending and once the
    /// contact is established alike. The tracked request stays, nothing is
    /// written, and the answer says so. A newer one is recorded, and the one
    /// tracked answers as already tracked.
    #[test]
    fn should_pass_over_a_sent_request_older_than_the_one_tracked() {
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();
        let request = |timestamp: u64, reference: u32| {
            let mut request = create_contact_request(our_id, contact_id, timestamp);
            request.account_reference = reference;
            request
        };

        for established in [false, true] {
            let mut managed = create_test_identity([1u8; 32]);
            if established {
                managed
                    .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
                    .expect("setup persists");
            }
            assert_eq!(
                managed
                    .track_sent_contact_request(request(5, 101), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::Recorded,
                "established: {established}"
            );

            // Older by its creation time, under the same reference version.
            assert_eq!(
                managed
                    .track_sent_contact_request(request(4, 100), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::Superseded,
                "established: {established}"
            );
            assert_eq!(
                managed.prior_sent_account_reference(&contact_id),
                Some(101),
                "the newer request stays tracked, established: {established}"
            );
            // The public entry point keeps the same order.
            managed
                .add_sent_contact_request(request(4, 100), &p)
                .expect("passed over");
            assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(101));

            assert_eq!(
                managed
                    .track_sent_contact_request(request(5, 101), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::AlreadyTracked,
                "established: {established}"
            );
            assert_eq!(
                managed
                    .track_sent_contact_request(request(6, 102), &p)
                    .expect("no store fails"),
                SentContactRequestOutcome::Recorded,
                "established: {established}"
            );
            assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(102));
        }
    }

    /// Pending-branch rotation supersede: re-sending to a recipient who
    /// has NOT yet reciprocated (still in the pending sent map) with a
    /// DIFFERENT outgoing `accountReference` must advance the pending
    /// entry — the pending mirror of
    /// [`add_sent_contact_request_rotation_supersedes_outgoing_reference`].
    /// Without it the pending map (and `prior_sent_account_reference`)
    /// stays frozen at the first send, so the next rotation re-derives the
    /// already-broadcast reference and collides on the contract's unique
    /// index. Was red against the `contains_key` no-op guard.
    #[test]
    fn add_sent_contact_request_rotation_supersedes_pending_reference() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // First send to a recipient with no incoming request → pending.
        let mut first_send = create_contact_request(our_id, contact_id, 1);
        first_send.account_reference = 100; // R0
        managed
            .add_sent_contact_request(first_send, &p)
            .expect("setup persists");
        assert!(managed.dashpay.established_contacts.is_empty());
        assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(100));

        // Rotation re-send while STILL pending: bumped reference R1.
        let mut rotation = create_contact_request(our_id, contact_id, 2);
        rotation.account_reference = 101; // R1
        managed
            .add_sent_contact_request(rotation, &p)
            .expect("pending rotation persists");
        assert_eq!(
            managed.prior_sent_account_reference(&contact_id),
            Some(101),
            "pending rotation must advance the tracked reference (not freeze at R0)"
        );
        // Still pending — the supersede must not fabricate an establishment.
        assert!(managed.dashpay.established_contacts.is_empty());
        assert_eq!(managed.dashpay.sent_contact_requests.len(), 1);

        // Same-reference re-ingest (the sweep re-reading the newest doc)
        // stays a no-op.
        let mut resend_same = create_contact_request(our_id, contact_id, 3);
        resend_same.account_reference = 101;
        managed
            .add_sent_contact_request(resend_same, &p)
            .expect("same-reference re-ingest is a no-op");
        assert_eq!(managed.prior_sent_account_reference(&contact_id), Some(101));

        // The recipient finally reciprocates: establishment must capture
        // the NEWEST outgoing reference, not the original.
        managed
            .add_incoming_contact_request(create_contact_request(contact_id, our_id, 4), &p)
            .expect("reciprocal persists");
        let est = managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .expect("reciprocal establishes");
        assert_eq!(
            est.outgoing_request.account_reference, 101,
            "establishment must adopt the superseded (newest) outgoing reference"
        );
    }

    /// When a sent request auto-establishes against a pre-existing
    /// incoming, but the pair was previously established and we carry
    /// forward metadata — the re-establish must preserve it. (Covers the
    /// case where the incoming map still holds a request because a sweep
    /// re-ingested it.)
    #[test]
    fn test_reestablish_via_incoming_preserves_metadata() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        // Establish, then attach metadata.
        managed
            .add_incoming_contact_request(create_contact_request(contact_id, our_id, 1), &p)
            .expect("setup persists");
        managed
            .add_sent_contact_request(create_contact_request(our_id, contact_id, 2), &p)
            .expect("setup persists");
        let est = managed
            .dashpay
            .established_contacts
            .get_mut(&contact_id)
            .unwrap();
        est.set_alias("Bob".to_string());

        // Simulate a re-ingested incoming reciprocal landing while a sent
        // request also exists in the map (forced state).
        managed
            .dashpay
            .sent_contact_requests
            .insert(contact_id, create_contact_request(our_id, contact_id, 4));
        managed
            .add_incoming_contact_request(create_contact_request(contact_id, our_id, 5), &p)
            .expect("setup persists");

        let est = managed
            .dashpay
            .established_contacts
            .get(&contact_id)
            .unwrap();
        assert_eq!(
            est.alias,
            Some("Bob".to_string()),
            "re-establish must preserve the alias"
        );
    }

    /// Ignoring a sender drops the pending incoming entry and records the
    /// sender in `ignored_senders` — per-sender, NOT per-accountReference.
    /// A rotated request (bumped `accountReference`) from the same sender
    /// is ALSO suppressed (the per-sender semantics).
    #[test]
    fn test_ignore_sender_suppresses_sender_per_sender() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let sender_id = Identifier::from([2u8; 32]);
        let p = noop_persister();

        let mut request = create_contact_request(sender_id, our_id, 1);
        request.account_reference = 0;
        managed
            .add_incoming_contact_request(request, &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);

        let cs = managed.ignore_sender(&sender_id);

        // Incoming dropped, sender recorded as ignored.
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 0);
        assert!(managed.dashpay.ignored_senders.contains(&sender_id));
        assert!(cs.ignored.contains(&(our_id, sender_id)));
        // The sender is ignored regardless of accountReference — both the
        // original (0) and a rotated (1) request are suppressed.
        assert!(managed.is_sender_ignored(&sender_id));
    }

    /// Un-ignoring a sender removes them from `ignored_senders`, rewinds
    /// the received high-water cursor to `None` (so the next sweep
    /// re-fetches their requests), and emits the un-ignore changeset.
    /// Un-ignoring a sender who wasn't ignored is a no-op (empty
    /// changeset, cursor untouched).
    #[test]
    fn test_unignore_sender_clears_cursor_and_removes() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let sender_id = Identifier::from([2u8; 32]);

        managed.ignore_sender(&sender_id);
        assert!(managed.is_sender_ignored(&sender_id));
        // Simulate the sweep having advanced the cursor past the sender's
        // requests while they were ignored.
        managed.dashpay.high_water_received_ms = Some(123_456);

        let cs = managed.unignore_sender(&sender_id);

        assert!(!managed.is_sender_ignored(&sender_id));
        assert!(cs.unignored.contains(&(our_id, sender_id)));
        assert_eq!(
            managed.dashpay.high_water_received_ms, None,
            "un-ignore must rewind the receive cursor so the sender's requests re-fetch"
        );

        // Un-ignoring again (no longer ignored) is a no-op and does NOT
        // touch the cursor a second time.
        managed.dashpay.high_water_received_ms = Some(999);
        let cs2 = managed.unignore_sender(&sender_id);
        assert!(
            <ContactChangeSet as crate::changeset::Merge>::is_empty(&cs2),
            "un-ignoring a non-ignored sender must be a no-op"
        );
        assert_eq!(managed.dashpay.high_water_received_ms, Some(999));
    }

    #[test]
    fn test_multiple_contact_requests() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let contact1_id = Identifier::from([2u8; 32]);
        let contact2_id = Identifier::from([3u8; 32]);
        let contact3_id = Identifier::from([4u8; 32]);
        let p = noop_persister();

        // Add multiple sent requests
        managed
            .add_sent_contact_request(create_contact_request(our_id, contact1_id, 1234567890), &p)
            .expect("setup persists");
        managed
            .add_sent_contact_request(create_contact_request(our_id, contact2_id, 1234567891), &p)
            .expect("setup persists");

        // Add incoming request that doesn't match sent
        managed
            .add_incoming_contact_request(
                create_contact_request(contact3_id, our_id, 1234567892),
                &p,
            )
            .expect("setup persists");

        assert_eq!(managed.dashpay.sent_contact_requests.len(), 2);
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1);
        assert_eq!(managed.dashpay.established_contacts.len(), 0);

        // Add incoming from contact1 - should establish
        managed
            .add_incoming_contact_request(
                create_contact_request(contact1_id, our_id, 1234567893),
                &p,
            )
            .expect("setup persists");

        assert_eq!(managed.dashpay.sent_contact_requests.len(), 1); // Only contact2 left
        assert_eq!(managed.dashpay.incoming_contact_requests.len(), 1); // Only contact3 left
        assert_eq!(managed.dashpay.established_contacts.len(), 1); // contact1 established
        assert!(managed
            .dashpay
            .established_contacts
            .contains_key(&contact1_id));
    }

    /// A structurally-valid but cryptographically-garbage `autoAcceptProof`
    /// on an attacker-published contact request must be enqueued at most once:
    /// after the drain marks it verify-failed, the next sweep's enqueue gate
    /// must NOT re-pick it — otherwise the "waiting to finish setup" banner is
    /// permanently re-tripped. A DIFFERENT proof from the same sender is not
    /// suppressed by the prior bad one.
    #[test]
    fn verify_failed_auto_accept_proof_is_not_re_enqueued() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = Identifier::from([1u8; 32]);
        let sender_id = Identifier::from([2u8; 32]);

        // Minimal structurally-valid proof: 70 bytes, ECDSA lead byte 0x00.
        let mk_request = |proof: Vec<u8>| {
            let mut r = create_contact_request(sender_id, our_id, 1234567890);
            r.auto_accept_proof = Some(proof);
            r
        };
        let garbage = mk_request({
            let mut p = vec![0x11u8; 70];
            p[0] = 0x00;
            p
        });

        // First sweep: structurally valid + unmarked → enqueue.
        assert!(
            managed.should_enqueue_auto_accept(&sender_id, &garbage),
            "a structurally-valid, unmarked proof must enqueue"
        );

        // The drain fails cryptographic verification and marks it.
        let proof_bytes = garbage.auto_accept_proof.clone().unwrap();
        managed.mark_auto_accept_verify_failed(&sender_id, &proof_bytes);

        // Next sweep: the same bad proof must NOT be re-enqueued.
        assert!(
            !managed.should_enqueue_auto_accept(&sender_id, &garbage),
            "a proof a prior drain rejected must not be re-enqueued"
        );

        // A DIFFERENT proof from the SAME sender still enqueues — the marker
        // is keyed by (sender, proof), not the sender alone.
        let different = mk_request({
            let mut p = vec![0x22u8; 70];
            p[0] = 0x00;
            p
        });
        assert!(
            managed.should_enqueue_auto_accept(&sender_id, &different),
            "a different proof from the same sender must still enqueue"
        );
    }

    /// Advancing never moves a cursor backward (guards out-of-order /
    /// stale-max sweeps and restore over-shoot), and a zero-doc sweep leaves
    /// it unchanged. Exercises the public methods so the pinned behavior is
    /// the one callers actually get.
    #[test]
    fn advance_never_goes_backward_and_zero_doc_is_noop() {
        let mut managed = create_test_identity([1u8; 32]);

        // First sweep from empty: adopt the max fetched.
        managed.advance_high_water_received(None, Some(100));
        assert_eq!(managed.dashpay().high_water_received_ms(), Some(100));
        // Forward progress.
        managed.advance_high_water_received(Some(100), Some(200));
        assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));
        // A lower max (re-fetch within the overlap, or out-of-order) must NOT
        // pull the cursor backward.
        managed.advance_high_water_received(Some(200), Some(50));
        assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));
        // A zero-doc sweep leaves the cursor exactly where it was.
        managed.advance_high_water_received(Some(200), None);
        assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));

        // `0` is a real cursor value distinct from `None` (a doc at
        // `$createdAt == 0`, or a freshly-restored 0 cursor) — pin that a
        // future "treat 0 as unset" refactor would regress.
        let mut fresh = create_test_identity([2u8; 32]);
        fresh.advance_high_water_sent(None, Some(0));
        assert_eq!(fresh.dashpay().high_water_sent_ms(), Some(0));
        fresh.advance_high_water_sent(Some(0), None);
        assert_eq!(fresh.dashpay().high_water_sent_ms(), Some(0));
        // A zero-doc first sweep leaves the cursor unset.
        let mut untouched = create_test_identity([3u8; 32]);
        untouched.advance_high_water_sent(None, None);
        assert_eq!(untouched.dashpay().high_water_sent_ms(), None);
    }

    /// Compare-and-advance: a concurrent `unignore_sender` reset (cursor no
    /// longer equals the snapshot) must NOT be clobbered by this sweep's stale
    /// max — otherwise the un-ignored sender stays invisible until a restart.
    #[test]
    fn advance_respects_a_concurrent_reset() {
        let p = noop_persister();

        // Unchanged since snapshot -> normal advance.
        let mut managed = create_test_identity([1u8; 32]);
        managed.advance_high_water_received(None, Some(100));
        managed.advance_high_water_received(Some(100), Some(200));
        assert_eq!(managed.dashpay().high_water_received_ms(), Some(200));

        // THE RACE: cursor was Some(100) at snapshot time; an un-ignore
        // rewound it to None mid-sweep; this sweep's max Some(200) is stale
        // (its fetch excluded the sender) -> keep the None so the next sweep
        // does a full re-fetch.
        let mut raced = create_test_identity([2u8; 32]);
        let sender_id = Identifier::from([9u8; 32]);
        raced.advance_high_water_received(None, Some(100));
        raced
            .add_incoming_contact_request(
                ContactRequest::new(
                    sender_id,
                    raced.id(),
                    0,
                    0,
                    0,
                    vec![0u8; 96],
                    100000,
                    1234567890,
                ),
                &p,
            )
            .expect("setup persists");
        let _ = raced.ignore_sender(&sender_id);
        let _ = raced.unignore_sender(&sender_id); // rewinds cursor to None
        assert_eq!(raced.dashpay().high_water_received_ms(), None);
        raced.advance_high_water_received(Some(100), Some(200));
        assert_eq!(
            raced.dashpay().high_water_received_ms(),
            None,
            "a stale sweep max must not clobber a concurrent rewind"
        );

        // Kill-the-mutant: ANY snapshot mismatch leaves the cursor untouched.
        let mut drifted = create_test_identity([3u8; 32]);
        drifted.advance_high_water_sent(None, Some(50));
        drifted.advance_high_water_sent(Some(100), Some(200));
        assert_eq!(
            drifted.dashpay().high_water_sent_ms(),
            Some(50),
            "snapshot != current must be a no-op"
        );
    }

    /// The `apply_*` replay family must reproduce persisted state WITHOUT
    /// re-running business invariants: a reciprocal pair applied via
    /// `apply_sent` + `apply_incoming` stays two pending requests (the
    /// auto-establish decision was already made — or not — before persist),
    /// while `apply_established_contact` drops both pending sides per the
    /// changeset contract.
    #[test]
    fn apply_family_reproduces_state_without_re_deciding() {
        let mut managed = create_test_identity([1u8; 32]);
        let our_id = managed.id();
        let contact_id = Identifier::from([2u8; 32]);

        let sent = ContactRequest::new(our_id, contact_id, 0, 0, 0, vec![0u8; 96], 100, 1);
        let incoming = ContactRequest::new(contact_id, our_id, 0, 0, 0, vec![0u8; 96], 100, 2);

        managed.apply_sent_contact_request(sent.clone());
        managed.apply_incoming_contact_request(incoming.clone());
        assert_eq!(
            managed.dashpay().established_contacts().len(),
            0,
            "replay must NOT auto-establish a reciprocal pair"
        );
        assert!(managed
            .dashpay()
            .sent_contact_requests()
            .contains_key(&contact_id));
        assert!(managed
            .dashpay()
            .incoming_contact_requests()
            .contains_key(&contact_id));

        // Tombstone replays remove exactly the keyed entry.
        managed.apply_removed_sent(&contact_id);
        assert!(managed.dashpay().sent_contact_requests().is_empty());
        managed.apply_removed_incoming(&contact_id);
        assert!(managed.dashpay().incoming_contact_requests().is_empty());

        // An established replay drops any matching pending sides.
        managed.apply_sent_contact_request(sent.clone());
        managed.apply_incoming_contact_request(incoming.clone());
        managed.apply_established_contact(EstablishedContact::new(contact_id, sent, incoming));
        assert!(managed.dashpay().sent_contact_requests().is_empty());
        assert!(managed.dashpay().incoming_contact_requests().is_empty());
        assert!(managed
            .dashpay()
            .established_contacts()
            .contains_key(&contact_id));
    }

    /// Per-element `apply_ignored_sender` over a fresh identity reproduces a
    /// wholesale set assign — the equivalence the replay/restore paths rely
    /// on.
    #[test]
    fn apply_ignored_sender_loop_equals_wholesale_assign() {
        let persisted: std::collections::BTreeSet<Identifier> = [
            Identifier::from([3u8; 32]),
            Identifier::from([4u8; 32]),
            Identifier::from([5u8; 32]),
        ]
        .into();

        let mut managed = create_test_identity([1u8; 32]);
        for sender in &persisted {
            managed.apply_ignored_sender(*sender);
        }
        assert_eq!(managed.dashpay().ignored_senders(), &persisted);

        // And the un-ignore replay removes without rewinding the cursor.
        managed.advance_high_water_received(None, Some(100));
        managed.apply_unignored_sender(&Identifier::from([4u8; 32]));
        assert_eq!(managed.dashpay().ignored_senders().len(), 2);
        assert_eq!(
            managed.dashpay().high_water_received_ms(),
            Some(100),
            "replay un-ignore must not rewind the live cursor"
        );
    }

    /// A reservation belongs to the attempt that made it: once attempt A's
    /// request is read back and settled and B reserves the recipient, A's
    /// late cleanup neither releases B's reservation nor notes a commitment
    /// on it.
    #[test]
    fn should_keep_a_later_attempts_reservation_from_an_earlier_attempts_cleanup() {
        let mut managed = create_test_identity([1u8; 32]);
        let bob = Identifier::from([2u8; 32]);

        let a = managed.reserve_private_reply(bob).expect("A reserves");
        assert_eq!(managed.reserve_private_reply(bob), None, "one at a time");
        managed.note_private_reply_commitment(bob, a, [0xA; 32]);
        managed.settle_private_reply(&bob, &[0xA; 32]);
        assert!(!managed.dashpay().private_reply_pending(&bob));

        let b = managed.reserve_private_reply(bob).expect("B reserves");
        assert_ne!(a, b);
        managed.release_private_reply(&bob, a);
        managed.note_private_reply_commitment(bob, a, [0xA; 32]);
        assert!(
            managed.dashpay().private_reply_pending(&bob),
            "A's cleanup leaves B's reservation"
        );
        managed.settle_private_reply(&bob, &[0xA; 32]);
        assert!(
            managed.dashpay().private_reply_pending(&bob),
            "A's entry does not settle B's request"
        );

        managed.note_private_reply_commitment(bob, b, [0xB; 32]);
        managed.settle_private_reply(&bob, &[0xB; 32]);
        assert!(!managed.dashpay().private_reply_pending(&bob));
    }

    /// A reservation restored from an unconfirmed payment takes the entry's
    /// commitment; one already held keeps its attempt and gets a commitment
    /// only when it has none, unless it is retargeted to the restored entry.
    #[test]
    fn should_restore_a_reservation_without_taking_over_a_held_one() {
        let mut managed = create_test_identity([1u8; 32]);
        let bob = Identifier::from([2u8; 32]);
        let carol = Identifier::from([3u8; 32]);

        managed.restore_private_reply(bob, [0xB; 32]);
        assert!(managed.dashpay().private_reply_pending(&bob));
        assert_eq!(managed.reserve_private_reply(bob), None);
        managed.settle_private_reply(&bob, &[0xB; 32]);
        assert!(!managed.dashpay().private_reply_pending(&bob));

        let held = managed.reserve_private_reply(carol).expect("Carol is free");
        managed.restore_private_reply(carol, [0xC; 32]);
        managed.restore_private_reply(carol, [0xD; 32]);
        managed.release_private_reply(&carol, held + 1);
        assert!(
            managed.dashpay().private_reply_pending(&carol),
            "the attempt holding it is kept"
        );
        managed.settle_private_reply(&carol, &[0xD; 32]);
        assert!(
            managed.dashpay().private_reply_pending(&carol),
            "only a missing commitment is filled in"
        );

        managed.retarget_private_reply(carol, [0xD; 32]);
        managed.settle_private_reply(&carol, &[0xC; 32]);
        assert!(managed.dashpay().private_reply_pending(&carol));
        managed.settle_private_reply(&carol, &[0xD; 32]);
        assert!(!managed.dashpay().private_reply_pending(&carol));
    }
}
