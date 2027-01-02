//! What the shields of public credits share once they are pending operations: the viewing keys
//! their note is made with, what their nullifiers tell of the outcome, and the activity row that
//! outcome leaves.

use std::collections::BTreeMap;
use std::sync::Arc;

use dash_sdk::platform::transition::batch::VerifiedTransactionReceipt;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::{ShieldedNullifierStatuses, ShieldedNullifiersQuery};
use dpp::shielded::SerializedAction;

use super::PlatformWallet;
use crate::error::PlatformWalletError;
use crate::outbox::kind::{ApplyError, Attribution, DurablyApplied};
use crate::outbox::record::OperationState;
use crate::wallet::shielded::operations::{
    charged_fee, record_charged_fee, settle_shield_row, shield_row_ids,
};
use crate::wallet::shielded::{
    AccountViewingKeys, NetworkShieldedCoordinator, ShieldedActivityStatus, SubwalletId,
};
use crate::WalletResult;

/// What a recorded shield tells of its activity rows.
pub(super) struct ShieldRows {
    /// The shielded account they are of, as the record names it. A record an earlier build wrote
    /// names none: a row is then looked for in every bound account that sees an output.
    pub(super) account: Option<u32>,
    /// The Orchard actions of each bundle the shield was signed with, from the stored bytes. Only a
    /// shield paid by an asset lock can have more than one: the others take no further attempt.
    /// With none, nothing tells which rows they are, or there are none.
    pub(super) attempts: Vec<Vec<SerializedAction>>,
}

/// Which bundle of a shield Platform shows executed, of those it was signed with. At most one can:
/// they spend the same thing.
pub(super) enum ExecutedBundle {
    /// The one at `index`, by `height`.
    At { index: usize, height: u64 },
    /// None of them: Platform had recorded the nullifiers of none.
    None,
    /// The node that answered is behind the height asked for, so its answer tells nothing.
    ReadBehind,
    /// Nothing tells.
    Unknown,
}

