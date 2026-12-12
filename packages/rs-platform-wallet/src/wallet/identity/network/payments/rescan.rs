//! L1 backfill rescan coordination for DashPay receiving accounts.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    CoreChangeSet, DashPayBackfillRecord, DurableCursor, PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::contacts::receiving_scan_checkpoint;
use crate::wallet::identity::network::DashPayView;
use crate::wallet::platform_wallet::PlatformWalletInfo;

struct RescanPlan {
    receival_accounts: BTreeSet<(Identifier, Identifier, u32)>,
    floor: Option<u32>,
    to_mark: Vec<(Identifier, Identifier, u32, u32)>,
    restored: Vec<(Identifier, Identifier)>,
}

enum Settled {
    Installed { durable: bool },
    Retry,
    SessionOnly,
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Re-scan L1 for incoming DashPay payments that landed on a contact's
    /// receival address before that address was being watched (DIP-15 §8.7 +
    /// §12.6). Lowers `synced_height` to the earliest Platform-assigned height
    /// of our outgoing requests across uncovered receiving accounts and
    /// persists the [`DashPayBackfillRecord`] on the same store round.
    pub async fn reconcile_dashpay_rescan(&self) -> Result<Option<u32>, PlatformWalletError> {
        let mut durable_cursors = self.durable_cursors.lock().await;
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(None);
        };
        let durable = durable_cursors.get(&self.wallet_id).copied();
        if info
            .dashpay_backfill
            .settle_owed_cursor(durable.and_then(|d| d.advance_epoch))
        {
            tracing::debug!(
                wallet_id = %hex::encode(self.wallet_id),
                "DashPay rescan: the host has caught up past the owed cursor; dropping the debt"
            );
        }

        let synced_height = info.core_wallet.synced_height();
        let plan = collect_rescan_plan(info, synced_height);

        let restored_count = plan.restored.len();
        for (owner, contact) in plan.restored {
            if let Some(managed) = info.identity_manager.managed_identity_mut(&owner) {
                managed.dashpay_rescan_triggered_mut().insert(contact);
            }
        }
        if restored_count > 0 {
            tracing::info!(
                wallet_id = %hex::encode(self.wallet_id),
                contacts = restored_count,
                synced_height,
                floor = info.dashpay_backfill.floor,
                rewound_from = info.dashpay_backfill.rewound_from,
                pending = info.dashpay_backfill.is_pending(synced_height),
                "DashPay rescan: persisted backfill record covers these contacts; resuming from \
                 the restored cursor instead of rewinding again"
            );
        }

        let faulted = self.sync_fault.load(Ordering::Relaxed);
        if plan.to_mark.is_empty() {
            let record = &info.dashpay_backfill;
            let prunes = record.covered().iter().any(|entry| {
                !plan
                    .receival_accounts
                    .contains(&(entry.owner, entry.contact, entry.account_index))
            });
            let owes = record.unpersisted_cursor.is_some() || record.unpersisted_extent.is_some();
            let unstorable = faulted || record.store_refused;
            if !(prunes || owes) || (unstorable && !prunes) {
                return Ok(None);
            }
        }

        if let Some(floor) = plan.floor {
            info.core_wallet.update_synced_height(floor);
            info.rewind_barrier.arm();
            tracing::info!(
                wallet_id = %hex::encode(self.wallet_id),
                floor,
                rewound_from = synced_height,
                contacts = plan.to_mark.len(),
                "DashPay rescan: lowered SPV synced_height to backfill historical contact payments"
            );
        }

        let (mut staged, cursor_to_write) = stage_backfill_record(
            info,
            &plan.receival_accounts,
            &plan.to_mark,
            plan.floor,
            synced_height,
            durable,
        );

