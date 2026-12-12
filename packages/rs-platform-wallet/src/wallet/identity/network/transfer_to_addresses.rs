//! Transfer identity credits to platform addresses.

use std::collections::BTreeMap;
use std::future::ready;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer_to_addresses::TransferToAddressesWithMetadata;
use dash_sdk::query_types::AddressInfos;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use crate::error::{promote_identity_insufficient_balance_or, PlatformWalletError};

use super::signing_key::{wallet_credit_signing_key, SigningAttempts};
use super::tx_pipeline::SignerRef;
use super::*;

impl IdentityWallet {
    /// Transfer credits from an identity to platform addresses using an external signer.
    ///
    /// Returns `(address_infos, confirmed_sender_balance, proof_height)`.
    pub async fn transfer_credits_to_addresses_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        recipient_addresses: BTreeMap<PlatformAddress, Credits>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, Credits, u64), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.clone_identity(identity_id).await?;
        let signer = &SigningAttempts::new(signer);
        let (identity, recipient_addresses) = (&identity, &recipient_addresses);
        let stopped = &self.sdk.stopped_key_types();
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
                            &self.sdk,
                            recipient_addresses.clone(),
                            Some(&signing_key),
                            &SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(|e| {
                            promote_identity_insufficient_balance_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to transfer credits to addresses: {e}"
                                ))
                            })
                        })
                },
            )
            .await?;

        let proof_height = metadata.height;
        self.persist_confirmed_balance_for(identity_id, new_balance, metadata)
            .await?;

        Ok((address_infos, new_balance, proof_height))
    }
}
