//! Proof lifecycle: waiting for proofs, validation, and IS-lock to ChainLock upgrade.

use crate::broadcaster::TransactionBroadcaster;
use std::future::Future;
use std::time::Duration;

use dashcore::{BlockHash, OutPoint, Txid};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::TransactionRecord;
use key_wallet::transaction_checking::TransactionContext;

use crate::changeset::PersistenceError;
use crate::error::PlatformWalletError;
use crate::manager::{run_blocking_load, PersisterReadAfterShutdown};
use crate::wallet::persister::{TransientMissTally, WalletPersister};

use super::super::manager::AssetLockManager;
use super::super::tracked::AssetLockStatus;
use super::locate::{chain_proof_height_from_lookup, HeaderLookup, Located};

/// Cancellation precedence follows the caller's timeout, not the remaining budget.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FinalityReadPolicy {
    Probe,
    Wait,
}

impl From<Option<Duration>> for FinalityReadPolicy {
    fn from(timeout: Option<Duration>) -> Self {
        if timeout == Some(Duration::ZERO) {
            Self::Probe
        } else {
            Self::Wait
        }
    }
}

/// Least time between two mined-height lookups of the same transaction while a
/// ChainLock-proof wait is parked. Lock events arrive every block and per
/// InstantSend lock; this keeps them from turning into a DAPI request each.
const LOCATE_MIN_INTERVAL: Duration = Duration::from_secs(30);

/// How long a parked ChainLock-proof wait sleeps without a lock event before
/// re-checking, so a DAPI outage or an SPV disconnect that heals is noticed
/// without waiting for the next event.
const LOCATE_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// Longest a single mined-height lookup may hold the ChainLock-proof wait.
/// The wait cannot see lock events or its deadline while a lookup is
/// in flight, so a stalled DAPI node must not be able to stretch that window.
/// One attempt makes two requests (the placement, then the block).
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
    /// The `Unavailable` reason last logged, so a repeat of the same failure
    /// stays quiet and a new one is logged.
    logged_unavailable_reason: Option<String>,
}

impl LocateState {
    /// A lookup is due unless the transaction is already placed — after that
    /// only the wallet's ChainLock can be short, which needs no DAPI call — or
    /// the previous lookup was too recent.
    fn lookup_due(&self) -> bool {
        !matches!(self.last, Some(Located::Mined { .. }))
            && self
                .last_lookup
                .is_none_or(|at| at.elapsed() >= LOCATE_MIN_INTERVAL)
    }

    /// Keep `located` as the latest answer, stamp the throttle, and log it the
    /// first time this wait sees that kind of answer.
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

