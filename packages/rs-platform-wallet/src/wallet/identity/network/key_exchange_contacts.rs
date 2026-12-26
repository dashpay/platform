//! Turning the private contact requests a wallet reads through key exchanges
//! (`privateContactRequestV2`, protocol version 16) into contact requests and contacts, as the
//! wallet keeps those of DashPay's older request types.
//!
//! The reader (`private_contact_requests_v2`) keeps every request it opens in the identity's
//! book. This takes the newest one of each counterparty from there, so it does the same work
//! whether the requests were read just now, before a restart, or while their sender was ignored:
//!
//! - It is a pending request, or completes a contact when the identity already sent its sender a
//!   request.
//! - From a sender the wallet tracks a request of already, it replaces that one, whichever type
//!   that came as (`freshness`). One the identity sent replaces its older one only once the Core
//!   account that one gave the contact a key of is on file.
//! - It carries no extended public key, and its Core addresses
//!   (`PrivateContactRequestV2::address_roots`) cannot be paid until Core has the output type: a
//!   Core payment to its sender is refused, also where the wallet holds the account of the request
//!   it replaced.
//! - The label and the shielded address it carries are kept with it, in the one changeset that
//!   tracks it (`ManagedIdentity::track_request_through_key_exchange`).
//!
//! A request in the identity's own direction is one it sent only when its entry carries the salt the
//! identity's keys give for it ([`StoredPrivateContactRequestV2::is_written_with`]): the
//! counterparty holds the exchange's secret too, and can write in either direction. Any other is
//! ignored: it is no sent request, no reply that completes a contact, and no rotation. So a wallet
//! restored from its seed finds what it sent, and only that.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::prelude::Identifier;
use platform_encryption::ContactRequestV2Keys;

use super::contact_requests::printable_account_label;
use super::contacts::has_receiving_account;
use super::{ContactCryptoProvider, IdentityWallet, KeyExchangeCryptoProvider};
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::PlatformWalletChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::{
    BookIncarnation, KeyExchangeBook, ManagedIdentity, PrivateContactRequestV2Contents,
    StoredPrivateContactRequestV2,
};
#[cfg(feature = "shielded")]
use crate::wallet::shielded::store::ContactRequestPair;

/// What the kept requests of the wallet's identities changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct KeyExchangeContacts {
    /// The requests newly tracked, or tracked in place of an older one.
    pub(super) requests: Vec<ContactRequest>,
    /// The identities with a request the host did not store, or not the Core account the older
    /// request it replaces needs: the next sync takes it again.
    pub(super) unpersisted_identities: Vec<Identifier>,
    /// The identities no longer held with the book their requests came from: nothing was tracked
    /// for them.
    pub(super) identities_replaced: Vec<Identifier>,
    /// Whether a rotation is left untracked until the wallet is bound to its shielded store, which
    /// notes it.
    #[cfg(feature = "shielded")]
    pub(super) waits_for_shielded_store: bool,
}

/// A request written to one of the wallet's identities, as a contact request, and what it
/// carries that a [`ContactRequest`] does not hold in the clear.
struct ReceivedRequest {
    record: ContactRequest,
    account_label: Option<String>,
    shielded_address: Option<[u8; 43]>,
}

/// The newest requests one of the wallet's identities received and sent, and the book they come
/// from.
pub(super) struct RequestsOfIdentity {
    owner_id: Identifier,
    book: BookIncarnation,
    received: Vec<ReceivedRequest>,
    /// The newest request it sent to each contact.
    sent: Vec<ContactRequest>,
    /// Every request its book kept then, which tracking these deals with
    /// (`KeyExchangeRequestsRead::deal_with`).
    entries: Vec<KeptEntry>,
    /// Whether the signer gave the keys to tell those it sent by, where there are any to tell.
    sent_told: bool,
    /// The contacts with one that is not tracked this time.
    not_tracked: BTreeSet<Identifier>,
}

