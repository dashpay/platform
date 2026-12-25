//! Which kind of DashPay contact request an identity sends to a contact, and what keeps one of
//! DashPay's older types from being sent after a request through a key exchange.

use dash_sdk::platform::key_exchange::{key_exchange_initiator_keys, key_exchange_recipient_keys};
use dash_sdk::platform::Fetch;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, KeyType};
use dpp::prelude::Identifier;

use super::contact_requests::{
    select_own_encryption_key, select_recipient_key_index, CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use super::key_admission::network_has_key_exchanges_at;
use super::new_identity_keys::network_protocol_version_now;
use super::private_contact_requests::PRIVATE_RECIPIENT_LOOKUP;
use super::private_contact_requests_v2::requests_read_with;
use super::provisional_contact_request_rules::{
    provisional_refuses_older_request, provisional_request_kind, RequestKind,
};
use super::IdentityWallet;
use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::ManagedIdentity;
use crate::WalletResult;

/// How an identity sends a contact request to a contact now
/// ([`IdentityWallet::contact_request_route`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactRequestRoute {
    /// With DashPay's older request types: a `contactRequest` document, or a private request.
    Classical,
    /// Through a key exchange, paid from shielded notes
    /// (`PlatformWallet::send_private_contact_request_v2`).
    KeyExchange,
    /// Not yet: the request has to go through a key exchange, and the identity lacks a key to
    /// sign one or to be answered with one. It adds its key exchange keys first
    /// ([`IdentityWallet::key_exchange_key_slot`]).
    KeyExchangeKeysMissing,
    /// Not yet: the contact holds no key a key exchange is written to, only the classical DashPay
    /// ones, which the identity lacks. It adds them first
    /// ([`IdentityWallet::classical_dashpay_key_slot`]).
    ClassicalKeysMissing,
}

/// Whether a key exchange between the two can exist: one of them holds, or held, a key that signs
/// one and the other a key one is written to. Keys are disabled, never removed.
fn may_share_a_key_exchange(one: &Identity, other: &Identity) -> bool {
    let held = |identity: &Identity, key_type: KeyType| {
        identity
            .public_keys()
            .values()
            .any(|key| key.key_type() == key_type)
    };
    let from_to = |initiator, recipient| {
        held(initiator, KeyType::ECDSA_P384) && held(recipient, KeyType::ML_KEM_768_ECDH_P384)
    };
    from_to(one, other) || from_to(other, one)
}

/// Whether this process has read every request through a key exchange between `managed` and
/// `contact`, and tells the ones `managed` sent from the contact's.
fn has_read_requests_with(managed: &ManagedIdentity, contact: &Identifier) -> WalletResult<bool> {
    Ok(requests_read_with(managed, contact)?.is_some()
        && managed
            .dashpay()
            .key_exchange_requests_read()
            .tells_own_requests_to(contact))
}

/// Refuses a request of DashPay's older types from `managed` to `recipient` where one through a key
/// exchange stands in its way: sent already, as the contact would pass over the older one
/// (`provisional_refuses_older_request`); paid for and not read back
/// ([`PlatformWalletError::PrivateContactRequestPending`]); or possibly sent, from another device or
/// before a restore, and not read yet ([`PlatformWalletError::PrivateContactStoreNotRead`]). A
/// `contactRequest` would besides publish a relationship that was private.
///
/// An older send cannot read those requests itself, as its signer has no secure store for the
/// exchanges' secrets. [`IdentityWallet::sync_private_contact_requests_v2`] does.
pub(super) fn refuse_older_request_behind_key_exchange(
    managed: &ManagedIdentity,
    recipient_identity: &Identity,
) -> WalletResult<()> {
    let recipient = &recipient_identity.id();
    let dashpay = managed.dashpay();
    let sent = dashpay
        .outgoing_request(recipient)
        .is_some_and(ContactRequest::came_through_key_exchange);
    if provisional_refuses_older_request(sent) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a contact request through a key exchange was sent to {recipient} already: send the \
             next one through a key exchange too, the contact would pass over an older type"
        )));
    }
    if dashpay.key_exchange_request_pending(recipient) {
        return Err(PlatformWalletError::PrivateContactRequestPending(
            *recipient,
        ));
    }
    if may_share_a_key_exchange(&managed.identity, recipient_identity)
        && !has_read_requests_with(managed, recipient)?
    {
        return Err(PlatformWalletError::PrivateContactStoreNotRead(
            managed.id(),
        ));
    }
    Ok(())
}

/// What the wallet tracks between an identity and a contact.
#[derive(Default)]
struct ThroughKeyExchange {
    /// A request through a key exchange was sent, or is paid for and not read back.
    sent: bool,
    received: bool,
    /// This process has read all of them ([`has_read_requests_with`]).
    read: bool,
}

