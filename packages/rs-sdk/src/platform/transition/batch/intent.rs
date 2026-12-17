use super::builder::SigningPlan;
use super::bundle::confirming;
use super::{BatchBundleSigner, BatchError, BatchResult, VerifiedTransactionReceipt, VerifiedWait};
use crate::internal_cache::NonceRange;
use crate::platform::transition::broadcast_request::TransitionSubmission;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::status_by_hash::TransitionStatusByHash;
use crate::{Error, Sdk};
use async_trait::async_trait;
use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dpp::identity::{signer::Signer, IdentityPublicKey};
use dpp::prelude::Identifier;
use dpp::state_transition::split_form::{RawStateTransition, StateTransitionForm};
use dpp::state_transition::StateTransition;
use dpp::version::v16::PROTOCOL_VERSION_16;
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::DapiClientError;
use std::collections::BTreeMap;

/// Pair-capable relay. Implementations submit exactly one transaction and its
/// witness, preserving the gRPC status metadata on refusal.
#[async_trait]
pub trait SplitBatchTransport: Send + Sync {
    async fn broadcast_pair(
        &self,
        raw: &RawStateTransition,
        settings: PutSettings,
    ) -> Result<(), Error>;
}

#[derive(Debug)]
pub struct BatchAttempt {
    pub(super) transition: StateTransition,
    pub(super) raw: RawStateTransition,
}

impl BatchAttempt {
    pub fn transition(&self) -> &StateTransition {
        &self.transition
    }
    pub fn raw(&self) -> &RawStateTransition {
        &self.raw
    }
    pub fn id(&self) -> [u8; 32] {
        self.raw.id()
    }

    fn request(&self) -> BroadcastStateTransitionRequest {
        BroadcastStateTransitionRequest {
            state_transition: self.raw.transaction.clone(),
        }
    }
}

/// Keep this handle across a timeout, node refusal or lost connection. It owns
/// both signed attempts and the shared nonce ranges. Dropping a signed intent
/// never returns its nonces to the cache.
#[must_use]
pub struct BatchIntent<'a> {
    sdk: &'a Sdk,
    plan: SigningPlan<'a>,
    attempts: Vec<BatchAttempt>,
    ranges: BTreeMap<Identifier, NonceRange>,
    first_contract: Identifier,
    settings: PutSettings,
    submitted: bool,
    resolution: Option<([u8; 32], VerifiedTransactionReceipt)>,
}

