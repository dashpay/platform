//! What the wallet keeps of a batch it signed until proofs establish what became of it.
//!
//! A sent batch is unresolved until a proof says otherwise: a proved inclusion of one of its
//! attempts (a receipt with its result code), or proof that its first nonce on one of its contracts was consumed,
//! after which no block can include it. A node's answer of any kind, a proved
//! nonce that is still unused and a note of the batch's bundle spent by another transaction
//! resolve nothing. While a batch is unresolved its record keeps every attempt it signed, the
//! exact bytes sent, and every nonce it reserved.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use dash_sdk::platform::transition::batch::{
    BatchAttempt, BatchIntent, PersistedBatchNonces, VerifiedTransactionReceipt,
};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransitionRef, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::split_form::{
    RawStateTransition, StateTransitionForm, StateTransitionInForm,
};
use dpp::state_transition::StateTransition;

use crate::error::{
    pending_batch_recovery_failure_payment_class, PaymentDelivery, PlatformWalletError,
};
use crate::wallet::platform_wallet::WalletId;

/// The most attempts one intent has: the first signature and one legacy-form fallback.
pub const MAX_BATCH_ATTEMPTS: usize = 2;

/// Whether `token` deposits into its token's shielded pool on behalf of the signer alone: a
/// shield, a direct purchase into the pool, or a mint into the pool outside a group action.
/// Such a deposit is recorded under the nonce it was signed with, so a deposit sent on its
/// own does not take that nonce while the batch may still execute.
pub(crate) fn is_pool_deposit(token: &TokenTransition) -> bool {
    match token {
        TokenTransition::Shield(_) | TokenTransition::DirectPurchaseToPool(_) => true,
        TokenTransition::MintToPool(_) => token.base().using_group_info().is_none(),
        _ => false,
    }
}

/// Whether `transition` is a batch with an item that [`is_pool_deposit`].
fn carries_pool_deposit(transition: &StateTransition) -> bool {
    let StateTransition::Batch(batch) = transition else {
        return false;
    };
    batch.transitions_iter().any(|item| match item {
        BatchedTransitionRef::Token(token) => is_pool_deposit(token),
        BatchedTransitionRef::Document(_) | BatchedTransitionRef::Share(_) => false,
    })
}

/// One signed attempt of a batch, as the exact bytes that were sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBatchAttempt {
    /// The transition id: the SHA-256 of `transaction`.
    pub id: [u8; 32],
    /// The transaction bytes.
    pub transaction: Vec<u8>,
    /// The witness sent beside a split-form transaction; `None` in the legacy form.
    pub witness: Option<Vec<u8>>,
}

impl PendingBatchAttempt {
    /// The attempt as the raw transition it was sent as.
    pub fn raw(&self) -> RawStateTransition {
        RawStateTransition {
            transaction: self.transaction.clone(),
            witness: self.witness.clone(),
        }
    }

    /// Whether the attempt was sent in the split or the legacy form.
    pub fn form(&self) -> StateTransitionForm {
        self.raw().form()
    }

    fn of(attempt: &BatchAttempt) -> Self {
        let raw = attempt.raw();
        Self {
            id: attempt.id(),
            transaction: raw.transaction.clone(),
            witness: raw.witness.clone(),
        }
    }
}

/// The consecutive contract nonces a batch reserved on one contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReservedNonces {
    /// The contract the nonces belong to.
    pub contract_id: Identifier,
    /// The first nonce of the range.
    pub first: u64,
    /// The last nonce of the range, `first` for one item.
    pub last: u64,
}

/// What proofs established about a batch so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingBatchState {
    /// Nothing proves what became of the batch: every attempt and every reserved nonce is
    /// kept, and the batch may still be included.
    Unresolved,
    /// A block holds the attempt with `attempt_id`, with the proved result in `receipt`:
    /// code 0 executed every item and consumed every nonce; any other code is a paid
    /// refusal that consumed the first nonce only.
    Included {
        /// The id of the included attempt.
        attempt_id: [u8; 32],
        /// The proved inclusion and result code.
        receipt: VerifiedTransactionReceipt,
    },
    /// The batch's first nonce on at least one of its contracts is proved consumed, which one
    /// is not said, so no attempt of the batch can be
    /// included any more. Which transition consumed it, this batch or another one of the
    /// signer, is not proved.
    FirstNonceConsumed,
}

