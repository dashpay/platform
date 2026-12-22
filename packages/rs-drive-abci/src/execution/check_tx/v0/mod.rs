use crate::error::Error;
use crate::execution::check_tx::{inactive_batch_error, CheckTxLevel, CheckTxResult};
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::validation::state_transition::check_tx_verification::state_transition_to_execution_event_for_check_tx;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::ShieldedProofAdmissionKey;
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    validate_batch_token_pool_nullifiers_unspent, StateTransitionHasShieldedProofValidationV0,
    StateTransitionShieldedProofValidationV0,
};
use crate::platform_types::check_tx_proof_verifier::IdentityProofVerification;

#[cfg(test)]
use crate::execution::types::contract_work::ContractWork;
#[cfg(test)]
use crate::platform_types::event_execution_result::EventExecutionResult;
#[cfg(test)]
use crate::platform_types::event_execution_result::EventExecutionResult::UnpaidConsensusExecutionError;
use crate::platform_types::platform::{Platform, PlatformRef};
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;

use dpp::consensus::ConsensusError;
use dpp::fee::archive_fee::ArchiveBytes;

use crate::error::execution::ExecutionError;
use crate::execution::types::state_transition_container::v0::{
    DecodedStateTransition, InvalidStateTransition, InvalidWithProtocolErrorStateTransition,
    SuccessfullyDecodedStateTransition,
};
#[cfg(test)]
use crate::execution::validation::state_transition::processor::process_state_transition;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::UserFeeIncrease;
#[cfg(test)]
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::validation::ValidationResult;
use dpp::version::PlatformVersion;
#[cfg(test)]
use drive::grovedb::Transaction;

/// Scale factor applied to `user_fee_increase / raw_tx.len()` when computing mempool priority.
/// Normalizing by serialized byte length prevents large transitions from outbidding compact
/// transactions cheaply, while keeping `user_fee_increase == 0` at priority `0` (FIFO) across
/// both `FirstTimeCheck` and `Recheck`.
const PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE: u64 = 1_000_000;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    #[cfg(test)]
    pub(in crate::execution) fn execute_tx(
        &self,
        raw_tx: Vec<u8>,
        transaction: &Transaction,
    ) -> Result<EventExecutionResult, Error> {
        let state_transition = StateTransition::deserialize_from_bytes_untrusted(raw_tx.as_slice())
            .map_err(Error::Protocol)?;

        let state_read_guard = self.state.load();

        let platform_ref = PlatformRef {
            drive: &self.drive,
            state: &state_read_guard,
            config: &self.config,
            core_rpc: &self.core_rpc,
        };

        let state_transition_execution_event = process_state_transition(
            &platform_ref,
            self.state.load().last_block_info(),
            state_transition,
            ArchiveBytes {
                tx_bytes: raw_tx.len() as u64,
                declared_witness_bytes: 0,
            },
            &ContractWork::default(),
            Some(transaction),
        )?;

        if state_transition_execution_event.has_data() {
            let (execution_event, errors) =
                state_transition_execution_event.into_data_and_errors()?;
            self.execute_event(
                execution_event,
                errors,
                state_read_guard.last_block_info(),
                transaction,
                None,   // address_balances_in_update not needed for check_tx
                &mut 0, // check_tx's transaction is discarded, its mints are never recorded
                platform_ref.state.current_platform_version()?,
            )
        } else {
            Ok(UnpaidConsensusExecutionError(
                state_transition_execution_event.errors,
            ))
        }
    }

    /// Checks a state transition to determine if it should be added to the mempool.
    ///
    /// This function performs a few checks, including validating the state transition and ensuring that the
    /// user can pay for it. From the time a state transition is added to the mempool to the time it is included in a proposed block,
    /// a previously valid state transition may have become invalid, so the proposer needs to re-check transactions
    /// before proposing a block.
    ///
    /// # Arguments
    ///
    /// * `raw_tx` - A raw transaction represented as a vector of bytes.
    ///
    /// # Returns
    ///
    /// * `Result<ValidationResult<CheckTxResult, ConsensusError>, Error>` - If the state transition passes all
    ///   checks, it returns a `ValidationResult` with fee information. If any check fails, it returns an `Error`.
    pub(super) fn check_tx_v0(
        &self,
        raw_tx: &[u8],
        check_tx_level: CheckTxLevel,
        platform_ref: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<ValidationResult<CheckTxResult, ConsensusError>, Error> {
        let (check_tx_result, decoded) =
            self.decode_for_check_tx(raw_tx, check_tx_level, platform_version)?;
        match decoded {
            Ok(state_transition) => self.check_decoded_tx(
                raw_tx,
                state_transition,
                check_tx_result,
                platform_ref,
                platform_version,
            ),
            Err(error) => Ok(ValidationResult::new_with_data_and_errors(
                check_tx_result,
                vec![error],
            )),
        }
    }

    /// The first half of check tx: decode a transaction and report what its bytes alone say of
    /// it. Generation 1 looks at the decoded transition before the second half,
    /// [`Self::check_decoded_tx`], so the bytes are decoded once.
    ///
    /// # Returns
    ///
    /// * The result so far, and the state transition or the consensus error its bytes earn.
    pub(super) fn decode_for_check_tx(
        &self,
        raw_tx: &[u8],
        check_tx_level: CheckTxLevel,
        platform_version: &PlatformVersion,
    ) -> Result<(CheckTxResult, Result<StateTransition, ConsensusError>), Error> {
        let mut state_transition_hash = None;
        if tracing::enabled!(tracing::Level::TRACE) {
            state_transition_hash = Some(hash_single(raw_tx));
        }

        let mut check_tx_result = CheckTxResult {
            level: check_tx_level,
            item_index: None,
            fee_result: None,
            gas_wanted: 0,
            unique_identifiers: vec![],
            priority: 0,
            state_transition_name: None,
            state_transition_hash,
        };

        let raw_state_transitions = vec![raw_tx];
        let mut decoded_state_transitions: Vec<DecodedStateTransition> = self
            .decode_raw_state_transitions(&raw_state_transitions, platform_version)?
            .into();

        if decoded_state_transitions.len() != 1 {
            return Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "expected exactly one decoded state transition",
            )));
        }

        let state_transition = match decoded_state_transitions.remove(0) {
            DecodedStateTransition::SuccessfullyDecoded(SuccessfullyDecodedStateTransition {
                decoded,
                ..
            }) => decoded,
            DecodedStateTransition::InvalidEncoding(InvalidStateTransition { error, .. }) => {
                return Ok((check_tx_result, Err(error)));
            }
            DecodedStateTransition::FailedToDecode(InvalidWithProtocolErrorStateTransition {
                error,
                ..
            }) => {
                return Err(error.into());
            }
        };

        let user_fee_increase = state_transition.user_fee_increase();

        check_tx_result.priority = if user_fee_increase == 0 {
            0
        } else {
            let tx_len = (raw_tx.len() as u64).max(1);
            ((user_fee_increase as u64).saturating_mul(PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE)
                / tx_len)
                .min(u32::MAX as u64) as u32
        };

        check_tx_result.state_transition_name = Some(state_transition.name().to_string());

        check_tx_result.unique_identifiers = state_transition.unique_identifiers();

        Ok((check_tx_result, Ok(state_transition)))
    }

    /// The second half of check tx: validate a transition [`Self::decode_for_check_tx`] decoded
    /// and check that its fees can be paid.
    pub(super) fn check_decoded_tx(
        &self,
        raw_tx: &[u8],
        state_transition: StateTransition,
        mut check_tx_result: CheckTxResult,
        platform_ref: &PlatformRef<C>,
        platform_version: &PlatformVersion,
    ) -> Result<ValidationResult<CheckTxResult, ConsensusError>, Error> {
        let check_tx_level = check_tx_result.level;

        if let Some(error) = inactive_batch_error(&state_transition, platform_version) {
            return Ok(ValidationResult::new_with_data_and_errors(
                check_tx_result,
                vec![error],
            ));
        }

        let validation_result = state_transition_to_execution_event_for_check_tx(
            platform_ref,
            &state_transition,
            ArchiveBytes {
                tx_bytes: raw_tx.len() as u64,
                declared_witness_bytes: 0,
            },
            check_tx_level,
            &self.check_tx_proof_verifier,
            platform_version,
        )?;

        // If there are any validation errors happen we return
        // the validation result with errors and CheckTxResult data
        if !validation_result.is_valid() {
            return Ok(ValidationResult::new_with_data_and_errors(
                check_tx_result,
                validation_result.errors,
            ));
        }

        // If we are here then state transition pre-validation succeeded

        // We should run the execution event in dry run (estimated fees)
        // to see if we would have enough fees for the transition
        if let Some(checked) = validation_result.into_data()? {
            let validation_result = self.validate_fees_of_event(
                &checked.event,
                platform_ref.state.last_block_info(),
                None,
                platform_version,
            )?;

            let (estimated_fee_result, mut errors) = validation_result.into_data_and_errors()?;

            check_tx_result.gas_wanted = gas_wanted_without_reservations(
                &estimated_fee_result,
                &checked.reserved_bounds,
                state_transition.user_fee_increase(),
                platform_version,
            )?;
            // Registration prices the right to register a contract, independently of
            // block resources. Only fee validation generations from v2 include it
            // in the funding estimate. PV1–15 select v0 or v1 and skip this adjustment.
            // Keep the full estimate for settlement and bill every transaction byte.
            if let (
                2..,
                StateTransition::DataContractCreate(_) | StateTransition::DataContractUpdate(_),
                ExecutionEvent::Paid {
                    additional_fixed_fee_cost: Some(registration),
                    ..
                },
            ) = (
                platform_version
                    .drive_abci
                    .methods
                    .state_transition_processing
                    .validate_fees_of_event,
                &state_transition,
                &checked.event,
            ) {
                check_tx_result.gas_wanted =
                    check_tx_result.gas_wanted.saturating_sub(*registration);
            }

            // The estimate says whether the signer of a sponsored batch could pay for a refusal
            // of it. If not, its state is validated now, before any proof it carries.
            if errors.is_empty() {
                let result = checked.validate_state_unless_signer_covers_a_refusal(
                    &estimated_fee_result,
                    platform_ref,
                    &state_transition,
                    None,
                    check_tx_level,
                    platform_version,
                )?;
                errors.extend(result.errors);
            }
            check_tx_result.fee_result = Some(estimated_fee_result);

            // A batch that spends a token shielded pool note the pool already records can only
            // fail: block validation refuses it on that record. Reading the record costs a few
            // key lookups against a pool tree; verifying the bundles the batch carries costs a
            // Halo 2 verification per bundle, which the node would otherwise pay for before
            // discovering the free reason to refuse. A batch needed this read of its own: the
            // pool-paid transitions check their bundles against state in their own transformer,
            // which runs here, while a batch's pool checks live in per-action state validation,
            // which does not.
            //
            // Both levels read it. The first check keeps such a batch out; the re-check after
            // every block is what evicts one that was admitted while its note was still unspent,
            // and without it that batch sits in the mempool until a proposer spends a block slot
            // on it. A batch's pool checks are in its per-action state validation, which a
            // re-check does not run.
            if errors.is_empty() {
                if let StateTransition::Batch(batch) = &state_transition {
                    let result = validate_batch_token_pool_nullifiers_unspent(
                        batch,
                        platform_ref.drive,
                        &mut vec![],
                        platform_version,
                    )?;
                    errors.extend(result.errors);
                }
            }

            // Orchard verification is intentionally last.
            // The preliminary balance floor includes an identity-write allowance;
            // the execution-event fee check remains the authoritative check
            // against actual metered writes before expensive proof work.
            if errors.is_empty() && matches!(check_tx_level, CheckTxLevel::FirstTimeCheck) {
                if let Some(admission_key) =
                    state_transition.shielded_proof_identity_nonce_admission_key()
                {
                    let committed_nonce =
                        committed_nonce(admission_key, platform_ref, platform_version)?;
                    // CheckTx admission is node-local and not consensus, so every
                    // protocol version uses this path in place.
                    let verification = self
                        .check_tx_proof_verifier
                        .try_acquire_identity_nonce(
                            admission_key.cache_key(),
                            committed_nonce,
                            admission_key.nonce(),
                            hash_single(raw_tx),
                            state_transition.shielded_proof_action_count(),
                            platform_version.protocol_version,
                        )
                        .map_err(|refusal| Error::Execution(refusal.into()))?;
                    if let IdentityProofVerification::Required(permit) = verification {
                        let proof_result =
                            state_transition.validate_shielded_proof(platform_version)?;
                        if proof_result.is_valid() {
                            permit.mark_verified();
                        }
                        errors.extend(proof_result.errors);
                    }
                }
            }

            Ok(ValidationResult::new_with_data_and_errors(
                check_tx_result,
                errors,
            ))
        } else {
            // In case of asset lock based transitions, we don't have execution event
            // because we already validated remaining balance
            Ok(ValidationResult::new_with_data(check_tx_result))
        }
    }
}

