//! Contact request management for ManagedIdentity

#[cfg(feature = "shielded")]
use super::dashpay::{HeldPayment, PendingKeyExchangeRequest};
use super::dashpay::{PendingPrivateReply, UnconfirmedPublicRequest};
use super::{KeyExchangeRequestsRead, ManagedIdentity, PrivateContactRequestV2Contents};
use crate::changeset::{
    ContactChangeSet, ContactRequestEntry, PendingContactCrypto, PendingContactCryptoKey,
    PendingContactCryptoOp, PrivateContactRequestsPosition, ReceivedContactRequestKey,
    SentContactRequestKey,
};
use crate::wallet::identity::crypto::contact_info::ContactInfoPrivateData;
#[cfg(any(feature = "shielded", test))]
use crate::wallet::identity::types::dashpay::contact_request::key_exchange_address_reference;
use crate::wallet::persister::WalletPersister;
use crate::{ContactRequest, EstablishedContact};
use dash_sdk::platform::dashpay::{AddressRoot, PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, Purpose};
use dpp::prelude::Identifier;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::ExtendedPubKey;
use platform_encryption::account_reference_version;
use sha2::{Digest, Sha256};
#[cfg(any(feature = "shielded", test))]
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "shielded")]
use std::sync::Arc;

static NEXT_CONTACT_REQUEST_ATTEMPT: AtomicU64 = AtomicU64::new(0);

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

pub(crate) fn predates(candidate: &ContactRequest, tracked: &ContactRequest) -> bool {
    freshness(candidate) < freshness(tracked)
}

/// What orders two requests of one sender to one recipient, the newer one greater. A request
/// through a key exchange is newer than one of DashPay's older types, whatever version its
/// account reference carries and whenever either was sent. The older types still take new
/// requests at protocol version 16, so one sent after a request through a key exchange stays
/// behind it, and the wallet sends none (`refuse_older_request_behind_key_exchange`). Two through a
/// key exchange are ordered by their blocks' times alone, which the chain sets; the wallet orders
/// those of one block by their entries, and gives the time of the first entry of a request it sent
/// (`key_exchange_contacts`).
pub(crate) fn freshness(request: &ContactRequest) -> (bool, u32, u64, u32) {
    if request.came_through_key_exchange() {
        return (true, 0, request.created_at, 0);
    }
    (
        false,
        account_reference_version(request.account_reference),
        request.created_at,
        request.account_reference,
    )
}

/// Whether `a` and `b`, of one sender to one recipient, are the same request. An account reference
/// of one of DashPay's older types says nothing of a request through a key exchange.
pub(crate) fn same_request(a: &ContactRequest, b: &ContactRequest) -> bool {
    a.account_reference == b.account_reference
        && a.came_through_key_exchange() == b.came_through_key_exchange()
}

impl ManagedIdentity {
    /// The masked `accountReference` of the most recent request WE sent
    /// to `recipient`, or `None` if we've never sent one.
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

    /// Whether `contact` may hold a key of the Core account kept to receive from it. A request of
    /// DashPay's older types gives one, and one through a key exchange does not. So the two have an
    /// older request tracked in either direction, or this process read an older one the identity
    /// sent, also where one through a key exchange stands in its place.
    ///
    /// An older one replaced before this process started is not known here. Its account is on file:
    /// nothing replaces an older request, or passes one over for good, before it is
    /// (`IdentityWallet::track_requests_through_key_exchanges`,
    /// `DashPayView::sync_private_contact_requests`). The public ones are read again by every
    /// process.
    ///
    /// The Core addresses a request through a key exchange carries (`address_roots`) are not of this
    /// account. The wallet does not watch them yet: once it does, they need an account of their own.
    pub(crate) fn may_have_given_receiving_key(&self, contact: &Identifier) -> bool {
        let older = |request: Option<&ContactRequest>| {
            request.is_some_and(|request| !request.came_through_key_exchange())
        };
        older(self.dashpay.outgoing_request(contact))
            || older(self.dashpay.incoming_request(contact))
            || self.dashpay.earliest_sent_core_height(contact).is_some()
    }