impl PlatformWallet {
    /// The viewing keys of the bound shielded account `account`.
    pub(in crate::wallet) async fn bound_account_keys(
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

    /// Which of `bundles` the nullifiers Platform recorded by `consumed_by_height` or later show
    /// executed ([`Self::attribute_by_nullifiers`]). That none did is for the caller to believe
    /// only where Platform records them.
    pub(super) async fn executed_bundle(
        &self,
        bundles: &[Vec<SerializedAction>],
        consumed_by_height: u64,
    ) -> WalletResult<ExecutedBundle> {
        let mut told = if bundles.is_empty() {
            ExecutedBundle::Unknown
        } else {
            ExecutedBundle::None
        };
        for (index, actions) in bundles.iter().enumerate() {
            match self
                .attribute_by_nullifiers(actions, consumed_by_height)
                .await?
            {
                Attribution::Landed { height } => {
                    return Ok(ExecutedBundle::At { index, height });
                }
                Attribution::NotLanded => {}
                Attribution::ReadBehind => told = ExecutedBundle::ReadBehind,
                Attribution::Unknown
                | Attribution::InputConsumed { .. }
                | Attribution::FailedPaid { .. }
                | Attribution::AttemptFailedPaid { .. } => {
                    if !matches!(told, ExecutedBundle::ReadBehind) {
                        told = ExecutedBundle::Unknown;
                    }
                }
            }
        }
        Ok(told)
    }

    /// Give the activity rows of a recorded shield what `outcome` came to, once `applied` holds
    /// what the outcome changed of the credits that paid.
    ///
    /// The row of a shield that executed is left to the shielded scan, which confirms it with the
    /// height and the position of its note. Any other outcome is one no scan ever tells, so the row
    /// gets it here, and until the host has it the record stays open ([`settle_shield_row`]).
    pub(super) async fn apply_shield_row_outcome(
        &self,
        rows: &ShieldRows,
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
        self.settle_shield_rows(rows, status).await?;
        Ok(applied)
    }

    /// Nothing of a recorded shield was sent, and its record is about to be withdrawn: its activity
    /// rows, which the host was given as the dispatch was claimed, read failed.
    pub(super) async fn retract_shield_rows(
        &self,
        rows: &ShieldRows,
    ) -> Result<DurablyApplied, ApplyError> {
        self.settle_shield_rows(rows, ShieldedActivityStatus::Failed)
            .await?;
        Ok(DurablyApplied::nothing_to_store())
    }

    /// Give the activity row of a shield that executed the fee that `executed`, its block result,
    /// proves. This goes before what the outcome changed of the credits that paid: that can fail,
    /// and the look that writes it later may find no block result.
    ///
    /// Nothing waits for it: without a block result, with the account of the row out of reach or
    /// its rows cleared, the row has no fee and the record closes all the same. Nor is a fee
    /// written for a record that does not name the account.
    pub(super) async fn record_shield_fee(
        &self,
        rows: &ShieldRows,
        executed: Option<VerifiedTransactionReceipt>,
    ) {
        let (Some(fee), Some(_)) = (charged_fee(executed), rows.account) else {
            return;
        };
        match self.reach_shield_rows(rows).await {
            Ok((coordinator, rows)) => {
                for (id, entry_id) in rows {
                    record_charged_fee(
                        coordinator.store(),
                        Some(self.persister()),
                        id,
                        &entry_id,
                        fee,
                    )
                    .await;
                }
            }
            Err(error) => {
                tracing::debug!(%error, "the fee of a shield is not in its activity row")
            }
        }
    }

    /// Give every one of `rows` the status `status`, durably.
    pub(super) async fn settle_shield_rows(
        &self,
        rows: &ShieldRows,
        status: ShieldedActivityStatus,
    ) -> Result<(), ApplyError> {
        if rows.attempts.is_empty() {
            return Ok(());
        }
        let (coordinator, rows) = self.reach_shield_rows(rows).await?;
        let mut settled = true;
        for (id, entry_id) in rows {
            settled &=
                settle_shield_row(&coordinator, self.persister(), id, &entry_id, status).await;
        }
        if settled {
            Ok(())
        } else {
            Err(ApplyError::NotStored)
        }
    }

    /// Where `rows` are: the coordinator whose store has them, and each one's account and id.
    ///
    /// An error while a row is out of reach, as its account is not bound or its rows are not
    /// restored yet: a row that is missing then tells nothing.
    async fn reach_shield_rows(
        &self,
        ShieldRows { account, attempts }: &ShieldRows,
    ) -> Result<
        (
            Arc<NetworkShieldedCoordinator>,
            Vec<(SubwalletId, [u8; 32])>,
        ),
        ApplyError,
    > {
        let out_of_reach = || match account {
            Some(account) => ApplyError::ShieldedAccountNotBound { account: *account },
            None => ApplyError::NotStored,
        };
        let accounts = {
            let bound = self.shielded().keys.read().await;
            match (bound.as_ref(), account) {
                (Some(bound), Some(named)) => bound
                    .get(named)
                    .map(|keys| BTreeMap::from([(*named, keys.clone())])),
                (Some(bound), None) => Some(bound.clone()),
                (None, _) => None,
            }
        };
        let (Some(coordinator), Some(accounts)) = (self.bound_coordinator(), accounts) else {
            return Err(out_of_reach());
        };
        let mut rows = Vec::new();
        for (index, keys) in &accounts {
            let id = SubwalletId::new(self.wallet_id(), *index);
            let seen = shield_row_ids(attempts, keys);
            // An account no one named is asked about only when it sees the shield.
            if (account.is_some() || !seen.is_empty()) && !coordinator.watches(id).await {
                return Err(out_of_reach());
            }
            rows.extend(seen.into_iter().map(|entry_id| (id, entry_id)));
        }
        Ok((coordinator, rows))
    }
}

#[cfg(test)]
pub(crate) mod fixture;
