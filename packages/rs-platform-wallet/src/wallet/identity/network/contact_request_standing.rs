//! How the contact requests between an identity and a contact stand: what a host is told, and the two
//! rules it rests on.
//!
//! [`refuse_unsettled_request`] and [`are_requests_read`] are asked by every send of a contact
//! request, of any type, and by the answer a host gets ([`IdentityWallet::latest_contact_requests`]).
//! So a host is told that a request can be sent only where no send is refused by either. A rule of
//! this kind that a send needs goes here, never into the send alone.

use dpp::identity::dashpay_address_roots::DASHPAY_REQUEST_VERSIONS;
use dpp::prelude::Identifier;
use platform_encryption::account_reference_version;

use super::contact_request_route::may_have_a_key_exchange;
use super::private_contact_requests_v2::requests_read_with;
use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
#[cfg(feature = "shielded")]
use crate::wallet::shielded::ShieldedStore;
use crate::WalletResult;

/// Which kind of contact request the latest one from one identity to another is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LatestContactRequest {
    /// The wallet tracks none.
    None,
    /// One of DashPay's older types.
    OlderType,
    /// One through a key exchange.
    ThroughKeyExchange,
}

impl From<Option<&ContactRequest>> for LatestContactRequest {
    fn from(tracked: Option<&ContactRequest>) -> Self {
        match tracked {
            None => Self::None,
            Some(request) if request.came_through_key_exchange() => Self::ThroughKeyExchange,
            Some(_) => Self::OlderType,
        }
    }
}

/// Whether another request through a key exchange can follow the latest one
/// (`KeyExchangeRequestIntent::Rotation`), by the rules the send judges it by. Not looked at are the
/// keys of the two identities, the funds, and whether this build or this wallet can pay from shielded
/// notes at all.
///
/// A host may rely on this: [`Self::Possible`], [`Self::NothingToFollow`] and
/// [`Self::ReferencesUsedUp`] are given only where nothing from the identity to the contact is
/// unsettled, of any type, and all of the two's requests are read. Otherwise the answer is
/// [`Self::EarlierUnsettled`] or [`Self::NotReadYet`], the first where both fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RotationReadiness {
    /// One can.
    Possible,
    /// There is no request through a key exchange to follow.
    NothingToFollow,
    /// A request to the contact, of any type, is being sent, or may still land, or the wallet has
    /// not restored the payments that say so yet.
    EarlierUnsettled,
    /// Every account reference to the contact is used.
    ReferencesUsedUp,
    /// The wallet has not read, or not tracked, every request between the two: at a start before the
    /// first sync, later while a sync left something, and after a payment settled in a block it has
    /// not read to. Whether another sync helps is for the sync's
    /// report to say (`PrivateContactRequestV2SyncReport::disposition`). Never for an identity without
    /// a key for key exchanges that is in none, so not on a network without them: it has nothing to
    /// read.
    NotReadYet,
}

/// How the latest contact requests between an identity of the wallet and a contact went
/// ([`PlatformWallet::latest_contact_requests`](crate::PlatformWallet::latest_contact_requests)).
/// A host needs no state of its own beside it, other than which of its calls still run:
///
/// - `rotation` is the state for every request to the contact, a first one and a reply too. It is
///   [`RotationReadiness::EarlierUnsettled`] before [`RotationReadiness::NotReadYet`] before the other
///   three, and on those three a host may end what it held for the contact.
/// - What is unsettled follows from the other two fields: with `sent` through a key exchange, another
///   request; else with one `received`, the reply to it; else the first request. It is always a call
///   or a saved payment of this wallet. What another device sent is not known before it is read.
/// - A first request or a reply can be offered on [`RotationReadiness::NothingToFollow`], another one
///   on [`RotationReadiness::Possible`]. That is also the state where the latest request is a rotation
///   nobody was told of, which only a call tells: it is answered as sent already, and pays nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatestContactRequests {
    /// The identity's to the contact.
    pub sent: LatestContactRequest,
    /// The contact's to the identity.
    pub received: LatestContactRequest,
    /// Whether the identity can send another one through a key exchange.
    pub rotation: RotationReadiness,
}

/// The version of the request after `previous`, the latest one sent. `None` once there is none left.
pub(super) fn next_request_version(previous: Option<&ContactRequest>) -> Option<u32> {
    let version = previous.map_or(0, |previous| {
        account_reference_version(previous.account_reference) + 1
    });
    (version < DASHPAY_REQUEST_VERSIONS).then_some(version)
}

/// What the payments for requests through key exchanges say of one identity's contacts. Nothing where
/// the wallet has no shielded store, which such a payment needs.
#[derive(Debug, Default)]
pub(crate) struct KeyExchangePayments {
    /// The contacts a call for a request, or an accept, runs for, and those a saved spend pays for a
    /// key exchange with. A send is refused until such a record is gone, also where the request it was
    /// written with is read back already (`IdentityWallet::refuse_pending_key_exchange`).
    pub(crate) under_way: Vec<Identifier>,
    /// The requests the wallet's saved spends pay for: the contact each is to, and the hash of its
    /// entry.
    pub(crate) saved: Vec<(Identifier, [u8; 32])>,
    /// The latest block such a payment settled at.
    pub(crate) settled_at_height: u64,
}

