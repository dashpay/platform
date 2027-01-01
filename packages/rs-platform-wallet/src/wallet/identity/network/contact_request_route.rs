//! Which kind of DashPay contact request an identity sends to a contact, and what keeps one of
//! DashPay's older types from being sent after a request through a key exchange.

use dash_sdk::platform::dashpay::ROOT_OUTPUTS_ARE_ACTIVE;
use dash_sdk::platform::key_exchange::{key_exchange_initiator_keys, key_exchange_recipient_keys};
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType};
use dpp::prelude::{Identifier, TimestampMillis};

use super::contact_request_standing::are_requests_read;
use super::contact_requests::{
    select_own_encryption_key, select_recipient_key_index, CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
};
use super::key_admission::network_has_key_exchanges_at;
use super::new_identity_keys::network_protocol_version_now;
use super::private_contact_requests::PRIVATE_RECIPIENT_LOOKUP;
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

/// The two kinds of contact request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestKind {
    /// DashPay's older types: a `contactRequest` document, or a `privateContactRequest`.
    Older,
    /// A `privateContactRequestV2`.
    ThroughKeyExchange,
}

/// The kind the next request to a contact is of. `older_works` is whether DashPay takes an older
/// type and both identities hold the keys for it, `exchange_works` whether both hold the keys for a
/// key exchange, and `exchange_used` whether a request through one went between them, in either
/// direction.
///
/// Two identities that used a key exchange stay with it. For any others it depends on whether the
/// Core addresses such a request gives can be paid (`root_outputs_are_active`, which is
/// [`ROOT_OUTPUTS_ARE_ACTIVE`]):
///
/// - Not yet: an older type wherever one works, as only those give a key Dash Core can pay.
/// - Once they can: a key exchange wherever one works, and an older type otherwise.
fn request_kind(
    root_outputs_are_active: bool,
    older_works: bool,
    exchange_works: bool,
    exchange_used: bool,
) -> RequestKind {
    let exchange_first = root_outputs_are_active && exchange_works;
    if older_works && !exchange_used && !exchange_first {
        RequestKind::Older
    } else {
        RequestKind::ThroughKeyExchange
    }
}

/// Whether `identity` can use key exchanges at `now`: it holds a key to sign one with and a key to
/// be written one to. Only a network with key exchanges has identities with such keys.
fn holds_key_exchange_keys(identity: &Identity, now: TimestampMillis) -> bool {
    key_exchange_recipient_keys(identity, now).next().is_some()
        && !key_exchange_initiator_keys(identity, now).is_empty()
}

/// Whether a key exchange between the two can exist: one of them holds, or held, a key that signs
/// one and the other a key one is written to. Keys are disabled, never removed.
pub(super) fn may_share_a_key_exchange(one: &Identity, other: &Identity) -> bool {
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

/// Whether `managed` can be in a key exchange with anyone, as [`may_share_a_key_exchange`] tells it
/// for two: never on a network without those keys. The wallet's copy of the identity may be older
/// than a key, and not have the one an exchange it keeps was written with.
pub(super) fn may_have_a_key_exchange(managed: &ManagedIdentity) -> bool {
    let is_for_exchanges = |key: &IdentityPublicKey| {
        matches!(
            key.key_type(),
            KeyType::ECDSA_P384 | KeyType::ML_KEM_768_ECDH_P384
        )
    };
    !managed.key_exchanges().exchanges().is_empty()
        || managed
            .identity
            .public_keys()
            .values()
            .any(is_for_exchanges)
}

/// Refuses a request of DashPay's older types from `managed` to `recipient` where one through a key
/// exchange stands in its way: received from them, as the two then stay with key exchanges
/// ([`request_kind`]); sent already, as it ranks above every older one of the same sender
/// (`freshness`) and the contact would pass over this one; paid for and not read back
/// ([`PlatformWalletError::PrivateContactRequestPending`]); or possibly sent, from another device or
/// before a restore, and not read yet, or by a payment that settled at `settled_at_height`, which the
/// requests are not read to ([`PlatformWalletError::PrivateContactStoreNotRead`]). A `contactRequest`
/// would besides publish a relationship that was private.
///
/// An older send cannot read those requests itself, as its signer has no secure store for the
/// exchanges' secrets. [`IdentityWallet::sync_private_contact_requests_v2`] does.
pub(super) fn refuse_older_request_behind_key_exchange(
    managed: &ManagedIdentity,
    recipient_identity: &Identity,
    settled_at_height: u64,
) -> WalletResult<()> {
    let recipient = &recipient_identity.id();
    let dashpay = managed.dashpay();
    let sent = dashpay
        .outgoing_request(recipient)
        .is_some_and(ContactRequest::came_through_key_exchange);
    if sent {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "a contact request through a key exchange was sent to {recipient} already: send the \
             next one through a key exchange too, the contact would pass over an older type"
        )));
    }
    if dashpay
        .incoming_request(recipient)
        .is_some_and(ContactRequest::came_through_key_exchange)
    {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "the contact request from {recipient} came through a key exchange: answer it, and send \
             any other to them, through a key exchange too"
        )));
    }
    if dashpay.key_exchange_request_pending(recipient) {
        return Err(PlatformWalletError::PrivateContactRequestPending(
            *recipient,
        ));
    }
    if may_share_a_key_exchange(&managed.identity, recipient_identity)
        && !are_requests_read(managed, recipient, settled_at_height)?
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
    /// This process has read all of them ([`are_requests_read`]).
    read: bool,
}

