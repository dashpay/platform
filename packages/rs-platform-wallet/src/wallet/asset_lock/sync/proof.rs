//! Proof lifecycle: waiting for proofs, validation, and IS-lock to ChainLock upgrade.

use crate::broadcaster::TransactionBroadcaster;
use std::time::Duration;

use dashcore::{BlockHash, OutPoint, Txid};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;

use crate::changeset::PersistenceError;
use crate::error::PlatformWalletError;
use crate::wallet::persister::{TransientMissTally, WalletPersister};

use super::super::manager::AssetLockManager;
use super::super::tracked::AssetLockStatus;
use super::locate::{chain_proof_height_from_lookup, HeaderLookup, Located};

const LOCATE_MIN_INTERVAL: Duration = Duration::from_secs(30);

const LOCATE_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// Longest a single mined-height lookup may hold the ChainLock-proof wait. The wait cannot see lock
/// events or its deadline while a lookup is in flight, so a stalled DAPI node must not be able to
/// stretch that window. One attempt makes two requests (the placement, then the block).
const LOCATE_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(20);

/// Longest a single SPV header read may hold the ChainLock-proof wait. Its own
/// cap, not [`LOCATE_ATTEMPT_TIMEOUT`]: the lookup that produced the placement
/// has already spent that budget, and the production header read takes three
/// locks, so a stalled reader must not push the wait past its deadline.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// The outcome of a bounded SPV header read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HeaderRead {
    /// The store answered — with a header, with "nothing there", or with a
    /// reason it could not answer.
    Answer(HeaderLookup),
    /// The read did not finish within the budget it was given.
    Stalled(Duration),
}

/// Whether a transaction record's own height may back a ChainLock proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wallet::asset_lock) enum RecordHeight {
    /// The height is good to build a proof at.
    Usable(u32),
    /// The SPV headers hold a different block at that height than the record
    /// names, so the record must not be used.
    Contradicted,
    /// Nothing was established this round: the wallet's ChainLock does not
    /// cover the height yet, or the header could not be read in time.
    Pending,
    /// The record carries no height at all.
    None,
}

/// Once-per-wait latches for the record-height header check, so a wait that
/// re-checks every few seconds logs each condition once.
#[derive(Debug, Default)]
pub(in crate::wallet::asset_lock) struct RecordHeaderLog {
    logged_mismatch: bool,
    logged_missing: bool,
    logged_unread: bool,
    logged_network_mismatch: bool,
}

/// Whether a proof wait may ask the mined-height locator when the record
/// cannot prove finality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MinedHeightLookup {
    /// The record only: a just-broadcast lock, whose record is still on its
    /// way and whose InstantSend lock is the proof to expect.
    Off,
    /// A resumed lock, whose earlier window has passed: its record may be
    /// gone or left without a height, and only the lookup can still place it.
    WhenRecordCannotProve,
}

