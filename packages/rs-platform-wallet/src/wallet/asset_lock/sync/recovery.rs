//! Crash recovery and resume for asset locks.

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::WalletResult;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashcore::Address as DashAddress;
use dashcore::{OutPoint, Transaction, Txid};
use dpp::prelude::{AssetLockProof, CoreBlockHeight};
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
use super::tracking::{ResumeAuthorization, ResumeDispatchClaim, TrackedResumeMetadata};

enum ResumeStep<'a> {
    Dispatch(PendingDispatch<'a>),
    Validate(AssetLockProof),
    /// A proof-less `InstantSendLocked` observation: wait for evidence
    /// without rebroadcasting.
    Await,
    Recover,
}

struct PendingDispatch<'a> {
    transaction: Transaction,
    claim: ResumeDispatchClaim<'a>,
    built: bool,
    conflict: bool,
    proof: Option<AssetLockProof>,
    shield_amount_and_minimum: Option<(u64, Option<u64>)>,
}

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
            | PlatformWalletError::AssetLockRegistrationSlotMismatch { .. }
            | PlatformWalletError::IdentityKeysNotDerivedAtSlot { .. }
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
            | PlatformWalletError::PendingOperationInProgress { .. }
            | PlatformWalletError::EarlierOperationExecuted { .. }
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
            | PlatformWalletError::PendingBatchResolution(_)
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
        proof: Option<AssetLockProof>,
    ) {
        let in_memory_record = {
            let mut wm = self.core.wallet_manager.blocking_write();
            let Some(info) = self.core.registered_info_mut(&mut wm) else {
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
                    AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                    AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
                };
                (status, proof)
            }
            None => self.resolve_status_with_in_memory(in_memory_record, account_index, &out_point),
        };

        let cs = {
            let mut wm = self.core.wallet_manager.blocking_write();
            let Some(info) = self.core.registered_info_mut(&mut wm) else {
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
    ) -> (AssetLockStatus, Option<AssetLockProof>) {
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
                        let proof = AssetLockProof::Chain(ChainAssetLockProof {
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
    ) -> (Option<Duration>, bool) {
        let budget = timeout.map_or(BROADCAST_TRANSPORT_READY_WAIT, |t| {
            t.min(BROADCAST_TRANSPORT_READY_WAIT)
        });
        let started = tokio::time::Instant::now();
        let ready = self.core.broadcaster.wait_until_ready(budget).await;
        if !ready {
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
        (timeout.map(|limit| limit.saturating_sub(waited)), ready)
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
        let wm = self.core.wallet_manager.read().await;
        self.core
            .registered_info(&wm)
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
                .operations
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
                deferred: Arc::clone(&manager.operations.deferred_resumes),
                out_point,
            };
            if !manager
                .core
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

        let wm = self.core.wallet_manager.read().await;
        let info = self.core.registered_info(&wm)?;
        let lock = info.tracked_asset_locks.get(out_point)?;
        {
            use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
            let wallet_chain_lock_height = info
                .core_wallet
                .metadata
                .last_applied_chain_lock
                .as_ref()
                .map(|chain_lock| chain_lock.block_height);
            let networks_match = info.network() == self.core.sdk.network;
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
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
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
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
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
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        let mut transport_missed = false;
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
                &mut transport_missed,
                &recording,
                resume_for,
            )
            .await;
        if transport_missed {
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
    ) -> WalletResult<Option<(AssetLockProof, DerivationPath)>> {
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
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        self.resume_asset_lock_with(
            out_point,
            timeout,
            &mut false,
            authorize,
            ResumeFor::Refresh,
        )
        .await
    }

    async fn resume_pending(
        &self,
        out_point: &OutPoint,
        pending: PendingDispatch<'_>,
        timeout: Option<Duration>,
        transport_missed: &mut bool,
    ) -> WalletResult<AssetLockProof> {
        let PendingDispatch {
            transaction,
            mut claim,
            built,
            conflict,
            shield_amount_and_minimum,
            ..
        } = pending;
        if let Some(error) = input_cap_violation(&transaction, self.core.sdk.version(), true) {
            return Err(error);
        }
        // Generic resume can relay a shield without going through the funding
        // planner. Only proofless rows need to fund a new Core send.
        if let Some((amount, minimum)) = shield_amount_and_minimum {
            let version =
                verified_network_version(|| self.core.sdk.network_protocol_version_now()).await?;
            let actions = shield_from_asset_lock_num_actions(0);
            PlatformWallet::check_drain_minimum(actions, amount, minimum, version)?;
            PlatformWallet::checked_lock_floor_fee(actions, Some(amount), version)?;
        }
        let (timeout, ready) = self.await_broadcast_ready(out_point, timeout).await;
        let delivery = {
            let _generation = self.core.try_asset_lock_dispatch_guard().await?;
            *transport_missed = !ready;
            if built {
                claim.preserve_on_drop();
            }
            self.core.broadcaster.broadcast(&transaction).await
        };
        let rejected = matches!(delivery, Err(BroadcastError::Rejected { .. }));
        if let Err(rejection @ BroadcastError::Rejected { .. }) = &delivery {
            claim.release_on_drop();
            if let Some(proof) = self
                .probe_rejection(out_point, rejection, built, conflict, !ready)
                .await?
            {
                if built {
                    claim.preserve_on_drop();
                }
                return Ok(proof);
            }
        } else if built {
            if let Some(changes) = self
                .advance_asset_lock_status_if(
                    out_point,
                    |current| *current == AssetLockStatus::Built,
                    AssetLockStatus::Broadcast,
                    None,
                )
                .await?
            {
                self.queue_asset_lock_changeset(changes);
            }
        }

        let mut contested_build = (built && rejected).then_some(claim);
        let bounded = if conflict {
            conflict_capped_proof_wait(timeout)
        } else {
            timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT))
        };
        match self.wait_for_resumed_proof(out_point, bounded).await {
            Ok(proof) => {
                if let Some(claim) = &mut contested_build {
                    claim.preserve_on_drop();
                }
                Ok(proof)
            }
            Err(expiry @ PlatformWalletError::FinalityTimeout(_)) => {
                if let Some(contested) = self.input_conflict_verdict(out_point).await {
                    return Err(contested);
                }
                if timeout.is_some() {
                    return Err(expiry);
                }
                let limit = UNCONFIRMED_BROADCAST_PROOF_TIMEOUT;
                let reason = match (built, delivery) {
                    (false, _) => format!("asset lock {out_point} is tracked as broadcast but no \
                        InstantSend/ChainLock proof arrived within {limit:?}; the lock remains tracked and resumable"),
                    (true, Err(error @ BroadcastError::Rejected { .. })) => format!(
                        "asset lock {out_point} remains tracked at Built after the re-broadcast was rejected \
                         before dispatch and no InstantSend/ChainLock proof arrived within {limit:?}; an \
                         earlier attempt may still be on the network: {error}"),
                    (true, Err(BroadcastError::MaybeSent { reason })) => format!(
                        "asset lock {out_point} was re-broadcast with an unknown outcome and no \
                         InstantSend/ChainLock proof arrived within {limit:?}: {reason}"),
                    (true, Ok(_)) => format!("asset lock {out_point} was re-broadcast but no \
                        InstantSend/ChainLock proof arrived within {limit:?}; the lock remains tracked and resumable"),
                };
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(reason))
            }
            Err(error) => Err(error),
        }
    }

    async fn probe_rejection(
        &self,
        out_point: &OutPoint,
        rejection: &BroadcastError,
        built: bool,
        conflict: bool,
        missed: bool,
    ) -> WalletResult<Option<AssetLockProof>> {
        if let Ok(proof) = self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
            return Ok(Some(proof));
        }
        if conflict {
            if built || !missed {
                return Ok(None);
            }
            if let Some(contested) = self.input_conflict_verdict(out_point).await {
                return Err(contested);
            }
            let attached = self
                .core
                .read_info()
                .await
                .ok()
                .and_then(|info| info.tracked_asset_locks.get(out_point)?.proof.clone());
            if attached.is_some() {
                return Ok(attached);
            }
            match self.wait_for_proof(out_point, Some(Duration::ZERO)).await {
                Ok(proof) => return Ok(Some(proof)),
                Err(PlatformWalletError::FinalityTimeout(_)) => {}
                Err(error) => return Err(error),
            }
        }
        let reason = if built {
            format!("asset lock {out_point} remains tracked at Built after the re-broadcast was rejected \
                before dispatch; an earlier broadcast may still be on the network: {rejection}")
        } else {
            format!("asset lock {out_point} remains tracked after the defensive re-broadcast was rejected \
                before dispatch; an earlier attempt may still be on the network: {rejection}")
        };
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(reason))
    }

    async fn resume_asset_lock_with(
        &self,
        out_point: &OutPoint,
        timeout: Option<Duration>,
        transport_missed: &mut bool,
        authorize: &ResumeAuthorization<'_>,
        resume_for: ResumeFor,
    ) -> WalletResult<(AssetLockProof, DerivationPath)> {
        let (step, status, account_index) = {
            let info = self.core.read_info().await?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            authorize(&TrackedResumeMetadata::of(lock))?;
            if lock.operation_id.is_some() {
                self.require_wallet_drain_persistence()?;
            }
            let step = match lock.status {
                AssetLockStatus::Built | AssetLockStatus::Broadcast => {
                    let conflict = first_confirmed_input_conflict(&info, lock);
                    if let Some((input, spent_by, height)) = conflict {
                        tracing::warn!(%out_point, %input, %spent_by, ?height, "Possible input conflict; bounding proof wait");
                    }
                    ResumeStep::Dispatch(PendingDispatch {
                        transaction: lock.transaction.clone(),
                        claim: self.claim_resume_dispatch(*out_point),
                        built: lock.status == AssetLockStatus::Built,
                        conflict: conflict.is_some(),
                        proof: lock.proof.clone(),
                        shield_amount_and_minimum: (lock.funding_type
                            == AssetLockFundingType::AssetLockShieldedAddressTopUp
                            || lock.shielded_recipient.is_some())
                        .then_some((lock.amount, lock.minimum_recipient_credits)),
                    })
                }
                AssetLockStatus::InstantSendLocked if lock.proof.is_none() => ResumeStep::Await,
                AssetLockStatus::InstantSendLocked | AssetLockStatus::ChainLocked => {
                    ResumeStep::Validate(lock.proof.clone().ok_or_else(|| {
                        PlatformWalletError::AssetLockProofWait(format!(
                            "Asset lock {} is marked as {:?} but has no proof attached",
                            out_point, lock.status
                        ))
                    })?)
                }
                AssetLockStatus::RecoveredFromChain => lock
                    .proof
                    .clone()
                    .map_or(ResumeStep::Recover, ResumeStep::Validate),
                AssetLockStatus::Consumed | AssetLockStatus::DrainCompleted => {
                    return Err(PlatformWalletError::AssetLockAlreadyConsumed(*out_point));
                }
            };
            (step, lock.status.clone(), lock.account_index)
        };

        let mut local_claim = None;
        let proof = match step {
            ResumeStep::Dispatch(mut pending) => {
                let local_finality = match pending.proof.take() {
                    Some(proof) => Some(proof),
                    None => self
                        .wait_for_proof(out_point, Some(Duration::ZERO))
                        .await
                        .ok(),
                };
                if let Some(proof) = local_finality {
                    if pending.built {
                        pending.claim.preserve_on_drop();
                    }
                    local_claim = Some(pending.claim);
                    proof
                } else {
                    self.resume_pending(out_point, pending, timeout, transport_missed)
                        .await?
                }
            }
            ResumeStep::Validate(proof) => proof,
            // A block recorded before restart can be covered by a later
            // ChainLock without a per-transaction promotion. Allow the
            // header check to run, without rebroadcasting.
            ResumeStep::Await => {
                let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                self.wait_for_resumed_proof(out_point, bound).await?
            }
            ResumeStep::Recover => {
                let bound = timeout.or(Some(UNCONFIRMED_BROADCAST_PROOF_TIMEOUT));
                match self.wait_for_resumed_proof(out_point, bound).await? {
                    AssetLockProof::Instant(_) => {
                        self.upgrade_to_chain_lock_proof(out_point, bound).await?
                    }
                    chain => chain,
                }
            }
        };
        let proof = self
            .validate_or_upgrade_proof(proof, account_index, out_point)
            .await?;

        // A `RecoveredFromChain` row keeps its status: a resume proves nothing about Platform-side
        // consumption. A refresh spends nothing, so it never moves a row out of that status,
        // including one a ChainLock reclassified while it waited.
        let new_status = if status == AssetLockStatus::RecoveredFromChain {
            AssetLockStatus::RecoveredFromChain
        } else {
            match &proof {
                AssetLockProof::Instant(_) => AssetLockStatus::InstantSendLocked,
                AssetLockProof::Chain(_) => AssetLockStatus::ChainLocked,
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
                let chain_proof = matches!(proof, AssetLockProof::Chain(_)).then(|| proof.clone());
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
        drop(local_claim);

        // 4. Re-derive the one-time credit-output derivation path. One read
        //    guard for the whole step: the re-derivation reads the funding
        //    account through the same `info`, so it must not take the lock
        //    again (a second `read()` under a live guard parks behind any
        //    queued writer, which then waits for this guard — a deadlock
        //    that froze a host's main thread for good).
        let path = {
            let info = self.core.read_info().await?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or_else(|| PlatformWalletError::AssetLockNotTracked(*out_point))?;
            self.rederive_credit_output_path(&info, lock)?
        };

        Ok((proof, path))
    }

    fn rederive_credit_output_path(
        &self,
        info: &PlatformWalletInfo,
        lock: &TrackedAssetLock,
    ) -> WalletResult<DerivationPath> {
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

        let address = DashAddress::from_script(&credit_output.script_pubkey, self.core.sdk.network)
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
