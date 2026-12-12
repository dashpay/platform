//! Transfer identity credits to platform addresses.

use std::collections::BTreeMap;

use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer_to_addresses::TransferToAddressesWithMetadata;

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;

use crate::error::PlatformWalletError;

use super::signing_key::{credit_signing_key, SignerRef};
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

        let (address_infos, new_balance, metadata) = identity
            .transfer_credits_to_addresses_with_metadata(
                &self.core.sdk,
                recipient_addresses,
                Some(credit_signing_key(&identity, None, signer, false)?),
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
            })?;

        let proof_height = metadata.height;

        let new_balance = self
            .record_credit_balance(identity_id, new_balance, metadata)
            .await?;

        Ok((address_infos, new_balance, proof_height))
    }
}
