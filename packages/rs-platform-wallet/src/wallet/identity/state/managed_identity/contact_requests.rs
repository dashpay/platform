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

/// Whether `candidate` is older than `tracked`, a request between the same
/// pair: by its account reference's version, which a rotation bumps, then by
/// its creation time. A replay of an older request appended again later has a
/// newer time but an older version.
pub(crate) fn predates(candidate: &ContactRequest, tracked: &ContactRequest) -> bool {
    freshness(candidate) < freshness(tracked)
}

/// How fresh a request between one pair is, for collapsing a sweep's requests
/// and for passing over older ones alike: by its account reference's version,
/// which a rotation bumps, then by its creation time, then by the reference
/// itself so that equal times order deterministically. A replay of an older
/// request appended again later has a newer time but an older version.
pub(crate) fn freshness(request: &ContactRequest) -> (u32, u64, u32) {
    (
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
                tracked.account_reference != request.account_reference
                    && predates(&request, tracked)
            })
        {
            return Ok(SentContactRequestOutcome::Superseded);
        }

        // Sent-side guard / rotation supersede: already established.
        if let Some(existing) = self.dashpay.established_contacts.get(&recipient_id) {
            // Same outgoing reference → a re-ingest of a doc we already
            // track carries no new information; re-establishing would wipe
            // user metadata, so it's a no-op.
            if existing.outgoing_request.account_reference == request.account_reference {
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
            if existing.account_reference == request.account_reference {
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
mod tests;
