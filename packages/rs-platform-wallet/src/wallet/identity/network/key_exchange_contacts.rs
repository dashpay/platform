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
//!   that came as (`freshness`).
//! - It carries no extended public key, and its Core addresses
//!   (`PrivateContactRequestV2::address_roots`) cannot be paid until Core has the output type: a
//!   Core payment to its sender is refused, also where the wallet holds the account of the request
//!   it replaced.
//! - The label and the shielded address it carries are kept with it, in the one changeset that
//!   tracks it (`ManagedIdentity::track_request_through_key_exchange`).
//!
//! A request in the identity's own direction is one it sent only when the wallet can tell so
//! (`provisional_is_own_request`): the counterparty holds the exchange's secret too, and can write
//! in either direction ([`StoredPrivateContactRequestV2::is_outgoing`]). So a wallet restored from
//! its seed finds what it sent. While it cannot tell, or has not read all of a contact's requests,
//! nothing is tracked as sent to that contact, and a later read does.
//!
//! The latest of the requests it sent is the one whose first entry was appended last. A contact can
//! append a request it was given again, so a later entry of one says nothing, and neither does the
//! account reference, which is the sender's own.

use std::collections::{BTreeMap, BTreeSet};

use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::prelude::Identifier;

use super::contact_requests::printable_account_label;
use super::private_contact_requests_v2::requests_read_with;
use super::provisional_contact_request_rules::{provisional_is_own_request, OwnRequestKeys};
use super::{ContactCryptoProvider, IdentityWallet, KeyExchangeCryptoProvider};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::{
    BookIncarnation, KeyExchangeBook, ManagedIdentity, PrivateContactRequestV2Contents,
    StoredPrivateContactRequestV2,
};

/// What the kept requests of the wallet's identities changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct KeyExchangeContacts {
    /// The requests newly tracked, or tracked in place of an older one.
    pub(super) requests: Vec<ContactRequest>,
    /// The identities with a request the host did not store: the next sync takes it again.
    pub(super) unpersisted_identities: Vec<Identifier>,
    /// The identities no longer held with the book their requests came from: nothing was tracked
    /// for them.
    pub(super) identities_replaced: Vec<Identifier>,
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
    /// The latest request it sent to each contact.
    sent: Vec<ContactRequest>,
    /// The contacts with a request in its direction the wallet cannot tell for its own or not.
    not_told: BTreeSet<Identifier>,
}

/// A request in an identity's own direction, and the contact it is to.
struct OutgoingRequest {
    contact_id: Identifier,
    stored: StoredPrivateContactRequestV2,
    request: PrivateContactRequestV2,
}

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
        let appended = |stored: &StoredPrivateContactRequestV2| {
            (stored.block_height, stored.bucket, stored.position)
        };
        if newest
            .get(&stored.writer_id)
            .is_none_or(|(kept, _)| appended(stored) > appended(kept))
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

/// The requests `managed`'s book keeps in its own direction, in the order they were appended (as
/// [`newest_received`] orders them), up to the block this process has read all of the contact's to:
/// past it, an entry a contact repeated could be taken for the first.
fn outgoing_in_order(
    managed: &ManagedIdentity,
) -> Result<Vec<OutgoingRequest>, PlatformWalletError> {
    let owner_id = managed.id();
    let book = managed.key_exchanges();
    let mut outgoing = Vec::new();
    for stored in book.private_contact_requests_v2().values() {
        let PrivateContactRequestV2Contents::Request(request) = &stored.contents else {
            continue;
        };
        let Some(exchange) = book
            .exchange(&stored.initiator_id, &stored.exchange_id)
            .filter(|_| stored.is_outgoing(&owner_id))
        else {
            continue;
        };
        let contact_id = exchange.counterparty(&owner_id);
        if requests_read_with(managed, &contact_id)? >= Some(stored.block_height) {
            outgoing.push(OutgoingRequest {
                contact_id,
                stored: stored.clone(),
                request: request.clone(),
            });
        }
    }
    outgoing.sort_by_key(|OutgoingRequest { stored, .. }| {
        (stored.block_height, stored.bucket, stored.position)
    });
    Ok(outgoing)
}

/// The latest of `outgoing`, in the order they were appended, that `owner_id` sent to each contact.
fn latest_sent(
    owner_id: Identifier,
    keys: &OwnRequestKeys,
    outgoing: &[OutgoingRequest],
) -> Vec<ContactRequest> {
    let mut references = BTreeSet::new();
    let mut latest = BTreeMap::new();
    for OutgoingRequest {
        contact_id,
        stored,
        request,
    } in outgoing
    {
        if provisional_is_own_request(keys, &owner_id, contact_id, stored, request)
            && references.insert((*contact_id, request.account_reference))
        {
            latest.insert(
                *contact_id,
                ContactRequest::new(
                    owner_id,
                    *contact_id,
                    0,
                    0,
                    request.account_reference,
                    Vec::new(),
                    0,
                    stored.block_time_ms,
                ),
            );
        }
    }
    latest.into_values().collect()
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Tracks the newest request each counterparty wrote to each of the wallet's identities, and
    /// the latest each identity sent (see the module's rules). Reads the identities' books only,
    /// and changes nothing where they hold nothing new.
    pub(super) async fn track_requests_through_key_exchanges<C>(
        &self,
        crypto: &C,
    ) -> Result<KeyExchangeContacts, PlatformWalletError>
    where
        C: KeyExchangeCryptoProvider + ContactCryptoProvider + Sync,
    {
        let requests = self.requests_through_key_exchanges(crypto).await?;
        self.track_requests(requests).await
    }

    /// The requests of each of the wallet's identities to track, as their books hold them now,
    /// without the wallet's own shielded addresses in those received.
    async fn requests_through_key_exchanges<C>(
        &self,
        crypto: &C,
    ) -> Result<Vec<RequestsOfIdentity>, PlatformWalletError>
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
                        not_told: BTreeSet::new(),
                    };
                    Ok((
                        requests,
                        managed.identity_index,
                        outgoing_in_order(managed)?,
                    ))
                })
                .collect::<Result<Vec<_>, PlatformWalletError>>()?
        };
        // Without the lock: the keys wait on another
        let mut identities = Vec::with_capacity(books.len());
        for (mut requests, identity_index, outgoing) in books {
            if let Some(identity_index) = identity_index.filter(|_| !outgoing.is_empty()) {
                match OwnRequestKeys::of(self, identity_index, crypto).await {
                    Some(keys) => {
                        requests.sent = latest_sent(requests.owner_id, &keys, &outgoing);
                    }
                    None => {
                        requests.not_told =
                            outgoing.iter().map(|request| request.contact_id).collect();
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

        Ok(identities)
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
        for RequestsOfIdentity {
            owner_id,
            book,
            received,
            sent,
            not_told,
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
            managed
                .key_exchange_requests_read_mut()
                .set_not_told(not_told);
            // Before the received ones, which bring a contact these complete up to date
            for record in sent {
                let contact = record.recipient_id;
                if let Err(error) = managed.track_sent_contact_request(record, &self.persister) {
                    tracing::error!(owner = %owner_id, %contact, %error,
                        "a contact request sent through a key exchange not stored; the next sync \
                         stores it");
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
                        if contacts.unpersisted_identities.last() != Some(&owner_id) {
                            contacts.unpersisted_identities.push(owner_id);
                        }
                    }
                }
            }
        }
        Ok(contacts)
    }
}

#[cfg(test)]
#[path = "key_exchange_contacts_tests.rs"]
mod tests;
