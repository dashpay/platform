//! Incoming and sent DashPay payment reconciliation and live recording.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dashcore::hashes::{sha256, HashEngine};
use dashcore::{Address, ScriptBuf, Txid};
use dpp::prelude::Identifier;
use key_wallet::managed_account::address_pool::{AddressPool, KeySource};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::{OutputRole, TransactionRecord};
use key_wallet::transaction_checking::TransactionContext;
use key_wallet_manager::WalletManager;
use tokio::sync::RwLock;

use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
use crate::changeset::traits::ListedCoreTxid;
use crate::changeset::PersistenceError;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::DashPayView;
use crate::wallet::identity::types::dashpay::payment::{
    PaymentDirection, PaymentEntry, PaymentStatus,
};
use crate::wallet::persister::{TransientMissTally, WalletPersister};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

/// Five gap limits seeded up front so consecutive failed-build holes don't halt
/// historical sent-payment reconstruction.
const HISTORICAL_SEED_GAP_MULTIPLE: u32 = 5;

struct ContactWindow {
    owner: Identifier,
    contact: Identifier,
    pool: AddressPool,
    key_source: KeySource,
}

struct FundedTx {
    txid: String,
    status: PaymentStatus,
    outputs: Vec<(ScriptBuf, u64)>,
}

type ReconstructedPaymentKey = (Identifier, Identifier, String);
type ReconstructedPaymentTotals = BTreeMap<ReconstructedPaymentKey, (u64, PaymentStatus)>;

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Derive missing `Received` [`PaymentEntry`]s from the wallet's
    /// `DashpayReceivingFunds` accounts' UTXO sets. Idempotent per txid.
    pub async fn reconcile_incoming_payments(&self) -> Result<usize, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(0);
        };

        let mut totals: BTreeMap<(Identifier, Identifier, String), u64> = BTreeMap::new();
        for (key, account) in &info.core_wallet.accounts.dashpay_receival_accounts {
            for utxo in account.utxos.values() {
                *totals
                    .entry((
                        Identifier::from(key.user_identity_id),
                        Identifier::from(key.friend_identity_id),
                        utxo.outpoint.txid.to_string(),
                    ))
                    .or_default() += utxo.txout.value;
            }
        }

        Ok(record_received_payment_totals(
            info,
            &self.persister,
            totals
                .into_iter()
                .map(|((owner, contact, txid), amount)| (owner, contact, txid, amount)),
            "reconcile",
        ))
    }

    /// Rebuild missing `Sent` [`PaymentEntry`]s by matching persisted wallet
    /// transaction outputs against registered `DashpayExternalAccount` pools.
    pub async fn reconcile_sent_payments_from_tx_history(
        &self,
    ) -> Result<usize, PlatformWalletError> {
        let contact_digests = self.collect_external_contact_digests().await;
        if contact_digests.is_empty() {
            return Ok(0);
        }

        let Some(listed) = self
            .persister
            .list_wallet_core_txids()
            .map_err(PlatformWalletError::from_load_failure)?
        else {
            return Ok(0);
        };
        let table_digest = wallet_tx_table_digest(&listed);
        let stale: BTreeSet<(Identifier, Identifier)> = contact_digests
            .iter()
            .filter(|(_, _, stored)| *stored != Some(table_digest))
            .map(|(owner, contact, _)| (*owner, *contact))
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }

        let mut windows = self.snapshot_stale_contact_windows(&stale).await;
        if windows.is_empty() {
            return Ok(0);
        }
        tracing::info!(
            eligible_contacts = windows.len(),
            "reconcile_sent_payments_from_tx_history: candidate contacts selected"
        );

        let txid_count = listed.len();
        let (funded, mut incomplete_scan, permanent_read_failure) =
            read_funded_tx_records(&self.persister, listed);

        let address_matches =
            extend_and_index_contact_windows(&mut windows, &funded, &mut incomplete_scan);
        let (totals, outputs_scanned) = match_funded_outputs(&funded, &address_matches);

        tracing::info!(
            txids = txid_count,
            funded_records_read = funded.len(),
            candidate_addresses = address_matches.len(),
            outputs_scanned,
            matched_txids = totals.len(),
            "reconcile_sent_payments_from_tx_history: scan complete"
        );

        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(0);
        };
        let (recorded, write_failed_for) =
            record_reconstructed_sent_payments(info, &self.persister, totals);

        if !incomplete_scan && txid_count > 0 {
            for window in &windows {
                if write_failed_for.contains(&(window.owner, window.contact)) {
                    continue;
                }
                if let Some(managed) = info.identity_manager.managed_identity_mut(&window.owner) {
                    managed
                        .dashpay_sent_payment_reconcile_swept_table_mut()
                        .insert(window.contact, table_digest);
                }
            }
        }
        if let Some(e) = permanent_read_failure {
            return Err(PlatformWalletError::from_load_failure(e));
        }
        Ok(recorded)
    }

    async fn collect_external_contact_digests(
        &self,
    ) -> Vec<(Identifier, Identifier, Option<[u8; 32]>)> {
        let wm = self.wallet_manager.read().await;
        let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
            return Vec::new();
        };
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .keys()
            .filter_map(|key| {
                let owner = Identifier::from(key.user_identity_id);
                let contact = Identifier::from(key.friend_identity_id);
                let managed = info.identity_manager.managed_identity(&owner)?;
                let stored = managed
                    .dashpay()
                    .sent_payment_reconcile_swept_table
                    .get(&contact)
                    .copied();
                Some((owner, contact, stored))
            })
            .collect()
    }

    async fn snapshot_stale_contact_windows(
        &self,
        stale: &BTreeSet<(Identifier, Identifier)>,
    ) -> Vec<ContactWindow> {
        let wm = self.wallet_manager.read().await;
        let (Some(info), Some(wallet)) = (
            wm.get_wallet_info(&self.wallet_id),
            wm.get_wallet(&self.wallet_id),
        ) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (key, account) in &info.core_wallet.accounts.dashpay_external_accounts {
            let owner = Identifier::from(key.user_identity_id);
            let contact = Identifier::from(key.friend_identity_id);
            if !stale.contains(&(owner, contact)) {
                continue;
            }
            let pools = account.managed_account_type().address_pools();
            let Some(pool) = pools.first() else {
                continue;
            };
            let key_source = wallet
                .accounts
                .dashpay_external_accounts
                .get(key)
                .map(|a| KeySource::Public(a.account_xpub))
                .unwrap_or(KeySource::NoKeySource);
            out.push(ContactWindow {
                owner,
                contact,
                pool: (*pool).clone(),
                key_source,
            });
        }
        out
    }

    /// Flip `Pending` `Sent` [`PaymentEntry`]s to `Confirmed` when the persisted
    /// core transaction record reports the transaction final.
    pub async fn reconcile_sent_payments(&self) -> Result<usize, PlatformWalletError> {
        let pending: Vec<(Identifier, String)> = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
                return Ok(0);
            };
            let mut out = Vec::new();
            for owner in info.identity_manager.identity_ids() {
                let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                    continue;
                };
                for (txid, entry) in &managed.dashpay().payments {
                    if entry.direction == PaymentDirection::Sent
                        && entry.status == PaymentStatus::Pending
                    {
                        out.push((owner, txid.clone()));
                    }
                }
            }
            out
        };

        let mut confirmed = 0usize;
        let mut transient_misses = TransientMissTally::default();
        let mut permanent_read_failure: Option<PersistenceError> = None;
        for (_owner, txid_str) in pending {
            let Ok(txid) = txid_str.parse::<Txid>() else {
                continue;
            };
            let record = match self
                .persister
                .get_core_tx_record_or_transient_miss(&txid, &mut transient_misses)
            {
                Ok(Some(record)) => record,
                Ok(None) => continue,
                Err(e) => {
                    permanent_read_failure.get_or_insert(e);
                    continue;
                }
            };
            if sent_payment_status_for_record(&record) != PaymentStatus::Confirmed {
                continue;
            }
            confirm_sent_payment_by_txid(
                &self.wallet_manager,
                &self.wallet_id,
                &self.persister,
                &txid_str,
            )
            .await;
            confirmed += 1;
        }
        if let Some(e) = permanent_read_failure {
            return Err(PlatformWalletError::from_load_failure(e));
        }
        Ok(confirmed)
    }
}

