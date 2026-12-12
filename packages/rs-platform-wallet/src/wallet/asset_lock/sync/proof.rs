//! Proof lifecycle: waiting for proofs, validation, and IS-lock to ChainLock upgrade.

use std::time::Duration;

use dashcore::prelude::CoreBlockHeight;
use dashcore::{BlockHash, OutPoint, Transaction, Txid};
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::prelude::AssetLockProof;
use key_wallet::account::ManagedAccountCollection;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::PersistenceError;
use crate::error::PlatformWalletError;
use crate::wallet::persister::{TransientMissTally, WalletPersister};

use super::super::manager::AssetLockManager;
use super::super::tracked::AssetLockStatus;
use super::locate::{chain_proof_height_from_lookup, HeaderLookup, Located};

/// Minimum interval between mined-height lookups during a parked wait.
const LOCATE_MIN_INTERVAL: Duration = Duration::from_secs(30);
/// Periodic re-check interval while waiting on mined-height lookups.
const LOCATE_RETRY_INTERVAL: Duration = Duration::from_secs(60);
/// Maximum budget for a single mined-height lookup attempt.
const LOCATE_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum budget for a single SPV header hash read.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
enum HeaderRead {
    Answer(HeaderLookup),
    Stalled(Duration),
}

/// Whether a transaction record's own height may back a ChainLock proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wallet::asset_lock) enum RecordHeight {
    Usable(u32),
    Contradicted,
    Pending,
    None,
}

/// Once-per-wait log latches for the record-height SPV header check.
#[derive(Debug, Default)]
pub(in crate::wallet::asset_lock) struct RecordHeaderLog {
    logged_mismatch: bool,
    logged_missing: bool,
    logged_unread: bool,
    logged_network_mismatch: bool,
}

/// Mode parameterizing the unified [`AssetLockManager::poll_for_proof`] loop.
enum ProofPollMode {
    /// InstantSend or ChainLock from local record only (no mined-height lookup).
    AnyLocal(Transaction),
    /// InstantSend or ChainLock, falling back to mined-height lookup when record cannot prove.
    AnyResumed(Transaction),
    /// ChainLock proof only (checks tracked chain proof, record, and mined-height lookup).
    ChainLockOnly,
}

#[derive(Debug, Default)]
struct LocateState {
    last_lookup: Option<tokio::time::Instant>,
    last: Option<Located>,
    logged_placed: bool,
    logged_header_missing: bool,
    logged_header_mismatch: bool,
    logged_not_included: bool,
    logged_block_unverifiable: bool,
    logged_not_found: bool,
    logged_not_mined: bool,
    logged_chain_lock_short: bool,
    logged_network_mismatch: bool,
    logged_placement_invalidated: bool,
    logged_header_read_stalled: bool,
    logged_header_unreadable: bool,
    logged_unavailable_reason: Option<String>,
}

impl LocateState {
    fn lookup_due(&self) -> bool {
        !matches!(self.last, Some(Located::Mined { .. }))
            && self
                .last_lookup
                .is_none_or(|at| at.elapsed() >= LOCATE_MIN_INTERVAL)
    }

    fn record(&mut self, out_point: &OutPoint, located: Located) {
        match &located {
            Located::Mined { height, .. } if !self.logged_placed => {
                self.logged_placed = true;
                tracing::info!(outpoint = %out_point, height, "ChainLock wait: funding tx verified at SPV height");
            }
            Located::HeaderMissing { height } if !self.logged_header_missing => {
                self.logged_header_missing = true;
                tracing::warn!(outpoint = %out_point, height, "ChainLock wait: SPV header missing at DAPI height");
            }
            Located::HeaderMismatch { height } if !self.logged_header_mismatch => {
                self.logged_header_mismatch = true;
                tracing::warn!(outpoint = %out_point, height, "ChainLock wait: DAPI block differs from SPV header");
            }
            Located::NotIncluded { height } if !self.logged_not_included => {
                self.logged_not_included = true;
                tracing::warn!(outpoint = %out_point, height, "ChainLock wait: SPV block does not contain funding tx");
            }
            Located::BlockUnverifiable { height, reason } if !self.logged_block_unverifiable => {
                self.logged_block_unverifiable = true;
                tracing::warn!(outpoint = %out_point, height, %reason, "ChainLock wait: block inclusion unverifiable");
            }
            Located::NotFound if !self.logged_not_found => {
                self.logged_not_found = true;
                tracing::warn!(outpoint = %out_point, "ChainLock wait: DAPI does not know funding tx");
            }
            Located::NotMined if !self.logged_not_mined => {
                self.logged_not_mined = true;
                tracing::info!(outpoint = %out_point, "ChainLock wait: funding tx not mined yet");
            }
            Located::Unavailable(reason)
                if self.logged_unavailable_reason.as_deref() != Some(reason.as_str()) =>
            {
                self.logged_unavailable_reason = Some(reason.clone());
                tracing::warn!(outpoint = %out_point, %reason, "ChainLock wait: mined-height lookup unavailable");
            }
            _ => {}
        }
        self.last_lookup = Some(tokio::time::Instant::now());
        self.last = Some(located);
    }

    fn invalidate_placement(
        &mut self,
        out_point: &OutPoint,
        height: u32,
        verified: BlockHash,
        now: Option<BlockHash>,
    ) {
        self.last = None;
        self.logged_placed = false;
        if !self.logged_placement_invalidated {
            self.logged_placement_invalidated = true;
            tracing::warn!(
                outpoint = %out_point,
                height,
                %verified,
                ?now,
                "ChainLock wait: SPV header changed at placed height; discarding placement"
            );
        }
    }
}

/// Prefer `in_memory`, falling back to `persister.get_core_tx_record`.
pub(super) fn record_or_persister(
    in_memory: Option<TransactionRecord>,
    persister: &WalletPersister,
    txid: &Txid,
) -> Result<Option<TransactionRecord>, PersistenceError> {
    if let Some(record) = in_memory {
        return Ok(Some(record));
    }
    persister.get_core_tx_record(txid)
}

/// [`record_or_persister`], converting transient backend failures into `Ok(None)`.
pub(super) fn record_or_persister_tolerating_transient(
    in_memory: Option<TransactionRecord>,
    persister: &WalletPersister,
    txid: &Txid,
) -> Result<Option<TransactionRecord>, PersistenceError> {
    if let Some(record) = in_memory {
        return Ok(Some(record));
    }
    persister.get_core_tx_record_or_transient_miss(txid, &mut TransientMissTally::default())
}

