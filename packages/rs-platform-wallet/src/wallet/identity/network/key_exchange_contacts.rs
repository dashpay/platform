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
//! - It carries no extended public key, so the wallet has no Core account to pay the contact
//!   from: one built from the request it replaces is dropped. Its Core addresses
//!   (`PrivateContactRequestV2::address_roots`) cannot be paid until Core has the output type.
//!   Its shielded address is kept as that of a version 1 private request is
//!   ([`ManagedIdentity::note_private_shielded_address`]).
//!
//! Only requests written to the identity are taken. One in the identity's own direction is not
//! proof that the identity sent it: the counterparty holds the exchange's secret too, and can
//! write in either direction ([`StoredPrivateContactRequestV2::is_outgoing`]).

use std::collections::BTreeMap;

use dash_sdk::platform::dashpay::PrivateContactRequestV2;
use dpp::prelude::Identifier;

use super::contact_requests::{
    ingest_received_requests, printable_account_label, tear_down_stale_external_accounts,
};
use super::private_contact_requests::shielded_address_changeset;
use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, SentContactRequestKey};
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::{
    KeyExchangeBook, ManagedIdentity, PrivateContactRequestV2Contents,
    StoredPrivateContactRequestV2,
};
use crate::wallet::persister::WalletPersister;

/// What the kept requests of the wallet's identities changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct KeyExchangeContacts {
    /// The requests newly tracked, or tracked in place of an older one.
    pub(super) requests: Vec<ContactRequest>,
    /// The identities with a request the host did not store: the next sync takes it again.
    pub(super) unpersisted_identities: Vec<Identifier>,
}

/// A request written to one of the wallet's identities, as a contact request, and what it
/// carries that a [`ContactRequest`] does not hold in the clear.
struct ReceivedRequest {
    record: ContactRequest,
    account_label: Option<String>,
    shielded_address: Option<[u8; 43]>,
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
        let appended =
            |stored: &StoredPrivateContactRequestV2| (stored.block_height, stored.position);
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

/// Keeps the account label of each of `received` with its contact, once established. Returns
/// whether every one that changed was stored.
fn store_account_labels(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    owner_id: Identifier,
    received: &[ReceivedRequest],
) -> bool {
    let mut stored = true;
    for request in received {
        let contact_id = request.record.sender_id;
        let Some(contact) = managed.established_contact_mut(&contact_id) else {
            continue;
        };
        if contact.incoming_request != request.record
            || contact.contact_account_label == request.account_label
        {
            continue;
        }
        let mut updated = contact.clone();
        updated.contact_account_label = request.account_label.clone();
        let mut changeset = ContactChangeSet::default();
        changeset.established.insert(
            SentContactRequestKey {
                owner_id,
                recipient_id: contact_id,
            },
            updated.clone(),
        );
        match persister.store(changeset.into()) {
            Ok(()) => *contact = updated,
            Err(error) => {
                tracing::error!(owner = %owner_id, contact = %contact_id, %error,
                    "a contact's account label not stored; the next sync stores it");
                stored = false;
            }
        }
    }
    stored
}

/// Keeps the shielded address of each of `received` that is the request tracked for its sender,
/// or drops the one an older request gave. Returns whether a change was stored; a backend that
/// does not keep them has none to store.
fn note_shielded_addresses(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    owner_id: Identifier,
    received: &[ReceivedRequest],
) -> bool {
    let mut changed = Vec::new();
    for ReceivedRequest {
        record,
        shielded_address,
        ..
    } in received
    {
        let before = managed
            .dashpay()
            .private_shielded_address(&record.sender_id);
        managed.note_private_shielded_address(record, *shielded_address);
        if managed
            .dashpay()
            .private_shielded_address(&record.sender_id)
            != before
        {
            changed.push((record.clone(), *shielded_address));
        }
    }
    if changed.is_empty() || !persister.persists_private_contact_scan_state() {
        return true;
    }
    let changeset = shielded_address_changeset(managed, owner_id, &changed);
    match persister.store(changeset.into()) {
        Ok(()) => true,
        Err(error) => {
            // Forgotten, so that the next sync finds it changed and stores it
            for (record, _) in &changed {
                managed.apply_removed_private_shielded_address(&record.sender_id);
            }
            tracing::error!(owner = %owner_id, %error,
                "contacts' shielded addresses not stored; the next sync stores them");
            false
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Tracks the newest request each counterparty wrote to each of the wallet's identities (see
    /// the module's rules). Reads the identities' books only, and changes nothing where they hold
    /// nothing new.
    pub(super) async fn track_requests_received_through_key_exchanges(
        &self,
    ) -> Result<KeyExchangeContacts, PlatformWalletError> {
        let mut received: Vec<(Identifier, Vec<ReceivedRequest>)> = {
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .wallet_managed_identities(&self.core.wallet_id)
                .map(|managed| {
                    let owner_id = managed.id();
                    (owner_id, newest_received(owner_id, managed.key_exchanges()))
                })
                .filter(|(_, received)| !received.is_empty())
                .collect()
        };
        // Before the write lock: telling the wallet's own addresses waits on its viewing keys
        for request in received.iter_mut().flat_map(|(_, received)| received) {
            if let Some(address) = request.shielded_address {
                if self.dashpay().is_own_shielded_address(&address).await {
                    request.shielded_address = None;
                }
            }
        }

        let mut contacts = KeyExchangeContacts::default();
        let mut state = self.core.ledger().write().await?;
        let (wallet, info) = state.wallet_mut_and_info_mut();
        for (owner_id, received) in &received {
            let Some(managed) = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, owner_id)
            else {
                continue;
            };
            let mut replaced = Vec::new();
            let ingested = ingest_received_requests(
                managed,
                &self.persister,
                *owner_id,
                received
                    .iter()
                    .map(|request| (request.record.sender_id, request.record.clone()))
                    .collect(),
                &mut replaced,
                &mut contacts.requests,
            );
            let labels = store_account_labels(managed, &self.persister, *owner_id, received);
            let addresses = note_shielded_addresses(managed, &self.persister, *owner_id, received);
            if !(ingested && labels && addresses) {
                contacts.unpersisted_identities.push(*owner_id);
            }
            tear_down_stale_external_accounts(wallet, info, owner_id, replaced);
        }
        Ok(contacts)
    }
}

#[cfg(test)]
#[path = "key_exchange_contacts_tests.rs"]
mod tests;
