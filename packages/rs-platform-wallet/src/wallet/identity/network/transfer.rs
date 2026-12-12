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

use super::signing_key::{credit_signing_key, wallet_credit_signing_key, SigningAttempts};
use super::*;

// ---------------------------------------------------------------------------
// Credit transfer
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Transfer credits using an externally-supplied signer.
    ///
    /// Signing is routed through the supplied `&S: Signer<IdentityPublicKey>`.
    /// Required for external-signable wallets (no seed Rust-side, e.g.
    /// watch-only wallets where the seed lives in iOS Keychain) and
    /// the architecturally correct path per `swift-sdk/CLAUDE.md`.
    ///
    /// The identity is still looked up from the in-process
    /// `IdentityManager` so the local balance bookkeeping in
    /// `ManagedIdentity` stays consistent with on-chain reality and
    /// the persister observes the new balance via the snapshot
    /// changeset.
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

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let stopped = &self.core.sdk.stopped_key_types();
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
                            &self.core.sdk,
                            *to_id,
                            amount,
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(|e| {
                            // Preserve a structured key-unavailable signer failure so the
                            // FFI boundary can still restore code 31; only genuine
                            // operation failures get stringified into `InvalidIdentityData`.
                            crate::error::preserve_signer_key_unavailable_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to transfer credits: {}",
                                    e
                                ))
                            })
                        })
                },
            )
            .await?;

        // Update the sender's balance and queue the snapshot so the
        // change survives relaunch + reaches Swift via the persister.
        self.record_credit_balance(from_id, sender_balance, metadata)
            .await?;

        Ok(())
    }

    /// Transfer credits using an externally-provided identity and signer.
    ///
    /// Unlike [`Self::transfer_credits_with_external_signer`], this method does
    /// **not** look up the identity in the internal `IdentityManager`. The
    /// caller supplies the `Identity` and a `Signer` directly.
    ///
    /// Returns `(sender_balance, receiver_balance)` after the transfer.
    pub async fn transfer_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, u64), dash_sdk::Error> {
        // A key the wallet chose itself and the signer reports unavailable when asked to
        // sign is passed over, and the next eligible key signs: nothing was sent with the
        // first. A key the caller named is never replaced.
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
