//! A shield into the shielded pool paid by an asset lock (`ShieldFromAssetLock`, type 18), as a
//! pending operation: what tells the shield's own outcome, and the write of that outcome. Sending
//! it is [`send`].
//!
//! The SDK gives no generic answer for a transition an asset lock pays for, so without a receipt
//! only proved reads of the lock's outpoint and of the nullifiers of the shield's bundles decide.

use dashcore::OutPoint;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

use super::recorded_shield::{ExecutedBundle, ShieldRows};
use super::PlatformWallet;
use crate::outbox::kind::{ApplyError, AssetLockShield, Attribution, DurablyApplied, Evidence};
use crate::outbox::record::{Attempt, OperationState, PendingOperation};
use crate::wallet::asset_lock::unfinished::OutpointRead;
use crate::wallet::shielded::ShieldedActivityStatus;
use crate::WalletResult;

mod send;
pub(in crate::wallet) use send::{
    EarlierLockShields, FundedLockShield, LockShieldBundles, LockShieldRecord, PricedAt,
    SignedLockShield,
};

impl PlatformWallet {
    /// Whether `evidence` shows that the shield `record` holds executed.
    ///
    /// A lock proved used up shows that the shield can no longer execute, and not that it did:
    /// another installation of the wallet can have spent the lock, or this one for something else,
    /// and Platform burns what is left of a lock that was charged for too many failures. The
    /// nullifiers of the shield's bundles tell ([`Self::executed_bundle`]). Where they do not, the
    /// outcome stays unknown, and the record is closed as that.
    ///
    /// A lock that is untouched or holds a rest can still pay for the shield. Nothing read here
    /// tells whose failure a lock with a rest was charged for, and on a network that does not serve
    /// the read of the lock nothing tells anything.
    pub(crate) async fn attribute_shield_from_asset_lock(
        &self,
        shield: &AssetLockShield,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> WalletResult<Attribution> {
        match evidence {
            Evidence::NoGenericAnswer => {}
            // The wait's proof shows the lock used up, not by which transition, and the SDK reads
            // no asset lock, so it never finds this one consumed.
            Evidence::WaitProof { .. } | Evidence::GatesConsumed { .. } => {
                return Ok(Attribution::Unknown)
            }
        }
        let used_up_at = match self.asset_locks().read_outpoint(&shield.out_point).await {
            OutpointRead::Proved {
                state: StoredAssetLockInfo::FullyConsumed,
                height,
                ..
            } => height,
            OutpointRead::Proved {
                state: StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::PartiallyConsumed(_),
                ..
            }
            | OutpointRead::Failed
            | OutpointRead::NotServed => return Ok(Attribution::Unknown),
        };
        let SignedBundles {
            bundles,
            absence_tells,
        } = signed_bundles(shield, record);
        Ok(match self.executed_bundle(&bundles, used_up_at).await? {
            ExecutedBundle::At { height, .. } => Attribution::Landed { height },
            ExecutedBundle::None if absence_tells => Attribution::NotLanded,
            ExecutedBundle::ReadBehind => Attribution::ReadBehind,
            ExecutedBundle::None | ExecutedBundle::Unknown => Attribution::InputConsumed {
                by_height: used_up_at,
            },
        })
    }

    /// Write the outcome of the shield `record` holds to the wallet's state: its lock as used, then
    /// its activity rows. Each step may run again. One that fails is an error, and the record stays
    /// open to be applied again.
    ///
    /// A shield that failed and paid for it leaves its lock the rest of its value, to be resumed.
    /// Platform uses a lock up with the last charge it takes, though, whatever is left of it: that
    /// one is recorded as used when a proved read made now shows it. The other outcomes were told
    /// from a lock proved used up.
    ///
    /// The row of the bundle that executed is left to the shielded scan, which confirms it with the
    /// height and the position of its note. That also holds for a shield paid to another wallet,
    /// whose note the scan recovers with the outgoing viewing key of the account.
    pub(crate) async fn apply_shield_from_asset_lock_outcome(
        &self,
        shield: &AssetLockShield,
        record: &PendingOperation,
        outcome: &OperationState,
    ) -> Result<DurablyApplied, ApplyError> {
        let rows = rows_of(shield, record);
        let applied = match outcome {
            OperationState::Landed { height, .. } => {
                let applied = self.end_lock_of_executed_shield(&shield.out_point).await?;
                self.settle_rows_of_other_bundles(rows, *height).await?;
                return Ok(applied);
            }
            OperationState::CannotLand { .. } | OperationState::Unattributed { .. } => {
                self.store_used_lock(&shield.out_point).await?
            }
            OperationState::FailedPaid { .. } => {
                match self.asset_locks().read_outpoint(&shield.out_point).await {
                    OutpointRead::Proved {
                        state: StoredAssetLockInfo::FullyConsumed,
                        ..
                    } => self.store_used_lock(&shield.out_point).await?,
                    OutpointRead::Proved {
                        state:
                            StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::PartiallyConsumed(_),
                        ..
                    }
                    | OutpointRead::Failed
                    | OutpointRead::NotServed => DurablyApplied::nothing_to_store(),
                }
            }
            OperationState::Abandoned => DurablyApplied::nothing_to_store(),
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => return Err(ApplyError::NotStored),
        };
        self.apply_shield_row_outcome(&rows, outcome, applied).await
    }

    /// Nothing of the shield `record` holds was sent ([`Self::retract_shield_rows`]). Its lock is
    /// as it was.
    pub(crate) async fn retract_shield_from_asset_lock(
        &self,
        shield: &AssetLockShield,
        record: &PendingOperation,
    ) -> Result<DurablyApplied, ApplyError> {
        self.retract_shield_rows(&rows_of(shield, record)).await
    }

    /// Mark the lock at `out_point` as used by a shield that executed. The lock of a wallet drain
    /// completes the drain with it.
    async fn end_lock_of_executed_shield(
        &self,
        out_point: &OutPoint,
    ) -> Result<DurablyApplied, ApplyError> {
        let Some(drain) = self.asset_locks().tracked_operation_id(out_point).await else {
            return self.store_used_lock(out_point).await;
        };
        self.asset_locks()
            .complete_wallet_drain(*out_point, drain)
            .await
            .map_err(|error| ApplyError::Handler(Box::new(error)))?;
        // It is on disk before it shows as complete.
        Ok(DurablyApplied::nothing_to_store())
    }

    /// Store the lock at `out_point`, which Platform proved used up, as used. A wallet drain's ends
    /// in the drain's own flow.
    async fn store_used_lock(&self, out_point: &OutPoint) -> Result<DurablyApplied, ApplyError> {
        // Held until the row is stored, so no other write of it comes in between.
        let mut info = self
            .core()
            .write_info()
            .await
            .map_err(|_| ApplyError::WalletRemoved)?;
        match self.asset_locks().consume_used_lock(&mut info, out_point) {
            Some(changes) => DurablyApplied::from_store(self.persister(), changes),
            None => Ok(DurablyApplied::nothing_to_store()),
        }
    }

    /// Fail the activity rows `rows` of a shield that executed by `height`, apart from the one of
    /// the bundle that did. There are others only when the bundle had to be proved again between
    /// two attempts.
    ///
    /// Where nothing tells which bundle executed, every row reads unknown: the scan still confirms
    /// the one whose note it sees.
    async fn settle_rows_of_other_bundles(
        &self,
        mut rows: ShieldRows,
        height: u64,
    ) -> Result<(), ApplyError> {
        if rows.attempts.len() < 2 {
            return Ok(());
        }
        let executed = self
            .executed_bundle(&rows.attempts, height)
            .await
            .map_err(|error| ApplyError::Handler(Box::new(error)))?;
        let status = match executed {
            ExecutedBundle::At { index, .. } => {
                rows.attempts.remove(index);
                ShieldedActivityStatus::Failed
            }
            ExecutedBundle::ReadBehind => return Err(ApplyError::NotStored),
            ExecutedBundle::None | ExecutedBundle::Unknown => ShieldedActivityStatus::Unknown,
        };
        self.settle_shield_rows(&rows, status).await
    }
}

/// The bundles a shield was signed with, from the stored bytes of its attempts.
struct SignedBundles {
    /// The Orchard actions of each one, in the order they were first signed. Attempts that differ
    /// in the lock's proof or in their signatures only are of one bundle.
    bundles: Vec<Vec<SerializedAction>>,
    /// Whether the shield did not execute when Platform recorded the nullifiers of none of them:
    /// every attempt can be read, and was signed at a protocol version where it records them. A
    /// network that takes one signed at such a version runs that one or a later one by then.
    absence_tells: bool,
}

/// What `record`, which holds `shield`, was signed with.
fn signed_bundles(shield: &AssetLockShield, record: &PendingOperation) -> SignedBundles {
    let mut signed = SignedBundles {
        bundles: Vec::new(),
        absence_tells: true,
    };
    for attempt in &record.attempts {
        let Some(actions) = signed_actions(shield, attempt) else {
            tracing::error!(operation = %record.id, outpoint = %shield.out_point,
                "the stored bytes of a shield are unreadable, or not a shield its asset lock pays \
                 for");
            signed.absence_tells = false;
            continue;
        };
        signed.absence_tells &= PlatformVersion::get(attempt.protocol_version)
            .is_ok_and(records_the_nullifiers_of_a_shield);
        if !signed
            .bundles
            .iter()
            .any(|bundle| nullifiers_of(bundle) == nullifiers_of(&actions))
        {
            signed.bundles.push(actions);
        }
    }
    signed
}

/// The nullifiers of `actions`, which name the bundle they are of.
fn nullifiers_of(actions: &[SerializedAction]) -> Vec<[u8; 32]> {
    actions.iter().map(|action| action.nullifier).collect()
}

/// The Orchard actions `attempt` of `shield` carries.
fn signed_actions(shield: &AssetLockShield, attempt: &Attempt) -> Option<Vec<SerializedAction>> {
    let signed = attempt.transition()?;
    let paid_by = signed.optional_asset_lock_proof()?.out_point()?;
    match signed {
        StateTransition::ShieldFromAssetLock(signed) if paid_by == shield.out_point => {
            Some(signed.actions().to_vec())
        }
        _ => None,
    }
}

/// What `record`, which holds `shield`, tells of the shield's activity rows. A wallet with no
/// shielded account bound when it was signed has none.
fn rows_of(shield: &AssetLockShield, record: &PendingOperation) -> ShieldRows {
    ShieldRows {
        account: shield.shielded_account,
        attempts: if shield.shielded_account.is_some() {
            signed_bundles(shield, record).bundles
        } else {
            Vec::new()
        },
    }
}

/// Whether Platform at `version` records the nullifiers of a shield from an asset lock as it
/// executes: from protocol version 14 on.
fn records_the_nullifiers_of_a_shield(version: &PlatformVersion) -> bool {
    version
        .drive
        .methods
        .state_transitions
        .convert_to_high_level_operations
        .shield_from_asset_lock_transition
        >= 1
}

#[cfg(test)]
mod tests;
