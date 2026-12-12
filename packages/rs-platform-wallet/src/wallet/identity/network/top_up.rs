//! Identity top-up convenience wrapper delegating to [`super::registration`].

use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::prelude::Identifier;
use key_wallet::signer::ExtendedPubKeySigner;

use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::AssetLockFunding;

use super::*;

impl IdentityWallet {
    /// Top up an existing identity's credit balance from this wallet's pooled UTXOs.
    pub async fn top_up_identity<AS>(
        &self,
        identity_id: &Identifier,
        amount_duffs: u64,
        account_index: u32,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(), PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
    {
        self.top_up_identity_with_funding(
            identity_id,
            AssetLockFunding::FromWalletBalance {
                amount_duffs,
                account_index,
                max_fee_duffs: None,
            },
            asset_lock_signer,
            settings,
        )
        .await?;
        Ok(())
    }
}
