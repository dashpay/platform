//! Transfer credits between identities.

use std::future::ready;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer::{
    TransferToIdentity, TransferToIdentityWithMetadata,
};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;

use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};

use super::signing_key::{credit_signing_key, wallet_credit_signing_key, SigningAttempts};
use super::tx_pipeline::SignerRef;
use super::*;

impl IdentityWallet {
    /// Transfer credits from a wallet identity to `to_id` using an external signer, persisting
    /// the confirmed sender balance.
    pub async fn transfer_credits_with_external_signer<S>(
        &self,
        from_id: &Identifier,
        to_id: &Identifier,
        amount: u64,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.clone_identity(from_id).await?;
        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let stopped = &self.sdk.stopped_key_types();
        let ((sender_balance, _receiver_balance), metadata) = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        wallet_credit_signing_key(identity, signer, "a credit transfer", stopped)
                            .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits_with_metadata(
                            &self.sdk,
                            *to_id,
                            amount,
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(|e| {
                            preserve_signer_key_unavailable_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to transfer credits: {e}"
                                ))
                            })
                        })
                },
            )
            .await?;

        self.persist_confirmed_balance_for(from_id, sender_balance, metadata)
            .await?;
        Ok(())
    }

    /// Transfer credits using an externally-provided `Identity` and `Signer`, returning
    /// `(sender_balance, receiver_balance)`.
    pub async fn transfer_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, u64), dash_sdk::Error> {
        let signer = &SigningAttempts::new(&signer);
        let stopped = &self.sdk.stopped_key_types();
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
                        .transfer_credits(
                            &self.sdk,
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
    }
}
