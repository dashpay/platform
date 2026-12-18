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

use super::signing_key::SigningAttempts;
use super::signing_requirement::SigningRequirement;
use super::*;

impl IdentityWallet {
    /// Transfer credits from an identity to multiple platform
    /// addresses using an externally-supplied signer.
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

        let signer = &SigningAttempts::new(signer);
        let (identity, recipient_addresses) = (&identity, &recipient_addresses);
        let stopped = &self.core.sdk.stopped_key_types();
        let (address_infos, new_balance, metadata) = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        SigningRequirement::credit_transfer()
                            .select_or_refuse(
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
                            crate::error::promote_identity_insufficient_balance_or(
                                e,
                                PlatformWalletError::identity_failure(
                                    "Failed to transfer credits to addresses",
                                ),
                            )
                        })
                },
            )
            .await?;

        let proof_height = metadata.height;

        let new_balance = self
            .record_credit_balance(identity_id, new_balance, metadata)
            .await?;

        Ok((address_infos, new_balance, proof_height))
    }
}
