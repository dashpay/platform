//! What a send of one of DashPay's older contact request types is asked for, and what it came to.

use std::collections::BTreeMap;

use dpp::prelude::Identifier;

use super::DashPayView;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::same_request;
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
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

/// What a send of a contact request of DashPay's older types came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContactRequestOutcome {
    /// This call sent the request.
    Sent(ContactRequest),
    /// The identity had sent this one, which may be of another type than the one asked for. This
    /// call published and paid nothing.
    AlreadySent(ContactRequest),
}

impl ContactRequestOutcome {
    /// The request the contact has.
    pub fn request(&self) -> &ContactRequest {
        match self {
            Self::Sent(request) | Self::AlreadySent(request) => request,
        }
    }

    /// [`Self::request`], taken out.
    #[cfg(test)]
    pub(crate) fn into_request(self) -> ContactRequest {
        match self {
            Self::Sent(request) | Self::AlreadySent(request) => request,
        }
    }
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
        Ok(self
            .older_requests_before(sender, intent)
            .await?
            .asked_for(recipient))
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

    /// Whether the public request the wallet tracks as sent from `sender` to `recipient` carries a
    /// shielded address. A host may not keep that field of a request it stored, so where the tracked
    /// one has none, the document is read. An error where that finds none: nothing says then what the
    /// request carried.
    pub(super) async fn sent_request_carries_shielded_address(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> WalletResult<bool> {
        let tracked = self
            .core
            .ledger()
            .read()
            .await?
            .identity_manager
            .managed_identity(sender)
            .and_then(|managed| managed.dashpay().outgoing_request(recipient))
            .filter(|sent| !sent.came_privately() && !sent.came_through_key_exchange())
            .cloned();
        let Some(tracked) = tracked else {
            return Ok(false);
        };
        if tracked.encrypted_shielded_address.is_some() {
            return Ok(true);
        }
        let (document, _) = self
            .find_sent_contact_request(sender, recipient, tracked.account_reference)
            .await?;
        document
            .map(|sent| sent.encrypted_shielded_address.is_some())
            .ok_or_else(|| {
                PlatformWalletError::Sdk(dash_sdk::Error::Generic(format!(
                    "the contact request sent to {recipient} before was not found on Platform, so \
                     it is not known whether it gave them a shielded address"
                )))
            })
    }
}
