use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, SecurityLevel};
use crate::prelude::{Identifier, UserFeeIncrease};
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::{StateTransition, StateTransitionSigningOptions};
use crate::{NonConsensusError, ProtocolError};
use platform_version::version::PlatformVersion;

impl BatchTransition {
    /// Sign a V1 batch in legacy form, preserving wire order. For documents alone,
    /// resolve the required security level from the contracts. A token requires a critical
    /// authentication key. Supply completed legacy bundles. Signing does not imply admission
    /// under the network cap.
    pub async fn new_multi_item_batch_transition<S: Signer<IdentityPublicKey>>(
        transitions: Vec<BatchedTransition>,
        owner_id: Identifier,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        identity_public_key: &IdentityPublicKey,
        document_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let mut transition = Self::unsigned_multi_item_batch(
            transitions,
            owner_id,
            user_fee_increase,
            identity_public_key,
            platform_version,
        )?;
        transition
            .sign_external(identity_public_key, signer, document_requirement)
            .await?;
        Ok(transition)
    }

    /// Sign a V1 batch in split form and retain its transaction bytes and witness.
    ///
    /// Supply completed bundles for the chosen form. For split form, use `split_bundle_sighashes`
    /// with this key ID and the complete batch. Group pool mints and burns bind their group
    /// action instead of the individual signer's batch. Signing does not imply admission under
    /// the network cap.
    pub async fn new_multi_item_batch_transition_split<S: Signer<IdentityPublicKey>>(
        transitions: Vec<BatchedTransition>,
        owner_id: Identifier,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        identity_public_key: &IdentityPublicKey,
        document_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        platform_version: &PlatformVersion,
    ) -> Result<RawStateTransition, ProtocolError> {
        let mut transition = Self::unsigned_multi_item_batch(
            transitions,
            owner_id,
            user_fee_increase,
            identity_public_key,
            platform_version,
        )?;
        transition
            .sign_external_split(
                identity_public_key,
                signer,
                document_requirement,
                StateTransitionSigningOptions::default(),
                platform_version,
            )
            .await?;
        RawStateTransition::split(
            &transition,
            Some(identity_public_key.key_type()),
            platform_version,
        )
    }

    fn unsigned_multi_item_batch(
        transitions: Vec<BatchedTransition>,
        owner_id: Identifier,
        user_fee_increase: UserFeeIncrease,
        identity_public_key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        let versions = &platform_version
            .dpp
            .state_transition_serialization_versions
            .batch_state_transition;
        if versions.max_version < 1 {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "BatchTransition::new_multi_item_batch_transition".to_owned(),
                known_versions: vec![1],
                received: versions.default_current_version,
            });
        }
        if transitions.len() < 2 {
            return Err(NonConsensusError::StateTransitionCreationError(
                "a multi-item batch requires at least two items".to_owned(),
            )
            .into());
        }
        Ok(BatchTransitionV1 {
            transitions,
            owner_id,
            user_fee_increase,
            signature_public_key_id: identity_public_key.id(),
            signature: Default::default(),
        }
        .into())
    }
}
