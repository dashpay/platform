//! Rebuild tracked asset locks from on-chain history.
//!
//! `tracked_asset_locks` (and the host's persisted mirror — e.g. the
//! swift-sdk `PersistentAssetLock` store) is recorded live at
//! build/broadcast time, so it does not survive a wipe & recover: a
//! restored wallet's historical asset-lock funding transactions had no
//! tracked entry and hosts could not classify them (dashwallet-ios
//! rendered them "Internal Transfer — 0 DASH" until it grew a
//! client-side fallback).
//!
//! The classification signal *does* survive a restore: every asset-lock
//! credit output pays a one-time address derived from a purpose-specific
//! funding account (identity registration / top-up / invitation, the
//! platform-address top-up at `m/9'/coin'/5'/4'`, the shielded top-up at
//! `m/9'/coin'/5'/5'`), and the restore scan re-derives those pools and
//! files a [`TransactionRecord`] under the matching funding account
//! (key-wallet's transaction router checks all funding families for
//! `AssetLock`-type transactions). This module turns those records back
//! into [`TrackedAssetLock`] entries.
//!
//! Entries reconstructed from **chain-locked** records carry
//! [`AssetLockStatus::RecoveredFromChain`] with the chain proof
//! attached — Platform-side consumption is unknown after a restore, so
//! they must land in neither the pending nor the consumed bucket (see
//! the variant's doc). Non-final detections (mempool / unconfirmed
//! block) enter with the live pipeline's own pre-finality statuses and
//! are upgraded in place when a later record proves finality (see
//! [`recovered_status`] / [`enrich_from_record`]).
//!
//! The live entry point is the wallet-event adapter
//! ([`crate::changeset::core_bridge`]): every `TransactionDetected` /
//! `BlockProcessed` record flows through
//! [`reconstruct_tracked_asset_locks`], which inserts missing entries
//! and returns an [`AssetLockChangeSet`] the adapter persists in the
//! same store round-trip as the core rows. Insertion is
//! insert-if-absent: locks tracked live by the build pipeline (which
//! tracks *before* broadcast) always win over a reconstruction.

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
///
/// For [`AccountType::IdentityTopUp`] the account key *is* the
/// registration index, so the destination identity index is recovered
/// exactly. The singleton families (registration, invitation, unbound
/// top-up, address top-ups) don't encode their destination index in the
/// account — the credit-output address is just "next unused" there — so
/// the index is not recoverable from chain and reconstruction reports 0
/// (see [`reconstruct_candidates`]).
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

/// Lock-free pre-filter: does this record even *look* like an
/// asset-lock funding record for one of this wallet's funding
/// accounts? Pure over the record so the adapter can skip the
/// wallet-manager write lock for the overwhelming majority of scan
/// traffic (plain payments, coinbase, provider txs, …).
pub(crate) fn is_reconstruction_candidate(record: &TransactionRecord) -> bool {
    funding_family(&record.account_type).is_some()
        && matches!(
            record.transaction.special_transaction_payload,
            Some(TransactionPayload::AssetLockPayloadType(_))
        )
}

/// Status + proof for a reconstructed lock, derived from the record's
/// on-chain context.
///
/// [`AssetLockStatus::RecoveredFromChain`] is reserved for records with
/// **proven Core finality** (`InChainLockedBlock`) — the variant's
/// invariant is "finality known, consumption unknown", and only those
/// records satisfy it. The chain proof is attached so an explicit
/// resume can consume the lock without another proof wait.
///
/// Non-final detections (a mempool sighting from a same-seed wallet on
/// another device, a not-yet-chain-locked block) get the live
/// pipeline's own statuses for exactly that state —
/// [`AssetLockStatus::Broadcast`] / [`AssetLockStatus::InstantSendLocked`],
/// mirroring `resolve_status_with_in_memory` in `sync::recovery` — so
/// `resume_asset_lock` keeps its defensive re-broadcast for a tx that
/// may still be evicted from mempools, and [`enrich_from_record`]
/// upgrades the entry when a later record proves finality.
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
            // Unreachable in practice (`InChainLockedBlock` always
            // carries a `BlockInfo` height), but the status must stay
            // bound to proof availability: a proof-less
            // `RecoveredFromChain` entry would have no repair path
            // (`enrich_from_record` only upgrades pre-finality
            // statuses). Enter as pre-finality instead so a later
            // heighted record can still enrich it.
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

