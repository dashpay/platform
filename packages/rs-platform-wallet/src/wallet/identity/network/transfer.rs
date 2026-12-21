//! Transfer credits between identities.

use super::signing_key::SignerRef;
use std::future::ready;

use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use dpp::identity::signer::Signer;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer::{
    TransferToIdentity, TransferToIdentityWithMetadata,
};

use crate::error::PlatformWalletError;

use super::signing_key::{credit_signing_key, SigningAttempts};
use super::signing_requirement::{switches_for_check, SigningRequirement};
use super::*;

impl IdentityWallet {
    /// Transfer credits using an externally-supplied signer.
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
        let identity = self.identity_snapshot(from_id).await?;

        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let stopped = &self.core.sdk.stopped_key_types();
        let ((sender_balance, _receiver_balance), metadata) = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        SigningRequirement::credit_transfer()
                            .select_or_refuse(identity, signer, "a credit transfer", stopped)
                            .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits_with_metadata(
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

        self.record_credit_balance(from_id, sender_balance, metadata)
            .await?;

        Ok(())
    }

    /// Transfer credits using an externally-provided identity and signer.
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
        let stopped = &self.core.sdk.stopped_key_types();
        let switches = &match signing_transfer_key_to_use {
            Some(key) => switches_for_check(&self.core.sdk, key).await,
            None => None,
        };
        signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        credit_signing_key(
                            identity,
                            signing_transfer_key_to_use,
                            signer,
                            &SigningRequirement::credit_transfer(),
                            stopped,
                            switches.as_ref(),
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits(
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
    }
}
