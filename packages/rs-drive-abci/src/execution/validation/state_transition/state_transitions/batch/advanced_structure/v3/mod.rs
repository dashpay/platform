use dpp::block::block_info::BlockInfo;
use dpp::consensus::basic::document::DocumentPatternMatchFeeLimitExceededError;
use dpp::consensus::signature::{
    ContractBoundedKeyOutOfBoundsError, InvalidSignaturePublicKeySecurityLevelError, SignatureError,
};
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::contract_bounds::BatchedTransitionBoundsCheck;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{PartialIdentity, Purpose, SecurityLevel};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::{
    StateTransitionHasUserFeeIncrease, StateTransitionIdentitySigned, StateTransitionOwned,
};
use dpp::validation::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_create_transition_action::DocumentCreateTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_index_only_delete_transition_action::v0::DocumentIndexOnlyDeleteTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::document_replace_transition_action::DocumentReplaceTransitionActionAccessorsV0;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::system::bump_identity_data_contract_nonce_action::BumpIdentityDataContractNonceAction;
use drive::state_transition_action::StateTransitionAction;
use itertools::Itertools;

use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::state_transitions::batch::advanced_structure::v2::DocumentsBatchStateTransitionStructureValidationV2;

pub(in crate::execution::validation::state_transition::state_transitions::batch) trait DocumentsBatchStateTransitionStructureValidationV3
{
    fn validate_advanced_structure_from_state_v3(
        &self,
        block_info: &BlockInfo,
        network: Network,
        action: &BatchTransitionAction,
        identity: &PartialIdentity,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl DocumentsBatchStateTransitionStructureValidationV3 for BatchTransition {
    /// v2, then the signing key of a batch that pays a document action's token cost in another
    /// contract's token is held to what a transfer of that token asks of it:
    ///
    /// - the `CRITICAL` security level, whatever level the document type asks for
    ///   (`InvalidSignaturePublicKeySecurityLevelError`, 20004);
    /// - for a contract-bound AUTHENTICATION key, the token inside its bounds
    ///   (`ContractBoundedKeyOutOfBoundsError`, 20014): its contract is the one the key is bound
    ///   to, or the token or its contract belongs to the key's contract group.
    ///
    /// A cost in a token of the document's own contract, one paid out of a token's shielded
    /// pool, and an optional cost the transition leaves out ask nothing more than the document
    /// does. A refusal is paid and bumps the signer's nonce. Everything judged travels on the
    /// action, so check_tx gives the same answer.
    ///
    /// Before v2 checks any document, the batch is charged for matching the texts of its
    /// documents against the patterns of their document types
    /// (`DataContract::document_pattern_match_fee`), and refused, with nothing matched, when
    /// the charge passes `max_state_transition_pattern_match_fee`
    /// (`DocumentPatternMatchFeeLimitExceededError`, 10436). The charge is known from the
    /// documents and their types, so a batch that is then refused for anything else has
    /// paid it, as one whose documents hold.
    fn validate_advanced_structure_from_state_v3(
        &self,
        block_info: &BlockInfo,
        network: Network,
        action: &BatchTransitionAction,
        identity: &PartialIdentity,
        execution_context: &mut StateTransitionExecutionContext,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let payments = action.external_token_payments();
        // For a group-bound key the transformer read the memberships of each token's contract
        // too, each with its fee. The reads are done, so they are billed before any check can
        // refuse the batch. v1 bills those of the contracts the members act on, as it judges
        // each member. For any other key nothing was read.
        // The payments are ordered by contract, so an issuer's are next to each other.
        for issuer in payments.iter().map(|(issuer, _)| *issuer).dedup() {
            let Some(resolved) = action.contract_group_memberships(&issuer) else {
                continue;
            };
            let billed_by_v1 = self.transitions_iter().any(|member| match member {
                BatchedTransitionRef::Document(document) => document.data_contract_id() == issuer,
                BatchedTransitionRef::Token(token) => token.data_contract_id() == issuer,
                // v1 refuses it for a group-bound key without asking for memberships
                BatchedTransitionRef::Share(_) => false,
            });
            if !billed_by_v1 {
                execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
                    resolved.fee.clone(),
                ));
            }
        }

        if let Some(refusal) =
            charge_pattern_matching(self, action, execution_context, platform_version)?
        {
            return Ok(refusal);
        }

        let result = self.validate_advanced_structure_from_state_v2(
            block_info,
            network,
            action,
            identity,
            execution_context,
            platform_version,
        )?;
        if !result.is_valid() || payments.is_empty() {
            return Ok(result);
        }

        let signing_key = identity
            .loaded_public_keys
            .get(&self.signature_public_key_id())
            .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "the signing key was loaded to validate the signature",
            )))?;

        let security_level = signing_key.security_level();
        if !security_level.stronger_or_equal_security_than(SecurityLevel::CRITICAL) {
            return refuse_with_nonce_bump(
                self,
                SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    InvalidSignaturePublicKeySecurityLevelError::new(
                        security_level,
                        vec![SecurityLevel::CRITICAL],
                    ),
                )
                .into(),
            );
        }

        let Some(bounds) = signing_key
            .contract_bounds()
            .filter(|_| signing_key.purpose() == Purpose::AUTHENTICATION)
        else {
            return Ok(result);
        };
        for (contract_id, token_contract_position) in payments {
            let allowed = match bounds.check_token_operation(contract_id, token_contract_position) {
                BatchedTransitionBoundsCheck::Allowed => true,
                BatchedTransitionBoundsCheck::Denied => false,
                BatchedTransitionBoundsCheck::RequiresContractGroupMembership {
                    contract_group_id,
                    contract_id,
                    member,
                } => action
                    .contract_group_memberships(&contract_id)
                    .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "the batch transformer must resolve the contract group memberships of every token a batch signed by a group-bound key pays in",
                    )))?
                    .memberships
                    .group_covers(&contract_group_id, &member),
            };
            if !allowed {
                return refuse_with_nonce_bump(
                    self,
                    ContractBoundedKeyOutOfBoundsError::new(signing_key.id()).into(),
                );
            }
        }

        Ok(result)
    }
}