fn witnesses_forbidden(error: &Error) -> bool {
    match error {
        Error::DapiClientError(DapiClientError::Transport(TransportError::Grpc(status))) => {
            status.metadata().get("code").and_then(|v| v.to_str().ok()) == Some("-32008")
        }
        Error::NoAvailableAddressesToRetry(inner)
        | Error::StateTransitionResultUnconfirmed(inner) => witnesses_forbidden(inner),
        _ => false,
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
            plan,
            attempts: vec![attempt],
            ranges,
            first_contract,
            settings,
            submitted: false,
            resolution: None,
        }
    }

    pub fn attempts(&self) -> &[BatchAttempt] {
        &self.attempts
    }

    /// The included transaction and the result authenticated for it. Code zero
    /// consumes every item, any other code consumes just the first.
    pub fn resolution(&self) -> Option<([u8; 32], VerifiedTransactionReceipt)> {
        self.resolution
    }

    /// Submit once, including at most one legacy fallback. Set the sent flag
    /// before awaiting the relay so cancellation cannot repeat a fallback.
    pub async fn submit<S: Signer<IdentityPublicKey>>(
        &mut self,
        signer: &S,
        bundle: Option<&dyn BatchBundleSigner>,
        relay: Option<&dyn SplitBatchTransport>,
    ) -> Result<(), BatchError> {
        if self.submitted || self.resolution.is_some() {
            return Err(Error::InvalidRequest("batch already submitted or resolved".into()).into());
        }
        let first = &self.attempts[0];
        let mut settings = self.settings;
        settings.request_settings.retries = Some(0);
        if first.raw.form() == StateTransitionForm::Split {
            let relay = relay.ok_or_else(|| {
                Error::Config("split batch requires a witness-capable relay".into())
            })?;
            self.submitted = true;
            match relay.broadcast_pair(&first.raw, settings).await {
                Ok(()) => return Ok(()),
                Err(error)
                    if witnesses_forbidden(&error)
                        && !self.plan.batch.transitions.iter().any(confirming) =>
                {
                    let legacy = self
                        .plan
                        .sign(StateTransitionForm::Legacy, signer, bundle)
                        .await?;
                    self.attempts.push(legacy);
                }
                Err(error) => return Err(broadcast_error(error)),
            }
        }
        self.submitted = true;
        let attempt = self
            .attempts
            .last()
            .expect("the signed attempt is retained");
        let (_, result) = TransitionSubmission::submit_request(
            &attempt.transition,
            attempt.request(),
            self.sdk,
            Some(settings),
        )
        .await?;
        result.map_err(broadcast_error)
    }

    /// Wait on either retained id. A missing receipt leaves both attempts pending.
    /// For a single item the original typed proof result remains available here.
    pub async fn wait_for_attempt(&mut self, index: usize) -> Result<VerifiedWait, BatchError> {
        let attempt = self
            .attempts
            .get(index)
            .ok_or_else(|| Error::InvalidRequest("unknown batch attempt".into()))?;
        let submission = TransitionSubmission::from_request(&attempt.transition, attempt.request());
        let wait = submission
            .wait_verified(
                self.sdk,
                Some(self.settings),
                self.sdk.version().protocol_version >= PROTOCOL_VERSION_16,
            )
            .await?;
        self.record_wait(index, &wait);
        Ok(wait)
    }

    pub(super) fn record_wait(&mut self, index: usize, wait: &VerifiedWait) {
        if let Some(receipt) = wait.receipt() {
            self.resolution = Some((self.attempts[index].id(), receipt));
        }
    }

    /// Wait for a multi-item snapshot and its optional receipt.
    pub async fn wait(&mut self) -> Result<BatchResult, BatchError> {
        self.wait_for_attempt(self.attempts.len() - 1)
            .await?
            .into_batch_result()
    }

    /// Recover after an inconclusive wait. A node's status alone cannot settle an intent.
    pub async fn resolve_by_hash(
        &mut self,
    ) -> Result<Option<VerifiedTransactionReceipt>, BatchError> {
        if self.resolution.is_none() {
            for attempt in &self.attempts {
                if let TransitionStatusByHash::InBlock {
                    block_height,
                    transaction,
                    ..
                } = self
                    .sdk
                    .state_transition_status_by_hash(
                        attempt.id(),
                        Some(self.settings.request_settings),
                    )
                    .await?
                {
                    self.resolution = Some((
                        attempt.id(),
                        VerifiedTransactionReceipt {
                            block_height,
                            code: transaction.code,
                            gas_used: transaction.gas_used,
                        },
                    ));
                    break;
                }
            }
        }
        Ok(self.resolution.map(|(_, receipt)| receipt))
    }

    /// Release only proved usable holes after a proved paid refusal. This
    /// separate operation keeps inclusion resolution to the wait's own answer.
    pub async fn reconcile_nonces(&mut self) -> Result<(), BatchError> {
        if let Some((_, receipt)) = self.resolution.filter(|(_, receipt)| receipt.code != 0) {
            for (contract, range) in &mut self.ranges {
                range
                    .reconcile_paid_refusal(
                        self.sdk,
                        receipt.block_height,
                        *contract == self.first_contract,
                    )
                    .await?;
            }
        }
        Ok(())
    }
}

fn broadcast_error(error: Error) -> BatchError {
    match error.consensus_error() {
        Some(cause) => BatchError::refusal(cause.clone(), None, None),
        None => error.into(),
    }
}
