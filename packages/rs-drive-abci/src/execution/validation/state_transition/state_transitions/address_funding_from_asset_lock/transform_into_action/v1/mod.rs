use crate::error::Error;
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::CoreRPCLike;
use dpp::asset_lock::reduced_asset_lock_value::{AssetLockValue, AssetLockValueGettersV0};
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointNotEnoughBalanceError;

use dpp::dashcore::{ScriptBuf, Txid};
use dpp::identity::state_transition::AssetLockProved;
use dpp::identity::KeyType;

use dpp::prelude::ConsensusValidationResult;

use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::signable_bytes_hasher::SignableBytesHasher;
use dpp::state_transition::StateTransitionEstimatedFeeValidation;
use dpp::version::PlatformVersion;
use drive::state_transition_action::address_funds::address_funding_from_asset_lock::AddressFundingFromAssetLockTransitionAction;
use drive::state_transition_action::StateTransitionAction;

use crate::error::execution::ExecutionError;
use drive::grovedb::TransactionArg;

use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::{sha256_block_count, ValidationOperation};
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::common::asset_lock::proof::validate::AssetLockProofValidation;
use crate::execution::validation::state_transition::common::asset_lock::transaction::fetch_asset_lock_transaction_output_sync::fetch_asset_lock_transaction_output_sync;
use crate::execution::validation::state_transition::authorization::AssetLockSignatureAuthorization;
use crate::execution::validation::state_transition::ValidationMode;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use std::collections::BTreeMap;

pub(in crate::execution::validation::state_transition::state_transitions::address_funding_from_asset_lock) trait AddressFundingFromAssetLockStateTransitionTransformIntoActionValidationV1
{
    #[allow(clippy::too_many_arguments)]
    fn transform_into_action_v1<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: Vec<u8>,
        inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        authorization: &dyn AssetLockSignatureAuthorization,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl AddressFundingFromAssetLockStateTransitionTransformIntoActionValidationV1
    for AddressFundingFromAssetLockTransition
{
    /// Generation 0, with the asset lock signature verified by `authorization` instead of read
    /// from the transition. Execution validates the asset lock, reads the key of its output and
    /// charges for hashing the signable bytes and for verifying the signature, as generation 0
    /// does; only the verification is the authorization step's, at the point where generation 0
    /// verified the signature it read. Its refusal is without a fee and carries no action.
    fn transform_into_action_v1<C: CoreRPCLike>(
        &self,
        platform: &PlatformRef<C>,
        signable_bytes: Vec<u8>,
        inputs_with_remaining_balance: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        authorization: &dyn AssetLockSignatureAuthorization,
        validation_mode: ValidationMode,
        execution_context: &mut StateTransitionExecutionContext,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let required_balance = self.calculate_min_required_fee(platform_version)?;

        let signable_bytes_len = signable_bytes.len();

        let mut signable_bytes_hasher = SignableBytesHasher::Bytes(signable_bytes);

        // Validate asset lock proof state
        let asset_lock_proof_validation = if validation_mode != ValidationMode::NoValidation {
            AssetLockProved::asset_lock_proof(self).validate(
                platform,
                &mut signable_bytes_hasher,
                required_balance,
                validation_mode,
                transaction,
                platform_version,
            )?
        } else {
            ConsensusValidationResult::new()
        };

        if !asset_lock_proof_validation.is_valid() {
            return Ok(ConsensusValidationResult::new_with_errors(
                asset_lock_proof_validation.errors,
            ));
        }

        let mut needs_signature_verification = true;

        let asset_lock_value_to_be_consumed = if asset_lock_proof_validation.has_data() {
            let asset_lock_value = asset_lock_proof_validation.into_data()?;
            // There is no need to recheck signatures on recheck tx
            if validation_mode == ValidationMode::RecheckTx {
                needs_signature_verification = false;
            }
            asset_lock_value
        } else {
            let tx_out_validation = fetch_asset_lock_transaction_output_sync(
                platform.core_rpc,
                AssetLockProved::asset_lock_proof(self),
                platform_version,
            )?;

            if !tx_out_validation.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(
                    tx_out_validation.errors,
                ));
            }

            let tx_out = tx_out_validation.into_data()?;

            // We should always check that the balance is enough as it's very cheap and we could have
            // had a version change that would have changed the minimum duff balance for processing
            // start

            let tx_out_credit_value = tx_out.value.saturating_mul(CREDITS_PER_DUFF);

            if tx_out_credit_value < required_balance {
                let asset_lock_proof = AssetLockProved::asset_lock_proof(self);
                return Ok(ConsensusValidationResult::new_with_error(
                    IdentityAssetLockTransactionOutPointNotEnoughBalanceError::new(
                        asset_lock_proof
                            .out_point()
                            .map(|outpoint| outpoint.txid)
                            .unwrap_or(Txid::all_zeros()),
                        asset_lock_proof.output_index() as usize,
                        tx_out_credit_value,
                        tx_out_credit_value,
                        required_balance,
                    )
                    .into(),
                ));
            }

            // Verify one time signature
            // This is not necessary on recheck

            if validation_mode == ValidationMode::RecheckTx {
                needs_signature_verification = false;
            }

            let initial_balance_amount = tx_out.value * CREDITS_PER_DUFF;
            AssetLockValue::new(
                initial_balance_amount,
                tx_out.script_pubkey.0,
                initial_balance_amount,
                vec![],
                platform_version,
            )?
        };

        if needs_signature_verification {
            let tx_out_script_pubkey =
                ScriptBuf(asset_lock_value_to_be_consumed.tx_out_script().clone());

            // Verify one time signature

            let public_key_hash = tx_out_script_pubkey
                .p2pkh_public_key_hash_bytes()
                .ok_or_else(|| {
                    Error::Execution(ExecutionError::CorruptedCachedState(
                        "the script inside the state must be a p2pkh".to_string(),
                    ))
                })?;

            // Version 0 of the count, which every shipped protocol version selects, is the
            // `as u16` narrowing this line did itself; version 1 counts lengths past 65,535.
            let block_count = sha256_block_count(signable_bytes_len, platform_version)?;

            execution_context.add_operation(ValidationOperation::DoubleSha256(block_count));
            execution_context.add_operation(ValidationOperation::SignatureVerification(
                SignatureVerificationOperation::new(KeyType::ECDSA_HASH160),
            ));

            // The signature is the authorization step's to verify: execution has read the
            // key it is checked against and charged for checking it.
            let authorization_result = authorization.authorize_asset_lock_signature(
                signable_bytes_hasher.hash_bytes().as_slice(),
                public_key_hash,
                platform_version,
            )?;
            if !authorization_result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(
                    authorization_result.errors,
                ));
            }
        }

        match AddressFundingFromAssetLockTransitionAction::try_from_transition(
            self,
            signable_bytes_hasher,
            asset_lock_value_to_be_consumed,
            inputs_with_remaining_balance,
        ) {
            Ok(action) => Ok(ConsensusValidationResult::new_with_data(action.into())),
            Err(error) => Ok(ConsensusValidationResult::new_with_error(error)),
        }
    }
}