        let settled = self.persist_backfill_round(&mut staged, cursor_to_write, faulted);
        match settled {
            Settled::Installed {
                durable: is_durable,
            } => {
                info.dashpay_backfill = staged;
                if let Some(cursor) = cursor_to_write.filter(|_| is_durable) {
                    durable_cursors.insert(self.wallet_id, DurableCursor::at(cursor));
                }
            }
            Settled::Retry => return Ok(plan.floor),
            Settled::SessionOnly => {
                let live = &info.dashpay_backfill;
                staged.unpersisted_cursor = live.unpersisted_cursor;
                staged.unpersisted_cursor_epoch = live.unpersisted_cursor_epoch;
                staged.unpersisted_extent = live.unpersisted_extent;
                info.dashpay_backfill = staged;
            }
        }
        for (owner, contact, _, _) in &plan.to_mark {
            if let Some(managed) = info.identity_manager.managed_identity_mut(owner) {
                managed.dashpay_rescan_triggered_mut().insert(*contact);
            }
        }
        Ok(plan.floor)
    }

    fn persist_backfill_round(
        &self,
        staged: &mut DashPayBackfillRecord,
        cursor_to_write: Option<u32>,
        faulted: bool,
    ) -> Settled {
        if !self.persister.persists_backfill_coverage() {
            return Settled::Installed { durable: false };
        }
        if faulted {
            tracing::warn!(
                wallet_id = %hex::encode(self.wallet_id),
                "DashPay rescan: persistence fault latched; keeping this backfill's coverage \
                 for the session only — the next launch re-runs it"
            );
            return Settled::SessionOnly;
        }
        if staged.store_refused {
            return Settled::SessionOnly;
        }
        let changeset = PlatformWalletChangeSet {
            core: cursor_to_write.map(|cursor| CoreChangeSet {
                synced_height: Some(cursor),
                synced_height_is_rewind: true,
                ..CoreChangeSet::default()
            }),
            dashpay_backfill: Some(staged.clone()),
            ..PlatformWalletChangeSet::default()
        };
        match self.persister.store(changeset) {
            Ok(()) => Settled::Installed { durable: true },
            Err(error) if error.is_transient() => {
                tracing::warn!(
                    wallet_id = %hex::encode(self.wallet_id),
                    error = %error,
                    "DashPay rescan: failed to persist the backfill record; the next pass \
                     retries and the next launch re-runs this backfill"
                );
                Settled::Retry
            }
            Err(error) => {
                tracing::error!(
                    wallet_id = %hex::encode(self.wallet_id),
                    error = %error,
                    "DashPay rescan: the backend refused the backfill record; keeping its \
                     coverage for the session only and storing no further record round — \
                     the next launch re-runs this backfill"
                );
                staged.store_refused = true;
                Settled::SessionOnly
            }
        }
    }
}

fn collect_rescan_plan(info: &PlatformWalletInfo, synced_height: u32) -> RescanPlan {
    let receival_accounts: BTreeSet<(Identifier, Identifier, u32)> = info
        .core_wallet
        .accounts
        .dashpay_receival_accounts
        .keys()
        .map(|k| {
            (
                Identifier::from(k.user_identity_id),
                Identifier::from(k.friend_identity_id),
                k.index.get(),
            )
        })
        .collect();

    let mut floor: Option<u32> = None;
    let mut to_mark = Vec::new();
    let mut restored = Vec::new();
    for (owner, contact, account_index) in receival_accounts.iter().copied() {
        let Some(managed) = info.identity_manager.managed_identity(&owner) else {
            continue;
        };
        let dashpay = managed.dashpay();
        let checkpoint = if !dashpay.sent_sweep_completed()
            && dashpay.earliest_sent_core_height(&contact).is_none()
        {
            if synced_height <= info.core_wallet.birth_height().saturating_sub(1) {
                synced_height
            } else {
                continue;
            }
        } else {
            receiving_scan_checkpoint(info, &owner, &contact)
        };
        if info
            .dashpay_backfill
            .covers(&owner, &contact, account_index, checkpoint)
        {
            if !dashpay.rescan_triggered.contains(&contact) && !restored.contains(&(owner, contact))
            {
                restored.push((owner, contact));
            }
            continue;
        }
        if checkpoint < synced_height {
            floor = Some(floor.map_or(checkpoint, |cur| cur.min(checkpoint)));
        }
        to_mark.push((owner, contact, account_index, checkpoint));
    }

    RescanPlan {
        receival_accounts,
        floor,
        to_mark,
        restored,
    }
}

fn stage_backfill_record(
    info: &mut PlatformWalletInfo,
    receival_accounts: &BTreeSet<(Identifier, Identifier, u32)>,
    to_mark: &[(Identifier, Identifier, u32, u32)],
    floor: Option<u32>,
    synced_height: u32,
    durable: Option<DurableCursor>,
) -> (DashPayBackfillRecord, Option<u32>) {
    let mut staged = info.dashpay_backfill.clone();
    staged.retain(|owner, contact, account_index| {
        receival_accounts.contains(&(*owner, *contact, account_index))
    });
    let extent = match (
        floor.map(|f| (f, synced_height)),
        staged.unpersisted_extent.take(),
    ) {
        (Some((f1, r1)), Some((f2, r2))) => Some((f1.min(f2), r1.max(r2))),
        (this_pass, owed) => this_pass.or(owed),
    };
    match extent {
        Some((extent_floor, rewound_from)) => {
            staged.record_pass(rewound_from, Some(extent_floor), to_mark.iter().copied())
        }
        None => staged.record_pass(synced_height, None, to_mark.iter().copied()),
    };
    let owed = staged.unpersisted_cursor.take();
    staged.unpersisted_cursor_epoch = None;
    let needed_cursor = match (floor, owed) {
        (Some(f), Some(o)) => Some(f.min(o)),
        (Some(f), None) => Some(f),
        (None, o) => o,
    };
    let cursor_to_write = needed_cursor.filter(|c| durable.is_none_or(|d| *c < d.height));
    let cursor_now = floor.unwrap_or(synced_height);
    info.dashpay_backfill.unpersisted_cursor =
        Some(needed_cursor.map_or(cursor_now, |c| c.min(cursor_now)));
    info.dashpay_backfill.unpersisted_cursor_epoch = Some(info.rewind_barrier.epoch());
    info.dashpay_backfill.unpersisted_extent = extent;
    (staged, cursor_to_write)
}
