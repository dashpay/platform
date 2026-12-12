//! Read and persist a managed identity's current Platform credit balance.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::BlockTime;

use super::IdentityWallet;

impl IdentityWallet {
    pub(super) async fn identity_snapshot(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        let manager = self.core.wallet_manager.read().await;
        let info = manager
            .get_wallet_info(&self.core.wallet_id)
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
        info.identity_manager
            .identity(identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    pub(super) async fn record_credit_balance(
        &self,
        identity_id: &Identifier,
        balance: Credits,
        metadata: ResponseMetadata,
    ) -> Result<Credits, PlatformWalletError> {
        let mut manager = self.core.wallet_manager.write().await;
        let info = manager
            .get_wallet_info_mut(&self.core.wallet_id)
            .ok_or_else(|| {
                PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
        Ok(match info.identity_manager.identity_mut(identity_id) {
            Some(managed) => managed.persist_confirmed_balance(
                balance,
                BlockTime::from(metadata),
                &self.persister,
            ),
            None => balance,
        })
    }

    /// Fetch the balance directly from Platform and persist it for this wallet.
    ///
    /// Uses the dedicated balance query rather than the local identity snapshot.
    /// No keys, signatures, or state transitions are required. Network failure
    /// leaves the previous balance untouched; persistence failures are returned.
    pub async fn refresh_identity_balance(
        &self,
        identity_id: &Identifier,
    ) -> Result<u64, PlatformWalletError> {
        {
            let wm = self.core.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.core.wallet_id).ok_or_else(|| {
                PlatformWalletError::WalletNotFound("Wallet info not found".to_string())
            })?;
            if info
                .identity_manager
                .wallet_identity(&self.core.wallet_id, identity_id)
                .is_none()
            {
                return Err(PlatformWalletError::IdentityNotFound(*identity_id));
            }
        }

        let (balance, metadata) =
            IdentityBalance::fetch_with_metadata(&self.core.sdk, *identity_id, None).await?;
        let balance = balance.ok_or(PlatformWalletError::IdentityBalanceUnavailable(
            *identity_id,
        ))?;

        let current_balance = {
            let mut wm = self.core.wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&self.core.wallet_id)
                .ok_or_else(|| {
                    PlatformWalletError::WalletNotFound("Wallet info not found".to_string())
                })?;
            // Recheck after the network await: never recreate a removed identity.
            let managed = info
                .identity_manager
                .wallet_identity_mut(&self.core.wallet_id, identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

            self.persist_refreshed_balance(
                managed,
                balance,
                BlockTime::new(
                    metadata.height,
                    metadata.core_chain_locked_height,
                    metadata.time_ms,
                ),
            )?;
            managed.identity.balance()
        };

        Ok(current_balance)
    }

    // The manager write lock must cover persistence and publication together.
    fn persist_refreshed_balance(
        &self,
        managed: &mut ManagedIdentity,
        balance: u64,
        block_time: BlockTime,
    ) -> Result<(), PlatformWalletError> {
        managed.persist_refreshed_balance(balance, block_time, &self.persister)
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Keep the balance a document write's proof carried for the document's
    /// owner. From protocol version 14 that proof holds the owner's balance
    /// after the write, a snapshot at the block of `metadata`; `None`, a proof
    /// made at an earlier version, leaves the balance as it is.
    ///
    /// Only an identity of this wallet takes it: the persister keeps the
    /// balance watermark only for wallet-owned identities, and an identity
    /// removed while the write was in flight is not recreated. The write has
    /// already happened on Platform, so a cache failure is logged and the
    /// snapshot retained for a retry, never returned as an error.
    pub(super) async fn persist_proven_owner_balance(
        &self,
        owner_id: &Identifier,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    ) {
        let Some(balance) = owner_balance else {
            return;
        };
        let mut wm = self.core.wallet_manager.write().await;
        let Some(managed) = wm
            .get_wallet_info_mut(&self.core.wallet_id)
            .and_then(|info| {
                info.identity_manager
                    .wallet_identity_mut(&self.core.wallet_id, owner_id)
            })
        else {
            tracing::debug!(identity = %owner_id,
                "Proven owner balance ignored: identity is not owned by this wallet");
            return;
        };
        managed.persist_confirmed_balance(balance, BlockTime::from(metadata), &self.persister);
    }
}

#[cfg(test)]
mod tests;
