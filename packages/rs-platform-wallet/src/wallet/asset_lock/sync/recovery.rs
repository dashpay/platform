//! Crash recovery and resume for asset locks.

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashcore::Address as DashAddress;
use dashcore::{OutPoint, Txid};
use dpp::prelude::CoreBlockHeight;
use key_wallet::bip32::{ChildIndex, DerivationPath};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::super::orchestration::verified_network_version;
use crate::changeset::changeset::AssetLockChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::wallet::{asset_lock::shielded_fee::shield_from_asset_lock_num_actions, PlatformWallet};

use super::super::input_cap_violation;
use super::super::manager::AssetLockManager;
use super::super::orchestration::UNCONFIRMED_BROADCAST_PROOF_TIMEOUT;
use super::super::tracked::{AssetLockStatus, TrackedAssetLock};
use super::tracking::{ResumeAuthorization, TrackedResumeMetadata};

/// How a host reports the failure of one [`AssetLockManager::catch_up_asset_lock`]
/// when it runs a pass of them (one per stuck lock) and has a single place
/// to show an error.
///
/// The host shows the first [`Self::AtOnce`] failure when it arrives. If the
/// pass ends with none shown, it shows one held-back failure: the lowest in
/// this order, the earliest of them on a tie. The order is decided here, from
/// the wallet's own error, so every host reports the same lock for the same
/// pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssetLockCatchUpReport {
    /// Nothing to show. The lock stays tracked and the next pass resumes it.
    NotReported,
    /// Shown as soon as it arrives: a sibling catch-up can sit in its proof
    /// wait for minutes, and the host must not wait for that to learn why
    /// this lock is stuck.
    AtOnce,
    /// Held back to the end of the pass: it returns at once on every pass,
    /// and shown first it would take the place of an [`Self::AtOnce`] one.
    AfterPass,
    /// Held back behind [`Self::AfterPass`]. Also what a binding reports for
    /// a failure of its own that no wallet error stands behind (a handle
    /// that is no longer valid, a worker it could not start).
    AfterPassLast,
}

