//! A transfer of an identity's credits to another identity, sent as a pending operation: the
//! composite a host calls. Also what tells the outcome of a credit transfer, whether it is to an
//! identity or to Platform addresses.

use super::*;
use crate::outbox::kind::{Attribution, Evidence, IdentityCreditTransfer};
use crate::outbox::record::PendingOperation;
use crate::wallet::identity::network::{signed_identity_nonce, CreditSpend};
use crate::write_evidence::Written;
use crate::WalletResult;

impl PlatformWallet {
    /// Transfer `amount` credits of the identity `from_id`, which this wallet manages, to the
    /// identity `to_id`, signing with `signer`.
    ///
    /// The transfer is a pending operation. Its signed bytes are stored before they are first
    /// sent, the same bytes are what is sent again after a restart, and its record is closed
    /// only once proved reads show what became of it and the sender's balance is stored. While
    /// the record is open, a second transfer of the same sender is refused, whoever it is to.
    ///
    /// # Errors
    ///
    /// - [`PlatformWalletError::PendingOperationInProgress`]: an earlier transfer of this
    ///   sender was sent and its outcome is not known yet. Nothing was signed.
    /// - [`PlatformWalletError::EarlierOperationExecuted`]: an earlier transfer of this sender,
    ///   whose outcome the caller had not heard, turns out to have executed. Nothing was
    ///   signed; asking again transfers again.
    /// - [`PlatformWalletError::EarlierOperationUnattributed`]: an earlier transfer of this
    ///   sender was closed by this call with nothing to show whether it executed. Nothing was
    ///   signed; the refusal is made once, and asking again transfers.
    /// - [`PlatformWalletError::PendingOperationStore`]: the record could not be written, so
    ///   nothing was sent.
    /// - An unconfirmed result ([`dash_sdk::Error::StateTransitionResultUnconfirmed`]): the
    ///   transfer was sent and no proof shows its outcome yet, whatever the node answered the
    ///   result wait. Its record stays open and the wallet keeps looking; the host hears of it
    ///   when it is resolved.
    /// - A node's own refusal of the transition as it arrived is returned as it is, unless an
    ///   earlier dispatch of the same bytes may have been delivered: the result is then waited
    ///   for, and is unconfirmed as above when nothing proves it. The refusal is not proved, so
    ///   the record stays open until proved reads settle it or the user gives up on it. The
    ///   identity's next transition signs over the refused transfer's nonce
    ///   ([`IdentityWallet::unadmitted_nonce`]).
    ///
    /// # The evidence
    ///
    /// A transfer succeeds once it is proved executed, by the receipt of its result wait or by
    /// proved reads; the proof of that wait decides nothing. The evidence
    /// ([`WriteStep::IdentityCreditTransfer`](crate::WriteStep::IdentityCreditTransfer)) is what
    /// that wait established when it returned a verified result, and
    /// [`AbsentWait::ProvedByLaterRead`](crate::AbsentWait::ProvedByLaterRead) when it
    /// returned none: only a proved block that holds the transfer's own transition, with
    /// result code 0, shows a transfer executed, so the read pins this call's transition.
    ///
    /// [`IdentityWallet::unadmitted_nonce`]: crate::IdentityWallet::unadmitted_nonce
    pub async fn transfer_identity_credits<S>(
        &self,
        from_id: &Identifier,
        to_id: &Identifier,
        amount: u64,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.spend_identity_credits_with(
            self.sdk(),
            CreditSpend::Transfer(IdentityCreditTransfer {
                identity_id: *from_id,
                recipient_id: *to_id,
            }),
            |admission| {
                self.identity()
                    .sign_credit_transfer(admission, from_id, to_id, amount, signer, settings)
            },
            async |signed| self.identity().send_signed_credit_spend(self, signed).await,
        )
        .await
    }

    /// Whether `evidence` shows that the transfer `record` holds, to another identity or to
    /// Platform addresses, executed.
    ///
    /// A transfer leaves nothing on Platform that names it, and a balance it raised can have been
    /// raised by another payment. What executed is told by its hash, which the engine looks up
    /// itself, or has from the receipt of the result wait. When neither gives an answer, what is
    /// left is the nonce. Another operation of this wallet proved to have used it leaves this one
    /// none.
    /// Without such an operation the nonce may have been used by this transfer or by a
    /// transition the wallet keeps no record of, and nothing tells which.
    ///
    /// A network below protocol version 15 does not serve the lookup by hash, so there a
    /// transfer that executed ends as one whose outcome is not known, too.
    pub(crate) fn attribute_identity_credit_transfer(
        &self,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> WalletResult<Attribution> {
        match evidence {
            // The wait's proof shows the balances, not that this transition ran, and the nonce
            // always gives a generic answer.
            Evidence::WaitProof { .. } | Evidence::NoGenericAnswer => {
                return Ok(Attribution::Unknown)
            }
            Evidence::GatesConsumed { .. } => {}
        }
        let another_used_the_nonce = self
            .outbox()
            .another_operation_used(record, signed_identity_nonce)
            .map_err(|error| PlatformWalletError::PendingOperationStore(error.to_string()))?;
        Ok(if another_used_the_nonce {
            Attribution::NotLanded
        } else {
            Attribution::Unknown
        })
    }
}

#[cfg(test)]
mod tests;
