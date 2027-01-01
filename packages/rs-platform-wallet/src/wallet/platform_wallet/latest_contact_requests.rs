//! How the contact requests between an identity and its contacts stand, as a host asks for it, with or
//! without shielded support.

use dpp::prelude::Identifier;

use super::PlatformWallet;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{KeyExchangePayments, LatestContactRequests};
use crate::WalletResult;

#[cfg(feature = "shielded")]
use {
    super::{key_exchange_redrive_entries, saved_key_exchange_requests},
    crate::wallet::identity::network::{
        KeyExchangeRequestIntent, RequestAskedFor, RotationReadiness,
    },
    crate::wallet::persister::SharedShieldedStore,
    crate::wallet::shielded::ShieldedStore,
    dpp::data_contracts::SystemDataContract,
    std::sync::PoisonError,
};

impl PlatformWallet {
    /// How the latest contact requests between `identity_id`, an identity of this wallet, and
    /// `contact_id` went, and whether the identity can send another one through a key exchange
    /// ([`LatestContactRequests`] says what a host may conclude). Asks neither the network nor the
    /// signer: it is what the wallet tracks, as far as it has read, and a send reads on before it
    /// decides. [`PlatformWalletError::IdentityNotFound`] for an identity the wallet does not manage.
    ///
    /// The answer comes from the rules the sends of every type are judged by, so it never says that
    /// something can be sent where one of them would refuse a send. It needs no shielded store: in a
    /// build without shielded support, and for a wallet of a manager without one, it is by the older
    /// types of request and by what was read.
    ///
    /// A host that wants the state asks here, and never needs a send for it. As a send does, this
    /// first tries again to restore the wallet's private payments where that failed, and drops the
    /// holds of private requests that are over. It may wait for the shielded store, which a scan can
    /// hold for a while.
    pub async fn latest_contact_requests(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
    ) -> WalletResult<LatestContactRequests> {
        self.latest_contact_requests_with(identity_id, &[*contact_id])
            .await?
            .pop()
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// [`Self::latest_contact_requests`] for each of `contact_ids`, in their order: what a list of
    /// contacts asks once, in place of one call for each. The wallet's state is read once for all of
    /// them. Only whether the last of the used up requests was told of is looked up after it, for each
    /// contact with no version left.
    pub async fn latest_contact_requests_with(
        &self,
        identity_id: &Identifier,
        contact_ids: &[Identifier],
    ) -> WalletResult<Vec<LatestContactRequests>> {
        let identity = self.identity();
        let dashpay = identity.dashpay();
        dashpay
            .private_payments_still_unrestored(identity_id)
            .await?;
        dashpay.release_discharged_private_requests().await?;
        #[cfg(feature = "shielded")]
        if let Some(store) = self.persister().shielded_store() {
            identity.release_finished_key_exchange_requests().await?;
            let payments = self.key_exchange_payments(&store, identity_id).await?;
            let mut latest = identity
                .latest_contact_requests(identity_id, contact_ids, &payments)
                .await?;
            for (contact_id, latest) in contact_ids.iter().zip(&mut latest) {
                if latest.rotation == RotationReadiness::ReferencesUsedUp {
                    // The last one answers the next one asked for where nobody was told of it
                    let rotation = KeyExchangeRequestIntent::Rotation;
                    let asked_for = identity
                        .request_asked_for(&store, identity_id, contact_id, rotation)
                        .await?;
                    if matches!(asked_for, RequestAskedFor::Rotation { sent_before: None }) {
                        latest.rotation = RotationReadiness::Possible;
                    }
                }
            }
            return Ok(latest);
        }
        identity
            .latest_contact_requests(identity_id, contact_ids, &KeyExchangePayments::default())
            .await
    }

    /// What this wallet's payments for requests through key exchanges say of `identity_id`'s
    /// contacts.
    #[cfg(feature = "shielded")]
    async fn key_exchange_payments(
        &self,
        store: &SharedShieldedStore,
        identity_id: &Identifier,
    ) -> WalletResult<KeyExchangePayments> {
        // Before the store, which has the payment of a call that has ended
        let mut under_way: Vec<Identifier> = self
            .shielded()
            .running_contact_requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .filter(|(sender, _)| sender == identity_id)
            .map(|(_, recipient)| *recipient)
            .collect();
        let store = store.read().await;
        let dashpay_id = SystemDataContract::Dashpay.id();
        let saved = saved_key_exchange_requests(&*store, self.wallet_id(), dashpay_id)?
            .into_iter()
            .filter(|(sender, _, _)| sender == identity_id)
            .map(|(_, recipient, entry_hash)| (recipient, entry_hash))
            .collect();
        for (account_index, redrive, pair) in
            store.key_exchange_request_redrives_for_wallet(self.wallet_id())?
        {
            if key_exchange_redrive_entries([(account_index, &redrive)])?.is_empty() {
                continue;
            }
            // An exchange serves both, whichever of them wrote it
            let (sender, recipient) = (pair.sender.into(), pair.recipient.into());
            if sender == *identity_id {
                under_way.push(recipient);
            } else if recipient == *identity_id {
                under_way.push(sender);
            }
        }
        Ok(KeyExchangePayments {
            under_way,
            saved,
            settled_at_height: store.key_exchange_settled_height(self.wallet_id())?,
        })
    }
}