impl AssetLockCatchUpReport {
    /// The report class of `error`, the failure of one catch-up.
    pub fn of_failure(error: &PlatformWalletError) -> Self {
        // Read through the payment-class wrapper, as the resume's own
        // readers do.
        match error.dispatched_source() {
            // A double-spend verdict: the reason the lock is stuck.
            PlatformWalletError::AssetLockInputConflict { .. }
            | PlatformWalletError::AssetLockInputContested { .. } => Self::AtOnce,
            // The lock is over the input cap and is never re-sent: the row
            // will not complete, and this is how the host learns it.
            PlatformWalletError::AssetLockTooManyInputs { .. } => Self::AfterPass,
            // The lock could not be sent again, or was sent with no answer
            // (no peers after the readiness wait, a re-broadcast refused
            // before dispatch); an earlier attempt may be on the network.
            PlatformWalletError::TransactionBroadcastUnconfirmed(..) => Self::AfterPassLast,
            // The ordinary end of a catch-up: the proof wait reached its
            // deadline (`FinalityTimeout`: SPV has not reached the funding
            // block, the chain lock has not fired). Every other failure is
            // left unreported too, as it was before this classification
            // existed. They are listed, not matched by `_`, so that a new
            // variant does not compile until its report class is chosen
            // here.
            PlatformWalletError::DocumentEraseBusy
            | PlatformWalletError::WalletCreation(..)
            | PlatformWalletError::PersisterLoad(..)
            | PlatformWalletError::PersisterStore(..)
            | PlatformWalletError::PersisterFlush(..)
            | PlatformWalletError::PersisterRestore(..)
            | PlatformWalletError::WalletNotFound(..)
            | PlatformWalletError::AccountNotFound(..)
            | PlatformWalletError::WalletRemovedBeforeSend(..)
            | PlatformWalletError::PreparedPaymentAddressTaken(..)
            | PlatformWalletError::WalletAlreadyExists(..)
            | PlatformWalletError::IdentityAlreadyExists(..)
            | PlatformWalletError::IdentityNotFound(..)
            | PlatformWalletError::IdentityBalanceUnavailable(..)
            | PlatformWalletError::NoPrimaryIdentity
            | PlatformWalletError::InvalidIdentityData(..)
            | PlatformWalletError::NoUsableSigningKey { .. }
            | PlatformWalletError::InvitationNetworkMismatch { .. }
            | PlatformWalletError::InvitationClaimedByThisWallet { .. }
            | PlatformWalletError::InvitationAlreadyClaimed { .. }
            | PlatformWalletError::InvitationKeysAlreadyRegistered { .. }
            | PlatformWalletError::InvitationNotReady(..)
            | PlatformWalletError::Persistence(..)
            | PlatformWalletError::ContactRequestNotFound(..)
            | PlatformWalletError::IdentityIndexNotSet(..)
            | PlatformWalletError::IdentityDiscoveryIncomplete { .. }
            | PlatformWalletError::DashpayReceivingAccountAlreadyExists { .. }
            | PlatformWalletError::DashpayExternalAccountAlreadyExists { .. }
            | PlatformWalletError::DashpayAccountBuild { .. }
            | PlatformWalletError::AssetLockTransaction(..)
            | PlatformWalletError::TransactionBroadcast(..)
            | PlatformWalletError::StaleReservation
            | PlatformWalletError::TransactionBuild(..)
            | PlatformWalletError::InputMidBroadcast { .. }
            | PlatformWalletError::MessageSigningAddressInvalid { .. }
            | PlatformWalletError::MessageSigningMessageInvalid { .. }
            | PlatformWalletError::MessageSigningKeyUnavailable { .. }
            | PlatformWalletError::MessageSigningFailed { .. }
            | PlatformWalletError::CoreInsufficientFunds { .. }
            | PlatformWalletError::CorePooledInsufficientFunds { .. }
            | PlatformWalletError::CoreFundsAwaitingFinality { .. }
            | PlatformWalletError::NoSpendableInputs { .. }
            | PlatformWalletError::AssetLockProofWait(..)
            | PlatformWalletError::AssetLockNotTracked(..)
            | PlatformWalletError::AssetLockAlreadyConsumed(..)
            | PlatformWalletError::AssetLockFundingMismatch { .. }
            | PlatformWalletError::AssetLockInsufficientFunds { .. }
            | PlatformWalletError::AssetLockFeeAboveCeiling { .. }
            | PlatformWalletError::AssetLockFundsAwaitingFinality { .. }
            | PlatformWalletError::AssetLockRecipientMismatch { .. }
            | PlatformWalletError::AssetLockAbandonedBeforeSend { .. }
            | PlatformWalletError::AssetLockIdentityRecipientMismatch { .. }
            | PlatformWalletError::AssetLockRecipientUnknown(..)
            | PlatformWalletError::AssetLockConsumptionUnknown(..)
            | PlatformWalletError::AssetLockIdentityNotLoaded { .. }
            | PlatformWalletError::PaymentAlreadyDispatched { .. }
            | PlatformWalletError::RefusedBeforeDispatch { .. }
            | PlatformWalletError::Sdk(..)
            | PlatformWalletError::IdentityLookupFailed { .. }
            | PlatformWalletError::PrivateContactRequestNeedsPrivateReply(..)
            | PlatformWalletError::PrivateContactRequestPending(..)
            | PlatformWalletError::PublicContactRequestUnconfirmed(..)
            | PlatformWalletError::PrivateContactStoreNotRead(..)
            | PlatformWalletError::PrivateContactPaymentsNotRestored
            | PlatformWalletError::PrivateContactRecoveryUnsupported
            | PlatformWalletError::DpnsNameNotFound { .. }
            | PlatformWalletError::DecisionProposalNotFound { .. }
            | PlatformWalletError::ContractNotFound { .. }
            | PlatformWalletError::DocumentNotFound { .. }
            | PlatformWalletError::DocumentNotForSale { .. }
            | PlatformWalletError::DocumentPriceChanged { .. }
            | PlatformWalletError::InsufficientIdentityCredits { .. }
            | PlatformWalletError::ContestedNameNotTradable { .. }
            | PlatformWalletError::AddressNonceMismatch { .. }
            | PlatformWalletError::AddressSync(..)
            | PlatformWalletError::AddressOperation(..)
            | PlatformWalletError::BalanceHistoryInconsistentHeights { .. }
            | PlatformWalletError::InvalidParameter(..)
            | PlatformWalletError::MasternodeListUnavailable
            | PlatformWalletError::OnlyOutputAddressesFunded { .. }
            | PlatformWalletError::OnlyDustInputs { .. }
            | PlatformWalletError::ChangeBelowMinimumOutput { .. }
            | PlatformWalletError::InputSumOverflow
            | PlatformWalletError::WithdrawalAmountOutOfRange { .. }
            | PlatformWalletError::AddressNotFound(..)
            | PlatformWalletError::KeyDerivation(..)
            | PlatformWalletError::WalletLocked
            | PlatformWalletError::SeedMismatch { .. }
            | PlatformWalletError::SeedBindingUnanswered { .. }
            | PlatformWalletError::ContactSyncUnreachable { .. }
            | PlatformWalletError::SpvAlreadyRunning
            | PlatformWalletError::NoWalletsConfigured
            | PlatformWalletError::SpvError(..)
            | PlatformWalletError::QuorumNotVerified { .. }
            | PlatformWalletError::SpvProcessRestartRequired(..)
            | PlatformWalletError::TokenError(..)
            | PlatformWalletError::TokenOperationFailed { .. }
            | PlatformWalletError::FinalityTimeout(..)
            | PlatformWalletError::AssetLockExpired(..)
            | PlatformWalletError::AssetLockNotChainLocked { .. }
            | PlatformWalletError::ShieldedNoUnspentNotes
            | PlatformWalletError::ShieldedInsufficientBalance { .. }
            | PlatformWalletError::ShieldedPlanChanged { .. }
            | PlatformWalletError::ShieldedSpendTooManyNotes { .. }
            | PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { .. }
            | PlatformWalletError::NetworkProtocolVersionUnsupported { .. }
            | PlatformWalletError::IdentityKeysNeedNewerSdkVersion { .. }
            | PlatformWalletError::NewIdentityClassicalDashPayKeys { .. }
            | PlatformWalletError::IdentityFundingBelowMinimum { .. }
            | PlatformWalletError::WalletRemovedBeforeKeysStored(..)
            | PlatformWalletError::P2pqkhAddressStorageUnsupported
            | PlatformWalletError::PendingOperationStore(..)
            | PlatformWalletError::PlatformShieldCapacityExceeded { .. }
            | PlatformWalletError::ShieldedBuildError(..)
            | PlatformWalletError::ShieldedBroadcastFailed(..)
            | PlatformWalletError::ShieldedBroadcastMaybeDelivered(..)
            | PlatformWalletError::ShieldedBroadcastUnconfirmed { .. }
            | PlatformWalletError::ShieldedIdentityCreateInputsConsumed { .. }
            | PlatformWalletError::ShieldedIdentityDebitPending { .. }
            | PlatformWalletError::ShieldedTipPending
            | PlatformWalletError::ShieldedBalanceBusy
            | PlatformWalletError::PlatformAddressStateBusy
            | PlatformWalletError::ShieldedTipRecipientMismatch { .. }
            | PlatformWalletError::ShieldedRecoveryCorrupted { .. }
            | PlatformWalletError::ShieldedRecoveryKeysRequired { .. }
            | PlatformWalletError::ShieldedSpendUnconfirmed { .. }
            | PlatformWalletError::ShieldedSpendNotExecuted { .. }
            | PlatformWalletError::MasternodeWithdrawalUnconfirmed { .. }
            | PlatformWalletError::ShieldedSyncFailed(..)
            | PlatformWalletError::ShutdownIncomplete(..)
            | PlatformWalletError::ShieldedTreeUpdateFailed(..)
            | PlatformWalletError::ShieldedStoreError(..)
            | PlatformWalletError::ShieldedMerkleWitnessUnavailable(..)
            | PlatformWalletError::ShieldedNoRecordedAnchor(..)
            | PlatformWalletError::ShieldedKeyDerivation(..)
            | PlatformWalletError::ShieldedNotBound
            | PlatformWalletError::PendingBatchStoreUnavailable
            | PlatformWalletError::ShieldedTooManyNotes { .. }
            | PlatformWalletError::ShieldedProtocolVersionMismatch { .. }
            | PlatformWalletError::TokenShieldedPoolDisabled { .. }
            | PlatformWalletError::TokenConfigurationUnavailable { .. }
            | PlatformWalletError::TokenMintToPoolNotPermitted { .. }
            | PlatformWalletError::TokenBurnFromPoolNotPermitted { .. }
            | PlatformWalletError::TokenShieldedInsufficientBalance { .. }
            | PlatformWalletError::TokenShieldedPoolSpendPending { .. }
            | PlatformWalletError::ShieldedOperationInProgress
            | PlatformWalletError::MasternodeVotingKeyNotInWallet { .. }
            | PlatformWalletError::KeyExchangeNoShieldedFunds { .. }
            | PlatformWalletError::KeyExchangeSigningKeyMissing { .. }
            | PlatformWalletError::KeyExchangeRecipientKeyMissing { .. }
            | PlatformWalletError::KeyExchangeRecipientNotFound { .. }
            | PlatformWalletError::KeyExchangeRecipientKeysUnsettled { .. }
            | PlatformWalletError::KeyExchangeProofStale { .. }
            | PlatformWalletError::KeyExchangeSameIdentity
            | PlatformWalletError::KeyExchangePending { .. }
            | PlatformWalletError::KeyExchangeAlreadyEstablished { .. }
            | PlatformWalletError::KeyExchangeScanBehind { .. }
            | PlatformWalletError::KeyExchangeSigningKeyNotHeld { .. }
            | PlatformWalletError::KeyExchangeShieldedBalanceNotKnown { .. }
            | PlatformWalletError::KeyExchangeKeyNoLongerInForce { .. }
            | PlatformWalletError::KeyExchangeNotSealed(..)
            | PlatformWalletError::IdentityUpdateKeysAlreadyHeld { .. }
            | PlatformWalletError::KeyExchangeSecretNotReopened { .. }
            | PlatformWalletError::KeyExchangeSecretNotYetReopened { .. }
            | PlatformWalletError::KeyExchangeNotKept { .. } => Self::NotReported,
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    /// Blocking version of [`recover_asset_lock`](Self::recover_asset_lock).
    ///
    /// Uses `tokio::sync::RwLock::blocking_write` / `blocking_read` — must NOT
    /// be called from within a tokio async context.
    #[allow(clippy::too_many_arguments)]
    pub fn recover_asset_lock_blocking(
        &self,
        tx: dashcore::Transaction,
        amount: u64,
        account_index: u32,
        funding_type: AssetLockFundingType,
        identity_index: u32,
        out_point: OutPoint,
        proof: Option<dpp::prelude::AssetLockProof>,
    ) {
        let in_memory_record = {
            let mut wm = self.wallet_manager.blocking_write();
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            // Only fetch the in-memory record when we actually need
            // it (no proof was provided). Otherwise the proof we
            // already have determines the status without a lookup.
            if proof.is_none() {
                super::proof::funding_tx_record(
                    &info.core_wallet.accounts,
                    account_index,
                    &out_point.txid,
                )
            } else {
                None
            }
        };

        let (status, proof) = match proof {
            Some(ref p) => {
                let status = match p {
                    dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                    dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
                };
                (status, proof)
            }
            None => self.resolve_status_with_in_memory(in_memory_record, account_index, &out_point),
        };

        let cs = {
            let mut wm = self.wallet_manager.blocking_write();
            let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
                return;
            };
            if info.tracked_asset_locks.contains_key(&out_point) {
                return;
            }
            let lock = TrackedAssetLock {
                operation_id: None,
                shielded_recipient: None,
                identity_recipient: None,
                minimum_recipient_credits: None,
                out_point,
                transaction: tx,
                account_index,
                funding_type,
                identity_index,
                amount,
                status,
                proof,
            };
            let mut cs = AssetLockChangeSet::default();
            cs.asset_locks.insert(out_point, (&lock).into());
            info.tracked_asset_locks.insert(out_point, lock);
            cs
        };
        self.queue_asset_lock_changeset(cs);
    }

    fn resolve_status_with_in_memory(
        &self,
        in_memory: Option<key_wallet::managed_account::transaction_record::TransactionRecord>,
        account_index: u32,
        out_point: &OutPoint,
    ) -> (AssetLockStatus, Option<dpp::prelude::AssetLockProof>) {
        use super::proof::record_or_persister;

        let record = match record_or_persister(in_memory, &self.persister, &out_point.txid) {
            Ok(opt) => opt,
            Err(e) => {
                tracing::error!(
                    txid = %out_point.txid,
                    account_index,
                    error = %e,
                    "Persister fallback failed during asset-lock status \
                     recovery; classifying as Broadcast (resume will \
                     re-derive the proof via SPV)"
                );
                None
            }
        };

        match record {
            Some(record) => match &record.context {
                TransactionContext::InChainLockedBlock(_) => {
                    if let Some(height) = record.height() {
                        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
                        let proof = dpp::prelude::AssetLockProof::Chain(ChainAssetLockProof {
                            core_chain_locked_height: height,
                            out_point: *out_point,
                        });
                        (AssetLockStatus::ChainLocked, Some(proof))
                    } else {
                        (AssetLockStatus::ChainLocked, None)
                    }
                }
                TransactionContext::InstantSend(_) => (AssetLockStatus::InstantSendLocked, None),
                _ => (AssetLockStatus::Broadcast, None),
            },
            None => (AssetLockStatus::Broadcast, None),
        }
    }
}

const BROADCAST_TRANSPORT_READY_WAIT: Duration = Duration::from_secs(15);

const DEFERRED_RESUME_TRANSPORT_WAIT: Duration = Duration::from_secs(10 * 60);

/// Who takes a resume's proof.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResumeFor {
    /// A caller that goes on to spend the lock: its status write wins.
    Spend,
    /// An automatic catch-up or retry, whose proof nobody spends: a
    /// `RecoveredFromChain` classification made while it waited stays.
    Refresh,
}

/// RAII membership in the manager's deferred-resume set: dropped on every
/// exit of the retry task — completion, expiry, or the runtime tearing the
/// task down — so an outpoint can be deferred again afterwards.
struct DeferredResumeMembership {
    deferred: Arc<Mutex<BTreeSet<OutPoint>>>,
    out_point: OutPoint,
}

