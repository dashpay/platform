use super::builder::SigningPlan;
use super::bundle::confirming;
use super::{BatchBundleSigner, BatchError, BatchNonceResolution, VerifiedTransactionReceipt};
use crate::internal_cache::{first_contract_first, NonceRange};
use crate::platform::transition::broadcast::{
    batch_broadcast_error, finish_broadcast, handle_broadcast_error, track_admission,
    transition_protocol_requirement, StateTransitionWaitResult, WaitPolicy,
};
use crate::platform::transition::broadcast_request::{
    checked_raw_broadcast_request, decode_submission, BroadcastRequestForStateTransition,
    TransitionSubmission,
};
use crate::platform::transition::node_status::NodeTransitionStatus;
use crate::platform::transition::put_settings::PutSettings;
use crate::{Error, Sdk};
use async_trait::async_trait;
use dpp::identity::{signer::Signer, IdentityPublicKey};
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::version::PlatformVersion;
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::{
    DapiClientError, DapiRequestExecutor, ExecutionError, RequestSettings, TenderdashErrorCode,
};
use std::collections::BTreeMap;
use std::future::Future;

/// Pair-capable relay. Implementations submit exactly one transaction and its
/// witness. Wrap a gRPC refusal in [Error::DapiClientError] to preserve
/// the status metadata until the batch reads the item index.
#[async_trait]
pub trait SplitBatchTransport: Send + Sync {
    async fn broadcast_pair(
        &self,
        raw: &RawStateTransition,
        settings: PutSettings,
    ) -> Result<(), Error>;

    /// Use the signing version for any local checks. A relay that only
    /// forwards bytes needs no version-specific behavior.
    async fn broadcast_pair_in_version(
        &self,
        raw: &RawStateTransition,
        settings: PutSettings,
        _platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.broadcast_pair(raw, settings).await
    }
}

#[async_trait]
impl SplitBatchTransport for Sdk {
    async fn broadcast_pair(
        &self,
        raw: &RawStateTransition,
        settings: PutSettings,
    ) -> Result<(), Error> {
        self.broadcast_pair_in_version(raw, settings, self.version())
            .await
    }

    async fn broadcast_pair_in_version(
        &self,
        raw: &RawStateTransition,
        settings: PutSettings,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let request = checked_raw_broadcast_request(raw, platform_version)?;
        let settings = self
            .dapi_client_settings
            .override_by(settings.request_settings);
        let result = self
            .execute(request, settings)
            .await
            .map_err(|error| ExecutionError {
                inner: batch_broadcast_error(error.inner),
                possibly_accepted: error.possibly_accepted,
                address: error.address,
                retries: error.retries,
            });
        if let Err(error) = &result {
            handle_broadcast_error(None, self, &error.inner).await;
        }
        finish_broadcast(result)
    }
}