/// Mined-height lookup state for ONE ChainLock-proof wait: the throttle, the
/// latest answer, and which conditions have already been logged.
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
                tracing::info!(
                    outpoint = %out_point,
                    height,
                    "ChainLock wait: funding tx inclusion verified against the SPV header at height {height}"
                );
            }
            Located::HeaderMissing { height } if !self.logged_header_missing => {
                self.logged_header_missing = true;
                tracing::warn!(
                    outpoint = %out_point,
                    height,
                    "ChainLock wait: DAPI places the funding tx at a height the SPV header store \
                     does not hold; not using it"
                );
            }
            Located::HeaderMismatch { height } if !self.logged_header_mismatch => {
                self.logged_header_mismatch = true;
                tracing::warn!(
                    outpoint = %out_point,
                    height,
                    "ChainLock wait: DAPI's block for the funding tx differs from the SPV header \
                     at that height; not using it"
                );
            }
            Located::NotIncluded { height } if !self.logged_not_included => {
                self.logged_not_included = true;
                tracing::warn!(
                    outpoint = %out_point,
                    height,
                    "ChainLock wait: the SPV-verified block at that height does not contain the \
                     funding tx; not using DAPI's placement"
                );
            }
            Located::BlockUnverifiable { height, reason } if !self.logged_block_unverifiable => {
                self.logged_block_unverifiable = true;
                tracing::warn!(
                    outpoint = %out_point,
                    height,
                    reason = %reason,
                    "ChainLock wait: could not verify the funding tx's inclusion in the \
                     SPV-verified block"
                );
            }
            Located::NotFound if !self.logged_not_found => {
                self.logged_not_found = true;
                tracing::warn!(
                    outpoint = %out_point,
                    "ChainLock wait: DAPI does not know the funding tx"
                );
            }
            Located::NotMined if !self.logged_not_mined => {
                self.logged_not_mined = true;
                tracing::info!(
                    outpoint = %out_point,
                    "ChainLock wait: the funding tx is not mined yet"
                );
            }
            Located::Unavailable(reason)
                if self.logged_unavailable_reason.as_deref() != Some(reason.as_str()) =>
            {
                self.logged_unavailable_reason = Some(reason.clone());
                tracing::warn!(
                    outpoint = %out_point,
                    reason = %reason,
                    "ChainLock wait: mined-height lookup unavailable; will retry on the next \
                     lock event or tick"
                );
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
                "ChainLock wait: the SPV header at height {height} no longer matches the block \
                 the funding tx was verified in (verified={verified}, now={now:?}); discarding \
                 the placement and looking it up again"
            );
        }
    }
}

/// Upper bound on how long either lock-waiter sleeps before RE-READING the
/// transaction record, notify or no notify.
///
/// The waiters were originally pure notify-driven: state was assumed to be
/// readable the moment the wake fired, and no wake meant no change. Field
/// evidence (2026-08-18, S21 testnet, bisected to rust-dashcore
/// b056d07c..1f5dd24f) broke that assumption: a self-broadcast asset lock's
/// InstantSend context upgrade demonstrably ran within ~2s of broadcast, yet
/// the waiter never observed it across its whole 300s InstantSend-preference
/// window — every shield/invite/identity funding degraded to ChainLock
/// finality (~2.5-3 min on testnet; 5m50s worst observed). Root-cause
/// localization of the visibility divergence is tracked separately; this
/// bounded re-poll makes the waiters correct under EVERY wake/visibility
/// ordering — the worst possible miss now costs one second, not a chainlock.
const LOCK_STATE_RE_POLL: std::time::Duration = std::time::Duration::from_secs(1);

pub(super) fn record_or_persister(
    in_memory: Option<TransactionRecord>,
    persister: &crate::wallet::persister::WalletPersister,
    txid: &Txid,
) -> Result<Option<TransactionRecord>, crate::changeset::PersistenceError> {
    if let Some(record) = in_memory {
        return Ok(Some(record));
    }
    persister.get_core_tx_record(txid)
}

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

pub(in crate::wallet::asset_lock) fn funding_tx_record(
    accounts: &key_wallet::account::ManagedAccountCollection,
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
    accounts: &key_wallet::account::ManagedAccountCollection,
    account_index: u32,
) -> impl Iterator<Item = &key_wallet::managed_account::ManagedCoreFundsAccount> {
    let index = ChildIndex::new(account_index).ok();
    let at_index = [
        index.and_then(|index| accounts.standard_bip44_accounts.get(&index)),
        index.and_then(|index| accounts.standard_bip32_accounts.get(&index)),
        index.and_then(|index| accounts.coinjoin_accounts.get(&index)),
    ];
    at_index
        .into_iter()
        .flatten()
        .chain(accounts.dashpay_receival_accounts.values())
}

pub(in crate::wallet::asset_lock) fn funding_tx_is_finalized(
    accounts: &key_wallet::account::ManagedAccountCollection,
    account_index: u32,
    txid: &Txid,
) -> bool {
    funding_accounts(accounts, account_index).any(|account| account.transaction_is_finalized(txid))
}

