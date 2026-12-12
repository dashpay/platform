//! Sent DashPay payment finality/sweep verdicts derived from lossless `WalletEvent`s.
//!
//! Because sweeps and reinstatements do not re-emit once durable, the adapter
//! flips affected `Sent` entries in memory and ships only the changed
//! `(owner, txid)` rows in [`PaymentOverlay`] on the same `store()` round as
//! the core event that proved them (never a stale whole-identity snapshot).

use std::sync::Arc;

use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet_manager::{WalletEvent, WalletManager};
use tokio::sync::RwLock;

use crate::changeset::changeset::PaymentOverlay;
use crate::wallet::identity::network::sent_payment_status_for_record;
use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentStatus};
use crate::wallet::identity::PaymentEntry;
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// What a `WalletEvent` proved about the Core transaction behind a `Sent` DashPay payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SentPaymentEvidence {
    /// Lost a double-spend conflict; wallet dropped its record.
    Swept,
    /// Reached a context final for DashPay display (mined or InstantSend-locked).
    Final,
}

/// Complete, exhaustive transition table for `Sent` payment statuses.
///
/// - `Pending | Confirmed` + `Swept` -> `Failed`
/// - `Pending | Failed` + `Final` -> `Confirmed`
/// - Already at target terminal -> `None` (no redundant row emitted)
pub(super) fn next_sent_payment_status(
    current: PaymentStatus,
    evidence: SentPaymentEvidence,
) -> Option<PaymentStatus> {
    use SentPaymentEvidence::{Final, Swept};
    match (current, evidence) {
        (PaymentStatus::Pending | PaymentStatus::Confirmed, Swept) => Some(PaymentStatus::Failed),
        (PaymentStatus::Failed, Swept) => None,
        (PaymentStatus::Pending | PaymentStatus::Failed, Final) => Some(PaymentStatus::Confirmed),
        (PaymentStatus::Confirmed, Final) => None,
    }
}

/// Extract `(txid_string, evidence)` pairs from `event`.
///
/// Exhaustive on `WalletEvent` so future variants must decide explicitly.
/// `matured` in `BlockProcessed` is excluded (coinbase maturity is never a DashPay send).
pub(super) fn sent_payment_evidence(event: &WalletEvent) -> Vec<(String, SentPaymentEvidence)> {
    fn finality<'a>(
        records: impl Iterator<Item = &'a TransactionRecord>,
    ) -> Vec<(String, SentPaymentEvidence)> {
        records
            .filter(|r| sent_payment_status_for_record(r) == PaymentStatus::Confirmed)
            .map(|r| (r.txid.to_string(), SentPaymentEvidence::Final))
            .collect()
    }

    match event {
        WalletEvent::TransactionsSwept { txids, .. } => txids
            .iter()
            .map(|txid| (txid.to_string(), SentPaymentEvidence::Swept))
            .collect(),
        WalletEvent::TransactionInstantLocked { txid, .. } => {
            vec![(txid.to_string(), SentPaymentEvidence::Final)]
        }
        WalletEvent::TransactionDetected { record, .. } => {
            finality(std::iter::once(record.as_ref()))
        }
        WalletEvent::BlockProcessed {
            inserted, updated, ..
        } => finality(inserted.iter().chain(updated.iter())),
        // TODO(#5380): a payment whose confirmation a truncation undid keeps its verdict.
        WalletEvent::SyncHeightAdvanced { .. }
        | WalletEvent::ChainLockProcessed { .. }
        | WalletEvent::ChainTruncated { .. } => Vec::new(),
    }
}

/// Status `entry` moves to under `evidence`, or `None` for received/unchanged entries.
fn verdict_for(entry: &PaymentEntry, evidence: SentPaymentEvidence) -> Option<PaymentStatus> {
    if entry.direction != PaymentDirection::Sent {
        return None;
    }
    next_sent_payment_status(entry.status, evidence)
}

/// Resolve `event`'s sent-payment evidence against live entries, flip those
/// the transition table moves, and return the changed `(owner, txid)` overlay.
///
/// Probes under a read lock first so catch-up blocks with no matching DashPay
/// payments avoid contending on the manager write lock.
pub(crate) async fn sent_payment_verdicts(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    event: &WalletEvent,
) -> PaymentOverlay {
    let mut overlay = PaymentOverlay::default();
    let evidence = sent_payment_evidence(event);
    if evidence.is_empty() {
        return overlay;
    }
    let wallet_id = event.wallet_id();

    {
        let wm = wallet_manager.read().await;
        let Some(info) = wm.get_wallet_info(&wallet_id) else {
            return overlay;
        };
        let any_verdict = info
            .identity_manager
            .identity_ids()
            .into_iter()
            .any(|owner| {
                info.identity_manager
                    .managed_identity(&owner)
                    .is_some_and(|managed| {
                        evidence.iter().any(|(txid, ev)| {
                            managed
                                .dashpay()
                                .payments
                                .get(txid)
                                .is_some_and(|entry| verdict_for(entry, *ev).is_some())
                        })
                    })
            });
        if !any_verdict {
            return overlay;
        }
    }

    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(&wallet_id) else {
        return overlay;
    };
    for owner in info.identity_manager.identity_ids() {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        let payments = managed.dashpay_payments_mut();
        for (txid, ev) in &evidence {
            let Some(entry) = payments.get_mut(txid) else {
                continue;
            };
            let Some(next) = verdict_for(entry, *ev) else {
                continue;
            };
            tracing::info!(%owner, %txid, from = ?entry.status, to = ?next, "Sent DashPay payment verdict");
            entry.status = next;
            overlay
                .entry(owner)
                .or_default()
                .insert(txid.clone(), entry.clone());
        }
    }
    overlay
}
