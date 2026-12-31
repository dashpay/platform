use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::address_credit_withdrawal::StateTransitionAddressCreditWithdrawalTransitionActionTransformer;
use crate::execution::validation::state_transition::address_funding_from_asset_lock::StateTransitionAddressFundingFromAssetLockTransitionActionTransformer;
use crate::execution::validation::state_transition::address_funds_transfer::StateTransitionAddressFundsTransferTransitionActionTransformer;
use crate::execution::validation::state_transition::common::validate_large_withdrawal_total_credits::validate_large_withdrawal_total_credits;
use crate::execution::validation::state_transition::identity_create::StateTransitionActionTransformerForIdentityCreateTransitionV0;
use crate::execution::validation::state_transition::identity_create_from_addresses::StateTransitionActionTransformerForIdentityCreateFromAddressesTransitionV0;
use crate::execution::validation::state_transition::identity_create_from_shielded_pool::StateTransitionIdentityCreateFromShieldedPoolTransitionActionTransformer;
use crate::execution::validation::state_transition::identity_top_up::StateTransitionIdentityTopUpTransitionActionTransformer;
use crate::execution::validation::state_transition::identity_top_up_from_shielded_pool::StateTransitionIdentityTopUpFromShieldedPoolTransitionActionTransformer;
use crate::execution::validation::state_transition::private_document_create_from_shielded_pool::StateTransitionPrivateDocumentCreateFromShieldedPoolTransitionActionTransformer;
use crate::execution::validation::state_transition::shield::StateTransitionShieldTransitionActionTransformer;
use crate::execution::validation::state_transition::shield_from_asset_lock::StateTransitionShieldFromAssetLockTransitionActionTransformer;
use crate::execution::validation::state_transition::shielded_transfer::StateTransitionShieldedTransferTransitionActionTransformer;
use crate::execution::validation::state_transition::shielded_withdrawal::StateTransitionShieldedWithdrawalTransitionActionTransformer;
use crate::execution::validation::state_transition::token_purchase_from_shielded_pool::StateTransitionTokenPurchaseFromShieldedPoolTransitionActionTransformer;
use crate::execution::validation::state_transition::token_shielded_transfer_with_shielded_fee::StateTransitionTokenShieldedTransferWithShieldedFeeTransitionActionTransformer;
use crate::execution::validation::state_transition::token_unshield_with_shielded_fee::StateTransitionTokenUnshieldWithShieldedFeeTransitionActionTransformer;
use crate::execution::validation::state_transition::unshield::StateTransitionUnshieldTransitionActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::address_funds::PlatformAddress;
use dpp::block::block_info::BlockInfo;
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::prelude::{AddressNonce, ConsensusValidationResult};
use dpp::serialization::Signable;
use dpp::state_transition::StateTransition;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::identity::identity_topup_from_addresses::IdentityTopUpFromAddressesTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::BTreeMap;

