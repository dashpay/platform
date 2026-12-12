//! Rebuild tracked asset locks from on-chain history.

use std::collections::BTreeMap;
use std::sync::Arc;

use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::OutPoint;
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet_manager::{WalletId, WalletManager};
use tokio::sync::RwLock;

use crate::changeset::changeset::AssetLockChangeSet;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use crate::wallet::platform_wallet::PlatformWalletInfo;

/// Map a record's owning account to the asset-lock funding family it
/// implies. `None` for every non-funding account (standard, CoinJoin,
/// provider keys, DashPay, …) — those records never yield a
/// reconstruction.
fn funding_family(account_type: &AccountType) -> Option<(AssetLockFundingType, u32)> {
    match account_type {
        AccountType::IdentityRegistration => Some((AssetLockFundingType::IdentityRegistration, 0)),
        AccountType::IdentityTopUp { registration_index } => {
            Some((AssetLockFundingType::IdentityTopUp, *registration_index))
        }
        AccountType::IdentityTopUpNotBoundToIdentity => {
            Some((AssetLockFundingType::IdentityTopUpNotBound, 0))
        }
        AccountType::IdentityInvitation => Some((AssetLockFundingType::IdentityInvitation, 0)),
        AccountType::AssetLockAddressTopUp => {
            Some((AssetLockFundingType::AssetLockAddressTopUp, 0))
        }
        AccountType::AssetLockShieldedAddressTopUp => {
            Some((AssetLockFundingType::AssetLockShieldedAddressTopUp, 0))
        }
        _ => None,
    }
}

pub(crate) fn is_reconstruction_candidate(record: &TransactionRecord) -> bool {
    funding_family(&record.account_type).is_some()
        && matches!(
            record.transaction.special_transaction_payload,
            Some(TransactionPayload::AssetLockPayloadType(_))
        )
}

/// Status + proof for a reconstructed lock, derived from the record's
/// on-chain context.
fn recovered_status(
    record: &TransactionRecord,
    out_point: OutPoint,
) -> (AssetLockStatus, Option<dpp::prelude::AssetLockProof>) {
    match &record.context {
        TransactionContext::InChainLockedBlock(_) => match record.height() {
            Some(height) => (
                AssetLockStatus::RecoveredFromChain,
                Some(dpp::prelude::AssetLockProof::Chain(chain_proof(
                    height, out_point,
                ))),
            ),
            None => (AssetLockStatus::Broadcast, None),
        },
        TransactionContext::InstantSend(_) => (AssetLockStatus::InstantSendLocked, None),
        TransactionContext::Mempool | TransactionContext::InBlock(_) => {
            (AssetLockStatus::Broadcast, None)
        }
    }
}

fn chain_proof(
    core_chain_locked_height: u32,
    out_point: OutPoint,
) -> dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
    dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof {
        core_chain_locked_height,
        out_point,
    }
}

fn funding_account_index(info: &PlatformWalletInfo, txid: &dashcore::Txid) -> u32 {
    let accounts = &info.core_wallet.accounts;
    accounts
        .standard_bip44_accounts
        .iter()
        .chain(accounts.standard_bip32_accounts.iter())
        .chain(accounts.coinjoin_accounts.iter())
        .find(|(_, account)| account.transactions().contains_key(txid))
        .map(|(index, _)| *index)
        .unwrap_or(0)
}

fn reconstruct_candidates(
    info: &PlatformWalletInfo,
    record: &TransactionRecord,
) -> Vec<TrackedAssetLock> {
    let Some((funding_type, identity_index)) = funding_family(&record.account_type) else {
        return Vec::new();
    };
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &record.transaction.special_transaction_payload
    else {
        return Vec::new();
    };

    let accounts = &info.core_wallet.accounts;
    let funding_account = match funding_type {
        AssetLockFundingType::IdentityRegistration => accounts.identity_registration.as_ref(),
        AssetLockFundingType::IdentityTopUp => accounts.identity_topup.get(&identity_index),
        AssetLockFundingType::IdentityTopUpNotBound => accounts.identity_topup_not_bound.as_ref(),
        AssetLockFundingType::IdentityInvitation => accounts.identity_invitation.as_ref(),
        AssetLockFundingType::AssetLockAddressTopUp => accounts.asset_lock_address_topup.as_ref(),
        AssetLockFundingType::AssetLockShieldedAddressTopUp => {
            accounts.asset_lock_shielded_address_topup.as_ref()
        }
    };
    let Some(funding_account) = funding_account else {
        return Vec::new();
    };

    let account_index = funding_account_index(info, &record.txid);

    payload
        .credit_outputs
        .iter()
        .enumerate()
        .filter(|(_, credit_output)| {
            funding_account.contains_script_pub_key(&credit_output.script_pubkey)
        })
        .filter_map(|(vout, credit_output)| {
            // Asset-lock outpoints index into `credit_outputs`
            // (DIP-0027), not the transaction's regular outputs.
            let out_point = OutPoint::new(record.txid, vout as u32);
            if info.tracked_asset_locks.contains_key(&out_point) {
                return None;
            }
            let (status, proof) = recovered_status(record, out_point);
            Some(TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                out_point,
                transaction: record.transaction.clone(),
                account_index,
                funding_type,
                identity_index,
                amount: credit_output.value,
                status,
                proof,
            })
        })
        .collect()
}

