use std::collections::BTreeMap;

use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{PartialIdentity, Purpose};
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::StateTransitionIdentitySigned;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::batch::ResolvedContractGroupMemberships;
use drive::state_transition_action::StateTransitionAction;

use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::execution::validation::state_transition::state_transitions::batch::state::v2::DocumentsBatchStateTransitionStateValidationV2;
use crate::platform_types::platform::PlatformStateRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;

/// PROTOCOL_VERSION_16+: like v2, and when the batch is signed by an AUTHENTICATION key bound to
/// a contract group, the action also carries the contract group memberships of every contract
/// issuing a token that a document action's cost is paid in and that is not of the document's
/// own contract.
///
/// `advanced_structure` 3 holds the key's bounds to that token, and judges them from the action
/// as v2's own answers are judged. The fee of each read travels with the memberships and is
/// billed there.
pub(in crate::execution::validation::state_transition::state_transitions::batch) trait DocumentsBatchStateTransitionStateValidationV3
{
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_v3(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        signer_identity: Option<&PartialIdentity>,
        form: TransitionForm,
        opening_balances: Option<&BTreeMap<Identifier, Credits>>,
        validate_against_state: bool,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DocumentsBatchStateTransitionStateValidationV3 for BatchTransition {
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_v3(
        &self,
        platform: &PlatformStateRef,
        block_info: &BlockInfo,
        signer_identity: Option<&PartialIdentity>,
        form: TransitionForm,
        opening_balances: Option<&BTreeMap<Identifier, Credits>>,
        validate_against_state: bool,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let mut validation_result = self.transform_into_action_v2(
            platform,
            block_info,
            signer_identity,
            form,
            opening_balances,
            validate_against_state,
            execution_context,
            tx,
        )?;

        let signed_by_a_group_bound_key = signer_identity
            .and_then(|identity| {
                identity
                    .loaded_public_keys
                    .get(&self.signature_public_key_id())
            })
            .filter(|key| key.purpose() == Purpose::AUTHENTICATION)
            .and_then(|key| key.contract_bounds())
            .and_then(|bounds| bounds.contract_group_id())
            .is_some();
        // A result with errors never reaches the bounds check, so nothing is resolved for it.
        if !signed_by_a_group_bound_key || !validation_result.errors.is_empty() {
            return Ok(validation_result);
        }
        let Some(StateTransitionAction::BatchAction(action)) = validation_result.data.as_mut()
        else {
            return Ok(validation_result);
        };

        let platform_version = platform.state.current_platform_version()?;
        for (contract_id, _) in action.external_token_payments() {
            // v2 resolved the contracts the batch's members act on, and an earlier payment may
            // have been in another token of this one.
            if action.contract_group_memberships(&contract_id).is_some() {
                continue;
            }
            let (fee, memberships) = platform
                .drive
                .fetch_contract_group_memberships_for_contract_with_fee(
                    contract_id,
                    &block_info.epoch,
                    tx,
                    platform_version,
                )?;
            action.set_contract_group_memberships(
                contract_id,
                ResolvedContractGroupMemberships { memberships, fee },
            );
        }

        Ok(validation_result)
    }
}