impl Drop for DeferredResumeMembership {
    fn drop(&mut self) {
        self.deferred
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.out_point);
    }
}

fn first_confirmed_input_conflict(
    info: &PlatformWalletInfo,
    lock: &TrackedAssetLock,
) -> Option<(OutPoint, Txid, Option<CoreBlockHeight>)> {
    let lock_txid = lock.transaction.txid();
    let lock_inputs: BTreeSet<OutPoint> = lock
        .transaction
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();

    let history = info.core_wallet.transaction_history();

    if let Some(hit) = history
        .iter()
        .filter(|record| record.txid != lock_txid && record.is_confirmed())
        .find_map(|record| {
            let conflicting_input = record
                .transaction
                .input
                .iter()
                .map(|input| input.previous_output)
                .find(|outpoint| lock_inputs.contains(outpoint))?;
            Some((conflicting_input, record.txid, record.height()))
        })
    {
        let (input, spender, height) = hit;
        if let (Some(h), Ok(mut cache)) = (height, info.observed_input_conflicts.lock()) {
            cache.insert(
                input,
                crate::wallet::platform_wallet::ObservedInputConflict { spender, height: h },
            );
        }
        return Some((input, spender, height));
    }

    let Ok(mut cache) = info.observed_input_conflicts.lock() else {
        return None;
    };
    for input in &lock_inputs {
        let Some(observed) = cache.get(input).copied() else {
            continue;
        };
        // Same invariant as the live scan's `record.txid != lock_txid`:
        // a lock's own spend of its input is not a conflict with itself,
        // full stop. Two tracked locks sharing an input can cross-remember
        // each other, and after the winner's record is promotion-evicted a
        // resume of the WINNER must not read the memory as evidence
        // against it.
        if observed.spender == lock_txid {
            continue;
        }
        if let Some(record) = history
            .iter()
            .find(|record| record.txid == observed.spender)
        {
            if !record.is_confirmed() {
                cache.remove(input);
            }
            continue;
        }
        return Some((*input, observed.spender, Some(observed.height)));
    }
    None
}

fn conflict_capped_proof_wait(timeout: Option<Duration>) -> Option<Duration> {
    Some(
        timeout.map_or(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, |caller| {
            caller.min(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT)
        }),
    )
}

