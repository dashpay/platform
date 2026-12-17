//! One atomic batch of several document and token items, signed by one identity of the wallet.
//!
//! The SDK's `BatchBuilder` builds, reserves nonces, signs, checks the floor, sends and
//! verifies; the wallet chooses the signing key, keeps every signed attempt until proofs
//! resolve it ([`PendingBatch`]) and applies the proved signer balance to its own state.

use dash_sdk::platform::transition::batch::{
    BatchBuilder, BatchBundleSigner, BatchError, BatchIntent, BatchItem, BatchResult,
    DocumentAction, SplitBatchTransport, VerifiedTransactionReceipt, VerifiedWait,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::status_by_hash::TransitionStatusByHash;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use tracing::warn;

use super::super::document::SignerRef;
use super::super::key_selection::{batch_signing_key, SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::pending::{PendingBatch, PendingBatchStore};
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

/// The fewest items a batch call takes. One item keeps the typed result of its single-item
/// call, which a batch result does not carry.
pub const MIN_BATCH_ITEMS: usize = 2;

/// The purposes a batch signing key may have: a `TRANSFER` key signs single-item batches only,
/// so a batch of several items is signed by an `AUTHENTICATION` key.
pub const BATCH_SIGNING_PURPOSES: [Purpose; 1] = [Purpose::AUTHENTICATION];

/// A split-form relay and the verified witness limit of the height it aims at.
#[derive(Clone, Copy)]
pub struct SplitBatchRelay<'r> {
    /// Sends the transaction and its witness together.
    pub relay: &'r dyn SplitBatchTransport,
    /// The verified, positive `block.max_witness_bytes` for the target height.
    pub verified_max_witness_bytes: u64,
}

/// How a batch travels besides its items.
#[derive(Clone, Copy, Default)]
pub struct BatchSubmitOptions<'r> {
    /// Put settings: the fee increase and the request settings.
    pub settings: Option<PutSettings>,
    /// The holder of the Orchard signing material, required by a batch with a shielded
    /// bundle.
    pub bundle_signer: Option<&'r dyn BatchBundleSigner>,
    /// A split-form relay. Without one the batch is sent in the legacy form.
    pub split: Option<SplitBatchRelay<'r>>,
}

/// A batch the network executed, in its two parts, and the wallet's record of it.
#[derive(Debug)]
pub struct WalletBatchOutcome {
    /// The verified final state and, when the node sent one, the receipt that proves
    /// execution.
    pub result: BatchResult,
    /// The wallet's record of the intent: resolved when the receipt proved inclusion, and
    /// still kept unresolved otherwise.
    pub intent: PendingBatch,
}

/// Why a batch call returned no result.
#[derive(Debug, thiserror::Error)]
pub enum WalletBatchError {
    /// Stopped by the wallet before anything was sent: an input it refused, a key it could
    /// not choose, a balance it could not read, or a record of the signed batch it could not
    /// keep. In that last case the batch was signed but never sent, and this process's SDK
    /// does not hand out the nonces it reserved again; a restarted SDK does not know them.
    #[error(transparent)]
    Wallet(#[from] PlatformWalletError),
    /// The SDK's typed batch error. `intent` is absent when the batch was refused before
    /// it was signed, so nothing was sent and no nonce is held. When present, the batch was
    /// signed: unless its state is resolved it may still be included, and its nonces stay
    /// reserved.
    #[error("{error}")]
    Batch {
        /// The SDK's error.
        error: BatchError,
        /// The wallet's record of the signed intent.
        intent: Option<Box<PendingBatch>>,
    },
}

/// The key a batch needs: the security levels every item admits, and one bounds scope per
/// item.
pub(super) struct BatchKeyRequirement<'d> {
    pub(super) levels: Vec<SecurityLevel>,
    pub(super) scopes: Vec<SigningScope<'d>>,
}