pub(super) fn committed_nonce<C: CoreRPCLike>(
    admission_key: ShieldedProofAdmissionKey,
    platform_ref: &PlatformRef<C>,
    platform_version: &PlatformVersion,
) -> Result<Option<u64>, Error> {
    let committed_nonce = match admission_key {
        ShieldedProofAdmissionKey::Identity { identity_id, .. } => platform_ref
            .drive
            .fetch_identity_nonce(identity_id, true, None, platform_version)?,
        ShieldedProofAdmissionKey::IdentityContract {
            identity_id,
            contract_id,
            ..
        } => platform_ref.drive.fetch_identity_contract_nonce(
            identity_id,
            contract_id,
            true,
            None,
            platform_version,
        )?,
    };
    Ok(committed_nonce)
}

/// The `gas_wanted` check tx reports for a transition whose estimate, raised by its
/// `user_fee_increase`, is `estimated_fee_result`: that estimate without the bounds check tx
/// reserved on top of it (`reserved_bounds`) for state it did not validate, raised as fee
/// validation raises the estimate. Tenderdash fills a block's gas with what transitions want,
/// and a bound is what a block may bill, not what it is expected to; the reserved work a block
/// bills whenever it processes the transition stays in. The increase is rounded down over the
/// whole processing fee, so this is the estimate without the bounds, or one credit above it.
/// Tenderdash reads it to reap transactions into a proposal and to refuse one wanting more than
/// a block's gas (its post-check), so leaving the bounds out also admits a transition only they
/// made want more than that.
pub(super) fn gas_wanted_without_reservations(
    estimated_fee_result: &FeeResult,
    reserved_bounds: &[ValidationOperation],
    user_fee_increase: UserFeeIncrease,
    platform_version: &PlatformVersion,
) -> Result<Credits, Error> {
    let mut reserved = FeeResult::default();
    ValidationOperation::add_many_to_fee_result(reserved_bounds, &mut reserved, platform_version)?;
    reserved.apply_user_fee_increase(user_fee_increase);
    Ok(estimated_fee_result
        .total_base_fee()
        .saturating_sub(reserved.total_base_fee()))
}

#[cfg(test)]
mod tests {
    use super::PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE;
    use crate::config::{PlatformConfig, PlatformTestConfig};
    use crate::execution::check_tx::CheckTxResult;
    use crate::platform_types::event_execution_result::EventExecutionResult::{
        SuccessfulPaidExecution, UnpaidConsensusExecutionError, UnsuccessfulPaidExecution,
    };
    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::signature::SignatureError;
    use dpp::validation::ValidationResult;
    use simple_signer::signer::SimpleSigner;