/// A trait for validating state transitions within a blockchain.
pub trait StateTransitionActionTransformer {
    /// A trait for transforming a raw `TransactionArg` into a typed `StateTransitionAction`.
    ///
    /// This is primarily intended for **testing**, internal tooling, and controlled validation flows.
    /// In production, the transformation is normally performed within `validate_state`, and this
    /// method should not be invoked directly.
    ///
    /// ## Versioning Note
    /// This trait is intentionally **not versioned**.
    /// If the structure of `transform_into_action` ever needs to change, a new trait should be
    /// introduced rather than modifying this one to preserve API stability.
    ///
    /// # Type Parameters
    /// * `C` – A type implementing the [`CoreRPCLike`] trait.
    ///
    /// # Arguments
    /// * `platform` – A platform reference implementing `CoreRPCLike`.
    /// * `block_info` – Information about the current block.
    /// * `remaining_address_input_balances` – A map of input addresses to their (nonce, balance)
    ///   tuples used during partial validation.
    /// * `validation_mode` – The current validation mode controlling the strictness of checks.
    /// * `execution_context` – The execution context for the state transition.
    /// * `tx` – The raw transaction argument to be transformed.
    ///
    /// # Returns
    /// A `Result` containing:
    /// * `ConsensusValidationResult<StateTransitionAction>` on success, or
    /// * `Error` if the action could not be created or validated.
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

/// Transforms a state transition into its action when the translation depends on who signed it.
///
/// The action is the state-based translation of the transition, and part of that state can hang
/// on the signing key: a batch signed by an AUTHENTICATION key bound to a contract group needs
/// the group memberships of the contracts it touches, and no other batch does. This trait hands
/// the transformer the signer's already loaded identity, so that state is read only when it is
/// needed. [`StateTransitionActionTransformer`] stays as it is, per its versioning note; every
/// transition other than a batch is transformed through it.
pub trait StateTransitionSignerAwareActionTransformer {
    /// Like [`StateTransitionActionTransformer::transform_into_action`], with the identity the
    /// signature was validated against, when the caller holds one.
    #[allow(clippy::too_many_arguments)] // The unversioned trait's inputs plus the signer.
    fn transform_into_action_for_signer<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        signer_identity: Option<&PartialIdentity>,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl StateTransitionSignerAwareActionTransformer for StateTransition {
    fn transform_into_action_for_signer<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        signer_identity: Option<&PartialIdentity>,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        match self {
            StateTransition::Batch(st) => st.transform_into_action_for_signer(
                platform,
                block_info,
                remaining_address_input_balances,
                signer_identity,
                validation_mode,
                execution_context,
                tx,
            ),
            _ => self.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
        }
    }
}

impl StateTransitionActionTransformer for StateTransition {
    /// The transition is in the legacy form and carries its asset lock signature, so a kind
    /// funded by an asset lock is its own authorization.
    fn transform_into_action<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        block_info: &BlockInfo,
        remaining_address_input_balances: &Option<
            BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        >,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        tx: TransactionArg,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        match self {
            StateTransition::DataContractCreate(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::DataContractUpdate(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::IdentityCreate(st) => {
                let signable_bytes = self.signable_bytes()?;
                st.transform_into_action_for_identity_create_transition(
                    platform,
                    signable_bytes,
                    st,
                    validation_mode,
                    execution_context,
                    tx,
                )
            }
            StateTransition::IdentityUpdate(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::IdentityKeyLimitsUpdate(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::ContractUserModeration(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::ContractFeeClaim(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::SmartContract(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::IdentityTopUp(st) => {
                let signable_bytes = self.signable_bytes()?;
                st.transform_into_action_for_identity_top_up_transition(
                    platform,
                    signable_bytes,
                    st,
                    validation_mode,
                    execution_context,
                    tx,
                )
            }
            StateTransition::IdentityCreditWithdrawal(st) => st
                .transform_into_action(
                    platform,
                    block_info,
                    remaining_address_input_balances,
                    validation_mode,
                    execution_context,
                    tx,
                )
                .and_then(|action_result| {
                    validate_large_withdrawal_total_credits_of(action_result, platform, tx)
                }),
            StateTransition::Batch(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::IdentityCreditTransfer(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::MasternodeVote(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::IdentityCreditTransferToAddresses(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::IdentityCreateFromAddresses(st) => {
                let Some(remaining_address_input_balances) = remaining_address_input_balances
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "we must have remaining address input balances",
                    )));
                };
                st.transform_into_action_for_identity_create_from_addresses_transition(
                    platform,
                    remaining_address_input_balances.clone(),
                )
            }
            StateTransition::IdentityTopUpFromAddresses(st) => {
                let Some(remaining_address_input_balances) = remaining_address_input_balances
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "we must have remaining address input balances",
                    )));
                };
                Ok(
                    IdentityTopUpFromAddressesTransitionAction::try_from_transition(
                        st,
                        remaining_address_input_balances.clone(),
                    )
                    .map(|action| action.into()),
                )
            }
            StateTransition::AddressFundsTransfer(st) => {
                let Some(remaining_address_input_balances) = remaining_address_input_balances
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "we must have remaining address input balances",
                    )));
                };
                st.transform_into_action_for_address_funds_transfer_transition(
                    platform,
                    remaining_address_input_balances.clone(),
                )
            }
            StateTransition::AddressFundingFromAssetLock(st) => {
                let Some(remaining_address_input_balances) = remaining_address_input_balances
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "we must have remaining address input balances",
                    )));
                };
                let signable_bytes = self.signable_bytes()?;
                st.transform_into_action_for_address_funding_from_asset_lock_transition(
                    platform,
                    signable_bytes,
                    remaining_address_input_balances.clone(),
                    st,
                    validation_mode,
                    execution_context,
                    tx,
                )
            }
            StateTransition::AddressCreditWithdrawal(st) => {
                let Some(remaining_address_input_balances) = remaining_address_input_balances
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "we must have remaining address input balances",
                    )));
                };
                st.transform_into_action_for_address_credit_withdrawal_transition(
                    platform,
                    block_info,
                    remaining_address_input_balances.clone(),
                    execution_context,
                )
                .and_then(|action_result| {
                    validate_large_withdrawal_total_credits_of(action_result, platform, tx)
                })
            }
            StateTransition::Shield(st) => {
                let Some(remaining_address_input_balances) = remaining_address_input_balances
                else {
                    return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "we must have remaining address input balances",
                    )));
                };
                st.transform_into_action_for_shield_transition(
                    platform,
                    remaining_address_input_balances.clone(),
                    block_info,
                    execution_context,
                    tx,
                )
            }
            StateTransition::ShieldedTransfer(st) => {
                st.transform_into_action_for_shielded_transfer_transition(platform, tx)
            }
            StateTransition::ShieldFromIdentity(st) => st.transform_into_action(
                platform,
                block_info,
                remaining_address_input_balances,
                validation_mode,
                execution_context,
                tx,
            ),
            StateTransition::Unshield(st) => {
                st.transform_into_action_for_unshield_transition(platform, execution_context, tx)
            }
            StateTransition::IdentityTopUpFromShieldedPool(st) => st
                .transform_into_action_for_identity_top_up_from_shielded_pool_transition(
                    platform,
                    execution_context,
                    tx,
                ),
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => st
                .transform_into_action_for_token_shielded_transfer_with_shielded_fee_transition(
                    platform, tx,
                ),
            StateTransition::TokenUnshieldWithShieldedFee(st) => st
                .transform_into_action_for_token_unshield_with_shielded_fee_transition(
                    platform, tx,
                ),
            StateTransition::TokenPurchaseFromShieldedPool(st) => st
                .transform_into_action_for_token_purchase_from_shielded_pool_transition(
                    platform, tx,
                ),
            StateTransition::PrivateDocumentCreateFromShieldedPool(st) => st
                .transform_into_action_for_private_document_create_from_shielded_pool_transition(
                    platform, tx,
                ),
            StateTransition::ShieldFromAssetLock(st) => {
                let signable_bytes = self.signable_bytes()?;
                st.transform_into_action_for_shield_from_asset_lock_transition(
                    platform,
                    signable_bytes,
                    validation_mode,
                    block_info,
                    execution_context,
                    None,
                    tx,
                )
            }
            StateTransition::ShieldedWithdrawal(st) => st
                .transform_into_action_for_shielded_withdrawal_transition(
                    platform,
                    block_info,
                    execution_context,
                    tx,
                )
                .and_then(|action_result| {
                    validate_large_withdrawal_total_credits_of(action_result, platform, tx)
                }),
            StateTransition::IdentityCreateFromShieldedPool(st) => {
                // Key structure + per-key proof-of-possession are *verified* earlier (in
                // `validate_shielded_proof`, ahead of Halo 2); the transformer does the stateful
                // pool checks and records the per-key signature-verification ops for fee accounting.
                st.transform_into_action_for_identity_create_from_shielded_pool_transition(
                    platform,
                    execution_context,
                    tx,
                )
            }
        }
    }
}

/// Holds the action a withdrawal was transformed into to the total credits Platform must hold
/// for a withdrawal of its amount, at the platform version of the state
/// (`validate_large_withdrawal_total_credits`).
fn validate_large_withdrawal_total_credits_of<C: CoreRPCLike>(
    action_result: ConsensusValidationResult<StateTransitionAction>,
    platform: &PlatformRef<C>,
    tx: TransactionArg,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    validate_large_withdrawal_total_credits(
        action_result,
        platform.drive,
        tx,
        platform.state.current_platform_version()?,
    )
}