impl IdentityWallet {
    /// How `identity_id`, an identity of this wallet, sends a contact request to `contact_id` now,
    /// or replies to one from it ([`ContactRequestRoute`]). Hosts choose what to offer from it, and
    /// hold no protocol version of their own.
    ///
    /// Which kind is preferred where both work follows [`ROOT_OUTPUTS_ARE_ACTIVE`]. The older types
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
        self.route_to(identity_id, contact_id, ROOT_OUTPUTS_ARE_ACTIVE)
            .await
            .map_err(PlatformWalletError::before_dispatch)
    }

    /// [`Self::contact_request_route`] with the switch as a value.
    pub(super) async fn route_to(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
        root_outputs_are_active: bool,
    ) -> WalletResult<ContactRequestRoute> {
        let Some(identity) = self.identity_where_key_exchanges_are(identity_id).await? else {
            return Ok(ContactRequestRoute::Classical);
        };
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
        let holds_exchange_keys = holds_key_exchange_keys(&identity, now);
        let kind = request_kind(
            root_outputs_are_active,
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

    /// `identity_id` as the network proves it now. `None` on a network without key exchanges.
    async fn identity_where_key_exchanges_are(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Option<Identity>> {
        let network_version = network_protocol_version_now(&self.core.sdk).await?;
        if !network_has_key_exchanges_at(network_version)? {
            return Ok(None);
        }
        self.refresh_identity(identity_id, None).await.map(Some)
    }

    /// Whether `identity_id` can use key exchanges now, by the test the route judges its own side
    /// by.
    pub(super) async fn can_use_key_exchanges(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<bool> {
        let identity = self.identity_where_key_exchanges_are(identity_id).await?;
        Ok(identity.is_some_and(|identity| holds_key_exchange_keys(&identity, now_ms())))
    }

    /// [`Self::can_use_key_exchanges`] by the wallet's own copy of the identity, which may be older
    /// than a key it has: for where the network does not answer. False for one it does not hold.
    pub(super) async fn could_use_key_exchanges_when_last_read(
        &self,
        identity_id: &Identifier,
    ) -> bool {
        let Ok(info) = self.core.ledger().read().await else {
            return false;
        };
        info.identity_manager
            .managed_identity(identity_id)
            .is_some_and(|managed| holds_key_exchange_keys(&managed.identity, now_ms()))
    }

    async fn tracked_through_key_exchange(
        &self,
        identity_id: &Identifier,
        contact_id: Option<&Identifier>,
    ) -> WalletResult<ThroughKeyExchange> {
        let settled_at_height = self.key_exchange_settled_height().await?;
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
            read: are_requests_read(managed, contact_id, settled_at_height)?,
        })
    }

    async fn contact_identity(&self, contact_id: &Identifier) -> WalletResult<Identity> {
        // As a private request looks its recipient up: the route may turn out to be one
        let (contact, _) =
            fetch_large_identity(&self.core.sdk, *contact_id, Some(PRIVATE_RECIPIENT_LOOKUP))
                .await
                .map_err(PlatformWalletError::identity_failure(
                    "Failed to fetch the contact's identity",
                ))?;
        contact.ok_or(PlatformWalletError::IdentityNotFound(*contact_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_prefer_a_key_exchange_only_once_its_core_addresses_can_be_paid() {
        use RequestKind::{Older, ThroughKeyExchange};
        for (older_works, exchange_works, exchange_used, off, on) in [
            (true, true, false, Older, ThroughKeyExchange),
            (true, false, false, Older, Older),
            (false, true, false, ThroughKeyExchange, ThroughKeyExchange),
            (false, false, false, ThroughKeyExchange, ThroughKeyExchange),
            (true, true, true, ThroughKeyExchange, ThroughKeyExchange),
            (true, false, true, ThroughKeyExchange, ThroughKeyExchange),
            (false, true, true, ThroughKeyExchange, ThroughKeyExchange),
            (false, false, true, ThroughKeyExchange, ThroughKeyExchange),
        ] {
            for (active, kind) in [(false, off), (true, on)] {
                assert_eq!(
                    request_kind(active, older_works, exchange_works, exchange_used),
                    kind,
                    "active: {active}, older: {older_works}, exchange: {exchange_works}, used: \
                     {exchange_used}"
                );
            }
        }
    }
}
