//! Read and persist a managed identity's current Platform credit balance.

use std::time::Duration;

use crate::WalletResult;
use dash_sdk::dapi_client::CanRetry;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{IdentityBalance, IdentityBalanceAndRevision};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use tokio::time::{sleep, timeout};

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
}

/// How many times a balance is read after an operation while the answers are older than it or the
/// read fails in a way another one may not.
const BALANCE_REFRESH_ATTEMPTS: u32 = 3;

const BALANCE_REFRESH_DELAY: Duration = Duration::from_secs(1);

/// The longest an operation that already succeeded waits for its balance refresh.
const BALANCE_REFRESH_TIMEOUT: Duration = Duration::from_secs(10);

/// A request the SDK accepts no answer to from below the highest block it has seen. A balance
/// query may be answered from one block below, which can be the block before the operation.
const NO_HEIGHT_TOLERANCE_METHOD: &str = "get_addresses_infos";

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Fetch the balance directly from Platform and persist it for this wallet.
    ///
    /// Uses the dedicated balance query rather than the local identity snapshot.
    /// No keys, signatures, or state transitions are required. Network failure
    /// leaves the previous balance untouched; persistence failures are returned.
    pub async fn refresh_identity_balance(&self, identity_id: &Identifier) -> WalletResult<u64> {
        self.ensure_wallet_identity(identity_id).await?;
        let (balance, metadata) = self.fetch_identity_balance(identity_id).await?;
        self.store_fetched_balance(identity_id, balance, metadata)
            .await
    }

    /// Read the credit balance and the revision of `identity_id` with one proof and store the
    /// balance as [`Self::refresh_identity_balance`] does. Returns whether Platform holds a
    /// later revision than the wallet, which means its keys changed and
    /// [`Self::refresh_identity`] has to read them, and the height the answer was proved at.
    ///
    /// The background read of an identity: the identity coordinator runs it on its timer and
    /// when a state transition match says the identity's balance may have changed.
    pub(crate) async fn refresh_balance_and_revision(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<(bool, u64)> {
        self.ensure_wallet_identity(identity_id).await?;
        let (state, metadata) =
            IdentityBalanceAndRevision::fetch_with_metadata(&self.core.sdk, *identity_id, None)
                .await?;
        let (balance, revision) = state.ok_or(PlatformWalletError::IdentityBalanceUnavailable(
            *identity_id,
        ))?;
        let proved_at = metadata.height;
        self.store_fetched_balance(identity_id, balance, metadata)
            .await?;
        let info = self.core.ledger().read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound("Wallet info not found".to_string())
        })?;
        let revision_ahead = info
            .identity_manager
            .wallet_identity(&self.core.wallet_id, identity_id)
            .is_some_and(|managed| revision > managed.identity.revision());
        Ok((revision_ahead, proved_at))
    }

    /// Bring the credit balance of `identity_id` up to date after an operation it paid for, when
    /// the operation `succeeded`.
    ///
    /// The operation is already on Platform, so nothing here is reported to the caller: a failed
    /// refresh is logged and the previous balance stays until the next one. An identity this
    /// wallet does not own is skipped.
    pub(crate) async fn refresh_balance_after_operation(
        &self,
        identity_id: &Identifier,
        succeeded: bool,
    ) {
        if !succeeded {
            return;
        }
        let refresh = Box::pin(self.refresh_balance_to_latest_seen_block(identity_id));
        match timeout(BALANCE_REFRESH_TIMEOUT, refresh).await {
            Ok(Ok(_)) => {}
            Ok(Err(PlatformWalletError::IdentityNotFound(_))) => {
                tracing::debug!(identity = %identity_id,
                    "Balance not refreshed after an operation: identity is not owned by this wallet");
            }
            Ok(Err(error)) => {
                tracing::warn!(identity = %identity_id, %error,
                    "The operation succeeded but refreshing the identity balance failed");
            }
            Err(_) => {
                tracing::warn!(identity = %identity_id,
                    "The operation succeeded but refreshing the identity balance timed out");
            }
        }
    }

    /// [`Self::refresh_identity_balance`], taking only an answer from the highest block the SDK
    /// has seen or later. Waiting for an operation's result raises that block to the one its
    /// proof is of, so a node still behind the operation cannot answer with the balance from
    /// before it.
    async fn refresh_balance_to_latest_seen_block(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<u64> {
        self.ensure_wallet_identity(identity_id).await?;
        let mut attempt = 1;
        loop {
            let failure = match self.fetch_identity_balance(identity_id).await {
                Ok((balance, metadata)) => match self
                    .core
                    .sdk
                    .verify_response_metadata(NO_HEIGHT_TOLERANCE_METHOD, &metadata)
                {
                    Ok(()) => {
                        return self
                            .store_fetched_balance(identity_id, balance, metadata)
                            .await;
                    }
                    Err(stale) => stale.into(),
                },
                Err(PlatformWalletError::Sdk(error)) if error.can_retry() => error.into(),
                Err(error) => return Err(error),
            };
            if attempt == BALANCE_REFRESH_ATTEMPTS {
                return Err(failure);
            }
            tracing::debug!(identity = %identity_id, attempt, error = %failure,
                "Reading the identity balance again");
            attempt += 1;
            sleep(BALANCE_REFRESH_DELAY).await;
        }
    }

    async fn ensure_wallet_identity(&self, identity_id: &Identifier) -> WalletResult<()> {
        let info = self.core.ledger().read().await.map_err(|_| {
            PlatformWalletError::WalletNotFound("Wallet info not found".to_string())
        })?;
        info.identity_manager
            .wallet_identity(&self.core.wallet_id, identity_id)
            .map(|_| ())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    async fn fetch_identity_balance(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<(Credits, ResponseMetadata)> {
        let (balance, metadata) =
            IdentityBalance::fetch_with_metadata(&self.core.sdk, *identity_id, None).await?;
        let balance = balance.ok_or(PlatformWalletError::IdentityBalanceUnavailable(
            *identity_id,
        ))?;
        Ok((balance, metadata))
    }

    /// Persist a fetched balance unless a newer one is held, and return the balance kept.
    async fn store_fetched_balance(
        &self,
        identity_id: &Identifier,
        balance: Credits,
        metadata: ResponseMetadata,
    ) -> WalletResult<Credits> {
        let mut info = self.core.ledger().write().await.map_err(|_| {
            PlatformWalletError::WalletNotFound("Wallet info not found".to_string())
        })?;
        self.save_owed_identity_records_in(&mut info);
        let managed = info
            .identity_manager
            .wallet_identity_mut(&self.core.wallet_id, identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        self.persist_refreshed_balance(managed, balance, BlockTime::from(metadata))?;
        Ok(managed.identity.balance())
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