struct KeptEntry {
    contact: Identifier,
    in_own_direction: bool,
    hash: [u8; 32],
}

/// The rotations [`IdentityWallet::note_rotations`] left out.
#[cfg(feature = "shielded")]
#[derive(Default)]
struct NotNoted {
    /// The wallet is not bound to its shielded store.
    no_store: bool,
    /// The identities with one the store did not take.
    failed: Vec<Identifier>,
}

#[cfg(feature = "shielded")]
fn leave_out(requests: &mut [RequestsOfIdentity], left: &ContactRequest) {
    for of in requests
        .iter_mut()
        .filter(|of| of.owner_id == left.sender_id)
    {
        of.sent
            .retain(|sent| sent.recipient_id != left.recipient_id);
        of.not_tracked.insert(left.recipient_id);
    }
}

/// The two identities of `request`, as the shielded store takes them.
#[cfg(feature = "shielded")]
pub(super) fn pair_of(request: &ContactRequest) -> ContactRequestPair {
    ContactRequestPair {
        sender: request.sender_id.to_buffer(),
        recipient: request.recipient_id.to_buffer(),
    }
}

/// An entry in an identity's own direction, and the contact it is to.
type OutgoingRequest = (Identifier, StoredPrivateContactRequestV2);

/// `request`, which `owner_id` received as `stored`, as a contact request. It has no encrypted
/// field and names no identity key ([`ContactRequest::came_through_key_exchange`]).
fn received_record(
    owner_id: Identifier,
    stored: &StoredPrivateContactRequestV2,
    request: &PrivateContactRequestV2,
) -> ContactRequest {
    ContactRequest::new(
        stored.writer_id,
        owner_id,
        0,
        0,
        request.account_reference,
        Vec::new(),
        0,
        stored.block_time_ms,
    )
}

/// The newest request each counterparty wrote to `owner_id`, of those `book` keeps: the one
/// appended last. An entry that is not a request does not count.
///
/// Requests of one counterparty lie in two buckets when each party wrote the other an exchange.
/// The chain does not order the entries of one block across buckets, so there the bucket decides,
/// the same way on every read; within a bucket the position does. This agrees with `predates`,
/// which has only the blocks' times: Tenderdash makes every block later than the one before it.
fn newest_received(owner_id: Identifier, book: &KeyExchangeBook) -> Vec<ReceivedRequest> {
    let mut newest: BTreeMap<
        Identifier,
        (&StoredPrivateContactRequestV2, &PrivateContactRequestV2),
    > = BTreeMap::new();
    for stored in book.private_contact_requests_v2().values() {
        let PrivateContactRequestV2Contents::Request(request) = &stored.contents else {
            continue;
        };
        if stored.is_outgoing(&owner_id) {
            continue;
        }
        if newest
            .get(&stored.writer_id)
            .is_none_or(|(kept, _)| stored.appended() > kept.appended())
        {
            newest.insert(stored.writer_id, (stored, request));
        }
    }
    newest
        .into_values()
        .map(|(stored, request)| ReceivedRequest {
            record: received_record(owner_id, stored, request),
            account_label: request
                .account_label
                .as_deref()
                .and_then(printable_account_label),
            shielded_address: request
                .shielded_address
                .and_then(|address| validated_shielded_address(&address)),
        })
        .collect()
}

fn kept_entries(owner_id: Identifier, book: &KeyExchangeBook) -> Vec<KeptEntry> {
    book.private_contact_requests_v2()
        .values()
        .filter_map(|stored| {
            let exchange = book.exchange(&stored.initiator_id, &stored.exchange_id)?;
            Some(KeptEntry {
                contact: exchange.counterparty(&owner_id),
                in_own_direction: stored.is_outgoing(&owner_id),
                hash: stored.entry_hash,
            })
        })
        .collect()
}

