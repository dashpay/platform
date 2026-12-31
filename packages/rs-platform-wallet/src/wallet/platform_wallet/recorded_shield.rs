//! What the shields of public credits share once they are pending operations: the viewing keys
//! their note is made with, what their nullifiers tell of the outcome, and the activity row that
//! outcome leaves.

use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{ShieldedNullifierStatuses, ShieldedNullifiersQuery};
use dpp::shielded::SerializedAction;

use super::PlatformWallet;
use crate::error::PlatformWalletError;
use crate::outbox::kind::{ApplyError, Attribution, DurablyApplied};
use crate::outbox::record::OperationState;
use crate::wallet::shielded::operations::settle_shield_row;
use crate::wallet::shielded::{AccountViewingKeys, ShieldedActivityStatus};
use crate::WalletResult;

impl PlatformWallet {
    /// The viewing keys of the bound shielded account `account`.
    pub(super) async fn bound_account_keys(
        &self,
        account: u32,
    ) -> WalletResult<AccountViewingKeys> {
        let keys = self.shielded().keys.read().await;
        keys.as_ref()
            .ok_or(PlatformWalletError::ShieldedNotBound)?
            .get(&account)
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::ShieldedKeyDerivation(format!(
                    "shielded account {account} not bound"
                ))
            })
    }

    /// Whether the nullifiers of `actions` show that the shield they are of executed, once the
    /// nonces it was signed with are proved used by the block `consumed_by_height`.
    ///
    /// A shield spends dummy notes that are drawn anew for every bundle, so the nullifiers it
    /// carries name it: Platform records them when it executes, and nothing else records them.
    /// When they are absent in a block at or past the one that shows the nonces used, nothing was
    /// shielded, and another transition used them. That holds only where Platform records the
    /// nullifiers of the shield, which is for the caller to know.
    pub(super) async fn attribute_by_nullifiers(
        &self,
        actions: &[SerializedAction],
        consumed_by_height: u64,
    ) -> WalletResult<Attribution> {
        let own: Vec<[u8; 32]> = actions.iter().map(|action| action.nullifier).collect();
        let (statuses, metadata) = ShieldedNullifierStatuses::fetch_with_metadata(
            self.sdk(),
            ShieldedNullifiersQuery(own.clone()),
            None,
        )
        .await?;
        let statuses = statuses.unwrap_or_default().0;
        let mut recorded = 0;
        for nullifier in &own {
            let status = statuses
                .iter()
                .find(|status| status.nullifier == *nullifier)
                .ok_or_else(|| {
                    dash_sdk::Error::InvalidProvedResponse(format!(
                        "the proven nullifier statuses leave out nullifier {}",
                        hex::encode(nullifier)
                    ))
                })?;
            recorded += usize::from(status.is_spent);
        }
        Ok(if recorded == own.len() && recorded > 0 {
            Attribution::Landed {
                height: metadata.height,
            }
        } else if metadata.height < consumed_by_height {
            // A node behind the block that used the nonces shows the pool from before it, which
            // tells nothing. Asked again, however old the record is.
            Attribution::ReadBehind
        } else if recorded == 0 && !own.is_empty() {
            Attribution::NotLanded
        } else {
            Attribution::Unknown
        })
    }

    /// Give the activity row of the shield that carries `actions` what `outcome` came to, once
    /// `applied` holds what the outcome changed of the credits that paid. With no `actions`
    /// nothing tells which row it was.
    ///
    /// The row of a shield that executed is left to the shielded scan, which confirms it with the
    /// height and the position of its note. Any other outcome is one no scan ever tells, so the
    /// row gets it here. While the wallet is not bound its rows are out of reach, and the record
    /// stays open until they are not.
    pub(super) async fn apply_shield_row_outcome(
        &self,
        actions: Option<&[SerializedAction]>,
        outcome: &OperationState,
        applied: DurablyApplied,
    ) -> Result<DurablyApplied, ApplyError> {
        let status = match outcome {
            OperationState::FailedPaid { .. } | OperationState::CannotLand { .. } => {
                ShieldedActivityStatus::Failed
            }
            OperationState::Unattributed { .. } | OperationState::Abandoned => {
                ShieldedActivityStatus::Unknown
            }
            OperationState::Landed { .. } => return Ok(applied),
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => return Err(ApplyError::NotStored),
        };
        let Some(actions) = actions else {
            return Ok(applied);
        };
        let accounts = self.shielded().keys.read().await.clone();
        let (Some(coordinator), Some(accounts)) = (self.bound_coordinator(), accounts) else {
            return Err(ApplyError::NotStored);
        };
        if settle_shield_row(
            &coordinator,
            self.persister(),
            self.wallet_id(),
            &accounts,
            actions,
            status,
        )
        .await
        {
            Ok(applied)
        } else {
            Err(ApplyError::NotStored)
        }
    }
}

#[cfg(test)]
pub(crate) mod fixture;