/// A batch the wallet signed, kept until it is resolved by proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBatch {
    /// The id of the first attempt, which names the intent for its whole life.
    pub intent_id: [u8; 32],
    /// Protocol tables used to sign both attempts. Older stores may not have recorded them.
    pub protocol_version: Option<u32>,
    /// The wallet the signer belongs to.
    pub wallet_id: WalletId,
    /// The identity that signed the batch and pays for it.
    pub identity_id: Identifier,
    /// Every attempt signed for this intent, in signing order: the first one and, after a
    /// `WitnessesForbidden` refusal of a split-form attempt, its one legacy-form fallback.
    /// They share every nonce, so at most one of them is ever included.
    pub attempts: Vec<PendingBatchAttempt>,
    /// The contract of the batch's first item, whose first nonce any inclusion consumes. A
    /// first nonce proved consumed on any of the batch's contracts ends the batch.
    pub first_contract: Identifier,
    /// The nonces the batch reserved, per contract, the first item's contract first.
    pub nonces: Vec<ReservedNonces>,
    /// Nullifiers of the batch's bundle proved spent by another transaction. A fact about the
    /// notes only: it rules out the batch's success, not a paid refusal, so it resolves
    /// nothing and releases no nonce.
    pub notes_spent_elsewhere: Vec<[u8; 32]>,
    /// What the SDK said last of the batch's sends ([`BatchIntent::refused_on_arrival`]):
    /// every one of them ended in a node's refusal on arrival, so no node admitted the batch.
    /// Kept so that the SDK knows it after a restart, and never decided here. `false` from
    /// before a send starts until it ends that way, and in a record kept before this was.
    /// The batch may still execute all the same: only a proof ends it.
    pub refused_on_arrival: bool,
    /// What proofs established about the batch.
    pub state: PendingBatchState,
}

/// Why the wallet could not settle a previously signed batch.
#[derive(Debug, thiserror::Error)]
pub enum PendingBatchRecoveryError {
    #[error("{}", PlatformWalletError::PendingBatchStoreUnavailable)]
    StoreUnavailable,
    #[error("{0}")]
    Lookup(#[source] PlatformWalletError),
    #[error("No pending batch for this wallet, identity and intent")]
    NotFound,
    #[error("{source}")]
    Resolution {
        /// The record as read from the store, before any attempted settlement.
        record: Box<PendingBatch>,
        #[source]
        source: PlatformWalletError,
    },
}

impl PendingBatchRecoveryError {
    pub fn payment_class(&self) -> (PaymentDelivery, bool) {
        pending_batch_recovery_failure_payment_class()
    }

    pub fn payment_delivery(&self) -> PaymentDelivery {
        self.payment_class().0
    }

    pub fn is_retryable(&self) -> bool {
        self.payment_class().1
    }

    /// Whether the batch this recovery was for may still execute, so that its items must not
    /// be signed again: a failed recovery establishes nothing, whatever record it returns.
    pub fn may_still_execute(&self) -> bool {
        self.payment_delivery() != PaymentDelivery::NotSent
    }
}

impl PendingBatch {
    /// A failed write prevents sending the newest attempt. Only an earlier
    /// attempt, sent before a fallback was signed, can still execute.
    pub fn store_failure_payment_class(&self) -> (PaymentDelivery, bool) {
        if self.attempts.len() > 1 {
            (PaymentDelivery::MaybeSent, false)
        } else {
            (PaymentDelivery::NotSent, true)
        }
    }