impl IdentityWallet {
    /// How `identity_id`, an identity of this wallet, sends a contact request to `contact_id` now,
    /// or replies to one from it ([`ContactRequestRoute`]). Hosts choose what to offer from it, and
    /// hold no protocol version of their own.
    ///
    /// Which kind is preferred where both work is `provisional_request_kind`'s. The older types
    /// work when the network's DashPay contract takes new ones (read and proved on every call),
    /// the identity holds a key to encrypt one with and the contact a key to encrypt one to.
    /// Otherwise the request goes through a key exchange, where the network has those. A contact
    /// that holds no key for either is left to the send, which refuses with
    /// [`PlatformWalletError::KeyExchangeRecipientKeyMissing`].
    ///
    /// Without a `contact_id` the contact's side is not judged: ask again once it is known.
    ///
    /// The older types are not named before the wallet has read what the identity sent through key
    /// exchanges ([`PlatformWalletError::PrivateContactStoreNotRead`], as the older sends are
    /// refused): run [`Self::sync_private_contact_requests_v2`] and ask again. Every error is
    /// marked as made before anything was sent.
    pub async fn contact_request_route(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<ContactRequestRoute> {
        self.route_to(identity_id, contact_id)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    async fn route_to(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<ContactRequestRoute> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        if !network_has_key_exchanges_at(network_version)? {
            return Ok(ContactRequestRoute::Classical);
        }
        let identity = self.refresh_identity(identity_id, None).await?;
        let ThroughKeyExchange {
            sent,
            received,
            read,
        } = self
            .tracked_through_key_exchange(identity_id, contact_id)
            .await?;
        let holds_classical_key = select_own_encryption_key(&identity).is_ok();
        let older_open = match self
            .dashpay()
            .refuse_dashpay_type_closed_to_new_documents(CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
            .await
        {
            Ok(()) => true,
            Err(PlatformWalletError::DocumentTypeClosedToNewDocuments { .. }) => false,
            Err(error) => return Err(error),
        };
        // Read only where its keys decide
        let contact = match contact_id {
            Some(contact_id) if older_open && !sent && !received => {
                Some(self.contact_identity(contact_id).await?)
            }
            _ => None,
        };
        let takes_older = contact
            .as_ref()
            .is_none_or(|contact| select_recipient_key_index(contact).is_ok());

        let now = now_ms();
        let takes_exchange = contact
            .as_ref()
            .is_none_or(|contact| key_exchange_recipient_keys(contact, now).next().is_some());
        let holds_exchange_keys = key_exchange_recipient_keys(&identity, now).next().is_some()
            && !key_exchange_initiator_keys(&identity, now).is_empty();
        let kind = provisional_request_kind(
            older_open && holds_classical_key && takes_older,
            holds_exchange_keys && takes_exchange,
            sent || received,
        );
        let needs_classical_keys =
            contact.is_some() && !holds_classical_key && takes_older && !takes_exchange;
        let may_have_sent_one = contact
            .as_ref()
            .is_some_and(|contact| !read && may_share_a_key_exchange(&identity, contact));
        if (kind == RequestKind::Older || needs_classical_keys) && may_have_sent_one {
            return Err(PlatformWalletError::PrivateContactStoreNotRead(
                *identity_id,
            ));
        }
        Ok(match kind {
            RequestKind::Older => ContactRequestRoute::Classical,
            RequestKind::ThroughKeyExchange if needs_classical_keys => {
                ContactRequestRoute::ClassicalKeysMissing
            }
            RequestKind::ThroughKeyExchange if !holds_exchange_keys => {
                ContactRequestRoute::KeyExchangeKeysMissing
            }
            RequestKind::ThroughKeyExchange => ContactRequestRoute::KeyExchange,
        })
    }

    async fn tracked_through_key_exchange(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<ThroughKeyExchange> {
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .managed_identity(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        let Some(contact_id) = contact_id else {
            return Ok(ThroughKeyExchange::default());
        };
        let dashpay = managed.dashpay();
        Ok(ThroughKeyExchange {
            sent: dashpay.key_exchange_request_pending(contact_id)
                || dashpay
                    .outgoing_request(contact_id)
                    .is_some_and(ContactRequest::came_through_key_exchange),
            received: dashpay
                .incoming_request(contact_id)
                .is_some_and(ContactRequest::came_through_key_exchange),
            read: has_read_requests_with(managed, contact_id)?,
        })
    }

    async fn contact_identity(&self, contact_id: &Identifier) -> WalletResult<Identity> {
        // As a private request looks its recipient up: the route may turn out to be one
        let (contact, _) = Identity::fetch_with_metadata(
            &self.core.sdk,
            *contact_id,
            Some(PRIVATE_RECIPIENT_LOOKUP),
        )
        .await
        .map_err(PlatformWalletError::identity_failure(
            "Failed to fetch the contact's identity",
        ))?;
        contact.ok_or(PlatformWalletError::IdentityNotFound(*contact_id))
    }
}
