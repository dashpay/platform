//! Transfer credits between identities.

use super::signing_key::SignerRef;
use std::future::ready;

use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use dpp::identity::signer::Signer;

use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer::TransferToIdentityWithWaitResult;

use crate::error::PlatformWalletError;
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

use super::signing_key::{credit_signing_key, wallet_credit_signing_key, SigningAttempts};
use super::*;

impl IdentityWallet {
    /// Transfer credits using an externally-supplied signer.
    ///
    /// Returns what the wait for the transfer established
    /// ([`WriteStep::IdentityCreditTransfer`]).
    pub async fn transfer_credits_with_external_signer<S>(
        &self,
        from_id: &Identifier,
        to_id: &Identifier,
        amount: u64,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Written<()>, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.identity_snapshot(from_id).await?;

        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let stopped = &self.core.sdk.stopped_key_types();
        let waited = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        wallet_credit_signing_key(identity, signer, "a credit transfer", stopped)
                            .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits_with_wait_result(
                            &self.core.sdk,
                            *to_id,
                            amount,
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(PlatformWalletError::signed_write_failure(
                            "Failed to transfer credits",
                        ))
                },
            )
            .await?;

        self.settle_credit_transfer(from_id, waited).await
    }

    /// Records the sender's proved balance of a transfer whose wait returned `waited`, and
    /// hands back what that wait established.
    pub(crate) async fn settle_credit_transfer(
        &self,
        from_id: &Identifier,
        waited: TypedWaitResult<(u64, u64)>,
    ) -> Result<Written<()>, PlatformWalletError> {
        let ((sender_balance, _receiver_balance), wait) = split_typed_wait(waited);

        self.record_credit_balance(from_id, sender_balance, wait.metadata.clone())
            .await?;

        Ok(Written {
            value: (),
            evidence: WriteEvidence::waited(WriteStep::IdentityCreditTransfer, wait),
        })
    }

    /// Transfer credits using an externally-provided identity and signer. Returns the sender's
    /// and the recipient's balances with what the wait for the transfer established
    /// ([`WriteStep::IdentityCreditTransfer`]).
    pub async fn transfer_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<Written<(u64, u64)>, dash_sdk::Error> {
        let signer = &SigningAttempts::new(&signer);
        let stopped = &self.core.sdk.stopped_key_types();
        signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        credit_signing_key(
                            identity,
                            signing_transfer_key_to_use,
                            signer,
                            false,
                            stopped,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits_with_wait_result(
                            &self.core.sdk,
                            to_id,
                            amount,
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                },
            )
            .await
            .map(|waited| Written::waited(WriteStep::IdentityCreditTransfer, waited))
    }
}

#[cfg(test)]
mod tests;