impl<'d> BatchKeyRequirement<'d> {
    /// The highest level any item demands, and `CRITICAL` as soon as one item is a token
    /// action: the levels left are those every item admits.
    pub(super) fn of(items: &'d [BatchItem<'_>]) -> Self {
        let mut levels = vec![
            SecurityLevel::CRITICAL,
            SecurityLevel::HIGH,
            SecurityLevel::MEDIUM,
        ];
        let mut scopes = Vec::with_capacity(items.len());
        for item in items {
            match item {
                BatchItem::Document {
                    action,
                    document_type,
                    ..
                } => {
                    let admitted = document_type
                        .security_level_requirement()
                        .document_signing_levels();
                    levels.retain(|level| admitted.contains(level));
                    scopes.push(match action {
                        DocumentAction::Create { .. } => SigningScope::DocumentCreate {
                            document_type: *document_type,
                        },
                        _ => SigningScope::DocumentType {
                            contract_id: document_type.data_contract_id(),
                            document_type_name: document_type.name(),
                        },
                    });
                }
                BatchItem::Token(token) => {
                    levels.retain(|level| *level == SecurityLevel::CRITICAL);
                    scopes.push(SigningScope::Token {
                        contract_id: token.base().data_contract_id(),
                        position: token.base().token_contract_position(),
                    });
                }
            }
        }
        Self { levels, scopes }
    }
}

/// A signed batch of one identity of the wallet, with the record the wallet keeps of it.
///
/// Keep it across a timeout, a node's refusal or a lost connection: it holds both attempts
/// and the nonces they share, and every step keeps the record in the store it was signed
/// with. Dropping it never returns a nonce to the SDK.
#[must_use]
pub struct WalletBatch<'w> {
    wallet: &'w IdentityWallet,
    intent: BatchIntent<'w>,
    record: PendingBatch,
    store: &'w dyn PendingBatchStore,
}

