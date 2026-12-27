//! Retained single-signature state transitions.
use super::broadcast::{broadcast_and_wait_at, StateTransitionWaitResult};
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
    platform_version: Box<PlatformVersion>,
    possibly_admitted: bool,
}

struct LegacyAttempt {
    raw: RawStateTransition,
    persisted: bool,
    possibly_admitted: bool,
}

impl IdentityTransitionIntent {
    /// [`Self::sign`] for a transition to be submitted through `sdk`: refuses it unsigned if the
    /// network would ([`Sdk::ensure_valid_state_transition`] with `settings`), then signs it for
    /// the version `sdk` uses.
    pub async fn check_and_sign<S: Signer<IdentityPublicKey>>(
        sdk: &Sdk,
        unsigned: StateTransition,
        key: &IdentityPublicKey,
        signer: &S,
        verified_max_witness_bytes: Option<u64>,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error> {
        sdk.ensure_valid_state_transition(&unsigned, settings)
            .await?;
        Self::sign(
            unsigned,
            key,
            signer,
            verified_max_witness_bytes,
            sdk.version(),
        )
        .await
    }

    /// Sign once for the selected network form. No signing material is retained.
    /// [`Self::check_and_sign`] also checks the transition's structure first.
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
            platform_version: Box::new(platform_version.clone()),
            possibly_admitted: false,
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
    /// split witness permits one legacy attempt with the same key and nonce
    /// only if no earlier call could have delivered the split transaction.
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
        let attempt = match &mut self.fallback {
            Some(attempt) => attempt,
            None => match broadcast_and_wait_at(
                &self.first,
                sdk,
                require,
                settings,
                Some(&mut self.possibly_admitted),
                &self.platform_version,
            )
            .await
            {
                Err(error) if self.first.witness.is_some() && error.is_witnesses_forbidden() => {
                    let raw = sign_legacy_identity_transition(
                        self.unsigned.clone(),
                        &self.key,
                        signer,
                        &self.platform_version,
                    )
                    .await?;
                    self.fallback.insert(LegacyAttempt {
                        raw,
                        persisted: false,
                        possibly_admitted: false,
                    })
                }
                result => return result,
            },
        };
        if !attempt.persisted {
            before_fallback_send(&attempt.raw).await?;
            attempt.persisted = true;
        }
        broadcast_and_wait_at(
            &attempt.raw,
            sdk,
            require,
            settings,
            Some(&mut attempt.possibly_admitted),
            &self.platform_version,
        )
        .await
    }
}