    /// The script tree roots of the 16 Core addresses that `request`, one this identity received or
    /// sent through a key exchange, gives its recipient, as they were read from the chain. `None`
    /// for a request of DashPay's older types, which gives none, and before this wallet has read the
    /// request: a host that stores contacts and not key exchanges has it after the first sync of a
    /// start. Where several entries of one block fit a received request, those of the one appended
    /// last, which is the one tracked. Where they fit a sent one and differ, `None`.
    ///
    /// They are here to be looked at. Nothing may be paid to one yet:
    /// `dash_sdk::platform::dashpay::private_contact_request_v2_root_to_pay` is where a payment
    /// takes its root from, and it refuses each of them.
    pub fn contact_request_address_roots(
        &self,
        request: &ContactRequest,
    ) -> Option<[AddressRoot; PRIVATE_CONTACT_REQUEST_V2_ADDRESS_ROOTS]> {
        if !request.came_through_key_exchange() {
            return None;
        }
        let owner_id = self.id();
        let sent = request.is_outgoing(&owner_id);
        let contact = if sent {
            &request.recipient_id
        } else {
            &request.sender_id
        };
        let book = self.key_exchanges();
        let mut fitting: Vec<_> = book
            .private_contact_requests_v2()
            .values()
            .filter(|stored| {
                stored.writer_id == request.sender_id && stored.block_time_ms == request.created_at
            })
            .filter(|stored| {
                book.exchange(&stored.initiator_id, &stored.exchange_id)
                    .is_some_and(|exchange| exchange.counterparty(&owner_id) == *contact)
            })
            .filter_map(|stored| match &stored.contents {
                PrivateContactRequestV2Contents::Request(kept)
                    if kept.account_reference == request.account_reference =>
                {
                    Some((stored.appended(), kept.address_roots))
                }
                _ => None,
            })
            .collect();
        fitting.sort_by_key(|(appended, _)| *appended);
        let (_, newest) = fitting.last()?;
        let differ = fitting.iter().any(|(_, roots)| roots != newest);
        (!sent || !differ).then_some(*newest)
    }

    /// Drops the queued steps to build the account to receive from a contact both sides of which went
    /// through a key exchange, and gives their keys: the contact holds no key of it
    /// ([`Self::may_have_given_receiving_key`]). One is left when the contact's older request, which
    /// it was queued for, is replaced.
    pub(crate) fn drop_receiving_steps_not_needed(&mut self) -> Vec<PendingContactCryptoKey> {
        let queue = std::mem::take(&mut self.dashpay.pending_contact_crypto);
        let (not_needed, kept): (Vec<_>, Vec<_>) = queue.into_iter().partition(|queued| {
            let contact = &queued.contact_id;
            matches!(queued.op, PendingContactCryptoOp::RegisterReceiving)
                && self
                    .dashpay
                    .outgoing_request(contact)
                    .is_some_and(ContactRequest::came_through_key_exchange)
                && !self.may_have_given_receiving_key(contact)
        });
        self.dashpay.pending_contact_crypto = kept;
        not_needed.iter().map(PendingContactCrypto::key).collect()
    }

    /// Holds `recipient` for the request through a key exchange of the entry of `entry_hash`, about
    /// to be paid for. `None` while a request of an older type to them is being sent or has no
    /// proved outcome. The caller has shown that no earlier one through a key exchange can still
    /// land, so its hold is replaced.
    #[cfg(feature = "shielded")]
    pub(crate) fn claim_key_exchange_request(
        &mut self,
        recipient: Identifier,
        entry_hash: [u8; 32],
    ) -> Option<(u64, Arc<HeldPayment>)> {
        let dashpay = &self.dashpay;
        if dashpay.private_reply_pending(&recipient)
            || dashpay.public_contact_request_claimed(&recipient)
            || dashpay.public_contact_request_unconfirmed(&recipient)
        {
            return None;
        }
        let attempt = next_contact_request_attempt();
        let payment = Arc::new(HeldPayment::default());
        self.dashpay.pending_key_exchange_requests.insert(
            recipient,
            PendingKeyExchangeRequest {
                attempt,
                entry_hash,
                payment: Arc::clone(&payment),
            },
        );
        Some((attempt, payment))
    }

    /// Holds `recipient` for the request of the entry of `entry_hash`, which a saved spend pays for: the
    /// app ended before its outcome was known. Nothing where the recipient is held already, or the
    /// entry was read.
    #[cfg(feature = "shielded")]
    pub(crate) fn restore_key_exchange_request(
        &mut self,
        recipient: Identifier,
        entry_hash: [u8; 32],
    ) {
        let landed = self
            .key_exchanges
            .keeps_private_contact_request_v2_entry(&entry_hash);
        if !landed {
            self.dashpay
                .pending_key_exchange_requests
                .entry(recipient)
                .or_insert_with(|| PendingKeyExchangeRequest {
                    attempt: next_contact_request_attempt(),
                    entry_hash,
                    payment: Arc::new(HeldPayment::restored()),
                });
        }
    }

