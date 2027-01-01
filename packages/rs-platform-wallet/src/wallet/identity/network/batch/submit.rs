//! One atomic batch of several document and token items, signed by one identity of the wallet.
//!
//! The SDK's `BatchBuilder` builds, reserves nonces, signs, checks the floor, sends and
//! verifies; the wallet chooses the signing key, keeps every signed attempt until proofs
//! resolve it ([`PendingBatch`]) and applies the proved signer balance to its own state.

use dash_sdk::dapi_client::TenderdashErrorCode;
use dash_sdk::platform::transition::batch::{
    BatchBuilder, BatchBundleSigner, BatchError, BatchIntent, BatchItem, BatchNonceResolution,
    DocumentAction, SplitBatchTransport, VerifiedTransactionReceipt,
};
use dash_sdk::platform::transition::broadcast::StateTransitionWaitResult;
use dash_sdk::platform::transition::broadcast_request::decode_submission;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use tokio::sync::OwnedMutexGuard;
use tracing::warn;

use super::super::key_selection::{batch_signing_key, SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::super::signing_key::SignerRef;
use super::attached::other_store_error;
use super::pending::{is_pool_deposit, PendingBatch, PendingBatchState, PendingBatchStore};
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::wallet::identity::network::IdentityWallet;

/// The fewest items a batch call takes. A single item has its own typed proof
/// result instead of a merged batch snapshot.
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
    /// Optional relay override. By default the SDK uses the active network version and DAPI.
    pub split: Option<SplitBatchRelay<'r>>,
}

/// A batch the network executed, in its two parts, and the wallet's record of it.
#[derive(Debug)]
pub struct WalletBatchOutcome {
    /// The verified final state and, when the node sent one, the receipt that proves
    /// execution.
    pub result: StateTransitionWaitResult,
    /// The wallet's record of the intent: resolved when the receipt proved inclusion, and
    /// still kept unresolved otherwise.
    pub intent: PendingBatch,
}

