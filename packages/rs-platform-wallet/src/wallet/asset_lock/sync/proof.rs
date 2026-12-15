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

use super::super::funding_account::funding_family;
use super::super::manager::AssetLockManager;
use super::super::tracked::AssetLockStatus;
use super::locate::{chain_proof_height_from_lookup, HeaderLookup, Located};
use super::reconstruction::is_reconstruction_candidate;

/// Least time between two mined-height lookups of the same transaction while a
/// ChainLock-proof wait is parked. Lock events arrive every block and per
/// InstantSend lock; this keeps them from turning into a DAPI request each.
const LOCATE_MIN_INTERVAL: Duration = Duration::from_secs(30);

/// How long a parked ChainLock-proof wait sleeps without a lock event before
/// re-checking, so a DAPI outage or an SPV disconnect that heals is noticed
/// without waiting for the next event.
const LOCATE_RETRY_INTERVAL: Duration = Duration::from_secs(60);

/// How often a resumed proof wait re-reads the wallet between lock events. A
/// ChainLock dash-spv defers until initial sync completes, and a proof
/// reconstruction attaches to the tracked entry, both land without one.
/// Mined-height lookups stay throttled by [`LOCATE_MIN_INTERVAL`].
const RESUMED_RECHECK_INTERVAL: Duration = Duration::from_secs(5);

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

/// [`record_or_persister`], reading a transient backend failure as a miss,
/// for [`AssetLockManager::upgrade_to_chain_lock_proof`]: a miss there leads
/// into the ChainLock wait, which re-reads the record every round, so a busy
/// store is no reason to fail the upgrade. Any other failure is returned.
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
/// every historical lock. A scan can also see just a credit output when
/// another wallet paid for the lock. Check the funding-key accounts last.
pub(in crate::wallet::asset_lock) fn funding_tx_record(
    accounts: &key_wallet::account::ManagedAccountCollection,
    account_index: u32,
    txid: &Txid,
) -> Option<TransactionRecord> {
    let mut record = funding_accounts(accounts, account_index)
        .find_map(|account| account.transactions().get(txid).cloned())
        .or_else(|| {
            accounts.all_accounts().into_iter().find_map(|account| {
                let record = account.transactions().get(txid)?;
                // A mempool-only observation has no proof and must not
                // hide a mined record in the persister.
                if !is_reconstruction_candidate(record) || record.txid != *txid {
                    return None;
                }
                match &record.context {
                    TransactionContext::Mempool => None,
                    TransactionContext::InstantSend(lock) if lock.txid != *txid => None,
                    _ => Some(record.clone()),
                }
            })
        })?;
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
        || accounts.all_accounts().into_iter().any(|account| {
            account.transaction_is_finalized(txid)
                && funding_family(&account.managed_account_type().to_account_type()).is_some()
        })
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

        let record =
            record_or_persister(in_memory, &self.persister, &out_point.txid).map_err(|e| {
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
            if let Some(h) = self.tracked_chain_proof_height(out_point).await {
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
            // Any record path goes through the one eligibility check, so a
            // record the SPV headers contradict is refused here exactly as it
            // is in `wait_for_proof`.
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
                    tokio::select! {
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
    /// zero bound makes none. A proof attached to the tracked lock meanwhile
    /// is returned, and the wallet is re-read every [`RESUMED_RECHECK_INTERVAL`]
    /// without waiting for a lock event, and once more at the deadline.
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
        let mut deadline_reread = false;

        // Read account_index and transaction from the tracked lock.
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
            let (in_memory, tracked_proof) = {
                let wm = self.wallet_manager.read().await;
                let info = wm.get_wallet_info(&self.wallet_id);
                (
                    info.and_then(|info| {
                        funding_tx_record(
                            &info.core_wallet.accounts,
                            account_index,
                            &out_point.txid,
                        )
                    }),
                    info.and_then(|info| info.tracked_asset_locks.get(out_point))
                        .and_then(|lock| lock.proof.clone()),
                )
            };
            // A resumed lock's record can be evicted by the ChainLock whose
            // proof reconstruction then attaches to the tracked entry.
            if lookup == MinedHeightLookup::WhenRecordCannotProve {
                if let Some(proof) = tracked_proof {
                    return Ok(proof);
                }
            }
            let record = record_or_persister_for_poll(
                in_memory,
                &self.persister,
                &out_point.txid,
                &mut read_state,
            );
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

            // A resumed lock whose record is gone (evicted after its
            // promotion, or never kept by the persister), has no height, or
            // is contradicted by the SPV headers: the mined-height lookup can
            // still place it, within this wait's deadline.
            let resumed = lookup == MinedHeightLookup::WhenRecordCannotProve;
            let look_up = resumed && record_cannot_prove && !deadline_reread;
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

            // Wait for a lock event notification, a resumed wait's recheck
            // tick, or the deadline when one is configured. The `notified`
            // future is the one we armed above, so any IS/CL event since then
            // is already buffered into it.
            let retry_tick = tokio::time::sleep(RESUMED_RECHECK_INTERVAL);
            match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(tokio::time::Instant::now());
                    if !remaining.is_zero() {
                        tokio::select! {
                            _ = &mut notified => continue,
                            _ = retry_tick, if resumed => continue,
                            _ = tokio::time::sleep(remaining) => {}
                        }
                    }
                    // What landed since the last recheck without a lock event
                    // still counts; the re-read makes no lookup.
                    if resumed && !deadline_reread {
                        deadline_reread = true;
                        continue;
                    }
                    return Err(PlatformWalletError::FinalityTimeout(*out_point));
                }
                // No deadline: wait indefinitely for the next lock event.
                None => {
                    tokio::select! {
                        _ = &mut notified => {}
                        _ = retry_tick, if resumed => {}
                    }
                    continue;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// The ChainLock-proof wait against funding records it cannot read a
/// chain-locked height from, with a scripted mined-height locator.
#[cfg(test)]
mod chain_lock_wait_tests;