/// Charges `batch` for matching the texts of its documents against the patterns of their
/// document types, before any is matched: a create, a replace and an indexOnly delete each
/// have their properties checked against their type's schema, and a create is also matched
/// against the contested indexes of its type to find the contest it joins.
///
/// Returns the refusal of a batch whose documents would be charged more together than
/// `max_state_transition_pattern_match_fee`: paid like any other, with nothing charged for
/// the matching, since none of it runs. Counting stops where the total passes the limit.
fn charge_pattern_matching(
    batch: &BatchTransition,
    action: &BatchTransitionAction,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<Option<ConsensusValidationResult<StateTransitionAction>>, Error> {
    let most = platform_version
        .system_limits
        .max_state_transition_pattern_match_fee
        .unwrap_or(u64::MAX);
    let mut total: u64 = 0;
    for transition in action.transitions() {
        let BatchedTransitionAction::DocumentAction(document_action) = transition else {
            continue;
        };
        let (properties, joins_contests) = match document_action {
            DocumentTransitionAction::CreateAction(create) => (create.data(), true),
            DocumentTransitionAction::ReplaceAction(replace) => (replace.data(), false),
            DocumentTransitionAction::IndexOnlyDeleteAction(delete) => (delete.data(), false),
            // No other action has properties checked against a schema
            _ => continue,
        };
        let base = document_action.base();
        let contract_fetch_info = base.data_contract_fetch_info();
        let fee = contract_fetch_info.contract.document_pattern_match_fee(
            base.document_type_name(),
            properties,
            joins_contests,
            most.saturating_sub(total),
            platform_version,
        )?;
        total = total.saturating_add(fee);
        if total > most {
            return refuse_with_nonce_bump(
                batch,
                DocumentPatternMatchFeeLimitExceededError::new(
                    base.document_type_name().clone(),
                    most,
                )
                .into(),
            )
            .map(Some);
        }
    }
    if total > 0 {
        execution_context.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(total),
        ));
    }
    Ok(None)
}

/// `error` as a paid refusal of `batch`: bumping the nonce of its first transition is enough to
/// keep the whole batch from being replayed.
fn refuse_with_nonce_bump(
    batch: &BatchTransition,
    error: ConsensusError,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    let first_transition = batch.first_transition().ok_or(Error::Execution(
        ExecutionError::CorruptedCodeExecution("empty validated batch"),
    ))?;
    Ok(ConsensusValidationResult::new_with_data_and_errors(
        StateTransitionAction::BumpIdentityDataContractNonceAction(
            BumpIdentityDataContractNonceAction::from_batched_transition_ref(
                first_transition,
                batch.owner_id(),
                batch.user_fee_increase(),
            ),
        ),
        vec![error],
    ))
}
