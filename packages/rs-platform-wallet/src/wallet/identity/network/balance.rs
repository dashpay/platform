//! Read and persist a managed identity's current Platform credit balance.

use crate::WalletResult;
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
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::BlockTime;

use super::IdentityWallet;

impl IdentityWallet {
    pub(super) async fn identity_snapshot(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Identity> {
        let info = self.core.ledger().read().await.map_err(|_| {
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
    ) -> WalletResult<Credits> {
        let mut info = self.core.ledger().write().await.map_err(|_| {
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
    pub async fn refresh_identity_balance(&self, identity_id: &Identifier) -> WalletResult<u64> {
        {
            let info = self.core.ledger().read().await.map_err(|_| {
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
            let mut info = self.core.ledger().write().await.map_err(|_| {
                PlatformWalletError::WalletNotFound("Wallet info not found".to_string())
            })?;
            self.save_owed_identity_records_in(&mut info);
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

    /// Store the identity records and removals an earlier save was refused
    /// ([`IdentityManager::save_owed`](crate::wallet::identity::IdentityManager)). The wallet's
    /// periodic passes and each balance refresh call it, so a store that refused a change is
    /// handed it again without waiting for the identity to change once more.
    pub(crate) async fn save_owed_identity_records(&self) {
        let owes = self
            .core
            .ledger()
            .read()
            .await
            .is_ok_and(|info| info.identity_manager.owes_the_store());
        if !owes {
            return;
        }
        if let Ok(mut info) = self.core.ledger().write().await {
            self.save_owed_identity_records_in(&mut info);
        }
    }

    fn save_owed_identity_records_in(&self, info: &mut PlatformWalletInfo) {
        let still_owed = info.identity_manager.save_owed(&self.persister);
        if still_owed > 0 {
            tracing::warn!(
                wallet_id = %hex::encode(self.core.wallet_id),
                still_owed,
                "identity records the store refused are still not stored; they are stored \
                 again with the next pass"
            );
        }
    }

    fn persist_refreshed_balance(
        &self,
        managed: &mut ManagedIdentity,
        balance: u64,
        block_time: BlockTime,
    ) -> WalletResult<()> {
        managed.persist_refreshed_balance(balance, block_time, &self.persister)
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    pub(super) async fn persist_proven_owner_balance(
        &self,
        owner_id: &Identifier,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    ) {
        let Some(balance) = owner_balance else {
            return;
        };
        let mut state = self.core.ledger().write().await;
        let Some(managed) = state.as_mut().ok().and_then(|info| {
            info.identity_manager
                .wallet_identity_mut(&self.core.wallet_id, owner_id)
        }) else {
            tracing::debug!(identity = %owner_id,
                "Proven owner balance ignored: identity is not owned by this wallet");
            return;
        };
        managed.persist_confirmed_balance(balance, BlockTime::from(metadata), &self.persister);
    }
}

#[cfg(test)]
mod tests;