/// Whether every request through a key exchange between `managed` and `contact` is read and tracked,
/// in both directions, up to the block `settled_at_height` at least, the latest one a payment of the
/// wallet for such a request settled at.
pub(super) fn are_requests_read(
    managed: &ManagedIdentity,
    contact: &Identifier,
    settled_at_height: u64,
) -> WalletResult<bool> {
    let read_to = requests_read_with(managed, contact)?;
    Ok(read_to.is_some_and(|read_to| read_to >= settled_at_height))
}

/// Refuses while a request from `managed` to `contact`, of any type, is being sent or may still land,
/// and while the wallet cannot tell. `may_land`: one through a key exchange may, by the wallet's saved
/// spends.
pub(super) fn refuse_unsettled_request(
    managed: &ManagedIdentity,
    persister: &WalletPersister,
    contact: &Identifier,
    may_land: bool,
) -> WalletResult<()> {
    let dashpay = managed.dashpay();
    if persister.private_payments_unrestored() || dashpay.private_payments_unrestored() {
        return Err(PlatformWalletError::PrivateContactPaymentsNotRestored);
    }
    if may_land {
        return Err(PlatformWalletError::PrivateContactRequestPending(*contact));
    }
    refuse_unsettled_private_request(managed, persister, contact)?;
    if dashpay.public_contact_request_claimed(contact)
        || dashpay.public_contact_request_unconfirmed(contact)
    {
        return Err(
            PlatformWalletError::PublicContactRequestUnconfirmed(*contact).before_dispatch(),
        );
    }
    Ok(())
}

/// [`refuse_unsettled_request`] for the private types alone: what a public send that holds the contact
/// itself still asks. A payment for one, saved before a restart, may be unresolved for an identity
/// that was removed and added again since (`WalletPersister::private_pair_journaled`).
pub(super) fn refuse_unsettled_private_request(
    managed: &ManagedIdentity,
    persister: &WalletPersister,
    contact: &Identifier,
) -> WalletResult<()> {
    let dashpay = managed.dashpay();
    if dashpay.private_reply_pending(contact)
        || dashpay.key_exchange_request_pending(contact)
        || persister.private_pair_journaled(&managed.id(), contact)
    {
        return Err(PlatformWalletError::PrivateContactRequestPending(*contact));
    }
    Ok(())
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// [`PlatformWallet::latest_contact_requests`](crate::PlatformWallet::latest_contact_requests)
    /// for each of `contacts`, in their order, with what `payments` says of the identity's.
    pub(crate) async fn latest_contact_requests(
        &self,
        identity_id: &Identifier,
        contacts: &[Identifier],
        payments: &KeyExchangePayments,
    ) -> WalletResult<Vec<LatestContactRequests>> {
        let info = self.core.ledger().read().await?;
        let managed = info
            .identity_manager
            .wallet_identity(&self.core.wallet_id, identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        contacts
            .iter()
            .map(|contact| self.latest_with(managed, contact, payments))
            .collect()
    }

    fn latest_with(
        &self,
        managed: &ManagedIdentity,
        contact: &Identifier,
        payments: &KeyExchangePayments,
    ) -> WalletResult<LatestContactRequests> {
        let dashpay = managed.dashpay();
        let sent = dashpay.outgoing_request(contact);
        let may_land = payments.under_way.contains(contact)
            || payments.saved.iter().any(|(recipient, entry)| {
                recipient == contact
                    && !managed
                        .key_exchanges()
                        .keeps_private_contact_request_v2_entry(entry)
            });
        let unsettled = refuse_unsettled_request(managed, &self.persister, contact, may_land);
        // An identity that can be in no key exchange has nothing to read
        let is_read = are_requests_read(managed, contact, payments.settled_at_height)?
            || !may_have_a_key_exchange(managed);
        let rotation = match sent.filter(|sent| sent.came_through_key_exchange()) {
            _ if unsettled.is_err() => RotationReadiness::EarlierUnsettled,
            _ if !is_read => RotationReadiness::NotReadYet,
            None => RotationReadiness::NothingToFollow,
            previous if next_request_version(previous).is_some() => RotationReadiness::Possible,
            Some(_) => RotationReadiness::ReferencesUsedUp,
        };
        Ok(LatestContactRequests {
            sent: sent.into(),
            received: dashpay.incoming_request(contact).into(),
            rotation,
        })
    }

    /// The latest block a payment of this wallet for a key exchange, or for a request under one,
    /// settled at, as its shielded store keeps it. 0 without such a store.
    pub(crate) async fn key_exchange_settled_height(&self) -> WalletResult<u64> {
        #[cfg(feature = "shielded")]
        if let Some(store) = self.persister.shielded_store() {
            let kept = store
                .read()
                .await
                .key_exchange_settled_height(self.core.wallet_id);
            return kept.map_err(|error| PlatformWalletError::from(error).before_dispatch());
        }
        Ok(0)
    }
}