    /// As after a start: nothing in memory holds a recipient for a request through a key exchange.
    #[cfg(all(test, feature = "shielded"))]
    pub(crate) fn forget_key_exchange_requests_for_test(&mut self) {
        self.dashpay.pending_key_exchange_requests.clear();
    }

    /// Drops the hold of `attempt`. Nothing when another attempt holds the recipient by now.
    #[cfg(feature = "shielded")]
    pub(crate) fn release_key_exchange_request(&mut self, recipient: &Identifier, attempt: u64) {
        let pending = &mut self.dashpay.pending_key_exchange_requests;
        if pending
            .get(recipient)
            .is_some_and(|pending| pending.attempt == attempt)
        {
            pending.remove(recipient);
        }
    }

    /// Drops the holds of requests that landed and are tracked: the book keeps their entry.
    pub(crate) fn settle_key_exchange_requests(&mut self) {
        let (book, dashpay) = (&self.key_exchanges, &mut self.dashpay);
        let mut pending = std::mem::take(&mut dashpay.pending_key_exchange_requests);
        pending.retain(|recipient, pending| {
            let landed = book.keeps_private_contact_request_v2_entry(&pending.entry_hash);
            let tracked = dashpay
                .outgoing_request(recipient)
                .is_some_and(ContactRequest::came_through_key_exchange);
            !(landed && tracked)
        });
        dashpay.pending_key_exchange_requests = pending;
    }

    /// What decides by it is `requests_read_with`, and nothing else.
    pub(crate) fn key_exchange_requests_read(&self) -> &KeyExchangeRequestsRead {
        &self.dashpay.key_exchange_requests_read
    }

    pub(crate) fn key_exchange_requests_read_mut(&mut self) -> &mut KeyExchangeRequestsRead {
        &mut self.dashpay.key_exchange_requests_read
    }

    #[cfg(any(feature = "shielded", test))]
    pub(crate) fn other_sent_account_references(
        &self,
        recipient: &Identifier,
    ) -> Vec<(Identifier, u64)> {
        self.sent_address_references()
            .filter(|(to, _)| to != recipient)
            .collect()
    }