pub(crate) fn seed_observed_input_conflicts(info: &PlatformWalletInfo) {
    let Ok(mut cache) = info.observed_input_conflicts.lock() else {
        return;
    };
    let history = info.core_wallet.transaction_history();
    for lock in info.tracked_asset_locks.values() {
        if !matches!(
            lock.status,
            AssetLockStatus::Built | AssetLockStatus::Broadcast
        ) {
            continue;
        }
        let lock_txid = lock.transaction.txid();
        for input in lock.transaction.input.iter().map(|i| i.previous_output) {
            let Some(record) = history.iter().find(|record| {
                record.txid != lock_txid
                    && record.is_confirmed()
                    && record
                        .transaction
                        .input
                        .iter()
                        .any(|i| i.previous_output == input)
            }) else {
                continue;
            };
            let Some(height) = record.height() else {
                continue;
            };
            cache.insert(
                input,
                crate::wallet::platform_wallet::ObservedInputConflict {
                    spender: record.txid,
                    height,
                },
            );
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    async fn await_broadcast_ready(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        missed: &AtomicBool,
    ) -> Option<Duration> {
        let budget = timeout.map_or(BROADCAST_TRANSPORT_READY_WAIT, |t| {
            t.min(BROADCAST_TRANSPORT_READY_WAIT)
        });
        let started = tokio::time::Instant::now();
        if !self.broadcaster.wait_until_ready(budget).await {
            missed.store(true, Ordering::Relaxed);
            tracing::warn!(
                outpoint = %out_point,
                ?budget,
                "resume_asset_lock: broadcast transport still not ready; \
                 attempting the broadcast anyway"
            );
        }
        let waited = started.elapsed();
        tracing::debug!(
            outpoint = %out_point,
            ?waited,
            "resume_asset_lock: broadcast transport wait finished"
        );
        timeout.map(|t| t.saturating_sub(waited))
    }

    pub(crate) async fn status_needing_a_send(
        &self,
        out_point: &OutPoint,
    ) -> Option<AssetLockStatus> {
        self.row_needing_a_send(out_point)
            .await
            .map(|row| row.status)
    }

    /// The row `out_point` would be deferred from: its current metadata
    /// when its status is one of the two that still need a send, `None` for
    /// a row that is settled, consumed or gone.
    async fn row_needing_a_send(&self, out_point: &OutPoint) -> Option<TrackedResumeMetadata> {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| info.tracked_asset_locks.get(out_point))
            .map(TrackedResumeMetadata::of)
            .filter(|row| {
                matches!(
                    row.status,
                    AssetLockStatus::Built | AssetLockStatus::Broadcast
                )
            })
    }

    fn resume_when_transport_ready(
        &self,
        out_point: OutPoint,
        deferred_from: TrackedResumeMetadata,
        timeout: Option<Duration>,
    ) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                outpoint = %out_point,
                "resume_asset_lock: transport not ready and no runtime to \
                 defer the retry onto; leaving the lock for the next catch-up"
            );
            return;
        };
        {
            let mut deferred = self
                .deferred_resumes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !deferred.insert(out_point) {
                tracing::debug!(
                    outpoint = %out_point,
                    "resume_asset_lock: a readiness-deferred retry is already \
                     waiting for this lock"
                );
                return;
            }
        }
        tracing::info!(
            outpoint = %out_point,
            ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
            "resume_asset_lock: transport not ready within the bounded wait; \
             deferring a retry until it comes up"
        );
        let manager = self.shared_handle();
        runtime.spawn(async move {
            let _membership = DeferredResumeMembership {
                deferred: Arc::clone(&manager.deferred_resumes),
                out_point,
            };
            if !manager
                .broadcaster
                .wait_until_ready(DEFERRED_RESUME_TRANSPORT_WAIT)
                .await
            {
                tracing::warn!(
                    outpoint = %out_point,
                    ceiling = ?DEFERRED_RESUME_TRANSPORT_WAIT,
                    "deferred resume: transport never came up; leaving the \
                     lock tracked for the next catch-up"
                );
                return;
            }
            let current = manager.row_needing_a_send(&out_point).await;
            let unchanged = current.as_ref().is_some_and(|row| {
                row.status == deferred_from.status && row.same_lock_as(&deferred_from)
            });
            if !unchanged {
                tracing::info!(
                    outpoint = %out_point,
                    deferred_status = ?deferred_from.status,
                    current_status = ?current.as_ref().map(|row| &row.status),
                    "deferred resume: the row moved on since the deferral; \
                     standing down"
                );
                return;
            }
            // Re-checked under the retry's own claim: the row can still be
            // replaced, or moved on by another resume, between the read above
            // and the dispatch.
            let same_lock = |row: &TrackedResumeMetadata| {
                if row.status == deferred_from.status && row.same_lock_as(&deferred_from) {
                    Ok(())
                } else {
                    Err(PlatformWalletError::AssetLockProofWait(format!(
                        "asset lock {out_point} was replaced or moved on since its resume was \
                         deferred"
                    )))
                }
            };
            match manager
                .resume_asset_lock_attempt(&out_point, timeout, &same_lock)
                .await
            {
                Ok(_) => tracing::info!(
                    outpoint = %out_point,
                    "deferred resume: completed once the transport came up"
                ),
                Err(error) => tracing::warn!(
                    outpoint = %out_point,
                    %error,
                    "deferred resume: the retry did not settle the lock; it \
                     stays tracked and resumable"
                ),
            }
        });
    }

    async fn input_conflict_verdict(&self, out_point: &OutPoint) -> Option<PlatformWalletError> {
        if self
            .wait_for_proof(out_point, Some(Duration::ZERO))
            .await
            .is_ok()
        {
            tracing::info!(
                outpoint = %out_point,
                "resume_asset_lock: local finality is present before the input \
                 conflict verdict — the conflict is not the explanation and no \
                 contested verdict is reported"
            );
            return None;
        }

        let wm = self.wallet_manager.read().await;
        let info = wm.get_wallet_info(&self.wallet_id)?;
        let lock = info.tracked_asset_locks.get(out_point)?;
        {
            use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
            let wallet_chain_lock_height = info
                .core_wallet
                .metadata
                .last_applied_chain_lock
                .as_ref()
                .map(|chain_lock| chain_lock.block_height);
            let networks_match = info.network() == self.sdk.network;
            let record_is_final = super::proof::funding_tx_record(
                &info.core_wallet.accounts,
                lock.account_index,
                &out_point.txid,
            )
            .is_some_and(|record| {
                super::proof::record_holds_local_finality(
                    &record,
                    wallet_chain_lock_height,
                    networks_match,
                )
            });
            if record_is_final
                || super::proof::funding_tx_is_finalized(
                    &info.core_wallet.accounts,
                    lock.account_index,
                    &out_point.txid,
                )
            {
                tracing::info!(
                    outpoint = %out_point,
                    "resume_asset_lock: the funding transaction reached finality \
                     while the input conflict verdict was being read — the \
                     conflict is not the explanation and no contested verdict \
                     is reported"
                );
                return None;
            }
        }
        if lock.proof.is_some()
            || !matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
        {
            tracing::info!(
                outpoint = %out_point,
                status = ?lock.status,
                has_proof = lock.proof.is_some(),
                "resume_asset_lock: the tracked lock was settled before the input \
                 conflict verdict — no contested verdict is reported"
            );
            return None;
        }
        let (input, spent_by, height) = first_confirmed_input_conflict(info, lock)?;
        tracing::warn!(
            outpoint = %out_point,
            %input,
            %spent_by,
            ?height,
            "resume_asset_lock: the input conflict is still standing on the \
             verdict's fresh read; reporting it as the provisional verdict"
        );
        Some(PlatformWalletError::AssetLockInputContested {
            out_point: *out_point,
            input,
            spent_by,
            height,
        })
    }

    /// Resume a tracked lock and return the proof and one-time credit-output path. Use the same
    /// signer that built the lock to consume it on Platform.
    ///
    /// An existing proof completes locally, upgrading stale InstantSend material to a ChainLock
    /// proof when necessary. Finalized or recovered rows never rebroadcast. For `Built` and
    /// `Broadcast`, probe for local finality before waiting for transport; a proof may have arrived
    /// without a waiter. If admitted, make one send attempt even if readiness timed out. A `Built`
    /// row advances to `Broadcast` unless definitely rejected before dispatch. If readiness was
    /// missed and a send is still needed, defer a retry until transport starts. Refusal at the
    /// lifecycle gate schedules no retry, even if removal is later cancelled.
    ///
    /// A proof-less `InstantSendLocked` observation waits for evidence without rebroadcasting.
    /// `timeout` bounds proof acquisition, including that wait and the fallback for a recovered
    /// row missing its proof. `None` selects `UNCONFIRMED_BROADCAST_PROOF_TIMEOUT`, **not** an
    /// infinite wait: even an accepted send can lose to a competing spend. Expiry on `Built` or
    /// `Broadcast` reports [`PlatformWalletError::TransactionBroadcastUnconfirmed`] and preserves
    /// the row for a later proof.
    ///
    /// An apparent input conflict can shorten the wait, never veto the attempt. Restored records
    /// can predate an offline reorg and do not prove finalized ancestry. Recheck before reporting a
    /// provisional conflict; a recoverable proof wins, and finality without a proof suppresses the
    /// conflict but leaves submission unconfirmed. If a `Broadcast` retry missed readiness and
    /// failed before dispatch, a rechecked conflict can return immediately. A clean check does not
    /// prove the lock is live. This method never returns a terminal `AssetLockInputConflict` or
    /// discards a contested lock.
    ///
    /// Errors leaving a tracked, unconsumed lock report
    /// [`PaymentDelivery::LockHeld`](crate::PaymentDelivery::LockHeld) via
    /// [`PlatformWalletError::PaymentAlreadyDispatched`]. Inspect
    /// [`PlatformWalletError::dispatched_source`] for the underlying diagnostic. Unknown and
    /// already consumed locks retain their own error classification.
    pub async fn resume_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        self.resume_authorized_asset_lock(out_point, timeout, &|_| Ok(()))
            .await
    }

    /// [`Self::resume_asset_lock`] for a lock `authorize` must approve, run
    /// on the tracked row under the wallet read guard the resume claims its
    /// dispatch window under ([`Self::claim_resume_dispatch`]).
    ///
    /// Authorization read before the resume, a separate guard, could approve
    /// a row that rejection cleanup then removed and another build recreated
    /// at the same outpoint, paying another recipient: deterministic signing
    /// over the same inputs and key gives the same transaction. Under the
    /// claim's guard the row approved is the one kept for the resume.
    pub(crate) async fn resume_authorized_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        authorize: &ResumeAuthorization<'_>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        self.resume_authorized_asset_lock_for(out_point, timeout, authorize, ResumeFor::Spend)
            .await
    }

    /// [`Self::resume_authorized_asset_lock`] for `resume_for`.
    async fn resume_authorized_asset_lock_for(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        authorize: &ResumeAuthorization<'_>,
        resume_for: ResumeFor,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        let transport_missed = AtomicBool::new(false);
        // The row `authorize` approved, so a deferred retry resumes that lock
        // and no other: cleanup may remove it meanwhile and a build for
        // another recipient recreate the same outpoint.
        let approved: Mutex<Option<TrackedResumeMetadata>> = Mutex::new(None);
        let recording = |row: &TrackedResumeMetadata| {
            authorize(row)?;
            *approved.lock().unwrap_or_else(|e| e.into_inner()) = Some(row.clone());
            Ok(())
        };
        let result = self
            .resume_asset_lock_with(
                out_point,
                timeout,
                &transport_missed,
                &recording,
                resume_for,
            )
            .await;
        if transport_missed.load(Ordering::Relaxed) {
            let approved = approved.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let (Some(approved), Some(current)) =
                (approved, self.row_needing_a_send(out_point).await)
            {
                if approved.same_lock_as(&current) {
                    self.resume_when_transport_ready(*out_point, current, timeout);
                }
            }
        }
        match result {
            Ok(resumed) => Ok(resumed),
            Err(error) => Err(self.resume_error(error, out_point).await),
        }
    }

    /// The catch-up of a tracked lock that the host runs, unasked by the user, for every row
    /// still `Built` or `Broadcast` when a wallet loads (and again on foreground or
    /// reconnect): [`Self::resume_asset_lock`], except where that resume would broadcast the
    /// lock's Core transaction for a payment Platform may refuse at the protocol version the
    /// network runs ([`Self::refuse_uncreditable_catch_up_send`]).
    ///
    /// Nothing spends a catch-up's proof, so a lock a ChainLock marks
    /// [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) during the wait keeps that
    /// status.
    pub async fn catch_up_asset_lock(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
    ) -> Result<Option<(dpp::prelude::AssetLockProof, DerivationPath)>, PlatformWalletError> {
        if let Err(refusal) = self.refuse_uncreditable_catch_up_send(out_point).await {
            tracing::warn!(
                outpoint = %out_point,
                %refusal,
                "catch_up_asset_lock: resuming the lock would broadcast its Core transaction, \
                 and the network's protocol version, asked afresh, does not show that Platform \
                 takes what its payment can credit; not sending it, and leaving the row as it \
                 is for the next catch-up or an explicit resume"
            );
            return Ok(None);
        }
        self.resume_authorized_asset_lock_for(out_point, timeout, &|_| Ok(()), ResumeFor::Refresh)
            .await
            .map(Some)
    }

    async fn resume_asset_lock_attempt(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        authorize: &ResumeAuthorization<'_>,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        self.resume_asset_lock_with(
            out_point,
            timeout,
            &AtomicBool::new(false),
            authorize,
            ResumeFor::Refresh,
        )
        .await
    }

    async fn resume_asset_lock_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        transport_missed: &AtomicBool,
        authorize: &ResumeAuthorization<'_>,
        resume_for: ResumeFor,
    ) -> Result<(dpp::prelude::AssetLockProof, DerivationPath), PlatformWalletError> {
        tracing::info!(outpoint = %out_point, ?timeout, "resume_asset_lock: entered");

        // 1. Look up the tracked lock — snapshot the fields we need.
        let (
            tx,
            status,
            existing_proof,
            account_index,
            input_conflict,
            mut dispatch_claim,
            shield_amount_and_minimum,
        ) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            // Only on the generation this manager was created for, as a build
            // is (`build.rs`). A handle kept across a removal and re-creation
            // from the same seed would otherwise read the replacement's row,
            // claim its dispatch window in this manager's map, which the
            // replacement's rejection cleanup never consults, and send a lock
            // that cleanup has removed and called safe to rebuild.
            if !Arc::ptr_eq(&info.generation, &self.generation) {
                return Err(PlatformWalletError::WalletNotFound(hex::encode(
                    self.wallet_id,
                )));
            }
            let tracked_count = info.tracked_asset_locks.len();
            let lock = info.tracked_asset_locks.get(out_point).ok_or_else(|| {
                tracing::warn!(
                    outpoint = %out_point,
                    tracked_count,
                    "resume_asset_lock: asset lock not in tracked_asset_locks map"
                );
                PlatformWalletError::AssetLockNotTracked(*out_point)
            })?;
            tracing::info!(
                outpoint = %out_point,
                status = ?lock.status,
                has_proof = lock.proof.is_some(),
                account_index = lock.account_index,
                "resume_asset_lock: lock looked up"
            );
            authorize(&TrackedResumeMetadata::of(lock))?;
            if lock.operation_id.is_some() {
                self.require_wallet_drain_persistence()?;
            }
            // Only the two proof-less statuses are candidates. A lock
            // carrying an IS/Chain proof, a `RecoveredFromChain` entry
            // (reconstructed from a record the chain itself accepted), and
            // a `Consumed` tombstone are all settled by evidence stronger
            // than this scan; re-classifying one of them as a double spend
            // on the strength of an unrelated history record would
            // invalidate a lock the network already honoured.
            let input_conflict = match lock.status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    first_confirmed_input_conflict(info, lock)
                }
                AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted => None,
            };
            // Claim the dispatch window for the two statuses that can still
            // send, while the read guard that produced this snapshot is
            // still held. From here until the send is made and recorded, the
            // initial build's rejection cleanup cannot remove the row and
            // release its inputs — see `untrack_asset_lock`. The claim is
            // taken HERE rather than at the broadcast because the whole
            // point is to cover the suspension points in between; taking it
            // later would leave the same window under a shorter name.
            let dispatch_claim = matches!(
                lock.status,
                AssetLockStatus::Built | AssetLockStatus::Broadcast
            )
            .then(|| self.claim_resume_dispatch(*out_point));
            (
                lock.transaction.clone(),
                lock.status.clone(),
                lock.proof.clone(),
                lock.account_index,
                input_conflict,
                dispatch_claim,
                (lock.funding_type == AssetLockFundingType::AssetLockShieldedAddressTopUp
                    || lock.shielded_recipient.is_some())
                .then_some((lock.amount, lock.minimum_recipient_credits)),
            )
        };

        // A sighting does NOT stop the resume. It cannot: the screen reads
        // records the load path rebuilt from persisted rows, and a block
        // record restored that way has never been checked against the
        // active chain. A wallet that was offline while the spender's block
        // was reorganized out restores the sighting anyway, and nothing
        // repairs it — key-wallet keeps an existing confirmed record even
        // when that transaction is re-observed unconfirmed, so the stale
        // sighting stands until record/UTXO/balance reconciliation lands
        // at the key-wallet boundary that owns all three.
        // Refusing the (re-)broadcast and the proof wait on that evidence
        // would return the same verdict on every resume and every launch
        // for a lock that is in fact free to confirm.
        //
        // So the sighting only caps the wait (below), shortening whatever
        // budget the resume would otherwise have run under. The verdict is
        // read afterwards, from whatever live synchronization left behind
        // while the wait ran — a proof that arrives settles the lock
        // outright, and a conflict the wait did not clear becomes the error
        // explaining the expiry.
        if let Some((input, spent_by, height)) = input_conflict {
            tracing::warn!(
                outpoint = %out_point,
                %input,
                %spent_by,
                ?height,
                "resume_asset_lock: asset lock double-spends an outpoint a \
                 confirmed transaction of this wallet already consumed; \
                 resuming under a bounded wait rather than refusing, since \
                 the sighting may be restored evidence no live event can \
                 retract"
            );
        }

        // Local finality is probed BEFORE anything touching the transport.
        // A row can already carry its proof in the record while sitting at
        // `Built` or `Broadcast` — finality that lands with no waiter active
        // enriches the record without advancing the tracked status — and
        // that is exactly the state the launch catch-up resumes from, before
        // the SPV client has started. Such a resume needs no transport at
        // all: waiting for one first made an already-final lock pay the
        // readiness ceiling on every offline launch, and then completed it
        // from the same record anyway. The probe is a single local
        // record/persister check under a zero bound — it never touches the
        // network and never waits. A proof outranks a sighted input conflict
        // here for the same reason it outranks one at every other point in
        // this function: the transaction is final, so no sibling can take it.
        let local_finality = match status {
            AssetLockStatus::Built | AssetLockStatus::Broadcast => match &existing_proof {
                Some(proof) => Some(proof.clone()),
                None => self
                    .wait_for_proof(out_point, Some(Duration::ZERO))
                    .await
                    .ok(),
            },
            AssetLockStatus::InstantSendLocked
            | AssetLockStatus::ChainLocked
            | AssetLockStatus::RecoveredFromChain
            | AssetLockStatus::Consumed
            | AssetLockStatus::DrainCompleted => None,
        };
        if status == AssetLockStatus::Built && local_finality.is_some() {
            dispatch_claim
                .as_mut()
                .expect("Built resumes hold a cleanup-exclusion claim")
                .preserve_on_drop();
        }

        // A row that still needs a send is judged against the asset-lock
        // input cap before the transport is touched. Every peer drops a
        // larger lock silently (`assetlocktx-too-many-inputs`), so
        // re-sending it can never settle the row, and the host never learns
        // why. Such a row predates the pre-broadcast check or came from the
        // build-only API. The resume refuses it with the typed error and
        // changes nothing: the row stays tracked, because a node older than
        // the relay rule may have mined the lock and this wallet cannot
        // always tell (a restored InstantSend record carries no finality).
        // A row the local record already proves final is completed from
        // that proof below, cap or no cap.
        if local_finality.is_none() {
            if let Some(cap_error) = match status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    input_cap_violation(&tx, self.sdk.version(), true)
                }
                AssetLockStatus::InstantSendLocked
                | AssetLockStatus::ChainLocked
                | AssetLockStatus::RecoveredFromChain
                | AssetLockStatus::Consumed
                | AssetLockStatus::DrainCompleted => None,
            } {
                tracing::warn!(
                    outpoint = %out_point,
                    inputs = tx.input.len(),
                    "resume_asset_lock: the asset lock is over the input cap and no \
                     peer will relay it — not sending it, and leaving the row as it is"
                );
                return Err(cap_error);
            }
        }

        // Generic resume can relay a shield without going through the funding
        // planner. Only proofless rows need to fund a new Core send.
        if let (
            AssetLockStatus::Built | AssetLockStatus::Broadcast,
            None,
            Some((amount, minimum)),
        ) = (&status, &local_finality, shield_amount_and_minimum)
        {
            let version =
                verified_network_version(|| self.sdk.network_protocol_version_now()).await?;
            let actions = shield_from_asset_lock_num_actions(0);
            PlatformWallet::check_drain_minimum(actions, amount, minimum, version)?;
            PlatformWallet::checked_lock_floor_fee(actions, Some(amount), version)?;
        }

        // 2. Resume from the current status.
        let proof = match (&status, local_finality) {
            // Already final locally: no send, no transport wait, no proof
            // wait. The row is advanced and the proof attached below exactly
            // as a waited-for proof would be.
            (AssetLockStatus::Built | AssetLockStatus::Broadcast, Some(proof)) => {
                // The claim is deliberately NOT released here. Nothing will
                // be dispatched, but a `Built` row stays `Built` until the
                // status advance at the end of this function, and a
                // rejection cleanup that removed it in between would release
                // the reservation and the fence of a transaction the record
                // says is already final — reporting the definite rejection,
                // whose contract licenses a rebuild, for an outpoint that is
                // settled on chain. Everything from here to that advance is
                // record reads and one lock acquisition, so holding the
                // claim across them costs a racing cleanup nothing it would
                // have been right to do.
                tracing::info!(
                    outpoint = %out_point,
                    status = ?status,
                    "resume_asset_lock: the local record already holds finality — \
                     completing the resume without waiting for the broadcast \
                     transport or sending anything"
                );
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Built, None) => {
                // Nothing final locally, so this row still needs a send:
                // re-broadcast and wait for proof — but not into a transport
                // that cannot carry the send. See `await_broadcast_ready`.
                let timeout = self
                    .await_broadcast_ready(out_point, timeout, transport_missed)
                    .await;

                // No verdict this broadcaster can return ends the resume by
                // itself. `MaybeSent` means the outcome is unknown — and for
                // a lock stuck at `Built` that is the expected answer when
                // the app died between a successful broadcast and this
                // status advance: the tx is in a mempool (or mined) and
                // every re-broadcast reports the same ambiguity. Failing on
                // it left the lock at `Built` forever, so each recovery pass
                // repeated the same broadcast and the same abort, and the
                // top-up never completed. Advancing to `Broadcast` and
                // waiting matches what the `Broadcast` arm below already
                // does with the identical signal.
                //
                // `MaybeSent` is however ALSO what the broadcaster reports
                // for a genuinely rejected transaction: `DapiBroadcaster`
                // classifies every failure that way by construction, and the
                // SPV broadcaster only reaches `Rejected` on `NotConnected`.
                // So the advance above cannot be read as evidence the tx is
                // live, and the expiry of the bounded wait that follows it is
                // translated back into the same `TransactionBroadcastUnconfirmed`
                // an immediate failure reports.
                //
                // A DEFINITE `Rejected` is scoped to the attempt that
                // produced it, exactly as on the `Broadcast` arm below: with
                // the production `SpvBroadcaster` it is reachable only from
                // an unstarted client and dash-spv's zero-connected-peers
                // check, so it means "*this* send never left the device". It
                // is not a statement about the row. A lock sits at `Built`
                // after a SUCCESSFUL broadcast too — the app killed between
                // the send and the status advance is the very case this arm
                // exists for — so the original may be in a mempool or already
                // mined, and the record may already carry its proof. The
                // rejection is therefore handled here rather than returned:
                // probe the local record once without waiting, and where a
                // conflict was sighted go on to the bounded wait, which is
                // the only path that can produce the sighting's verdict.
                //
                // What must NOT happen is the raw conversion. `Rejected`
                // becomes `TransactionBroadcast`, the FFI's definite-
                // rejection code 26, whose contract is that Core rejected the
                // transaction, the inputs' reservation was released, and a
                // rebuild is safe. Only the initial build path performs that
                // untrack-and-release; the resume keeps both the row and its
                // reservation, so a host honouring code 26 here would rebuild
                // from other UTXOs and create a SECOND asset lock beside a
                // possibly-live one. The non-terminal
                // `TransactionBroadcastUnconfirmed` is the contract that
                // matches what this arm actually knows: outcome unknown,
                // inputs still reserved, do not retry.
                let mut local_proof = None;
                let mut maybe_sent_reason = None;
                let mut undispatched = None;
                // The broadcaster cannot report whether it had side effects
                // until the await completes. Make the claim sticky before
                // entering it, so cancellation during or immediately after a
                // possible send cannot license cleanup of the inputs.
                dispatch_claim
                    .as_mut()
                    .expect("Built resumes hold a cleanup-exclusion claim")
                    .preserve_on_drop();
                match self.broadcaster.broadcast(&tx).await {
                    Ok(_) => {}
                    Err(BroadcastError::MaybeSent { reason }) => {
                        tracing::warn!(
                            outpoint = %out_point,
                            reason = %reason,
                            "resume_asset_lock: re-broadcast of a Built lock returned an \
                             unknown outcome (the network may already hold this tx, or may \
                             have rejected it — the broadcaster cannot tell); advancing to \
                             Broadcast and waiting for proof under a bounded timeout"
                        );
                        maybe_sent_reason = Some(reason);
                    }
                    Err(rejected @ BroadcastError::Rejected { .. }) => {
                        // This verdict proves the current attempt never left
                        // the device. Unless the local record supplies proof,
                        // cancellation from here is a clean pre-dispatch exit.
                        dispatch_claim
                            .as_mut()
                            .expect("Built resumes hold a cleanup-exclusion claim")
                            .release_on_drop();
                        match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                            Ok(proof) => {
                                dispatch_claim
                                    .as_mut()
                                    .expect("Built resumes hold a cleanup-exclusion claim")
                                    .preserve_on_drop();
                                tracing::info!(
                                    outpoint = %out_point,
                                    error = %rejected,
                                    "resume_asset_lock: re-broadcast of a Built lock was \
                                     rejected before dispatch, but the local record already \
                                     holds finality — completing the resume from the local \
                                     proof"
                                );
                                local_proof = Some(proof);
                            }
                            Err(probe_err) => {
                                // No proof, and this attempt never left the
                                // device. Without a sighting there is nothing
                                // this call can still learn — the `Broadcast`
                                // arm returns the same unknown-outcome error
                                // here, and for the same reason.
                                if input_conflict.is_none() {
                                    tracing::warn!(
                                        outpoint = %out_point,
                                        error = %rejected,
                                        probe = %probe_err,
                                        "resume_asset_lock: re-broadcast of a Built lock \
                                         was rejected before dispatch and no local proof \
                                         exists — this attempt proves nothing about an \
                                         earlier send; leaving the row tracked at Built \
                                         and failing the resume as an unknown outcome"
                                    );
                                    return Err(
                                        PlatformWalletError::TransactionBroadcastUnconfirmed(
                                            format!(
                                                "asset lock {out_point} remains tracked at \
                                                 Built after the re-broadcast was rejected \
                                                 before dispatch; an earlier broadcast may \
                                                 still be on the network: {rejected}"
                                            ),
                                        ),
                                    );
                                }
                                tracing::warn!(
                                    outpoint = %out_point,
                                    error = %rejected,
                                    probe = %probe_err,
                                    "resume_asset_lock: re-broadcast of a Built lock was \
                                     rejected before dispatch with an input conflict \
                                     sighted; entering the bounded proof wait, since the \
                                     sighting bounds the wait rather than replacing it and \
                                     its verdict is only readable afterwards"
                                );
                                undispatched = Some(rejected.to_string());
                            }
                        }
                    }
                }
                let proof = if let Some(proof) = local_proof {
                    proof
                } else {
                    // The status advance belongs to a send that actually
                    // dispatched. An attempt rejected before dispatch leaves
                    // the row exactly where it was, so the next resume
                    // re-sends the transaction instead of dropping into the
                    // `Broadcast` arm's wait for a send that never happened.
                    //
                    // The advance is conditional on the row still reading
                    // `Built`. It records "this send dispatched", nothing
                    // more; a concurrent resume that already carried the
                    // row to a proof-bearing status must not be regressed,
                    // and a `Consumed` tombstone laid down by an explicit
                    // funding flow while this resume was suspended must
                    // stay one — that case ends the resume here, as the
                    // consumed lock has nothing left to wait for.
                    if undispatched.is_none() {
                        if let Some(cs) = self
                            .advance_asset_lock_status_if(
                                out_point,
                                |current| *current == AssetLockStatus::Built,
                                AssetLockStatus::Broadcast,
                                None,
                            )
                            .await?
                        {
                            self.queue_asset_lock_changeset(cs);
                        }
                        drop(dispatch_claim.take());
                    }
                    // A dispatched attempt no longer needs the claim once the
                    // row is `Broadcast`: that status excludes the cleanup on
                    // its own. A proven-undispatched attempt keeps its ordinary
                    // RAII claim during the proof wait below. It releases on a
                    // timeout or other pre-dispatch exit, but becomes sticky if
                    // the wait observes local finality.
                    // Every resumed lock waits under a deadline, and a
                    // sighting only shortens it. An accepted re-broadcast is
                    // evidence the transaction reached the network, never
                    // evidence it can still confirm — a sibling spending the
                    // same outpoint may confirm at any point after the
                    // pre-broadcast screen ran, and from that moment no proof
                    // for this transaction can ever arrive. Nothing inside the
                    // wait would notice: it wakes on lock events, re-reads the
                    // tracked funding transaction and looks up where that
                    // transaction was mined, never the sibling, so an unbounded
                    // wait started before that sibling confirmed never ends.
                    // The bound costs nothing — the row is left at `Broadcast`,
                    // so a proof that lands after the expiry is returned by the
                    // very next resume, straight from the record, without
                    // waiting at all.
                    let bounded = if input_conflict.is_some() {
                        conflict_capped_proof_wait(timeout)
                    } else {
                        timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
                    };
                    match self.wait_for_resumed_proof(out_point, bounded).await {
                        Ok(proof) => {
                            if undispatched.is_some() {
                                dispatch_claim
                                    .as_mut()
                                    .expect("Built resumes hold a cleanup-exclusion claim")
                                    .preserve_on_drop();
                            }
                            proof
                        }
                        Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                            // The wait has now given live synchronization its
                            // window, so the screen is re-read and what it says
                            // NOW decides. A conflict it still reports is the
                            // honest explanation for the expiry; one it has
                            // retracted meanwhile leaves the pre-existing
                            // outcome untouched.
                            if let Some(contested) = self.input_conflict_verdict(out_point).await {
                                return Err(contested);
                            }
                            // A caller who chose its own bound is left exactly
                            // as it was, `FinalityTimeout` and all. Every
                            // re-typing below exists to keep an UNBOUNDED wait
                            // from hanging on a signal that cannot arrive, and
                            // that reason is absent the moment the caller
                            // named a deadline: the shielded seed pool reads
                            // `FinalityTimeout` as a pacing signal and resumes
                            // the lock later, so substituting a do-not-retry
                            // error for the bound it asked for would break a
                            // working flow to fix an unrelated one. The check
                            // comes FIRST because both translations below are
                            // reachable under an explicit timeout.
                            if timeout.is_some() {
                                return Err(expiry);
                            }
                            // The wait ran on a send that never dispatched, so
                            // the outcome of any earlier one is still unknown
                            // and the row is still tracked and reserved. That
                            // is the unknown-outcome contract, never the
                            // definite-rejection code the raw conversion would
                            // have produced.
                            if let Some(rejection) = undispatched {
                                return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                    format!(
                                        "asset lock {} remains tracked at Built after the \
                                         re-broadcast was rejected before dispatch and no \
                                         InstantSend/ChainLock proof arrived within {:?}; an \
                                         earlier attempt may still be on the network: {}",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, rejection
                                    ),
                                ));
                            }
                            // The caller declined to name a bound, so the
                            // expiry is this policy's own and says nothing
                            // about the row: the transaction was dispatched,
                            // it is still tracked and reserved, and only the
                            // proof is missing. That is the unknown-outcome
                            // contract, the same one the `Broadcast` arm
                            // returns from the identical position.
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                match &maybe_sent_reason {
                                    Some(reason) => format!(
                                        "asset lock {} was re-broadcast with an unknown \
                                         outcome and no InstantSend/ChainLock proof arrived \
                                         within {:?}: {}",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT, reason
                                    ),
                                    None => format!(
                                        "asset lock {} was re-broadcast but no \
                                         InstantSend/ChainLock proof arrived within {:?}; \
                                         the lock remains tracked and resumable",
                                        out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                                    ),
                                },
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::Broadcast, None) => {
                // Defensive re-broadcast, then wait for proof — and, as on
                // the `Built` arm, not into a transport that cannot carry
                // the send. See `await_broadcast_ready`.
                let timeout = self
                    .await_broadcast_ready(out_point, timeout, transport_missed)
                    .await;

                // A lock can sit at `Broadcast` across app restarts long
                // enough for its funding tx to be evicted from every mempool
                // (Core's default `-mempoolexpiry` is two weeks), or the
                // original broadcast may have reached no peers at all (SPV
                // connectivity gap). Once no node holds the tx, no IS/CL
                // proof can ever arrive and the wait below can only run out
                // its bound. A re-broadcast revives an evicted/undelivered
                // tx, so it is worth attempting before every wait.
                //
                // Best-effort for the AMBIGUOUS verdict only: `Broadcast`
                // records an attempt that was not definitely rejected before
                // dispatch; it does not prove network delivery. That or an
                // earlier attempt may still have reached a mempool or already
                // been mined — in which case the network reports "already
                // known" / "already in block chain", which the broadcaster
                // cannot distinguish from a real rejection and reports as
                // `MaybeSent`. We log that and proceed to `wait_for_proof`
                // rather than failing the resume on a tx that is actually
                // fine. If the tx really was mined, `wait_for_proof` resolves
                // immediately from the SPV/persisted record.
                //
                // Without a standing input conflict, a DEFINITE `Rejected`
                // ends the resume early — but it says NOTHING about the row,
                // and must not be read as one. A standing conflict only falls
                // through to the bounded proof wait when transport readiness
                // succeeded; after a readiness miss there is no live source
                // for a new proof, so the deferred retry owns that wait. The
                // local finality and conflict reads are refreshed before the
                // fast verdict, because already-queued finality can still land
                // while the transport is down. A lock can sit at `Broadcast`
                // while its transaction record carries an IS lock or a
                // chain-locked context, because
                // finality that arrives with no waiter active enriches the
                // record without advancing the tracked status
                // (`LockNotifyHandler` only wakes waiters, and
                // `enrich_from_record` upgrades only chain-locked records
                // on scan paths). So before surfacing the rejection, probe
                // the record once, without waiting — `wait_for_proof` with
                // a zero bound performs exactly one local record/persister
                // check and expires before touching the network. On the
                // canonical trigger (`catchUpStuckAssetLocks` resuming
                // rows at launch before SPV connects) that probe is the
                // difference between completing an already-final lock
                // entirely offline and failing it every launch until
                // connectivity returns.
                //
                // `Rejected` is scoped to the attempt that produced it. With
                // the production `SpvBroadcaster` it is reachable from
                // exactly two places, an unstarted client and dash-spv's
                // zero-connected-peers check (`spv/runtime.rs`), so it means
                // "*this* send never left the device" — not "the transaction
                // is not on the network". Any earlier attempt represented by
                // this row may still have succeeded, and its outcome is
                // untouched by a re-broadcast that never dispatched.
                //
                // So there is no untrack here. `catchUpStuckAssetLocks` runs
                // on every wallet load, selects `statusRaw < 2` (which
                // includes `Broadcast` = 1) and has no SPV-connected gate, so
                // dropping the row on this verdict deleted tracking for a
                // possibly-mined asset lock on an ordinary offline relaunch —
                // and reconstruction only re-inserts on a FRESH detection
                // event, which an already-recorded mined transaction never
                // produces again. The row stays exactly as it was; a later
                // resume, once SPV is connected, re-broadcasts and resolves
                // it normally.
                //
                // The error type follows the same logic. `Rejected` converts
                // to `TransactionBroadcast`, which the FFI surfaces as the
                // definite-rejection code: it promises the host that Core
                // rejected the transaction, that its inputs' reservation was
                // released, and that rebuilding is therefore safe. None of
                // that holds here — the row and its reservation are kept
                // precisely because the original may still confirm, so a host
                // honouring that contract would rebuild from other UTXOs and
                // create a SECOND asset lock beside a live one. The resume
                // fails as `TransactionBroadcastUnconfirmed` instead: outcome
                // unknown, inputs still reserved, do not retry.
                //
                // Nor is there a state on this path where non-dispatch of the
                // original send IS provable: a row can sit at `Built` after a
                // successful broadcast too (app killed between the send and
                // the status advance), which is precisely why the `Built` arm
                // above reaches the same verdict from the same position.
                let mut local_proof = None;
                if let Err(e) = self.broadcaster.broadcast(&tx).await {
                    if matches!(e, BroadcastError::Rejected { .. }) {
                        match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                            Ok(proof) => {
                                tracing::info!(
                                    outpoint = %out_point,
                                    error = %e,
                                    "resume_asset_lock: defensive re-broadcast of a \
                                     Broadcast-status lock was rejected, but the \
                                     local record already holds finality — \
                                     completing the resume from the local proof"
                                );
                                local_proof = Some(proof);
                            }
                            Err(probe_err) => {
                                if input_conflict.is_some() {
                                    if transport_missed.load(Ordering::Relaxed) {
                                        if let Some(contested) =
                                            self.input_conflict_verdict(out_point).await
                                        {
                                            tracing::warn!(
                                                outpoint = %out_point,
                                                error = %e,
                                                probe = %probe_err,
                                                "resume_asset_lock: defensive re-broadcast was \
                                                 rejected after transport readiness was missed; \
                                                 the refreshed conflict still stands, so returning \
                                                 it immediately and leaving the next proof wait to \
                                                 the deferred retry"
                                            );
                                            return Err(contested);
                                        }

                                        // `input_conflict_verdict` suppresses code 48 when
                                        // finality or a settled row became visible during its
                                        // fresh read. Prefer the proof already attached to the
                                        // row, then repeat the zero-duration local probe: a
                                        // record can become final inside the verdict's own
                                        // persister fallback, after that probe missed it.
                                        let attached_proof = {
                                            let wm = self.wallet_manager.read().await;
                                            wm.get_wallet_info(&self.wallet_id)
                                                .and_then(|info| {
                                                    info.tracked_asset_locks.get(out_point)
                                                })
                                                .and_then(|lock| lock.proof.clone())
                                        };
                                        match attached_proof {
                                            Some(proof) => local_proof = Some(proof),
                                            None => match self
                                                .wait_for_proof(out_point, Some(Duration::ZERO))
                                                .await
                                            {
                                                Ok(proof) => local_proof = Some(proof),
                                                Err(
                                                    refresh_err
                                                    @ PlatformWalletError::FinalityTimeout(_),
                                                ) => {
                                                    tracing::warn!(
                                                        outpoint = %out_point,
                                                        error = %e,
                                                        probe = %probe_err,
                                                        refresh = %refresh_err,
                                                        "resume_asset_lock: defensive re-broadcast \
                                                         was rejected after transport readiness was \
                                                         missed, but the refreshed conflict no longer \
                                                         stands and no reportable local proof is \
                                                         available; preserving the Broadcast row and \
                                                         returning an unknown outcome"
                                                    );
                                                    return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                                        format!(
                                                            "asset lock {out_point} remains tracked after the \
                                                             defensive re-broadcast was rejected before dispatch; \
                                                             an earlier attempt may still be on the network: {e}"
                                                        ),
                                                    ));
                                                }
                                                Err(refresh_err) => return Err(refresh_err),
                                            },
                                        }
                                    } else {
                                        tracing::warn!(
                                            outpoint = %out_point,
                                            error = %e,
                                            probe = %probe_err,
                                            "resume_asset_lock: defensive re-broadcast of a \
                                             Broadcast-status lock was rejected before dispatch \
                                             with an input conflict sighted over a ready transport; \
                                             entering the bounded proof wait so live synchronization \
                                             can settle the lock before the conflict verdict is re-read"
                                        );
                                    }
                                } else {
                                    tracing::warn!(
                                        outpoint = %out_point,
                                        error = %e,
                                        probe = %probe_err,
                                        "resume_asset_lock: defensive re-broadcast of a \
                                         Broadcast-status lock was rejected before \
                                         dispatch and no local proof exists — this \
                                         attempt never left the device, which proves \
                                         nothing about any earlier attempt; leaving \
                                         the row tracked at Broadcast and failing the \
                                         resume as an unknown outcome"
                                    );
                                    return Err(
                                        PlatformWalletError::TransactionBroadcastUnconfirmed(
                                            format!(
                                                "asset lock {out_point} remains tracked after the \
                                                 defensive re-broadcast was rejected before \
                                                 dispatch; an earlier attempt may still be on \
                                                 the network: {e}"
                                            ),
                                        ),
                                    );
                                }
                            }
                        }
                    } else {
                        tracing::debug!(
                            outpoint = %out_point,
                            error = %e,
                            "resume_asset_lock: defensive re-broadcast of a \
                             Broadcast-status lock returned an unknown outcome (likely \
                             already in a mempool or mined); proceeding to wait \
                             for proof"
                        );
                    }
                }
                // The send is done and this arm records nothing about it (the
                // row is already at `Broadcast`), so the dispatch window ends
                // here; everything below only waits.
                drop(dispatch_claim.take());

                // Bounded like the `Built` arm, and for the same reason. This
                // arm is only entered on a RESUME, i.e. for a transaction
                // whose earlier broadcast window already failed to produce a
                // proof — so "finality is only a matter of time", the premise
                // that justifies the unbounded `wait_for_proof(None)` on the
                // initial funding path, does not hold here. The `None` this
                // receives from `resume_asset_lock(.., None)` (and from the
                // FFI's `timeout_secs == 0`) drove an unbounded `Notify` loop
                // under `runtime().block_on(...)`, which pins the calling host
                // thread permanently rather than merely delaying a result.
                //
                // The bound costs nothing: the row is left at `Broadcast`, so
                // a proof that lands after the expiry is picked up by the very
                // next resume — `wait_for_resumed_proof` returns it on its
                // first iteration, straight from the record, without waiting
                // at all.
                //
                // Callers that supplied their own timeout keep their exact
                // semantics, `FinalityTimeout` and all: `or` is the identity
                // on `Some`, and the re-typing below is gated on the caller
                // having asked for an unbounded wait. The shielded seed pool
                // reads `FinalityTimeout` as a pacing signal, so re-typing it
                // for everyone would break a working flow to fix another.
                let proof = if let Some(proof) = local_proof {
                    proof
                } else {
                    let bounded = if input_conflict.is_some() {
                        conflict_capped_proof_wait(timeout)
                    } else {
                        timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
                    };
                    match self.wait_for_resumed_proof(out_point, bounded).await {
                        Ok(proof) => proof,
                        Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                            // Same reading as the `Built` arm: the wait gave
                            // live synchronization its window, so the screen
                            // is re-read afterwards and a conflict that still
                            // stands explains the expiry.
                            if let Some(contested) = self.input_conflict_verdict(out_point).await {
                                return Err(contested);
                            }
                            if timeout.is_some() {
                                return Err(expiry);
                            }
                            let reason = format!(
                                "asset lock {} is tracked as broadcast but no \
                                 InstantSend/ChainLock proof arrived within {:?}; the \
                                 lock remains tracked and resumable",
                                out_point, UNCONFIRMED_BROADCAST_PROOF_TIMEOUT
                            );
                            return Err(PlatformWalletError::TransactionBroadcastUnconfirmed(
                                reason,
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                };
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::InstantSendLocked, _) if existing_proof.is_none() => {
                // A block recorded before restart can be covered by a
                // later ChainLock without a per-transaction promotion.
                // Allow the header check to run, without rebroadcasting.
                let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                let proof = self.wait_for_resumed_proof(out_point, bound).await?;
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::InstantSendLocked | AssetLockStatus::ChainLocked, _) => {
                // Already have a proof — validate / upgrade if stale.
                let proof = existing_proof.ok_or_else(|| {
                    PlatformWalletError::AssetLockProofWait(format!(
                        "Asset lock {} is marked as {:?} but has no proof attached",
                        out_point, status
                    ))
                })?;
                self.validate_or_upgrade_proof(proof, account_index, out_point)
                    .await?
            }
            (AssetLockStatus::RecoveredFromChain, _) => {
                // Reconstructed from a chain-locked record after a
                // restore — Platform-side consumption is unknown. An
                // explicit resume is allowed to try consuming it:
                // Platform rejects an already-spent outpoint with a
                // typed error, and a genuinely unspent lock is real
                // recoverable value. The reconstruction path only
                // assigns this status alongside a chain proof — at
                // creation for records already finalized, or via
                // `enrich_from_record` when finality arrives later
                // (non-final detections enter as
                // `Broadcast`/`InstantSendLocked` and take those arms,
                // re-broadcast included, until then) — so the proof is
                // present by construction; the `None` arm is a
                // defensive fallback for a row whose persisted proof
                // was lost, and its wait resolves from the already
                // chain-locked record rather than blocking on new
                // network events.
                //
                // That last part is a "by construction" argument, and it
                // holds only while the chain-locked record is still
                // reachable — the same lost-state accident that produced a
                // proof-less `RecoveredFromChain` row could equally have
                // taken the record with it, and then only the mined-height
                // lookup `wait_for_resumed_proof` makes can still place the
                // transaction; when it cannot either, the wait would block
                // forever on `Notify`. The bound is free where the argument
                // holds (the wait returns from the record on its first
                // iteration, before any deadline is consulted) and closes the
                // case where it doesn't, so it is applied for uniformity with
                // the two arms above. No
                // re-typing here: nothing was broadcast on this path, so
                // `FinalityTimeout` is the honest verdict.
                match existing_proof {
                    Some(proof) => {
                        self.validate_or_upgrade_proof(proof, account_index, out_point)
                            .await?
                    }
                    None => {
                        let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                        // Chain-only: the status asserts a ChainLock proof, so
                        // an InstantSend record does not settle it. It comes
                        // straight from the record, so the ChainLock wait
                        // still has the whole bound.
                        let proof = match self.wait_for_resumed_proof(out_point, bound).await? {
                            dpp::prelude::AssetLockProof::Instant(_) => {
                                self.upgrade_to_chain_lock_proof(out_point, bound).await?
                            }
                            chain => chain,
                        };
                        self.validate_or_upgrade_proof(proof, account_index, out_point)
                            .await?
                    }
                }
            }
            (AssetLockStatus::Consumed | AssetLockStatus::DrainCompleted, _) => {
                // Terminal tombstone — the asset lock was already
                // burned by a successful identity registration / top-up.
                // Retaining this state makes the typed distinction from
                // an unknown outpoint available before and after restart.
                return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
            }
        };

        // A `RecoveredFromChain` row keeps its status: a resume proves nothing about Platform-side
        // consumption. A refresh spends nothing, so it never moves a row out of that status,
        // including one a ChainLock reclassified while it waited.
        let new_status = if status == AssetLockStatus::RecoveredFromChain {
            AssetLockStatus::RecoveredFromChain
        } else {
            match &proof {
                dpp::prelude::AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                dpp::prelude::AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
            }
        };
        let keeps_recovery = |current: &AssetLockStatus| {
            resume_for == ResumeFor::Refresh && *current == AssetLockStatus::RecoveredFromChain
        };
        let advanced = match self
            .advance_asset_lock_status_if(
                out_point,
                |current| !keeps_recovery(current),
                new_status,
                Some(proof.clone()),
            )
            .await?
        {
            Some(cs) => Some(cs),
            None => {
                // The status asserts a ChainLock proof: an InstantSend one
                // leaves the row's own.
                let chain_proof =
                    matches!(proof, dpp::prelude::AssetLockProof::Chain(_)).then(|| proof.clone());
                self.advance_asset_lock_status_if(
                    out_point,
                    keeps_recovery,
                    AssetLockStatus::RecoveredFromChain,
                    chain_proof,
                )
                .await?
            }
        };
        if let Some(cs) = advanced {
            self.queue_asset_lock_changeset(cs);
        }
        drop(dispatch_claim.take());

        // 4. Re-derive the one-time credit-output derivation path. One read
        //    guard for the whole step: the re-derivation reads the funding
        //    account through the same `info`, so it must not take the lock
        //    again (a second `read()` under a live guard parks behind any
        //    queued writer, which then waits for this guard — a deadlock
        //    that froze a host's main thread for good).
        let path = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or_else(|| PlatformWalletError::AssetLockNotTracked(*out_point))?;
            self.rederive_credit_output_path(info, lock)?
        };

        Ok((proof, path))
    }

    fn rederive_credit_output_path(
        &self,
        info: &PlatformWalletInfo,
        lock: &TrackedAssetLock,
    ) -> Result<DerivationPath, PlatformWalletError> {
        use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
        use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

        let payload = lock
            .transaction
            .special_transaction_payload
            .as_ref()
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(
                    "Transaction has no special transaction payload".to_string(),
                )
            })?;
        let asset_lock_payload = match payload {
            TransactionPayload::AssetLockPayloadType(p) => p,
            _ => {
                return Err(PlatformWalletError::AssetLockTransaction(
                    "Transaction payload is not an AssetLockPayload".to_string(),
                ));
            }
        };
        // The proof and signing path must refer to the same credit output.
        let credit_output = asset_lock_payload
            .credit_outputs
            .get(lock.out_point.vout as usize)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "asset lock {} names credit output {}, but its payload has {}",
                    lock.out_point.txid,
                    lock.out_point.vout,
                    asset_lock_payload.credit_outputs.len()
                ))
            })?;

        // 2. Get the address from the credit output's script_pubkey.
        let address = DashAddress::from_script(&credit_output.script_pubkey, self.sdk.network)
            .map_err(|e| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Failed to derive address from credit output script: {}",
                    e
                ))
            })?;

        let wi = &info.core_wallet;
        let funding_account = match lock.funding_type {
            AssetLockFundingType::IdentityRegistration => {
                wi.accounts.identity_registration.as_ref()
            }
            AssetLockFundingType::IdentityTopUp => ChildIndex::new(lock.identity_index)
                .ok()
                .and_then(|index| wi.accounts.identity_topup.get(&index)),
            AssetLockFundingType::IdentityTopUpNotBound => {
                wi.accounts.identity_topup_not_bound.as_ref()
            }
            AssetLockFundingType::IdentityInvitation => wi.accounts.identity_invitation.as_ref(),
            AssetLockFundingType::AssetLockAddressTopUp => {
                wi.accounts.asset_lock_address_topup.as_ref()
            }
            AssetLockFundingType::AssetLockShieldedAddressTopUp => {
                wi.accounts.asset_lock_shielded_address_topup.as_ref()
            }
        };

        let funding_account = funding_account.ok_or_else(|| {
            PlatformWalletError::AssetLockTransaction(format!(
                "Funding account {:?} not found for re-derivation",
                lock.funding_type
            ))
        })?;

        let derivation_path = funding_account
            .address_derivation_path(&address)
            .ok_or_else(|| {
                PlatformWalletError::AssetLockTransaction(format!(
                    "Address {} not found in funding account {:?}",
                    address, lock.funding_type
                ))
            })?;

        Ok(derivation_path)
    }
}

#[cfg(test)]
mod tests;