    use dpp::consensus::ConsensusError;
    use dpp::dashcore::{signer, Network, PrivateKey};
    use dpp::util::ecdsa::random_secret_key;

    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
    use dpp::data_contract::document_type::random_document::{
        CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
    };
    use dpp::document::document_methods::DocumentMethodsV0;
    use dpp::document::DocumentV0Setters;
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};

    use dpp::identity::KeyType::ECDSA_SECP256K1;
    use dpp::identity::{Identity, IdentityV0, KeyType, Purpose, SecurityLevel};
    use dpp::prelude::{Identifier, IdentityPublicKey};
    use dpp::serialization::{PlatformSerializable, Signable};

    use dpp::native_bls::NativeBlsModule;
    use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
    use dpp::state_transition::batch_transition::{BatchTransition, TokenMintTransition};
    use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
    use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
    use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
    use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
    use dpp::state_transition::{StateTransition, StateTransitionOwned};
    use dpp::tests::fixtures::{
        get_dashpay_contract_fixture, get_dpns_data_contract_fixture,
        instant_asset_lock_proof_fixture,
    };
    use dpp::version::{PlatformVersion, ProtocolVersion};

    use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
    use crate::execution::validation::state_transition::tests::{
        create_token_contract_with_owner_identity, setup_identity, setup_identity_return_master_key,
    };
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
    use assert_matches::assert_matches;
    use dpp::consensus::state::state_error::StateError;
    use dpp::dash_to_credits;
    use dpp::dashcore::key::rand::rngs::StdRng as SecpStdRng;
    use dpp::dashcore::key::rand::SeedableRng as _;
    use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Setters;
    use dpp::data_contract::change_control_rules::authorized_action_takers::AuthorizedActionTakers;
    use dpp::data_contract::change_control_rules::v0::ChangeControlRulesV0;
    use dpp::data_contract::change_control_rules::ChangeControlRules;
    use dpp::data_contract::document_type::v0::random_document_type::{
        FieldMinMaxBounds, FieldTypeWeights, RandomDocumentTypeParameters,
    };
    use dpp::data_contract::document_type::v0::DocumentTypeV0;
    use dpp::data_contract::document_type::DocumentType;
    use dpp::data_contract::group::v0::GroupV0;
    use dpp::data_contract::group::Group;
    use dpp::data_contract::TokenConfiguration;
    use dpp::group::{GroupStateTransitionInfo, GroupStateTransitionInfoStatus};
    use dpp::identity::contract_bounds::ContractBounds::SingleContractDocumentType;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::signer::Signer;
    use dpp::platform_value::Bytes32;
    use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
    use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
    use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
    use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
    use dpp::system_data_contracts::SystemDataContract::Dashpay;
    use platform_version::{TryFromPlatformVersioned, TryIntoPlatformVersioned};
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use std::collections::BTreeMap;

    // This test needs to be redone with new contract bytes, but is still useful for debugging
    #[test]
    #[ignore]
    fn verify_check_tx_on_data_contract_create() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let tx: Vec<u8> = vec![
            0, 0, 0, 104, 37, 39, 102, 34, 99, 205, 58, 189, 155, 27, 93, 128, 49, 86, 24, 164, 86,
            171, 102, 203, 151, 25, 88, 2, 9, 48, 215, 150, 16, 127, 114, 0, 0, 0, 0, 0, 1, 0, 0,
            1, 14, 28, 76, 152, 45, 91, 51, 175, 52, 203, 177, 193, 171, 28, 8, 215, 207, 185, 149,
            86, 192, 251, 146, 195, 126, 232, 156, 190, 183, 97, 59, 20, 0, 1, 4, 110, 111, 116,
            101, 22, 3, 18, 4, 116, 121, 112, 101, 18, 6, 111, 98, 106, 101, 99, 116, 18, 10, 112,
            114, 111, 112, 101, 114, 116, 105, 101, 115, 22, 1, 18, 7, 109, 101, 115, 115, 97, 103,
            101, 22, 1, 18, 4, 116, 121, 112, 101, 18, 6, 115, 116, 114, 105, 110, 103, 18, 20, 97,
            100, 100, 105, 116, 105, 111, 110, 97, 108, 80, 114, 111, 112, 101, 114, 116, 105, 101,
            115, 19, 0, 116, 200, 180, 23, 82, 251, 127, 70, 3, 242, 82, 189, 127, 198, 107, 151,
            75, 27, 64, 150, 39, 22, 110, 95, 101, 7, 155, 2, 98, 160, 95, 223, 2, 65, 32, 202, 64,
            174, 15, 169, 140, 53, 129, 120, 106, 230, 25, 0, 70, 207, 222, 171, 52, 147, 135, 100,
            195, 27, 202, 108, 185, 188, 243, 196, 149, 82, 46, 55, 224, 244, 182, 158, 107, 149,
            217, 221, 43, 251, 104, 84, 78, 35, 20, 237, 188, 237, 240, 216, 62, 79, 208, 96, 149,
            116, 62, 82, 187, 135, 219,
        ];
        let state_transitions =
            StateTransition::deserialize_many_untrusted(std::slice::from_ref(&tx))
                .expect("expected a state transition");
        let state_transition = state_transitions.first().unwrap();
        let StateTransition::DataContractCreate(contract_create) = state_transition else {
            panic!("expecting a data contract create");
        };

        let identifier = contract_create.owner_id();

        let mut identity =
            Identity::random_identity(3, Some(50), platform_version).expect("got an identity");

        identity.set_id(identifier);

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create structure");

        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add identity");

        let transaction = platform.drive.grove.start_transaction();

        let check_result = platform
            .check_tx(&tx, FirstTimeCheck, &platform_ref, platform_version)
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let check_result = platform
            .check_tx(&tx, Recheck, &platform_ref, platform_version)
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&tx),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        let check_result = platform
            .check_tx(&tx, Recheck, &platform_ref, platform_version)
            .expect("expected to check tx");

        assert!(!check_result.is_valid());
    }

    #[test]
    fn data_contract_create_check_tx_first_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(1)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.aggregated_fees().processing_fee, 2483610);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[test]
    fn data_contract_create_check_tx_latest_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 30_000_000_000, // 0.3 Dash
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            // from protocol version 14 the contract's version item is stored in the contract's
            // other tree (one more tree insert), the config is version 2 (one more byte), and
            // the larger DashPay v2 schema adds byte-billed contract bytes
            // from protocol version 15 the contract is stored compiled (format version 2), about
            // 1.8 times its bytes, which are byte-billed, and checking its compiled size is
            // charged per compiled byte
            // and a document type's schema size is billed at least the values the
            // repeated-key walk read; the DashPay v3 schema adds its declarations, the
            // privateContactRequest type (one more document type registration fee) and the
            // contact request's encryptedShieldedAddress, and each of its four compiled document
            // types records the width of its sums (one byte each)
            // from protocol version 16 the transition carries typed definitions, and a
            // document type's size is billed as the bytes its definition and the contract's
            // definitions encode to, not the values of its schema
            // and the contract is stored as those definitions alone (format version 3), with
            // no schema and no compiled document type: far fewer byte-billed bytes
            // and its size is checked, and charged per byte, on its stored bytes plus the
            // bytes its document types compile to, which are measured and not stored
            // the DashPay v4 schema this copy registers adds the profile's post-quantum
            // Platform address and its rule, and the rule that keeps the earlier address as
            // stored: 431 more bytes as definitions
            // and a compiled document type is in form 1, which holds its permissions (one byte
            // more for each of the contract's four types, none declaring permissions)
            // and DashPay v4 adds the private type `privateContactRequestV2`: a fifth document
            // type to register, without an index, and its definition's bytes
            // From protocol version 16 an identity signature also pays for hashing the
            // transition's signable bytes (+380_100 in fees).
            // and DashPay v4 closes `contactRequest` and `privateContactRequest` to new ones
            // (`creationRestrictionMode` 2 in both definitions, +840 in fees)
            28018604940
        );

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    /// Protocol version 13 stores no contract version item, so the create fee stays where it
    /// was before protocol version 14 added the item.
    #[test]
    fn data_contract_create_check_tx_protocol_version_13() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(13)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 25_000_000_000, // 0.25 Dash
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            24002489210
        );

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    /// Pinned to protocol version 15, the last one whose transitions carry schemas: the invalid
    /// document type here is invalid for an unknown keyword, `invalid`, which only a schema can
    /// hold. From protocol version 16 a transition carries typed definitions, which hold no
    /// unknown keyword, so no transition can carry this contract.
    #[test]
    fn data_contract_create_check_tx_for_invalid_contract() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(15)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 29_000_000_000,
            revision: 0,
        }
        .into();

        let mut dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);

        let dashpay_id = dashpay.data_contract().id();
        // we need to alter dashpay to make it invalid

        let document_types = dashpay.data_contract_mut().document_types_mut();

        let parameters = RandomDocumentTypeParameters {
            new_fields_optional_count_range: 5..6,
            new_fields_required_count_range: 3..4,
            new_indexes_count_range: Default::default(),
            field_weights: FieldTypeWeights {
                string_weight: 5,
                float_weight: 3,
                integer_weight: 2,
                date_weight: 0,
                boolean_weight: 1,
                byte_array_weight: 0,
            },
            field_bounds: FieldMinMaxBounds {
                string_min_len: Default::default(),
                string_has_min_len_chance: 0.0,
                string_max_len: Default::default(),
                string_has_max_len_chance: 0.0,
                integer_min: Default::default(),
                integer_has_min_chance: 0.0,
                integer_max: Default::default(),
                integer_has_max_chance: 0.0,
                float_min: Default::default(),
                float_has_min_chance: 0.0,
                float_max: Default::default(),
                float_has_max_chance: 0.0,
                date_min: 0,
                date_max: 100,
                byte_array_min_len: Default::default(),
                byte_array_has_min_len_chance: 0.0,
                byte_array_max_len: Default::default(),
                byte_array_has_max_len_chance: 0.0,
            },
            keep_history_chance: 0.0,
            documents_mutable_chance: 0.0,
            documents_can_be_deleted_chance: 0.0,
        };

        let mut rng = StdRng::seed_from_u64(6);

        document_types.insert(
            "invalid".to_string(),
            DocumentType::V0(
                DocumentTypeV0::invalid_random_document_type(
                    parameters,
                    dashpay_id,
                    &mut rng,
                    platform_version,
                )
                .expect("expected an invalid document type"),
            ),
        );

        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // We have one invalid paid for state transition
        assert_eq!(processing_result.invalid_paid_count(), 1);

        // From protocol version 15 a document type's schema size is billed at least the
        // values the repeated-key walk read
        // and DashPay v3's declarations and its contact request's shielded address add to the
        // schema the validation is billed for
        assert_eq!(processing_result.aggregated_fees().processing_fee, 346990);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[test]
    fn data_contract_create_check_tx_priority_first_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(1)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");

        create_contract_state_transition.set_user_fee_increase(100); // This means that things will be twice as expensive

        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let expected_priority = ((100u64 * PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE)
            / (serialized.len() as u64)) as u32;
        assert!(expected_priority > 0);
        let first_priority = validation_result.data.unwrap().priority;
        assert_eq!(first_priority, expected_priority);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        assert_eq!(check_result.data.unwrap().priority, first_priority);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // The processing fees should be twice as much as a fee multiplier of 0,
        // since a fee multiplier of 100 means 100% more of 1 (gives 2)
        assert_eq!(processing_result.aggregated_fees().processing_fee, 4967220);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        assert_eq!(check_result.data.unwrap().priority, first_priority);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[test]
    fn data_contract_create_check_tx_priority_latest_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 30_000_000_000, // 0.3 Dash
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");

        create_contract_state_transition.set_user_fee_increase(100); // This means that things will be twice as expensive

        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let expected_priority = ((100u64 * PRIORITY_USER_FEE_INCREASE_PER_BYTE_SCALE)
            / (serialized.len() as u64)) as u32;
        assert!(expected_priority > 0);
        let first_priority = validation_result.data.unwrap().priority;
        assert_eq!(first_priority, expected_priority);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        assert_eq!(check_result.data.unwrap().priority, first_priority);

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // The processing fees should be twice as much as a fee multiplier of 0,
        // since a fee multiplier of 100 means 100% more of 1 (gives 2)
        // Plus we have 24_000_000_000 in base costs
        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            // from protocol version 14 the contract's version item is stored in the contract's
            // other tree (one more tree insert), the config is version 2 (one more byte), and
            // the larger DashPay v2 schema adds byte-billed contract bytes
            // from protocol version 15 the contract is stored compiled (format version 2), about
            // 1.8 times its bytes, which are byte-billed, and checking its compiled size is
            // charged per compiled byte
            // and a document type's schema size is billed at least the values the
            // repeated-key walk read; the DashPay v3 schema adds its declarations, the
            // privateContactRequest type (one more document type registration fee) and the
            // contact request's encryptedShieldedAddress, and each of its four compiled document
            // types records the width of its sums (one byte each)
            // from protocol version 16 the transition carries typed definitions, and a
            // document type's size is billed as the bytes its definition and the contract's
            // definitions encode to, not the values of its schema
            // and the contract is stored as those definitions alone (format version 3), with
            // no schema and no compiled document type: far fewer byte-billed bytes
            // and its size is checked, and charged per byte, on its stored bytes plus the
            // bytes its document types compile to, which are measured and not stored
            // the DashPay v4 schema this copy registers adds the profile's post-quantum
            // Platform address and its rule, and the rule that keeps the earlier address as
            // stored: 431 more bytes as definitions
            // and a compiled document type is in form 1, which holds its permissions (one byte
            // more for each of the contract's four types, none declaring permissions)
            // and DashPay v4 adds the private type `privateContactRequestV2`: a fifth document
            // type to register, without an index, and its definition's bytes
            // From protocol version 16 an identity signature also pays for hashing the
            // transition's signable bytes (+760_200 in fees).
            // and DashPay v4 closes `contactRequest` and `privateContactRequest` to new ones
            // (`creationRestrictionMode` 2 in both definitions, +1_680 in fees for the two)
            28037209880
        );

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        assert_eq!(check_result.data.unwrap().priority, first_priority);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[test]
    fn should_prioritize_small_transfer_over_large_transition_by_fee_increase_per_byte() {
        use dpp::data_contract::DataContractFactory;
        use dpp::identity::{Purpose, SecurityLevel};
        use dpp::platform_value::Value;
        use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
        use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
        use dpp::state_transition::StateTransitionHasUserFeeIncrease;

        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut rng = StdRng::seed_from_u64(4242);
        let (auth_key, auth_priv) =
            IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
                1,
                Some(11),
                platform_version,
            )
            .expect("expected auth key pair");
        let (transfer_key, transfer_priv) = IdentityPublicKey::random_key_with_known_attributes(
            2,
            &mut rng,
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            ECDSA_SECP256K1,
            None,
            platform_version,
        )
        .expect("expected transfer key pair");

        let sender_id = Identifier::new([0x11; 32]);
        let recipient_id = Identifier::new([0x22; 32]);

        let sender: Identity = IdentityV0 {
            id: sender_id,
            public_keys: BTreeMap::from([(1, auth_key.clone()), (2, transfer_key.clone())]),
            balance: 5_000_000_000_000, // 50 Dash
            revision: 0,
        }
        .into();
        let recipient: Identity = IdentityV0 {
            id: recipient_id,
            public_keys: BTreeMap::new(),
            balance: 1_000_000_000,
            revision: 0,
        }
        .into();

        platform
            .drive
            .add_new_identity(
                sender,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add sender");
        platform
            .drive
            .add_new_identity(
                recipient,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add recipient");

        // 1. Small (~140 B) credit transfer with user_fee_increase = 100.
        let mut small_transfer: StateTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
                identity_id: sender_id,
                recipient_id,
                amount: 100_000,
                nonce: 1,
                user_fee_increase: 100,
                signature_public_key_id: transfer_key.id(),
                signature: Default::default(),
            })
            .into();
        small_transfer
            .sign(&transfer_key, transfer_priv.as_slice(), &NativeBlsModule)
            .expect("expected to sign transfer");
        let small_bytes = small_transfer
            .serialize_to_bytes()
            .expect("expected to serialize small transfer");
        assert!(
            small_bytes.len() < 250,
            "expected compact transfer (<250 B), got {} B",
            small_bytes.len()
        );

        // 2. Zero user_fee_increase transfer must keep priority 0 (FIFO).
        let mut zero_ufi_transfer: StateTransition =
            IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
                identity_id: sender_id,
                recipient_id,
                amount: 100_000,
                nonce: 2,
                user_fee_increase: 0,
                signature_public_key_id: transfer_key.id(),
                signature: Default::default(),
            })
            .into();
        zero_ufi_transfer
            .sign(&transfer_key, transfer_priv.as_slice(), &NativeBlsModule)
            .expect("expected to sign zero-ufi transfer");
        let zero_ufi_bytes = zero_ufi_transfer
            .serialize_to_bytes()
            .expect("expected to serialize zero-ufi transfer");

        // 3. Large (~100 KB) DataContractCreate with user_fee_increase = 1000.
        let mut document_schemas: BTreeMap<String, Value> = BTreeMap::new();
        for doc_idx in 0..60 {
            let mut props = Vec::new();
            for prop_idx in 0..45 {
                let prop_name = format!("field_long_property_name_{doc_idx:02}_{prop_idx:02}");
                props.push((
                    Value::Text(prop_name),
                    Value::Map(vec![
                        (Value::Text("type".into()), Value::Text("string".into())),
                        (Value::Text("maxLength".into()), Value::U64(64)),
                        (Value::Text("position".into()), Value::U64(prop_idx)),
                    ]),
                ));
            }
            document_schemas.insert(
                format!("doc_{doc_idx:02}"),
                Value::Map(vec![
                    (Value::Text("type".into()), Value::Text("object".into())),
                    (Value::Text("properties".into()), Value::Map(props)),
                    (
                        Value::Text("additionalProperties".into()),
                        Value::Bool(false),
                    ),
                ]),
            );
        }
        let factory = DataContractFactory::new(protocol_version).expect("expected factory");
        let created_contract = factory
            .create(sender_id, 3, Value::from(document_schemas), None, None)
            .expect("expected created contract");
        let mut large_contract_create: StateTransition = created_contract
            .try_into_platform_versioned(platform_version)
            .expect("expected contract create transition");
        large_contract_create.set_user_fee_increase(1000);
        large_contract_create
            .sign(&auth_key, auth_priv.as_slice(), &NativeBlsModule)
            .expect("expected to sign large contract create");
        let large_bytes = large_contract_create
            .serialize_to_bytes()
            .expect("expected to serialize large contract create");
        assert!(
            (90_000..=112_000).contains(&large_bytes.len()),
            "expected ~100 KB contract create transition, got {} B",
            large_bytes.len()
        );

        let small_first = platform
            .check_tx(
                small_bytes.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected check_tx Ok for small transfer");
        assert!(
            small_first.is_valid(),
            "small transfer must pass FirstTimeCheck: {:?}",
            small_first.errors
        );
        let small_recheck = platform
            .check_tx(
                small_bytes.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected recheck Ok for small transfer");
        assert!(small_recheck.is_valid());

        let large_first = platform
            .check_tx(
                large_bytes.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected check_tx Ok for large contract create");
        assert!(
            large_first.is_valid(),
            "large contract create must pass FirstTimeCheck: {:?}",
            large_first.errors
        );
        let large_recheck = platform
            .check_tx(
                large_bytes.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected recheck Ok for large contract create");
        assert!(large_recheck.is_valid());

        let zero_first = platform
            .check_tx(
                zero_ufi_bytes.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected check_tx Ok for zero-ufi transfer");
        assert!(zero_first.is_valid());
        let zero_recheck = platform
            .check_tx(
                zero_ufi_bytes.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected recheck Ok for zero-ufi transfer");
        assert!(zero_recheck.is_valid());

        let small_priority = small_first.data.unwrap().priority;
        let large_priority = large_first.data.unwrap().priority;
        assert_eq!(small_bytes.len(), 140);
        assert_eq!(small_priority, 714_285);
        assert_eq!(large_bytes.len(), 97_964);
        assert_eq!(large_priority, 10_207);
        assert_eq!(small_priority, small_recheck.data.unwrap().priority);
        assert_eq!(large_priority, large_recheck.data.unwrap().priority);
        assert_eq!(zero_first.data.unwrap().priority, 0);
        assert_eq!(zero_recheck.data.unwrap().priority, 0);
        assert!(
            small_priority > large_priority,
            "expected small transfer (len={}, ufi=100, priority={}) to beat large transition (len={}, ufi=1000, priority={})",
            small_bytes.len(),
            small_priority,
            large_bytes.len(),
            large_priority
        );
    }

    #[test]
    fn data_contract_create_check_tx_after_identity_balance_used_up() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            // we have enough balance only for 1 insertion (this is where this test is different);
            // from protocol version 15 one insertion stores the contract compiled, about 1.8
            // times its bytes, DashPay v3 adds its declarations and a document type, and DashPay
            // v4 the private `privateContactRequestV2`, so it needs more
            balance: 29_500_000_000,
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let validation_result = platform
            .check_tx(
                serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // the identity shouldn't have enough balance anymore
    }

    #[test]
    fn data_contract_update_check_tx_first_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(1)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let dashpay_created_contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut modified_dashpay_contract = dashpay_created_contract.data_contract().clone();
        let mut create_contract_state_transition: StateTransition = dashpay_created_contract
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.aggregated_fees().processing_fee, 2483610);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Now let's do the data contract update
        let _dashpay_id = modified_dashpay_contract.id();
        // we need to alter dashpay to make it invalid

        modified_dashpay_contract.set_version(2);

        let document_types = modified_dashpay_contract.document_types_mut();

        let dpns_contract =
            get_dpns_data_contract_fixture(Some(identity.id()), 1, protocol_version)
                .data_contract_owned();

        document_types.insert(
            "preorder".to_string(),
            dpns_contract
                .document_type_for_name("preorder")
                .expect("expected document type")
                .to_owned_document_type(),
        );

        let mut update_contract_state_transition: StateTransition =
            DataContractUpdateTransition::try_from_platform_versioned(
                (modified_dashpay_contract, 2),
                platform_version,
            )
            .expect("expected a state transition")
            .into();

        update_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized_update = update_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                serialized_update.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let update_processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized_update),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // We have one invalid paid for state transition
        assert_eq!(update_processing_result.valid_count(), 1);

        assert_eq!(
            update_processing_result.aggregated_fees().processing_fee,
            2495990
        );

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[test]
    fn data_contract_update_check_tx_latest_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 100_000_000_000, // 1.0 Dash
            revision: 0,
        }
        .into();

        let dashpay_created_contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut modified_dashpay_contract = dashpay_created_contract.data_contract().clone();
        let mut create_contract_state_transition: StateTransition = dashpay_created_contract
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            // from protocol version 14 the contract's version item is stored in the contract's
            // other tree (one more tree insert), the config is version 2 (one more byte), and
            // the larger DashPay v2 schema adds byte-billed contract bytes
            // from protocol version 15 the contract is stored compiled (format version 2), about
            // 1.8 times its bytes, which are byte-billed, and checking its compiled size is
            // charged per compiled byte
            // and a document type's schema size is billed at least the values the
            // repeated-key walk read; the DashPay v3 schema adds its declarations, the
            // privateContactRequest type (one more document type registration fee) and the
            // contact request's encryptedShieldedAddress, and each of its four compiled document
            // types records the width of its sums (one byte each)
            // from protocol version 16 the transition carries typed definitions, and a
            // document type's size is billed as the bytes its definition and the contract's
            // definitions encode to, not the values of its schema
            // and the contract is stored as those definitions alone (format version 3), with
            // no schema and no compiled document type: far fewer byte-billed bytes
            // and its size is checked, and charged per byte, on its stored bytes plus the
            // bytes its document types compile to, which are measured and not stored
            // the DashPay v4 schema this copy registers adds the profile's post-quantum
            // Platform address and its rule, and the rule that keeps the earlier address as
            // stored: 431 more bytes as definitions
            // and a compiled document type is in form 1, which holds its permissions (one byte
            // more for each of the contract's four types, none declaring permissions)
            // and DashPay v4 adds the private type `privateContactRequestV2`: a fifth document
            // type to register, without an index, and its definition's bytes
            // From protocol version 16 an identity signature also pays for hashing the
            // transition's signable bytes (+380_100 in fees).
            // and DashPay v4 closes `contactRequest` and `privateContactRequest` to new ones
            // (`creationRestrictionMode` 2 in both definitions, +840 in fees)
            28018604940
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Now let's do the data contract update
        let _dashpay_id = modified_dashpay_contract.id();
        // we need to alter dashpay to make it invalid

        modified_dashpay_contract.set_version(2);

        let document_types = modified_dashpay_contract.document_types_mut();

        let dpns_contract =
            get_dpns_data_contract_fixture(Some(identity.id()), 1, protocol_version)
                .data_contract_owned();

        document_types.insert(
            "preorder".to_string(),
            dpns_contract
                .document_type_for_name("preorder")
                .expect("expected document type")
                .to_owned_document_type(),
        );

        let mut update_contract_state_transition: StateTransition =
            DataContractUpdateTransition::try_from_platform_versioned(
                (modified_dashpay_contract, 2),
                platform_version,
            )
            .expect("expected a state transition")
            .into();

        update_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized_update = update_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                serialized_update.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let update_processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized_update),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // We have one invalid paid for state transition
        assert_eq!(update_processing_result.valid_count(), 1);

        assert_eq!(
            update_processing_result.aggregated_fees().processing_fee,
            // from protocol version 14 the contract's version item is stored in the contract's
            // other tree (an update reads what key `2` holds, billed, before writing under it),
            // the config is version 2, and the larger DashPay v2 schema adds byte-billed
            // contract bytes; the DPNS v3 preorder type the update copies in has its own
            // (its per-owner index, its non-unique `nameHashAndHeight` index and its countable
            // `nameHash` index each registered at 0.01 Dash, `$createdAt` and
            // `$createdAtBlockHeight` required, a ttl, the `atMostAThousandPerName` rule); from
            // protocol version 15 the contract is read and stored compiled (format version 2),
            // about 1.8 times its bytes, which are byte-billed, and checking its compiled size
            // is charged per compiled byte
            // and a document type's schema size is billed at least the values the
            // repeated-key walk read; the DashPay v3 schema adds its declarations, the
            // privateContactRequest type (one more document type registration fee) and the
            // contact request's encryptedShieldedAddress, and each compiled document type of the
            // contract read and of the one stored records the width of its sums (one byte each)
            // from protocol version 16 the transition carries typed definitions, and a
            // document type's size is billed as the bytes its definition and the contract's
            // definitions encode to, not the values of its schema
            // and the contract is stored as those definitions alone (format version 3), with
            // no schema and no compiled document type: far fewer byte-billed bytes
            // and its size is checked, and charged per byte, on its stored bytes plus the
            // bytes its document types compile to, which are measured and not stored
            // the DashPay v4 schema this copy holds adds the profile's post-quantum
            // Platform address and its rule, and the rule that keeps the earlier address as
            // stored: 431 more bytes as definitions, read and stored
            // and a compiled document type is in form 1, which holds its permissions (one byte
            // more for each of the updated contract's types, none declaring permissions)
            // and DashPay v4 adds the private type `privateContactRequestV2`: a sixth document
            // type in the updated contract, without an index, and its definition's bytes, read
            // and stored
            // From protocol version 16 an identity signature also pays for hashing the
            // transition's signable bytes (+415_100 in fees).
            // and DashPay v4 closes `contactRequest` and `privateContactRequest` to new ones
            // (`creationRestrictionMode` 2 in both definitions, read and stored: +960 in fees)
            // From protocol version 17 an update also pays for building the contract it
            // replaces (+320_352).
            33004415982
        );

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    /// Protocol version 13 stores no contract version item, so the update fee stays where it
    /// was before protocol version 14 added the item.
    #[test]
    fn data_contract_update_check_tx_protocol_version_13() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(13)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 100_000_000_000, // 1.0 Dash
            revision: 0,
        }
        .into();

        let dashpay_created_contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut modified_dashpay_contract = dashpay_created_contract.data_contract().clone();
        let mut create_contract_state_transition: StateTransition = dashpay_created_contract
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            24002489210
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Now let's do the data contract update
        let _dashpay_id = modified_dashpay_contract.id();
        // we need to alter dashpay to make it invalid

        modified_dashpay_contract.set_version(2);

        let document_types = modified_dashpay_contract.document_types_mut();

        let dpns_contract =
            get_dpns_data_contract_fixture(Some(identity.id()), 1, protocol_version)
                .data_contract_owned();

        document_types.insert(
            "preorder".to_string(),
            dpns_contract
                .document_type_for_name("preorder")
                .expect("expected document type")
                .to_owned_document_type(),
        );

        let mut update_contract_state_transition: StateTransition =
            DataContractUpdateTransition::try_from_platform_versioned(
                (modified_dashpay_contract, 2),
                platform_version,
            )
            .expect("expected a state transition")
            .into();

        update_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized_update = update_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                serialized_update.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let update_processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized_update),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // We have one invalid paid for state transition
        assert_eq!(update_processing_result.valid_count(), 1);

        assert_eq!(
            update_processing_result.aggregated_fees().processing_fee,
            27002504030
        );

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[test]
    fn data_contract_update_check_tx_for_invalid_update_first_protocol_version() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(1)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let dashpay_created_contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut modified_dashpay_contract = dashpay_created_contract.data_contract().clone();
        let mut create_contract_state_transition: StateTransition = dashpay_created_contract
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(processing_result.aggregated_fees().processing_fee, 2483610);

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Now let's do the data contract update
        let dashpay_id = modified_dashpay_contract.id();
        // we need to alter dashpay to make it invalid

        let document_types = modified_dashpay_contract.document_types_mut();

        let parameters = RandomDocumentTypeParameters {
            new_fields_optional_count_range: 5..6,
            new_fields_required_count_range: 3..4,
            new_indexes_count_range: Default::default(),
            field_weights: FieldTypeWeights {
                string_weight: 5,
                float_weight: 3,
                integer_weight: 2,
                date_weight: 0,
                boolean_weight: 1,
                byte_array_weight: 0,
            },
            field_bounds: FieldMinMaxBounds {
                string_min_len: Default::default(),
                string_has_min_len_chance: 0.0,
                string_max_len: Default::default(),
                string_has_max_len_chance: 0.0,
                integer_min: Default::default(),
                integer_has_min_chance: 0.0,
                integer_max: Default::default(),
                integer_has_max_chance: 0.0,
                float_min: Default::default(),
                float_has_min_chance: 0.0,
                float_max: Default::default(),
                float_has_max_chance: 0.0,
                date_min: 0,
                date_max: 100,
                byte_array_min_len: Default::default(),
                byte_array_has_min_len_chance: 0.0,
                byte_array_max_len: Default::default(),
                byte_array_has_max_len_chance: 0.0,
            },
            keep_history_chance: 0.0,
            documents_mutable_chance: 0.0,
            documents_can_be_deleted_chance: 0.0,
        };

        let mut rng = StdRng::seed_from_u64(6);

        document_types.insert(
            "invalid".to_string(),
            DocumentType::V0(
                DocumentTypeV0::invalid_random_document_type(
                    parameters,
                    dashpay_id,
                    &mut rng,
                    platform_version,
                )
                .expect("expected an invalid document type"),
            ),
        );

        let mut update_contract_state_transition: StateTransition =
            DataContractUpdateTransition::try_from_platform_versioned(
                (modified_dashpay_contract, 2),
                platform_version,
            )
            .expect("expected a state transition")
            .into();

        update_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized_update = update_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                serialized_update.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized_update),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // We have one invalid paid for state transition
        assert_eq!(processing_result.invalid_paid_count(), 1);

        assert_eq!(processing_result.aggregated_fees().processing_fee, 448640);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    /// Pinned to protocol version 15, the last one whose transitions carry schemas: the update's
    /// document type is invalid for an unknown keyword, `invalid`, which only a schema can hold.
    /// From protocol version 16 a transition carries typed definitions, which hold no unknown
    /// keyword, so no transition can carry this update. Named for protocol version 15 since it
    /// stopped running at the latest one.
    #[test]
    fn data_contract_update_check_tx_for_invalid_update_protocol_version_15() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_initial_protocol_version(15)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 100_000_000_000, // 1 Dash
            revision: 0,
        }
        .into();

        let dashpay_created_contract =
            get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut modified_dashpay_contract = dashpay_created_contract.data_contract().clone();
        let mut create_contract_state_transition: StateTransition = dashpay_created_contract
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_eq!(
            processing_result.aggregated_fees().processing_fee,
            // from protocol version 14 the contract's version item is stored in the contract's
            // other tree (one more tree insert), the config is version 2 (one more byte), and
            // the larger DashPay v2 schema adds byte-billed contract bytes
            // from protocol version 15 the contract is stored compiled (format version 2), about
            // 1.8 times its bytes, which are byte-billed, and checking its compiled size is
            // charged per compiled byte
            // and a document type's schema size is billed at least the values the
            // repeated-key walk read; the DashPay v3 schema adds its declarations, the
            // privateContactRequest type (one more document type registration fee) and the
            // contact request's encryptedShieldedAddress, and each of its four compiled document
            // types records the width of its sums (one byte each)
            26005989310
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Now let's do the data contract update
        let dashpay_id = modified_dashpay_contract.id();
        // we need to alter dashpay to make it invalid

        let document_types = modified_dashpay_contract.document_types_mut();

        let parameters = RandomDocumentTypeParameters {
            new_fields_optional_count_range: 5..6,
            new_fields_required_count_range: 3..4,
            new_indexes_count_range: Default::default(),
            field_weights: FieldTypeWeights {
                string_weight: 5,
                float_weight: 3,
                integer_weight: 2,
                date_weight: 0,
                boolean_weight: 1,
                byte_array_weight: 0,
            },
            field_bounds: FieldMinMaxBounds {
                string_min_len: Default::default(),
                string_has_min_len_chance: 0.0,
                string_max_len: Default::default(),
                string_has_max_len_chance: 0.0,
                integer_min: Default::default(),
                integer_has_min_chance: 0.0,
                integer_max: Default::default(),
                integer_has_max_chance: 0.0,
                float_min: Default::default(),
                float_has_min_chance: 0.0,
                float_max: Default::default(),
                float_has_max_chance: 0.0,
                date_min: 0,
                date_max: 100,
                byte_array_min_len: Default::default(),
                byte_array_has_min_len_chance: 0.0,
                byte_array_max_len: Default::default(),
                byte_array_has_max_len_chance: 0.0,
            },
            keep_history_chance: 0.0,
            documents_mutable_chance: 0.0,
            documents_can_be_deleted_chance: 0.0,
        };

        let mut rng = StdRng::seed_from_u64(6);

        document_types.insert(
            "invalid".to_string(),
            DocumentType::V0(
                DocumentTypeV0::invalid_random_document_type(
                    parameters,
                    dashpay_id,
                    &mut rng,
                    platform_version,
                )
                .expect("expected an invalid document type"),
            ),
        );

        let mut update_contract_state_transition: StateTransition =
            DataContractUpdateTransition::try_from_platform_versioned(
                (modified_dashpay_contract, 2),
                platform_version,
            )
            .expect("expected a state transition")
            .into();

        update_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized_update = update_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                serialized_update.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&serialized_update),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        // We have one invalid paid for state transition
        assert_eq!(processing_result.invalid_paid_count(), 1);

        // From protocol version 15 a document type's schema size is billed at least the
        // values the repeated-key walk read
        // and DashPay v3's declarations and its contact request's shielded address add to the
        // schema the validation is billed for
        assert_eq!(processing_result.aggregated_fees().processing_fee, 448970);

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(check_result.is_valid()); // it should still be valid, because we didn't commit the transaction

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let check_result = platform
            .check_tx(
                serialized_update.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(!check_result.is_valid()); // it should no longer be valid, because of the nonce check

        assert!(matches!(
            check_result.errors.first().expect("expected an error"),
            ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
        ));
    }

    #[tokio::test]
    async fn document_update_check_tx() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(3),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(19),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let dashpay =
            get_dashpay_contract_fixture(Some(identity.id()), 1, platform_version.protocol_version);
        let dashpay_contract = dashpay.data_contract().clone();
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let data_contract_create_serialized_transition = create_contract_state_transition
            .serialize_to_bytes()
            .expect("expected data contract create serialized state transition");

        let profile = dashpay_contract
            .document_type_for_name("profile")
            .expect("expected a profile document type");

        let entropy = Bytes32::random_with_rng(&mut rng);

        let mut document = profile
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identifier,
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version,
            )
            .expect("expected a random document");
        document
            .set_id_for_creation(profile, &entropy.0, 2, platform_version)
            .expect("expected to set the document id");

        document.set("avatarUrl", "http://test.com/bob.jpg".into());
        // The generator fills the payment addresses with random bytes, and a rule holds each
        // to its type byte: 0x00 or 0x01 for the Core address and, from DashPay v4 (protocol
        // version 16), 0x02 or 0x03 for the post-quantum Platform address, 33 bytes. The
        // 21-byte Platform address of DashPay v3 is one no create may carry from v4.
        if profile.properties().contains_key("corePaymentAddress") {
            document.set("corePaymentAddress", vec![0u8; 21].into());
            document.remove("platformPaymentAddress");
            document.set("postQuantumPlatformPaymentAddress", vec![2u8; 33].into());
        }

        let mut altered_document = document.clone();

        altered_document.increment_revision().unwrap();
        altered_document.set("displayName", "Samuel".into());
        altered_document.set("avatarUrl", "http://test.com/cat.jpg".into());

        let documents_batch_create_transition =
            BatchTransition::new_document_creation_transition_from_document(
                document,
                profile,
                entropy.0,
                &key,
                2,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_create_serialized_transition = documents_batch_create_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let documents_batch_update_transition =
            BatchTransition::new_document_replacement_transition_from_document(
                altered_document,
                profile,
                &key,
                3,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
            .await
            .expect("expect to create documents batch transition");

        let documents_batch_update_serialized_transition = documents_batch_update_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");

        assert!(
            matches!(validation_result, SuccessfulPaidExecution(..)),
            "{:?}",
            validation_result
        );

        let validation_result = platform
            .execute_tx(data_contract_create_serialized_transition, &transaction)
            .expect("expected to execute data_contract_create tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));
        let validation_result = platform
            .execute_tx(documents_batch_create_serialized_transition, &transaction)
            .expect("expected to execute document_create tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let validation_result = platform
            .check_tx(
                documents_batch_update_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);
    }

    #[tokio::test]
    async fn identity_top_up_check_tx() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(3),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(19),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof_top_up = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity,
                asset_lock_proof_top_up,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_top_up_serialized_transition, &transaction)
            .expect("expected to execute identity top up tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");
    }

    #[tokio::test]
    async fn identity_cant_double_top_up() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(3),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(19),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof_top_up = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity,
                asset_lock_proof_top_up,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_top_up_serialized_transition.clone(), &transaction)
            .expect("expected to execute identity top up tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::BasicError(
                BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
            )
        ));

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::BasicError(
                BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
            )
        ));
    }

    #[test]
    fn identity_top_up_with_unknown_identity_doesnt_panic() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(19),
            platform_version,
        )
        .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof_top_up = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity,
                asset_lock_proof_top_up,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        // This will error because we never created the identity

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::SignatureError(SignatureError::IdentityNotFoundError(_))
        ));
    }

    #[tokio::test]
    async fn identity_cant_create_with_used_outpoint() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(3),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(19),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof_top_up = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity,
                asset_lock_proof_top_up.clone(),
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_top_up_serialized_transition.clone(), &transaction)
            .expect("expected to execute identity top up tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        // At this point we try creating a new identity with a used asset lock

        let mut signer = SimpleSigner::default();

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(4),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(50),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let identifier = asset_lock_proof_top_up
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof_top_up,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_create_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::BasicError(
                BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
            )
        ));

        let validation_result = platform
            .check_tx(
                identity_create_serialized_transition.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::BasicError(
                BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
            )
        ));
    }

    #[tokio::test]
    async fn identity_can_create_with_semi_used_outpoint() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(3),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(19),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        // An identity without a master key fails the key structure check. The asset lock key
        // signs the keys, so that failure is charged to the asset lock, which is then partially
        // used
        let (critical_key_in_place_of_master, critical_private_key_in_place_of_master) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                0,
                Some(23),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(
            critical_key_in_place_of_master.clone(),
            critical_private_key_in_place_of_master,
        );

        let identity_without_master_key: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, critical_key_in_place_of_master), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity_without_master_key,
                asset_lock_proof.clone(),
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition.clone(), &transaction)
            .expect("expected to execute identity_create tx");
        assert!(matches!(validation_result, UnsuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        // The same signed bytes again are a replay, so this is unpaid
        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");

        assert!(matches!(
            validation_result,
            UnpaidConsensusExecutionError(..)
        ));

        // The valid identity's keys differ from the refused one's, so its signable bytes are not
        // a replay; it uses the balance left in the partially used asset lock
        let valid_identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let valid_identity_create_serialized_transition = valid_identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(valid_identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");

        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof_top_up = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity,
                asset_lock_proof_top_up.clone(),
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_top_up_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert_eq!(validation_result.errors.as_slice(), &[]);

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_top_up_serialized_transition.clone(), &transaction)
            .expect("expected to execute identity top up tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        // At this point we try creating a new identity with a used asset lock

        let mut signer = SimpleSigner::default();

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(4),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(50),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let identifier = asset_lock_proof_top_up
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof_top_up,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let validation_result = platform
            .check_tx(
                identity_create_serialized_transition.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::BasicError(
                BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
            )
        ));

        let validation_result = platform
            .check_tx(
                identity_create_serialized_transition.as_slice(),
                Recheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to check tx");

        assert!(matches!(
            validation_result.errors.first().expect("expected an error"),
            ConsensusError::BasicError(
                BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(_)
            )
        ));
    }

    #[tokio::test]
    async fn identity_update_with_non_master_key_check_tx() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();

        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        // A key a transition may add from protocol version 16, where a lasting ECDSA key may
        // not be: the hash of an ML-DSA-65 key, which carries no proof of possession. What is
        // checked here is the key that signs the update.
        let new_key_hash = [0x5a; 32];
        let new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            key_type: KeyType::ML_DSA_65_HASH256,
            read_only: false,
            data: new_key_hash.to_vec().into(),
            signature: Default::default(),
            contract_bounds: None,
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 0,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let validation_result = platform
            .check_tx(
                update_transition_bytes.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to execute identity top up tx");

        // Only master keys can sign an update

        assert_matches!(
            validation_result.errors.first(),
            Some(ConsensusError::SignatureError(
                SignatureError::InvalidSignaturePublicKeySecurityLevelError(_)
            ))
        );
    }

    #[tokio::test]
    async fn identity_update_with_encryption_key_check_tx() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform_version = PlatformVersion::latest();

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, _, key) =
            setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

        let mut rng = SecpStdRng::seed_from_u64(1);

        let platform_state = platform.state.load();

        let new_key_pair = random_secret_key(&mut rng);

        let mut new_key = IdentityPublicKeyInCreationV0 {
            id: 2,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            key_type: ECDSA_SECP256K1,
            read_only: true,
            data: new_key_pair.public_key().to_compressed().to_vec().into(),
            signature: Default::default(),
            contract_bounds: Some(SingleContractDocumentType {
                id: Dashpay.id(),
                document_type_name: "contactRequest".to_string(),
            }),
        };

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key.clone())],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let update_transition: StateTransition = update_transition.into();

        // The added key proves possession by signing the transition's signable bytes, which
        // leave the key signatures out
        let data = update_transition
            .signable_bytes()
            .expect("expected signable bytes");
        let secret = &new_key_pair;
        new_key.signature = signer::sign(&data, secret.to_bytes().as_ref())
            .expect("expected to sign")
            .to_vec()
            .into();

        let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
            identity_id: identity.id(),
            revision: 1,
            nonce: 1,
            add_public_keys: vec![IdentityPublicKeyInCreation::V0(new_key)],
            disable_public_keys: vec![],
            user_fee_increase: 0,
            signature_public_key_id: key.id(),
            signature: Default::default(),
        }
        .into();

        let mut update_transition: StateTransition = update_transition.into();

        update_transition.set_signature(
            signer
                .sign(&key, data.as_slice())
                .await
                .expect("expected to sign"),
        );

        let update_transition_bytes = update_transition
            .serialize_to_bytes()
            .expect("expected to serialize");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let validation_result = platform
            .check_tx(
                update_transition_bytes.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to execute identity top up tx");

        // we shouldn't have any errors

        assert_eq!(validation_result.errors.len(), 0);
    }

    /// The fee estimate reads the stored keys an update disables; a key id the identity does
    /// not have must be refused with the consensus error before it, not fail as a Drive
    /// internal error, while a key it has passes the check and gets its fee estimated.
    /// Checked at protocol version 14 and the latest version.
    #[tokio::test]
    async fn should_refuse_identity_update_disabling_a_missing_key_with_a_consensus_error() {
        for (protocol_version, disable_key_id) in [14, PlatformVersion::latest().protocol_version]
            .into_iter()
            .flat_map(|version| [(version, 42), (version, 1)])
        {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("expected a platform version");

            let platform_config = PlatformConfig {
                testing_configs: PlatformTestConfig {
                    disable_instant_lock_signature_verification: true,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut platform = TestPlatformBuilder::new()
                .with_config(platform_config)
                .with_initial_protocol_version(protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, _, key) =
                setup_identity_return_master_key(&mut platform, 958, dash_to_credits!(0.1));

            let platform_state = platform.state.load();

            let update_transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                identity_id: identity.id(),
                revision: 1,
                nonce: 1,
                add_public_keys: vec![],
                disable_public_keys: vec![disable_key_id],
                user_fee_increase: 0,
                signature_public_key_id: key.id(),
                signature: Default::default(),
            }
            .into();

            let mut update_transition: StateTransition = update_transition.into();

            let data = update_transition
                .signable_bytes()
                .expect("expected signable bytes");
            update_transition.set_signature(
                signer
                    .sign(&key, data.as_slice())
                    .await
                    .expect("expected to sign"),
            );

            let update_transition_bytes = update_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let validation_result = platform
                .check_tx(
                    update_transition_bytes.as_slice(),
                    FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected a consensus error, not an internal error");

            if disable_key_id == 42 {
                assert_matches!(
                    validation_result.errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::MissingIdentityPublicKeyIdsError(error)
                    )] if error.ids() == &vec![42],
                    "protocol version {protocol_version}"
                );
            } else {
                assert!(
                    validation_result.errors.is_empty(),
                    "protocol version {protocol_version}: {:?}",
                    validation_result.errors
                );
                assert!(
                    validation_result
                        .data
                        .as_ref()
                        .and_then(|result| result.fee_result.as_ref())
                        .is_some(),
                    "protocol version {protocol_version}: expected a fee estimate"
                );
            }
        }
    }

    #[tokio::test]
    async fn token_mint_confirmation_check_tx() {
        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let mut rng = StdRng::seed_from_u64(49853);

        let (identity, signer, key) =
            setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

        let (identity_2, signer2, key2) =
            setup_identity(&mut platform, rng.gen(), dash_to_credits!(0.5));

        let (contract, token_id) = create_token_contract_with_owner_identity(
            &mut platform,
            identity.id(),
            Some(|token_configuration: &mut TokenConfiguration| {
                token_configuration.set_manual_minting_rules(ChangeControlRules::V0(
                    ChangeControlRulesV0 {
                        authorized_to_make_change: AuthorizedActionTakers::Group(0),
                        admin_action_takers: AuthorizedActionTakers::NoOne,
                        changing_authorized_action_takers_to_no_one_allowed: false,
                        changing_admin_action_takers_to_no_one_allowed: false,
                        self_changing_admin_action_takers_allowed: false,
                    },
                ));
            }),
            None,
            Some(
                [(
                    0,
                    Group::V0(GroupV0 {
                        members: [(identity.id(), 1), (identity_2.id(), 1)].into(),
                        required_power: 2,
                    }),
                )]
                .into(),
            ),
            None,
            platform_version,
        );

        let token_mint_transition = BatchTransition::new_token_mint_transition(
            token_id,
            identity.id(),
            contract.id(),
            0,
            1337,
            Some(identity.id()),
            None,
            Some(GroupStateTransitionInfoStatus::GroupStateTransitionInfoProposer(0)),
            &key,
            2,
            0,
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expect to create documents batch transition");

        let token_mint_serialized_transition = token_mint_transition
            .serialize_to_bytes()
            .expect("expected documents batch serialized state transition");

        let transaction = platform.drive.grove.start_transaction();

        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&token_mint_serialized_transition),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let action_id = TokenMintTransition::calculate_action_id_with_fields(
            token_id.as_bytes(),
            identity.id().as_bytes(),
            2,
            1337,
        );

        let confirm_transition = BatchTransition::new_token_mint_transition(
            token_id,
            identity_2.id(),
            contract.id(),
            0,
            1337,
            Some(identity.id()),
            None,
            Some(
                GroupStateTransitionInfoStatus::GroupStateTransitionInfoOtherSigner(
                    GroupStateTransitionInfo {
                        group_contract_position: 0,
                        action_id,
                        action_is_proposer: false,
                    },
                ),
            ),
            &key2,
            2,
            0,
            &signer2,
            platform_version,
            None,
        )
        .await
        .expect("expected to create confirmation transition");

        let confirm_serialized = confirm_transition
            .serialize_to_bytes()
            .expect("expected serialization");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let result = platform
            .check_tx(
                confirm_serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected to validate with check_tx");

        assert!(result.is_valid());

        let transaction = platform.drive.grove.start_transaction();

        platform
            .platform
            .process_raw_state_transitions(
                std::slice::from_ref(&confirm_serialized),
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let post_commit_result = platform
            .check_tx(
                confirm_serialized.as_slice(),
                FirstTimeCheck,
                &platform_ref,
                platform_version,
            )
            .expect("expected re-check after commit");

        assert!(!post_commit_result.is_valid());
        assert!(matches!(
            post_commit_result.errors.first(),
            Some(ConsensusError::StateError(
                StateError::InvalidIdentityNonceError(_)
            ))
        ));
    }

    /// CheckTx must NEVER mutate committed GroveDB state — the broad-sweep guard for the
    /// 2026-06-10 devnet paloma chain halt (height 788).
    ///
    /// CheckTx fee estimation runs `validate_fees_of_event(..., transaction: None, ...)` (see
    /// `check_tx_v0` above), so an eager GroveDB write anywhere on the CheckTx path (e.g. inside
    /// a drive-op converter, as the pre-#3823 shielded `InsertNullifiers` arm did with
    /// `store_nullifiers_for_block`) commits straight to disk on every node that validates the
    /// gossiped transition. The on-disk root then diverges from the signed app hash and every
    /// proposer panics with "drive and platform state app hash mismatch" — a chain halt that
    /// restarts cannot heal because the write is durable. This test covers the identity-paid
    /// (`ExecutionEvent::Paid`) estimation arm; the asset-lock arm is covered by
    /// `check_tx_does_not_mutate_committed_state_identity_top_up` below, and the exact type-20
    /// shape that halted paloma by `check_tx_fee_estimation_does_not_mutate_committed_state` in
    /// `identity_create_from_shielded_pool/tests.rs`.
    #[test]
    fn check_tx_does_not_mutate_committed_state_data_contract_create() {
        use crate::test::helpers::state_mutation_guard::assert_committed_root_hash_unchanged;

        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let protocol_version = platform_state.current_protocol_version_in_consensus();
        let platform_version = PlatformVersion::get(protocol_version).unwrap();

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([
                158, 113, 180, 126, 91, 83, 62, 44, 83, 54, 97, 88, 240, 215, 84, 139, 167, 156,
                166, 203, 222, 4, 64, 31, 215, 199, 149, 151, 190, 246, 251, 44,
            ]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 30_000_000_000, // 0.3 Dash
            revision: 0,
        }
        .into();

        let dashpay = get_dashpay_contract_fixture(Some(identity.id()), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let first_time_result = assert_committed_root_hash_unchanged(
            &platform.drive,
            platform_version,
            "check_tx FirstTimeCheck (data contract create)",
            || {
                platform.check_tx(
                    serialized.as_slice(),
                    FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
            },
        )
        .expect("expected to check tx");
        // The fixture must stay a VALID transition: an early consensus rejection would skip the
        // fee-estimation stage and the invariant would be checked against a no-op.
        assert!(
            first_time_result.is_valid(),
            "fixture must remain valid so fee estimation actually runs: {:?}",
            first_time_result.errors
        );

        let recheck_result = assert_committed_root_hash_unchanged(
            &platform.drive,
            platform_version,
            "check_tx Recheck (data contract create)",
            || {
                platform.check_tx(
                    serialized.as_slice(),
                    Recheck,
                    &platform_ref,
                    platform_version,
                )
            },
        )
        .expect("expected to check tx");
        assert!(recheck_result.is_valid());
    }

    /// CheckTx for an asset-lock-funded transition (identity top up) must not mutate committed
    /// GroveDB state. Same invariant as
    /// `check_tx_does_not_mutate_committed_state_data_contract_create` (see its docs for the
    /// paloma height-788 halt), exercised through the `PaidFromAssetLock` fee-estimation arm and
    /// the asset-lock Recheck path.
    #[tokio::test]
    async fn check_tx_does_not_mutate_committed_state_identity_top_up() {
        use crate::test::helpers::state_mutation_guard::assert_committed_root_hash_unchanged;

        let platform_config = PlatformConfig {
            testing_configs: PlatformTestConfig {
                disable_instant_lock_signature_verification: true,
                ..Default::default()
            },
            ..Default::default()
        };

        let platform = TestPlatformBuilder::new()
            .with_config(platform_config)
            .build_with_mock_rpc();

        let platform_state = platform.state.load();
        let platform_version = platform_state.current_platform_version().unwrap();

        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let mut signer = SimpleSigner::default();

        let mut rng = StdRng::seed_from_u64(567);

        let (master_key, master_private_key) =
            IdentityPublicKey::random_addable_master_authentication_key(
                0,
                Some(3),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(master_key.clone(), master_private_key);

        let (key, private_key) =
            IdentityPublicKey::random_addable_critical_level_authentication_key(
                1,
                Some(19),
                platform_version,
            )
            .expect("expected to get key pair");

        signer.add_identity_public_key(key.clone(), private_key);

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identifier = asset_lock_proof
            .create_identifier()
            .expect("expected an identifier");

        let identity: Identity = IdentityV0 {
            id: identifier,
            public_keys: BTreeMap::from([(0, master_key.clone()), (1, key.clone())]),
            balance: 1000000000,
            revision: 0,
        }
        .into();

        let identity_create_transition: StateTransition =
            IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                &identity,
                asset_lock_proof,
                pk.as_slice(),
                &signer,
                &NativeBlsModule,
                0,
                platform_version,
            )
            .await
            .expect("expected an identity create transition");

        let identity_create_serialized_transition = identity_create_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");

        let transaction = platform.drive.grove.start_transaction();

        let validation_result = platform
            .execute_tx(identity_create_serialized_transition, &transaction)
            .expect("expected to execute identity_create tx");
        assert!(matches!(validation_result, SuccessfulPaidExecution(..)));

        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit transaction");

        let (_, pk) = ECDSA_SECP256K1
            .random_public_and_private_key_data(&mut rng, platform_version)
            .unwrap();

        let asset_lock_proof_top_up = instant_asset_lock_proof_fixture(
            Some(PrivateKey::from_byte_array(&pk, Network::Testnet).unwrap()),
            None,
        );

        let identity_top_up_transition: StateTransition =
            IdentityTopUpTransition::try_from_identity_with_private_key(
                &identity,
                asset_lock_proof_top_up,
                pk.as_slice(),
                0,
                platform_version,
                None,
            )
            .expect("expected an identity create transition");

        let identity_top_up_serialized_transition = identity_top_up_transition
            .serialize_to_bytes()
            .expect("serialized state transition");

        let first_time_result = assert_committed_root_hash_unchanged(
            &platform.drive,
            platform_version,
            "check_tx FirstTimeCheck (identity top up)",
            || {
                platform.check_tx(
                    identity_top_up_serialized_transition.as_slice(),
                    FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
            },
        )
        .expect("expected to check tx");
        // The fixture must stay a VALID transition: an early consensus rejection would skip the
        // fee-estimation stage and the invariant would be checked against a no-op.
        assert!(
            first_time_result.is_valid(),
            "fixture must remain valid so fee estimation actually runs: {:?}",
            first_time_result.errors
        );

        let recheck_result = assert_committed_root_hash_unchanged(
            &platform.drive,
            platform_version,
            "check_tx Recheck (identity top up)",
            || {
                platform.check_tx(
                    identity_top_up_serialized_transition.as_slice(),
                    Recheck,
                    &platform_ref,
                    platform_version,
                )
            },
        )
        .expect("expected to check tx");
        assert!(recheck_result.is_valid());
    }

    /// A platform at `protocol_version` holding one identity, and that identity's serialized,
    /// signed DashPay contract create.
    fn platform_with_signed_data_contract_create(
        protocol_version: ProtocolVersion,
    ) -> (TempPlatform<MockCoreRPCLike>, Vec<u8>, Identifier) {
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc();
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a platform version");

        let (key, private_key) = IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            platform_version,
        )
        .expect("expected to get key pair");

        platform
            .drive
            .create_initial_state_structure(None, platform_version)
            .expect("expected to create state structure");
        let identity: Identity = IdentityV0 {
            id: Identifier::new([7; 32]),
            public_keys: BTreeMap::from([(1, key.clone())]),
            balance: 30_000_000_000, // 0.3 Dash
            revision: 0,
        }
        .into();
        let identity_id = identity.id();

        let dashpay = get_dashpay_contract_fixture(Some(identity_id), 1, protocol_version);
        let mut create_contract_state_transition: StateTransition = dashpay
            .try_into_platform_versioned(platform_version)
            .expect("expected a state transition");
        create_contract_state_transition
            .sign(&key, private_key.as_slice(), &NativeBlsModule)
            .expect("expected to sign transition");
        let serialized = create_contract_state_transition
            .serialize_to_bytes()
            .expect("serialized state transition");
        platform
            .drive
            .add_new_identity(
                identity,
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to insert identity");

        (platform, serialized, identity_id)
    }

    /// `raw` followed by `left_over` bytes.
    fn with_left_over_bytes(raw: &[u8], left_over: usize) -> Vec<u8> {
        let mut padded = raw.to_vec();
        padded.extend(std::iter::repeat_n(0u8, left_over));
        padded
    }

    /// Runs `raw` through `check_tx` and, in a transaction that is dropped afterwards, through
    /// block processing, returning the check result, the execution result and the identity's
    /// balance after processing.
    fn check_and_process(
        platform: &TempPlatform<MockCoreRPCLike>,
        raw: &[u8],
        identity_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> (
        ValidationResult<CheckTxResult, ConsensusError>,
        StateTransitionExecutionResult,
        u64,
    ) {
        let platform_state = platform.state.load();
        let platform_ref = PlatformRef {
            drive: &platform.drive,
            state: &platform_state,
            config: &platform.config,
            core_rpc: &platform.core_rpc,
        };

        let check_result = platform
            .check_tx(raw, FirstTimeCheck, &platform_ref, platform_version)
            .expect("expected to check tx");

        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &[raw.to_vec()],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process state transition");
        let balance = platform
            .drive
            .fetch_identity_balance(
                identity_id.to_buffer(),
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch the balance")
            .expect("expected the identity to exist");

        let [execution_result] = processing_result.execution_results().as_slice() else {
            panic!("expected one execution result");
        };
        (check_result, execution_result.clone(), balance)
    }

    // Each variant gets its own platform: processing a create caches the contract in Drive's
    // block cache, which outlives the dropped transaction.
    #[test]
    fn should_refuse_bytes_after_a_state_transition_unpaid_from_protocol_version_14() {
        let platform_version = PlatformVersion::latest();
        let (platform, serialized, identity_id) =
            platform_with_signed_data_contract_create(platform_version.protocol_version);

        let (check_result, execution_result, _) =
            check_and_process(&platform, &serialized, identity_id, platform_version);
        assert_eq!(check_result.errors.as_slice(), &[]);
        assert_matches!(
            execution_result,
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );

        for left_over in [1, 100] {
            let (platform, serialized, identity_id) =
                platform_with_signed_data_contract_create(platform_version.protocol_version);
            let padded = with_left_over_bytes(&serialized, left_over);
            let (check_result, execution_result, balance) =
                check_and_process(&platform, &padded, identity_id, platform_version);

            assert_matches!(
                check_result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::SerializedObjectParsingError(_)
                )]
            );
            assert_eq!(check_result.data.expect("check tx data").fee_result, None);
            assert_matches!(
                execution_result,
                StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::SerializedObjectParsingError(_)
                ))
            );
            assert_eq!(balance, 30_000_000_000, "nothing is charged");
        }
    }

    /// Protocol version 13 keeps decoding a transition with bytes after it as the transition
    /// alone, and executes it.
    #[test]
    fn should_accept_bytes_after_a_state_transition_at_protocol_version_13() {
        let platform_version = PlatformVersion::get(13).expect("protocol version 13 exists");

        for left_over in [0, 1, 100] {
            let (platform, serialized, identity_id) =
                platform_with_signed_data_contract_create(platform_version.protocol_version);
            let raw = with_left_over_bytes(&serialized, left_over);
            let (check_result, execution_result, balance) =
                check_and_process(&platform, &raw, identity_id, platform_version);

            assert_eq!(check_result.errors.as_slice(), &[]);
            assert_matches!(
                execution_result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            assert!(balance < 30_000_000_000, "the create is paid");
        }
    }
}