fn read_funded_tx_records(
    persister: &WalletPersister,
    listed: Vec<ListedCoreTxid>,
) -> (Vec<FundedTx>, bool, Option<PersistenceError>) {
    let mut funded = Vec::new();
    let mut incomplete_scan = false;
    let mut transient_misses = TransientMissTally::default();
    let mut permanent_read_failure: Option<PersistenceError> = None;
    for entry in listed {
        if !entry.spends_wallet_input {
            continue;
        }
        let txid = entry.txid;
        match persister.get_core_tx_record_or_transient_miss(&txid, &mut transient_misses) {
            Ok(Some(record)) => {
                funded.push(FundedTx {
                    txid: txid.to_string(),
                    status: sent_payment_status_for_record(&record),
                    outputs: record
                        .transaction
                        .output
                        .iter()
                        .map(|out| (out.script_pubkey.clone(), out.value))
                        .collect(),
                });
            }
            Ok(None) => {
                incomplete_scan = true;
                tracing::debug!(
                    %txid,
                    "reconcile_sent_payments_from_tx_history: listed tx record unavailable; will retry next sweep"
                );
            }
            Err(e) => {
                incomplete_scan = true;
                permanent_read_failure.get_or_insert(e);
            }
        }
    }
    (funded, incomplete_scan, permanent_read_failure)
}