    /// The reference of the shielded address in the newest request to each contact, sent or being
    /// sent.
    #[cfg(any(feature = "shielded", test))]
    fn sent_address_references(&self) -> impl Iterator<Item = (Identifier, u64)> + '_ {
        self.dashpay
            .sent_contact_requests
            .values()
            .chain(
                self.dashpay
                    .established_contacts
                    .values()
                    .map(|contact| &contact.outgoing_request),
            )
            .map(|request| (request.recipient_id, request.shielded_address_reference()))
            .chain(
                self.dashpay
                    .unconfirmed_public_requests
                    .iter()
                    .map(|(to, request)| (*to, u64::from(request.account_reference))),
            )
    }

    /// Every reference the identity is known to have given a contact a shielded address at: those of
    /// [`Self::sent_address_references`], and of each request the identity's book of key exchanges
    /// keeps in its own direction, a newer one that replaced it or not. The older kinds of request
    /// leave no trace once a newer one is tracked.
    ///
    /// `StoredPrivateContactRequestV2::is_outgoing` goes by the direction, not by who wrote: both
    /// parties hold the exchange's secret, so the contact can put a request in this direction too.
    /// That does no harm. The address at its reference takes the identity's viewing key to derive,
    /// so nobody was given it, and it would still be the same contact's.
    #[cfg(any(feature = "shielded", test))]
    pub(crate) fn given_address_references(&self) -> BTreeSet<(Identifier, u64)> {
        let owner_id = self.id();
        let book = &self.key_exchanges;
        let through_key_exchanges =
            book.private_contact_requests_v2()
                .values()
                .filter_map(|stored| {
                    let PrivateContactRequestV2Contents::Request(request) = &stored.contents else {
                        return None;
                    };
                    let exchange = book
                        .exchange(&stored.initiator_id, &stored.exchange_id)
                        .filter(|_| stored.is_outgoing(&owner_id))?;
                    Some((
                        exchange.counterparty(&owner_id),
                        key_exchange_address_reference(request.account_reference),
                    ))
                });
        self.sent_address_references()
            .chain(through_key_exchanges)
            .collect()
    }

    /// Add a sent contact request.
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
    pub fn add_sent_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<(), crate::changeset::PersistenceError> {
        self.track_sent_contact_request(request, persister)
            .map(|_| ())
    }

    pub(crate) fn track_sent_contact_request(
        &mut self,
        request: ContactRequest,
        persister: &WalletPersister,
    ) -> Result<SentContactRequestOutcome, crate::changeset::PersistenceError> {
        let owner_id = self.id();
        let recipient_id = request.recipient_id;
        let gives_core_account = !request.came_through_key_exchange();

        if self
            .dashpay
            .outgoing_request(&recipient_id)
            .is_some_and(|tracked| !same_request(&request, tracked) && predates(&request, tracked))
        {
            return Ok(SentContactRequestOutcome::Superseded);
        }

        if let Some(existing) = self.dashpay.established_contacts.get(&recipient_id) {
            if same_request(&existing.outgoing_request, &request) {
                return Ok(SentContactRequestOutcome::AlreadyTracked);
            }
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
            // Nor does a request that gives no key of that account.
            if gives_core_account {
                self.dashpay.rescan_triggered.remove(&recipient_id);
            }
            return Ok(SentContactRequestOutcome::Recorded);
        }
        if let Some(existing) = self.dashpay.sent_contact_requests.get(&recipient_id) {
            if same_request(existing, &request) {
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
            if gives_core_account {
                self.dashpay.rescan_triggered.remove(&recipient_id);
            }
            return Ok(SentContactRequestOutcome::Recorded);
        }

        let mut cs = ContactChangeSet::default();

        if let Some(incoming_request) = self
            .dashpay
            .incoming_contact_requests
            .get(&recipient_id)
            .cloned()
        {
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
    pub fn ignore_sender(&mut self, sender_id: &Identifier) -> ContactChangeSet {
        let owner_id = self.id();
        let removed = self
            .dashpay
            .incoming_contact_requests
            .remove(sender_id)
            .is_some();
        self.dashpay.ignored_senders.insert(*sender_id);

        let mut cs = ContactChangeSet::default();
        // Persist `removed_incoming` with the ignore marker. Never tombstone an established
        // pair: one row holds both requests and all user metadata.
        if removed {
            cs.removed_incoming.insert(ReceivedContactRequestKey {
                owner_id,
                sender_id: *sender_id,
            });
        }
        cs.ignored.insert((owner_id, *sender_id));
        cs
    }

    /// Whether `sender_id` is ignored (per-sender).
    pub fn is_sender_ignored(&self, sender_id: &Identifier) -> bool {
        self.dashpay.ignored_senders.contains(sender_id)
    }

    /// Marker key for the auto-accept verify-failed set:
    /// `SHA256(sender_id ‖ proof_bytes)`.
    pub fn auto_accept_verify_failed_key(sender_id: &Identifier, proof: &[u8]) -> [u8; 32] {
        use dashcore::hashes::{sha256, HashEngine};
        let mut engine = sha256::Hash::engine();
        engine.input(&sender_id.to_buffer());
        engine.input(proof);
        sha256::Hash::from_engine(engine).to_byte_array()
    }

    /// Hard cap on [`Self::auto_accept_verify_failed`] (32 KiB of keys at most). Every entry is
    /// attacker-funded (one distinct malformed `contactRequest` document per key, each costing
    /// platform credits to publish), so the set stays tiny in any legitimate wallet; the cap only
    /// bounds memory against a griefer willing to keep paying. Evicting an arbitrary entry over cap
    /// is safe — an evicted proof merely re-verifies (and re-fails) on the next sweep, which the
    /// per-launch-retry design already treats as harmless.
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

    /// Whether `proof` (from `sender_id`) has already failed verification this launch — the enqueue
    /// gate consults this before re-queuing an `AutoAccept` op.
    pub fn is_auto_accept_verify_failed(&self, sender_id: &Identifier, proof: &[u8]) -> bool {
        self.dashpay
            .auto_accept_verify_failed
            .contains(&Self::auto_accept_verify_failed_key(sender_id, proof))
    }

    /// Whether an inbound `request` from `sender_id` should be queued for the
    /// next signer-present auto-accept drain. The signerless sweep can only do
    /// cheap local checks here — the cryptographic verify runs in the drain:
    ///
    /// 1. Not already an established contact, and not a request through a key
    ///    exchange, which has a proof of its own.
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
        if self.dashpay.established_contacts.contains_key(sender_id)
            || request.came_through_key_exchange()
        {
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
    /// Removes the sender from `ignored_senders` AND rewinds the received high-water cursor to
    /// `None`. The rewind is load-bearing: while the sender was ignored, the recurring sweep kept
    /// advancing the cursor past their on-chain requests, so without resetting it the next sweep's
    /// incremental `$createdAt >` query would never re-fetch them and the un-ignored sender's
    /// request would never reappear. `None` forces one full re-fetch (safe — ingest is a fixpoint).
    pub fn unignore_sender(&mut self, sender_id: &Identifier) -> ContactChangeSet {
        let owner_id = self.id();
        let was_ignored = self.dashpay.ignored_senders.remove(sender_id);
        if !was_ignored {
            return ContactChangeSet::default();
        }
        self.dashpay.high_water_received_ms = None;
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

        if let Some(outgoing_request) = self.dashpay.sent_contact_requests.get(&sender_id).cloned()
        {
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
    /// Takes the decrypted [`ContactInfoPrivateData`] payload directly — the same struct the
    /// `contactInfo` codec produces — so callers don't explode it into positional args. This is the
    /// local half of `contactInfo`: callers route user edits AND decrypted on-platform
    /// `contactInfo` payloads through here so SwiftData mirrors either source. The wire field names
    /// (`alias_name` / `display_hidden`) map onto the domain names (`alias` / `is_hidden`) on the
    /// contact. `Ok(false)` = no-op (contact isn't established); `Ok(true)` = applied (or
    /// unchanged, skipping the persist). `Err` = the persist failed; the in-memory contact is left
    /// UNCHANGED (we persist before committing to memory), so a retry is not defeated by the
    /// unchanged-equality short-circuit above. The caller MUST surface it so the drain leaves the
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
            return Ok(true);
        }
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

    /// Apply a **rotation** contact request (receive side, DIP-15 §"sender rotated their
    /// addresses"): a request from a sender we already track, carrying a *different*
    /// `accountReference` than the tracked one. The new request supersedes the old —
    /// last-write-wins per pair; simultaneous multi-account relationships ride `accepted_accounts`
    /// later.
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
    /// No-op if the sender isn't tracked at all (callers route fresh requests through
    /// [`Self::add_incoming_contact_request`]). Persists the resulting changeset. Returns `true`
    /// when an established contact was re-keyed (the caller's signal to tear down the stale
    /// external account).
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
                updated.contact_account_label = None;
                updated.contact_shielded_address = None;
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

    /// Tracks `request`, which its sender wrote to this identity through a key exchange, with what
    /// it carries: the sender's account label and shielded address. It becomes a pending request,
    /// completes a contact when this identity already sent its sender one, or replaces the request
    /// tracked for its sender, unless that one is newer ([`predates`]). A request already tracked
    /// is brought up to date: a contact completed since it came takes its label and address.
    ///
    /// All of it is one changeset, stored before anything changes here: after an `Err` the
    /// identity still holds the request, label and address it held, and the next call stores them.
    ///
    /// The Core account built from a request it replaces stays, for the payments made from it: no
    /// payment uses it any more (`contact_external_account`).
    ///
    /// Returns whether `request` is newly tracked.
    pub(crate) fn track_request_through_key_exchange(
        &mut self,
        request: ContactRequest,
        account_label: Option<String>,
        shielded_address: Option<[u8; 43]>,
        persister: &WalletPersister,
    ) -> Result<bool, crate::changeset::PersistenceError> {
        let owner_id = self.id();
        let sender_id = request.sender_id;
        let tracked = self.dashpay.incoming_request(&sender_id);
        if self.is_sender_ignored(&sender_id)
            || tracked.is_some_and(|tracked| predates(&request, tracked))
        {
            return Ok(false);
        }
        let newly_tracked = tracked != Some(&request);

        let existing = self.dashpay.established_contacts.get(&sender_id);
        let contact = match (existing, self.dashpay.sent_contact_requests.get(&sender_id)) {
            (Some(existing), _) => {
                let mut contact = existing.clone();
                if newly_tracked {
                    contact.incoming_request = request.clone();
                    contact.payment_channel_broken = false;
                    contact.external_account_reference = None;
                }
                Some(contact)
            }
            (None, Some(sent)) => Some(EstablishedContact::new(
                sender_id,
                sent.clone(),
                request.clone(),
            )),
            (None, None) => None,
        }
        .map(|mut contact| {
            contact.contact_account_label = account_label;
            contact.contact_shielded_address = shielded_address;
            contact
        });
        let contact_changed = contact.as_ref() != existing;
        let address_changed = self.dashpay.private_shielded_address(&sender_id) != shielded_address;

        let mut cs = ContactChangeSet::default();
        match &contact {
            Some(contact) if contact_changed => {
                cs.established.insert(
                    SentContactRequestKey {
                        owner_id,
                        recipient_id: sender_id,
                    },
                    contact.clone(),
                );
            }
            None if newly_tracked => {
                cs.incoming_requests.insert(
                    ReceivedContactRequestKey {
                        owner_id,
                        sender_id,
                    },
                    ContactRequestEntry {
                        request: request.clone(),
                    },
                );
            }
            _ => {}
        }
        if address_changed && persister.persists_private_contact_scan_state() {
            let key = (owner_id, sender_id);
            match shielded_address {
                Some(address) => {
                    cs.private_shielded_addresses.insert(key, address);
                }
                None => {
                    cs.removed_private_shielded_addresses.insert(key);
                }
            }
        }
        if cs != ContactChangeSet::default() {
            persister.store(cs.into())?;
        }

        match contact {
            Some(contact) => {
                self.dashpay.sent_contact_requests.remove(&sender_id);
                self.dashpay.incoming_contact_requests.remove(&sender_id);
                self.dashpay.established_contacts.insert(sender_id, contact);
            }
            None => {
                self.dashpay
                    .incoming_contact_requests
                    .insert(sender_id, request);
            }
        }
        match shielded_address {
            Some(address) => self.apply_private_shielded_address(sender_id, address),
            None => self.apply_removed_private_shielded_address(&sender_id),
        }
        Ok(newly_tracked)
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

        let contact = EstablishedContact::new(*sender_id, outgoing_request, incoming_request);

        self.dashpay
            .established_contacts
            .insert(*sender_id, contact.clone());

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

/// Advance a high-water cursor to the max `$createdAt` fetched this sweep, never below its current
/// value. `max_fetched` is the max over docs *seen* (including ones ingest later collapses or skips
/// — the cursor records fetch-completeness, not ingest-success), `None` when nothing was fetched (a
/// zero-doc sweep leaves the cursor unchanged).
fn advance_high_water(current: Option<u64>, max_fetched: Option<u64>) -> Option<u64> {
    match (current, max_fetched) {
        (Some(c), Some(m)) => Some(c.max(m)), // never move backward
        (None, m) => m,                       // first sweep: adopt what was fetched
        (current, None) => current,           // zero-doc sweep: leave unchanged
    }
}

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
    /// Compare-and-advance the received-direction sync cursor to `max_fetched` (never below its
    /// current value), ONLY if the cursor still holds `snapshot` — the value read at sweep start. A
    /// mid-sweep [`Self::unignore_sender`] rewind (reset to `None`) must not be clobbered by a
    /// stale sweep max, or the un-ignored sender stays invisible until a cold restart.
    pub fn advance_high_water_received(&mut self, snapshot: Option<u64>, max_fetched: Option<u64>) {
        self.dashpay.high_water_received_ms =
            advance_if_unchanged(self.dashpay.high_water_received_ms, snapshot, max_fetched);
    }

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

    /// Rewind this identity's read of DashPay's private contact request store to `position` when it
    /// is past it, as [`Self::rewind_private_store_read`] rewinds it to 0: the read is no longer to
    /// the end, and the height it rested on becomes the floor a read since must reach. Returns
    /// whether it moved. A restoration rewinds to the position a journal record kept, so a private
    /// payment whose request the identity does not track has its entry read again.
    #[cfg(feature = "shielded")]
    pub(crate) fn rewind_private_store_read_to(&mut self, position: u64) -> bool {
        if self.dashpay.private_contact_requests_position <= position {
            return false;
        }
        self.rewind_private_store_read();
        self.dashpay.private_contact_requests_position = position;
        true
    }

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

    /// Advance the private contact request cursor to `next_position` once every entry before it was
    /// read and what it held for this identity ingested. Never moves it back, and leaves it where a
    /// concurrent [`Self::unignore_sender`] rewound it from `snapshot`.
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

    /// Restore the position of DashPay's private contact request store this identity reads from
    /// next, as a backend persisted it (`ContactChangeSet::private_contact_requests_positions`):
    /// the loader's replay, for a backend attesting
    /// [`PRIVATE_CONTACT_REQUEST_SCAN_STATE`](crate::changeset::PersistenceCapabilities::PRIVATE_CONTACT_REQUEST_SCAN_STATE).
    pub fn apply_private_contact_requests_position(
        &mut self,
        position: PrivateContactRequestsPosition,
    ) {
        self.dashpay.private_contact_requests_position = position.position;
        self.dashpay.private_scan_keys = Some(position.key_fingerprint);
        self.dashpay.private_payments_unrestored = position.private_payments_unresolved;
    }

    pub(crate) fn hold_for_retained_private_payment_marker(&mut self) {
        self.dashpay.private_payments_unrestored = true;
    }

    #[cfg(feature = "shielded")]
    pub(crate) fn note_private_payments_restored(&mut self) -> bool {
        std::mem::take(&mut self.dashpay.private_payments_unrestored)
    }

    /// The fingerprint of the keys a private sync scans DashPay's private contact request store
    /// with for this identity: SHA-256 over its HD index and each `ECDSA_SECP256K1` `ENCRYPTION` or
    /// `DECRYPTION` key, by id, purpose and data, in key id order.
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

    /// Tie the private read position and the read-to-the-end flag to the identity's scanning keys:
    /// when the keys no longer match the ones they hold for, entries to or from a key added since
    /// were never opened, so both are rewound to read the store again from 0. Returns the position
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

    pub(crate) fn forget_private_contact_scan_state(&mut self) {
        self.dashpay.private_contact_requests_position = 0;
        self.dashpay.private_scan_keys = None;
        self.dashpay.private_shielded_addresses.clear();
    }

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
            || self.dashpay.key_exchange_request_pending(&recipient)
        {
            return None;
        }
        Some(self.insert_private_reply(recipient, None))
    }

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

    pub(crate) fn release_public_contact_request(
        &mut self,
        recipient: &Identifier,
        attempt: u64,
    ) -> bool {
        if self.dashpay.public_contact_request_claims.get(recipient) != Some(&attempt) {
            return false;
        }
        self.dashpay.public_contact_request_claims.remove(recipient);
        true
    }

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

    /// Drop the reservation `attempt` holds on `recipient`: its request was never paid for, or its
    /// payment definitely failed. Nothing when another attempt holds the recipient by now.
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

    pub(crate) fn mark_sent_sweep_completed(&mut self) {
        self.dashpay.sent_sweep_completed = true;
    }

    /// [`Self::mark_sent_sweep_completed`] for downstream storage tests (via
    /// `test-utils`) that seed contacts without running a DashPay sync, so
    /// `reconcile_dashpay_rescan` stops deferring them as a sync would.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn mark_sent_sweep_completed_for_test(&mut self) {
        self.mark_sent_sweep_completed();
    }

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
    /// Promote a contact to established during apply, also dropping any matching pending requests
    /// per the [`ContactChangeSet`](crate::changeset::ContactChangeSet) auto-establishment
    /// contract: when `established` is populated for `(owner, contact)`, the apply path MUST drop
    /// the matching entries from both `sent_contact_requests` and `incoming_contact_requests`. (On
    /// cold-load paths that emit at most one of {established, sent, incoming} per contact into
    /// fresh maps, the removes are no-ops.)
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

    pub(crate) fn apply_removed_sent(&mut self, recipient_id: &Identifier) {
        self.dashpay.sent_contact_requests.remove(recipient_id);
    }

    pub(crate) fn apply_removed_incoming(&mut self, sender_id: &Identifier) {
        self.dashpay.incoming_contact_requests.remove(sender_id);
    }

    /// Reproduce a persisted ignore marker.
    pub fn apply_ignored_sender(&mut self, sender_id: Identifier) {
        self.dashpay.ignored_senders.insert(sender_id);
    }

    pub(crate) fn apply_unignored_sender(&mut self, sender_id: &Identifier) {
        self.dashpay.ignored_senders.remove(sender_id);
    }
}

#[cfg(test)]
mod tests;
