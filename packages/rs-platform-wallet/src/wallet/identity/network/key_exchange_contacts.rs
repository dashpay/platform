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
//!   that came as (`freshness`): the older types take no new request once this one exists.
//! - It carries no extended public key, and its Core addresses
//!   (`PrivateContactRequestV2::address_roots`) cannot be paid until Core has the output type: a
//!   Core payment to its sender is refused, also where the wallet holds the account of the request
//!   it replaced.
//! - The label and the shielded address it carries are kept with it, in the one changeset that
//!   tracks it (`ManagedIdentity::track_request_through_key_exchange`).
//!
//! A request in the identity's own direction is taken as one it sent only when it carries the
//! shielded address the wallet derives for that contact and account reference
//! (`IdentityWallet::is_own_contact_address`): the counterparty holds the exchange's secret too,
//! and can write in either direction ([`StoredPrivateContactRequestV2::is_outgoing`]), but
//! cannot compute that address. So a wallet restored from its seed finds what it sent. While the
//! identity's shielded account is not bound nothing can be told, and a later read tells it.

use std::collections::BTreeMap;

use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::prelude::Identifier;

use super::contact_requests::printable_account_label;
use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::{
    BookIncarnation, KeyExchangeBook, PrivateContactRequestV2Contents,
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
pub(super) struct ReceivedByIdentity {
    owner_id: Identifier,
    book: BookIncarnation,
    received: Vec<ReceivedRequest>,
    /// The request with the highest account reference it sent to each contact.
    sent: Vec<ContactRequest>,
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

/// Every request `book` holds in `owner_id`'s own direction with a shielded address, as a contact
/// request `owner_id` sent and that address: the highest account reference first, and of one
/// reference the entry appended first. A contact can append an address it was given before again,
/// so neither the latest entry nor a later one of a reference says anything.
#[cfg(feature = "shielded")]
fn outgoing_by_reference(
    owner_id: Identifier,
    book: &KeyExchangeBook,
) -> Vec<(ContactRequest, [u8; 43])> {
    let mut outgoing: Vec<_> = book
        .private_contact_requests_v2()
        .values()
        .filter(|stored| stored.is_outgoing(&owner_id))
        .filter_map(|stored| {
            let PrivateContactRequestV2Contents::Request(request) = &stored.contents else {
                return None;
            };
            let recipient_id = book
                .exchange(&stored.initiator_id, &stored.exchange_id)?
                .counterparty(&owner_id);
            Some((stored, request, recipient_id, request.shielded_address?))
        })
        .collect();
    outgoing.sort_by_key(|(stored, request, ..)| {
        (
            std::cmp::Reverse(request.account_reference),
            stored.block_height,
            stored.bucket,
            stored.position,
        )
    });
    outgoing
        .into_iter()
        .map(|(stored, request, recipient_id, address)| {
            let record = ContactRequest::new(
                owner_id,
                recipient_id,
                0,
                0,
                request.account_reference,
                Vec::new(),
                0,
                stored.block_time_ms,
            );
            (record, address)
        })
        .collect()
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Tracks the newest request each counterparty wrote to each of the wallet's identities (see
    /// the module's rules). Reads the identities' books only, and changes nothing where they hold
    /// nothing new.
    pub(super) async fn track_requests_received_through_key_exchanges(
        &self,
    ) -> Result<KeyExchangeContacts, PlatformWalletError> {
        let received = self.requests_received_through_key_exchanges().await?;
        self.track_received(received).await
    }

    /// The newest request each counterparty wrote to each of the wallet's identities, as their
    /// books hold them now, without the wallet's own shielded addresses.
    async fn requests_received_through_key_exchanges(
        &self,
    ) -> Result<Vec<ReceivedByIdentity>, PlatformWalletError> {
        #[cfg(feature = "shielded")]
        let mut outgoing = Vec::new();
        let mut identities: Vec<ReceivedByIdentity> = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .wallet_managed_identities(&self.core.wallet_id)
                .map(|managed| {
                    let owner_id = managed.id();
                    let book = managed.key_exchanges();
                    #[cfg(feature = "shielded")]
                    if let Some(account) = managed.identity_index.and_then(|index| {
                        crate::wallet::shielded::shielded_identity_account_index(index).ok()
                    }) {
                        outgoing.push((account, outgoing_by_reference(owner_id, book)));
                    }
                    ReceivedByIdentity {
                        owner_id,
                        book: book.incarnation().clone(),
                        received: newest_received(owner_id, book),
                        sent: Vec::new(),
                    }
                })
                .collect()
        };
        #[cfg(feature = "shielded")]
        for (account, requests) in outgoing {
            let mut taken = std::collections::BTreeSet::new();
            for (record, address) in requests {
                let (owner_id, contact_id) = (record.sender_id, record.recipient_id);
                if !taken.contains(&contact_id)
                    && self
                        .is_own_contact_address(
                            &owner_id,
                            &contact_id,
                            record.account_reference,
                            account,
                            &address,
                        )
                        .await
                {
                    taken.insert(contact_id);
                    if let Some(identity) = identities
                        .iter_mut()
                        .find(|identity| identity.owner_id == owner_id)
                    {
                        identity.sent.push(record);
                    }
                }
            }
        }
        identities.retain(|identity| !identity.received.is_empty() || !identity.sent.is_empty());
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

    /// Tracks what [`Self::requests_received_through_key_exchanges`] gave, for the identities the
    /// wallet still holds with the book it came from: one removed and loaded again since has a new
    /// book, which tracks a request once it has read it.
    async fn track_received(
        &self,
        identities: Vec<ReceivedByIdentity>,
    ) -> Result<KeyExchangeContacts, PlatformWalletError> {
        let mut contacts = KeyExchangeContacts::default();
        let mut info = self.core.ledger().write().await?;
        for ReceivedByIdentity {
            owner_id,
            book,
            received,
            sent,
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
                if let Err(error) = managed.track_sent_contact_request(record, &self.persister) {
                    tracing::error!(owner = %owner_id, %contact, %error,
                        "a contact request sent through a key exchange not stored; the next sync \
                         stores it");
                    contacts.unpersisted_identities.push(owner_id);
                }
            }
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