fn extend_and_index_contact_windows(
    windows: &mut [ContactWindow],
    funded: &[FundedTx],
    incomplete_scan: &mut bool,
) -> BTreeMap<ScriptBuf, (Identifier, Identifier)> {
    let observed_scripts: BTreeSet<&ScriptBuf> = funded
        .iter()
        .flat_map(|tx| tx.outputs.iter().map(|(script, _)| script))
        .collect();
    let mut address_matches: BTreeMap<ScriptBuf, (Identifier, Identifier)> = BTreeMap::new();
    for window in windows {
        if window.key_source.can_derive() {
            let want = window
                .pool
                .gap_limit()
                .saturating_mul(HISTORICAL_SEED_GAP_MULTIPLE);
            let have = window.pool.highest_generated().map_or(0, |i| i + 1);
            if have < want {
                if let Err(e) = window
                    .pool
                    .generate_addresses(want - have, &window.key_source)
                {
                    *incomplete_scan = true;
                    tracing::warn!(
                        error = %e,
                        owner = %window.owner,
                        contact = %window.contact,
                        "reconcile_sent_payments_from_tx_history: seed address derivation failed; will retry next sweep"
                    );
                }
            }
        }
        while let Some(highest_matched) = window
            .pool
            .addresses()
            .values()
            .filter(|info| observed_scripts.contains(&info.address.script_pubkey()))
            .map(|info| info.index)
            .max()
        {
            let target = highest_matched.saturating_add(window.pool.gap_limit());
            let generated_through = match window.pool.highest_generated() {
                Some(index) if index >= target => break,
                Some(index) => index,
                None => break,
            };
            if !window.key_source.can_derive() {
                *incomplete_scan = true;
                tracing::warn!(
                    owner = %window.owner,
                    contact = %window.contact,
                    "reconcile_sent_payments_from_tx_history: external account has no xpub; historical range walk skipped"
                );
                break;
            }
            if let Err(e) = window
                .pool
                .generate_addresses(target - generated_through, &window.key_source)
            {
                *incomplete_scan = true;
                tracing::warn!(
                    error = %e,
                    owner = %window.owner,
                    contact = %window.contact,
                    "reconcile_sent_payments_from_tx_history: address derivation failed; will retry next sweep"
                );
                break;
            }
        }
        for address_info in window.pool.addresses().values() {
            address_matches
                .entry(address_info.address.script_pubkey())
                .or_insert((window.owner, window.contact));
        }
    }
    address_matches
}

fn match_funded_outputs(
    funded: &[FundedTx],
    address_matches: &BTreeMap<ScriptBuf, (Identifier, Identifier)>,
) -> (ReconstructedPaymentTotals, usize) {
    let mut totals: ReconstructedPaymentTotals = BTreeMap::new();
    let mut outputs_scanned = 0usize;
    for tx in funded {
        for (script, value) in &tx.outputs {
            outputs_scanned += 1;
            let Some(&(owner, contact)) = address_matches.get(script) else {
                continue;
            };
            let entry = totals
                .entry((owner, contact, tx.txid.clone()))
                .or_insert((0u64, tx.status));
            entry.0 += value;
            entry.1 = tx.status;
        }
    }
    (totals, outputs_scanned)
}

