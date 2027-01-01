//! The note a shield of public credits pays into the pool, and the activity row of that shield:
//! what a shield from Platform addresses and one from an identity share, and the row of one an
//! asset lock pays for. Sending them and settling their outcome belong to the wallet's pending
//! operations.

use std::sync::Arc;

use dpp::fee::Credits;
use dpp::shielded::SerializedAction;
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::PaymentAddress;
use tokio::sync::RwLock;
use tracing::warn;

use super::activity_log::{
    queue_pending_row, record_activity_status, shielded_actions, stage_pending_activity,
    store_activity_row,
};
use super::{resolve_shield_recipient, ShieldRecipient};
use crate::error::PlatformWalletError;
use crate::wallet::persister::WalletPersister;
use crate::wallet::shielded::activity_recorder::{
    classify_paid_shield, non_zero_memo, visible_output_cmxs, with_status, LiveEntryParams,
};
use crate::wallet::shielded::keys::AccountViewingKeys;
use crate::wallet::shielded::{
    compute_activity_id, NetworkShieldedCoordinator, ShieldedActivityEntry, ShieldedActivityKind,
    ShieldedActivityStatus, ShieldedStore, SubwalletId,
};
use crate::WalletResult;

/// What a shield pays into the pool, and for which of the wallet's accounts.
#[derive(Clone)]
pub(in crate::wallet) struct ShieldOutput {
    pub(super) id: SubwalletId,
    pub(super) keys: AccountViewingKeys,
    pub(super) recipient: ShieldRecipient,
    pub(super) amount: Credits,
    pub(super) memo: [u8; 36],
}

impl ShieldOutput {
    /// `amount` paid to `recipient`, or to the default address of the account `id` with none:
    /// `to_self` is the kind of that shield's row. `keys` are that account's.
    pub(in crate::wallet) fn new(
        id: SubwalletId,
        keys: AccountViewingKeys,
        recipient: Option<&PaymentAddress>,
        to_self: ShieldedActivityKind,
        amount: Credits,
        memo: [u8; 36],
    ) -> WalletResult<Self> {
        let recipient = resolve_shield_recipient(&keys, recipient, to_self)
            .map_err(PlatformWalletError::before_dispatch)?;
        Ok(Self {
            id,
            keys,
            recipient,
            amount,
            memo,
        })
    }

    /// Save the Pending activity row of `signed` in memory ([`stage_pending_activity`]).
    pub(in crate::wallet) async fn stage_row<S: ShieldedStore>(
        &self,
        store: &Arc<RwLock<S>>,
        signed: &StateTransition,
    ) -> WalletResult<StagedShieldRow> {
        let entry = stage_pending_activity(
            store,
            self.id,
            &self.keys,
            LiveEntryParams {
                kind: self.recipient.kind.clone(),
                direction: self.recipient.direction,
                amount: self.amount,
                // Known once Platform charged it (`record_charged_fee`).
                fee: None,
                counterparty: self.recipient.counterparty.clone(),
                memo: non_zero_memo(&self.memo),
                actions: shielded_actions(signed),
                spent_notes: &[],
            },
        )
        .await?;
        if entry.is_none() {
            return Err(PlatformWalletError::ShieldedBuildError(
                "the shield produced no wallet-visible activity entry".to_string(),
            ));
        }
        Ok(StagedShieldRow { id: self.id, entry })
    }
}

/// Save the Pending activity row of `signed` in memory ([`stage_pending_activity`]), in the list of
/// the account `id`, whose `keys` its bundle was made with. `signed` is a shield of `amount` paid by
/// an asset lock.
///
/// `None` when the account sees no output of it: there is no row then, and the shield goes on, as
/// its lock is paid for already.
pub(in crate::wallet) async fn stage_paid_shield_row<S: ShieldedStore>(
    store: &Arc<RwLock<S>>,
    id: SubwalletId,
    keys: &AccountViewingKeys,
    amount: Credits,
    signed: &StateTransition,
) -> WalletResult<Option<StagedShieldRow>> {
    let actions = shielded_actions(signed);
    // One paid to another wallet's address is this wallet's send, not a receipt.
    let Some(row) = classify_paid_shield(keys, actions, ShieldedActivityKind::ShieldFromAssetLock)
    else {
        warn!("a shield from an asset lock has no activity row: its account sees no output of it");
        return Ok(None);
    };
    let entry = stage_pending_activity(
        store,
        id,
        keys,
        LiveEntryParams {
            kind: row.kind,
            direction: row.direction,
            amount,
            // What the shield costs is the rest of its lock.
            fee: None,
            counterparty: row.counterparty,
            memo: None,
            actions,
            spent_notes: &[],
        },
    )
    .await?;
    Ok(entry.is_some().then_some(StagedShieldRow { id, entry }))
}

