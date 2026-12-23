use crate::drive::contract::DataContractFetchInfo;
use crate::drive::Drive;
use crate::error::Error;
use crate::state_transition_action::batch::batched_transition::token_transition::token_base_transition_action::TokenBaseTransitionAction;
use crate::state_transition_action::batch::batched_transition::token_transition::token_claim_to_pool_transition_action::{TokenClaimToPoolTransitionAction, TokenClaimToPoolTransitionActionV0};
use crate::state_transition_action::batch::batched_transition::token_transition::token_claim_transition_action::resolve_token_claim;
use crate::state_transition_action::batch::batched_transition::token_transition::{bump_with_errors, TokenTransitionAction};
use crate::state_transition_action::batch::BatchedTransitionAction;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::state::token::{InvalidTokenClaimPropertyMismatch, TokenClaimToPoolAmountMismatchError};
use dpp::consensus::ConsensusError;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::fee::fee_result::FeeResult;
use dpp::shielded::compute_shielded_verification_fee;
use dpp::identifier::Identifier;
use dpp::prelude::{ConsensusValidationResult, UserFeeIncrease};
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::v1::TokenClaimToPoolTransitionV1;
use dpp::ProtocolError;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;
use std::sync::Arc;

impl TokenClaimToPoolTransitionAction {
    /// Resolves the signed claim before CheckTx verifies the proof or reserves the nonce.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn transform_v1(
        drive: &Drive,
        owner_id: Identifier,
        value: &TokenClaimToPoolTransitionV1,
        approximate_without_state_for_costs: bool,
        transaction: TransactionArg,
        block_info: &BlockInfo,
        user_fee_increase: UserFeeIncrease,
        get_data_contract: impl Fn(Identifier) -> Result<Arc<DataContractFetchInfo>, ProtocolError>,
        platform_version: &PlatformVersion,
    ) -> Result<
        (
            ConsensusValidationResult<BatchedTransitionAction>,
            FeeResult,
        ),
        Error,
    > {
        let TokenClaimToPoolTransitionV1 {
            base,
            distribution_type,
            claim_up_to,
            amount: stated_amount,
            actions,
            anchor,
            proof,
            binding_signature,
            public_note,
        } = value;

        let mut drive_operations = vec![];

        let base_action_validation_result =
            TokenBaseTransitionAction::try_from_borrowed_base_transition_with_contract_lookup(
                drive,
                owner_id,
                base,
                approximate_without_state_for_costs,
                transaction,
                &mut drive_operations,
                get_data_contract,
                platform_version,
            )?;

        let mut fee_result = drive.calculate_fee(
            None,
            Some(drive_operations),
            &block_info.epoch,
            platform_version,
        )?;

        // The Halo 2 verification and per-action work GroveDB cannot meter, charged here so
        // CheckTx admission and block execution price the bundle identically, whether or not
        // the proof is (re)verified on this path.
        fee_result.checked_add_assign(FeeResult {
            processing_fee: compute_shielded_verification_fee(actions.len(), platform_version)?,
            ..Default::default()
        })?;

        let (base_action, _change_note) = match base_action_validation_result.is_valid() {
            true => base_action_validation_result.into_data()?,
            false => {
                return Ok(bump_with_errors(
                    base,
                    owner_id,
                    user_fee_increase,
                    base_action_validation_result.errors,
                    fee_result,
                ));
            }
        };

        // A perpetual claim into the pool must name the moment it claims up to: the bundle
        // proves an exact amount, which only a pinned moment makes predictable.
        if matches!(distribution_type, TokenDistributionType::Perpetual) && claim_up_to.is_none() {
            return Ok(bump_with_errors(
                base,
                owner_id,
                user_fee_increase,
                vec![ConsensusError::StateError(
                    StateError::InvalidTokenClaimPropertyMismatch(
                        InvalidTokenClaimPropertyMismatch::new(
                            "claim up to moment",
                            base.token_id(),
                        ),
                    ),
                )],
                fee_result,
            ));
        }
        let (amount, distribution_info) = match resolve_token_claim(
            drive,
            owner_id,
            base,
            &base_action,
            *distribution_type,
            *claim_up_to,
            block_info,
            transaction,
            &mut fee_result,
            platform_version,
        )? {
            Ok(resolved) => resolved,
            Err(consensus_error) => {
                return Ok(bump_with_errors(
                    base,
                    owner_id,
                    user_fee_increase,
                    vec![consensus_error],
                    fee_result,
                ));
            }
        };

        if *stated_amount != amount {
            return Ok(bump_with_errors(
                base,
                owner_id,
                user_fee_increase,
                vec![TokenClaimToPoolAmountMismatchError::new(
                    base.token_id(),
                    *stated_amount,
                    amount,
                )
                .into()],
                fee_result,
            ));
        }

        // The resolved amount now binds the same value as the signed amount in CheckTx.
        Ok((
            BatchedTransitionAction::TokenAction(TokenTransitionAction::from(
                TokenClaimToPoolTransitionAction::V0(TokenClaimToPoolTransitionActionV0 {
                    base: base_action,
                    amount,
                    public_note: public_note.clone(),
                    distribution_info,
                    actions: actions.clone(),
                    anchor: *anchor,
                    proof: proof.clone(),
                    binding_signature: *binding_signature,
                }),
            ))
            .into(),
            fee_result,
        ))
    }
}
