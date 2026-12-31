//! The note a shield of public credits pays into the pool, and the activity row of that shield:
//! what a shield from Platform addresses and one from an identity share. Sending them and settling
//! their outcome belong to the wallet's pending operations.

use std::collections::BTreeMap;
use std::sync::Arc;

use dpp::fee::Credits;
use dpp::shielded::SerializedAction;
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::PaymentAddress;
use tokio::sync::RwLock;

use super::activity_log::{
    queue_pending_row, record_activity_status, record_activity_status_by_id, record_charged_fee,
    shielded_actions, stage_pending_activity, ActivityWrite,
};
use super::{resolve_shield_recipient, ShieldRecipient};
use crate::error::PlatformWalletError;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::activity_recorder::{
    non_zero_memo, visible_output_cmxs, LiveEntryParams,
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
                // Known once Platform charged it ([`StagedShieldRow::record_fee`]).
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

    /// Give the row the `fee` the shield is proved to have paid ([`record_charged_fee`]).
    pub(in crate::wallet) async fn record_fee<S: ShieldedStore>(
        &self,
        store: &Arc<RwLock<S>>,
        persister: &WalletPersister,
        fee: Credits,
    ) {
        record_charged_fee(store, Some(persister), self.id, &self.entry, fee).await;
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

/// Give the activity row of the recorded shield that carries `actions` the status `status`, in
/// each of `accounts` that holds it. The accounts are the wallet's bound ones: the record names
/// neither the account nor the row, and the row's id is that of the outputs the account sees.
///
/// False when a row could not be settled now: its account's rows are not restored yet, so a
/// missing one tells nothing, or the host did not take the change. A row an account no longer has
/// once its rows are restored was cleared, and does not come back.
pub(in crate::wallet) async fn settle_shield_row(
    coordinator: &NetworkShieldedCoordinator,
    persister: &WalletPersister,
    wallet_id: WalletId,
    accounts: &BTreeMap<u32, AccountViewingKeys>,
    actions: &[SerializedAction],
    status: ShieldedActivityStatus,
) -> bool {
    let mut settled = true;
    for (account, keys) in accounts {
        let visible = visible_output_cmxs(actions, keys);
        if visible.is_empty() {
            continue;
        }
        let id = SubwalletId::new(wallet_id, *account);
        settled &= coordinator.watches(id).await
            && record_activity_status_by_id(
                coordinator.store(),
                Some(persister),
                wallet_id,
                id,
                &compute_activity_id(&visible),
                status,
            )
            .await
                != ActivityWrite::NotRecorded;
    }
    settled
}