/// The requests `book` keeps in `owner_id`'s own direction, each with the contact it is to, in the
/// order they were appended ([`appended`]).
fn outgoing(owner_id: Identifier, book: &KeyExchangeBook) -> Vec<OutgoingRequest> {
    let mut outgoing: Vec<_> = book
        .private_contact_requests_v2()
        .values()
        .filter(|stored| stored.is_outgoing(&owner_id))
        .filter_map(|stored| {
            let exchange = book.exchange(&stored.initiator_id, &stored.exchange_id)?;
            Some((exchange.counterparty(&owner_id), stored.clone()))
        })
        .collect();
    outgoing.sort_by_key(|(_, stored)| stored.appended());
    outgoing
}

/// The newest request `owner_id`, whose `keys` these are, wrote to each contact, of `outgoing`.
/// What the contact wrote there is passed over.
fn newest_sent(
    owner_id: Identifier,
    keys: &ContactRequestV2Keys,
    outgoing: &[OutgoingRequest],
) -> Vec<ContactRequest> {
    let mut newest = BTreeMap::new();
    for (contact_id, stored) in outgoing {
        let PrivateContactRequestV2Contents::Request(request) = &stored.contents else {
            continue;
        };
        if stored.is_written_with(keys) {
            let sent = ContactRequest::new(
                owner_id,
                *contact_id,
                0,
                0,
                request.account_reference,
                Vec::new(),
                0,
                stored.block_time_ms,
            );
            newest.insert(*contact_id, sent);
        }
    }
    newest.into_values().collect()
}