/// Family-aware in-memory funding-tx record lookup across BIP44, BIP32,
/// CoinJoin (at `account_index`), and all DashPay receiving accounts.
pub(in crate::wallet::asset_lock) fn funding_tx_record(
    accounts: &ManagedAccountCollection,
    account_index: u32,
    txid: &Txid,
) -> Option<TransactionRecord> {
    let mut record = funding_accounts(accounts, account_index)
        .find_map(|account| account.transactions().get(txid).cloned())?;
    if !record.is_confirmed() && !matches!(record.context, TransactionContext::InstantSend(_)) {
        let lock = accounts.all_accounts().into_iter().find_map(|account| {
            match &account.transactions().get(txid)?.context {
                TransactionContext::InstantSend(lock) => Some(lock.clone()),
                _ => None,
            }
        });
        if let Some(lock) = lock {
            record.update_context(TransactionContext::InstantSend(lock));
        }
    }
    Some(record)
}

fn funding_accounts(
    accounts: &ManagedAccountCollection,
    account_index: u32,
) -> impl Iterator<Item = &ManagedCoreFundsAccount> {
    let index = ChildIndex::new(account_index).ok();
    [
        index.and_then(|i| accounts.standard_bip44_accounts.get(&i)),
        index.and_then(|i| accounts.standard_bip32_accounts.get(&i)),
        index.and_then(|i| accounts.coinjoin_accounts.get(&i)),
    ]
    .into_iter()
    .flatten()
    .chain(accounts.dashpay_receival_accounts.values())
}

/// True if any funding family reports `txid` in its finalized-txid set.
pub(in crate::wallet::asset_lock) fn funding_tx_is_finalized(
    accounts: &ManagedAccountCollection,
    account_index: u32,
    txid: &Txid,
) -> bool {
    funding_accounts(accounts, account_index).any(|account| account.transaction_is_finalized(txid))
}

/// True if `record` establishes local finality (InstantSend, InChainLockedBlock,
/// or InBlock buried under a matching-network applied ChainLock).
pub(in crate::wallet::asset_lock) fn record_holds_local_finality(
    record: &TransactionRecord,
    wallet_chain_lock_height: Option<CoreBlockHeight>,
    networks_match: bool,
) -> bool {
    match &record.context {
        TransactionContext::InstantSend(_) => true,
        TransactionContext::InChainLockedBlock(_) => record.height().is_some(),
        _ => {
            networks_match
                && matches!(
                    (wallet_chain_lock_height, record.height()),
                    (Some(chain_lock), Some(height)) if chain_lock >= height
                )
        }
    }
}

/// Poll-loop variant of [`record_or_persister`]: degrades all backend errors
/// to misses while logging permanent failures once per wait.
pub(super) fn record_or_persister_for_poll(
    in_memory: Option<TransactionRecord>,
    persister: &WalletPersister,
    txid: &Txid,
    state: &mut PollReadState,
) -> Option<TransactionRecord> {
    if let Some(record) = in_memory {
        return Some(record);
    }
    match persister.get_core_tx_record_or_transient_miss(txid, &mut state.transient_misses) {
        Ok(found) => found,
        Err(e) => {
            if !state.permanent_reported {
                state.permanent_reported = true;
                tracing::error!(
                    txid = %txid,
                    error = %e,
                    "Core tx-record fallback read permanently failing; waiting on live sync stream"
                );
            }
            None
        }
    }
}

