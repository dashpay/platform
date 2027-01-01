//! What a send of one of DashPay's older contact request types is asked for, and what it came to.

use std::collections::BTreeMap;

use dpp::prelude::Identifier;

use super::contact_shielded_address::ContactShieldedAddress;
#[cfg(doc)]
use super::IdentityWallet;
use super::{ContactCryptoProvider, DashPayView, MissingShieldedAddress};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::same_request;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::WalletResult;

/// Which contact request of DashPay's older types, public or private, a send is asked for. The
/// wallet cannot tell a second tap from the wish for another request, so the caller says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContactRequestIntent {
    /// The first request to the contact. One this identity already sent them, of any type and from
    /// any device, is the answer, and nothing is published or paid.
    First,
    /// Another request, after the one the wallet knew of when the call was made: the repair for a
    /// contact whose payments do not arrive. It carries the same Core key as the one before it; only
    /// the shielded address in it is new. A later one that the call finds, sent by another device or
    /// by a call whose answer was lost, is the answer, and nothing is published or paid.
    Again,
}

/// Whether a contact request of DashPay's older types, a reply included, gives the contact a shielded
/// address of the sender's to pay them at: the user's to say, for each request.
///
/// It is about this request alone. The contact's wallet drops an address that an earlier request gave
/// once it reads this one, but whoever kept that address can still pay it, as anybody can pay one that
/// the sender's profile publishes. A request through a key exchange always gives one: its Core
/// addresses cannot be paid yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ShieldedAddressChoice {
    /// Give one where the wallet can ([`MissingShieldedAddress`] says why it could not).
    #[default]
    Give,
    /// The user does not want to be paid at one by this contact: leave it out.
    LeaveOut,
}

/// What a send of a contact request of DashPay's older types came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContactRequestOutcome {
    /// This call sent the request.
    Sent {
        request: ContactRequest,
        /// Why it carries no shielded address of the sender; `None` where it carries one.
        missing_shielded_address: Option<MissingShieldedAddress>,
    },
    /// The identity had sent this one, which may be of another type than the one asked for. This
    /// call published and paid nothing.
    AlreadySent(ContactRequest),
}

impl ContactRequestOutcome {
    /// The request the contact has.
    pub fn request(&self) -> &ContactRequest {
        match self {
            Self::Sent { request, .. } | Self::AlreadySent(request) => request,
        }
    }

    /// [`Self::request`], taken out.
    #[cfg(test)]
    pub(crate) fn into_request(self) -> ContactRequest {
        match self {
            Self::Sent { request, .. } | Self::AlreadySent(request) => request,
        }
    }
}

/// What an accept of a contact request with a reply of DashPay's older types came to.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptedContactRequest {
    /// The contact, with whom requests now went both ways.
    pub contact: EstablishedContact,
    /// Why the reply this call sent carries no shielded address of the accepting identity. `None`
    /// where it carries one, and where the call sent no reply but found the one sent before.
    pub missing_shielded_address: Option<MissingShieldedAddress>,
}

/// The request a call asks for, against what the wallet tracked when the call was made. A call waits
/// for what it reads, and a request to the contact can be sent or read back meanwhile.
#[derive(Debug)]
pub(crate) enum OlderRequestAskedFor {
    First,
    /// Another one, after the one tracked when the call was made.
    Again {
        sent_before: Option<ContactRequest>,
    },
    /// The reply that accepts the contact's request.
    Reply,
}

impl OlderRequestAskedFor {
    /// Whether `sent`, the request the wallet tracks now, is the one asked for.
    pub(super) fn is_answered_by(&self, sent: &ContactRequest) -> bool {
        match self {
            Self::First | Self::Reply => true,
            Self::Again { sent_before } => sent_before
                .as_ref()
                .is_none_or(|before| !same_request(before, sent)),
        }
    }

    /// Whether the public requests the identity sent are read before the call is decided. A reply
    /// looks for its own document only, right before it is signed.
    pub(super) fn reads_sent_public_requests(&self) -> bool {
        !matches!(self, Self::Reply)
    }
}

/// A private contact request that was asked for, with what the wallet had sent its recipient by then
/// (`PlatformWallet::ask_for_private_contact_request`).
///
/// A send needs the wallet's seed, which a host may wait for, as for an unlock. It asks first: a
/// request that another call sends during that wait is the answer then, and not paid for again.
#[cfg(feature = "shielded")]
#[derive(Debug)]
pub struct AskedContactRequest {
    pub(crate) sender: Identifier,
    pub(crate) recipient: Identifier,
    pub(crate) asked_for: OlderRequestAskedFor,
}

/// What a call asks for whose recipient is not known yet, as from a scanned code
/// ([`DashPayView::older_requests_before`]).
pub(super) struct OlderRequestsBefore {
    intent: ContactRequestIntent,
    sent: BTreeMap<Identifier, ContactRequest>,
}