impl IdentityWallet {
    /// Sign `items` as one atomic batch of `identity_id`, in wire order, and keep the signed
    /// attempt and its nonces in `store` before anything is sent.
    ///
    /// The signing key is the wallet's own choice: an `AUTHENTICATION` key at the highest
    /// level any item demands (`CRITICAL` as soon as one item is a token action), whose
    /// contract bounds cover every item. A `TRANSFER` key never signs a batch of several
    /// items. The signer's proved credit balance is read for the SDK's floor check.
    /// Contracts the items name must be known to the SDK's context provider, which verifies
    /// the proofs.
    pub async fn prepare_batch<'w, S>(
        &'w self,
        identity_id: &Identifier,
        items: Vec<BatchItem<'_>>,
        signer: &S,
        options: BatchSubmitOptions<'_>,
        store: &'w dyn PendingBatchStore,
    ) -> Result<WalletBatch<'w>, WalletBatchError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        if items.len() < MIN_BATCH_ITEMS {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "a batch takes at least {MIN_BATCH_ITEMS} items; send one item with its own call"
            ))
            .into());
        }
        let key = self
            .select_batch_signing_key(identity_id, &items, signer)
            .await?;
        let balance = IdentityBalance::fetch(&self.sdk, *identity_id)
            .await
            .map_err(PlatformWalletError::Sdk)?
            .ok_or(PlatformWalletError::IdentityBalanceUnavailable(
                *identity_id,
            ))?;

        let mut builder = BatchBuilder::new(*identity_id, balance);
        if let Some(settings) = options.settings {
            builder = builder.with_settings(settings);
        }
        if let Some(split) = options.split {
            builder = builder.with_verified_max_witness_bytes(split.verified_max_witness_bytes);
        }
        for item in items {
            builder = builder.with_item(item);
        }
        let intent = builder
            .build(&self.sdk, &key, &SignerRef(signer), options.bundle_signer)
            .await
            .map_err(|error| WalletBatchError::Batch {
                error,
                intent: None,
            })?;

        // Kept, with its pool deposits in the same write, before anything is sent: a record
        // that cannot be written stops the batch here and leaves nothing behind.
        let record = PendingBatch::of_intent(self.wallet_id, *identity_id, &intent)?;
        let signed: Vec<_> = intent
            .attempts()
            .iter()
            .map(|attempt| attempt.transition())
            .collect();
        store.store_signed_batch(&record, &signed).await?;
        Ok(WalletBatch {
            wallet: self,
            intent,
            record,
            store,
        })
    }

    /// Sign, send and wait for `items` as one atomic batch of `identity_id`: the whole of
    /// [`Self::prepare_batch`], [`WalletBatch::submit`] and [`WalletBatch::wait`].
    ///
    /// A node's refusal or a wait without a receipt leaves the batch unresolved and its
    /// nonces reserved; its record stays in `store` until [`Self::resolve_pending_batch`]
    /// or a later proof resolves it. The SDK never sends the items one by one.
    pub async fn submit_batch<S>(
        &self,
        identity_id: &Identifier,
        items: Vec<BatchItem<'_>>,
        signer: &S,
        options: BatchSubmitOptions<'_>,
        store: &dyn PendingBatchStore,
    ) -> Result<WalletBatchOutcome, WalletBatchError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let mut batch = self
            .prepare_batch(identity_id, items, signer, options, store)
            .await?;
        if let Err(error) = batch
            .submit(signer, options.bundle_signer, options.split)
            .await
        {
            return Err(WalletBatchError::Batch {
                error,
                intent: Some(Box::new(batch.into_record())),
            });
        }
        match batch.wait().await {
            Ok(result) => Ok(WalletBatchOutcome {
                result,
                intent: batch.into_record(),
            }),
            Err(error) => Err(WalletBatchError::Batch {
                error,
                intent: Some(Box::new(batch.into_record())),
            }),
        }
    }

    /// Look for a proved inclusion of any attempt of `batch`, by its transition id, and keep
    /// what was found in `store`. A batch no proved block holds stays unresolved: the node's
    /// word about the mempool resolves nothing, and a proved first-nonce barrier is not looked
    /// for here. Returns the record as it now stands.
    ///
    /// For a record read back from `store`, after the [`WalletBatch`] that signed it is gone.
    /// While that handle is still in use, resolve through it instead: its next step writes its
    /// own record back over this one.
    pub async fn resolve_pending_batch(
        &self,
        mut batch: PendingBatch,
        store: &dyn PendingBatchStore,
    ) -> Result<PendingBatch, PlatformWalletError> {
        if batch.is_resolved() {
            return Ok(batch);
        }
        for attempt in batch.attempts.clone() {
            if let TransitionStatusByHash::InBlock {
                block_height,
                transaction,
                ..
            } = self
                .sdk
                .state_transition_status_by_hash(attempt.id, None)
                .await?
            {
                batch.record_inclusion(
                    attempt.id,
                    VerifiedTransactionReceipt {
                        block_height,
                        code: transaction.code,
                        gas_used: transaction.gas_used,
                    },
                );
                break;
            }
        }
        store.store_pending_batch(&batch).await?;
        Ok(batch)
    }

    pub(super) async fn select_batch_signing_key<S>(
        &self,
        identity_id: &Identifier,
        items: &[BatchItem<'_>],
        signer: &S,
    ) -> Result<IdentityPublicKey, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey>,
    {
        let identity = {
            let wm = self.wallet_manager.read().await;
            self.current_wallet_info(&wm)?
                .identity_manager
                .wallet_identity(&self.wallet_id, identity_id)
                .map(|managed| managed.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };
        let requirement = BatchKeyRequirement::of(items);
        let stopped = self.sdk.stopped_key_types();
        batch_signing_key(
            &identity,
            signer,
            &BATCH_SIGNING_PURPOSES,
            &requirement.levels,
            &WALLET_SIGNING_KEY_TYPES,
            &requirement.scopes,
            &stopped,
        )?
        .cloned()
        .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: *identity_id,
            purposes: BATCH_SIGNING_PURPOSES.to_vec(),
            security_levels: requirement.levels.clone(),
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a batch of {} items", items.len()),
        })
    }
}

