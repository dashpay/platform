//! A withdrawal of an identity's credits to a Core address, sent as a pending operation: the
//! composite a host calls, and what tells the withdrawal's own outcome.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::documents::document_query::DocumentQuery;
use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal as IdentityWithdrawalDocument;
use dash_sdk::platform::{Document, Fetch};
use dashcore::Address as DashAddress;
use dpp::identity::core_script::CoreScript;
use dpp::prelude::IdentityNonce;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::system_data_contracts::withdrawals_contract;
use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;

use super::*;
use crate::outbox::kind::{Attribution, Evidence, IdentityWithdrawal};
use crate::outbox::record::PendingOperation;
use crate::wallet::identity::network::{signed_withdrawal, CreditSpend};
use crate::write_evidence::Written;
use crate::WalletResult;

impl PlatformWallet {
    /// Withdraw `amount` credits of the identity `identity_id`, which this wallet manages, to
    /// the Core address `to_address`, signing with `signer`.
    ///
    /// The withdrawal is a pending operation. Its signed bytes are stored before they are first
    /// sent, the same bytes are what is sent again after a restart, and its record is closed
    /// only once proved reads show what became of it and the identity's balance is stored.
    /// While the record is open, a second withdrawal of the same identity is refused.
    ///
    /// # Errors
    ///
    /// - [`PlatformWalletError::PendingOperationInProgress`]: an earlier withdrawal of this
    ///   identity was sent and its outcome is not known yet. Nothing was signed.
    /// - [`PlatformWalletError::EarlierOperationExecuted`]: an earlier withdrawal of this
    ///   identity, whose outcome the caller had not heard, turns out to have executed. Nothing
    ///   was signed; asking again withdraws again.
    /// - [`PlatformWalletError::EarlierOperationUnattributed`]: an earlier withdrawal of this
    ///   identity was closed by this call with nothing to show whether it executed. Nothing
    ///   was signed; the refusal is made once, and asking again withdraws.
    /// - [`PlatformWalletError::PendingOperationStore`]: the record could not be written, so
    ///   nothing was sent.
    /// - An unconfirmed result ([`dash_sdk::Error::StateTransitionResultUnconfirmed`]): the
    ///   withdrawal was sent and no proof shows its outcome yet, whatever the node answered
    ///   the result wait. Its record stays open and the wallet keeps looking; the host hears
    ///   of it when it is resolved.
    /// - A node's own refusal of the transition as it arrived is returned as it is, unless an
    ///   earlier dispatch of the same bytes may have been delivered: the result is then waited
    ///   for, and is unconfirmed as above when nothing proves it. The refusal is not proved, so
    ///   the record stays open until proved reads settle it or the user gives up on it. The
    ///   identity's next transition signs over the refused withdrawal's nonce
    ///   ([`IdentityWallet::unadmitted_nonce`]), and once that one executed the reads show that
    ///   the withdrawal no longer can.
    ///
    /// # The evidence
    ///
    /// A withdrawal succeeds once it is proved executed, by the receipt of its result wait or by
    /// proved reads; the proof of that wait decides nothing. The evidence
    /// ([`WriteStep::IdentityCreditWithdrawal`](crate::WriteStep::IdentityCreditWithdrawal)) is
    /// what that wait established when it returned a verified result. When it returned none,
    /// the step names what the proved reads showed:
    /// [`AbsentWait::ProvedByLaterRead`](crate::AbsentWait::ProvedByLaterRead) where a proved
    /// block holds the withdrawal's own transition with result code 0, and
    /// [`AbsentWait::EffectProvedByLaterRead`](crate::AbsentWait::EffectProvedByLaterRead)
    /// where only its effect was read: the nonce it signed is used and Platform stores a
    /// withdrawal document with its amount and script, which another transition signed with
    /// the same nonce and the same terms would leave as well.
    ///
    /// [`IdentityWallet::unadmitted_nonce`]: crate::IdentityWallet::unadmitted_nonce
    pub async fn withdraw_identity_credits<S>(
        &self,
        identity_id: &Identifier,
        amount: u64,
        to_address: &DashAddress,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<Written<()>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.spend_identity_credits_with(
            self.sdk(),
            CreditSpend::Withdrawal(IdentityWithdrawal {
                identity_id: *identity_id,
            }),
            |admission| {
                self.identity().sign_withdrawal(
                    admission,
                    identity_id,
                    amount,
                    to_address,
                    signer,
                    settings,
                )
            },
            async |signed| self.identity().send_signed_credit_spend(self, signed).await,
        )
        .await
    }

