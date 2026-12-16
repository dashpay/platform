use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::signer::Signer;
use crate::identity::{IdentityPublicKey, SecurityLevel};
use crate::prelude::{Identifier, UserFeeIncrease};
use crate::state_transition::batch_transition::batched_transition::BatchedTransition;
use crate::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use crate::state_transition::split_form::StateTransitionForm;
use crate::state_transition::{StateTransition, StateTransitionSigningOptions};
use crate::{NonConsensusError, ProtocolError};
use platform_version::version::PlatformVersion;

impl BatchTransition {
    /// Sign a V1 batch in wire order. Resolve document requirements from the contracts when
    /// there are only documents. A token requires a critical authentication key on its own.
    ///
    /// Supply completed bundles for the chosen form. A split bundle must already bind this
    /// key id and the whole batch. Signing does not imply admission under the network cap.
    #[allow(clippy::too_many_arguments)]
    pub async fn new_multi_item_batch_transition<S: Signer<IdentityPublicKey>>(
        transitions: Vec<BatchedTransition>,
        owner_id: Identifier,
        user_fee_increase: UserFeeIncrease,
        signer: &S,
        identity_public_key: &IdentityPublicKey,
        document_requirement: Option<
            impl Fn(Identifier, String) -> Result<SecurityLevel, ProtocolError>,
        >,
        form: StateTransitionForm,
        platform_version: &PlatformVersion,
    ) -> Result<StateTransition, ProtocolError> {
        if transitions.len() < 2 {
            return Err(NonConsensusError::StateTransitionCreationError(
                "a multi-item batch requires at least two items".to_owned(),
            )
            .into());
        }
        let mut transition: StateTransition = BatchTransitionV1 {
            transitions,
            owner_id,
            user_fee_increase,
            signature_public_key_id: identity_public_key.id(),
            signature: Default::default(),
        }
        .into();

        // Both signing paths check bounds, purpose, the combined level and key availability.
        match form {
            StateTransitionForm::Legacy => {
                transition
                    .sign_external(identity_public_key, signer, document_requirement)
                    .await?
            }
            StateTransitionForm::Split => {
                transition
                    .sign_external_split(
                        identity_public_key,
                        signer,
                        document_requirement,
                        StateTransitionSigningOptions::default(),
                        platform_version,
                    )
                    .await?
            }
        }
        Ok(transition)
    }
}