/// The Pending activity row of a shield that is not sent yet, in memory only.
#[derive(Clone)]
pub(in crate::wallet) struct StagedShieldRow {
    id: SubwalletId,
    entry: Option<ShieldedActivityEntry>,
}

impl StagedShieldRow {
    /// Hand the Pending row to the host. Called once the shield's record outlives a stop, so the
    /// host never holds the row of a shield nothing settles.
    pub(in crate::wallet) fn hand_to_host(&self, persister: &WalletPersister) {
        queue_pending_row(Some(persister), self.id, &self.entry);
    }

    /// The shield was never sent, and its record is withdrawn: the row reads failed.
    pub(in crate::wallet) async fn fail<S: ShieldedStore>(
        &self,
        store: &Arc<RwLock<S>>,
        persister: &WalletPersister,
    ) {
        record_activity_status(
            store,
            Some(persister),
            self.id.wallet_id,
            self.id,
            &self.entry,
            ShieldedActivityStatus::Failed,
            None,
        )
        .await;
    }
}

/// The ids of the activity rows the account of `keys` has of a recorded shield, one for each of
/// `attempts` (the Orchard actions an attempt carries) it sees an output of: a row's id is that of
/// the outputs its account sees.
pub(in crate::wallet) fn shield_row_ids(
    attempts: &[Vec<SerializedAction>],
    keys: &AccountViewingKeys,
) -> Vec<[u8; 32]> {
    attempts
        .iter()
        .map(|actions| visible_output_cmxs(actions, keys))
        .filter(|visible| !visible.is_empty())
        .map(|visible| compute_activity_id(&visible))
        .collect()
}

/// Give the activity row `entry_id` of a recorded shield the status `status`, unless it is past it
/// ([`ShieldedActivityStatus::may_become`]), and hand the row to the host.
///
/// True once the host has taken the row as the wallet holds it. That it needs no change here is not
/// enough: the host may have refused an earlier one, and with the shield's record goes the last
/// thing that would write it again. So the record of a shield whose host refuses the row stays
/// open, and what it spends stays held; every later look at it hands the row over again, and the
/// first one the host takes closes it.
///
/// A row the account `id` does not have was cleared, and does not come back. That holds only while
/// the account is bound and its rows are restored, which is asked under the lock the row was looked
/// for: an account that is dropped leaves the registry before its rows go. A bind or a removal that
/// is running is not waited for there. The row is then not settled, and a later look asks again.
pub(in crate::wallet) async fn settle_shield_row(
    coordinator: &NetworkShieldedCoordinator,
    persister: &WalletPersister,
    id: SubwalletId,
    entry_id: &[u8; 32],
    status: ShieldedActivityStatus,
) -> bool {
    let mut saved = coordinator.store().write().await;
    let row = match saved.get_activity_by_entry_id(id, entry_id) {
        Ok(Some(row)) => row,
        Ok(None) => return coordinator.watches_without_waiting(id),
        Err(error) => {
            warn!(
                entry_id = %hex::encode(entry_id),
                %error,
                "the activity row of a shield could not be read, so its record stays open"
            );
            return false;
        }
    };
    let next = if row.status.may_become(status) {
        with_status(&row, status, None)
    } else {
        row
    };
    if let Err(error) = saved.save_activity(id, &next) {
        warn!(
            entry_id = %hex::encode(entry_id),
            %error,
            "the activity row of a shield was not saved in memory; the host still gets it"
        );
    }
    // Held until the host has the row, as in `record_charged_fee`.
    let _saved = saved.downgrade();
    store_activity_row(Some(persister), id.wallet_id, id, next)
}

#[cfg(test)]
mod tests;