impl Sdk {
    /// Use the node's status only to locate a block. Match the exact retained
    /// transaction bytes against its proved transactions and results without
    /// decoding a split envelope as a legacy transition or needing the witness.
    pub async fn verified_transition_receipt(
        &self,
        raw: &RawStateTransition,
        settings: Option<RequestSettings>,
    ) -> Result<Option<VerifiedTransactionReceipt>, Error> {
        if !self.prove() {
            return Err(Error::Config(
                "a transaction receipt requires proof verification".into(),
            ));
        }
        let view = self
            .recent_state_transition_status(raw.id(), settings)
            .await?;
        let NodeTransitionStatus::Committed { height, .. } = view.status else {
            return Ok(None);
        };
        match self
            .fetch_block_receipt(height, &raw.transaction, settings.unwrap_or_default())
            .await
        {
            Ok(receipt) => Ok(receipt.map(Into::into)),
            Err(error) if error.is_not_found() => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[derive(Debug)]
pub struct BatchAttempt {
    pub(super) transition: StateTransition,
    pub(super) raw: RawStateTransition,
}

impl BatchAttempt {
    /// The signed batch, joined with its signature in either form. Its own
    /// [`transaction_id`](StateTransition::transaction_id) is the id only in the legacy form:
    /// use [`Self::id`].
    pub fn transition(&self) -> &StateTransition {
        &self.transition
    }
    pub fn raw(&self) -> &RawStateTransition {
        &self.raw
    }
    /// The id the network knows the batch by when this attempt is sent.
    pub fn id(&self) -> [u8; 32] {
        self.raw.id()
    }
}

#[derive(Clone, Copy)]
enum Resolution {
    Included([u8; 32], VerifiedTransactionReceipt),
    ExecutedOrSuperseded { height: u64 },
}

/// Keep this handle across a timeout, node refusal or lost connection. It owns
/// both signed attempts and the shared nonce ranges. Dropping a signed intent
/// never returns its nonces to the cache: the batch keeps them until a proof
/// ends it. Drop an intent whose batch nodes refused and that will not be sent
/// again: once it is dropped, and no node admitted the batch
/// ([`Self::refused_on_arrival`], or it was never sent and no caller keeps a
/// record of it), the SDK lends its first nonce on each contract to the
/// identity's next transition there. While the intent is held, nothing of it
/// is lent. At most one of the two executes: once
/// either used the nonce they share, the other can no longer be included.
#[must_use]
pub struct BatchIntent<'a> {
    sdk: &'a Sdk,
    plan: SigningPlan<'a>,
    pub(super) wait_policy: WaitPolicy,
    attempts: Vec<BatchAttempt>,
    ranges: BTreeMap<Identifier, NonceRange>,
    first_contract: Identifier,
    settings: PutSettings,
    fallback_signed: bool,
    fallback_persisted: bool,
    possibly_admitted: bool,
    legacy_possibly_admitted: bool,
    /// A submit counted its send ([`NonceRange::send_started`]) and did not close it: it is
    /// under way, or was cancelled.
    sending: bool,
    resolution: Option<Resolution>,
}

impl Drop for BatchIntent<'_> {
    fn drop(&mut self) {
        // Before the ranges go, which lend what no node may hold.
        self.close_send();
    }
}

impl<'a> BatchIntent<'a> {
    pub(super) fn new(
        sdk: &'a Sdk,
        plan: SigningPlan<'a>,
        attempt: BatchAttempt,
        ranges: BTreeMap<Identifier, NonceRange>,
        first_contract: Identifier,
        settings: PutSettings,
    ) -> Self {
        Self {
            sdk,
            wait_policy: WaitPolicy::for_intent(plan.platform_version),
            plan,
            attempts: vec![attempt],
            ranges,
            first_contract,
            settings,
            fallback_signed: false,
            fallback_persisted: false,
            possibly_admitted: false,
            legacy_possibly_admitted: false,
            sending: false,
            resolution: None,
        }
    }

    /// Construction version shared by the original attempt and any legacy fallback.
    pub fn protocol_version(&self) -> u32 {
        self.plan.platform_version.protocol_version
    }

    pub fn attempts(&self) -> &[BatchAttempt] {
        &self.attempts
    }

    fn current_attempt(attempts: &[BatchAttempt]) -> Result<&BatchAttempt, Error> {
        attempts
            .last()
            .ok_or_else(|| Error::InvalidRequest("missing signed batch attempt".into()))
    }

    /// The included transaction and the result authenticated for it. Code zero
    /// consumes every item, any other code consumes just the first.
    pub fn resolution(&self) -> Option<([u8; 32], VerifiedTransactionReceipt)> {
        match self.resolution {
            Some(Resolution::Included(id, receipt)) => Some((id, receipt)),
            _ => None,
        }
    }

    /// A proved nonce barrier also ends retries, without proving inclusion.
    pub fn is_resolved(&self) -> bool {
        self.resolution.is_some()
    }

    /// Whether an attempt may still be included, so that the items must not be signed again,
    /// together or one by one. Only a proof ends it. `false` does not say that nothing
    /// executed: read [`Self::resolution`].
    pub fn may_still_execute(&self) -> bool {
        !self.is_resolved()
    }

    /// Whether no node admitted the batch, as far as this SDK can know: a send of it was
    /// tried, and every send of every attempt, through this handle or any other, ended in a
    /// node's definite refusal on arrival, or before anything left the client. `false` before
    /// the first send, while one is under way, for good once a send may have been admitted,
    /// and once the batch is settled.
    ///
    /// When it holds as the intent is dropped, the SDK lends the batch's first nonce on each
    /// contract to the identity's next transition there, so that a client is not left without
    /// nonces by the batches nodes refused. The batch [may still execute](Self::may_still_execute) all the
    /// same: a node saw its bytes. At most one of the two executes: once either used the
    /// nonce they share, the other can no longer be included.
    pub fn refused_on_arrival(&self) -> bool {
        !self.is_resolved() && self.ranges.values().all(NonceRange::refused_on_arrival)
    }