pub(in crate::wallet::asset_lock) fn record_holds_local_finality(
    record: &TransactionRecord,
    wallet_chain_lock_height: Option<dashcore::prelude::CoreBlockHeight>,
    networks_match: bool,
) -> bool {
    use key_wallet::transaction_checking::TransactionContext;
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

/// Variant of [`record_or_persister`] for poll loops: never aborts the wait,
/// whatever the persister does.
pub(super) fn record_or_persister_for_poll(
    in_memory: Option<TransactionRecord>,
    persister: &crate::wallet::persister::WalletPersister,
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
                    "Core tx-record fallback read is permanently failing; waiting on the \
                     live sync stream instead until this wait's timeout"
                );
            }
            None
        }
    }
}

/// Read diagnostics for ONE wait, owned by the polling loop.
#[derive(Debug, Default)]
pub(super) struct PollReadState {
    permanent_reported: bool,
    transient_misses: crate::wallet::persister::TransientMissTally,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) async fn validate_or_upgrade_proof(
        &self,
        proof: dpp::prelude::AssetLockProof,
        account_index: u32,
        out_point: &OutPoint,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use key_wallet::transaction_checking::TransactionContext;

        if !matches!(&proof, dpp::prelude::AssetLockProof::Instant(_)) {
            return Ok(proof);
        }

        let in_memory = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            funding_tx_record(&info.core_wallet.accounts, account_index, &out_point.txid)
        };

        let record =
            record_or_persister(in_memory, &self.persister, &out_point.txid).map_err(|e| {
                PlatformWalletError::AssetLockProofWait(format!(
                    "Persister lookup for tx {} failed: {}",
                    out_point.txid, e
                ))
            })?;
        let Some(record) = record else {
            return Ok(proof);
        };

        if matches!(record.context, TransactionContext::InChainLockedBlock(_)) {
            if let Some(height) = record.height() {
                tracing::debug!(
                    "Upgrading IS-lock proof to ChainLock proof for tx {} (height={})",
                    out_point.txid,
                    height,
                );
                return Ok(dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                    core_chain_locked_height: height,
                    out_point: *out_point,
                }));
            }
        }

        Ok(proof)
    }

    pub(crate) async fn upgrade_to_persisted_chain_lock_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        let chain_proof = self.upgrade_to_chain_lock_proof(out_point, timeout).await?;
        // The same advance the shielded and platform-address fallbacks made
        // inline: a consumed row, an untracked one or a removed wallet is an
        // error before the resubmit. A `RecoveredFromChain` row keeps its
        // status, as on a resume: the proof says nothing about Platform-side
        // consumption, and advancing it would list a recipient-less row as an
        // unassigned top-up even when the caller's resume is then refused.
        // Each status is checked under the write that applies it.
        let advanced = self
            .advance_asset_lock_status_if(
                out_point,
                |status| *status != AssetLockStatus::RecoveredFromChain,
                AssetLockStatus::ChainLocked,
                Some(chain_proof.clone()),
            )
            .await?;
        let cs = match advanced {
            Some(cs) => cs,
            None => {
                let kept = self
                    .advance_asset_lock_status_if(
                        out_point,
                        |status| *status == AssetLockStatus::RecoveredFromChain,
                        AssetLockStatus::RecoveredFromChain,
                        Some(chain_proof.clone()),
                    )
                    .await?;
                match kept {
                    Some(cs) => cs,
                    // The row left `RecoveredFromChain` in between: advanced
                    // as any other.
                    None => {
                        self.advance_asset_lock_status(
                            out_point,
                            AssetLockStatus::ChainLocked,
                            Some(chain_proof.clone()),
                        )
                        .await?
                    }
                }
            }
        };
        self.queue_asset_lock_changeset(cs);
        Ok(chain_proof)
    }

    pub(crate) async fn upgrade_to_chain_lock_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use key_wallet::transaction_checking::TransactionContext;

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
                        "Asset lock {} is not tracked",
                        out_point
                    ))
                })?
        };

        // Check if already chain-locked. Falls back to the persister if
        // the in-memory map already evicted the record (default config).
        let in_memory = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            funding_tx_record(&info.core_wallet.accounts, account_index, &txid)
        };

        let record = record_or_persister_tolerating_transient(in_memory, &self.persister, &txid)
            .map_err(|e| {
                PlatformWalletError::AssetLockProofWait(format!(
                    "Persister lookup for tx {} failed: {}",
                    txid, e
                ))
            })?;
        let height = match &record {
            Some(record) if matches!(record.context, TransactionContext::InChainLockedBlock(_)) => {
                record.height()
            }
            _ => None,
        };

        let height = match height {
            Some(h) => h,
            None => {
                tracing::info!(
                    "Transaction {} not yet chain-locked, waiting for ChainLock...",
                    txid
                );
                self.wait_for_chain_lock(account_index, out_point, timeout)
                    .await?
            }
        };

        tracing::info!(
            "Building ChainLock proof for tx {} (height={}, SPV-verified locally)",
            txid,
            height,
        );

        Ok(dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: height,
            out_point: *out_point,
        }))
    }

    async fn wait_for_chain_lock(
        &self,
        account_index: u32,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<u32, PlatformWalletError> {
        let deadline = timeout.map(|t| tokio::time::Instant::now() + t);
        let mut read_state = PollReadState::default();
        let mut locate_state = LocateState::default();
        let mut record_header_log = RecordHeaderLog::default();

        loop {
            let notified = self.lock_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            // Reconstruction attaches a chain proof to the tracked lock from a
            // chain-locked record that the funding accounts may no longer hold.
            if let Some(h) = self.tracked_chain_proof_height(out_point).await {
                tracing::info!(
                    "ChainLock wait for tx {} resolved from the tracked lock's chain proof ({})",
                    out_point.txid,
                    h,
                );
                return Ok(h);
            }

            let in_memory = {
                let wm = self.wallet_manager.read().await;
                wm.get_wallet_info(&self.wallet_id).and_then(|info| {
                    funding_tx_record(&info.core_wallet.accounts, account_index, &out_point.txid)
                })
            };
            let record = record_or_persister_for_poll(
                in_memory,
                &self.persister,
                &out_point.txid,
                &mut read_state,
            );
            let mut record_height_usable = false;
            if let Some(record) = record.as_ref() {
                match self
                    .record_chain_proof_height(record, deadline, &mut record_header_log)
                    .await
                {
                    RecordHeight::Usable(h) => {
                        tracing::info!(
                            "ChainLock wait for tx {} resolved from the record's own height \
                             ({}), checked against the SPV header chain",
                            out_point.txid,
                            h,
                        );
                        return Ok(h);
                    }
                    RecordHeight::Contradicted | RecordHeight::None => {
                        record_height_usable = false;
                    }
                    RecordHeight::Pending => record_height_usable = true,
                }
            }

            if !record_height_usable {
                if let Some(h) = self
                    .located_chain_proof_height(out_point, &mut locate_state, deadline)
                    .await
                {
                    tracing::info!(
                        "ChainLock proof height {} for tx {} taken from a mined-height lookup \
                         verified against the SPV header chain (record ctx={:?})",
                        h,
                        out_point.txid,
                        record.as_ref().map(|r| &r.context),
                    );
                    return Ok(h);
                }
            }

            // Wait for a lock event, the retry tick, or the deadline when
            // one is configured. The `notified` future is the one we armed
            // above, so any CL/IS event since then is already buffered into it.
            let retry_tick = tokio::time::sleep(LOCATE_RETRY_INTERVAL);
            match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(PlatformWalletError::FinalityTimeout(*out_point));
                    }
                    // Sleep at most LOCK_STATE_RE_POLL per iteration so the
                    // record is re-read every second even when its state
                    // changed without (or before) a wake — see the constant's
                    // doc for the field evidence. Timing out a SLICE is not a
                    // deadline expiry: only a zero `remaining` above ends the
                    // wait.
                    let slice = remaining.min(LOCK_STATE_RE_POLL);
                    tokio::select! {
                        _ = &mut notified => continue,
                        _ = retry_tick => continue,
                        _ = tokio::time::sleep(slice) => continue,
                    }
                }
                // No deadline: wait indefinitely, re-checking on each wake.
                //
                // NOT bounded by `LOCK_STATE_RE_POLL`. That bound exists for
                // the deadline arm, where a missed wake costs the whole
                // InstantSend-preference window; here there is no window to
                // lose, and `retry_tick` already re-reads the record every
                // `LOCATE_RETRY_INTERVAL`. Adding a one-second wake on this
                // arm only defeats that throttle — it doubles the lookups an
                // unmined transaction performs while it waits.
                None => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = retry_tick => {}
                    }
                    continue;
                }
            }
        }
    }

    /// Returns the height of the ChainLock proof the tracked lock already carries.
    async fn tracked_chain_proof_height(&self, out_point: &OutPoint) -> Option<u32> {
        let wm = self.wallet_manager.read().await;
        let lock = wm
            .get_wallet_info(&self.wallet_id)?
            .tracked_asset_locks
            .get(out_point)?;
        match &lock.proof {
            Some(dpp::prelude::AssetLockProof::Chain(proof)) => {
                Some(proof.core_chain_locked_height)
            }
            _ => None,
        }
    }

    pub(in crate::wallet::asset_lock) async fn record_chain_proof_height(
        &self,
        record: &TransactionRecord,
        deadline: Option<tokio::time::Instant>,
        log: &mut RecordHeaderLog,
    ) -> RecordHeight {
        use key_wallet::transaction_checking::TransactionContext;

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
                    "REFUSING to build a ChainLock proof from the record's height — the \
                     wallet's declared network does not match the SDK's. Persisted state \
                     was likely loaded into the wrong network."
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
                        "the SPV header at the record's height is a different block than the \
                         record names; not building a proof from the record"
                    );
                }
                RecordHeight::Contradicted
            }
            HeaderRead::Answer(HeaderLookup::Absent)
            | HeaderRead::Answer(HeaderLookup::NoSource) => {
                if !log.logged_missing {
                    log.logged_missing = true;
                    tracing::info!(
                        height,
                        "no SPV header stored at the record's height; accepting the record's \
                         own block"
                    );
                }
                RecordHeight::Usable(height)
            }
            HeaderRead::Answer(HeaderLookup::Unreadable(reason)) => {
                if !log.logged_unread {
                    log.logged_unread = true;
                    tracing::warn!(
                        height,
                        reason = %reason,
                        "SPV header store could not be read at the record's height; not \
                         building a proof from the record this round"
                    );
                }
                RecordHeight::Pending
            }
            HeaderRead::Stalled(budget) => {
                if !log.logged_unread {
                    log.logged_unread = true;
                    tracing::warn!(
                        height,
                        "SPV header read at the record's height did not complete within \
                         {budget:?}; not building a proof from the record this round"
                    );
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
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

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
            match self.header_hash_within(h, deadline).await {
                HeaderRead::Answer(HeaderLookup::Found(now)) if now == *verified => return Some(h),
                HeaderRead::Answer(HeaderLookup::Found(now)) => {
                    state.invalidate_placement(out_point, h, *verified, Some(now));
                    return None;
                }
                HeaderRead::Answer(HeaderLookup::Absent) => {
                    state.invalidate_placement(out_point, h, *verified, None);
                    return None;
                }
                HeaderRead::Answer(HeaderLookup::Unreadable(reason)) => {
                    if !state.logged_header_unreadable {
                        state.logged_header_unreadable = true;
                        tracing::warn!(
                            outpoint = %out_point,
                            reason = %reason,
                            "ChainLock wait: SPV header store could not be read at height {h}; \
                             not using the placement this round"
                        );
                    }
                    return None;
                }
                HeaderRead::Answer(HeaderLookup::NoSource) => {
                    if !state.logged_header_unreadable {
                        state.logged_header_unreadable = true;
                        tracing::warn!(
                            outpoint = %out_point,
                            "ChainLock wait: no SPV header source to re-check the placement \
                             against; not using it"
                        );
                    }
                    return None;
                }
                HeaderRead::Stalled(budget) => {
                    if !state.logged_header_read_stalled {
                        state.logged_header_read_stalled = true;
                        tracing::warn!(
                            outpoint = %out_point,
                            "ChainLock wait: SPV header read at height {h} did not complete \
                             within {budget:?}; not using the placement this round"
                        );
                    }
                    return None;
                }
            }
        }
        if let (None, Located::Mined { height: placed, .. }) = (height, &located) {
            if !networks_match && !state.logged_network_mismatch {
                state.logged_network_mismatch = true;
                tracing::error!(
                    sdk_network = ?self.sdk.network,
                    outpoint = %out_point,
                    "ChainLock wait: REFUSING to build a proof from the looked-up height — the \
                     wallet's declared network does not match the SDK's"
                );
            } else if networks_match && !state.logged_chain_lock_short {
                state.logged_chain_lock_short = true;
                tracing::info!(
                    outpoint = %out_point,
                    height = placed,
                    wallet_cl_height = ?wallet_cl_height,
                    "ChainLock wait: waiting for the wallet's ChainLock to reach the funding tx's block"
                );
            }
        }
        height
    }

    pub(in crate::wallet::asset_lock) async fn wait_for_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        self.wait_for_proof_with(out_point, timeout, MinedHeightLookup::Off)
            .await
    }

    pub(in crate::wallet::asset_lock) async fn wait_for_resumed_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        self.wait_for_proof_with(out_point, timeout, MinedHeightLookup::WhenRecordCannotProve)
            .await
    }

    async fn wait_for_proof_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        lookup: MinedHeightLookup,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
        use key_wallet::transaction_checking::TransactionContext;

        tracing::info!(outpoint = %out_point, ?timeout, "wait_for_proof: entered");
        let deadline = timeout.map(|t| tokio::time::Instant::now() + t);
        let mut iter: u32 = 0;
        let mut record_header_log = RecordHeaderLog::default();
        let mut read_state = PollReadState::default();
        let mut locate_state = LocateState::default();

        let (account_index, tracked_tx) = {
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
            (lock.account_index, lock.transaction.clone())
        };

        loop {
            iter += 1;
            let notified = self.lock_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            // Snapshot the wallet's global CL state for diagnostics.
            let (wallet_cl_height, in_memory_tx_ctx, in_memory_tx_height) = {
                let wm = self.wallet_manager.read().await;
                let info = wm.get_wallet_info(&self.wallet_id);
                let cl_h = info
                    .as_ref()
                    .and_then(|i| i.core_wallet.metadata.last_applied_chain_lock.as_ref())
                    .map(|cl| cl.block_height);
                let rec = info.as_ref().and_then(|i| {
                    funding_tx_record(&i.core_wallet.accounts, account_index, &out_point.txid)
                });
                let ctx = rec.as_ref().map(|r| format!("{:?}", r.context));
                let h = rec.as_ref().and_then(|r| r.height());
                (cl_h, ctx, h)
            };
            tracing::debug!(
                outpoint = %out_point,
                iter,
                wallet_cl_height = ?wallet_cl_height,
                in_memory_tx_ctx = ?in_memory_tx_ctx,
                in_memory_tx_height = ?in_memory_tx_height,
                "wait_for_proof: iteration"
            );
            // Check the transaction record context for finality. Falls
            // back to the persister so a chainlocked record evicted
            // from the in-memory map is still observed.
            let in_memory = {
                let wm = self.wallet_manager.read().await;
                wm.get_wallet_info(&self.wallet_id).and_then(|info| {
                    funding_tx_record(&info.core_wallet.accounts, account_index, &out_point.txid)
                })
            };
            let record = record_or_persister_for_poll(
                in_memory,
                &self.persister,
                &out_point.txid,
                &mut read_state,
            );
            let mut record_cannot_prove = record.is_none();
            if let Some(record) = record {
                match &record.context {
                    TransactionContext::InstantSend(instant_lock) => {
                        return Ok(dpp::prelude::AssetLockProof::Instant(
                            InstantAssetLockProof::new(
                                instant_lock.clone(),
                                tracked_tx,
                                out_point.vout,
                            ),
                        ));
                    }
                    TransactionContext::InChainLockedBlock(_) => {
                        if let Some(height) = record.height() {
                            return Ok(dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                                core_chain_locked_height: height,
                                out_point: *out_point,
                            }));
                        }
                        record_cannot_prove = true;
                    }
                    _ => {
                        match self
                            .record_chain_proof_height(&record, deadline, &mut record_header_log)
                            .await
                        {
                            RecordHeight::Usable(height) => {
                                tracing::info!(
                                    "Building ChainLock proof for tx {} from the record's \
                                     height ({}), checked against the SPV header chain",
                                    out_point.txid,
                                    height,
                                );
                                return Ok(dpp::prelude::AssetLockProof::Chain(
                                    ChainAssetLockProof {
                                        core_chain_locked_height: height,
                                        out_point: *out_point,
                                    },
                                ));
                            }
                            RecordHeight::Contradicted | RecordHeight::None => {
                                record_cannot_prove = true;
                            }
                            RecordHeight::Pending => {}
                        }
                    }
                }
            }

            let look_up = lookup == MinedHeightLookup::WhenRecordCannotProve && record_cannot_prove;
            if look_up {
                if let Some(height) = self
                    .located_chain_proof_height(out_point, &mut locate_state, deadline)
                    .await
                {
                    tracing::info!(
                        "Building ChainLock proof for tx {} at height {} from a mined-height \
                         lookup verified against the SPV header chain",
                        out_point.txid,
                        height,
                    );
                    return Ok(dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                        core_chain_locked_height: height,
                        out_point: *out_point,
                    }));
                }
            }

            // Wait for a lock event notification, the lookup's retry tick
            // while it is looking up, or the deadline when one is
            // configured. The `notified` future is the one we armed above,
            // so any IS/CL event since then is already buffered into it.
            let retry_tick = tokio::time::sleep(LOCATE_RETRY_INTERVAL);
            match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return Err(PlatformWalletError::FinalityTimeout(*out_point));
                    }
                    // Sleep at most LOCK_STATE_RE_POLL per iteration so the
                    // record is re-read every second even when its state
                    // changed without (or before) a wake — see the constant's
                    // doc for the field evidence. Timing out a SLICE is not a
                    // deadline expiry: only a zero `remaining` above ends the
                    // wait.
                    let slice = remaining.min(LOCK_STATE_RE_POLL);
                    tokio::select! {
                        _ = &mut notified => continue,
                        _ = retry_tick, if look_up => continue,
                        _ = tokio::time::sleep(slice) => continue,
                    }
                }
                // No deadline: still cap the sleep so state changes that
                // arrive without a wake are observed within a second (an
                // InstantSend lock is still preferred here). While `look_up`
                // holds, the mined-height lookup is then paced by
                // `LOCATE_MIN_INTERVAL` (via `LocateState::lookup_due`) rather
                // than by `retry_tick`.
                None => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = retry_tick, if look_up => {}
                        _ = tokio::time::sleep(LOCK_STATE_RE_POLL) => {}
                    }
                    continue;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod chain_lock_wait_tests;
