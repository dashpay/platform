//! Completing a wallet drain from what Platform proves about its asset lock.
//!
//! A node's report that the lock is already consumed carries no proof. Completing a drain drops the
//! lock's proof and ends every resume of it, so the report alone completes nothing: it only prompts
//! a proved read of the outpoint. A drain whose lock is not proved used up stays pending, with its
//! row and its proof, and can be resumed.

use std::time::Duration;

use dashcore::OutPoint;
use tokio::time::timeout;

use super::{LockReconciliation, OutpointRead};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::manager::AssetLockManager;
use crate::WalletResult;

/// How long a drain waits for the read of its outpoint. The caller holds the wallet's shielded
/// funding lock meanwhile, and a read that takes longer is a failed one: the drain stays pending.
const WALLET_DRAIN_OUTPOINT_READ_TIMEOUT: Duration = Duration::from_secs(15);

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Reconcile the drain `operation_id` with the state Platform proves for its lock at
    /// `out_point`: a lock proved used up completes the drain.
    pub(crate) async fn reconcile_wallet_drain(
        &self,
        out_point: &OutPoint,
        operation_id: [u8; 16],
    ) -> WalletResult<LockReconciliation> {
        let read = timeout(
            WALLET_DRAIN_OUTPOINT_READ_TIMEOUT,
            self.read_outpoint(out_point),
        )
        .await
        .unwrap_or_else(|_| {
            tracing::warn!(
                outpoint = %out_point,
                "the read of a wallet drain's asset lock on Platform took too long"
            );
            OutpointRead::Failed
        });
        let settled = match read {
            OutpointRead::Proved { state, .. } => {
                self.settle_proved_state(out_point, &state).await?
            }
            OutpointRead::Failed => LockReconciliation::ReadFailed,
            OutpointRead::NotServed => LockReconciliation::NotServed,
        };
        if matches!(settled, LockReconciliation::Consumed { .. }) {
            self.complete_wallet_drain(*out_point, operation_id).await?;
        }
        Ok(settled)
    }

    /// Settle the drain `operation_id` after a node reported its lock at `out_point` consumed.
    /// `Ok` means that Platform proved it and the drain is complete; otherwise the outcome is
    /// [`PlatformWalletError::TransactionBroadcastUnconfirmed`] and the drain stays pending.
    pub(crate) async fn settle_reported_drain_consumption(
        &self,
        out_point: &OutPoint,
        operation_id: [u8; 16],
    ) -> WalletResult<()> {
        let unproved = match self.reconcile_wallet_drain(out_point, operation_id).await? {
            LockReconciliation::Consumed { .. } => return Ok(()),
            LockReconciliation::Unconsumed => {
                "a node reported the drain's asset lock consumed, but Platform proves that it still \
                 holds value; the operation stays pending"
            }
            LockReconciliation::ReadFailed | LockReconciliation::NotServed => {
                "a node reported the drain's asset lock consumed and Platform did not prove it; the \
                 operation stays pending"
            }
        };
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
            unproved.into(),
        ))
    }
}
