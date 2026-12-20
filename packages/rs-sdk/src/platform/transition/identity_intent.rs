//! Retained single-signature state transitions.
use super::broadcast::{BroadcastStateTransition, StateTransitionWaitResult};
use super::broadcast_request::{sign_identity_transition, sign_legacy_identity_transition};
use super::put_settings::PutSettings;
use crate::{Error, Sdk};
use dpp::identity::{signer::Signer, IdentityPublicKey};
use dpp::state_transition::proof_result::StateTransitionProofGuarantee;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use std::future::Future;

/// A transition authorized by one identity key. Persist [`Self::first_attempt`]
/// before submission and keep the handle while its outcome is unknown.
#[must_use]
pub struct IdentityTransitionIntent {
    unsigned: StateTransition,
    key: IdentityPublicKey,
    first: RawStateTransition,
    fallback: Option<LegacyAttempt>,
}

struct LegacyAttempt {
    raw: RawStateTransition,
    persisted: bool,
}

impl IdentityTransitionIntent {
    /// Sign once for the selected network form. No signing material is retained.
    pub async fn sign<S: Signer<IdentityPublicKey>>(
        unsigned: StateTransition,
        key: &IdentityPublicKey,
        signer: &S,
        verified_max_witness_bytes: Option<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let first = sign_identity_transition(
            unsigned.clone(),
            key,
            signer,
            verified_max_witness_bytes,
            platform_version,
        )
        .await?;
        Ok(Self {
            unsigned,
            key: key.clone(),
            first,
            fallback: None,
        })
    }

    /// The original pair, including after a switch to legacy.
    pub fn first_attempt(&self) -> &RawStateTransition {
        &self.first
    }

    /// The exact bytes for the next send, even if persistence still needs to succeed.
    pub fn current_attempt(&self) -> &RawStateTransition {
        self.fallback
            .as_ref()
            .map_or(&self.first, |attempt| &attempt.raw)
    }

    /// Broadcast and wait for the requested proof. A definite refusal of a
    /// split witness permits one legacy attempt with the same key and nonce.
    /// Keep both attempts in the callback. A failed or cancelled write stops
    /// dispatch and the next submission retries the write with the same bytes.
    pub async fn submit_with_before_fallback_send<S, F, Fut>(
        &mut self,
        sdk: &Sdk,
        signer: &S,
        require: StateTransitionProofGuarantee,
        settings: Option<PutSettings>,
        before_fallback_send: F,
    ) -> Result<StateTransitionWaitResult, Error>
    where
        S: Signer<IdentityPublicKey>,
        F: FnOnce(&RawStateTransition) -> Fut,
        Fut: Future<Output = Result<(), Error>>,
    {
        if self.fallback.is_none() {
            match self
                .first
                .broadcast_and_wait_for_outcome(sdk, require, settings)
                .await
            {
                Err(error) if self.first.witness.is_some() && error.is_witnesses_forbidden() => {
                    let raw = sign_legacy_identity_transition(
                        self.unsigned.clone(),
                        &self.key,
                        signer,
                        sdk.version(),
                    )
                    .await?;
                    self.fallback = Some(LegacyAttempt {
                        raw,
                        persisted: false,
                    });
                }
                result => return result,
            }
        }
        if let Some(attempt) = &mut self.fallback {
            if !attempt.persisted {
                before_fallback_send(&attempt.raw).await?;
                attempt.persisted = true;
            }
        }
        self.current_attempt()
            .broadcast_and_wait_for_outcome(sdk, require, settings)
            .await
    }
}