    /// Whether `evidence` shows that the withdrawal the record holds executed.
    ///
    /// A withdrawal that executes stores a `withdrawal` document whose id comes from the
    /// identity, the nonce and the output script ([`withdrawal_document_id`]). Once the nonce is
    /// used, by this transition or by another on the same nonce, a proved read of that document
    /// at or above the height the nonce was used by tells the two apart: present with the
    /// signed amount and Core fee rate, the withdrawal executed; absent, it did not.
    ///
    /// The document's owner may delete it once the withdrawal reached a final status. A record
    /// still unresolved by then would read the withdrawal as not executed. This wallet deletes
    /// no withdrawal document, and the resume loop resolves a record long before Core
    /// completes the payout, so this is accepted.
    pub(crate) async fn attribute_identity_withdrawal(
        &self,
        withdrawal: &IdentityWithdrawal,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Result<Attribution, PlatformWalletError> {
        let consumed_by_height = match evidence {
            Evidence::GatesConsumed { consumed_by_height } => consumed_by_height,
            // The wait's proof shows the identity's balance, not that this transition ran, and
            // the nonce always gives a generic answer.
            Evidence::WaitProof { .. } | Evidence::NoGenericAnswer => {
                return Ok(Attribution::Unknown)
            }
        };
        let Some(signed) = signed_withdrawal(record) else {
            tracing::error!(operation = %record.id,
                "the stored bytes of a withdrawal do not decode to a withdrawal");
            return Ok(Attribution::Unknown);
        };
        // Without a script Drive pays the identity's own key, which the bytes do not name.
        let (Some(output_script), true) = (
            signed.output_script(),
            signed.identity_id() == withdrawal.identity_id,
        ) else {
            return Ok(Attribution::Unknown);
        };
        let (stored, metadata) =
            read_withdrawal_document(self.sdk(), &signed, &output_script).await?;
        // A node behind the block that used the nonce shows the documents from before it,
        // which tells nothing. Asked again, however old the record is.
        if metadata.height < consumed_by_height {
            tracing::debug!(identity = %withdrawal.identity_id, consumed_by_height,
                proved_at = metadata.height,
                "the withdrawal document was read before the block that used the nonce");
            return Ok(Attribution::ReadBehind);
        }
        Ok(
            if stored.is_some_and(|stored| is_stored_by(&stored, &signed)) {
                Attribution::Landed {
                    height: metadata.height,
                }
            } else {
                Attribution::NotLanded
            },
        )
    }
}

/// A proved read of the `withdrawal` document that `signed` stores when it executes and pays
/// `output_script`, with the metadata of the read. One that is there is `signed`'s own only
/// when [`is_stored_by`] says so.
pub(crate) async fn read_withdrawal_document(
    sdk: &dash_sdk::Sdk,
    signed: &IdentityCreditWithdrawalTransition,
    output_script: &CoreScript,
) -> WalletResult<(Option<IdentityWithdrawalDocument>, ResponseMetadata)> {
    let document_id = withdrawal_document_id(&signed.identity_id(), signed.nonce(), output_script);
    let contract = sdk
        .fetch_system_data_contract(withdrawals_contract::ID)
        .await?
        .ok_or_else(|| {
            dash_sdk::Error::MissingDependency(
                "withdrawals contract".to_string(),
                format!("{}", withdrawals_contract::ID),
            )
        })?;
    let query = DocumentQuery::new(contract, withdrawal::NAME)
        .map_err(dash_sdk::Error::from)?
        .with_document_id(&document_id);
    let (document, metadata) = Document::fetch_with_metadata(sdk, query, None).await?;
    let stored = document
        .map(|document| IdentityWithdrawalDocument::try_from_document(&document, sdk.network))
        .transpose()?;
    Ok((stored, metadata))
}

/// Whether `signed` stored the document `stored`, found under its id. Another withdrawal on
/// the same nonce to the same script has the same id; only one of the two executed, and the
/// amounts tell which.
pub(crate) fn is_stored_by(
    stored: &IdentityWithdrawalDocument,
    signed: &IdentityCreditWithdrawalTransition,
) -> bool {
    stored.amount == signed.amount() && stored.core_fee_per_byte == signed.core_fee_per_byte()
}

/// The id of the `withdrawal` document an identity credit withdrawal stores when it executes.
///
/// Drive derives it in `IdentityCreditWithdrawalTransitionActionV0`, for both versions of the
/// transition, from the nonce in big-endian bytes followed by the output script. This must
/// stay the same derivation.
pub(crate) fn withdrawal_document_id(
    identity_id: &Identifier,
    nonce: IdentityNonce,
    output_script: &CoreScript,
) -> Identifier {
    let mut entropy = nonce.to_be_bytes().to_vec();
    entropy.extend_from_slice(output_script.as_bytes());
    Document::generate_document_id_v0(
        &withdrawals_contract::ID,
        identity_id,
        withdrawal::NAME,
        &entropy,
    )
}

#[cfg(test)]
pub(crate) mod tests;