    /// The record of `intent`, which `identity_id` of `wallet_id` signed: its attempts as sent
    /// and the nonces its items carry.
    pub fn of_intent(
        wallet_id: WalletId,
        identity_id: Identifier,
        intent: &BatchIntent<'_>,
    ) -> Result<Self, PlatformWalletError> {
        let attempts = intent.attempts();
        let first = attempts.first().ok_or_else(|| {
            PlatformWalletError::InvalidParameter("a signed batch has no attempt".to_string())
        })?;
        let StateTransition::Batch(batch) = first.transition().transition() else {
            return Err(PlatformWalletError::InvalidParameter(
                "a signed batch is not a batch transition".to_string(),
            ));
        };
        let first_contract = batch
            .transitions_iter()
            .next()
            .map(|item| item.data_contract_id())
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter("a signed batch has no item".to_string())
            })?;
        let mut nonces: Vec<ReservedNonces> = Vec::new();
        for item in batch.transitions_iter() {
            let contract_id = item.data_contract_id();
            let nonce = item.identity_contract_nonce();
            match nonces.iter_mut().find(|r| r.contract_id == contract_id) {
                Some(range) => {
                    range.first = range.first.min(nonce);
                    range.last = range.last.max(nonce);
                }
                None => nonces.push(ReservedNonces {
                    contract_id,
                    first: nonce,
                    last: nonce,
                }),
            }
        }
        let mut record = Self {
            intent_id: first.id(),
            protocol_version: Some(intent.protocol_version()),
            wallet_id,
            identity_id,
            attempts: Vec::new(),
            first_contract,
            nonces,
            notes_spent_elsewhere: Vec::new(),
            refused_on_arrival: false,
            state: PendingBatchState::Unresolved,
        };
        record.link_attempts(attempts)?;
        Ok(record)
    }

    /// Add the attempts of `attempts` the record does not hold yet: the legacy fallback of a
    /// split-form attempt joins the same intent. Attempts already held are never replaced.
    /// Returns whether one was added.
    pub fn link_attempts(
        &mut self,
        attempts: &[BatchAttempt],
    ) -> Result<bool, PlatformWalletError> {
        let mut added = false;
        for attempt in attempts {
            if self.attempts.iter().any(|held| held.id == attempt.id()) {
                continue;
            }
            if self.attempts.len() >= MAX_BATCH_ATTEMPTS {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "a batch intent holds at most {MAX_BATCH_ATTEMPTS} attempts"
                )));
            }
            self.attempts.push(PendingBatchAttempt::of(attempt));
            added = true;
        }
        Ok(added)
    }

    /// Record that a note of the batch's bundle was proved spent by another transaction.
    /// The batch stays as it is: it can still be included as a paid refusal.
    pub fn record_note_spent_elsewhere(&mut self, nullifier: [u8; 32]) {
        if !self.notes_spent_elsewhere.contains(&nullifier) {
            self.notes_spent_elsewhere.push(nullifier);
        }
    }

    /// Record a proved inclusion of the attempt with `attempt_id`. Ignored for an id the
    /// intent does not hold, and once the batch is resolved.
    pub fn record_inclusion(&mut self, attempt_id: [u8; 32], receipt: VerifiedTransactionReceipt) {
        if self.is_resolved() || !self.attempts.iter().any(|a| a.id == attempt_id) {
            return;
        }
        self.state = PendingBatchState::Included {
            attempt_id,
            receipt,
        };
    }

    /// Record proof that the batch's first nonce on one of its contracts was consumed. Ignored once the batch is
    /// resolved.
    pub fn record_first_nonce_consumed(&mut self) {
        if !self.is_resolved() {
            self.state = PendingBatchState::FirstNonceConsumed;
        }
    }

    /// The reserved nonces as ranges by contract, the form the SDK pins and settles them in.
    pub fn nonce_ranges(&self) -> BTreeMap<Identifier, RangeInclusive<u64>> {
        self.nonces
            .iter()
            .map(|range| (range.contract_id, range.first..=range.last))
            .collect()
    }

    /// The batch as the SDK holds it: its reserved nonces, and what the SDK said last of its
    /// sends.
    pub fn persisted_nonces(&self) -> PersistedBatchNonces {
        PersistedBatchNonces {
            intent_id: self.intent_id,
            identity_id: self.identity_id,
            ranges: self.nonce_ranges(),
            refused_on_arrival: self.refused_on_arrival,
        }
    }

    /// Whether proofs established what became of the batch.
    pub fn is_resolved(&self) -> bool {
        self.state != PendingBatchState::Unresolved
    }

    /// Whether an attempt of the batch may still be included, so that its items must not be
    /// signed again, together or one by one. Only a proof ends it. `false` does not say that
    /// nothing executed: read [`Self::state`]. A batch whose record could not be kept may
    /// never have been sent, which [`WalletBatchError::may_still_execute`] knows and the
    /// record does not.
    ///
    /// [`WalletBatchError::may_still_execute`]: super::WalletBatchError::may_still_execute
    pub fn may_still_execute(&self) -> bool {
        !self.is_resolved()
    }

    /// The nonces the batch still holds: all of them until it is resolved, none after.
    pub fn held_nonces(&self) -> &[ReservedNonces] {
        match self.state {
            PendingBatchState::Unresolved => &self.nonces,
            _ => &[],
        }
    }

    /// The nonces a proved inclusion says this batch consumed, per contract: every nonce of
    /// a success and the first nonce of the first contract for a paid refusal. None while
    /// nothing is proved, and none for a first nonce proved consumed without an inclusion,
    /// which does not say by whom.
    pub fn consumed_nonces(&self) -> Vec<(Identifier, u64)> {
        match self.state {
            PendingBatchState::Included { receipt, .. } if receipt.code == 0 => self
                .nonces
                .iter()
                .flat_map(|range| (range.first..=range.last).map(|n| (range.contract_id, n)))
                .collect(),
            PendingBatchState::Included { .. } => self
                .nonces
                .first()
                .map(|range| (range.contract_id, range.first))
                .into_iter()
                .collect(),
            PendingBatchState::Unresolved | PendingBatchState::FirstNonceConsumed => Vec::new(),
        }
    }
}

/// Where the wallet keeps the batches it signed until they are resolved.
#[async_trait]
pub trait PendingBatchStore: Send + Sync {
    /// Whether what this store keeps outlives the process. Only a durable store holds a
    /// signed batch, and so its nonces, across a restart; a wallet signs a batch on its own
    /// store only with a durable one (`PlatformWallet::pending_batch_store`).
    fn is_durable(&self) -> bool;

