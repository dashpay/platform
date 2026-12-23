use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, SecurityLevel};
use crate::prelude::{Identifier, UserFeeIncrease};
use crate::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
use crate::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::{StateTransition, StateTransitionSigningOptions};
use crate::{NonConsensusError, ProtocolError};
use platform_version::version::PlatformVersion;

impl BatchTransition {
    /// Sign one or more transitions in wire order as a legacy V1 batch.
    /// For documents alone, resolve the required security level from the contracts.
    /// A batch containing tokens requires a critical authentication key, except that
    /// a lone transfer or claim also accepts a critical transfer key. So does, from protocol
    /// version 16, one containing a document that pays its token cost in another contract's
    /// token (`TokenPaymentInfo::verify_signing_key`).
    /// Supply completed legacy bundles. Signing does not imply admission under the network cap.
    pub async fn new_from_transitions<S: Signer<IdentityPublicKey>>(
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
        let mut transition = Self::unsigned_batch_from_transitions(
            "BatchTransition::new_from_transitions",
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

    /// Sign one or more transitions as a split V1 batch and retain its transaction bytes
    /// and witness. The same key requirements apply as in [`Self::new_from_transitions`].
    ///
    /// Supply completed bundles for the chosen form. For split form, use `split_bundle_sighashes`
    /// with this key ID and the complete batch. Group pool mints and burns bind their group
    /// action instead of the individual signer's batch. Signing does not imply admission under
    /// the network cap.
    pub async fn new_from_transitions_split<S: Signer<IdentityPublicKey>>(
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
        let mut transition = Self::unsigned_batch_from_transitions(
            "BatchTransition::new_from_transitions_split",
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

    fn unsigned_batch_from_transitions(
        method: &'static str,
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
                method: method.to_owned(),
                known_versions: vec![1],
                received: versions.default_current_version,
            });
        }
        if transitions.is_empty() {
            return Err(NonConsensusError::StateTransitionCreationError(
                "a batch requires at least one transition".to_owned(),
            )
            .into());
        }
        for transition in &transitions {
            let BatchedTransition::Document(document) = transition else {
                continue;
            };
            if let Some(payment) = document.base().token_payment_info_ref() {
                payment.verify_signing_key(
                    document.data_contract_id(),
                    identity_public_key,
                    StateTransitionSigningOptions::default(),
                    platform_version,
                )?;
            }
        }
        let transition: StateTransition = BatchTransitionV1 {
            transitions,
            owner_id,
            user_fee_increase,
            signature_public_key_id: identity_public_key.id(),
            signature: Default::default(),
        }
        .into();
        transition.check_active_version(platform_version)?;
        Ok(transition)
    }
}