fn record_reconstructed_sent_payments(
    info: &mut PlatformWalletInfo,
    persister: &WalletPersister,
    totals: ReconstructedPaymentTotals,
) -> (usize, BTreeSet<(Identifier, Identifier)>) {
    let mut recorded = 0usize;
    let mut write_failed_for: BTreeSet<(Identifier, Identifier)> = BTreeSet::new();
    for ((owner, contact, txid), (amount_duffs, status)) in totals {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        if managed.dashpay().payments.contains_key(&txid) {
            continue;
        }
        let mut entry = PaymentEntry::new_sent(contact, amount_duffs, None);
        entry.status = status;
        tracing::info!(
            owner = %owner,
            contact = %contact,
            %txid,
            amount_duffs,
            ?status,
            "Recording reconstructed sent DashPay payment"
        );
        if let Err(e) = managed.record_dashpay_payment(txid, entry, persister) {
            tracing::warn!(
                error = %e,
                "Failed to persist reconstructed sent payment; will retry next sweep"
            );
            write_failed_for.insert((owner, contact));
            continue;
        }
        recorded += 1;
    }
    (recorded, write_failed_for)
}

/// Record `Received` [`PaymentEntry`]s for a freshly detected Core transaction
/// whose outputs pay DashPay receival-account addresses. Idempotent per txid.
pub(crate) async fn record_incoming_dashpay_payments(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &WalletPersister,
    record: &TransactionRecord,
) {
    let candidates: Vec<(Address, u64)> = record
        .output_details
        .iter()
        .filter(|d| matches!(d.role, OutputRole::Received))
        .filter_map(|d| Some((d.address.clone()?, d.value)))
        .collect();
    if candidates.is_empty() {
        return;
    }
    let txid = record.txid.to_string();

    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return;
    };

    let mut totals: BTreeMap<(Identifier, Identifier), u64> = BTreeMap::new();
    for (address, value) in candidates {
        if let Some(m) = DashPayView::<SpvBroadcaster>::match_in_collection(info, &address) {
            *totals
                .entry((m.user_identity_id, m.friend_identity_id))
                .or_default() += value;
        }
    }

    record_received_payment_totals(
        info,
        persister,
        totals
            .into_iter()
            .map(|((owner, contact), amount)| (owner, contact, txid.clone(), amount)),
        "live",
    );
}

pub(super) fn record_received_payment_totals(
    info: &mut PlatformWalletInfo,
    persister: &WalletPersister,
    totals: impl IntoIterator<Item = (Identifier, Identifier, String, u64)>,
    context: &'static str,
) -> usize {
    let mut recorded = 0usize;
    for (owner, contact, txid, amount_duffs) in totals {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        if managed.dashpay().payments.contains_key(&txid) {
            continue;
        }
        tracing::info!(
            owner = %owner,
            contact = %contact,
            %txid,
            amount_duffs,
            context,
            "Recording incoming DashPay payment"
        );
        if let Err(e) = managed.record_dashpay_payment(
            txid,
            PaymentEntry::new_received(contact, amount_duffs, None),
            persister,
        ) {
            tracing::warn!(
                error = %e,
                context,
                "Failed to persist incoming payment; will retry next sweep"
            );
        }
        recorded += 1;
    }
    recorded
}

fn wallet_tx_table_digest(listed: &[ListedCoreTxid]) -> [u8; 32] {
    let mut rows: Vec<([u8; 32], bool)> = listed
        .iter()
        .map(|entry| (*entry.txid.as_byte_array(), entry.spends_wallet_input))
        .collect();
    rows.sort_unstable();
    let mut engine = sha256::Hash::engine();
    for (txid, funded) in rows {
        engine.input(&txid);
        engine.input(&[funded as u8]);
    }
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// Whether a transaction record is final enough for a `Sent` [`PaymentEntry`]
/// (mined or InstantSend-locked).
pub(crate) fn sent_payment_status_for_record(record: &TransactionRecord) -> PaymentStatus {
    if record.is_confirmed() || matches!(record.context, TransactionContext::InstantSend(_)) {
        PaymentStatus::Confirmed
    } else {
        PaymentStatus::Pending
    }
}

pub(super) async fn confirm_sent_payment_by_txid(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    persister: &WalletPersister,
    txid: &str,
) {
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return;
    };
    for owner in info.identity_manager.identity_ids() {
        let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
            continue;
        };
        let confirmed = match managed.dashpay().payments.get(txid) {
            Some(entry)
                if entry.direction == PaymentDirection::Sent
                    && entry.status == PaymentStatus::Pending =>
            {
                let mut updated = entry.clone();
                updated.status = PaymentStatus::Confirmed;
                updated
            }
            _ => continue,
        };
        tracing::info!(owner = %owner, %txid, "Confirming sent DashPay payment");
        if let Err(e) = managed.record_dashpay_payment(txid.to_string(), confirmed, persister) {
            tracing::warn!(
                error = %e,
                "Failed to persist sent-payment confirmation; will retry on next detection"
            );
        }
        break;
    }
}