    /// Whether this store keeps, with a signed batch, the shielded pool deposits its attempts
    /// carry ([`Self::store_signed_batch`]). A batch with a pool deposit is refused before it
    /// is signed when its store does not.
    fn supports_pool_deposits(&self) -> bool;

    /// Every unresolved batch this store keeps, of every wallet and identity, oldest first.
    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError>;

    /// Keep `batch` as it now stands, replacing the record of the same intent. A resolved
    /// batch is removed instead: nothing about it is left to wait for.
    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError>;

    /// Set [`PendingBatch::refused_on_arrival`] of the kept batch `intent_id` and nothing else
    /// of it, and say whether the store still keeps that batch. A batch settled and removed
    /// meanwhile is not kept again.
    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError>;

    /// The unresolved batches `identity_id` of `wallet_id` signed, oldest first.
    async fn pending_batches(
        &self,
        wallet_id: WalletId,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError>;

    /// Keep `batch`, just signed or given a new attempt, together with the shielded pool
    /// deposits the signed attempts `transitions` carry, under the nonces their items were
    /// signed with, as a deposit sent on its own is recorded before it is sent: both or
    /// neither. Every store says what it does with the deposits, so none drops them by
    /// accident.
    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&StateTransitionInForm],
    ) -> Result<(), PlatformWalletError>;
}

/// The batches an [`InMemoryPendingBatchStore`] keeps, by intent id, each with the order it
/// was first kept in.
type HeldBatches = BTreeMap<[u8; 32], (u64, PendingBatch)>;

/// A [`PendingBatchStore`] that keeps batches for the life of the process only: not durable,
/// and without pool deposits. For a caller that passes its store to each batch call and keeps
/// what it needs across restarts itself, and for tests.
#[derive(Debug, Default)]
pub struct InMemoryPendingBatchStore {
    batches: Mutex<HeldBatches>,
}

impl InMemoryPendingBatchStore {
    /// The held batches. Every change under the lock is a single insert or removal, so a
    /// holder that panicked left the map whole and its lock is taken over.
    fn lock(&self) -> MutexGuard<'_, HeldBatches> {
        self.batches.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl PendingBatchStore for InMemoryPendingBatchStore {
    fn is_durable(&self) -> bool {
        false
    }

    fn supports_pool_deposits(&self) -> bool {
        false
    }

    async fn unresolved_batches(&self) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        let batches = self.lock();
        let mut held: Vec<&(u64, PendingBatch)> = batches.values().collect();
        held.sort_by_key(|(order, _)| *order);
        Ok(held.into_iter().map(|(_, b)| b.clone()).collect())
    }

    async fn store_pending_batch(&self, batch: &PendingBatch) -> Result<(), PlatformWalletError> {
        let mut batches = self.lock();
        if batch.is_resolved() {
            batches.remove(&batch.intent_id);
            return Ok(());
        }
        let order = batches
            .get(&batch.intent_id)
            .map(|(order, _)| *order)
            .unwrap_or_else(|| {
                batches
                    .values()
                    .map(|(order, _)| order + 1)
                    .max()
                    .unwrap_or_default()
            });
        batches.insert(batch.intent_id, (order, batch.clone()));
        Ok(())
    }

    async fn set_refused_on_arrival(
        &self,
        intent_id: [u8; 32],
        refused_on_arrival: bool,
    ) -> Result<bool, PlatformWalletError> {
        let mut batches = self.lock();
        let kept = batches.get_mut(&intent_id);
        Ok(kept
            .map(|(_, batch)| batch.refused_on_arrival = refused_on_arrival)
            .is_some())
    }

    /// Memory holds no token pools: a deposit is recorded only where the pool's notes are
    /// kept, the shielded store. A batch carrying one is refused rather than kept without its
    /// deposit.
    async fn store_signed_batch(
        &self,
        batch: &PendingBatch,
        transitions: &[&StateTransitionInForm],
    ) -> Result<(), PlatformWalletError> {
        if transitions
            .iter()
            .any(|signed| carries_pool_deposit(signed.transition()))
        {
            return Err(PlatformWalletError::InvalidParameter(
                "a batch with a shielded pool deposit is kept only by the shielded store, \
                 which records the deposit under its nonce"
                    .into(),
            ));
        }
        self.store_pending_batch(batch).await
    }

    async fn pending_batches(
        &self,
        wallet_id: WalletId,
        identity_id: Identifier,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        let batches = self.lock();
        let mut held: Vec<&(u64, PendingBatch)> = batches
            .values()
            .filter(|(_, b)| b.wallet_id == wallet_id && b.identity_id == identity_id)
            .collect();
        held.sort_by_key(|(order, _)| *order);
        Ok(held.into_iter().map(|(_, b)| b.clone()).collect())
    }
}
