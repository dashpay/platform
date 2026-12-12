//! Transfer identity credits to platform addresses.

use super::signing_key::SignerRef;
use std::collections::BTreeMap;
use std::future::ready;

use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer_to_addresses::TransferToAddressesWithMetadata;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;

use crate::error::PlatformWalletError;

use super::signing_key::{wallet_credit_signing_key, SigningAttempts};
use super::*;

// ---------------------------------------------------------------------------
// Transfer credits to platform addresses
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Transfer credits from an identity to multiple platform
    /// addresses using an externally-supplied signer.
    ///
    /// Signing is routed through the supplied `&S: Signer<IdentityPublicKey>`.
    /// Required for external-signable wallets.
    ///
    /// Returns the proof-attested post-transfer `AddressInfos` for the
    /// recipient addresses alongside the sender's new balance. Prefer the
    /// composite [`PlatformWallet::transfer_credits_to_addresses_with_external_signer`],
    /// which feeds the returned `AddressInfos` through
    /// [`PlatformAddressWallet::reconcile_address_infos`] so recipients
    /// owned by this wallet see their new balance immediately instead of
    /// waiting for the next BLAST sync round.
    ///
    /// [`PlatformWallet::transfer_credits_to_addresses_with_external_signer`]:
    /// crate::wallet::PlatformWallet::transfer_credits_to_addresses_with_external_signer
    /// [`PlatformAddressWallet::reconcile_address_infos`]:
    /// crate::wallet::PlatformAddressWallet::reconcile_address_infos
    pub async fn transfer_credits_to_addresses_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(dash_sdk::query_types::AddressInfos, Credits, u64), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.identity_snapshot(identity_id).await?;

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let (identity, recipient_addresses) = (&identity, &recipient_addresses);
        let stopped = &self.core.sdk.stopped_key_types();
        let (address_infos, new_balance, metadata) = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        wallet_credit_signing_key(
                            identity,
                            signer,
                            "a credit transfer to addresses",
                            stopped,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits_to_addresses_with_metadata(
                            &self.core.sdk,
                            recipient_addresses.clone(),
                            Some(&signing_key),
                            &SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(|e| {
                            // A balance refusal stays typed (FFI code 39) so the host can
                            // word it; a structured key-unavailable signer failure is
                            // preserved so the FFI boundary can still restore code 31;
                            // only other failures get stringified into
                            // `InvalidIdentityData`.
                            crate::error::promote_identity_insufficient_balance_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to transfer credits to addresses: {}",
                                    e
                                ))
                            })
                        })
                },
            )
            .await?;

        let proof_height = metadata.height;

        let new_balance = self
            .record_credit_balance(identity_id, new_balance, metadata)
            .await?;

        // Recipient platform-address balances are reconciled by the
        // composite `PlatformWallet::transfer_credits_to_addresses_with_external_signer`,
        // which routes the returned `AddressInfos` through the
        // platform-address wallet's shared reconciliation seam.
        Ok((address_infos, new_balance, proof_height))
    }
}