/// Upgrade an already-tracked, still-unproven entry to
/// [`AssetLockStatus::RecoveredFromChain`] when a record proves its
/// funding tx chain-locked.
fn enrich_from_record(
    info: &mut PlatformWalletInfo,
    record: &TransactionRecord,
    cs: &mut AssetLockChangeSet,
) {
    let TransactionContext::InChainLockedBlock(_) = &record.context else {
        return;
    };
    let Some(height) = record.height() else {
        return;
    };
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &record.transaction.special_transaction_payload
    else {
        return;
    };
    for vout in 0..payload.credit_outputs.len() {
        let out_point = OutPoint::new(record.txid, vout as u32);
        let Some(entry) = info.tracked_asset_locks.get_mut(&out_point) else {
            continue;
        };
        let upgradable = entry.proof.is_none()
            && matches!(
                entry.status,
                AssetLockStatus::Broadcast | AssetLockStatus::InstantSendLocked
            );
        if !upgradable {
            continue;
        }
        tracing::info!(
            outpoint = %out_point,
            height,
            prior_status = ?entry.status,
            "attaching chain proof to tracked asset lock from finalized scan record"
        );
        entry.status = AssetLockStatus::RecoveredFromChain;
        entry.proof = Some(dpp::prelude::AssetLockProof::Chain(chain_proof(
            height, out_point,
        )));
        cs.asset_locks.insert(out_point, (&*entry).into());
    }
}

/// Rebuild missing tracked-asset-lock entries from scan records.
pub(crate) async fn reconstruct_tracked_asset_locks(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    records: &[&TransactionRecord],
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    if records.is_empty() {
        return cs;
    }
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return cs;
    };
    for record in records {
        apply_record(info, record, &mut cs);
    }
    cs
}

/// `TransactionsSwept` sibling of the hooks above: drop every tracked
/// entry whose funding transaction the sweep just removed.
pub(crate) async fn remove_tracked_asset_locks_for_swept(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    swept: &[dashcore::Txid],
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    if swept.is_empty() {
        return cs;
    }
    let swept: std::collections::HashSet<dashcore::Txid> = swept.iter().copied().collect();
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return cs;
    };
    if info.tracked_asset_locks.is_empty() {
        return cs;
    }
    let dead: Vec<OutPoint> = info
        .tracked_asset_locks
        .keys()
        .filter(|out_point| swept.contains(&out_point.txid))
        .copied()
        .collect();
    for out_point in dead {
        info.tracked_asset_locks.remove(&out_point);
        cs.removed.insert(out_point);
        tracing::info!(
            outpoint = %out_point,
            "dropped tracked asset lock — its funding transaction was swept"
        );
    }
    cs
}

fn apply_record(
    info: &mut PlatformWalletInfo,
    record: &TransactionRecord,
    cs: &mut AssetLockChangeSet,
) {
    for lock in reconstruct_candidates(info, record) {
        tracing::info!(
            outpoint = %lock.out_point,
            funding_type = ?lock.funding_type,
            amount = lock.amount,
            status = ?lock.status,
            has_proof = lock.proof.is_some(),
            "reconstructed tracked asset lock from on-chain record"
        );
        cs.asset_locks.insert(lock.out_point, (&lock).into());
        info.tracked_asset_locks.insert(lock.out_point, lock);
    }
    enrich_from_record(info, record, cs);
}

/// [`ChainLockProcessed`](key_wallet_manager::events::WalletEvent::ChainLockProcessed)
/// sibling of [`enrich_from_record`]: upgrade the tracked entries whose
/// funding txs a chainlock just promoted to `InChainLockedBlock`.
pub(crate) async fn enrich_tracked_asset_locks_from_chain_lock(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    chain_lock_height: u32,
    locked_transactions: &BTreeMap<AccountType, Vec<dashcore::Txid>>,
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    let funding_txids: std::collections::BTreeSet<dashcore::Txid> = locked_transactions
        .iter()
        .filter(|(account_type, _)| funding_family(account_type).is_some())
        .flat_map(|(_, txids)| txids.iter().copied())
        .collect();
    if funding_txids.is_empty() {
        return cs;
    }
    let mut wm = wallet_manager.write().await;
    let Some(info) = wm.get_wallet_info_mut(wallet_id) else {
        return cs;
    };
    for (out_point, entry) in info.tracked_asset_locks.iter_mut() {
        if !funding_txids.contains(&out_point.txid) {
            continue;
        }
        let upgradable = entry.proof.is_none()
            && matches!(
                entry.status,
                AssetLockStatus::Broadcast | AssetLockStatus::InstantSendLocked
            );
        if !upgradable {
            continue;
        }
        tracing::info!(
            outpoint = %out_point,
            chain_lock_height,
            prior_status = ?entry.status,
            "attaching chain proof to tracked asset lock from chainlock promotion"
        );
        entry.status = AssetLockStatus::RecoveredFromChain;
        entry.proof = Some(dpp::prelude::AssetLockProof::Chain(chain_proof(
            chain_lock_height,
            *out_point,
        )));
        cs.asset_locks.insert(*out_point, (&*entry).into());
    }
    cs
}

#[cfg(test)]
mod tests;