    /// Take over `earlier`, the attempts an earlier intent of this batch signed and its caller
    /// kept: the same items signed again over the same nonces can be the same bytes, and so
    /// the same batch. Waits and lookups then know every attempt, and a legacy fallback among
    /// them is the one sent next, in place of a second one. Attempts held already are skipped.
    /// Refused, changing nothing, for bytes that are not a batch of this signer over the
    /// nonces of this one.
    pub fn adopt_attempts(&mut self, earlier: &[RawStateTransition]) -> Result<(), BatchError> {
        let nonces = |transition: &StateTransition| match transition {
            StateTransition::Batch(batch) => Some((
                batch.owner_id(),
                batch
                    .transitions_iter()
                    .map(|item| (item.data_contract_id(), item.identity_contract_nonce()))
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        };
        let own = nonces(&Self::current_attempt(&self.attempts)?.transition);
        let mut adopted = Vec::new();
        for raw in earlier {
            if self.attempts.iter().any(|held| held.id() == raw.id()) {
                continue;
            }
            let transition = decode_submission(raw, self.plan.platform_version)?;
            if own.is_none() || nonces(&transition) != own {
                return Err(Error::InvalidRequest(
                    "the earlier attempt is not one of this batch".into(),
                )
                .into());
            }
            adopted.push(BatchAttempt {
                transition,
                raw: raw.clone(),
            });
        }
        if adopted
            .iter()
            .any(|attempt| attempt.raw.form() == StateTransitionForm::Legacy)
        {
            self.fallback_signed = true;
            self.fallback_persisted = true;
        }
        self.attempts.extend(adopted);
        Ok(())
    }

    fn fallback_needs_persistence(&self) -> bool {
        self.fallback_signed && !self.fallback_persisted
    }

    /// Resend the latest signed bytes until resolved. Only a witness refusal
    /// can cause a new signature, and only once, to switch to legacy form.
    /// A previous uncertain or cancelled dispatch rules out replacement.
    /// After a failed or cancelled persistence hook, retry through
    /// [`Self::submit_with_before_fallback_send`] to complete the write.
    pub async fn submit<S: Signer<IdentityPublicKey>>(
        &mut self,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
        relay: Option<&dyn SplitBatchTransport>,
    ) -> Result<(), BatchError> {
        if self.fallback_needs_persistence() {
            return Err(Error::InvalidRequest(
                "retry the pending write with submit_with_before_fallback_send".into(),
            )
            .into());
        }
        self.submit_with_before_fallback_send(signer, bundle, relay, |_| async { Ok(()) })
            .await
    }

    /// Like [`Self::submit`], but persist the legacy fallback after it joins
    /// [`Self::attempts`] and before sending it. A failed or cancelled write
    /// stops dispatch. Retry with this method to run the hook on the same
    /// signed bytes until it succeeds. Later sends skip the successful hook.
    pub async fn submit_with_before_fallback_send<S, F, Fut>(
        &mut self,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
        relay: Option<&dyn SplitBatchTransport>,
        before_fallback_send: F,
    ) -> Result<(), BatchError>
    where
        S: Signer<IdentityPublicKey>,
        F: FnOnce(&BatchAttempt) -> Fut,
        Fut: Future<Output = Result<(), BatchError>>,
    {
        if self.is_resolved() {
            return Err(Error::InvalidRequest("batch already resolved".into()).into());
        }
        let attempt = Self::current_attempt(&self.attempts)?;
        // The network has to serve what the batch carries before any form of it is sent, to
        // this SDK's nodes or to a relay: the legacy send below checks again
        // ([`TransitionSubmission::submit_request`]), and the split form has no other check.
        // A refusal here sent nothing, so it is not an admission.
        self.sdk
            .ensure_network_serves(
                transition_protocol_requirement(&attempt.transition),
                Some(self.settings.request_settings),
            )
            .await?;
        // One cancelled before.
        self.close_send();
        // From here on a node may hold the batch, also when this call is cancelled.
        self.sending = true;
        for range in self.ranges.values() {
            range.send_started();
        }
        let sent = self
            .send_latest_attempt(signer, bundle, relay, before_fallback_send)
            .await;
        self.close_send();
        sent
    }

    /// Close the send a submit counted, if it did not itself: one that ended, or one cancelled
    /// since. It stays counted once a dispatch of either attempt may have been admitted, which
    /// a cancelled dispatch may have been ([`track_admission`]). Otherwise every dispatch ended
    /// in a definite refusal on arrival, or there was none, as when the submit was cancelled
    /// while the fallback was signed or kept.
    fn close_send(&mut self) {
        let counted = std::mem::take(&mut self.sending);
        if counted && !self.possibly_admitted && !self.legacy_possibly_admitted {
            for range in self.ranges.values() {
                range.send_refused();
            }
        }
    }

    async fn send_latest_attempt<S, F, Fut>(
        &mut self,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
        relay: Option<&dyn SplitBatchTransport>,
        before_fallback_send: F,
    ) -> Result<(), BatchError>
    where
        S: Signer<IdentityPublicKey>,
        F: FnOnce(&BatchAttempt) -> Fut,
        Fut: Future<Output = Result<(), BatchError>>,
    {
        let attempt = Self::current_attempt(&self.attempts)?;
        if attempt.raw.form() == StateTransitionForm::Split {
            let mut settings = self.settings;
            // A custom relay owns one dispatch. The SDK's DAPI client handles
            // node failover internally, including ambiguous cache hits.
            if relay.is_some() {
                settings.request_settings.retries = Some(0);
            }
            let sdk = self.sdk;
            let platform_version = self.plan.platform_version;
            let dispatch = async {
                let Some(relay) = relay else {
                    return sdk
                        .broadcast_pair_in_version(&attempt.raw, settings, platform_version)
                        .await;
                };
                let result = relay
                    .broadcast_pair_in_version(&attempt.raw, settings, platform_version)
                    .await;
                // The SDK's own relay does this itself. A custom one cannot, and without it
                // the SDK would never learn of a key type an emergency switch stops.
                if let Err(error) = &result {
                    handle_broadcast_error(None, sdk, error).await;
                }
                result
            };
            match track_admission(&mut self.possibly_admitted, dispatch).await {
                Ok(()) => return Ok(()),
                Err(error)
                    if !self.fallback_signed
                        && error.is_witnesses_forbidden()
                        && !self.plan.batch.transitions.iter().any(confirming) =>
                {
                    let legacy = self
                        .plan
                        .sign(StateTransitionForm::Legacy, signer, bundle)
                        .await?;
                    self.attempts.push(legacy);
                    self.fallback_signed = true;
                }
                Err(error) => return admission(error),
            }
        }
        let attempt = Self::current_attempt(&self.attempts)?;
        if self.fallback_needs_persistence() {
            before_fallback_send(attempt).await?;
            self.fallback_persisted = true;
        }
        // A legacy attempt has its own transaction ID and admission history.
        // Finish local checks before cancellation can leave delivery uncertain.
        let request = attempt.raw.broadcast_request_for_state_transition()?;
        let dispatch = async {
            let (_, result) = TransitionSubmission::submit_request(
                &attempt.transition,
                request,
                self.sdk,
                Some(self.settings),
            )
            .await?;
            result
        };
        track_admission(&mut self.legacy_possibly_admitted, dispatch)
            .await
            .or_else(admission)
    }

    /// Wait on either retained id. A missing receipt leaves both attempts pending.
    /// For a single item the original typed proof result remains available here.
    pub async fn wait_for_attempt(
        &mut self,
        index: usize,
    ) -> Result<StateTransitionWaitResult, BatchError> {
        let attempt = self
            .attempts
            .get(index)
            .ok_or_else(|| Error::InvalidRequest("unknown batch attempt".into()))?;
        let submission = TransitionSubmission::from_request(
            &attempt.transition,
            attempt.raw.broadcast_request_for_state_transition()?,
        );
        let wait = submission
            .wait_verified(self.sdk, Some(self.settings), self.wait_policy)
            .await;
        let receipt = match &wait {
            Ok(wait) => wait.receipt,
            Err(BatchError::Refused(refusal)) => refusal.receipt,
            Err(BatchError::MissingDetail { receipt, .. }) => *receipt,
            Err(_) => None,
        };
        self.record_receipt(index, receipt);
        wait
    }

    pub(super) fn record_receipt(
        &mut self,
        index: usize,
        receipt: Option<VerifiedTransactionReceipt>,
    ) {
        if let Some(receipt) = receipt {
            self.resolution = Some(Resolution::Included(self.attempts[index].id(), receipt));
        }
    }

    /// Wait for the current signed attempt, whether it contains one item or many.
    pub async fn wait(&mut self) -> Result<StateTransitionWaitResult, BatchError> {
        self.wait_for_attempt(self.attempts.len() - 1).await
    }

    /// Recover after an inconclusive wait. A node's status alone cannot settle an intent.
    pub async fn resolve_by_hash(
        &mut self,
    ) -> Result<Option<VerifiedTransactionReceipt>, BatchError> {
        if let Some((_, receipt)) = self.resolution() {
            return Ok(Some(receipt));
        }
        let mut failure = None;
        for attempt in &self.attempts {
            match self
                .sdk
                .verified_transition_receipt(attempt.raw(), Some(self.settings.request_settings))
                .await
            {
                Ok(Some(receipt)) => {
                    self.resolution = Some(Resolution::Included(attempt.id(), receipt));
                    return Ok(Some(receipt));
                }
                Ok(None) => continue,
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        match failure {
            Some(error) => Err(error.into()),
            None => Ok(None),
        }
    }

    /// Release proved usable holes after a paid refusal or proof that the
    /// batch's first nonce on one of its contracts can no longer be used by
    /// either attempt: a node checks the nonce of every item. A nonce barrier
    /// says nothing about which transaction consumed the nonce.
    ///
    /// Returns what is now proved. [`BatchNonceResolution::StillPending`] returned
    /// nothing: no proof ends the batch, which keeps every nonce, whatever a node
    /// answered. When no node admitted it, drop the intent to have its first nonce
    /// lent ([`Self::refused_on_arrival`]).
    pub async fn reconcile_nonces(&mut self) -> Result<BatchNonceResolution, BatchError> {
        let (height, resolution) = match self.resolution {
            Some(Resolution::Included(_, receipt)) if receipt.code == 0 => {
                for range in self.ranges.values_mut() {
                    range.used();
                }
                return Ok(BatchNonceResolution::Included);
            }
            Some(Resolution::Included(_, receipt)) => {
                (receipt.block_height, BatchNonceResolution::Included)
            }
            Some(Resolution::ExecutedOrSuperseded { height }) => {
                (height, BatchNonceResolution::FirstNonceConsumed)
            }
            None => {
                let mut barrier = None;
                for (_, range) in first_contract_first(&mut self.ranges, self.first_contract) {
                    barrier = range.reconcile_barrier(self.sdk).await?;
                    if barrier.is_some() {
                        break;
                    }
                }
                let Some(height) = barrier else {
                    return Ok(BatchNonceResolution::StillPending);
                };
                self.resolution = Some(Resolution::ExecutedOrSuperseded { height });
                (height, BatchNonceResolution::FirstNonceConsumed)
            }
        };
        let refused_in_a_block = resolution == BatchNonceResolution::Included;
        for (contract, range) in &mut self.ranges {
            let first_used = refused_in_a_block && *contract == self.first_contract;
            range.reconcile_after(self.sdk, height, first_used).await?;
        }
        Ok(resolution)
    }
}

// A committed hint advances submit to the wait phase. Only a receipt
// verified for this attempt can mark it included.
fn admission(error: Error) -> Result<(), BatchError> {
    if error.tenderdash_code() == Some(TenderdashErrorCode::TxAlreadyCommitted) {
        Ok(())
    } else if error.is_state_transition_result_unconfirmed() {
        Err(error.into())
    } else {
        Err(broadcast_error(error))
    }
}

fn broadcast_error(error: Error) -> BatchError {
    let status = error
        .transport_error()
        .map(|TransportError::Grpc(status)| status);
    let item_index = status
        .and_then(|status| status.metadata().get("dash-batch-item-index"))
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u32>().ok());
    if let Some(cause) = error.consensus_error() {
        return BatchError::refusal(cause.clone(), item_index, None, None);
    }
    if let Some(status) = status {
        // The ordinary DAPI conversion decodes the consensus cause and drops
        // gRPC metadata. Use it only after reading the index.
        let decoded = Error::from(DapiClientError::Transport(TransportError::Grpc(
            status.clone(),
        )));
        if let Some(cause) = decoded.consensus_error() {
            return BatchError::refusal(cause.clone(), item_index, None, None);
        }
    }
    error.into()
}