impl WalletBatch<'_> {
    /// The wallet's record of the batch as it now stands.
    pub fn record(&self) -> &PendingBatch {
        &self.record
    }

    /// The record, once the caller is done with the batch. An unresolved record stays in
    /// the store it was signed with.
    pub fn into_record(self) -> PendingBatch {
        self.record
    }

    /// Send the latest signed attempt, the same bytes on every call. A split-form attempt a
    /// node refuses with `WitnessesForbidden` is signed once more in the legacy form, with
    /// the same items and nonces, and that attempt is linked to the same intent and kept;
    /// a confirming signer of a split-form group pool action never falls back. A refusal of
    /// any kind resolves nothing.
    pub async fn submit<S>(
        &mut self,
        signer: &S,
        bundle_signer: Option<&dyn BatchBundleSigner>,
        split: Option<SplitBatchRelay<'_>>,
    ) -> Result<(), BatchError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let submitted = self
            .intent
            .submit(
                &SignerRef(signer),
                bundle_signer,
                split.map(|split| split.relay),
            )
            .await;
        self.link_fallback().await;
        if submitted.is_err() {
            self.settle().await;
        }
        submitted
    }

    /// Wait for the latest attempt's verified outcome, in its two parts, and keep what it
    /// proved. A proved inclusion resolves the batch; an answer without a receipt leaves it
    /// unresolved. The signer's proved balance is applied to the wallet.
    pub async fn wait(&mut self) -> Result<BatchResult, BatchError> {
        let waited = self.intent.wait().await;
        self.settle().await;
        let result = waited?;
        self.wallet
            .persist_proven_owner_balance(
                &self.record.identity_id,
                result.owner_balance,
                result.metadata.clone(),
            )
            .await;
        Ok(result)
    }

    /// Wait on the attempt at `index` of [`PendingBatch::attempts`], and keep what it proved.
    pub async fn wait_for_attempt(&mut self, index: usize) -> Result<VerifiedWait, BatchError> {
        let waited = self.intent.wait_for_attempt(index).await;
        self.settle().await;
        waited
    }

    /// Ask for a proved inclusion of either attempt by its transition id, and keep what it
    /// proved.
    pub async fn resolve_by_hash(
        &mut self,
    ) -> Result<Option<VerifiedTransactionReceipt>, BatchError> {
        let resolved = self.intent.resolve_by_hash().await;
        self.settle().await;
        resolved
    }

    /// Check the proved nonce window of the batch's first contract: a first nonce proved
    /// consumed resolves the batch, since no attempt can be included any more. A proved
    /// nonce still unused resolves nothing.
    pub async fn reconcile(&mut self) {
        self.settle().await;
    }

    /// Record that a note of the batch's bundle was proved spent by another transaction.
    /// The batch stays unresolved, with every attempt and nonce: it can still be included as
    /// a paid refusal.
    pub async fn record_note_spent_elsewhere(
        &mut self,
        nullifier: [u8; 32],
    ) -> Result<(), PlatformWalletError> {
        self.record.record_note_spent_elsewhere(nullifier);
        self.store.store_pending_batch(&self.record).await
    }

    /// Link and keep a legacy-form fallback the SDK's submit signed and sent. It can only be
    /// kept once that call returns, since the SDK signs and sends it in one call.
    async fn link_fallback(&mut self) {
        match self.record.link_attempts(self.intent.attempts()) {
            Ok(true) => {
                let fallback: Vec<_> = self
                    .intent
                    .attempts()
                    .last()
                    .map(|attempt| attempt.transition())
                    .into_iter()
                    .collect();
                if let Err(e) = self.store.store_signed_batch(&self.record, &fallback).await {
                    warn!(error = %e, "the fallback attempt of a sent batch could not be kept");
                }
            }
            Ok(false) => {}
            Err(e) => warn!(error = %e, "a batch attempt could not be linked to its intent"),
        }
    }

    /// Bring the record in line with what the intent proved, and keep it: a proved inclusion
    /// resolves it, and so does a first nonce proved consumed. Only proved usable nonces
    /// return to the SDK's allocator, which the SDK's reconciliation decides.
    async fn settle(&mut self) {
        if let Some((attempt_id, receipt)) = self.intent.resolution() {
            self.record.record_inclusion(attempt_id, receipt);
        }
        if let Err(e) = self.intent.reconcile_nonces().await {
            warn!(error = %e, "batch nonces could not be reconciled; all stay reserved");
        }
        if self.intent.is_resolved() && self.intent.resolution().is_none() {
            self.record.record_first_nonce_consumed();
        }
        keep(self.store, &self.record).await;
    }
}

/// Keep `record` after something was sent. A failure is logged and not returned: the batch's
/// outcome is already decided and is reported either way, and the record left behind errs on
/// the side of holding more than needed.
async fn keep(store: &dyn PendingBatchStore, record: &PendingBatch) {
    if let Err(e) = store.store_pending_batch(record).await {
        warn!(error = %e, "the record of a sent batch could not be kept");
    }
}