/// Whether the request `managed` tracks as sent to `contact` is one of DashPay's older types, which
/// gave the contact a key of a Core account.
fn tracks_older_request_to(managed: &ManagedIdentity, contact: &Identifier) -> bool {
    managed
        .dashpay()
        .outgoing_request(contact)
        .is_some_and(|request| !request.came_through_key_exchange())
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Tracks the newest request each counterparty wrote to each of the wallet's identities, and
    /// the newest each identity sent (see the module's rules). Reads the identities' books only,
    /// and changes nothing where they hold nothing new. When the signer does not give the keys an
    /// identity knows its own requests by, the ones received are tracked all the same, and its error
    /// is returned.
    pub(super) async fn track_requests_through_key_exchanges<C>(
        &self,
        crypto: &C,
    ) -> Result<KeyExchangeContacts, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let (requests, own_told) = self.requests_through_key_exchanges(crypto).await?;
        let replacing = self.older_requests_replaced_by(&requests).await?;
        self.dashpay()
            .build_receiving_accounts(replacing, crypto)
            .await;
        #[cfg(feature = "shielded")]
        let mut requests = requests;
        #[cfg(feature = "shielded")]
        let not_noted = self.note_rotations(&mut requests).await?;
        #[cfg_attr(not(feature = "shielded"), allow(unused_mut))]
        let mut contacts = self.track_requests(requests).await?;
        #[cfg(feature = "shielded")]
        {
            contacts.waits_for_shielded_store = not_noted.no_store;
            for owner_id in not_noted.failed {
                if !contacts.unpersisted_identities.contains(&owner_id) {
                    contacts.unpersisted_identities.push(owner_id);
                }
            }
        }
        own_told.map(|()| contacts)
    }

    /// The identities and contacts of `requests` whose tracked request of an older type one the
    /// identity sent through a key exchange is about to replace.
    async fn older_requests_replaced_by(
        &self,
        requests: &[RequestsOfIdentity],
    ) -> Result<Vec<(Identifier, Identifier)>, PlatformWalletError> {
        let info = self.core.ledger().read().await?;
        let sent = requests
            .iter()
            .flat_map(|identity| &identity.sent)
            .map(|record| (record.sender_id, record.recipient_id));
        Ok(sent
            .filter(|(owner_id, contact)| {
                info.identity_manager
                    .wallet_identity(&self.core.wallet_id, owner_id)
                    .is_some_and(|managed| tracks_older_request_to(managed, contact))
            })
            .collect())
    }

    /// The requests of each of the wallet's identities to track, as their books hold them now,
    /// without the wallet's own shielded addresses in those received, and whether the signer gave
    /// every key to tell the requests they sent by. Where it did not, none is given as sent.
    async fn requests_through_key_exchanges<C>(
        &self,
        crypto: &C,
    ) -> Result<(Vec<RequestsOfIdentity>, Result<(), PlatformWalletError>), PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let books = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .wallet_managed_identities(&self.core.wallet_id)
                .map(|managed| {
                    let owner_id = managed.id();
                    let book = managed.key_exchanges();
                    let requests = RequestsOfIdentity {
                        owner_id,
                        book: book.incarnation().clone(),
                        received: newest_received(owner_id, book),
                        sent: Vec::new(),
                        entries: kept_entries(owner_id, book),
                        sent_told: true,
                        not_tracked: BTreeSet::new(),
                    };
                    (requests, managed.identity_index, outgoing(owner_id, book))
                })
                .collect::<Vec<_>>()
        };
        // Without the lock: the signer may wait for the device to be unlocked
        let mut identities = Vec::with_capacity(books.len());
        let mut own_told = Ok(());
        for (mut requests, identity_index, outgoing) in books {
            if let Some(identity_index) = identity_index.filter(|_| !outgoing.is_empty()) {
                match crypto.contact_request_v2_keys(identity_index).await {
                    Ok(keys) => {
                        requests.sent = newest_sent(requests.owner_id, &keys, &outgoing);
                    }
                    Err(error) => {
                        requests.sent_told = false;
                        own_told = Err(error);
                    }
                }
            }
            identities.push(requests);
        }
        // Before the write lock: telling the wallet's own addresses waits on its viewing keys
        for request in identities
            .iter_mut()
            .flat_map(|identity| &mut identity.received)
        {
            if let Some(address) = request.shielded_address {
                if self.dashpay().is_own_shielded_address(&address).await {
                    request.shielded_address = None;
                }
            }
        }

        Ok((identities, own_told))
    }

    /// Notes in the shielded store each rotation among `requests` that is about to be tracked, as one
    /// no call has given to its caller. One that is not noted is taken from `requests`: tracked
    /// without a note, a restart would forget that the user was not told of it, and the next rotation
    /// they ask for would be paid for. Left untracked, it is open, so no call pays, and the next read
    /// finds it again.
    #[cfg(feature = "shielded")]
    async fn note_rotations(
        &self,
        requests: &mut [RequestsOfIdentity],
    ) -> Result<NotNoted, PlatformWalletError> {
        // A removal waits for this, or is over, and the ledger refuses then: nothing is noted for a
        // wallet that is gone
        let _lifecycle = self.core.generation_payment_guard().await;
        let mut rotations = Vec::new();
        {
            let info = self.core.ledger().read().await?;
            for of in requests.iter() {
                if let Some(managed) = info.identity_manager.managed_identity(&of.owner_id) {
                    let dashpay = managed.dashpay();
                    let found = of.sent.iter().filter(|sent| dashpay.is_rotation(sent));
                    rotations.extend(found.cloned());
                }
            }
        }
        let mut not_noted = NotNoted::default();
        if rotations.is_empty() {
            return Ok(not_noted);
        }
        // Without the ledger's lock: a scan may hold the store for a while
        let store = self.persister.shielded_store();
        let store = match &store {
            Some(store) => Some(store.read().await),
            None => None,
        };
        for rotation in rotations {
            let (owner_id, contact) = (rotation.sender_id, rotation.recipient_id);
            let noted = match &store {
                Some(store) => store.note_untold_rotation(
                    self.core.wallet_id,
                    &pair_of(&rotation),
                    rotation.account_reference,
                ),
                None => {
                    not_noted.no_store = true;
                    tracing::debug!(owner = %owner_id, %contact,
                        "a rotation is tracked once the wallet is bound to its shielded store");
                    leave_out(requests, &rotation);
                    continue;
                }
            };
            if let Err(error) = noted {
                tracing::error!(%error,
                    "a rotation the user was not told of not noted; the next sync notes it");
                tracing::debug!(owner = %owner_id, %contact, "the rotation not noted");
                leave_out(requests, &rotation);
                if !not_noted.failed.contains(&owner_id) {
                    not_noted.failed.push(owner_id);
                }
            }
        }
        Ok(not_noted)
    }

    /// Tracks what [`Self::requests_through_key_exchanges`] gave, for the identities the
    /// wallet still holds with the book it came from: one removed and loaded again since has a new
    /// book, which tracks a request once it has read it.
    async fn track_requests(
        &self,
        identities: Vec<RequestsOfIdentity>,
    ) -> Result<KeyExchangeContacts, PlatformWalletError> {
        let mut contacts = KeyExchangeContacts::default();
        let mut info = self.core.ledger().write().await?;
        let info = &mut *info;
        for RequestsOfIdentity {
            owner_id,
            book,
            received,
            sent,
            entries,
            sent_told,
            mut not_tracked,
        } in identities
        {
            if !info.identity_manager.holds_key_exchange_book(
                &self.core.wallet_id,
                &owner_id,
                &book,
            ) {
                contacts.identities_replaced.push(owner_id);
                continue;
            }
            let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, &owner_id)
            else {
                continue;
            };
            // Before the received ones, which bring a contact these complete up to date
            for record in sent {
                let contact = record.recipient_id;
                // What the older request gave the contact is known from that request alone
                if tracks_older_request_to(managed, &contact)
                    && !has_receiving_account(&info.core_wallet, &owner_id, &contact)
                {
                    not_tracked.insert(contact);
                    if contacts.unpersisted_identities.last() != Some(&owner_id) {
                        contacts.unpersisted_identities.push(owner_id);
                    }
                    continue;
                }
                if let Err(error) = managed.track_sent_contact_request(record, &self.persister) {
                    tracing::error!(%error,
                        "a contact request sent through a key exchange not stored; the next sync \
                         stores it");
                    tracing::debug!(owner = %owner_id, %contact, "the sent request not stored");
                    not_tracked.insert(contact);
                    if contacts.unpersisted_identities.last() != Some(&owner_id) {
                        contacts.unpersisted_identities.push(owner_id);
                    }
                }
            }
            managed.settle_key_exchange_requests();
            for ReceivedRequest {
                record,
                account_label,
                shielded_address,
            } in received
            {
                match managed.track_request_through_key_exchange(
                    record.clone(),
                    account_label,
                    shielded_address,
                    &self.persister,
                ) {
                    Ok(true) => contacts.requests.push(record),
                    Ok(false) => {}
                    Err(error) => {
                        tracing::error!(owner = %owner_id, contact = %record.sender_id, %error,
                            "a contact request through a key exchange not stored; the next sync \
                             stores it");
                        not_tracked.insert(record.sender_id);
                        if contacts.unpersisted_identities.last() != Some(&owner_id) {
                            contacts.unpersisted_identities.push(owner_id);
                        }
                    }
                }
            }
            let read = managed.key_exchange_requests_read_mut();
            for entry in entries {
                if not_tracked.contains(&entry.contact) {
                    read.reopen(&entry.hash);
                } else if sent_told || !entry.in_own_direction {
                    // It is tracked, or a later one of the same two is, or the identity did not write
                    // it, or it is no request
                    read.deal_with(entry.hash);
                }
            }
            let not_needed = managed.drop_receiving_steps_not_needed();
            if !not_needed.is_empty() {
                let cleared = PlatformWalletChangeSet {
                    pending_contact_crypto_cleared: not_needed,
                    ..Default::default()
                };
                // The queue dropped them already
                if let Err(error) = self.persister.store_or_owe(cleared) {
                    tracing::warn!(owner = %owner_id, %error,
                        "account steps a contact no longer needs not cleared from the store yet");
                }
            }
        }
        Ok(contacts)
    }
}

#[cfg(test)]
#[path = "key_exchange_contacts_tests.rs"]
mod tests;