/// Per-wait read diagnostics for [`record_or_persister_for_poll`].
#[derive(Debug, Default)]
pub(super) struct PollReadState {
    permanent_reported: bool,
    transient_misses: TransientMissTally,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Read a funding tx record from memory, falling back to `persister`.
    async fn read_tx_record(
        &self,
        account_index: u32,
        txid: &Txid,
        tolerate_transient: bool,
    ) -> Result<Option<TransactionRecord>, PlatformWalletError> {
        let in_memory = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            funding_tx_record(&info.core_wallet.accounts, account_index, txid)
        };
        let lookup = if tolerate_transient {
            record_or_persister_tolerating_transient(in_memory, &self.persister, txid)
        } else {
            record_or_persister(in_memory, &self.persister, txid)
        };
        lookup.map_err(|e| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Persister lookup for tx {txid} failed: {e}"
            ))
        })
    }

    /// Upgrade an InstantSend proof to a ChainLock proof if the funding tx is
    /// already locally `InChainLockedBlock`; otherwise return `proof` unchanged.
    pub(crate) async fn validate_or_upgrade_proof(
        &self,
        proof: AssetLockProof,
        account_index: u32,
        out_point: &OutPoint,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        if !matches!(&proof, AssetLockProof::Instant(_)) {
            return Ok(proof);
        }
        let Some(record) = self
            .read_tx_record(account_index, &out_point.txid, false)
            .await?
        else {
            return Ok(proof);
        };
        if matches!(record.context, TransactionContext::InChainLockedBlock(_)) {
            if let Some(height) = record.height() {
                tracing::debug!(
                    "Upgrading IS-lock proof to ChainLock proof for tx {} (height={height})",
                    out_point.txid
                );
                return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: height,
                    out_point: *out_point,
                }));
            }
        }
        Ok(proof)
    }

    /// Upgrade to a ChainLock proof, persist it on the tracked row as
    /// `ChainLocked`, and return the proof.
    pub(crate) async fn upgrade_to_persisted_chain_lock_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let chain_proof = self.upgrade_to_chain_lock_proof(out_point, timeout).await?;
        let cs = self
            .advance_asset_lock_status(
                out_point,
                AssetLockStatus::ChainLocked,
                Some(chain_proof.clone()),
            )
            .await?;
        self.queue_asset_lock_changeset(cs);
        Ok(chain_proof)
    }

    /// Build or wait for a ChainLock proof for a tracked asset lock (`timeout = None`
    /// waits indefinitely).
    pub(crate) async fn upgrade_to_chain_lock_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let txid = out_point.txid;
        let account_index = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.tracked_asset_locks
                .get(out_point)
                .map(|lock| lock.account_index)
                .ok_or_else(|| {
                    PlatformWalletError::AssetLockProofWait(format!(
                        "Asset lock {out_point} is not tracked"
                    ))
                })?
        };

        let record = self.read_tx_record(account_index, &txid, true).await?;
        if let Some(height) = record.as_ref().and_then(|r| {
            matches!(r.context, TransactionContext::InChainLockedBlock(_))
                .then(|| r.height())
                .flatten()
        }) {
            tracing::info!("Building ChainLock proof for tx {txid} (height={height})");
            return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                core_chain_locked_height: height,
                out_point: *out_point,
            }));
        }

        tracing::info!("Transaction {txid} not yet chain-locked, waiting for ChainLock...");
        self.poll_for_proof(
            out_point,
            account_index,
            timeout,
            ProofPollMode::ChainLockOnly,
        )
        .await
    }

    /// Wait for an InstantSend or ChainLock proof from local records only.
    pub(in crate::wallet::asset_lock) async fn wait_for_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let (account_index, tracked_tx) = self.tracked_account_and_tx(out_point).await?;
        self.poll_for_proof(
            out_point,
            account_index,
            timeout,
            ProofPollMode::AnyLocal(tracked_tx),
        )
        .await
    }

    /// Wait for a proof for a resumed lock, falling back to mined-height lookup
    /// whenever the record cannot prove finality.
    pub(in crate::wallet::asset_lock) async fn wait_for_resumed_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let (account_index, tracked_tx) = self.tracked_account_and_tx(out_point).await?;
        self.poll_for_proof(
            out_point,
            account_index,
            timeout,
            ProofPollMode::AnyResumed(tracked_tx),
        )
        .await
    }

    async fn tracked_account_and_tx(
        &self,
        out_point: &OutPoint,
    ) -> Result<(u32, Transaction), PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let lock = info.tracked_asset_locks.get(out_point).ok_or_else(|| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Asset lock {} is not tracked",
                out_point.txid
            ))
        })?;
        Ok((lock.account_index, lock.transaction.clone()))
    }

    /// Unified polling loop shared by `wait_for_proof`, `wait_for_resumed_proof`,
    /// and `upgrade_to_chain_lock_proof`.
    async fn poll_for_proof(
        &self,
        out_point: &OutPoint,
        account_index: u32,
        timeout: Option<Duration>,
        mode: ProofPollMode,
    ) -> Result<AssetLockProof, PlatformWalletError> {
        let deadline = timeout.map(|t| tokio::time::Instant::now() + t);
        let mut iter: u32 = 0;
        let mut read_state = PollReadState::default();
        let mut locate_state = LocateState::default();
        let mut record_header_log = RecordHeaderLog::default();
        let chain_only = matches!(mode, ProofPollMode::ChainLockOnly);
        let allow_lookup = !matches!(mode, ProofPollMode::AnyLocal(_));

        loop {
            iter += 1;
            // Arm Notify before reading state to prevent missed-wakeup races.
            let notified = self.lock_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            // Single read-lock snapshot for tracked chain proof, in-memory record, and diagnostics.
            let (tracked_cl_height, in_memory, wallet_cl_height) = {
                let wm = self.wallet_manager.read().await;
                let info = wm.get_wallet_info(&self.wallet_id);
                let tracked_cl = if chain_only {
                    info.and_then(|i| i.tracked_asset_locks.get(out_point))
                        .and_then(|lock| match &lock.proof {
                            Some(AssetLockProof::Chain(p)) => Some(p.core_chain_locked_height),
                            _ => None,
                        })
                } else {
                    None
                };
                let rec = info.and_then(|i| {
                    funding_tx_record(&i.core_wallet.accounts, account_index, &out_point.txid)
                });
                let cl_h = info
                    .and_then(|i| i.core_wallet.metadata.last_applied_chain_lock.as_ref())
                    .map(|cl| cl.block_height);
                (tracked_cl, rec, cl_h)
            };

            if let Some(h) = tracked_cl_height {
                tracing::info!(
                    outpoint = %out_point,
                    height = h,
                    "ChainLock wait resolved from tracked lock's chain proof"
                );
                return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: h,
                    out_point: *out_point,
                }));
            }

            tracing::debug!(
                outpoint = %out_point,
                iter,
                ?wallet_cl_height,
                in_memory_ctx = ?in_memory.as_ref().map(|r| &r.context),
                "poll_for_proof: iteration"
            );

            let record = record_or_persister_for_poll(
                in_memory,
                &self.persister,
                &out_point.txid,
                &mut read_state,
            );
            let mut record_cannot_prove = record.is_none();
            if let Some(record) = record.as_ref() {
                if let (
                    ProofPollMode::AnyLocal(tx) | ProofPollMode::AnyResumed(tx),
                    TransactionContext::InstantSend(instant_lock),
                ) = (&mode, &record.context)
                {
                    return Ok(AssetLockProof::Instant(InstantAssetLockProof::new(
                        instant_lock.clone(),
                        tx.clone(),
                        out_point.vout,
                    )));
                }
                match self
                    .record_chain_proof_height(record, deadline, &mut record_header_log)
                    .await
                {
                    RecordHeight::Usable(height) => {
                        tracing::info!(
                            outpoint = %out_point,
                            height,
                            "Proof wait resolved from record height verified against SPV headers"
                        );
                        return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                            core_chain_locked_height: height,
                            out_point: *out_point,
                        }));
                    }
                    RecordHeight::Contradicted | RecordHeight::None => {
                        record_cannot_prove = true;
                    }
                    RecordHeight::Pending => {
                        record_cannot_prove = false;
                    }
                }
            }

            let look_up = allow_lookup && record_cannot_prove;
            if look_up {
                if let Some(height) = self
                    .located_chain_proof_height(out_point, &mut locate_state, deadline)
                    .await
                {
                    tracing::info!(
                        outpoint = %out_point,
                        height,
                        record_ctx = ?record.as_ref().map(|r| &r.context),
                        "ChainLock proof height resolved via SPV-verified mined-height lookup"
                    );
                    return Ok(AssetLockProof::Chain(ChainAssetLockProof {
                        core_chain_locked_height: height,
                        out_point: *out_point,
                    }));
                }
            }

            let arm_retry = look_up || chain_only;
            let retry_tick = tokio::time::sleep(LOCATE_RETRY_INTERVAL);
            match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(PlatformWalletError::FinalityTimeout(*out_point));
                    }
                    tokio::select! {
                        _ = &mut notified => continue,
                        _ = retry_tick, if arm_retry => continue,
                        _ = tokio::time::sleep(remaining) => {
                            return Err(PlatformWalletError::FinalityTimeout(*out_point));
                        }
                    }
                }
                None => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = retry_tick, if arm_retry => {}
                    }
                }
            }
        }
    }

    /// Whether `record`'s height may back a ChainLock proof right now.
    pub(in crate::wallet::asset_lock) async fn record_chain_proof_height(
        &self,
        record: &TransactionRecord,
        deadline: Option<tokio::time::Instant>,
        log: &mut RecordHeaderLog,
    ) -> RecordHeight {
        let Some(height) = record.height() else {
            return RecordHeight::None;
        };
        if matches!(record.context, TransactionContext::InChainLockedBlock(_)) {
            return RecordHeight::Usable(height);
        }

        let (wallet_cl_height, networks_match) = self.wallet_chain_lock_state().await;
        if !wallet_cl_height.is_some_and(|cl| cl >= height) {
            return RecordHeight::Pending;
        }
        if !networks_match {
            if !log.logged_network_mismatch {
                log.logged_network_mismatch = true;
                tracing::error!(
                    sdk_network = ?self.sdk.network,
                    height,
                    "Refusing ChainLock proof from record height: wallet/SDK network mismatch"
                );
            }
            return RecordHeight::Pending;
        }

        let Some(recorded) = record.context.block_info().map(|info| info.block_hash()) else {
            return RecordHeight::Usable(height);
        };
        match self.header_hash_within(height, deadline).await {
            HeaderRead::Answer(HeaderLookup::Found(spv)) if spv == recorded => {
                RecordHeight::Usable(height)
            }
            HeaderRead::Answer(HeaderLookup::Found(_)) => {
                if !log.logged_mismatch {
                    log.logged_mismatch = true;
                    tracing::warn!(
                        height,
                        "SPV header at record height differs from record block; ignoring record"
                    );
                }
                RecordHeight::Contradicted
            }
            HeaderRead::Answer(HeaderLookup::Absent | HeaderLookup::NoSource) => {
                if !log.logged_missing {
                    log.logged_missing = true;
                    tracing::info!(
                        height,
                        "No SPV header stored at record height; accepting record block"
                    );
                }
                RecordHeight::Usable(height)
            }
            HeaderRead::Answer(HeaderLookup::Unreadable(reason)) => {
                if !log.logged_unread {
                    log.logged_unread = true;
                    tracing::warn!(height, %reason, "SPV header store unreadable; deferring");
                }
                RecordHeight::Pending
            }
            HeaderRead::Stalled(budget) => {
                if !log.logged_unread {
                    log.logged_unread = true;
                    tracing::warn!(height, ?budget, "SPV header read stalled; deferring");
                }
                RecordHeight::Pending
            }
        }
    }

    async fn header_hash_within(
        &self,
        height: u32,
        deadline: Option<tokio::time::Instant>,
    ) -> HeaderRead {
        let budget = deadline.map_or(HEADER_READ_TIMEOUT, |dl| {
            HEADER_READ_TIMEOUT.min(dl.saturating_duration_since(tokio::time::Instant::now()))
        });
        if budget.is_zero() {
            return HeaderRead::Stalled(budget);
        }
        match tokio::time::timeout(budget, self.mined_height_locator.header_hash_at(height)).await {
            Ok(answer) => HeaderRead::Answer(answer),
            Err(_) => HeaderRead::Stalled(budget),
        }
    }

    async fn wallet_chain_lock_state(&self) -> (Option<u32>, bool) {
        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id);
        let wallet_cl_height = info
            .and_then(|i| i.core_wallet.metadata.last_applied_chain_lock.as_ref())
            .map(|cl| cl.block_height);
        let networks_match = info.is_some_and(|i| i.network() == self.sdk.network);
        (wallet_cl_height, networks_match)
    }

    async fn located_chain_proof_height(
        &self,
        out_point: &OutPoint,
        state: &mut LocateState,
        deadline: Option<tokio::time::Instant>,
    ) -> Option<u32> {
        if state.lookup_due() {
            let budget = deadline.map_or(LOCATE_ATTEMPT_TIMEOUT, |dl| {
                LOCATE_ATTEMPT_TIMEOUT
                    .min(dl.saturating_duration_since(tokio::time::Instant::now()))
            });
            if !budget.is_zero() {
                let located = match tokio::time::timeout(
                    budget,
                    self.mined_height_locator.locate(&out_point.txid),
                )
                .await
                {
                    Ok(located) => located,
                    Err(_) => Located::Unavailable(format!("lookup timed out after {budget:?}")),
                };
                state.record(out_point, located);
            }
        }
        let located = state.last.clone()?;
        let (wallet_cl_height, networks_match) = self.wallet_chain_lock_state().await;
        let height = chain_proof_height_from_lookup(&located, wallet_cl_height, networks_match);
        if let (
            Some(h),
            Located::Mined {
                block_hash: verified,
                ..
            },
        ) = (height, &located)
        {
            return match self.header_hash_within(h, deadline).await {
                HeaderRead::Answer(HeaderLookup::Found(now)) if now == *verified => Some(h),
                HeaderRead::Answer(HeaderLookup::Found(now)) => {
                    state.invalidate_placement(out_point, h, *verified, Some(now));
                    None
                }
                HeaderRead::Answer(HeaderLookup::Absent) => {
                    state.invalidate_placement(out_point, h, *verified, None);
                    None
                }
                HeaderRead::Answer(HeaderLookup::Unreadable(reason)) => {
                    if !state.logged_header_unreadable {
                        state.logged_header_unreadable = true;
                        tracing::warn!(outpoint = %out_point, height = h, %reason, "SPV header unreadable on placement re-check");
                    }
                    None
                }
                HeaderRead::Answer(HeaderLookup::NoSource) => {
                    if !state.logged_header_unreadable {
                        state.logged_header_unreadable = true;
                        tracing::warn!(outpoint = %out_point, "No SPV header source to re-check placement");
                    }
                    None
                }
                HeaderRead::Stalled(budget) => {
                    if !state.logged_header_read_stalled {
                        state.logged_header_read_stalled = true;
                        tracing::warn!(outpoint = %out_point, height = h, ?budget, "SPV header read stalled on placement re-check");
                    }
                    None
                }
            };
        }
        if let (None, Located::Mined { height: placed, .. }) = (height, &located) {
            if !networks_match && !state.logged_network_mismatch {
                state.logged_network_mismatch = true;
                tracing::error!(
                    sdk_network = ?self.sdk.network,
                    outpoint = %out_point,
                    "Refusing looked-up ChainLock proof: wallet/SDK network mismatch"
                );
            } else if networks_match && !state.logged_chain_lock_short {
                state.logged_chain_lock_short = true;
                tracing::info!(
                    outpoint = %out_point,
                    height = placed,
                    ?wallet_cl_height,
                    "ChainLock wait: waiting for wallet ChainLock to reach mined block"
                );
            }
        }
        height
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::Network;
    use dpp::consensus::basic::identity::{
        InvalidAssetLockProofCoreChainHeightError, InvalidAssetLockProofTransactionHeightError,
        InvalidInstantAssetLockProofSignatureError,
    };
    use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
    use dpp::ProtocolError;
    use key_wallet::account::account_collection::DashpayAccountKey;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
    use key_wallet::test_utils::TestWalletContext;
    use key_wallet::{DerivationPath, ManagedAccountType};

    use super::super::super::test_harness::{
        bip44_account_type, block_hash, chain_locked_context, chain_proof, dummy_tx,
        in_block_context, instant_proof, tx_record, AssetLockHarness, HookedCoreTxPersister,
        ScriptedLocator,
    };
    use super::*;
    use crate::changeset::{PersistenceErrorKind, PlatformWalletPersistence};
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::test_support::funded_wallet_manager;
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::AssetLockFundingType;
    use crate::PaymentDelivery;

    fn mined(height: u32, seed: u8) -> Located {
        Located::Mined {
            height,
            block_hash: block_hash(seed),
        }
    }

    fn is_sig_error() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
            InvalidInstantAssetLockProofSignatureError::new().into(),
        )))
    }

    fn size_exceeded_error() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
            StateTransitionMaxSizeExceededError::new(20_481, 20_480).into(),
        )))
    }

    fn height_rejection_error() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
            InvalidAssetLockProofTransactionHeightError::new(100, Some(150)).into(),
        )))
    }

    fn cl_height_too_low_error() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::ConsensusError(Box::new(
            InvalidAssetLockProofCoreChainHeightError::new(100, 90).into(),
        )))
    }

    fn key_unavailable_error() -> dash_sdk::Error {
        dash_sdk::Error::Protocol(ProtocolError::Generic(format!(
            "{SIGNER_KEY_UNAVAILABLE_PREFIX}no key"
        )))
    }

    async fn proof_fixture(
        locator: Option<Arc<dyn super::super::locate::MinedHeightLocator>>,
        persistence: Arc<dyn PlatformWalletPersistence>,
        sdk_network: Network,
    ) -> (AssetLockHarness<ScriptedBroadcaster>, OutPoint, Transaction) {
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(sdk_network)
                .build()
                .expect("mock sdk"),
        );
        let mut h = AssetLockHarness::over(
            sdk,
            wm,
            wid,
            signer,
            Arc::new(ScriptedBroadcaster::accepting()),
            persistence,
        );
        if let Some(loc) = locator {
            h.manager = h.manager.with_mined_height_locator(loc);
        }
        let (op, tx, _) = h
            .build_and_track(
                1_000_000,
                AssetLockFundingType::IdentityRegistration,
                0,
                AssetLockStatus::Broadcast,
                None,
            )
            .await;
        (h, op, tx)
    }

    #[test]
    fn funding_tx_record_finds_bip44_bip32_coinjoin_dashpay_and_propagates_instant_send() {
        let mut ctx = TestWalletContext::new_random();

        // BIP44 + IS propagation from credit-output account
        let r_bip44 = tx_record(
            dummy_tx(0x42),
            bip44_account_type(0),
            TransactionContext::Mempool,
        );
        let mut locked = r_bip44.clone();
        locked.update_context(TransactionContext::InstantSend(InstantLock::default()));
        ctx.managed_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .insert(r_bip44.txid, r_bip44.clone());
        ctx.managed_wallet
            .accounts
            .asset_lock_shielded_address_topup
            .as_mut()
            .unwrap()
            .transactions_mut()
            .insert(r_bip44.txid, locked);
        let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &r_bip44.txid).unwrap();
        assert!(matches!(found.context, TransactionContext::InstantSend(_)));

        // BIP32-only
        let r_bip32 = tx_record(
            dummy_tx(0x55),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP32Account,
            },
            TransactionContext::Mempool,
        );
        ctx.managed_wallet
            .first_bip32_managed_account_mut()
            .unwrap()
            .transactions_mut()
            .insert(r_bip32.txid, r_bip32.clone());
        assert_eq!(
            funding_tx_record(&ctx.managed_wallet.accounts, 0, &r_bip32.txid)
                .unwrap()
                .txid,
            r_bip32.txid
        );
        assert!(funding_tx_record(&ctx.managed_wallet.accounts, 9, &r_bip32.txid).is_none());

        // CoinJoin-only
        let r_cj = tx_record(
            dummy_tx(0x77),
            AccountType::CoinJoin {
                index: ChildIndex::ZERO,
            },
            TransactionContext::Mempool,
        );
        ctx.managed_wallet
            .first_coinjoin_managed_account_mut()
            .unwrap()
            .transactions_mut()
            .insert(r_cj.txid, r_cj.clone());
        assert_eq!(
            funding_tx_record(&ctx.managed_wallet.accounts, 0, &r_cj.txid)
                .unwrap()
                .txid,
            r_cj.txid
        );

        // DashPay receival (index-independent)
        let (u, f) = ([0xAB; 32], [0xCD; 32]);
        let pool = AddressPool::new(
            DerivationPath::master(),
            AddressPoolType::Absent,
            5,
            Network::Testnet,
            &KeySource::NoKeySource,
        )
        .unwrap();
        let mut dp = ManagedCoreFundsAccount::new(
            ManagedAccountType::DashpayReceivingFunds {
                index: ChildIndex::new_const(7),
                user_identity_id: u,
                friend_identity_id: f,
                addresses: pool,
            },
            Network::Testnet,
        );
        let r_dp = tx_record(
            dummy_tx(0x66),
            AccountType::DashpayReceivingFunds {
                index: ChildIndex::new_const(7),
                user_identity_id: u,
                friend_identity_id: f,
            },
            TransactionContext::Mempool,
        );
        dp.transactions_mut().insert(r_dp.txid, r_dp.clone());
        ctx.managed_wallet
            .accounts
            .dashpay_receival_accounts
            .insert(
                DashpayAccountKey {
                    index: ChildIndex::new_const(7),
                    user_identity_id: u,
                    friend_identity_id: f,
                },
                dp,
            );
        assert_eq!(
            funding_tx_record(&ctx.managed_wallet.accounts, 0, &r_dp.txid)
                .unwrap()
                .txid,
            r_dp.txid
        );
        assert_eq!(
            funding_tx_record(&ctx.managed_wallet.accounts, 9, &r_dp.txid)
                .unwrap()
                .txid,
            r_dp.txid
        );
    }

    #[test]
    fn record_or_persister_helpers_handle_memory_fallback_transient_and_permanent_errors() {
        let wid = [1u8; 32];
        let mem = tx_record(
            dummy_tx(1),
            bip44_account_type(0),
            TransactionContext::Mempool,
        );
        let disk = tx_record(
            dummy_tx(2),
            bip44_account_type(0),
            TransactionContext::Mempool,
        );

        let rec = Arc::new(RecordingPersister::new());
        rec.insert_core_tx_record(wid, disk.clone());
        let wp = WalletPersister::new(wid, rec);

        // Prefers in-memory, falls back to persister, None on miss, None on NoPlatformPersistence
        assert_eq!(
            record_or_persister(Some(mem.clone()), &wp, &disk.txid)
                .unwrap()
                .unwrap()
                .txid,
            mem.txid
        );
        assert_eq!(
            record_or_persister(None, &wp, &disk.txid)
                .unwrap()
                .unwrap()
                .txid,
            disk.txid
        );
        assert!(record_or_persister(None, &wp, &Txid::from([9; 32]))
            .unwrap()
            .is_none());
        let noop = WalletPersister::new(wid, Arc::new(NoPlatformPersistence));
        assert!(record_or_persister(None, &noop, &disk.txid)
            .unwrap()
            .is_none());

        // Permanent vs transient error handling
        let perm = WalletPersister::new(
            wid,
            HookedCoreTxPersister::new(RecordingPersister::new(), |_, _| {
                Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Fatal,
                    "corrupt",
                ))
            }),
        );
        let trans = WalletPersister::new(
            wid,
            HookedCoreTxPersister::new(RecordingPersister::new(), |_, _| {
                Err(PersistenceError::backend_with_kind(
                    PersistenceErrorKind::Transient,
                    "busy",
                ))
            }),
        );
        assert!(record_or_persister(None, &perm, &disk.txid).is_err());
        assert!(
            record_or_persister_tolerating_transient(None, &trans, &disk.txid)
                .unwrap()
                .is_none()
        );
        assert!(record_or_persister_tolerating_transient(None, &perm, &disk.txid).is_err());

        // Poll read degrades permanent and transient errors to misses and latches permanent flag once.
        let mut state = PollReadState::default();
        assert!(record_or_persister_for_poll(None, &perm, &disk.txid, &mut state).is_none());
        assert!(state.permanent_reported);
        assert!(record_or_persister_for_poll(None, &perm, &disk.txid, &mut state).is_none());
        let mut tstate = PollReadState::default();
        assert!(record_or_persister_for_poll(None, &trans, &disk.txid, &mut tstate).is_none());
        assert!(!tstate.permanent_reported);
    }

    #[tokio::test(start_paused = true)]
    async fn submit_with_chain_lock_fallback_persists_proof_and_preserves_delivery_classes() {
        // 1. Unusable IS proof (signature or size refusal) persists ChainLock proof before resubmit.
        for first_err in [is_sig_error, size_exceeded_error] {
            let (h, op, tx) =
                proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
            h.insert_bip44_record(tx_record(
                tx.clone(),
                bip44_account_type(0),
                chain_locked_context(120, block_hash(1)),
            ))
            .await;
            let calls = AtomicUsize::new(0);
            let (res, effective) = h
                .manager
                .submit_with_chain_lock_fallback(
                    instant_proof(tx, 0),
                    None,
                    Some(Duration::from_secs(1)),
                    "test",
                    |proof, _| {
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        async move {
                            if n == 0 {
                                assert!(matches!(proof, AssetLockProof::Instant(_)));
                                Err(first_err())
                            } else {
                                assert!(matches!(proof, AssetLockProof::Chain(_)));
                                Ok("accepted")
                            }
                        }
                    },
                )
                .await
                .unwrap();
            assert_eq!(res.unwrap(), "accepted");
            assert_eq!(effective, chain_proof(op, 120));
            let row = h.tracked(&op).await.unwrap();
            assert_eq!(row.status, AssetLockStatus::ChainLocked);
            assert_eq!(row.proof, Some(chain_proof(op, 120)));
        }

        // 2. Never-sent resubmit after a dispatched attempt wraps in StateTransitionResultUnconfirmed.
        let (h, op, tx) =
            proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
        h.insert_bip44_record(tx_record(
            tx.clone(),
            bip44_account_type(0),
            chain_locked_context(120, block_hash(1)),
        ))
        .await;
        let calls = AtomicUsize::new(0);
        let (res, _) = h
            .manager
            .submit_with_chain_lock_fallback::<_, _, ()>(
                instant_proof(tx.clone(), 0),
                None,
                Some(Duration::from_secs(1)),
                "test",
                |_, _| {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            Err(is_sig_error())
                        } else {
                            Err(key_unavailable_error())
                        }
                    }
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            res,
            Err(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        ));

        // 3. Never-sent CL height retry after height-too-low wraps in StateTransitionResultUnconfirmed.
        let calls = AtomicUsize::new(0);
        let (res, _) = h
            .manager
            .submit_with_chain_lock_fallback::<_, _, ()>(
                chain_proof(op, 120),
                None,
                Some(Duration::from_secs(1)),
                "test",
                |_, _| {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            Err(cl_height_too_low_error())
                        } else {
                            Err(key_unavailable_error())
                        }
                    }
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            res,
            Err(dash_sdk::Error::StateTransitionResultUnconfirmed(_))
        ));

        // 4. First-attempt never-sent refusal stays NotSent (resumable lock held).
        let (res, _) = h
            .manager
            .submit_with_chain_lock_fallback::<_, _, ()>(
                chain_proof(op, 120),
                None,
                Some(Duration::from_secs(1)),
                "test",
                |_, _| async { Err(key_unavailable_error()) },
            )
            .await
            .unwrap();
        let err = h
            .manager
            .funded_lock_error(PlatformWalletError::Sdk(res.unwrap_err()), Some(op))
            .await;
        assert_eq!(err.payment_delivery(), PaymentDelivery::LockHeld(op));

        // 5. Size refusal (MaybeSent) -> CL resubmit fails NotSent -> wrapped as StateTransitionResultUnconfirmed (MaybeSent).
        let calls = AtomicUsize::new(0);
        let (res, _) = h
            .manager
            .submit_with_chain_lock_fallback::<_, _, ()>(
                instant_proof(tx, 0),
                None,
                Some(Duration::from_secs(1)),
                "test",
                |_, _| {
                    let n = calls.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if n == 0 {
                            Err(size_exceeded_error())
                        } else {
                            Err(key_unavailable_error())
                        }
                    }
                },
            )
            .await
            .unwrap();
        let sdk_err = res.unwrap_err();
        assert!(matches!(
            sdk_err,
            dash_sdk::Error::StateTransitionResultUnconfirmed(_)
        ));
        let err = h
            .manager
            .funded_lock_error(PlatformWalletError::Sdk(sdk_err), Some(op))
            .await;
        assert_eq!(err.payment_delivery(), PaymentDelivery::MaybeSent);
    }

    #[tokio::test(start_paused = true)]
    async fn chain_lock_wait_locator_header_checks_and_timeouts() {
        // 1. Tracked row's existing ChainLock proof resolves wait immediately.
        let (h, op, _tx) =
            proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
        h.manager
            .advance_asset_lock_status(
                &op,
                AssetLockStatus::ChainLocked,
                Some(chain_proof(op, 150)),
            )
            .await
            .unwrap();
        let p = h
            .manager
            .upgrade_to_chain_lock_proof(&op, Some(Duration::from_secs(1)))
            .await
            .unwrap();
        assert_eq!(p, chain_proof(op, 150));

        // 2. IS record without locator times out; with locator + matching SPV header + covering CL resolves.
        let (h, op, tx) =
            proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
        h.insert_bip44_record(tx_record(
            tx.clone(),
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        h.set_chain_lock(200).await;
        assert!(matches!(
            h.manager
                .upgrade_to_chain_lock_proof(&op, Some(Duration::from_secs(1)))
                .await,
            Err(PlatformWalletError::FinalityTimeout(actual)) if actual == op
        ));

        let loc = ScriptedLocator::answering(mined(100, 1), HeaderLookup::Found(block_hash(1)));
        let (h, op, tx) = proof_fixture(
            Some(loc),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        h.set_chain_lock(100).await;
        assert_eq!(
            h.manager
                .upgrade_to_chain_lock_proof(&op, Some(Duration::from_secs(1)))
                .await
                .unwrap(),
            chain_proof(op, 100)
        );

        // 3. Network mismatch refuses lookup path.
        let loc = ScriptedLocator::answering(mined(100, 1), HeaderLookup::Found(block_hash(1)));
        let (h, op, _) = proof_fixture(
            Some(loc),
            Arc::new(RecordingPersister::new()),
            Network::Mainnet,
        )
        .await;
        h.set_chain_lock(200).await;
        assert!(matches!(
            h.manager
                .upgrade_to_chain_lock_proof(&op, Some(Duration::from_secs(1)))
                .await,
            Err(PlatformWalletError::FinalityTimeout(_))
        ));

        // 4. Stalled lookup or stalled header read does not extend bounded wait.
        let loc = ScriptedLocator::answering(mined(100, 1), HeaderLookup::Found(block_hash(1)));
        loc.set_locate_delay(Some(Duration::from_secs(600)));
        let (h, op, _) = proof_fixture(
            Some(loc),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.set_chain_lock(200).await;
        let start = tokio::time::Instant::now();
        assert!(matches!(
            h.manager
                .upgrade_to_chain_lock_proof(&op, Some(Duration::from_secs(5)))
                .await,
            Err(PlatformWalletError::FinalityTimeout(_))
        ));
        assert!(start.elapsed() <= Duration::from_secs(6));

        // 5. Stale placement invalidated when SPV header changes or disappears, then re-verified.
        let loc = ScriptedLocator::with_sequence(
            [mined(100, 1)],
            mined(105, 2),
            HeaderLookup::Found(block_hash(9)),
        );
        loc.set_header(105, HeaderLookup::Found(block_hash(2)));
        let (h, op, _) = proof_fixture(
            Some(Arc::clone(&loc) as _),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.set_chain_lock(200).await;
        let p = h
            .manager
            .upgrade_to_chain_lock_proof(&op, Some(Duration::from_secs(90)))
            .await
            .unwrap();
        assert_eq!(p, chain_proof(op, 105));
        assert!(loc.locate_calls() >= 2);
    }

    #[tokio::test(start_paused = true)]
    async fn in_block_record_spv_header_verification_and_contradiction_handling() {
        // 1. Matching header / Absent / NoSource accept InBlock record covered by wallet CL.
        for header in [
            HeaderLookup::Found(block_hash(1)),
            HeaderLookup::Absent,
            HeaderLookup::NoSource,
        ] {
            let loc = ScriptedLocator::answering(Located::NotFound, header);
            let (h, op, tx) = proof_fixture(
                Some(Arc::clone(&loc) as _),
                Arc::new(RecordingPersister::new()),
                Network::Testnet,
            )
            .await;
            h.insert_bip44_record(tx_record(
                tx,
                bip44_account_type(0),
                in_block_context(100, block_hash(1)),
            ))
            .await;
            h.set_chain_lock(120).await;
            assert_eq!(
                h.manager
                    .wait_for_proof(&op, Some(Duration::from_secs(1)))
                    .await
                    .unwrap(),
                chain_proof(op, 100)
            );
            assert_eq!(loc.locate_calls(), 0, "usable record never triggers lookup");
        }

        // 2. Divergent SPV header refuses InBlock record in wait_for_proof and lets locator override in wait_for_resumed_proof.
        let loc = ScriptedLocator::answering(mined(105, 2), HeaderLookup::Found(block_hash(9)));
        loc.set_header(105, HeaderLookup::Found(block_hash(2)));
        let (h, op, tx) = proof_fixture(
            Some(Arc::clone(&loc) as _),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            in_block_context(100, block_hash(1)),
        ))
        .await;
        h.set_chain_lock(120).await;
        assert!(matches!(
            h.manager
                .wait_for_proof(&op, Some(Duration::from_secs(1)))
                .await,
            Err(PlatformWalletError::FinalityTimeout(_))
        ));
        assert_eq!(
            loc.locate_calls(),
            0,
            "non-resumed wait_for_proof never looks up"
        );
        assert_eq!(
            h.manager
                .wait_for_resumed_proof(&op, Some(Duration::from_secs(5)))
                .await
                .unwrap(),
            chain_proof(op, 105)
        );

        // 3. Unreadable header defers without accepting record or discarding placement.
        let loc =
            ScriptedLocator::answering(mined(100, 1), HeaderLookup::Unreadable("disk busy".into()));
        let (h, op, tx) = proof_fixture(
            Some(Arc::clone(&loc) as _),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            in_block_context(100, block_hash(1)),
        ))
        .await;
        h.set_chain_lock(120).await;
        assert!(matches!(
            h.manager
                .wait_for_proof(&op, Some(Duration::from_secs(1)))
                .await,
            Err(PlatformWalletError::FinalityTimeout(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn rejected_chain_proof_invalidation_and_recovery_paths() {
        assert!(
            AssetLockManager::<ScriptedBroadcaster>::rejected_chain_proof_needs_invalidation(
                &chain_proof(OutPoint::null(), 100),
                &height_rejection_error(),
            )
        );
        assert!(
            !AssetLockManager::<ScriptedBroadcaster>::rejected_chain_proof_needs_invalidation(
                &instant_proof(dummy_tx(1), 0),
                &height_rejection_error(),
            )
        );
        assert!(
            !AssetLockManager::<ScriptedBroadcaster>::rejected_chain_proof_needs_invalidation(
                &chain_proof(OutPoint::null(), 100),
                &is_sig_error(),
            )
        );

        // 1. ChainLocked rejected -> falls back to record's InstantSend proof.
        let (h, op, tx) =
            proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
        let cp = chain_proof(op, 100);
        h.manager
            .advance_asset_lock_status(&op, AssetLockStatus::ChainLocked, Some(cp.clone()))
            .await
            .unwrap();
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            TransactionContext::InstantSend(InstantLock::default()),
        ))
        .await;
        h.manager
            .invalidate_rejected_chain_proof(&op, &cp, &height_rejection_error())
            .await;
        let row = h.tracked(&op).await.unwrap();
        assert_eq!(row.status, AssetLockStatus::InstantSendLocked);
        assert!(matches!(row.proof, Some(AssetLockProof::Instant(_))));

        // 2. ChainLocked rejected with no local proof -> reverts to Broadcast (proof cleared).
        let (h, op, _) =
            proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
        let cp = chain_proof(op, 100);
        h.manager
            .advance_asset_lock_status(&op, AssetLockStatus::ChainLocked, Some(cp.clone()))
            .await
            .unwrap();
        h.manager
            .invalidate_rejected_chain_proof(&op, &cp, &height_rejection_error())
            .await;
        let row = h.tracked(&op).await.unwrap();
        assert_eq!(row.status, AssetLockStatus::Broadcast);
        assert_eq!(row.proof, None);

        // 3. ChainLocked rejected when record has a different ChainLock height -> replaces proof.
        let (h, op, tx) =
            proof_fixture(None, Arc::new(RecordingPersister::new()), Network::Testnet).await;
        let stale = chain_proof(op, 100);
        h.manager
            .advance_asset_lock_status(&op, AssetLockStatus::ChainLocked, Some(stale.clone()))
            .await
            .unwrap();
        h.insert_bip44_record(tx_record(
            tx,
            bip44_account_type(0),
            chain_locked_context(140, block_hash(2)),
        ))
        .await;
        h.manager
            .invalidate_rejected_chain_proof(&op, &stale, &height_rejection_error())
            .await;
        assert_eq!(
            h.tracked(&op).await.unwrap().proof,
            Some(chain_proof(op, 140))
        );

        // 4. RecoveredFromChain keeps its status, clears rejected proof, and rebuilds via locator on resume.
        let loc = ScriptedLocator::answering(mined(160, 4), HeaderLookup::Found(block_hash(4)));
        let (h, op, _) = proof_fixture(
            Some(loc),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        let stale = chain_proof(op, 100);
        h.manager
            .advance_asset_lock_status(
                &op,
                AssetLockStatus::RecoveredFromChain,
                Some(stale.clone()),
            )
            .await
            .unwrap();
        h.manager
            .invalidate_rejected_chain_proof(&op, &stale, &height_rejection_error())
            .await;
        let cleared = h.tracked(&op).await.unwrap();
        assert_eq!(cleared.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(cleared.proof, None);
        h.set_chain_lock(200).await;
        let (rebuilt, _) = h
            .manager
            .resume_asset_lock(&op, Some(Duration::from_secs(5)))
            .await
            .unwrap();
        assert_eq!(rebuilt, chain_proof(op, 160));
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::RecoveredFromChain
        );

        // 5. IS-timeout fallback persists rebuilt chain proof before deriving path.
        let loc = ScriptedLocator::answering(mined(130, 3), HeaderLookup::Found(block_hash(3)));
        let (h, op, _) = proof_fixture(
            Some(loc),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.set_chain_lock(200).await;
        let (rebuilt, _path) = h
            .manager
            .resolve_chain_proof_after_is_timeout(&op, Some(Duration::from_secs(5)))
            .await
            .unwrap();
        assert_eq!(rebuilt, chain_proof(op, 130));
        assert_eq!(
            h.tracked(&op).await.unwrap().status,
            AssetLockStatus::ChainLocked
        );
        assert_eq!(
            h.tracked(&op).await.unwrap().proof,
            Some(chain_proof(op, 130))
        );

        // 6. Zero-bound resume skips mined-height lookup.
        let loc = ScriptedLocator::answering(mined(130, 3), HeaderLookup::Found(block_hash(3)));
        let (h, op, _) = proof_fixture(
            Some(Arc::clone(&loc) as _),
            Arc::new(RecordingPersister::new()),
            Network::Testnet,
        )
        .await;
        h.set_chain_lock(200).await;
        let _ = h
            .manager
            .wait_for_resumed_proof(&op, Some(Duration::ZERO))
            .await;
        assert_eq!(loc.locate_calls(), 0);
    }
}