/// Find the fund-bearing account (BIP44, then BIP32, then CoinJoin —
/// the same family order as `funding_tx_record` in `sync::proof`) that
/// also recorded `txid`, i.e. the account whose UTXOs funded the asset
/// lock. A pooled build can be funded EXCLUSIVELY from a BIP32 account
/// at a nonzero index; omitting that family here stored the fallback 0,
/// and the pre-final proof wait then queried an index that holds no
/// record — with `NoPlatformPersistence` there is no fallback, so the
/// wait parked forever even after finality. Falls back to 0 only when
/// no sibling record exists in ANY searched family (the lookup paths
/// that consume `account_index` degrade to the persister fallback on a
/// miss, so a wrong-but-plausible index only costs a round-trip).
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

/// Classify one funding-account record into the tracked-asset-lock
/// entries it implies: one candidate per credit output that pays an
/// address of the record's funding account. Outpoints already present
/// in `info.tracked_asset_locks` are omitted (live-tracked locks win).
///
/// Pure over `info` — the caller owns locking and insertion.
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
        // The record names an account the managed collection doesn't
        // hold (raced a removal, or a load-path gap). Nothing to match
        // against; the next scan round re-emits the record.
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
///
/// Insert-if-absent protects live entries from being *replaced* by a
/// reconstruction — but it also meant a proof-less entry (a
/// reconstruction from a pre-finality detection, or a live `Broadcast`
/// row stranded by an app kill) could never receive the chain proof a
/// later finalized record carries. This closes that gap without
/// clobbering anything a live flow owns:
///
/// - only entries whose `proof` is `None` AND whose status is
///   [`Broadcast`](AssetLockStatus::Broadcast) /
///   [`InstantSendLocked`](AssetLockStatus::InstantSendLocked) are
///   touched. A lock a live flow is actively completing leaves that
///   window within seconds: `wait_for_proof` attaches the IS/CL proof
///   through `advance_asset_lock_status` (making `proof` non-`None`),
///   and consumption tombstones it. What *remains* proof-less at
///   Broadcast/IS-locked when on-chain finality arrives is, by
///   elimination, a lock nobody is completing — a restore-scan
///   reconstruction or a stranded row — so the truthful terminal is
///   `RecoveredFromChain` ("final on Core, Platform-side consumption
///   unknown"), NOT `ChainLocked`, which every consumer reads as "in
///   flight". (An earlier revision upgraded to `ChainLocked`; after a
///   restore that rendered every historical funding tx as a pending
///   transfer.) In the benign race where a live `wait_for_proof` is
///   still running, its own `advance_asset_lock_status` overwrites the
///   status unconditionally moments later, so the live pipeline still
///   wins;
/// - [`Built`](AssetLockStatus::Built) (owned by an in-flight build),
///   [`Consumed`](AssetLockStatus::Consumed) (terminal), and
///   proof-carrying entries are left untouched.
///
/// Every richer field (funding type, identity index, amount) is
/// preserved — only `status` and `proof` advance.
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
///
/// For each record that passes [`is_reconstruction_candidate`], match
/// its credit outputs against the owning funding account and insert an
/// entry for every outpoint not already tracked — status per
/// [`recovered_status`] (`RecoveredFromChain` + chain proof for
/// finalized records, the live pipeline's pre-finality statuses for
/// mempool/unconfirmed detections). Already-tracked outpoints are
/// never replaced, but a finalized record upgrades a still-unproven
/// entry in place (see [`enrich_from_record`]). Returns the changeset
/// describing the inserted/upgraded entries (empty when nothing
/// changed) for the caller to persist alongside whatever else it is
/// flushing.
///
/// Callers should pre-filter with [`is_reconstruction_candidate`] and
/// skip the call entirely when no record qualifies — this function
/// takes the wallet-manager **write** lock.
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
///
/// A swept funding tx was provably beaten to one of its inputs, so it can
/// never confirm and its credit outputs will never be usable — but nothing
/// else ever cascades the removal into this table. Left alone, the entry
/// is a zombie the resume path re-broadcasts and then waits on without
/// bound, and the persisted mirror carries it forever. The changeset's
/// `removed` set is the same deletion channel a rejected-at-broadcast
/// `Built` row uses, and every store already applies it.
///
/// Removal is safe against the one way the verdict can reverse: a
/// chainlocked return re-emits the funding record through
/// `TransactionDetected` / `BlockProcessed`, and reconstruction re-inserts
/// the entry from it — the same path a restore scan uses.
///
/// The tracked map is inspected under the write lock (sweeps are rare and
/// carry few txids, so there is no hot path to protect), and untouched
/// wallets return an empty changeset without allocating.
///
/// Deliberately NO rejection undo, unlike the sweep's payment flips: if
/// the round this changeset rides is rejected, the in-memory entry is
/// gone while the mirror row survives — a session-local divergence only.
/// The rejection faults the wallet, the frozen watermark already forces
/// the restart, and `load()` there re-syncs from the mirror while the
/// re-scan re-emits the sweep (rejected rounds keep the loser's record)
/// and re-drops the entry — or re-inserts it through reconstruction if
/// the funding tx turned out to live. An undo ledger would buy nothing
/// that restart does not already guarantee.
pub(crate) async fn remove_tracked_asset_locks_for_swept(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    swept: &[dashcore::Txid],
) -> AssetLockChangeSet {
    let mut cs = AssetLockChangeSet::default();
    if swept.is_empty() {
        return cs;
    }
    // Hashed once, before the write lock: the loser slice is sized by the
    // network (the mempool alone tracks up to a thousand conflicts), and a
    // linear `contains` per tracked entry would put O(entries × losers)
    // work under the wallet-manager write lock.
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

/// One record's full reconstruction step: insert-if-absent, then let a
/// finalized record upgrade what's already tracked but still unproven
/// (the inserts carry their own proof already, so enrichment only ever
/// touches pre-existing entries). Callers own the wallet-manager write
/// lock — `reconstruct_candidates` reads `info.tracked_asset_locks`
/// under that same lock, so insert-if-absent holds without a re-check.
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
///
/// Why this exists: during a restore scan the filter walk detects the
/// historical asset-lock funding txs *before* any chainlock is applied,
/// so their entries insert at the pre-finality
/// [`Broadcast`](AssetLockStatus::Broadcast) status. The promotion to
/// chain-locked happens later, in bulk, when the tip chainlock arrives
/// (`apply_chain_lock` promotes every `InBlock` record at height `<=`
/// the chainlock) — and that promotion surfaces ONLY as a
/// `ChainLockProcessed` event, whose records never re-flow through
/// `TransactionDetected`/`BlockProcessed`. Without this hook the
/// entries stayed pre-finality for the whole session (observed on a
/// restored testnet wallet 2026-08-09: all 9 reconstructed locks stuck
/// at `Broadcast` until an app restart re-emitted their records).
///
/// Deliberately record-free: under the default
/// `keep-finalized-transactions=OFF` feature the promotion **evicts**
/// the full records and the event retains only their txids (see
/// `ManagedCoreFundsAccount::apply_chain_lock`), so reading the record
/// back here would find nothing — an earlier record-based revision of
/// this hook silently no-opped for exactly that reason. Everything
/// needed lives elsewhere: the entries to upgrade are keyed by txid in
/// `tracked_asset_locks`, and the chainlock's own height is a valid
/// `ChainAssetLockProof` height for anything the chainlock buries (the
/// same fact the resume path's CL-from-metadata fallback relies on).
///
/// The same upgrade guard as [`enrich_from_record`] applies: only
/// proof-less entries at `Broadcast` / `InstantSendLocked` are touched
/// — nothing live is completing an entry that is still proof-less when
/// on-chain finality arrives, so `RecoveredFromChain` is the truthful
/// terminal.
///
/// The event keys promoted txids by owning account type;
/// funding-family filtering happens on those keys, so the common case
/// (a chainlock promoting plain payments, or promoting nothing) never
/// takes the wallet-manager write lock.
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