impl OlderRequestsBefore {
    pub(super) fn asked_for(mut self, recipient: &Identifier) -> OlderRequestAskedFor {
        match self.intent {
            ContactRequestIntent::First => OlderRequestAskedFor::First,
            ContactRequestIntent::Again => OlderRequestAskedFor::Again {
                sent_before: self.sent.remove(recipient),
            },
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// What a call made now asks for with `intent`. Called before the call waits for anything: a
    /// request another call sends meanwhile is the answer, not the one to go beyond.
    pub(crate) async fn older_request_asked_for(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        intent: ContactRequestIntent,
    ) -> WalletResult<OlderRequestAskedFor> {
        Ok(match intent {
            ContactRequestIntent::First => OlderRequestAskedFor::First,
            ContactRequestIntent::Again => OlderRequestAskedFor::Again {
                sent_before: self
                    .core
                    .ledger()
                    .read()
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?
                    .identity_manager
                    .managed_identity(sender)
                    .and_then(|managed| managed.dashpay().outgoing_request(recipient))
                    .cloned(),
            },
        })
    }

    /// The same for a call that has to find out who the recipient is.
    pub(super) async fn older_requests_before(
        &self,
        sender: &Identifier,
        intent: ContactRequestIntent,
    ) -> WalletResult<OlderRequestsBefore> {
        let sent = match intent {
            ContactRequestIntent::First => BTreeMap::new(),
            ContactRequestIntent::Again => self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?
                .identity_manager
                .managed_identity(sender)
                .map(|managed| {
                    let dashpay = managed.dashpay();
                    let pending = dashpay.sent_contact_requests().iter();
                    let accepted = dashpay
                        .established_contacts()
                        .iter()
                        .map(|(contact, established)| (contact, &established.outgoing_request));
                    pending
                        .chain(accepted)
                        .map(|(recipient, request)| (*recipient, request.clone()))
                        .collect()
                })
                .unwrap_or_default(),
        };
        Ok(OlderRequestsBefore { intent, sent })
    }

    /// The shielded address a request of the older types from `sender` to `recipient` carries, or why
    /// it carries none. Derived by the wallet ([`IdentityWallet::contact_shielded_address`]), unless
    /// the user wants the request without one: nothing is asked of the network or of `crypto` then, and
    /// an earlier request that gave the contact one may be replaced. A request that carries none for
    /// another reason may not replace such a one
    /// ([`Self::refuse_dropping_the_shielded_address`]).
    pub(super) async fn shielded_address_for<C>(
        &self,
        (sender, recipient): (&Identifier, &Identifier),
        account_reference: u32,
        asked_for: &OlderRequestAskedFor,
        choice: ShieldedAddressChoice,
        crypto: &C,
    ) -> WalletResult<Result<ContactShieldedAddress, MissingShieldedAddress>>
    where
        C: ContactCryptoProvider + Sync,
    {
        if choice == ShieldedAddressChoice::LeaveOut {
            return Ok(Err(MissingShieldedAddress::NotWanted));
        }
        let address = self
            .contact_shielded_address(sender, recipient, account_reference, crypto)
            .await?;
        if address.is_err() {
            self.refuse_dropping_the_shielded_address(sender, recipient, asked_for)
                .await?;
        }
        Ok(address)
    }

    /// Refuses a request without a shielded address, of either kind, that would take the place of a
    /// public one with ([`PlatformWalletError::ShieldedNotBound`]): the contact puts the new one in
    /// the place of the one before it, and would lose the address that one gave. So could a restored
    /// or second install without its shielded side.
    ///
    /// A host may not keep that field of a request it stored, so where the tracked one has none, the
    /// document is read. Refused too where that finds none: nothing says then what the request
    /// carried. A request that answers the call by now is left to the last look at it.
    pub(super) async fn refuse_dropping_the_shielded_address(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        asked_for: &OlderRequestAskedFor,
    ) -> WalletResult<()> {
        let tracked = self
            .core
            .ledger()
            .read()
            .await
            .map_err(|_| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
            })?
            .identity_manager
            .managed_identity(sender)
            .and_then(|managed| managed.dashpay().outgoing_request(recipient))
            .filter(|sent| {
                !sent.came_privately()
                    && !sent.came_through_key_exchange()
                    && !asked_for.is_answered_by(sent)
            })
            .cloned();
        let Some(tracked) = tracked else {
            return Ok(());
        };
        let carried = tracked.encrypted_shielded_address.is_some() || {
            let (document, _) = self
                .find_sent_contact_request(sender, recipient, tracked.account_reference)
                .await?;
            document
                .ok_or_else(|| {
                    PlatformWalletError::Sdk(dash_sdk::Error::Generic(format!(
                        "the contact request sent to {recipient} before was not found on Platform, \
                         so it is not known whether it gave them a shielded address"
                    )))
                })?
                .encrypted_shielded_address
                .is_some()
        };
        if carried {
            return Err(PlatformWalletError::ShieldedNotBound);
        }
        Ok(())
    }
}
