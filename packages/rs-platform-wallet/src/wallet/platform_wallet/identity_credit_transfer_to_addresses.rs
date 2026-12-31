//! A transfer of an identity's credits to Platform addresses, sent as a pending operation: the
//! composite a host calls. What tells its outcome is what tells the one of a transfer to another
//! identity ([`PlatformWallet::attribute_identity_credit_transfer`]).

use std::collections::BTreeMap;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use super::PlatformWallet;
use crate::outbox::admission::Admission;
use crate::outbox::kind::IdentityCreditTransferToAddresses;
use crate::outbox::resolve::OutcomeSource;
use crate::wallet::identity::network::{
    proved_identity_and_addresses, CreditSpend, SentCreditSpend, SignedCreditSpend, SpendAnswer,
};
use crate::write_evidence::Written;
use crate::WalletResult;

impl PlatformWallet {
    /// Transfer credits of the identity `identity_id`, which this wallet manages, to
    /// `recipient_addresses`, each with what it receives, signing with `signer`.
    ///
    /// Returns the identity's balance after the transfer, which the managed identity holds too.
    /// It can still be the one from before when the transfer is proved to have executed and its
    /// balance could not be read or stored yet: the wallet stores it later. The recipients that
    /// belong to this wallet show their new balances at once when the result wait proved them,
    /// and after the next address sync otherwise.
    ///
    /// The transfer is a pending operation. Its signed bytes are stored before they are first
    /// sent, the same bytes are what is sent again after a restart, and its record is closed
    /// only once proved reads show what became of it and the sender's balance is stored. While
    /// the record is open, a second transfer to addresses of the same sender is refused,
    /// whatever addresses it names. A transfer to another identity and a withdrawal are not.
    ///
    /// # Errors
    ///
    /// - [`PlatformWalletError::PendingOperationInProgress`]: an earlier transfer to addresses
    ///   of this sender was sent and its outcome is not known yet. Nothing was signed.
    /// - [`PlatformWalletError::EarlierOperationExecuted`]: an earlier transfer to addresses of
    ///   this sender, whose outcome the caller had not heard, turns out to have executed.
    ///   Nothing was signed; asking again transfers again.
    /// - [`PlatformWalletError::EarlierOperationUnattributed`]: an earlier transfer to addresses
    ///   of this sender was closed by this call with nothing to show whether it executed.
    ///   Nothing was signed; the refusal is made once, and asking again transfers.
    /// - [`PlatformWalletError::PendingOperationStore`]: the record could not be written, so
    ///   nothing was sent.
    /// - An unconfirmed result ([`dash_sdk::Error::StateTransitionResultUnconfirmed`]): the
    ///   transfer was sent and no proof shows its outcome yet, whatever the node answered the
    ///   result wait. Its record stays open and the wallet keeps looking; the host hears of it
    ///   when it is resolved.
    /// - A node's own refusal of the transition as it arrived is returned as for
    ///   [`Self::transfer_identity_credits`]: it is not proved, so the record stays open.
    /// - A recipient of a type the network does not credit, or an amount or a number of
    ///   recipients it does not take, is refused with the consensus error a node gives, before
    ///   anything is recorded or signed.
    ///
    /// # The evidence
    ///
    /// A transfer succeeds once it is proved executed, by the receipt of its result wait or by
    /// proved reads; the proof of that wait decides nothing. The evidence
    /// ([`WriteStep::IdentityCreditTransferToAddresses`]) is what that wait established when it
    /// returned a verified result, and
    /// [`AbsentWait::ProvedByLaterRead`](crate::AbsentWait::ProvedByLaterRead) when it returned
    /// none: only a proved block that holds the transfer's own transition, with result code 0,
    /// shows a transfer executed, so the read pins this call's transition.
    ///
    /// [`PlatformWalletError::PendingOperationInProgress`]: crate::PlatformWalletError::PendingOperationInProgress
    /// [`PlatformWalletError::EarlierOperationExecuted`]: crate::PlatformWalletError::EarlierOperationExecuted
    /// [`PlatformWalletError::EarlierOperationUnattributed`]: crate::PlatformWalletError::EarlierOperationUnattributed
    /// [`PlatformWalletError::PendingOperationStore`]: crate::PlatformWalletError::PendingOperationStore
    /// [`WriteStep::IdentityCreditTransferToAddresses`]: crate::WriteStep::IdentityCreditTransferToAddresses
    pub async fn transfer_identity_credits_to_addresses<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<Credits>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.transfer_identity_credits_to_addresses_with(
            self.sdk(),
            identity_id,
            &recipient_addresses,
            async |admission| {
                self.identity()
                    .sign_credit_transfer_to_addresses(
                        admission,
                        identity_id,
                        &recipient_addresses,
                        signer,
                        settings,
                    )
                    .await
            },
            async |signed| self.identity().send_signed_credit_spend(self, signed).await,
        )
        .await
    }

    /// [`Self::transfer_identity_credits_to_addresses`] around its two steps, with the proved
    /// reads coming from `source`. A seam so a test can script them.
    async fn transfer_identity_credits_to_addresses_with(
        &self,
        source: &impl OutcomeSource,
        identity_id: &Identifier,
        recipient_addresses: &BTreeMap<PlatformAddress, Credits>,
        sign: impl AsyncFnOnce(Admission) -> WalletResult<SignedCreditSpend>,
        send: impl AsyncFnOnce(SignedCreditSpend) -> WalletResult<SentCreditSpend>,
    ) -> WalletResult<Written<Credits>> {
        let mut balance_before = 0;
        let sign = async |admission| {
            balance_before = self
                .held_credit_balance(identity_id)
                .await
                .unwrap_or_default();
            sign(admission).await
        };
        let mut proved = None;
        let send = async |signed| {
            let sent = send(signed).await?;
            if let SpendAnswer::Waited(Ok(waited)) = &sent.answer {
                match proved_identity_and_addresses(
                    *identity_id,
                    recipient_addresses.keys(),
                    &waited.result,
                ) {
                    Ok((address_infos, balance)) => {
                        proved = Some((address_infos, balance, waited.wait.metadata.clone()));
                    }
                    // Not the error itself, which can name the wallet's addresses.
                    Err(_) => tracing::warn!(operation = %sent.operation,
                        "the result proof of a credit transfer to addresses does not show its \
                         sender and its recipients"),
                }
            }
            Ok(sent)
        };
        let Written {
            value: (),
            evidence,
        } = self
            .spend_identity_credits_with(
                source,
                CreditSpend::TransferToAddresses(IdentityCreditTransferToAddresses {
                    identity_id: *identity_id,
                }),
                sign,
                send,
            )
            .await?;

        let proved_balance = match proved {
            Some((address_infos, balance, metadata)) => {
                self.platform()
                    .reconcile_address_infos(
                        &address_infos,
                        metadata.height,
                        "credit transfer to addresses",
                    )
                    .await;
                Some((balance, metadata))
            }
            None => None,
        };
        let value = self
            .balance_after_spend(identity_id, balance_before, proved_balance)
            .await;
        Ok(Written { value, evidence })
    }
}

#[cfg(test)]
mod tests;