    /// Drop a cached placement whose block the SPV header chain no longer
    /// holds at its height (a reorg, or a header store that lost it), so the
    /// next due lookup starts over. `last_lookup` is kept: the throttle still
    /// applies.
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

/// Fall back to the persister if the in-memory `transactions()` map
/// didn't have the record.
///
/// With upstream's `keep-finalized-transactions` Cargo feature OFF
/// (the default), chainlocked records are evicted from the in-memory
/// map and only their txids retained in `finalized_txids`. The
/// persister received the full record on the chainlock-transition
/// `store` call before eviction, so it can answer the lookup. A
/// persister that doesn't index records by txid (the trait's default
/// impl,
/// [`NoPlatformPersistence`](crate::wallet::persister::NoPlatformPersistence))
/// returns `Ok(None)` here — callers must still handle the absence.
///
/// Persister errors are surfaced as `Err(PersistenceError)` so call
/// sites can choose their own policy:
///
/// - **Poll loops** (`wait_for_chain_lock`, `wait_for_proof`) read every
///   failure as a miss and keep waiting on the live sync stream — see
///   [`record_or_persister_for_poll`].
/// - **One-shot recovery / fast-fail call sites** want the error
///   visible so a transient backend failure isn't silently classified
///   as "tx not found" — they handle the `Err` arm explicitly.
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

/// Keep in-memory hits in this poll. The blocking worker owns the host callback
/// context until the read finishes, even if its waiter has already returned.
async fn read_finality_record(
    in_memory: Option<TransactionRecord>,
    persister: &WalletPersister,
    out_point: OutPoint,
) -> Result<Result<Option<TransactionRecord>, PersistenceError>, PlatformWalletError> {
    if in_memory.is_some() {
        return Ok(Ok(in_memory));
    }
    let backend = persister.clone();
    let read = move || backend.get_core_tx_record(&out_point.txid);
    match run_blocking_load(&persister.blocking_reads, read).await {
        Err(PersistenceError::Backend { source, .. })
            if source.is::<PersisterReadAfterShutdown>() =>
        {
            Err(PlatformWalletError::FinalityCancelled(Some(out_point)))
        }
        result => Ok(result),
    }
}

/// Family-aware in-memory funding-tx record lookup, shared by EVERY proof,
/// ChainLock-wait, and recovery path.
///
/// `TrackedAssetLock.account_index` is family-less — it records the source
/// index, not which accounts ended up funding the lock — while key-wallet files
/// a transaction under *every* account its inputs touch. So the record can sit
/// in any of the families a lock may be funded from, and looking in only some
/// of them leaves it invisible (fatal on hosts running `NoPlatformPersistence`,
/// whose persister fallback always returns `None`, and a burnt proof-wait
/// timeout everywhere else).
///
/// Two shapes make that a live concern: a whole-balance CoinJoin drain files
/// only under `coinjoin_accounts`, and a POOLED asset lock
/// (`ASSET_LOCK_FUNDING_SOURCES`) may take nothing from BIP44 and be funded
/// entirely out of the BIP32 account or a DashPay contact-receiving one. All
/// four families are therefore checked: the standard pair and CoinJoin at
/// `account_index`, then the DashPay receiving accounts, which span their own
/// indices and so are searched by txid alone. BIP44 stays first — it holds
/// every historical lock.
pub(in crate::wallet::asset_lock) fn funding_tx_record(
    accounts: &key_wallet::account::ManagedAccountCollection,
    account_index: u32,
    txid: &Txid,
) -> Option<TransactionRecord> {
    let mut record = funding_accounts(accounts, account_index)
        .find_map(|account| account.transactions().get(txid).cloned())?;
    // An InstantSend lock finalizes the transaction, not one account's record,
    // and a spend with no change can leave the lock only on the credit
    // output's account.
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

/// The account families a lock funded from `account_index` can have filed
/// its funding transaction under, in the order [`funding_tx_record`]
/// documents.
fn funding_accounts(
    accounts: &key_wallet::account::ManagedAccountCollection,
    account_index: u32,
) -> impl Iterator<Item = &key_wallet::managed_account::ManagedCoreFundsAccount> {
    // An index of 2^31 or above names no account in these families.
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

/// Whether any account family that could hold the funding transaction
/// reports `txid` as chainlock-finalized.
///
/// This is the same finality question [`record_holds_local_finality`] asks,
/// for the record that is no longer there to ask it of. Without the
/// `keep-finalized-transactions` feature (the default) a chainlock promotion
/// drops the promoted record and keeps only its txid in the account's finalized
/// set, so from that moment on a lookup by record cannot see a finality the
/// wallet has already recorded — the txid set is the only place it survives.
/// Searched over the same families, in the same order, as
/// [`funding_tx_record`].
pub(in crate::wallet::asset_lock) fn funding_tx_is_finalized(
    accounts: &key_wallet::account::ManagedAccountCollection,
    account_index: u32,
    txid: &Txid,
) -> bool {
    funding_accounts(accounts, account_index).any(|account| account.transaction_is_finalized(txid))
}

/// Whether `record` on its own already establishes local finality for a
/// funding transaction — the three record shapes [`AssetLockManager::wait_for_proof`]
/// turns into a proof, reduced to a yes/no.
///
/// It exists so a caller holding a wallet read guard can ask the finality
/// question inside its own snapshot instead of taking a second read. The
/// answer must be read together with the rest of a decision that depends on
/// it; splitting the two reads lets finality land in between and be missed.
///
/// `wallet_chain_lock_height` and `networks_match` come from the same
/// snapshot as `record`. They serve only the third shape — a record whose
/// own context is not yet promoted but whose block the wallet's applied
/// chainlock already buries — and carry the same chain-id refusal as the
/// proof builder: a `last_applied_chain_lock` persisted from a different
/// network says nothing about this record's block.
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
///
/// This read is a FALLBACK for records the in-memory map evicted — the live
/// SPV stream can still deliver one — so any failure reads as a miss and the
/// loop keeps waiting, bounded by its own finality timeout.
///
/// Both failure classes report once per wait, via `state`: per-iteration
/// logging would let a broken backend flood the log from inside an unbounded
/// poll loop, saying the same thing every time.
fn record_or_persister_for_poll(
    record: Result<Option<TransactionRecord>, PersistenceError>,
    txid: &Txid,
    state: &mut PollReadState,
) -> Option<TransactionRecord> {
    match state.transient_misses.record_or_miss(txid, record) {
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
///
/// The permanent-failure latch fires on the first `Err`; the transient tally
/// summarises itself when the wait ends, whichever way it ends.
#[derive(Debug, Default)]
pub(super) struct PollReadState {
    permanent_reported: bool,
    transient_misses: crate::wallet::persister::TransientMissTally,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Validate an IS-lock proof and upgrade it to a ChainLock proof if the
    /// transaction is old enough that the IS-lock may have expired.
    ///
    /// When the asset lock transaction has been chain-locked and has enough
    /// confirmations (> 8), the InstantSend lock quorum may have rotated,
    /// causing Platform to reject the IS proof. In that case, if the
    /// transaction's block height is within Platform's verified range
    /// (`core_chain_locked_height`), we can safely switch to a ChainLock
    /// proof.
    ///
    /// If the proof is already a ChainLock proof, or the IS proof is still
    /// fresh, it is returned unchanged.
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
            // wm dropped at end of block — release before persister + DAPI calls.
        };

        let read = read_finality_record(in_memory, &self.persister, *out_point);
        let record = tokio::select! {
            biased;
            result = read => match result {
                Err(PlatformWalletError::FinalityCancelled(_)) => return Ok(proof),
                result => result?,
            },
            _ = self.finality_cancel.cancelled() => return Ok(proof),
        };
        let record = record.map_err(|e| {
            PlatformWalletError::AssetLockProofWait(format!(
                "Persister lookup for tx {} failed: {}",
                out_point.txid, e
            ))
        })?;
        // No record to read the context from (evicted after a ChainLock
        // promotion, on a backend that keeps none): nothing here proves a
        // ChainLock, so the InstantSend proof is returned as it is. If
        // Platform cannot use it, the funding flow's IS→CL fallback builds
        // the ChainLock proof (`upgrade_to_chain_lock_proof`).
        let Some(record) = record else {
            return Ok(proof);
        };

        // Local SPV-verified ChainLock is the only signal we trust.
        // Skipping a Platform-tip pre-flight: it's an unproven self-
        // report and a malicious DAPI could stall us forever; the
        // submission layer handles the CL-height race by retrying with
        // a bumped `user_fee_increase` if Platform's tip lags ours.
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

    /// [`Self::upgrade_to_chain_lock_proof`], then the tracked row advanced to
    /// `ChainLocked` with that proof attached and its change queued, all
    /// before the caller submits the proof: the IS→CL fallback and the
    /// IS-timeout fallback of every funding flow. If the submit then fails
    /// (the CL-height retry budget runs out, a transport error), the row
    /// carries the ChainLock proof rather than the InstantSend proof
    /// Platform refused, so a resume does not rebuild and refuse the same
    /// transition again. The change is queued like every other status
    /// advance: not flushed, and a refused store is logged rather than
    /// returned.
    pub(crate) async fn upgrade_to_persisted_chain_lock_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        let chain_proof = self.upgrade_to_chain_lock_proof(out_point, timeout).await?;
        // The same advance the shielded and platform-address fallbacks made
        // inline: a consumed row, an untracked one or a removed wallet is an
        // error before the resubmit.
        let cs = self
            .advance_asset_lock_status(
                out_point,
                AssetLockStatus::ChainLocked,
                Some(chain_proof.clone()),
            )
            .await?;
        // Best-effort like every status advance: a refused store is logged,
        // and the submit still goes ahead with the ChainLock proof the
        // in-memory row already carries.
        self.queue_asset_lock_changeset(cs);
        Ok(chain_proof)
    }

    /// Upgrade an IS-lock proof to a ChainLock proof after a Platform
    /// rejection.
    ///
    /// Called from the recovery layer when `put_to_platform` fails with
    /// `InvalidInstantAssetLockProofSignature`. If the TX is already
    /// chain-locked, constructs the proof immediately. Otherwise, **waits**
    /// for a ChainLock via SPV events so the caller doesn't see a failure —
    /// just a longer wait.
    ///
    /// The wait does not depend on the record being promoted. A record can be
    /// left with no height at all — an `InstantSend` context carries the lock
    /// and no `BlockInfo` — and ChainLock promotion only advances `InBlock`
    /// records, so such a record would never satisfy a promotion wait. For a
    /// record without a height the wait asks the manager's mined-height
    /// locator where the transaction was mined, and builds the proof at that
    /// height once the SPV header chain holds the same block and the wallet's
    /// own ChainLock covers it.
    ///
    /// `timeout` is `Option<Duration>`: `None` waits **indefinitely**. A
    /// ChainLock is deterministic finality that will eventually cover any
    /// broadcast asset-lock tx, so the user-facing funding flows
    /// (identity registration / top-up, platform-address top-up, shielded
    /// funding) pass `None` — a broadcast lock is pending, never failed.
    /// The only bounded caller is the shielded seed pool, where a
    /// `FinalityTimeout` is a deliberate pacing signal for the
    /// unconfirmed-ancestor stall (see `CL_FALLBACK_TIMEOUT`).
    pub(crate) async fn upgrade_to_chain_lock_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use key_wallet::transaction_checking::TransactionContext;

        let txid = out_point.txid;

        let account_index = {
            let wm = self
                .unless_cancelled(*out_point, timeout, self.wallet_manager.read())
                .await?;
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
            let wm = self
                .unless_cancelled(*out_point, timeout, self.wallet_manager.read())
                .await?;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            funding_tx_record(&info.core_wallet.accounts, account_index, &txid)
        };

        let read = read_finality_record(in_memory, &self.persister, *out_point);
        let record = self.unless_cancelled(*out_point, timeout, read).await??;
        let record = TransientMissTally::default()
            .record_or_miss(&txid, record)
            .map_err(|e| {
                PlatformWalletError::AssetLockProofWait(format!(
                    "Persister lookup for tx {} failed: {}",
                    txid, e
                ))
            })?;
        // Both lookups can miss for a lock that is still tracked: without
        // `keep-finalized-transactions` a ChainLock promotion evicts the record
        // from memory, a backend that keeps no transaction records answers
        // `Ok(None)`, and the in-memory finalized set does not survive a
        // restart. The ChainLock wait resolves such a lock through the
        // SPV-verified mined-height locator, re-reading the record on every
        // round; a failed persister lookup has already returned above.
        let height = match &record {
            Some(record) if matches!(record.context, TransactionContext::InChainLockedBlock(_)) => {
                record.height()
            }
            _ => None,
        };

        let height = match height {
            Some(h) => h,
            None => {
                // Not chain-locked yet — wait for a ChainLock via SPV events.
                tracing::info!(
                    "Transaction {} not yet chain-locked, waiting for ChainLock...",
                    txid
                );
                self.wait_for_chain_lock(account_index, out_point, timeout)
                    .await?
            }
        };

        // Build the proof at the wallet's SPV-verified ChainLock height.
        // We DON'T consult Platform's self-reported `core_chain_locked_height`
        // here — that metadata is unproven and a malicious DAPI node could
        // stall us indefinitely. If Platform's CL tip is briefly behind
        // ours at submission time (race window up to
        // `create-empty-blocks-interval`, ~3m on mainnet), the caller's
        // submission layer (`registration.rs`) detects the resulting
        // `InvalidAssetLockProofCoreChainHeightError` (code 10506) and
        // retries with a fresh ST (bumped `user_fee_increase`) to bypass
        // Tenderdash's invalid-tx cache (`keep-invalid-txs-in-cache = true`
        // on mainnet/testnet).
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

    /// Cancel a finality read, including any nested header, locator or wallet waits.
    async fn unless_cancelled<T>(
        &self,
        out_point: OutPoint,
        timeout: Option<Duration>,
        fut: impl Future<Output = T>,
    ) -> Result<T, PlatformWalletError> {
        self.read_with_policy(out_point, timeout.into(), async { Ok(fut.await) })
            .await
    }

    /// Apply cancellation only around reads, never around dispatch or status writes.
    pub(super) async fn read_with_policy<T>(
        &self,
        out_point: OutPoint,
        policy: FinalityReadPolicy,
        fut: impl Future<Output = Result<T, PlatformWalletError>>,
    ) -> Result<T, PlatformWalletError> {
        // Cancellation stops waiting; it never discards a completed proof read.
        tokio::select! {
            biased;
            result = fut => match result {
                Err(PlatformWalletError::FinalityTimeout(_))
                    if policy == FinalityReadPolicy::Wait && self.finality_cancel.is_cancelled() =>
                {
                    Err(PlatformWalletError::FinalityCancelled(Some(out_point)))
                }
                result => result,
            },
            _ = self.finality_cancel.cancelled() => {
                Err(PlatformWalletError::FinalityCancelled(Some(out_point)))
            }
        }
    }

    /// Wait for a ChainLock that covers the given transaction.
    ///
    /// Resolves with the height to build the proof at, from whichever of these
    /// holds first:
    ///
    /// 1. the record is `InChainLockedBlock`;
    /// 2. the record is `InBlock` at a height the wallet's applied ChainLock
    ///    already covers (the promotion event passed before the record was
    ///    back in memory) and the SPV header at that height is still the block
    ///    the record names;
    /// 3. the record has no height, and the mined-height locator places the
    ///    transaction in a block the SPV header chain holds, at a height the
    ///    wallet's ChainLock covers.
    ///
    /// Re-checks on every InstantSend / ChainLock event and every
    /// [`LOCATE_RETRY_INTERVAL`]; lookups are throttled by
    /// [`LOCATE_MIN_INTERVAL`]. `timeout` is `Option<Duration>`: `None` waits
    /// **indefinitely** (a ChainLock is guaranteed finality that will
    /// eventually arrive, so a broadcast lock is pending, not failed).
    async fn wait_for_chain_lock(
        &self,
        account_index: u32,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<u32, PlatformWalletError> {
        let deadline = timeout.map(|t| tokio::time::Instant::now() + t);
        // Once-per-wait read diagnostics; see `record_or_persister_for_poll`.
        let mut read_state = PollReadState::default();
        let mut locate_state = LocateState::default();
        let mut record_header_log = RecordHeaderLog::default();

        loop {
            // Arm the `Notify` future BEFORE the state check, closing
            // the missed-wakeup race: `notify_waiters()` only wakes
            // already-registered waiters and does NOT store a permit, so a
            // CL/IS event arriving in the gap between "no proof yet"
            // and the `.await` below would be discarded and we'd
            // sleep until `FinalityTimeout`. Calling `enable()` on
            // the pinned `Notified` future registers this waiter
            // first; any subsequent `notify_waiters()` is captured
            // and the `await` either completes immediately or, if
            // the event fires after, wakes us up normally.
            let notified = self.lock_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            // Reconstruction attaches a chain proof to the tracked lock from a
            // chain-locked record that the funding accounts may no longer hold.
            if let Some(h) = self
                .unless_cancelled(
                    *out_point,
                    timeout,
                    self.tracked_chain_proof_height(out_point),
                )
                .await?
            {
                tracing::info!(
                    "ChainLock wait for tx {} resolved from the tracked lock's chain proof ({})",
                    out_point.txid,
                    h,
                );
                return Ok(h);
            }

            // Check — might have been updated by SPV sync. Falls back
            // to the persister so a chainlock that arrived between
            // polls (and was evicted from the in-memory map) is still
            // observed.
            let in_memory = {
                let wm = self
                    .unless_cancelled(*out_point, timeout, self.wallet_manager.read())
                    .await?;
                wm.get_wallet_info(&self.wallet_id).and_then(|info| {
                    funding_tx_record(&info.core_wallet.accounts, account_index, &out_point.txid)
                })
            };
            let read = read_finality_record(in_memory, &self.persister, *out_point);
            let record = self.unless_cancelled(*out_point, timeout, read).await??;
            let record = record_or_persister_for_poll(record, &out_point.txid, &mut read_state);
            // Any record path goes through the one eligibility check, so a
            // record the SPV headers contradict is refused here exactly as it
            // is in `wait_for_proof`.
            let mut record_height_usable = false;
            if let Some(record) = record.as_ref() {
                match self
                    .unless_cancelled(
                        *out_point,
                        timeout,
                        self.record_chain_proof_height(record, deadline, &mut record_header_log),
                    )
                    .await?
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
                    // The record has a height that cannot be used; the lookup
                    // is the only thing that can still resolve this wait.
                    RecordHeight::Contradicted | RecordHeight::None => {
                        record_height_usable = false;
                    }
                    // The record may yet become usable — nothing for the
                    // lookup to add this round.
                    RecordHeight::Pending => record_height_usable = true,
                }
            }

            if !record_height_usable {
                if let Some(h) = self
                    .unless_cancelled(
                        *out_point,
                        timeout,
                        self.located_chain_proof_height(out_point, &mut locate_state, deadline),
                    )
                    .await?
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
                        // A zero-duration probe keeps its timeout answer even after
                        // cancellation; an expired wait reports cancellation first.
                        if timeout != Some(Duration::ZERO) && self.finality_cancel.is_cancelled() {
                            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
                        }
                        return Err(PlatformWalletError::FinalityTimeout(*out_point));
                    }
                    tokio::select! {
                        biased;
                        _ = self.finality_cancel.cancelled() => {
                            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
                        }
                        _ = &mut notified => continue,
                        _ = retry_tick => continue,
                        _ = tokio::time::sleep(remaining) => {
                            return Err(PlatformWalletError::FinalityTimeout(*out_point));
                        }
                    }
                }
                // No deadline: wait indefinitely, re-checking on each wake.
                None => {
                    tokio::select! {
                        biased;
                        _ = self.finality_cancel.cancelled() => {
                            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
                        }
                        _ = &mut notified => {}
                        _ = retry_tick => {}
                    }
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

    /// Whether `record`'s own height may back a ChainLock proof right now.
    ///
    /// One place decides this for every caller — the ChainLock wait, the proof
    /// wait, and the zero-timeout probes that run through them — so a record
    /// the SPV headers contradict cannot be used by one path after another
    /// refused it.
    ///
    /// An `InChainLockedBlock` context is accepted outright: its promotion was
    /// driven by a BLS-verified ChainLock. Any other context with a height has
    /// to clear three checks — the wallet's ChainLock covers it, the wallet's
    /// network matches the SDK's, and the SPV header at that height is still
    /// the block the record names. A store that holds no header there, or no
    /// store at all, is accepted with a once-per-wait note: that is the
    /// long-standing behaviour hosts without a header store rely on.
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

        // A height always comes from a `BlockInfo`, so this is the block the
        // record names.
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
            // Nothing to contradict the record — the compatibility path for
            // hosts that keep no SPV headers.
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

    /// Read the SPV header hash at `height`, bounded by [`HEADER_READ_TIMEOUT`]
    /// and by whatever is left of `deadline`.
    ///
    /// The wait is blind while this runs — it sees neither lock events nor its
    /// own deadline — so the read gets a budget rather than however long the
    /// header store takes.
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

    /// The wallet's applied ChainLock height, and whether the wallet's
    /// declared network matches the SDK's.
    ///
    /// A persisted ChainLock from another network (config drift, a restore
    /// gone wrong) must not be used to build a proof: Platform would reject
    /// it with 10506 and the submission layer would burn its retry budget.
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

    /// The proof height a mined-height lookup supports right now, if any.
    ///
    /// Calls the locator only when [`LocateState::lookup_due`] allows it and
    /// otherwise re-evaluates the previous answer against the wallet's
    /// current ChainLock.
    ///
    /// Each lookup is capped at [`LOCATE_ATTEMPT_TIMEOUT`] and at whatever is
    /// left of `deadline`; with no time left it is skipped. A lookup that runs
    /// out of time is recorded as `Unavailable`, which stamps the throttle like
    /// any other answer, so the next attempt waits [`LOCATE_MIN_INTERVAL`].
    ///
    /// A verified placement is cached, but never trusted blindly: every time
    /// it would yield a height, the SPV header at that height is read again
    /// and must still be the block the inclusion was verified in. A mismatch
    /// or a missing header discards the placement. A reorg can still land
    /// between that read and the caller submitting the proof; Platform checks
    /// the transaction's height against its own Core view, and a rejection
    /// sends the row off that proof (see `invalidate_rejected_chain_proof`).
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
                // The chain holds nothing at that height any more: the block
                // the placement was verified in is gone.
                HeaderRead::Answer(HeaderLookup::Absent) => {
                    state.invalidate_placement(out_point, h, *verified, None);
                    return None;
                }
                // Unread is not evidence — keep the placement and try again
                // on the next wake.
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
                // Keep the placement: a reader that did not answer says
                // nothing about the header, and the next wake reads again.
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

    /// Wait for an asset lock proof by subscribing to SPV events.
    ///
    /// Wait for an asset lock proof by checking transaction context state.
    ///
    /// Wakes on `lock_notify` (fired by `LockNotifyHandler` on InstantLock /
    /// ChainLock events) and re-checks the transaction record context.
    ///
    /// Reads the record only; see [`Self::wait_for_resumed_proof`] for the
    /// wait that may also look the transaction up.
    ///
    /// Returns a properly-constructed `AssetLockProof` on success, or
    /// `FinalityTimeout` if the timeout elapses first.
    ///
    /// `timeout` is `Option<Duration>`: `None` waits **indefinitely** for
    /// either an InstantSend or a ChainLock proof. Bounded callers use the
    /// deadline as an InstantSend-preference window — on expiry they get a
    /// `FinalityTimeout` and fall back to an (unbounded) ChainLock wait via
    /// [`Self::upgrade_to_chain_lock_proof`].
    pub(in crate::wallet::asset_lock) async fn wait_for_proof(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<dpp::prelude::AssetLockProof, PlatformWalletError> {
        self.wait_for_proof_with(out_point, timeout, MinedHeightLookup::Off)
            .await
    }

    /// [`Self::wait_for_proof`] for a resumed lock.
    ///
    /// While the record cannot prove finality (there is none in memory or in
    /// the persister, or it has no height, or the SPV headers contradict it),
    /// the wait also asks the manager's mined-height locator where the
    /// transaction was mined, as [`Self::upgrade_to_chain_lock_proof`] does,
    /// and builds a ChainLock proof once the SPV header chain and the wallet's
    /// ChainLock cover that block. The lookup stays within the deadline; a
    /// zero bound makes none.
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
        // Once-per-wait read diagnostics; see `record_or_persister_for_poll`.
        let mut read_state = PollReadState::default();
        let mut locate_state = LocateState::default();

        // Read account_index and transaction from the tracked lock.
        let (account_index, tracked_tx) = {
            let wm = self
                .unless_cancelled(*out_point, timeout, self.wallet_manager.read())
                .await?;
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
            // Arm the `Notify` future BEFORE the state check, closing
            // the missed-wakeup race: `notify_waiters()` only wakes
            // already-registered waiters and does NOT store a permit, so an
            // IS/CL event arriving in the gap between "no proof yet"
            // and the `.await` below would be discarded and we'd
            // sleep until `FinalityTimeout`. Calling `enable()` on
            // the pinned `Notified` future registers this waiter
            // first; any subsequent `notify_waiters()` is captured
            // and the `await` either completes immediately or, if
            // the event fires after, wakes us up normally.
            let notified = self.lock_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();

            // Snapshot the wallet's global CL state for diagnostics.
            let (wallet_cl_height, in_memory_tx_ctx, in_memory_tx_height) = {
                let wm = self
                    .unless_cancelled(*out_point, timeout, self.wallet_manager.read())
                    .await?;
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
                let wm = self
                    .unless_cancelled(*out_point, timeout, self.wallet_manager.read())
                    .await?;
                wm.get_wallet_info(&self.wallet_id).and_then(|info| {
                    funding_tx_record(&info.core_wallet.accounts, account_index, &out_point.txid)
                })
            };
            let read = read_finality_record(in_memory, &self.persister, *out_point);
            let record = self.unless_cancelled(*out_point, timeout, read).await??;
            let record = record_or_persister_for_poll(record, &out_point.txid, &mut read_state);
            // Whether this round's record cannot back a ChainLock proof: it is
            // gone, has no height, or the SPV headers contradict it.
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
                            // SPV-verified ChainLock BLS signature already
                            // promoted this record's context — local
                            // finality is cryptographically established.
                            // We don't pre-flight Platform here; the
                            // submission layer handles the CL-height race
                            // by retrying with a bumped `user_fee_increase`
                            // when Platform's tip is briefly behind ours.
                            return Ok(dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                                core_chain_locked_height: height,
                                out_point: *out_point,
                            }));
                        }
                        record_cannot_prove = true;
                    }
                    _ => {
                        // Per-record context isn't `InChainLockedBlock` yet,
                        // but the wallet's global `last_applied_chain_lock`
                        // may already cover this record's block height — e.g.
                        // on app-launch catch-up, when a record is re-injected
                        // at its persisted `InBlock` context after the CL
                        // event that would have promoted it already passed.
                        //
                        // The same eligibility check the ChainLock wait uses
                        // decides that, so a record the SPV headers contradict
                        // cannot produce a proof here either.
                        match self
                            .unless_cancelled(
                                *out_point,
                                timeout,
                                self.record_chain_proof_height(
                                    &record,
                                    deadline,
                                    &mut record_header_log,
                                ),
                            )
                            .await?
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

            // A resumed lock whose record is gone (evicted after its
            // promotion, or never kept by the persister), has no height, or
            // is contradicted by the SPV headers: the mined-height lookup can
            // still place it, within this wait's deadline.
            let look_up = lookup == MinedHeightLookup::WhenRecordCannotProve && record_cannot_prove;
            if look_up {
                if let Some(height) = self
                    .unless_cancelled(
                        *out_point,
                        timeout,
                        self.located_chain_proof_height(out_point, &mut locate_state, deadline),
                    )
                    .await?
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
                        // A zero-duration probe keeps its timeout answer even after
                        // cancellation; an expired wait reports cancellation first.
                        if timeout != Some(Duration::ZERO) && self.finality_cancel.is_cancelled() {
                            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
                        }
                        return Err(PlatformWalletError::FinalityTimeout(*out_point));
                    }
                    tokio::select! {
                        biased;
                        _ = self.finality_cancel.cancelled() => {
                            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
                        }
                        _ = &mut notified => continue,
                        _ = retry_tick, if look_up => continue,
                        _ = tokio::time::sleep(remaining) => {
                            return Err(PlatformWalletError::FinalityTimeout(*out_point));
                        }
                    }
                }
                // No deadline: wait indefinitely for the next lock event.
                None => {
                    tokio::select! {
                        biased;
                        _ = self.finality_cancel.cancelled() => {
                            return Err(PlatformWalletError::FinalityCancelled(Some(*out_point)));
                        }
                        _ = &mut notified => {}
                        _ = retry_tick, if look_up => {}
                    }
                    continue;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::panic::AssertUnwindSafe;
    use std::sync::{Arc, Mutex};

    use dashcore::blockdata::transaction::Transaction;
    use dashcore::ephemerealdata::instant_lock::InstantLock;
    use dashcore::TxIn;
    use futures::FutureExt;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::managed_account::transaction_record::TransactionDirection;
    use key_wallet::transaction_checking::{TransactionContext, TransactionType};

    use crate::changeset::{
        ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::platform_wallet::WalletId;

    /// CoinJoin-family regression for [`funding_tx_record`]: a record filed
    /// only under `coinjoin_accounts` (how key-wallet records a tx spending
    /// CoinJoin inputs, e.g. a whole-balance drain asset lock) must be
    /// visible — the pre-fix BIP44-only lookups missed it and burned the
    /// full proof-wait timeout under `NoPlatformPersistence`.
    #[test]
    fn funding_tx_record_finds_coinjoin_only_record() {
        use key_wallet::test_utils::TestWalletContext;

        let mut ctx = TestWalletContext::new_random();
        let record = coinjoin_record_with_txid(0x77);
        let txid = record.txid;
        ctx.managed_wallet
            .first_coinjoin_managed_account_mut()
            .expect("default wallet has CoinJoin account 0")
            .transactions_mut()
            .insert(txid, record);

        let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
            .expect("CoinJoin-family record must be found by the shared lookup");
        assert_eq!(found.txid, txid);

        // Unknown txid and unknown account index are clean misses.
        assert!(
            funding_tx_record(&ctx.managed_wallet.accounts, 0, &Txid::from([0x01; 32])).is_none()
        );
        assert!(funding_tx_record(&ctx.managed_wallet.accounts, 9, &txid).is_none());
    }

    /// The historical BIP44 path through [`funding_tx_record`] still resolves.
    #[test]
    fn funding_tx_record_finds_bip44_record() {
        use key_wallet::test_utils::TestWalletContext;

        let mut ctx = TestWalletContext::new_random();
        let record = record_with_txid(0x42);
        let txid = record.txid;
        ctx.managed_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("default wallet has BIP44 account 0")
            .transactions_mut()
            .insert(txid, record);

        let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
            .expect("BIP44-family record must be found by the shared lookup");
        assert_eq!(found.txid, txid);
    }

    /// A spend with no change can leave the InstantSend lock only on the
    /// account its credit output pays; the funding record must still carry it.
    #[test]
    fn should_take_the_instant_send_lock_from_any_account_holding_the_txid() {
        use key_wallet::test_utils::TestWalletContext;

        let mut ctx = TestWalletContext::new_random();
        let record = record_with_txid(0x43);
        let txid = record.txid;
        let mut locked = record.clone();
        locked.update_context(TransactionContext::InstantSend(InstantLock::default()));
        ctx.managed_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("default wallet has BIP44 account 0")
            .transactions_mut()
            .insert(txid, record);
        ctx.managed_wallet
            .accounts
            .asset_lock_shielded_address_topup
            .as_mut()
            .expect("default wallet has the shielded top-up account")
            .transactions_mut()
            .insert(txid, locked);

        let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
            .expect("BIP44-family record must be found by the shared lookup");
        assert!(
            matches!(found.context, TransactionContext::InstantSend(_)),
            "got {:?}",
            found.context
        );
    }

    /// BIP32-family regression for [`funding_tx_record`]: a POOLED asset
    /// lock (`ASSET_LOCK_FUNDING_SOURCES`) may take nothing from BIP44 and
    /// be funded entirely out of the BIP32 account, filing the record only
    /// under `standard_bip32_accounts` — the lookup must still see it.
    #[test]
    fn funding_tx_record_finds_bip32_only_record() {
        use key_wallet::test_utils::TestWalletContext;

        let mut ctx = TestWalletContext::new_random();
        let record = bip32_record_with_txid(0x55);
        let txid = record.txid;
        ctx.managed_wallet
            .first_bip32_managed_account_mut()
            .expect("default wallet has BIP32 account 0")
            .transactions_mut()
            .insert(txid, record);

        let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
            .expect("BIP32-family record must be found by the shared lookup");
        assert_eq!(found.txid, txid);

        // Unknown txid and unknown account index are clean misses.
        assert!(
            funding_tx_record(&ctx.managed_wallet.accounts, 0, &Txid::from([0x02; 32])).is_none()
        );
        assert!(funding_tx_record(&ctx.managed_wallet.accounts, 9, &txid).is_none());
    }

    /// DashPay-family regression for [`funding_tx_record`]: the receiving
    /// accounts span their own indices, so the lookup searches them by txid
    /// alone. A record filed only under a contact-receiving account whose
    /// OWN index (7) differs from the tracked source `account_index` (0)
    /// must still be found.
    #[test]
    fn funding_tx_record_finds_dashpay_receival_record_across_indices() {
        use key_wallet::account::account_collection::DashpayAccountKey;
        use key_wallet::managed_account::address_pool::{AddressPool, AddressPoolType, KeySource};
        use key_wallet::managed_account::ManagedCoreFundsAccount;
        use key_wallet::test_utils::TestWalletContext;
        use key_wallet::{DerivationPath, ManagedAccountType, Network};

        let mut ctx = TestWalletContext::new_random();

        let user_identity_id = [0xAB; 32];
        let friend_identity_id = [0xCD; 32];
        let addresses = AddressPool::new(
            DerivationPath::master(),
            AddressPoolType::Absent,
            20,
            Network::Testnet,
            &KeySource::NoKeySource,
        )
        .expect("single DashPay address pool");
        let mut account = ManagedCoreFundsAccount::new(
            ManagedAccountType::DashpayReceivingFunds {
                index: ChildIndex::new_const(7),
                user_identity_id,
                friend_identity_id,
                addresses,
            },
            Network::Testnet,
        );

        let record = dashpay_record_with_txid(0x66, 7, user_identity_id, friend_identity_id);
        let txid = record.txid;
        account.transactions_mut().insert(txid, record);
        ctx.managed_wallet
            .accounts
            .dashpay_receival_accounts
            .insert(
                DashpayAccountKey {
                    index: ChildIndex::new_const(7),
                    user_identity_id,
                    friend_identity_id,
                },
                account,
            );

        // The tracked source index (0) does not match the account's own
        // index (7), yet the record is found — DashPay receiving accounts
        // are searched by txid, not by the tracked source index.
        let found = funding_tx_record(&ctx.managed_wallet.accounts, 0, &txid)
            .expect("DashPay receival record must be found regardless of account_index");
        assert_eq!(found.txid, txid);

        // Even an account_index matching no account in any family still
        // resolves the DashPay record — the search is index-independent.
        let found_any_index = funding_tx_record(&ctx.managed_wallet.accounts, 9, &txid)
            .expect("DashPay lookup is index-independent");
        assert_eq!(found_any_index.txid, txid);

        // Unknown txid is still a clean miss.
        assert!(
            funding_tx_record(&ctx.managed_wallet.accounts, 0, &Txid::from([0x03; 32])).is_none()
        );
    }

    /// [`record_with_txid`] sibling filed as a BIP32-account record.
    fn bip32_record_with_txid(seed: u8) -> TransactionRecord {
        let tx = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP32Account,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    /// [`record_with_txid`] sibling filed as a DashPay contact-receiving
    /// account record.
    fn dashpay_record_with_txid(
        seed: u8,
        index: u32,
        user_identity_id: [u8; 32],
        friend_identity_id: [u8; 32],
    ) -> TransactionRecord {
        let tx = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        TransactionRecord::new(
            tx,
            AccountType::DashpayReceivingFunds {
                index: ChildIndex::new(index).expect("test index is a valid child index"),
                user_identity_id,
                friend_identity_id,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    /// [`record_with_txid`] sibling filed as a CoinJoin-account record.
    fn coinjoin_record_with_txid(seed: u8) -> TransactionRecord {
        let tx = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        TransactionRecord::new(
            tx,
            AccountType::CoinJoin {
                index: ChildIndex::ZERO,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    fn record_with_txid(seed: u8) -> TransactionRecord {
        // A unique txid per `seed` falls out of the (different) input
        // outpoint; the actual transaction body doesn't matter for the
        // helper-under-test's purposes.
        let tx = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: dashcore::OutPoint::new(Txid::from([seed; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            TransactionContext::Mempool,
            TransactionType::Standard,
            TransactionDirection::Incoming,
            Vec::new(),
            Vec::new(),
            0,
        )
    }

    /// Test persister that answers `get_core_tx_record` from a
    /// configurable in-memory map. `store` records each changeset in
    /// `stored`; `flush` is a no-op and `load` returns the default state.
    pub(super) struct FakeRecordStore {
        pub(super) before_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        records: Mutex<HashMap<Txid, TransactionRecord>>,
        /// Every changeset `store` received, in order.
        pub(super) stored: Mutex<Vec<PlatformWalletChangeSet>>,
    }

    impl FakeRecordStore {
        pub(super) fn with_records<I: IntoIterator<Item = TransactionRecord>>(records: I) -> Self {
            let map = records.into_iter().map(|r| (r.txid, r)).collect();
            Self {
                before_read: Mutex::new(None),
                records: Mutex::new(map),
                stored: Mutex::new(Vec::new()),
            }
        }
    }

    impl PlatformWalletPersistence for FakeRecordStore {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.stored.lock().unwrap().push(changeset);
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            txid: &Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            if let Some(gate) = self.before_read.lock().unwrap().take() {
                gate();
            }
            Ok(self.records.lock().unwrap().get(txid).cloned())
        }
    }

    /// Persister with a permanent `get_core_tx_record` failure.
    struct ErroringStore;

    impl PlatformWalletPersistence for ErroringStore {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            _txid: &Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            Err(PersistenceError::backend("simulated backend failure"))
        }
    }

    struct TransientErroringStore;

    impl PlatformWalletPersistence for TransientErroringStore {
        fn store(
            &self,
            _wallet_id: WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
        fn get_core_tx_record(
            &self,
            _wallet_id: WalletId,
            _txid: &Txid,
        ) -> Result<Option<TransactionRecord>, PersistenceError> {
            Err(PersistenceError::backend_with_kind(
                crate::changeset::PersistenceErrorKind::Transient,
                "simulated transient backend failure",
            ))
        }
    }

    fn wallet_persister(inner: Arc<dyn PlatformWalletPersistence>) -> WalletPersister {
        WalletPersister::new([0u8; 32], inner)
    }

    #[tokio::test]
    async fn should_release_the_count_and_propagate_a_blocking_persister_read_panic() {
        let storage = Arc::new(FakeRecordStore::with_records([]));
        *storage.before_read.lock().unwrap() =
            Some(Box::new(|| panic!("test finality storage panic")));
        let persister = wallet_persister(storage);
        let tracker = persister.blocking_reads.lock().clone();
        let panic = AssertUnwindSafe(read_finality_record(None, &persister, OutPoint::null()))
            .catch_unwind()
            .await
            .expect_err("blocking read must propagate the panic");
        assert_eq!(
            panic.downcast_ref::<&str>(),
            Some(&"test finality storage panic")
        );
        assert!(tracker.is_empty());
    }

    #[tokio::test]
    async fn should_refuse_a_blocking_persister_read_for_finality_after_shutdown_starts() {
        let storage = Arc::new(FakeRecordStore::with_records([]));
        *storage.before_read.lock().unwrap() =
            Some(Box::new(|| panic!("refused read entered the persister")));
        let persister = wallet_persister(storage);
        persister.blocking_reads.lock().close();

        let out_point = OutPoint::null();
        assert!(matches!(
            read_finality_record(None, &persister, out_point).await,
            Err(PlatformWalletError::FinalityCancelled(Some(op))) if op == out_point
        ));
    }

    #[test]
    fn record_or_persister_prefers_in_memory_when_present() {
        // The in-memory record wins; the persister's record is never
        // consulted (so even a record stored under a *different* txid
        // would be ignored — this verifies the helper short-circuits on
        // a hit).
        let in_memory = record_with_txid(0xAA);
        let in_memory_txid = in_memory.txid;
        let other = record_with_txid(0xBB);
        let persister = wallet_persister(Arc::new(FakeRecordStore::with_records([other])));

        let resolved = record_or_persister(Some(in_memory.clone()), &persister, &in_memory_txid)
            .expect("in-memory hit cannot fail");
        assert_eq!(resolved.map(|r| r.txid), Some(in_memory_txid));
    }

    #[test]
    fn record_or_persister_falls_back_to_persister_on_miss() {
        // The in-memory map evicted (None); the persister still has it.
        // This is the chain-locked-eviction recovery path.
        let stored = record_with_txid(0xCC);
        let stored_txid = stored.txid;
        let persister = wallet_persister(Arc::new(FakeRecordStore::with_records([stored])));

        let resolved =
            record_or_persister(None, &persister, &stored_txid).expect("persister succeeded");
        assert_eq!(resolved.map(|r| r.txid), Some(stored_txid));
    }

    #[test]
    fn record_or_persister_returns_none_when_neither_has_it() {
        // Both miss → Ok(None); callers handle this as "tx not found
        // locally" (proof flow returns its own AssetLockProofWait
        // error, poll loops continue waiting).
        let unknown_txid = Txid::from([0xDD; 32]);
        let persister = wallet_persister(Arc::new(FakeRecordStore::with_records([])));

        let resolved =
            record_or_persister(None, &persister, &unknown_txid).expect("persister succeeded");
        assert!(resolved.is_none());
    }

    #[test]
    fn record_or_persister_default_persister_returns_none() {
        // The trait default impl on `NoPlatformPersistence` returns
        // `Ok(None)` — confirms backends that don't override the new
        // method gracefully no-op (the proof flow still works for
        // mempool/InBlock txs; only the chainlock-eviction recovery is
        // unavailable).
        let unknown_txid = Txid::from([0xEE; 32]);
        let persister = wallet_persister(Arc::new(NoPlatformPersistence));

        let resolved =
            record_or_persister(None, &persister, &unknown_txid).expect("persister succeeded");
        assert!(resolved.is_none());
    }

    #[test]
    fn record_or_persister_propagates_backend_errors() {
        // Backend errors surface as `Err` so call sites can choose
        // their own policy; poll loops only downgrade transient errors.
        let unknown_txid = Txid::from([0xFF; 32]);
        let persister = wallet_persister(Arc::new(ErroringStore));

        let resolved = record_or_persister(None, &persister, &unknown_txid);
        assert!(resolved.is_err());
    }

    /// A poll loop degrades on a permanent read failure rather than aborting:
    /// the live SPV stream can still end the wait.
    #[test]
    fn poll_read_degrades_to_a_miss_on_permanent_backend_errors() {
        let unknown_txid = Txid::from([0xFF; 32]);
        let persister = wallet_persister(Arc::new(ErroringStore));
        let mut state = PollReadState::default();

        let resolved = record_or_persister_for_poll(
            persister.get_core_tx_record(&unknown_txid),
            &unknown_txid,
            &mut state,
        );
        assert!(
            resolved.is_none(),
            "a permanent read failure must read as a miss, not abort the wait"
        );
        assert!(
            state.permanent_reported,
            "the first permanent failure must be reported"
        );

        // Subsequent iterations of the SAME wait stay silent.
        let resolved = record_or_persister_for_poll(
            persister.get_core_tx_record(&unknown_txid),
            &unknown_txid,
            &mut state,
        );
        assert!(resolved.is_none());
        assert!(state.permanent_reported);
    }

    /// The report fires ONCE per wait: a poll loop spins many times against the
    /// same broken backend, and per-iteration reporting buries the log.
    ///
    /// Counting is the point — an assertion that merely finds a report present
    /// passes just as happily when every iteration emits one.
    #[test]
    fn poll_read_reports_a_permanent_failure_once_per_wait_not_once_per_iteration() {
        use crate::test_support::tracing_capture::{RecordedEvents, RecordingGuard};
        use tracing::Level;

        let unknown_txid = Txid::from([0xFF; 32]);
        let persister = wallet_persister(Arc::new(ErroringStore));
        let mut state = PollReadState::default();

        let recorder = RecordedEvents::default();
        let _guard = RecordingGuard::install(recorder.clone());

        // Three iterations of ONE wait, as a poll loop would.
        for _ in 0..3 {
            assert!(record_or_persister_for_poll(
                persister.get_core_tx_record(&unknown_txid),
                &unknown_txid,
                &mut state
            )
            .is_none());
        }

        let reports = recorder
            .entries()
            .into_iter()
            .filter(|(level, msg)| {
                *level == Level::ERROR && msg.contains("Core tx-record fallback read")
            })
            .count();
        assert_eq!(
            reports, 1,
            "three iterations of one wait must produce exactly one report, got {reports}"
        );
    }

    /// A transient failure must not consume the once-per-wait report.
    #[test]
    fn poll_read_treats_transient_backend_errors_as_a_silent_miss() {
        let unknown_txid = Txid::from([0xFF; 32]);
        let persister = wallet_persister(Arc::new(TransientErroringStore));
        let mut state = PollReadState::default();

        let resolved = record_or_persister_for_poll(
            persister.get_core_tx_record(&unknown_txid),
            &unknown_txid,
            &mut state,
        );
        assert!(resolved.is_none());
        assert!(
            !state.permanent_reported,
            "a transient failure must not consume the permanent-failure report"
        );
    }

    /// The shared helper collapses transient failures, not permanent ones, and
    /// only the collapsed ones are counted for the end-of-pass summary.
    #[test]
    fn transient_miss_read_helper_separates_transient_from_permanent() {
        use crate::wallet::persister::TransientMissTally;

        let unknown_txid = Txid::from([0xFF; 32]);
        let mut tally = TransientMissTally::default();

        let transient = wallet_persister(Arc::new(TransientErroringStore));
        assert!(transient
            .get_core_tx_record_or_transient_miss(&unknown_txid, &mut tally)
            .expect("a transient failure must read as a miss")
            .is_none());
        assert_eq!(tally.misses(), 1, "a collapsed failure must be counted");

        let permanent = wallet_persister(Arc::new(ErroringStore));
        assert!(
            permanent
                .get_core_tx_record_or_transient_miss(&unknown_txid, &mut tally)
                .is_err(),
            "a permanent failure must stay visible to the caller"
        );
        assert_eq!(
            tally.misses(),
            1,
            "a permanent failure is reported on its own, never counted as a miss"
        );
    }
}

/// The ChainLock-proof wait against funding records it cannot read a
/// chain-locked height from, with a scripted mined-height locator.
#[cfg(test)]
mod chain_lock_wait_tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use dashcore::bls_sig_utils::BLSSignature;
    use dashcore::ephemerealdata::chain_lock::ChainLock;
    use dashcore::{BlockHash, InstantLock, Network, OutPoint, Transaction, TxIn, Txid};
    use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
    use dpp::prelude::AssetLockProof;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::account::AccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::managed_account::transaction_record::{
        TransactionDirection, TransactionRecord,
    };
    use key_wallet::transaction_checking::{BlockInfo, TransactionContext, TransactionType};
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
    use tokio::sync::{Notify, RwLock};

    use crate::changeset::PlatformWalletPersistence;
    use crate::error::PlatformWalletError;
    use crate::test_support::AlwaysOkBroadcaster;
    use crate::test_support::{
        funded_wallet_manager, AlwaysRejectedBroadcaster, NoopTestPersister,
    };
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::asset_lock::orchestration::{AssetLockFunding, FundingResolution};
    use crate::wallet::asset_lock::sync::locate::{HeaderLookup, Located, MinedHeightLocator};
    use crate::wallet::asset_lock::sync::proof::tests::FakeRecordStore;
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::persister::WalletPersister;
    use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
    use key_wallet_manager::WalletManager;

    /// A distinct block hash per `byte`.
    fn hash(byte: u8) -> BlockHash {
        BlockHash::from_byte_array([byte; 32])
    }

    /// A verified placement at `height` in the block `hash(7)`.
    fn mined(height: u32) -> Located {
        Located::Mined {
            height,
            block_hash: hash(7),
        }
    }

    /// The SPV headers a script implies: each `Mined` answer's block at its height.
    fn headers_for(script: &[Located]) -> HashMap<u32, HeaderLookup> {
        script
            .iter()
            .filter_map(|located| match located {
                Located::Mined { height, block_hash } => {
                    Some((*height, HeaderLookup::Found(*block_hash)))
                }
                _ => None,
            })
            .collect()
    }

    /// Answers from a script: each call takes the front answer while more
    /// than one is left, then keeps repeating the last. Its SPV header store
    /// holds every scripted `Mined` block until a test changes it.
    struct ScriptedLocator {
        script: Mutex<Vec<Located>>,
        calls: AtomicUsize,
        headers: Mutex<HashMap<u32, HeaderLookup>>,
        stall_headers: AtomicBool,
        header_reads: AtomicUsize,
    }

    impl ScriptedLocator {
        /// A locator that answers `script`; it must not be empty.
        fn new(script: Vec<Located>) -> Arc<Self> {
            assert!(!script.is_empty());
            Arc::new(Self {
                headers: Mutex::new(headers_for(&script)),
                script: Mutex::new(script),
                calls: AtomicUsize::new(0),
                stall_headers: AtomicBool::new(false),
                header_reads: AtomicUsize::new(0),
            })
        }

        /// Make header reads hang (`true`) or answer again (`false`). A read
        /// already hanging stays hung; the next one sees the new setting.
        fn stall_headers(&self, stalled: bool) {
            self.stall_headers.store(stalled, Ordering::SeqCst);
        }

        /// Replace the remaining script, adding its `Mined` blocks to the headers.
        fn set(&self, script: Vec<Located>) {
            self.headers.lock().unwrap().extend(headers_for(&script));
            *self.script.lock().unwrap() = script;
        }

        /// Put `hash` at `height` in the SPV header store.
        fn set_header(&self, height: u32, hash: BlockHash) {
            self.headers
                .lock()
                .unwrap()
                .insert(height, HeaderLookup::Found(hash));
        }

        /// Drop the SPV header at `height`: the store holds nothing there.
        fn remove_header(&self, height: u32) {
            self.headers.lock().unwrap().remove(&height);
        }

        /// Make the header at `height` unreadable rather than absent.
        fn set_header_unreadable(&self, height: u32) {
            self.headers.lock().unwrap().insert(
                height,
                HeaderLookup::Unreadable("scripted read failure".to_string()),
            );
        }

        /// How many lookups the wait has made.
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl MinedHeightLocator for ScriptedLocator {
        async fn locate(&self, _txid: &Txid) -> Located {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut script = self.script.lock().unwrap();
            if script.len() > 1 {
                script.remove(0)
            } else {
                script[0].clone()
            }
        }

        async fn header_hash_at(&self, height: u32) -> HeaderLookup {
            self.header_reads.fetch_add(1, Ordering::SeqCst);
            if self.stall_headers.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            self.headers
                .lock()
                .unwrap()
                .get(&height)
                .cloned()
                .unwrap_or(HeaderLookup::Absent)
        }
    }

    /// Never answers: a lookup stalled on an unresponsive DAPI node.
    struct HangingLocator;

    #[async_trait]
    impl MinedHeightLocator for HangingLocator {
        async fn locate(&self, _txid: &Txid) -> Located {
            std::future::pending().await
        }

        async fn header_hash_at(&self, _height: u32) -> HeaderLookup {
            HeaderLookup::NoSource
        }
    }

    /// Stalls on its first call, then answers `answer`; records when each
    /// call started.
    struct HangThenScript {
        answer: Located,
        call_times: Mutex<Vec<tokio::time::Instant>>,
    }

    impl HangThenScript {
        /// A locator whose second and later calls answer `answer`.
        fn new(answer: Located) -> Arc<Self> {
            Arc::new(Self {
                answer,
                call_times: Mutex::new(Vec::new()),
            })
        }

        /// When each lookup started.
        fn call_times(&self) -> Vec<tokio::time::Instant> {
            self.call_times.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl MinedHeightLocator for HangThenScript {
        async fn locate(&self, _txid: &Txid) -> Located {
            let first = {
                let mut times = self.call_times.lock().unwrap();
                times.push(tokio::time::Instant::now());
                times.len() == 1
            };
            if first {
                std::future::pending::<()>().await;
            }
            self.answer.clone()
        }

        async fn header_hash_at(&self, height: u32) -> HeaderLookup {
            headers_for(std::slice::from_ref(&self.answer))
                .get(&height)
                .cloned()
                .unwrap_or(HeaderLookup::Absent)
        }
    }

    /// The manager under test plus the wallet state the tests reach into.
    struct Ctx {
        manager: Arc<AssetLockManager<AlwaysRejectedBroadcaster>>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        notify: Arc<Notify>,
        out_point: OutPoint,
        // Read by the rejected-proof revert tests.
        instant_proof: AssetLockProof,
    }

    /// A funded testnet wallet with one tracked, IS-locked asset lock whose
    /// funding record is in `context`.
    async fn ctx(
        context: TransactionContext,
        sdk_network: Network,
        locator: Option<Arc<dyn MinedHeightLocator>>,
    ) -> Ctx {
        ctx_with_persister(context, sdk_network, locator, |_| {
            Arc::new(NoopTestPersister)
        })
        .await
    }

    /// [`ctx`] over the persister `persister` builds from the funding record.
    async fn ctx_with_persister(
        context: TransactionContext,
        sdk_network: Network,
        locator: Option<Arc<dyn MinedHeightLocator>>,
        persister: impl FnOnce(&TransactionRecord) -> Arc<dyn PlatformWalletPersistence>,
    ) -> Ctx {
        let (wallet_manager, wallet_id, _generation, _signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(sdk_network)
                .build()
                .expect("mock sdk"),
        );
        let notify = Arc::new(Notify::new());

        let transaction = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: OutPoint::new(Txid::from([0x5a; 32]), 0),
                ..Default::default()
            }],
            output: Vec::new(),
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        let instant_proof = AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock::default(),
            transaction.clone(),
            0,
        ));
        let record = TransactionRecord::new(
            transaction.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            context,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        let mut manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::clone(&notify),
            Arc::new(AlwaysRejectedBroadcaster),
            WalletPersister::new(wallet_id, persister(&record)),
        );
        if let Some(locator) = locator {
            manager = manager.with_mined_height_locator(locator);
        }
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                    identity_index: 0,
                    amount: 1_000_000,
                    status: AssetLockStatus::InstantSendLocked,
                    proof: Some(instant_proof.clone()),
                },
            );
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(out_point.txid, record);
        }

        Ctx {
            manager: Arc::new(manager),
            wallet_manager,
            wallet_id,
            notify,
            out_point,
            instant_proof,
        }
    }

    /// The same fixture with a broadcaster that accepts, for the paths that
    /// re-broadcast before waiting. `Ctx` pins the rejecting broadcaster in its
    /// type, so the accepting one needs its own fixture rather than a flag.
    struct OkCtx {
        manager: Arc<AssetLockManager<AlwaysOkBroadcaster>>,
        wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
        wallet_id: WalletId,
        out_point: OutPoint,
        signer: crate::test_support::WalletSigner,
    }

    /// A funded testnet wallet with one tracked lock at `status` (carrying
    /// `proof`), whose funding record is in `context`.
    async fn ok_ctx(
        context: TransactionContext,
        status: AssetLockStatus,
        proof: Option<AssetLockProof>,
        locator: Option<Arc<dyn MinedHeightLocator>>,
    ) -> OkCtx {
        let (wallet_manager, wallet_id, _generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(
            dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .build()
                .expect("mock sdk"),
        );
        let mut manager = AssetLockManager::new(
            sdk,
            Arc::clone(&wallet_manager),
            wallet_id,
            Arc::new(Notify::new()),
            Arc::new(AlwaysOkBroadcaster),
            WalletPersister::new(wallet_id, Arc::new(NoopTestPersister)),
        );
        if let Some(locator) = locator {
            manager = manager.with_mined_height_locator(locator);
        }

        // A real asset-lock transaction: the resume path derives the
        // credit-output key from its special-transaction payload, so a
        // hand-built transaction cannot stand in here.
        let (transaction, _path) = manager
            .build_asset_lock_transaction(
                1_000_000,
                0,
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                &signer,
            )
            .await
            .expect("build asset lock");
        let out_point = OutPoint::new(transaction.txid(), 0);
        let record = TransactionRecord::new(
            transaction.clone(),
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            context,
            TransactionType::Standard,
            TransactionDirection::Outgoing,
            Vec::new(),
            Vec::new(),
            0,
        );
        {
            let mut wm = wallet_manager.write().await;
            let info = wm
                .get_wallet_info_mut(&wallet_id)
                .expect("wallet must remain registered");
            info.tracked_asset_locks.insert(
                out_point,
                TrackedAssetLock {
                    operation_id: None,
                    shielded_recipient: None,
                    out_point,
                    transaction,
                    account_index: 0,
                    funding_type: AssetLockFundingType::AssetLockShieldedAddressTopUp,
                    identity_index: 0,
                    amount: 1_000_000,
                    status,
                    proof,
                },
            );
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .expect("funded fixture has BIP44 account 0")
                .transactions_mut()
                .insert(out_point.txid, record);
        }

        OkCtx {
            manager: Arc::new(manager),
            wallet_manager,
            wallet_id,
            out_point,
            signer,
        }
    }

    /// The tracked row of an [`OkCtx`].
    async fn ok_tracked_row(ctx: &OkCtx) -> TrackedAssetLock {
        ctx.wallet_manager
            .read()
            .await
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("row")
            .clone()
    }

    /// Set an [`OkCtx`] wallet's applied ChainLock to `height`.
    async fn set_ok_wallet_chain_lock(ctx: &OkCtx, height: u32) {
        let mut wm = ctx.wallet_manager.write().await;
        wm.get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .core_wallet
            .metadata
            .last_applied_chain_lock = Some(ChainLock {
            block_height: height,
            block_hash: BlockHash::all_zeros(),
            signature: BLSSignature::from([0u8; 96]),
        });
    }

    /// Set the wallet's applied ChainLock to `height`.
    async fn set_wallet_chain_lock(ctx: &Ctx, height: u32) {
        let mut wm = ctx.wallet_manager.write().await;
        wm.get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .core_wallet
            .metadata
            .last_applied_chain_lock = Some(ChainLock {
            block_height: height,
            block_hash: BlockHash::all_zeros(),
            signature: BLSSignature::from([0u8; 96]),
        });
    }

    /// Move the funding record to `context`.
    async fn set_record_context(ctx: &Ctx, context: TransactionContext) {
        let mut wm = ctx.wallet_manager.write().await;
        wm.get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered")
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .get_mut(&ctx.out_point.txid)
            .expect("funding record")
            .update_context(context);
    }

    /// The record shape with a lock and no block: `InstantSend`.
    fn instant_send_context() -> TransactionContext {
        TransactionContext::InstantSend(InstantLock::default())
    }

    /// The height of a ChainLock proof; panics on any other proof.
    fn chain_proof_height(proof: AssetLockProof) -> u32 {
        match proof {
            AssetLockProof::Chain(ChainAssetLockProof {
                core_chain_locked_height,
                ..
            }) => core_chain_locked_height,
            other => panic!("expected a ChainLock proof, got {other:?}"),
        }
    }

    /// The IS→CL fallback of the funding flows: the upgraded proof is on the
    /// tracked row, at `ChainLocked`, before the caller submits it.
    #[tokio::test(start_paused = true)]
    async fn should_attach_the_upgraded_chain_proof_to_the_row_before_it_is_submitted() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let store = Arc::new(FakeRecordStore::with_records([]));
        let ctx = ctx_with_persister(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
            {
                let store = Arc::clone(&store);
                move |_| store as Arc<dyn PlatformWalletPersistence>
            },
        )
        .await;
        store.stored.lock().unwrap().clear();
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager
                .upgrade_to_persisted_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting")
        .expect("proof");

        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(row.proof, Some(proof.clone()));
        assert_eq!(chain_proof_height(proof.clone()), 100);

        // The same update was handed to the persister before the helper
        // returned.
        let stored = store.stored.lock().unwrap();
        let entry = stored
            .iter()
            .filter_map(|cs| cs.asset_locks.as_ref())
            .find_map(|locks| locks.asset_locks.get(&ctx.out_point))
            .expect("the advanced row is queued");
        assert_eq!(entry.status, AssetLockStatus::ChainLocked);
        assert_eq!(entry.proof, Some(proof));
    }

    /// The shared IS → ChainLock submit of the funding flows
    /// (`submit_with_chain_lock_fallback`), driven by a scripted submit.
    mod chain_lock_fallback_submit {
        use super::*;
        use dash_sdk::platform::transition::put_settings::PutSettings;
        use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
        use dpp::consensus::ConsensusError;
        use std::collections::VecDeque;

        /// The SDK's pre-broadcast refusal of a transition one byte over the
        /// limit: the InstantSend proof is far larger than a ChainLock proof.
        fn oversized() -> dash_sdk::Error {
            ConsensusError::from(StateTransitionMaxSizeExceededError::new(20_481, 20_480)).into()
        }

        /// One submission: the proof it carried and whether the persister
        /// already held the row at `ChainLocked` when it was made.
        type Call = (AssetLockProof, bool);

        type Outcome = Result<(Result<u32, dash_sdk::Error>, AssetLockProof), PlatformWalletError>;

        async fn run(script: Vec<Result<u32, dash_sdk::Error>>) -> (Ctx, Outcome, Vec<Call>) {
            run_within(script, Duration::from_secs(5), |ctx| {
                ctx.instant_proof.clone()
            })
            .await
        }

        /// [`run`] with `bound` on the (paused) time the call may take (the
        /// ChainLock height retry sleeps between its attempts), starting from
        /// the proof `first` gives for the tracked outpoint.
        async fn run_within(
            script: Vec<Result<u32, dash_sdk::Error>>,
            bound: Duration,
            first: impl FnOnce(&Ctx) -> AssetLockProof,
        ) -> (Ctx, Outcome, Vec<Call>) {
            let locator = ScriptedLocator::new(vec![mined(100)]);
            let store = Arc::new(FakeRecordStore::with_records([]));
            let ctx = ctx_with_persister(
                instant_send_context(),
                Network::Testnet,
                Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
                {
                    let store = Arc::clone(&store);
                    move |_| store as Arc<dyn PlatformWalletPersistence>
                },
            )
            .await;
            set_wallet_chain_lock(&ctx, 150).await;
            store.stored.lock().unwrap().clear();

            let script = Mutex::new(VecDeque::from(script));
            let calls: Mutex<Vec<Call>> = Mutex::new(Vec::new());
            let out_point = ctx.out_point;
            let first = first(&ctx);
            let submit = |proof: AssetLockProof, _settings: Option<PutSettings>| {
                let stored_chain_locked = store
                    .stored
                    .lock()
                    .unwrap()
                    .iter()
                    .filter_map(|cs| cs.asset_locks.as_ref())
                    .filter_map(|locks| locks.asset_locks.get(&out_point))
                    .any(|entry| entry.status == AssetLockStatus::ChainLocked);
                calls.lock().unwrap().push((proof, stored_chain_locked));
                let result = script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .expect("script exhausted");
                async move { result }
            };
            let result = tokio::time::timeout(
                bound,
                ctx.manager
                    .submit_with_chain_lock_fallback(first, None, None, "test", submit),
            )
            .await
            .expect("resolves without waiting");
            let calls = calls.into_inner().unwrap();
            (ctx, result, calls)
        }

        /// A size refusal of the InstantSend proof is resubmitted with the
        /// ChainLock proof for the same outpoint, which the persister already
        /// holds on the row when the resubmit is made.
        #[tokio::test(start_paused = true)]
        async fn should_resubmit_a_size_refusal_with_the_persisted_chain_proof() {
            let (ctx, result, calls) = run(vec![Err(oversized()), Ok(7)]).await;

            let (submitted, effective) = result.expect("no local error");
            assert_eq!(submitted.expect("the resubmit lands"), 7);
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0], (ctx.instant_proof.clone(), false));
            assert!(matches!(
                &calls[1].0,
                AssetLockProof::Chain(chain) if chain.out_point == ctx.out_point
            ));
            assert!(
                calls[1].1,
                "the ChainLock row is stored before the resubmit"
            );
            assert_eq!(effective, calls[1].0);
        }

        /// After the InstantSend attempt, a resubmit the SDK refuses as never
        /// sent (the signer's key missing) is reported as the unconfirmed
        /// outcome of the earlier attempt: `MaybeSent`, so the funded-lock
        /// seam names no held lock for a lock that attempt may have spent.
        #[tokio::test(start_paused = true)]
        async fn should_report_a_never_sent_resubmit_as_the_earlier_attempts_unconfirmed_outcome() {
            let key_unavailable = || {
                dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                    "{}no key",
                    crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
                )))
            };
            assert_eq!(
                PlatformWalletError::Sdk(key_unavailable()).payment_delivery(),
                crate::PaymentDelivery::NotSent
            );
            let (_ctx, result, calls) = run(vec![Err(oversized()), Err(key_unavailable())]).await;

            assert_eq!(calls.len(), 2);
            let (submitted, _) = result.expect("no local error");
            let error = submitted.expect_err("the resubmit is refused");
            assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
            let error = PlatformWalletError::Sdk(error);
            assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
            let out_point =
                crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0);
            assert_eq!(
                crate::wallet::asset_lock::orchestration::hold_resumable_lock(
                    error,
                    Some(out_point)
                )
                .held_asset_lock(),
                None
            );
        }

        fn key_unavailable() -> dash_sdk::Error {
            dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(format!(
                "{}no key",
                crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
            )))
        }

        /// Platform's refusal of the proof's ChainLock height (10506), which
        /// the SDK retries re-signed.
        fn cl_height_too_low() -> dash_sdk::Error {
            use dpp::consensus::basic::identity::InvalidAssetLockProofCoreChainHeightError;
            use dpp::consensus::basic::BasicError;
            dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
                ConsensusError::BasicError(BasicError::InvalidAssetLockProofCoreChainHeightError(
                    InvalidAssetLockProofCoreChainHeightError::new(100, 99),
                )),
            )))
        }

        /// The held lock a funded flow would report for `error`.
        fn held_lock(error: dash_sdk::Error, calls: &[Call]) -> Option<OutPoint> {
            let out_point =
                crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0);
            crate::wallet::asset_lock::orchestration::hold_resumable_lock(
                PlatformWalletError::Sdk(error),
                Some(out_point),
            )
            .held_asset_lock()
        }

        /// The rule holds for the ChainLock height retry as for the fallback:
        /// after Platform refused one signed attempt (10506), a re-signed
        /// attempt the signer refuses is that attempt's unconfirmed outcome,
        /// and no held lock is named. Platform raises 10506 for a ChainLock
        /// proof above its committed Core height, so the funding starts from
        /// one, and the retry resubmits that same proof.
        #[tokio::test(start_paused = true)]
        async fn should_report_a_never_sent_height_retry_as_the_refused_attempts_unconfirmed_outcome(
        ) {
            let (ctx, result, calls) = run_within(
                vec![Err(cl_height_too_low()), Err(key_unavailable())],
                Duration::from_secs(600),
                |ctx| chain_proof_at(ctx, 140),
            )
            .await;

            assert_eq!(calls.len(), 2);
            let chain_proof = chain_proof_at(&ctx, 140);
            assert_eq!(
                calls[0].0, chain_proof,
                "the first attempt carries the ChainLock proof"
            );
            assert_eq!(calls[1].0, chain_proof, "the height retry resubmits it");
            let error = result
                .expect("no local error")
                .0
                .expect_err("the re-signed attempt is refused");
            assert!(error.is_state_transition_result_unconfirmed(), "{error:?}");
            assert_eq!(held_lock(error, &calls), None);
        }

        /// A call whose only attempt the SDK refused as never sent keeps that
        /// class, so the funded-lock seam still names the lock as held.
        #[tokio::test(start_paused = true)]
        async fn should_keep_a_never_sent_first_attempt_resumable() {
            let (_ctx, result, calls) = run(vec![Err(key_unavailable())]).await;

            assert_eq!(calls.len(), 1);
            let error = result
                .expect("no local error")
                .0
                .expect_err("the attempt is refused");
            assert!(!error.is_state_transition_result_unconfirmed(), "{error:?}");
            assert_eq!(
                held_lock(error, &calls),
                Some(crate::wallet::asset_lock::orchestration::out_point_from_proof(&calls[0].0))
            );
        }

        /// A failed resubmit leaves the lock tracked at `ChainLocked` with the
        /// ChainLock proof, so a resume submits that proof rather than the
        /// refused InstantSend one.
        #[tokio::test(start_paused = true)]
        async fn should_leave_the_lock_resumable_when_the_chain_proof_resubmit_fails() {
            let (ctx, result, calls) = run(vec![
                Err(oversized()),
                Err(dash_sdk::Error::Generic("transport failure".into())),
            ])
            .await;

            let (submitted, effective) = result.expect("no local error");
            assert!(submitted.is_err());
            assert_eq!(calls.len(), 2);
            let row = tracked_row(&ctx).await;
            assert_eq!(row.status, AssetLockStatus::ChainLocked);
            assert_eq!(row.proof, Some(effective));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_pending_instant_send_wait_without_removing_the_row() {
        assert_cancelled_wait(false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_pending_chain_lock_wait_without_removing_the_row() {
        assert_cancelled_wait(true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_stalled_header_reads_without_advancing_time() {
        for timeout in [None, Some(Duration::from_secs(300))] {
            for chain in [false, true] {
                for located in [false, true] {
                    let locator = ScriptedLocator::new(vec![mined(100)]);
                    locator.stall_headers(true);
                    let context = if located {
                        TransactionContext::Mempool
                    } else {
                        TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0))
                    };
                    let ctx = ctx(
                        context,
                        Network::Testnet,
                        Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
                    )
                    .await;
                    set_wallet_chain_lock(&ctx, 150).await;
                    let wait = async {
                        if chain {
                            ctx.manager
                                .wait_for_chain_lock(0, &ctx.out_point, timeout)
                                .await
                        } else if located {
                            ctx.manager
                                .wait_for_resumed_proof(&ctx.out_point, timeout)
                                .await
                                .map(chain_proof_height)
                        } else {
                            ctx.manager
                                .wait_for_proof(&ctx.out_point, timeout)
                                .await
                                .map(chain_proof_height)
                        }
                    };
                    tokio::pin!(wait);
                    let started = tokio::time::Instant::now();
                    assert!(futures::poll!(&mut wait).is_pending());
                    assert_eq!(locator.header_reads.load(Ordering::SeqCst), 1);
                    ctx.manager.finality_cancel.cancel();
                    assert!(
                        matches!(futures::poll!(&mut wait),
                            std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op))))
                            if op == ctx.out_point
                        ),
                        "cancel must interrupt the header read immediately"
                    );
                    assert_eq!(started.elapsed(), Duration::ZERO);
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_stalled_locator_without_advancing_time() {
        for timeout in [None, Some(Duration::from_secs(300))] {
            for chain in [false, true] {
                let locator = HangThenScript::new(mined(100));
                let ctx = ctx(
                    TransactionContext::Mempool,
                    Network::Testnet,
                    Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
                )
                .await;
                let wait = async {
                    if chain {
                        ctx.manager
                            .wait_for_chain_lock(0, &ctx.out_point, timeout)
                            .await
                    } else {
                        ctx.manager
                            .wait_for_resumed_proof(&ctx.out_point, timeout)
                            .await
                            .map(chain_proof_height)
                    }
                };
                tokio::pin!(wait);
                let started = tokio::time::Instant::now();
                assert!(futures::poll!(&mut wait).is_pending());
                assert_eq!(locator.call_times().len(), 1);
                ctx.manager.finality_cancel.cancel();
                assert!(
                    matches!(futures::poll!(&mut wait),
                        std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op))))
                        if op == ctx.out_point
                    ),
                    "cancel must interrupt the locator immediately"
                );
                assert_eq!(started.elapsed(), Duration::ZERO);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_stalled_wallet_read_without_releasing_the_write_lock() {
        for timeout in [Some(Duration::ZERO), None, Some(Duration::from_secs(300))] {
            for chain in [false, true] {
                let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
                let _guard = ctx.wallet_manager.write().await;
                let wait = async {
                    if chain {
                        ctx.manager
                            .wait_for_chain_lock(0, &ctx.out_point, timeout)
                            .await
                    } else {
                        ctx.manager
                            .wait_for_proof(&ctx.out_point, timeout)
                            .await
                            .map(chain_proof_height)
                    }
                };
                tokio::pin!(wait);
                let started = tokio::time::Instant::now();
                assert!(futures::poll!(&mut wait).is_pending());
                ctx.manager.finality_cancel.cancel();
                assert!(
                    matches!(futures::poll!(&mut wait),
                        std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op))))
                        if op == ctx.out_point
                    ),
                    "cancel must interrupt the wallet read while the write lock is held"
                );
                assert_eq!(started.elapsed(), Duration::ZERO);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_zero_probe_behind_writer_with_token_already_cancelled() {
        for chain in [false, true] {
            let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
            let _guard = ctx.wallet_manager.write().await;
            ctx.manager.finality_cancel.cancel();
            let wait = async {
                if chain {
                    ctx.manager
                        .wait_for_chain_lock(0, &ctx.out_point, Some(Duration::ZERO))
                        .await
                } else {
                    ctx.manager
                        .wait_for_proof(&ctx.out_point, Some(Duration::ZERO))
                        .await
                        .map(chain_proof_height)
                }
            };
            tokio::pin!(wait);
            assert!(matches!(futures::poll!(&mut wait),
                std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op)))) if op == ctx.out_point));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_chain_fallback_with_wallet_write_lock_held() {
        for timeout in [None, Some(Duration::from_secs(300))] {
            let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
            let _guard = ctx.wallet_manager.write().await;
            let wait = ctx
                .manager
                .resolve_chain_proof_after_is_timeout(&ctx.out_point, timeout);
            tokio::pin!(wait);
            let started = tokio::time::Instant::now();
            assert!(futures::poll!(&mut wait).is_pending());
            ctx.manager.finality_cancel.cancel();
            let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut wait) else {
                panic!("cancelled fallback must return while the wallet is locked");
            };
            assert!(matches!(error.dispatched_source(),
                PlatformWalletError::FinalityCancelled(Some(op)) if *op == ctx.out_point));
            assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
            assert_eq!(error.held_asset_lock(), None);
            assert_eq!(started.elapsed(), Duration::ZERO);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_cancel_chain_fallback_without_offering_a_proofless_recovered_lock() {
        let ctx = ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::RecoveredFromChain,
            None,
            None,
        )
        .await;
        let FundingResolution::IsTimeout { out_point } = ctx
            .manager
            .resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                None,
                &ctx.signer,
                None,
            )
            .await
            .expect("resume must time out into the ChainLock fallback")
        else {
            panic!("the recovered lock has no proof");
        };
        let wait = ctx
            .manager
            .resolve_chain_proof_after_is_timeout(&out_point, None);
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        ctx.manager.finality_cancel.cancel();
        let error = wait.await.expect_err("the ChainLock wait was cancelled");
        assert!(matches!(error.dispatched_source(),
            PlatformWalletError::FinalityCancelled(Some(op)) if *op == ctx.out_point));
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert_eq!(error.held_asset_lock(), None);
        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
        assert!(row.proof.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn should_preserve_zero_duration_upgrade_answers_after_cancellation() {
        for ready in [false, true] {
            let context = if ready {
                TransactionContext::InChainLockedBlock(BlockInfo::new(100, hash(1), 0))
            } else {
                TransactionContext::Mempool
            };
            let ctx = ctx(context, Network::Testnet, None).await;
            ctx.manager.finality_cancel.cancel();
            let result = ctx
                .manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::ZERO))
                .await;
            if ready {
                assert_eq!(chain_proof_height(result.expect("ready probe")), 100);
            } else {
                assert!(
                    matches!(result, Err(PlatformWalletError::FinalityTimeout(op))
                    if op == ctx.out_point)
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_preserve_zero_duration_probe_answers_after_cancellation() {
        for chain in [false, true] {
            for ready in [false, true] {
                let context = if ready {
                    TransactionContext::InChainLockedBlock(BlockInfo::new(100, hash(1), 0))
                } else {
                    TransactionContext::Mempool
                };
                let ctx = ctx(context, Network::Testnet, None).await;
                ctx.manager.finality_cancel.cancel();
                let result = if chain {
                    ctx.manager
                        .wait_for_chain_lock(0, &ctx.out_point, Some(Duration::ZERO))
                        .await
                } else {
                    ctx.manager
                        .wait_for_proof(&ctx.out_point, Some(Duration::ZERO))
                        .await
                        .map(chain_proof_height)
                };
                if ready {
                    assert_eq!(result.expect("ready probe"), 100);
                } else {
                    assert!(
                        matches!(result, Err(PlatformWalletError::FinalityTimeout(op))
                        if op == ctx.out_point)
                    );
                }
            }
        }
    }

    async fn assert_cancelled_wait(chain: bool) {
        for timeout in [None, Some(Duration::from_secs(300))] {
            let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
            {
                let mut wm = ctx.manager.wallet_manager.write().await;
                let row = wm
                    .get_wallet_info_mut(&ctx.manager.wallet_id)
                    .unwrap()
                    .tracked_asset_locks
                    .get_mut(&ctx.out_point)
                    .unwrap();
                row.status = AssetLockStatus::Broadcast;
                row.proof = None;
            }
            if chain {
                let error = ctx
                    .manager
                    .wait_for_proof(&ctx.out_point, Some(Duration::from_secs(1)))
                    .await
                    .expect_err("IS preference window expires");
                assert!(
                    matches!(error, PlatformWalletError::FinalityTimeout(op) if op == ctx.out_point)
                );
            }
            let wait = async {
                if chain {
                    ctx.manager
                        .resolve_chain_proof_after_is_timeout(&ctx.out_point, timeout)
                        .await
                        .map(|(proof, _)| proof)
                } else {
                    ctx.manager.wait_for_proof(&ctx.out_point, timeout).await
                }
            };
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            if let Some(duration) = timeout {
                tokio::time::advance(duration).await;
            }
            ctx.manager.finality_cancel.cancel();
            let error = tokio::time::timeout(Duration::from_secs(1), wait)
                .await
                .expect("cancel must wake the wait")
                .expect_err("cancelled");
            assert!(
                matches!(error, PlatformWalletError::FinalityCancelled(Some(op)) if op == ctx.out_point)
            );
            let wm = ctx.manager.wallet_manager.read().await;
            let row = wm
                .get_wallet_info(&ctx.manager.wallet_id)
                .unwrap()
                .tracked_asset_locks
                .get(&ctx.out_point)
                .expect("still tracked");
            assert_eq!(row.status, AssetLockStatus::Broadcast);
            assert!(row.proof.is_none());
        }
    }

    /// A chain proof already on the tracked row resolves the wait even when the
    /// funding record never leaves the mempool and nothing can locate it.
    #[tokio::test(start_paused = true)]
    async fn should_resolve_the_chain_lock_wait_from_the_tracked_rows_chain_proof() {
        let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
        ctx.manager
            .advance_asset_lock_status(
                &ctx.out_point,
                AssetLockStatus::RecoveredFromChain,
                Some(chain_proof_at(&ctx, 120)),
            )
            .await
            .expect("advance");

        let proof = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
            .await
            .expect("the row's chain proof resolves the wait");
        assert_eq!(chain_proof_height(proof), 120);
    }

    /// The record shape a promotion wait can never satisfy: without a
    /// locator it still times out, as before.
    #[tokio::test(start_paused = true)]
    async fn instant_send_record_without_a_locator_cannot_resolve() {
        let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
        set_wallet_chain_lock(&ctx, 150).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
            .await
            .expect_err("nothing can place the transaction");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(op) if op == ctx.out_point));
    }

    /// A verified placement covered by the wallet's ChainLock resolves at once.
    #[tokio::test(start_paused = true)]
    async fn instant_send_record_builds_chain_proof_from_located_height() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 1);
    }

    /// A placement the SPV headers contradict is ignored until one matches.
    #[tokio::test(start_paused = true)]
    async fn mismatched_header_is_not_trusted_until_a_later_lookup_matches() {
        let locator =
            ScriptedLocator::new(vec![Located::HeaderMismatch { height: 100 }, mined(100)]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        // No lock event is ever sent: only the retry tick can bring the
        // second lookup.
        let proof = tokio::time::timeout(
            Duration::from_secs(3600),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("the retry tick re-runs the lookup")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 2);
    }

    /// A placement above the wallet's ChainLock waits for the ChainLock, not DAPI.
    #[tokio::test(start_paused = true)]
    async fn located_height_above_wallet_chain_lock_waits_then_builds() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 90).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(
                async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await },
            );
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(
            !wait.is_finished(),
            "the wallet's ChainLock is below the block"
        );

        set_wallet_chain_lock(&ctx, 120).await;
        ctx.notify.notify_waiters();
        let proof = tokio::time::timeout(Duration::from_secs(3600), wait)
            .await
            .expect("resolves once the ChainLock covers the block")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        // The placement is reused; only the wallet's ChainLock had to move.
        assert_eq!(locator.calls(), 1);
    }

    /// A wallet ChainLock from another network never backs a looked-up proof.
    #[tokio::test(start_paused = true)]
    async fn network_mismatch_refuses_lookup_path() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let ctx = ctx(
            instant_send_context(),
            Network::Mainnet,
            Some(locator as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(600)))
            .await
            .expect_err("a ChainLock from another network must not back the proof");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    }

    /// An unmined transaction is the reason the wait has no deadline: it keeps
    /// waiting, re-running the lookup on the retry tick alone, and resolves
    /// once the transaction is placed.
    #[tokio::test(start_paused = true)]
    async fn unmined_tx_keeps_waiting_with_no_timeout() {
        let locator = ScriptedLocator::new(vec![Located::NotMined]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(
                async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await },
            );
        tokio::time::sleep(Duration::from_secs(20 * 60)).await;
        assert!(
            !wait.is_finished(),
            "an unmined transaction must not fail the wait"
        );
        let calls = locator.calls();
        assert!(
            (15..=25).contains(&calls),
            "one lookup per retry tick over 20 minutes, got {calls}"
        );

        locator.set(vec![mined(140)]);
        let proof = tokio::time::timeout(Duration::from_secs(5 * 60), wait)
            .await
            .expect("resolves on the next tick")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 140);
    }

    /// A record re-injected at `InBlock` after the promotion event already
    /// passed resolves from the wallet's applied ChainLock.
    #[tokio::test(start_paused = true)]
    async fn chain_lock_wait_accepts_in_block_record_covered_by_wallet_chain_lock() {
        // The SPV header at that height is the block the record names.
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: BlockHash::all_zeros(),
        }]);
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(
            locator.calls(),
            0,
            "the record answered; no lookup was needed"
        );
    }

    /// A record that already has a height never costs a DAPI lookup.
    #[tokio::test(start_paused = true)]
    async fn record_with_a_height_never_triggers_a_lookup() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 90).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(300)))
            .await
            .expect_err("the wallet's ChainLock never reaches the block");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert_eq!(locator.calls(), 0);
    }

    /// The tx-height consensus error is told apart from the IS-signature one.
    #[test]
    fn transaction_height_rejection_is_recognised() {
        use dpp::consensus::basic::identity::InvalidAssetLockProofTransactionHeightError;
        use dpp::consensus::ConsensusError;

        let height_error = dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(100, None)),
        )));
        assert!(crate::error::is_asset_lock_proof_transaction_height_invalid(&height_error));
        assert!(!crate::error::is_instant_lock_proof_invalid(&height_error));
    }

    /// A stalled lookup cannot push a bounded wait past its deadline.
    #[tokio::test(start_paused = true)]
    async fn stalled_lookup_does_not_extend_a_bounded_wait() {
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::new(HangingLocator)),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let started = tokio::time::Instant::now();
        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(20)))
            .await
            .expect_err("nothing can place the transaction");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert!(
            started.elapsed() <= Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    /// With less than the attempt cap left, the lookup gets only what remains.
    #[tokio::test(start_paused = true)]
    async fn lookup_attempt_is_capped_by_the_remaining_deadline() {
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::new(HangingLocator)),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let started = tokio::time::Instant::now();
        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(5)))
            .await
            .expect_err("nothing can place the transaction");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert_eq!(started.elapsed(), Duration::from_secs(5));
    }

    /// A record promotion that lands during a stalled lookup is seen as soon
    /// as the attempt cap ends the lookup.
    #[tokio::test(start_paused = true)]
    async fn stalled_lookup_cannot_starve_the_record_path() {
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::new(HangingLocator)),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let started = tokio::time::Instant::now();
        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(
                async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await },
            );
        tokio::time::sleep(Duration::from_secs(5)).await;

        set_record_context(
            &ctx,
            TransactionContext::InChainLockedBlock(BlockInfo::new(120, BlockHash::all_zeros(), 0)),
        )
        .await;
        ctx.notify.notify_waiters();

        // The guard outlasts the attempt cap by a second: both expire at the
        // same paused instant otherwise. The bound itself is asserted below.
        let proof = tokio::time::timeout(Duration::from_secs(16), wait)
            .await
            .expect("resolves once the stalled lookup is cut off")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 120);
        assert!(
            started.elapsed() <= Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    /// A timed-out lookup counts as `Unavailable`: the next one waits out the
    /// throttle, then its answer resolves the wait.
    #[tokio::test(start_paused = true)]
    async fn timed_out_lookup_is_recorded_as_unavailable_and_throttled() {
        let locator = HangThenScript::new(mined(100));
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let started = tokio::time::Instant::now();
        let proof = tokio::time::timeout(
            Duration::from_secs(3600),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("the second lookup resolves the wait")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);

        let times = locator.call_times();
        assert_eq!(times.len(), 2);
        assert!(
            times[1].duration_since(started) >= Duration::from_secs(20 + 30),
            "second lookup at {:?}",
            times[1].duration_since(started)
        );
    }

    /// A block that lacks the funding tx is no placement: the wait keeps going
    /// until a later lookup verifies inclusion.
    #[tokio::test(start_paused = true)]
    async fn not_included_answer_keeps_waiting_until_a_verified_placement() {
        let locator = ScriptedLocator::new(vec![Located::NotIncluded { height: 100 }, mined(100)]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(3600),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("the verified placement resolves the wait")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 2);
    }

    /// A block whose inclusion could not be checked never backs a proof.
    #[tokio::test(start_paused = true)]
    async fn unverifiable_block_is_never_a_proof_height() {
        let locator = ScriptedLocator::new(vec![Located::BlockUnverifiable {
            height: 100,
            reason: "block not served".to_string(),
        }]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(locator as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(90)))
            .await
            .expect_err("an unverified block must not produce a proof");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    }

    /// A placement cached before a reorg is refused once the SPV header at its
    /// height is a different block, and each fresh lookup that repeats it is
    /// refused the same way.
    #[tokio::test(start_paused = true)]
    async fn stale_placement_is_rejected_after_the_header_at_its_height_changes() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(7),
        }]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 90).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait = tokio::spawn(async move {
            manager
                .upgrade_to_chain_lock_proof(&out_point, Some(Duration::from_secs(45)))
                .await
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(locator.calls(), 1);

        locator.set_header(100, hash(8));
        set_wallet_chain_lock(&ctx, 120).await;
        ctx.notify.notify_waiters();
        tokio::time::sleep(Duration::from_secs(30)).await;
        // Past the throttle: the next wake looks the placement up again.
        ctx.notify.notify_waiters();

        let err = tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .expect("the bounded wait ends")
            .expect("task")
            .expect_err("a placement in a block the headers no longer hold is refused");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert!(locator.calls() >= 2, "calls = {}", locator.calls());
    }

    /// After a header change, a lookup that re-verifies against the new block
    /// resolves the wait.
    #[tokio::test(start_paused = true)]
    async fn reverified_placement_after_a_header_change_resolves() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(7),
        }]);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 90).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait = tokio::spawn(async move {
            manager
                .upgrade_to_chain_lock_proof(&out_point, Some(Duration::from_secs(45)))
                .await
        });
        tokio::time::sleep(Duration::from_secs(1)).await;

        locator.set_header(100, hash(8));
        set_wallet_chain_lock(&ctx, 120).await;
        ctx.notify.notify_waiters();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(
            !wait.is_finished(),
            "the stale placement must not resolve the wait"
        );

        locator.set(vec![Located::Mined {
            height: 100,
            block_hash: hash(8),
        }]);
        tokio::time::sleep(Duration::from_secs(29)).await;
        ctx.notify.notify_waiters();

        let proof = tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .expect("resolves on the re-verified placement")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
    }

    /// A header missing at use time invalidates the placement, even on the
    /// first use.
    #[tokio::test(start_paused = true)]
    async fn missing_header_at_use_time_invalidates_the_placement() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        locator.remove_header(100);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(20)))
            .await
            .expect_err("no header, no proof");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert!(locator.calls() >= 1);
    }

    /// An `Unavailable` answer is logged once per distinct reason.
    #[tokio::test]
    async fn unavailable_lookup_logs_once_per_reason() {
        let out_point = OutPoint::new(Txid::from([1; 32]), 0);
        let mut state = super::LocateState::default();

        state.record(&out_point, Located::Unavailable("a".to_string()));
        assert_eq!(state.logged_unavailable_reason.as_deref(), Some("a"));
        state.record(&out_point, Located::Unavailable("a".to_string()));
        assert_eq!(state.logged_unavailable_reason.as_deref(), Some("a"));
        state.record(&out_point, Located::Unavailable("b".to_string()));
        assert_eq!(state.logged_unavailable_reason.as_deref(), Some("b"));
    }

    /// A stalled header read cannot push a bounded wait past its deadline.
    #[tokio::test(start_paused = true)]
    async fn stalled_header_read_does_not_extend_a_bounded_wait() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(7),
        }]);
        locator.stall_headers(true);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let started = tokio::time::Instant::now();
        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(5)))
            .await
            .expect_err("the header was never read");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert_eq!(started.elapsed(), Duration::from_secs(5));
    }

    /// A stalled header read keeps the placement: once the store answers, the
    /// same placement resolves the wait without a second lookup.
    #[tokio::test(start_paused = true)]
    async fn stalled_header_read_keeps_the_placement_and_resolves_when_headers_answer() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(7),
        }]);
        locator.stall_headers(true);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(
                async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await },
            );
        tokio::time::sleep(Duration::from_secs(70)).await;
        assert!(
            !wait.is_finished(),
            "a header that never answers resolves nothing"
        );
        locator.stall_headers(false);

        let proof = tokio::time::timeout(Duration::from_secs(600), wait)
            .await
            .expect("the next header read resolves the wait")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 1, "the cached placement was reused");
    }

    /// A record promotion that lands during a stalled header read is seen as
    /// soon as the read gives up.
    #[tokio::test(start_paused = true)]
    async fn stalled_header_read_cannot_starve_the_record_path() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(7),
        }]);
        locator.stall_headers(true);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let started = tokio::time::Instant::now();
        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(
                async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await },
            );
        tokio::time::sleep(Duration::from_secs(2)).await;

        set_record_context(
            &ctx,
            TransactionContext::InChainLockedBlock(BlockInfo::new(120, BlockHash::all_zeros(), 0)),
        )
        .await;
        ctx.notify.notify_waiters();

        let proof = tokio::time::timeout(Duration::from_secs(10), wait)
            .await
            .expect("resolves once the stalled read is cut off")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 120);
        assert!(
            started.elapsed() <= Duration::from_secs(6),
            "{:?}",
            started.elapsed()
        );
    }

    /// A record whose block the SPV headers contradict is not used; the
    /// lookup decides instead.
    #[tokio::test(start_paused = true)]
    async fn in_block_record_with_a_divergent_spv_header_is_not_used() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(2),
        }]);
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("the lookup resolves it")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(
            locator.calls(),
            1,
            "the record was refused, so the lookup ran"
        );
    }

    /// With no header stored at the record's height there is nothing to
    /// contradict it, so the record still resolves the wait.
    #[tokio::test(start_paused = true)]
    async fn in_block_record_with_no_stored_header_still_resolves() {
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
            Network::Testnet,
            None,
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
    }

    /// The tracked row as it stands.
    async fn tracked_row(ctx: &Ctx) -> TrackedAssetLock {
        ctx.wallet_manager
            .read()
            .await
            .get_wallet_info(&ctx.wallet_id)
            .expect("wallet")
            .tracked_asset_locks
            .get(&ctx.out_point)
            .expect("row")
            .clone()
    }

    /// A ChainLock proof at `height` for the fixture's outpoint.
    fn chain_proof_at(ctx: &Ctx, height: u32) -> AssetLockProof {
        AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: height,
            out_point: ctx.out_point,
        })
    }

    /// Put the row on `proof` at `ChainLocked`, as a submit would have left it.
    async fn persist_chain_proof(ctx: &Ctx, proof: AssetLockProof) {
        ctx.manager
            .advance_asset_lock_status(&ctx.out_point, AssetLockStatus::ChainLocked, Some(proof))
            .await
            .expect("advance");
    }

    /// Platform's "the tx is not at that height" rejection.
    fn height_rejection() -> dash_sdk::Error {
        use dpp::consensus::basic::identity::InvalidAssetLockProofTransactionHeightError;
        use dpp::consensus::ConsensusError;

        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            ConsensusError::from(InvalidAssetLockProofTransactionHeightError::new(100, None)),
        )))
    }

    /// Platform rejected the InstantSend proof's signature.
    fn invalid_instant_signature() -> dash_sdk::Error {
        use dpp::consensus::basic::identity::InvalidInstantAssetLockProofSignatureError;
        use dpp::consensus::ConsensusError;

        dash_sdk::Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
            ConsensusError::from(InvalidInstantAssetLockProofSignatureError::new()),
        )))
    }

    #[tokio::test]
    async fn should_cancel_post_submit_fallback_with_wallet_write_lock_held() {
        let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
        let _guard = ctx.wallet_manager.write().await;
        let attempts = std::cell::Cell::new(0);
        let submit = ctx.manager.submit_with_chain_lock_fallback(
            ctx.instant_proof.clone(),
            None,
            None,
            "test",
            |proof, _| {
                assert_eq!(proof, ctx.instant_proof);
                attempts.set(attempts.get() + 1);
                async { Err::<(), _>(invalid_instant_signature()) }
            },
        );
        let wait = ctx.manager.with_funded_lock(Some(ctx.out_point), submit);
        tokio::pin!(wait);
        assert!(futures::poll!(&mut wait).is_pending());
        ctx.manager.finality_cancel.cancel();
        let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut wait) else {
            panic!("cancelled fallback must return while the wallet is locked");
        };
        assert_eq!(attempts.get(), 1);
        assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
        assert_eq!(error.held_asset_lock(), None);
        assert!(matches!(error.dispatched_source(),
            PlatformWalletError::FinalityCancelled(Some(op)) if *op == ctx.out_point));
        assert!(!error.is_retryable());
    }

    #[tokio::test]
    async fn should_keep_the_rejected_proof_when_its_replacement_read_is_cancelled() {
        for status in [
            AssetLockStatus::ChainLocked,
            AssetLockStatus::RecoveredFromChain,
        ] {
            let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
            let proof = chain_proof_at(&ctx, 100);
            ctx.manager
                .advance_asset_lock_status(&ctx.out_point, status.clone(), Some(proof.clone()))
                .await
                .unwrap();
            let first_writer = ctx.wallet_manager.write().await;
            let submit = ctx.manager.submit_with_chain_lock_fallback(
                proof.clone(),
                None,
                None,
                "test",
                |_, _| async { Err::<(), _>(height_rejection()) },
            );
            let submit = ctx.manager.with_funded_lock(Some(ctx.out_point), submit);
            tokio::pin!(submit);
            assert!(futures::poll!(&mut submit).is_pending());
            // The status snapshot can finish, but the next read queues behind this writer.
            let writer = ctx.wallet_manager.write();
            tokio::pin!(writer);
            assert!(futures::poll!(&mut writer).is_pending());
            drop(first_writer);
            assert!(futures::poll!(&mut submit).is_pending());
            let guard = writer.await;
            ctx.manager.finality_cancel.cancel();
            let result = futures::poll!(&mut submit);
            drop(guard);
            let error = match result {
                std::task::Poll::Ready(Err(error)) => error,
                other => panic!("cancelled replacement read did not return: {other:?}"),
            };
            assert!(
                matches!(error.dispatched_source(), PlatformWalletError::FinalityCancelled(Some(op)) if *op == ctx.out_point)
            );
            assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
            assert!(!error.is_retryable());
            let row = tracked_row(&ctx).await;
            assert_eq!(row.status, status);
            assert_eq!(row.proof, Some(proof));
        }
    }

    #[tokio::test]
    async fn should_keep_the_instant_proof_when_a_blocking_persister_read_is_refused() {
        let ctx = ctx_with_persister(instant_send_context(), Network::Testnet, None, |_| {
            let store = FakeRecordStore::with_records([]);
            *store.before_read.lock().unwrap() =
                Some(Box::new(|| panic!("refused read entered the persister")));
            Arc::new(store)
        })
        .await;
        ctx.wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&ctx.wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .transactions_mut()
            .remove(&ctx.out_point.txid)
            .unwrap();
        ctx.manager.persister.blocking_reads.lock().close();

        assert_eq!(
            ctx.manager
                .validate_or_upgrade_proof(ctx.instant_proof.clone(), 0, &ctx.out_point)
                .await
                .unwrap(),
            ctx.instant_proof
        );
    }

    #[tokio::test]
    async fn should_cancel_a_stalled_host_record_read_before_the_host_returns() {
        #[derive(Clone, Copy)]
        enum Read {
            Proof,
            Chain,
            Upgrade,
            Validate,
        }
        for path in [Read::Proof, Read::Chain, Read::Upgrade, Read::Validate] {
            let (entered, started) = tokio::sync::oneshot::channel();
            let (release, gate) = std::sync::mpsc::channel::<()>();
            let (finished, exited) = tokio::sync::oneshot::channel();
            let waiting_thread = std::thread::current().id();
            let ctx = ctx_with_persister(instant_send_context(), Network::Testnet, None, |_| {
                let store = FakeRecordStore::with_records([]);
                *store.before_read.lock().unwrap() = Some(Box::new(move || {
                    assert_ne!(
                        std::thread::current().id(),
                        waiting_thread,
                        "host read blocked the waiting task"
                    );
                    entered.send(()).unwrap();
                    let _ = gate.recv();
                    let _ = finished.send(());
                }));
                Arc::new(store)
            })
            .await;
            ctx.wallet_manager
                .write()
                .await
                .get_wallet_info_mut(&ctx.wallet_id)
                .unwrap()
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .transactions_mut()
                .remove(&ctx.out_point.txid)
                .unwrap();
            let wait = async {
                match path {
                    Read::Chain => ctx
                        .manager
                        .wait_for_chain_lock(0, &ctx.out_point, None)
                        .await
                        .map(|_| ()),
                    Read::Upgrade => ctx
                        .manager
                        .upgrade_to_chain_lock_proof(&ctx.out_point, None)
                        .await
                        .map(|_| ()),
                    Read::Validate => ctx
                        .manager
                        .validate_or_upgrade_proof(ctx.instant_proof.clone(), 0, &ctx.out_point)
                        .await
                        .map(|proof| assert_eq!(proof, ctx.instant_proof)),
                    Read::Proof => ctx
                        .manager
                        .wait_for_proof(&ctx.out_point, None)
                        .await
                        .map(|_| ()),
                }
            };
            tokio::pin!(wait);
            assert!(futures::poll!(&mut wait).is_pending());
            started.await.unwrap();
            ctx.manager.finality_cancel.cancel();
            let result = futures::poll!(&mut wait);
            drop(release);
            exited.await.unwrap();
            if matches!(path, Read::Validate) {
                assert!(matches!(result, std::task::Poll::Ready(Ok(()))));
            } else {
                assert!(
                    matches!(result, std::task::Poll::Ready(Err(PlatformWalletError::FinalityCancelled(Some(op)))) if op == ctx.out_point)
                );
            }
        }
    }

    /// A Chain proof rejected on the first submit — one loaded from the row,
    /// not built by this attempt — falls back to the record's InstantSend proof.
    #[tokio::test]
    async fn persisted_chain_proof_rejected_on_first_submit_falls_back_to_the_record_instant_proof()
    {
        let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
        let submitted = chain_proof_at(&ctx, 100);
        persist_chain_proof(&ctx, submitted.clone()).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
            .await
            .unwrap();

        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::InstantSendLocked);
        assert!(matches!(row.proof, Some(AssetLockProof::Instant(_))));
    }

    /// With no local finality to fall back on, the row drops to `Broadcast`
    /// with no proof, which is the arm that rebuilds one.
    #[tokio::test]
    async fn persisted_chain_proof_rejected_without_a_local_proof_reverts_to_broadcast() {
        let ctx = ctx(TransactionContext::Mempool, Network::Testnet, None).await;
        let submitted = chain_proof_at(&ctx, 100);
        persist_chain_proof(&ctx, submitted.clone()).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
            .await
            .unwrap();

        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::Broadcast);
        assert!(row.proof.is_none(), "the refused proof must not survive");
    }

    /// When the record supports a different Chain proof, that one replaces the
    /// refused proof and the row stays `ChainLocked`.
    #[tokio::test]
    async fn rejected_chain_proof_is_replaced_by_the_records_chain_proof() {
        let ctx = ctx(
            TransactionContext::InChainLockedBlock(BlockInfo::new(140, BlockHash::all_zeros(), 0)),
            Network::Testnet,
            None,
        )
        .await;
        let submitted = chain_proof_at(&ctx, 100);
        persist_chain_proof(&ctx, submitted.clone()).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
            .await
            .unwrap();

        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// Only a Chain submission rejected for its height is invalidated.
    #[tokio::test]
    async fn invalidation_ignores_instant_submissions_and_other_errors() {
        let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
        let submitted = chain_proof_at(&ctx, 100);
        persist_chain_proof(&ctx, submitted.clone()).await;

        ctx.manager
            .invalidate_rejected_chain_proof(
                &ctx.out_point,
                &ctx.instant_proof.clone(),
                &height_rejection(),
            )
            .await
            .unwrap();
        assert_eq!(tracked_row(&ctx).await.status, AssetLockStatus::ChainLocked);

        ctx.manager
            .invalidate_rejected_chain_proof(
                &ctx.out_point,
                &submitted,
                &invalid_instant_signature(),
            )
            .await
            .unwrap();
        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 100);
    }

    /// A row that has moved off `ChainLocked` is left alone.
    #[tokio::test]
    async fn invalidation_leaves_a_row_that_moved_off_chain_locked() {
        let ctx = ctx(instant_send_context(), Network::Testnet, None).await;
        let submitted = chain_proof_at(&ctx, 100);

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
            .await
            .unwrap();

        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::InstantSendLocked);
        assert!(matches!(row.proof, Some(AssetLockProof::Instant(_))));
    }

    /// The predicate: a Chain submission plus a height rejection, nothing else.
    #[test]
    fn rejected_chain_proof_needs_invalidation_only_for_a_chain_height_rejection() {
        type Manager = AssetLockManager<AlwaysRejectedBroadcaster>;

        let chain = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::new(Txid::from([0x5a; 32]), 0),
        });
        let instant = AssetLockProof::Instant(InstantAssetLockProof::new(
            InstantLock::default(),
            Transaction {
                version: 1,
                lock_time: 0,
                input: vec![TxIn {
                    previous_output: OutPoint::new(Txid::from([0x5a; 32]), 0),
                    ..Default::default()
                }],
                output: Vec::new(),
                special_transaction_payload: None,
            },
            0,
        ));

        assert!(Manager::rejected_chain_proof_needs_invalidation(
            &chain,
            &height_rejection()
        ));
        assert!(!Manager::rejected_chain_proof_needs_invalidation(
            &instant,
            &height_rejection()
        ));
        assert!(!Manager::rejected_chain_proof_needs_invalidation(
            &chain,
            &invalid_instant_signature()
        ));
    }

    /// The IS-timeout fallback persists the proof it rebuilt before deriving
    /// the path, so the resume it runs takes the already-final arm instead of
    /// re-entering the proof wait that just timed out.
    #[tokio::test(start_paused = true)]
    async fn is_timeout_fallback_persists_the_rebuilt_chain_proof_before_deriving_the_path() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::Broadcast,
            None,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_ok_wallet_chain_lock(&ctx, 150).await;

        // A proof wait would burn minutes; this must not.
        let (proof, _path) = tokio::time::timeout(
            Duration::from_secs(30),
            ctx.manager
                .resolve_chain_proof_after_is_timeout(&ctx.out_point, None),
        )
        .await
        .expect("the persisted proof short-circuits the resume's proof wait")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// A resumed row whose record is still in memory but has no height (SPV
    /// never saw its block) completes through the lookup.
    #[tokio::test(start_paused = true)]
    async fn should_complete_a_cleared_row_with_a_heightless_record_through_the_lookup() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row(&locator).await;

        let resolution = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                None,
                &ctx.signer,
                None,
            ),
        )
        .await
        .expect("the lookup settles the resume")
        .expect("resolution");

        let proof = match resolution {
            FundingResolution::Resolved(resolved) => resolved.proof,
            FundingResolution::IsTimeout { .. } => panic!("the lookup places the transaction"),
        };
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// While the wallet's ChainLock is below the looked-up block, the resume's
    /// bounded wait expires into the IS-timeout outcome, and the ChainLock
    /// fallback builds and persists the proof once the ChainLock covers it.
    #[tokio::test(start_paused = true)]
    async fn should_hand_a_cleared_row_to_the_chain_lock_fallback_while_the_chain_lock_is_short() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row(&locator).await;
        set_ok_wallet_chain_lock(&ctx, 130).await;

        let resolution = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                None,
                &ctx.signer,
                None,
            ),
        )
        .await
        .expect("the bounded wait expires")
        .expect("resolution");
        let out_point = match resolution {
            FundingResolution::IsTimeout { out_point } => out_point,
            FundingResolution::Resolved(_) => panic!("the ChainLock does not cover the block"),
        };

        set_ok_wallet_chain_lock(&ctx, 150).await;
        let (proof, _path) = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager
                .resolve_chain_proof_after_is_timeout(&out_point, None),
        )
        .await
        .expect("the ChainLock wait resolves once the ChainLock covers the block")
        .expect("the lookup rebuilds the proof");
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// Remove the funding record from memory; `OkCtx`'s persister keeps none.
    async fn drop_funding_record(ctx: &OkCtx) {
        let mut wm = ctx.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&ctx.wallet_id)
            .expect("wallet must remain registered");
        info.core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .expect("funded fixture has BIP44 account 0")
            .transactions_mut()
            .remove(&ctx.out_point.txid)
            .expect("the fixture holds the funding record");
    }

    /// A `RecoveredFromChain` row whose Chain proof Platform refused for its
    /// height takes the record's different Chain proof and keeps its status.
    #[tokio::test]
    async fn should_replace_a_recovered_rows_rejected_proof_with_the_records_and_keep_its_status() {
        let ctx = ok_ctx(
            TransactionContext::InChainLockedBlock(BlockInfo::new(140, BlockHash::all_zeros(), 0)),
            AssetLockStatus::RecoveredFromChain,
            None,
            None,
        )
        .await;
        let rejected = recovered_chain_proof(&ctx, 100).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
            .await
            .unwrap();

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// Put a Chain proof at `height` on `ctx`'s `RecoveredFromChain` row.
    async fn recovered_chain_proof(ctx: &OkCtx, height: u32) -> AssetLockProof {
        let proof = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: height,
            out_point: ctx.out_point,
        });
        ctx.manager
            .advance_asset_lock_status(
                &ctx.out_point,
                AssetLockStatus::RecoveredFromChain,
                Some(proof.clone()),
            )
            .await
            .expect("advance");
        proof
    }

    /// With no other Chain proof in the record (an InstantSend record, or one
    /// at the refused height), the refused proof is cleared off the
    /// `RecoveredFromChain` row, which keeps its status.
    #[tokio::test]
    async fn should_clear_a_recovered_rows_rejected_proof_when_the_record_offers_no_other() {
        for (context, label) in [
            (instant_send_context(), "InstantSend record"),
            (
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    100,
                    BlockHash::all_zeros(),
                    0,
                )),
                "record at the refused height",
            ),
        ] {
            let ctx = ok_ctx(context, AssetLockStatus::RecoveredFromChain, None, None).await;
            let rejected = recovered_chain_proof(&ctx, 100).await;

            ctx.manager
                .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
                .await
                .unwrap();

            let row = ok_tracked_row(&ctx).await;
            assert_eq!(row.status, AssetLockStatus::RecoveredFromChain, "{label}");
            assert!(
                row.proof.is_none(),
                "{label}: the refused proof must not survive"
            );
        }
    }

    /// A cleared `RecoveredFromChain` row whose record cannot prove it is
    /// rebuilt through the lookup on the next resume and keeps its status.
    #[tokio::test(start_paused = true)]
    async fn should_rebuild_a_recovered_rows_rejected_proof_through_the_lookup() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::RecoveredFromChain,
            None,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_ok_wallet_chain_lock(&ctx, 150).await;
        let rejected = recovered_chain_proof(&ctx, 100).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
            .await
            .unwrap();
        let cleared = ok_tracked_row(&ctx).await;
        assert_eq!(cleared.status, AssetLockStatus::RecoveredFromChain);
        assert!(
            cleared.proof.is_none(),
            "the refused proof must not survive"
        );

        let (proof, _path) = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resume_asset_lock(&ctx.out_point, None),
        )
        .await
        .expect("the lookup settles the resume")
        .expect("the lookup places the transaction");
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// A cleared `RecoveredFromChain` row whose record is InstantSend resumes
    /// with a ChainLock proof only, from the lookup.
    #[tokio::test(start_paused = true)]
    async fn should_resume_a_cleared_recovered_row_with_an_instant_send_record_on_a_chain_proof() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = ok_ctx(
            instant_send_context(),
            AssetLockStatus::RecoveredFromChain,
            None,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_ok_wallet_chain_lock(&ctx, 150).await;
        let rejected = recovered_chain_proof(&ctx, 100).await;
        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
            .await
            .unwrap();
        assert!(ok_tracked_row(&ctx).await.proof.is_none());

        let (proof, _path) = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resume_asset_lock(&ctx.out_point, None),
        )
        .await
        .expect("the lookup settles the resume")
        .expect("the lookup places the transaction");
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// A row whose rejected ChainLock proof the invalidator cleared, with no
    /// funding record anywhere: evicted from memory, and a persister that
    /// keeps none answers `Ok(None)`. The wallet's ChainLock is at 150.
    async fn cleared_row_without_a_record(locator: &Arc<ScriptedLocator>) -> OkCtx {
        let ctx = cleared_row(locator).await;
        drop_funding_record(&ctx).await;
        ctx
    }

    /// A row whose rejected ChainLock proof the invalidator cleared, its
    /// funding record still in memory at `Mempool`. The wallet's ChainLock is
    /// at 150.
    async fn cleared_row(locator: &Arc<ScriptedLocator>) -> OkCtx {
        let rejected = AssetLockProof::Chain(ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::new(Txid::from([0x5a; 32]), 0),
        });
        let ctx = ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::ChainLocked,
            Some(rejected.clone()),
            Some(Arc::clone(locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_ok_wallet_chain_lock(&ctx, 150).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &rejected, &height_rejection())
            .await
            .unwrap();
        let cleared = ok_tracked_row(&ctx).await;
        assert_eq!(cleared.status, AssetLockStatus::Broadcast);
        assert!(cleared.proof.is_none());
        ctx
    }

    /// With no record to resolve from, the existing-lock resume's proof wait
    /// looks the transaction up and builds the proof at the height the lookup
    /// verifies.
    #[tokio::test(start_paused = true)]
    async fn should_rebuild_a_cleared_proof_through_the_lookup_when_no_record_is_kept() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row_without_a_record(&locator).await;

        let resolution = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resolve_funding_with_is_timeout_fallback(
                AssetLockFunding::FromExistingAssetLock {
                    out_point: ctx.out_point,
                    consume_invitation_voucher: false,
                },
                AssetLockFundingType::AssetLockShieldedAddressTopUp,
                0,
                None,
                &ctx.signer,
                None,
            ),
        )
        .await
        .expect("the lookup settles the resume")
        .expect("resolution");

        let proof = match resolution {
            FundingResolution::Resolved(resolved) => resolved.proof,
            FundingResolution::IsTimeout { .. } => panic!("the lookup places the transaction"),
        };
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::ChainLocked);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// The generic resume behind the host's resume and launch catch-up, with
    /// and without a caller bound, completes the same row through the lookup
    /// and attaches the proof to the row.
    #[tokio::test(start_paused = true)]
    async fn should_complete_a_cleared_row_through_the_lookup_on_the_generic_resume() {
        for timeout in [None, Some(Duration::from_secs(300))] {
            let locator = ScriptedLocator::new(vec![mined(140)]);
            let ctx = cleared_row_without_a_record(&locator).await;

            let (proof, _path) = tokio::time::timeout(
                Duration::from_secs(900),
                ctx.manager.resume_asset_lock(&ctx.out_point, timeout),
            )
            .await
            .expect("the lookup settles the resume")
            .expect("the lookup places the transaction");
            assert_eq!(chain_proof_height(proof), 140, "timeout {timeout:?}");

            let row = ok_tracked_row(&ctx).await;
            assert_eq!(row.status, AssetLockStatus::ChainLocked);
            assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
        }
    }

    /// A zero-bound resume is a local probe: its expired wait makes no lookup.
    #[tokio::test(start_paused = true)]
    async fn should_not_look_up_a_cleared_row_on_a_zero_bound_resume() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row_without_a_record(&locator).await;

        let err = ctx
            .manager
            .resume_asset_lock(&ctx.out_point, Some(Duration::ZERO))
            .await
            .expect_err("no record and no lookup support a proof");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert_eq!(locator.calls(), 0);
        assert_eq!(
            ok_tracked_row(&ctx).await.status,
            AssetLockStatus::Broadcast
        );
    }

    /// A fresh lock's proof wait reads the record only: before the record
    /// exists it makes no lookup, though one would place the transaction.
    #[tokio::test(start_paused = true)]
    async fn should_not_look_up_a_lock_whose_proof_wait_is_not_a_resume() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row_without_a_record(&locator).await;

        let err = ctx
            .manager
            .wait_for_proof(&ctx.out_point, Some(Duration::from_secs(300)))
            .await
            .expect_err("no record supports a proof");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert_eq!(locator.calls(), 0);
    }

    /// A proof-less `RecoveredFromChain` row whose record is gone too completes
    /// through the lookup and keeps its status.
    #[tokio::test(start_paused = true)]
    async fn should_complete_a_proofless_recovered_row_without_a_record_through_the_lookup() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = ok_ctx(
            TransactionContext::Mempool,
            AssetLockStatus::RecoveredFromChain,
            None,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_ok_wallet_chain_lock(&ctx, 150).await;
        drop_funding_record(&ctx).await;

        let (proof, _path) = tokio::time::timeout(
            Duration::from_secs(900),
            ctx.manager.resume_asset_lock(&ctx.out_point, None),
        )
        .await
        .expect("the lookup settles the resume")
        .expect("the lookup places the transaction");
        assert_eq!(chain_proof_height(proof), 140);

        let row = ok_tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::RecoveredFromChain);
        assert_eq!(chain_proof_height(row.proof.expect("proof")), 140);
    }

    /// With no record, a placement the SPV headers contradict never becomes a
    /// proof: the wait runs out its bound.
    #[tokio::test(start_paused = true)]
    async fn should_not_build_a_proof_from_a_contradicted_placement_when_no_record_is_kept() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        locator.set_header(140, hash(2));
        let ctx = cleared_row_without_a_record(&locator).await;

        let err = ctx
            .manager
            .wait_for_resumed_proof(&ctx.out_point, Some(Duration::from_secs(90)))
            .await
            .expect_err("the headers hold a different block at the placed height");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert!(locator.calls() >= 1, "the placement was looked up");
    }

    /// With no record, a placement above the wallet's ChainLock keeps the wait
    /// parked; it resolves on a later round once the ChainLock covers the
    /// block, reusing the placement.
    #[tokio::test(start_paused = true)]
    async fn should_build_the_proof_once_the_chain_lock_reaches_a_placement_when_no_record_is_kept()
    {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        let ctx = cleared_row_without_a_record(&locator).await;
        set_ok_wallet_chain_lock(&ctx, 130).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(async move { manager.wait_for_resumed_proof(&out_point, None).await });
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert!(
            !wait.is_finished(),
            "the wallet's ChainLock is below the block"
        );

        set_ok_wallet_chain_lock(&ctx, 150).await;
        let proof = tokio::time::timeout(Duration::from_secs(3600), wait)
            .await
            .expect("resolves on the retry tick once the ChainLock covers the block")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 140);
        assert_eq!(locator.calls(), 1);
    }

    /// `wait_for_proof` refuses a record the SPV headers contradict, exactly
    /// as the ChainLock wait does.
    #[tokio::test(start_paused = true)]
    async fn wait_for_proof_does_not_build_a_chain_proof_from_a_contradicted_record() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        locator.set_header(100, hash(2));
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let err = ctx
            .manager
            .wait_for_proof(&ctx.out_point, Some(Duration::from_secs(90)))
            .await
            .expect_err("the record's block is not the one the headers hold");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
    }

    /// A record matching the SPV header still produces a proof in
    /// `wait_for_proof` — the check refuses contradiction, not the path.
    #[tokio::test(start_paused = true)]
    async fn in_block_record_matching_the_spv_header_still_yields_a_proof_in_wait_for_proof() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(1),
        }]);
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager.wait_for_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
    }

    /// The invalidator's zero-timeout probe goes through the same check, so a
    /// contradicted record cannot supply the replacement proof.
    #[tokio::test]
    async fn invalidation_does_not_replace_a_rejected_proof_from_a_contradicted_record() {
        let locator = ScriptedLocator::new(vec![mined(140)]);
        locator.set_header(140, hash(2));
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(140, hash(1), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;
        let submitted = chain_proof_at(&ctx, 100);
        persist_chain_proof(&ctx, submitted.clone()).await;

        ctx.manager
            .invalidate_rejected_chain_proof(&ctx.out_point, &submitted, &height_rejection())
            .await
            .unwrap();

        let row = tracked_row(&ctx).await;
        assert_eq!(row.status, AssetLockStatus::Broadcast);
        assert!(
            row.proof.is_none(),
            "a contradicted record must not supply a replacement proof"
        );
    }

    /// An unreadable header store is not "no header": the record is not
    /// accepted on the strength of a read that failed.
    #[tokio::test(start_paused = true)]
    async fn unreadable_header_does_not_accept_an_in_block_record() {
        let locator = ScriptedLocator::new(vec![mined(100)]);
        locator.set_header_unreadable(100);
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let err = ctx
            .manager
            .upgrade_to_chain_lock_proof(&ctx.out_point, Some(Duration::from_secs(90)))
            .await
            .expect_err("an unread header establishes nothing");
        assert!(matches!(err, PlatformWalletError::FinalityTimeout(_)));
        assert_eq!(locator.calls(), 0, "the record was pending, not refused");
    }

    /// An unreadable header keeps a cached placement; once the store answers,
    /// the same placement resolves the wait.
    #[tokio::test(start_paused = true)]
    async fn unreadable_header_keeps_the_placement_and_resolves_when_readable() {
        let locator = ScriptedLocator::new(vec![Located::Mined {
            height: 100,
            block_hash: hash(7),
        }]);
        locator.set_header_unreadable(100);
        let ctx = ctx(
            instant_send_context(),
            Network::Testnet,
            Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let manager = Arc::clone(&ctx.manager);
        let out_point = ctx.out_point;
        let wait =
            tokio::spawn(
                async move { manager.upgrade_to_chain_lock_proof(&out_point, None).await },
            );
        tokio::time::sleep(Duration::from_secs(70)).await;
        assert!(!wait.is_finished(), "an unread header resolves nothing");

        locator.set_header(100, hash(7));
        let proof = tokio::time::timeout(Duration::from_secs(600), wait)
            .await
            .expect("the readable header resolves the wait")
            .expect("task")
            .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
        assert_eq!(locator.calls(), 1, "the cached placement was reused");
    }

    /// A host with no SPV header source at all still resolves a covered
    /// `InBlock` record — the compatibility path.
    #[tokio::test(start_paused = true)]
    async fn no_header_source_still_accepts_a_covered_in_block_record() {
        let ctx = ctx(
            TransactionContext::InBlock(BlockInfo::new(100, hash(1), 0)),
            Network::Testnet,
            None,
        )
        .await;
        set_wallet_chain_lock(&ctx, 150).await;

        let proof = tokio::time::timeout(
            Duration::from_secs(1),
            ctx.manager
                .upgrade_to_chain_lock_proof(&ctx.out_point, None),
        )
        .await
        .expect("resolves without waiting")
        .expect("proof");
        assert_eq!(chain_proof_height(proof), 100);
    }

    /// Without `keep-finalized-transactions` (the shipped default) a
    /// chainlock promotion evicts the funding record from memory, and the
    /// persisted copy stays `InBlock` (per-record promotions are not mirrored
    /// to the store). The IS→CL fallback must still build the chain proof at
    /// once from that copy: a stuck lock whose IS proof cannot be submitted
    /// is only consumable this way. With the feature the record stays in
    /// memory and the same proof comes from it, so the test runs in both
    /// configurations.
    mod evicted_record {
        use super::*;
        use crate::wallet::asset_lock::sync::proof::funding_tx_record;
        use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

        #[tokio::test]
        async fn should_build_the_chain_proof_after_a_chain_lock_evicts_the_record() {
            let in_block =
                TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0));
            let ctx = ctx_with_persister(in_block, Network::Testnet, None, |record| {
                Arc::new(FakeRecordStore::with_records([record.clone()]))
            })
            .await;
            {
                let mut wm = ctx.wallet_manager.write().await;
                let info = wm
                    .get_wallet_info_mut(&ctx.wallet_id)
                    .expect("wallet must remain registered");
                info.apply_chain_lock(ChainLock {
                    block_height: 100,
                    block_hash: BlockHash::all_zeros(),
                    signature: BLSSignature::from([0u8; 96]),
                });
                assert_eq!(
                    funding_tx_record(&info.core_wallet.accounts, 0, &ctx.out_point.txid).is_none(),
                    cfg!(not(feature = "keep-finalized-transactions")),
                    "the chainlock promotion evicts the record unless finalized records are kept",
                );
            }

            let proof = tokio::time::timeout(
                Duration::from_secs(5),
                ctx.manager
                    .upgrade_to_chain_lock_proof(&ctx.out_point, None),
            )
            .await
            .expect("resolves without waiting for another chain lock")
            .expect("upgrade");

            assert_eq!(chain_proof_height(proof), 100);
        }

        /// The same eviction with a backend that keeps no transaction records
        /// (`Ok(None)` from the lookup): the mined-height locator places the
        /// transaction, and the proof is built at that height. With
        /// `keep-finalized-transactions` the record is never evicted.
        #[cfg(not(feature = "keep-finalized-transactions"))]
        #[tokio::test]
        async fn should_build_the_chain_proof_from_the_locator_when_no_record_is_kept() {
            let locator = ScriptedLocator::new(vec![mined(100)]);
            let in_block =
                TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0));
            let ctx = ctx_with_persister(
                in_block,
                Network::Testnet,
                Some(Arc::clone(&locator) as Arc<dyn MinedHeightLocator>),
                |_| Arc::new(FakeRecordStore::with_records([])),
            )
            .await;
            {
                let mut wm = ctx.wallet_manager.write().await;
                let info = wm
                    .get_wallet_info_mut(&ctx.wallet_id)
                    .expect("wallet must remain registered");
                info.apply_chain_lock(ChainLock {
                    block_height: 150,
                    block_hash: BlockHash::all_zeros(),
                    signature: BLSSignature::from([0u8; 96]),
                });
                assert!(
                    funding_tx_record(&info.core_wallet.accounts, 0, &ctx.out_point.txid).is_none(),
                    "the chainlock promotion evicts the record"
                );
            }

            // Without a record the proof is passed through, not upgraded.
            assert_eq!(
                ctx.manager
                    .validate_or_upgrade_proof(ctx.instant_proof.clone(), 0, &ctx.out_point)
                    .await
                    .expect("no record is not an error"),
                ctx.instant_proof
            );

            let proof = tokio::time::timeout(
                Duration::from_secs(5),
                ctx.manager
                    .upgrade_to_chain_lock_proof(&ctx.out_point, None),
            )
            .await
            .expect("resolves without waiting for another chain lock")
            .expect("upgrade");

            assert_eq!(chain_proof_height(proof), 100);
            assert_eq!(locator.calls(), 1);
        }
    }
}