/// Why a batch call returned no result.
#[derive(Debug, thiserror::Error)]
pub enum WalletBatchError {
    /// Stopped by the wallet before anything was sent: an input it refused, a key it could
    /// not choose, a balance or a stored batch it could not read. No step that can follow a
    /// send returns it, so the failure is [`PaymentDelivery::NotSent`] whatever the class of
    /// the error inside.
    #[error(transparent)]
    Wallet(#[from] PlatformWalletError),
    /// Signed, not kept, never sent: the record of the batch's newest attempt could not be
    /// written, so that attempt was not sent. `intent` is the record with that attempt
    /// included; this SDK keeps the batch's nonces pinned. With one attempt nothing of the
    /// batch was sent, and its items may be signed again under new nonces. With two, the
    /// first was sent and may still execute: keep the record
    /// ([`PendingBatchStore::store_signed_batch`]) before sending anything of it, or settle
    /// it with [`IdentityWallet::resolve_pending_batch`], and never sign its items again.
    #[error("the signed batch could not be kept: {error}")]
    NotStored {
        /// The store's error.
        error: PlatformWalletError,
        /// The wallet's record of the signed intent.
        intent: Box<PendingBatch>,
    },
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

impl WalletBatchError {
    /// The record of the signed batch this failure leaves, if the batch was signed.
    pub fn signed_intent(&self) -> Option<&PendingBatch> {
        match self {
            Self::Wallet(_) => None,
            Self::NotStored { intent, .. } => Some(intent),
            Self::Batch { intent, .. } => intent.as_deref(),
        }
    }

    /// Whether the batch may have left the wallet, and whether the same call may be run again.
    ///
    /// The step that failed decides, which the error inside cannot know: an SDK error alone
    /// reads as possibly sent, also when it is the read of the signer's balance before
    /// anything is signed. A signed batch that reached a node stays
    /// [`PaymentDelivery::MaybeSent`] for good, also after a block refused it, and is never
    /// retryable: running the call again would sign a second batch beside it. Whether it can
    /// still execute is [`Self::may_still_execute`]'s to say.
    pub fn payment_class(&self) -> (PaymentDelivery, bool) {
        match self {
            Self::Wallet(error) => (PaymentDelivery::NotSent, error.is_retryable()),
            Self::NotStored { intent, .. } => intent.store_failure_payment_class(),
            Self::Batch {
                intent: Some(_), ..
            } => (PaymentDelivery::MaybeSent, false),
            Self::Batch { intent: None, .. } => (PaymentDelivery::NotSent, true),
        }
    }

    /// Whether the batch was signed and no attempt of it ever left the wallet, so that it
    /// cannot execute although its record is unresolved.
    pub fn never_sent(&self) -> bool {
        self.signed_intent().is_some() && self.payment_class().0 == PaymentDelivery::NotSent
    }

    /// Whether the batch may still execute, so that its items must not be signed again,
    /// together or one by one: it may have been sent and no proof resolved it. The one answer
    /// for every host. `false` does not say that nothing executed: read the state of
    /// [`Self::signed_intent`].
    pub fn may_still_execute(&self) -> bool {
        self.payment_class().0 != PaymentDelivery::NotSent
            && self
                .signed_intent()
                .is_none_or(PendingBatch::may_still_execute)
    }
}

/// A [`BatchError`] as the wallet error a reconciliation step returns.
fn wallet_error(error: BatchError) -> PlatformWalletError {
    match error {
        BatchError::Sdk(error) => PlatformWalletError::Sdk(*error),
        error => PlatformWalletError::InvalidParameter(error.to_string()),
    }
}

/// The failure to write the record of `batch` before a send that was then not started. Earlier
/// sends may have shown the batch to a node, so it may still execute.
fn not_sent_again(error: PlatformWalletError, batch: PendingBatch) -> WalletBatchError {
    WalletBatchError::Batch {
        error: BatchError::from(dash_sdk::Error::Generic(format!(
            "the batch was not sent: its record could not be written: {error}"
        ))),
        intent: Some(Box::new(batch)),
    }
}

/// The key a batch needs: the security levels every item admits, and the bounds scopes of
/// every item, one for what it acts on and one more for a token of another contract it pays in.
pub(super) struct BatchKeyRequirement<'d> {
    pub(super) levels: Vec<SecurityLevel>,
    pub(super) scopes: Vec<SigningScope<'d>>,
}

impl<'d> BatchKeyRequirement<'d> {
    /// The highest level any item demands, and `CRITICAL` as soon as one item is a token
    /// action or pays in another contract's token: the levels left are those every item admits.
    /// The payment rule starts at protocol version 16, and no earlier version admits a batch of
    /// several items, the only kind signed here, so it holds whatever the network runs.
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
                    payment,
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
                    // A token cost paid in another contract's token asks for a key that could
                    // transfer that token.
                    if let Some((contract_id, position)) = payment.as_ref().and_then(|payment| {
                        payment.external_token_payment(document_type.data_contract_id())
                    }) {
                        levels.retain(|level| *level == SecurityLevel::CRITICAL);
                        scopes.push(SigningScope::Token {
                            contract_id,
                            position,
                        });
                    }
                }
                BatchItem::Token(token) => {
                    levels.retain(|level| *level == SecurityLevel::CRITICAL);
                    scopes.push(SigningScope::Token {
                        contract_id: token.base().data_contract_id(),
                        position: token.base().token_contract_position(),
                    });
                }
                // A batch carrying a fee share item takes a CRITICAL key, as dpp has it.
                BatchItem::Share(share) => {
                    levels.retain(|level| *level == SecurityLevel::CRITICAL);
                    scopes.push(SigningScope::FeeShares {
                        contract_id: share.data_contract_id(),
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
    /// level any item demands (`CRITICAL` as soon as one item is a token action or pays in
    /// another contract's token), whose contract bounds cover every item and every token of
    /// another contract an item pays in. A `TRANSFER` key never signs a batch of several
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
        // A pool deposit is recorded with the batch under the nonce it is signed with, which
        // holds that nonce against a deposit sent on its own: a store that cannot record it
        // does not get such a batch.
        if !store.supports_pool_deposits()
            && items
                .iter()
                .any(|item| matches!(item, BatchItem::Token(token) if is_pool_deposit(token)))
        {
            return Err(PlatformWalletError::InvalidParameter(
                "a batch with a shielded pool deposit is kept only by the shielded store, which \
                 records the deposit under its nonce"
                    .into(),
            )
            .into());
        }
        // A store other than the one attached to the wallet keeps no new batch: refused before
        // anything is signed.
        if self.operations.attached_batch_store.keeps_elsewhere(store) {
            return Err(other_store_error().into());
        }
        // A batch kept before a restart still holds its nonces: none is handed out again.
        self.restore_pending_batch_nonces(identity_id, store)
            .await?;
        let key = self
            .select_batch_signing_key(identity_id, &items, signer)
            .await?;
        let balance = IdentityBalance::fetch(&self.core.sdk, *identity_id)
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
            .build(
                &self.core.sdk,
                &key,
                &SignerRef(signer),
                options.bundle_signer,
            )
            .await
            .map_err(|error| WalletBatchError::Batch {
                error,
                intent: None,
            })?;

        // Kept, with its pool deposits in the same write, before anything is sent. Its nonces
        // are pinned as a batch restored after a restart would be, so a record that cannot be
        // written stops the batch here, unsent, and returns it with its nonces held.
        let mut record = PendingBatch::of_intent(*self.wallet_id(), *identity_id, &intent)?;
        let _sending = self
            .operations
            .attached_batch_store
            .sending(record.intent_id)
            .await;
        self.core
            .sdk
            .pin_persisted_batch_nonces(&record.persisted_nonces());
        // The same items signed again over the nonces a refused batch lent can be the same
        // bytes, and so the same batch: its record keeps every attempt signed for it.
        let signed_before = match self.kept_record(store, &record).await {
            Ok(kept) => kept,
            // Whether a node saw it before is not known.
            Err(error) => return Err(not_sent_again(error, record)),
        };
        if let Some(kept) = &signed_before {
            record = PendingBatch {
                refused_on_arrival: false,
                ..kept.clone()
            };
            if let Err(error) = record.link_attempts(intent.attempts()) {
                return Err(not_sent_again(error, record));
            }
        }
        let signed: Vec<_> = intent
            .attempts()
            .iter()
            .map(|attempt| attempt.transition())
            .collect();
        if let Err(error) = self.write_record(store, &record, Some(&signed)).await {
            if let Some(kept) = signed_before {
                // A node saw this batch when it refused it, so it may still execute: not
                // `NotStored`, which says that nothing of it was ever sent.
                return Err(not_sent_again(error, kept));
            }
            return Err(WalletBatchError::NotStored {
                error,
                intent: Box::new(record),
            });
        }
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
        batch
            .submit(signer, options.bundle_signer, options.split)
            .await?;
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

    /// Pin, in the SDK, the nonces of every unresolved batch `identity_id` signed that
    /// `store` keeps, so neither allocator hands any of them out while the batch may still
    /// execute: after a restart the SDK knows nothing of them otherwise. Which of them no
    /// node admitted goes with them ([`PendingBatch::refused_on_arrival`]), and what follows
    /// from it is the SDK's rule, not the wallet's: the first nonce of such a batch is lent to
    /// the identity's next transition on that contract. Pinning a batch again changes nothing.
    /// [`Self::prepare_batch`] does this before it reserves nonces. Returns the batches.
    pub async fn restore_pending_batch_nonces(
        &self,
        identity_id: &Identifier,
        store: &dyn PendingBatchStore,
    ) -> Result<Vec<PendingBatch>, PlatformWalletError> {
        let batches = store
            .pending_batches(*self.wallet_id(), *identity_id)
            .await?;
        for batch in batches.iter().filter(|batch| !batch.is_resolved()) {
            self.core
                .sdk
                .pin_persisted_batch_nonces(&batch.persisted_nonces());
        }
        Ok(batches)
    }

    /// Resend the latest durable attempt after restart without a signer.
    /// Only records without a construction version need SDK version discovery.
    /// A committed hint triggers proof reconciliation and never settles a record
    /// by itself. Other acknowledgements leave it pending for resolution.
    ///
    /// This path has no signer. If the only stored attempt is split and the
    /// node definitely refuses witnesses, the error is returned without
    /// replacing it. The nonce range stays pinned until a proof establishes
    /// inclusion or consumption of a first nonce. Retry the same bytes once
    /// witnesses are accepted. Only a live [`WalletBatch`] with its signer
    /// can create and persist a legacy fallback.
    ///
    /// Even a local recovery failure leaves delivery of the earlier signed
    /// attempt uncertain. Reconcile it before initiating another payment.
    pub async fn retry_pending_batch(
        &self,
        identity_id: &Identifier,
        intent_id: [u8; 32],
        store: &dyn PendingBatchStore,
    ) -> Result<PendingBatch, PlatformWalletError> {
        self.retry_stored_attempt(identity_id, intent_id, store)
            .await
            .map_err(|error| PlatformWalletError::PendingBatchResolution(Box::new(error)))
    }

    async fn retry_stored_attempt(
        &self,
        identity_id: &Identifier,
        intent_id: [u8; 32],
        store: &dyn PendingBatchStore,
    ) -> Result<PendingBatch, PlatformWalletError> {
        // From the read of the record to the write of what this send ended with.
        let sending = self
            .operations
            .attached_batch_store
            .sending(intent_id)
            .await;
        let mut batch = self
            .restore_pending_batch_nonces(identity_id, store)
            .await?
            .into_iter()
            .find(|batch| batch.intent_id == intent_id && !batch.is_resolved())
            .ok_or_else(|| {
                PlatformWalletError::InvalidParameter("no unresolved batch for this intent".into())
            })?;
        let attempt = batch
            .attempts
            .last()
            .ok_or_else(|| PlatformWalletError::InvalidParameter("missing batch attempt".into()))?;
        let raw = attempt.raw();
        let sdk = &self.core.sdk;
        let version = match batch.protocol_version {
            Some(number) => PlatformVersion::get(number).map_err(|_| {
                PlatformWalletError::InvalidParameter(format!(
                    "unknown stored batch protocol version {number}"
                ))
            })?,
            None => sdk.retained_submission_version(&raw, None).await?,
        };
        let transition = decode_submission(&raw, version)?;
        if raw.id() != attempt.id
            || batch.attempts.first().map(|first| first.id) != Some(intent_id)
            || !matches!(transition, StateTransition::Batch(_))
            || transition.owner_id() != Some(*identity_id)
        {
            return Err(PlatformWalletError::InvalidParameter(
                "invalid stored batch attempt".into(),
            ));
        }
        let lifecycle = self.core.generation_payment_guard().await;
        if !self.core.is_current_generation().await {
            return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                self.wallet_id(),
            )));
        }
        let admitted = self
            .operations
            .attached_batch_store
            .admit(store, &batch)
            .await?;
        // A node may hold the batch from here on: the record says so before anything is sent,
        // so that a restart in between does not have its first nonce lent.
        let mut nonces = batch.persisted_nonces();
        if !store.set_refused_on_arrival(batch.intent_id, false).await? {
            return Err(PlatformWalletError::InvalidParameter(
                "the batch was settled before it was sent again".into(),
            ));
        }
        let result = sdk
            .resend_persisted_batch(&mut nonces, &raw, None, version)
            .await;
        // What the SDK now knows of all the batch's sends. A record that cannot be written
        // keeps saying that a node may hold the batch, which holds more after a restart, never
        // less. One a proof settled meanwhile stays removed.
        batch.refused_on_arrival = nonces.refused_on_arrival;
        if let Err(error) = store
            .set_refused_on_arrival(batch.intent_id, nonces.refused_on_arrival)
            .await
        {
            warn!(%error, "how the sends of a batch ended could not be kept");
        }
        drop(admitted);
        drop(lifecycle);
        drop(sending);
        match result {
            Ok(()) => Ok(batch),
            Err(error)
                if error.tenderdash_code() == Some(TenderdashErrorCode::TxAlreadyCommitted) =>
            {
                self.settle_pending_batch(batch, store).await
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Settle `batch`, a record read back from `store`, by proof, and keep what was found.
    ///
    /// Either attempt proved in a block resolves it (`Included`, with the code and gas the
    /// block proves); otherwise the batch's first nonce on one of its contracts proved
    /// consumed resolves it (`FirstNonceConsumed`): no attempt can be included any more. Only
    /// nonces proved usable at or above that height return to the SDK; until then they stay
    /// pinned. A batch neither proof resolves stays unresolved: the node's word about its
    /// mempool resolves nothing. When the barrier does not resolve the batch and a lookup by hash failed, that
    /// failure is returned, since an inclusion may have been missed.
    ///
    /// The record leaves `store` only once its nonces are settled: a nonce proof that fails
    /// or is older than the inclusion returns its error with the record still kept, and a
    /// later call settles it, returning no nonce twice.
    ///
    /// The record is read from `store` again, so an attempt signed since `batch` was read is
    /// looked up too. A [`WalletBatch`] of it still in use finds the settled record gone, and
    /// writes nothing back.
    pub async fn resolve_pending_batch(
        &self,
        batch: PendingBatch,
        store: &dyn PendingBatchStore,
    ) -> Result<PendingBatch, PlatformWalletError> {
        self.settle_pending_batch(batch, store)
            .await
            .map_err(|error| PlatformWalletError::PendingBatchResolution(Box::new(error)))
    }

    async fn settle_pending_batch(
        &self,
        mut batch: PendingBatch,
        store: &dyn PendingBatchStore,
    ) -> Result<PendingBatch, PlatformWalletError> {
        if batch.is_resolved() {
            return Ok(batch);
        }
        let _sending = self
            .operations
            .attached_batch_store
            .sending(batch.intent_id)
            .await;
        if let Some(kept) = self.kept_record(store, &batch).await? {
            batch = kept;
        }
        let nonces = batch.persisted_nonces();
        self.core.sdk.pin_persisted_batch_nonces(&nonces);
        let lookup_failure = self.look_up_inclusion(&mut batch, &[]).await;
        let inclusion = match batch.state {
            PendingBatchState::Included { receipt, .. } => {
                Some((receipt.block_height, receipt.code))
            }
            _ => None,
        };
        let resolution = self
            .core
            .sdk
            .reconcile_persisted_batch_nonces(&nonces, batch.first_contract, inclusion)
            .await?;
        match resolution {
            BatchNonceResolution::FirstNonceConsumed => {
                batch.record_first_nonce_consumed();
            }
            BatchNonceResolution::StillPending => {
                if let Some(error) = lookup_failure {
                    return Err(error.into());
                }
            }
            BatchNonceResolution::Included => {}
        }
        // Settled: a resolved record leaves the store now, and never before.
        if batch.is_resolved() {
            store.store_pending_batch(&batch).await?;
        }
        Ok(batch)
    }

    /// The record of `batch` as `store` keeps it now, read under the batch's lock
    /// ([`AttachedBatchStore::sending`](super::attached::AttachedBatchStore::sending)). `None`
    /// once a proof settled the batch.
    async fn kept_record(
        &self,
        store: &dyn PendingBatchStore,
        batch: &PendingBatch,
    ) -> Result<Option<PendingBatch>, PlatformWalletError> {
        Ok(store
            .pending_batches(batch.wallet_id, batch.identity_id)
            .await?
            .into_iter()
            .find(|kept| kept.intent_id == batch.intent_id))
    }

    /// Look for a proved inclusion of the attempts of `batch` whose ids are not in `known`, and
    /// record the one found. Returns the first lookup that failed when none was: an inclusion
    /// may then have been missed.
    async fn look_up_inclusion(
        &self,
        batch: &mut PendingBatch,
        known: &[[u8; 32]],
    ) -> Option<dash_sdk::Error> {
        let mut failure = None;
        for attempt in batch.attempts.clone() {
            if known.contains(&attempt.id) {
                continue;
            }
            let raw = attempt.raw();
            if raw.id() != attempt.id {
                failure.get_or_insert_with(|| {
                    dash_sdk::Error::InvalidRequest("invalid stored batch id".into())
                });
                continue;
            }
            match self.core.sdk.verified_transition_receipt(&raw, None).await {
                Ok(Some(receipt)) => {
                    batch.record_inclusion(attempt.id, receipt);
                    return None;
                }
                Ok(None) => {}
                Err(error) => {
                    warn!(error = %error, "a batch attempt could not be looked up by its id");
                    failure.get_or_insert(error);
                }
            }
        }
        failure
    }

    /// Write `record` into `store`, with the signed `transitions` it gained when there are
    /// any. An unresolved record is written under the shared side of the gate a replacement
    /// of the wallet's store holds exclusively, and is refused in a store other than the one
    /// attached to the wallet, where nothing reads it after a restart.
    async fn write_record(
        &self,
        store: &dyn PendingBatchStore,
        record: &PendingBatch,
        transitions: Option<&[&StateTransition]>,
    ) -> Result<(), PlatformWalletError> {
        let _admitted = self
            .operations
            .attached_batch_store
            .admit(store, record)
            .await?;
        match transitions {
            Some(transitions) => store.store_signed_batch(record, transitions).await,
            None => store.store_pending_batch(record).await,
        }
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
            let info = self.core.ledger().read().await?;
            info.identity_manager
                .wallet_identity(self.wallet_id(), identity_id)
                .map(|managed| managed.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };
        let requirement = BatchKeyRequirement::of(items);
        let stopped = self.core.sdk.stopped_key_types();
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
    /// the same items and nonces, and that attempt is linked to the same intent and kept
    /// before it is sent; one that cannot be kept is not sent
    /// ([`WalletBatchError::NotStored`]). A confirming signer of a split-form group pool
    /// action never falls back. A refusal of any kind resolves nothing.
    pub async fn submit<S>(
        &mut self,
        signer: &S,
        bundle_signer: Option<&dyn BatchBundleSigner>,
        split: Option<SplitBatchRelay<'_>>,
    ) -> Result<(), WalletBatchError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let (sending, kept) = match self.sending().await {
            Ok(sending) => sending,
            Err(error) => return Err(not_sent_again(error, self.record.clone())),
        };
        if !kept {
            let settled = PlatformWalletError::InvalidParameter(
                "the batch was settled before it was sent again".into(),
            );
            return Err(not_sent_again(settled, self.record.clone()));
        }
        // An attempt a previous submit signed but could not keep is kept before it is sent.
        self.keep_unlinked_attempts().await?;
        // A node may hold the batch from here on: the record says so before anything is sent,
        // so that a restart in between does not have its first nonce lent.
        let noted = self
            .store
            .set_refused_on_arrival(self.record.intent_id, false)
            .await;
        if let Err(error) = noted {
            // An earlier send may have shown the batch to a node: not `NotStored`, which says
            // that nothing of it was ever sent.
            return Err(not_sent_again(error, self.record.clone()));
        }
        self.record.refused_on_arrival = false;
        let mut not_stored = None;
        let Self {
            wallet,
            intent,
            record,
            store,
        } = self;
        let (wallet, store) = (*wallet, *store);
        let submitted = intent
            .submit_with_before_fallback_send(
                &SignerRef(signer),
                bundle_signer,
                split.map(|split| split.relay),
                |fallback| {
                    // The record takes the fallback only once the store holds it, so a
                    // failed write leaves it unlinked for the next submit to keep first. It
                    // was read from the store under the lock this submit still holds.
                    let transition = fallback.transition().clone();
                    let mut linked = record.clone();
                    let linking = linked.link_attempts(std::slice::from_ref(fallback));
                    let not_stored = &mut not_stored;
                    async move {
                        let kept = match linking {
                            Ok(_) => {
                                wallet
                                    .write_record(store, &linked, Some(&[&transition]))
                                    .await
                            }
                            Err(error) => Err(error),
                        };
                        match kept {
                            Ok(()) => {
                                *record = linked;
                                Ok(())
                            }
                            Err(error) => {
                                let message = error.to_string();
                                *not_stored = Some((error, linked));
                                Err(BatchError::from(dash_sdk::Error::Generic(format!(
                                    "the fallback attempt was not kept: {message}"
                                ))))
                            }
                        }
                    }
                },
            )
            .await;
        drop(sending);
        if let Some((error, linked)) = not_stored {
            return Err(WalletBatchError::NotStored {
                error,
                intent: Box::new(linked),
            });
        }
        if let Err(error) = submitted {
            self.settle().await;
            return Err(WalletBatchError::Batch {
                error,
                intent: Some(Box::new(self.record.clone())),
            });
        }
        Ok(())
    }

    /// Wait for the latest attempt's verified outcome, in its two parts, and keep what it
    /// proved. A proved inclusion resolves the batch; an answer without a receipt leaves it
    /// unresolved. The signer's proved balance is applied to the wallet.
    pub async fn wait(&mut self) -> Result<StateTransitionWaitResult, BatchError> {
        let waited = self.intent.wait().await;
        self.settle().await;
        let result = waited?;
        self.wallet
            .persist_proven_owner_balance(
                &self.record.identity_id,
                result.outcome.owner_balance(),
                result.metadata.clone(),
            )
            .await;
        Ok(result)
    }

    /// Wait on the attempt at `index` of [`PendingBatch::attempts`], and keep what it proved.
    pub async fn wait_for_attempt(
        &mut self,
        index: usize,
    ) -> Result<StateTransitionWaitResult, BatchError> {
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

    /// Check the proved nonce window of each of the batch's contracts: its first nonce on one
    /// of them proved consumed resolves the batch, since no attempt can be included any more. A proved
    /// nonce still unused resolves nothing. Returns what is now established, or the failure
    /// of the proof read or of the record's write, so a caller can tell a batch still pending
    /// from a check that did not complete.
    pub async fn reconcile(&mut self) -> Result<PendingBatchState, PlatformWalletError> {
        self.try_settle().await?;
        Ok(self.record.state)
    }

    /// Record that a note of the batch's bundle was proved spent by another transaction.
    /// The batch stays unresolved, with every attempt and nonce: it can still be included as
    /// a paid refusal. A batch already resolved keeps its stored record as it is: that record
    /// leaves the store only once its nonces are settled, and until then it still holds them.
    pub async fn record_note_spent_elsewhere(
        &mut self,
        nullifier: [u8; 32],
    ) -> Result<(), PlatformWalletError> {
        let (_sending, kept) = self.sending().await?;
        self.record.record_note_spent_elsewhere(nullifier);
        if self.record.is_resolved() || !kept {
            return Ok(());
        }
        self.wallet
            .write_record(self.store, &self.record, None)
            .await
    }

    /// Link and keep the attempts the intent signed that the record does not hold yet: a
    /// fallback signed by a submit whose write failed. Nothing is sent before they are kept,
    /// and the record takes them only once the store holds them, so a failed write leaves
    /// them to be kept again by the next submit.
    async fn keep_unlinked_attempts(&mut self) -> Result<(), WalletBatchError> {
        let unlinked: Vec<_> = self
            .intent
            .attempts()
            .iter()
            .filter(|attempt| !self.record.attempts.iter().any(|a| a.id == attempt.id()))
            .map(|attempt| attempt.transition())
            .collect();
        if unlinked.is_empty() {
            return Ok(());
        }
        let mut linked = self.record.clone();
        // Every attempt but the newest was sent, so a failure carries the record: never
        // `WalletBatchError::Wallet`, which says that nothing was.
        if let Err(error) = linked.link_attempts(self.intent.attempts()) {
            return Err(WalletBatchError::NotStored {
                error,
                intent: Box::new(linked),
            });
        }
        if let Err(error) = self
            .wallet
            .write_record(self.store, &linked, Some(&unlinked))
            .await
        {
            return Err(WalletBatchError::NotStored {
                error,
                intent: Box::new(linked),
            });
        }
        self.record = linked;
        Ok(())
    }

    /// Bring the record in line with what the intent proved, and keep it: a proved inclusion
    /// resolves it, and so does a first nonce proved consumed. Only proved usable nonces
    /// return to the SDK's allocator, which the SDK's reconciliation decides; only then is a
    /// resolved batch's pin dropped and its record removed. After a send or a wait the
    /// outcome is reported whatever this finds, so a failure is logged and the record left
    /// behind holds more, never less.
    async fn settle(&mut self) {
        if let Err(e) = self.try_settle().await {
            warn!(error = %e, "a sent batch could not be settled; it stays held");
        }
    }

    /// Take the batch's lock ([`AttachedBatchStore::sending`]) and read its record from the
    /// store, which another handle of the batch or a resend of the record may have changed.
    /// Every write of the record starts here. What it says of the sends is brought in line with
    /// the SDK, whose answer that is. Returns whether the store still keeps the record: a batch
    /// settled meanwhile is not written again.
    ///
    /// [`AttachedBatchStore::sending`]: super::attached::AttachedBatchStore::sending
    async fn sending(&mut self) -> Result<(OwnedMutexGuard<()>, bool), PlatformWalletError> {
        let sending = self
            .wallet
            .operations
            .attached_batch_store
            .sending(self.record.intent_id)
            .await;
        let kept = self.wallet.kept_record(self.store, &self.record).await?;
        let is_kept = kept.is_some();
        // What this handle already proved is not in the store yet.
        if let Some(kept) = kept.filter(|_| !self.record.is_resolved()) {
            self.record = kept;
        }
        self.record.refused_on_arrival = self.intent.refused_on_arrival();
        Ok((sending, is_kept))
    }

    async fn try_settle(&mut self) -> Result<(), PlatformWalletError> {
        let (_sending, kept) = self.sending().await?;
        if let Some((attempt_id, receipt)) = self.intent.resolution() {
            self.record.record_inclusion(attempt_id, receipt);
        }
        let reconciled = self.intent.reconcile_nonces().await.map(drop);
        // The same bytes may have been signed again while the proofs were read.
        self.record.refused_on_arrival = self.intent.refused_on_arrival();
        if self.intent.is_resolved() && self.intent.resolution().is_none() {
            // Another handle may have signed and sent an attempt this one does not know: the
            // record leaves the store only once a block that holds it was looked for.
            let known: Vec<_> = self.intent.attempts().iter().map(|a| a.id()).collect();
            let wallet = self.wallet;
            if let Some(error) = wallet.look_up_inclusion(&mut self.record, &known).await {
                return Err(error.into());
            }
            self.record.record_first_nonce_consumed();
        }
        if self.record.is_resolved() {
            // A resolved record leaves the store, and its pin the SDK, only once its nonces
            // are settled: until then the stored record still holds them.
            reconciled.map_err(wallet_error)?;
            self.wallet.core.sdk.unpin_persisted_batch_nonces(
                self.record.intent_id,
                self.record.identity_id,
                self.record.nonces.iter().map(|range| range.contract_id),
            );
            return self
                .wallet
                .write_record(self.store, &self.record, None)
                .await;
        }
        let written = if kept {
            self.wallet
                .write_record(self.store, &self.record, None)
                .await
        } else {
            Ok(())
        };
        reconciled.map_err(wallet_error)?;
        written
    }
}
