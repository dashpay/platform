mod asset_lock_recheck;

pub(super) use asset_lock_recheck::recheck_asset_lock;
use crate::execution::validation::state_transition::address_funding_from_asset_lock::StateTransitionStructureKnownInStateValidationForAddressFundingFromAssetLockTransition;
use crate::error::Error;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::block::block_info::BlockInfo;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::fee::fee_result::FeeResult;
use drive::state_transition_action::batch::batched_transition::document_transition::document_base_transition_action::DocumentBaseTransitionActionAccessorsV0;
use crate::execution::validation::state_transition::check_tx_verification::sponsored_refusal::{signer_for_recheck, unreserved_reads};
use crate::execution::validation::state_transition::check_tx_verification::CheckTxExecutionEvent;
use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
use crate::execution::validation::state_transition::shield_from_asset_lock::StateTransitionShieldFromAssetLockTransitionActionTransformer;
use crate::execution::validation::state_transition::shield_from_identity::StateTransitionShieldFromIdentityTransitionActionTransformer;
use crate::platform_types::platform::PlatformRef;
use crate::execution::validation::state_transition::common::validate_identity_public_keys_limits::validate_identity_public_keys_not_expired;
use crate::platform_types::check_tx_proof_verifier::CheckTxProofVerifier;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::prelude::ConsensusValidationResult;
use dpp::serialization::Signable;
use dpp::state_transition::signable_bytes_hasher::SignableBytesHasher;
use dpp::ProtocolError;
use dpp::state_transition::StateTransition;
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use crate::error::execution::ExecutionError;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::execution::validation::state_transition::batch::{
    charge_pattern_matching, charge_rule_list_reads, rule_list_read_reservation,
};
use crate::execution::validation::state_transition::batch::choose_first_reservation;
use crate::execution::validation::state_transition::batch::erase_refund_recipient_reservation;
use crate::execution::validation::state_transition::batch::permission_reservation;
use crate::execution::validation::state_transition::batch::predicate_reservation;
use crate::execution::validation::state_transition::batch::reference_lookup_reservation;
use crate::execution::validation::state_transition::batch::share_transition_reservation;
use crate::execution::validation::state_transition::batch::transfer_recipient_reservation;
use crate::execution::validation::state_transition::data_contract_common::fee_shares_reservation::fee_shares_reservation;
use crate::execution::validation::state_transition::common::asset_lock::proof::verify_is_not_spent::AssetLockProofVerifyIsNotSpent;
use crate::execution::validation::state_transition::processor::address_witnesses::{StateTransitionAddressWitnessValidationV0, StateTransitionHasAddressWitnessValidationV0};
use crate::execution::validation::state_transition::processor::traits::shielded_proof::{
    validate_batch_token_pool_state_for_check_tx, StateTransitionHasShieldedProofValidationV0,
    StateTransitionShieldedMinimumFeeValidationV0, StateTransitionShieldedProofValidationV0,
};
use crate::execution::validation::state_transition::processor::addresses_minimum_balance::StateTransitionAddressesMinimumBalanceValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::processor::advanced_structure_without_state::StateTransitionAdvancedStructureValidationV0;
use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use crate::execution::validation::state_transition::processor::emergency_switches::StateTransitionEmergencySwitchValidationV0;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::identity_based_signature::StateTransitionIdentityBasedSignatureValidationV0;
use crate::execution::validation::state_transition::processor::identity_nonces::{StateTransitionHasIdentityNonceValidationV0, StateTransitionIdentityNonceValidationV0};
use crate::execution::validation::state_transition::processor::is_allowed::StateTransitionIsAllowedValidationV0;
use crate::execution::validation::state_transition::processor::state::StateTransitionStateValidation;
use crate::execution::validation::state_transition::ValidationMode;
use crate::execution::validation::state_transition::processor::traits::address_balances_and_nonces::StateTransitionAddressBalancesAndNoncesValidation;
use crate::execution::validation::state_transition::batch::BatchTransitionCheckTxStateValidatingTransformer;
use crate::execution::validation::state_transition::identity_update::added_key_proofs_of_possession::IdentityUpdateAddedKeyProofsOfPossessionValidation;
use crate::execution::validation::state_transition::common::validate_identity_public_key_contract_bounds::validate_identity_public_keys_contract_bounds;
use crate::execution::validation::state_transition::common::validate_identity_public_key_ids_exist_in_state::validate_identity_public_key_ids_exist_in_state;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions;
use dpp::state_transition::StateTransitionIdentityIdFromInputs;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::check_tx_schema_patterns::validate_contract_schema_patterns_for_check_tx;
use drive::state_transition_action::batch::batched_transition::document_transition::DocumentTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use std::collections::{BTreeMap, HashMap};
use dpp::address_funds::PlatformAddress;
use dpp::consensus::basic::identity::DuplicatedIdentityPublicKeyIdBasicError;
use dpp::consensus::basic::BasicError;
use dpp::consensus::signature::{IdentityNotFoundError, SignatureError};
use dpp::consensus::state::identity::duplicated_identity_public_key_id_state_error::DuplicatedIdentityPublicKeyIdStateError;
use dpp::consensus::state::identity::invalid_identity_revision_error::InvalidIdentityRevisionError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::{KeyID, PartialIdentity};
use dpp::prelude::AddressNonce;
use dpp::validation::SimpleConsensusValidationResult;
use drive::drive::Drive;

#[allow(clippy::too_many_arguments)]
fn transform_into_action_for_check_tx<C: CoreRPCLike>(
    state_transition: &StateTransition,
    platform: &PlatformRef<C>,
    remaining_address_balances: &Option<BTreeMap<PlatformAddress, (AddressNonce, Credits)>>,
    signer_identity: Option<&PartialIdentity>,
    validation_mode: ValidationMode,
    // Whether a batch is validated against the state as a block would, which the validation
    // mode of check tx leaves to the block (see `relies_on_gas_sponsor_to_pay`)
    validate_batch_against_state: bool,
    execution_context: &mut StateTransitionExecutionContext,
    proof_verifier: &CheckTxProofVerifier,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    match state_transition {
        // A batch is built at the block it would join, so the heights its documents are
        // stamped with are the ones that block stamps, whether its state is judged here or not
        StateTransition::Batch(transition) if validate_batch_against_state => transition
            .transform_into_action_validating_against_state_for_check_tx(
                TransitionForm::Legacy,
                platform,
                &next_block_info(platform.state.last_block_info()),
                signer_identity,
                validation_mode,
                execution_context,
                None,
            ),
        StateTransition::Batch(_) => state_transition.transform_into_action_for_signer(
            platform,
            &next_block_info(platform.state.last_block_info()),
            remaining_address_balances,
            signer_identity,
            validation_mode,
            execution_context,
            None,
        ),
        StateTransition::ShieldFromAssetLock(transition) => transition
            .transform_into_action_for_shield_from_asset_lock_transition(
                platform,
                state_transition.signable_bytes()?,
                validation_mode,
                platform.state.last_block_info(),
                execution_context,
                Some(proof_verifier),
                None,
            ),
        // Same shape as ShieldFromAssetLock: the proof is verified inside the transform so
        // block processing can turn a failure into a paid penalty; CheckTx passes its
        // admission budget and rejects on failure.
        StateTransition::ShieldFromIdentity(transition) => transition
            .transform_into_action_for_shield_from_identity_transition(
                platform,
                platform.state.last_block_info(),
                execution_context,
                Some(proof_verifier),
                None,
            ),
        _ => state_transition.transform_into_action_for_signer(
            platform,
            platform.state.last_block_info(),
            remaining_address_balances,
            signer_identity,
            validation_mode,
            execution_context,
            None,
        ),
    }
}

/// The block a batch would join: the one after the last committed block, so the block heights
/// its documents are stamped with, and an age counted in blocks (a `refersTo`'s
/// `minimumAgeBlocks`), are the ones that block sees. The first check and every recheck build
/// every batch here, and judge here the state of one whose signer relies on a gas sponsor.
/// Only the height moves: the time, epoch and core height stay the last block's, as the next
/// block's are not known yet.
pub(in crate::execution) fn next_block_info(last_block_info: &BlockInfo) -> BlockInfo {
    BlockInfo {
        height: last_block_info.height.saturating_add(1),
        ..*last_block_info
    }
}

/// The block check tx judges the state of `state_transition` at, or `None` where it leaves the
/// state to the block. The first check and every recheck ask here, so what one admits the other
/// does not evict for being judged differently.
///
/// The state is validated for a transition a block refuses without a fee
/// (`validates_full_state_on_check_tx`), and for a batch whose signer relies on a gas sponsor.
/// Such a batch joins the next block, so it is judged at that block's height: judged at the last
/// block's, a reveal exactly old enough for the next block would be refused although that block
/// accepts it.
fn block_info_for_state_validation(
    state_transition: &StateTransition,
    relies_on_gas_sponsor_to_pay: bool,
    last_block_info: &BlockInfo,
) -> Option<BlockInfo> {
    if relies_on_gas_sponsor_to_pay {
        Some(next_block_info(last_block_info))
    } else {
        state_transition
            .validates_full_state_on_check_tx()
            .then_some(*last_block_info)
    }
}

/// Checks that none of `public_keys` will fail Drive's dry-run key reference insertion with
/// `IdentityError::UniqueKeyAlreadyExists` during CheckTx fee estimation.
///
/// Computes each hashable key's hash once, queries the unique public key hash tree via
/// `drive.has_any_of_unique_public_key_hashes`, and then checks unique-type keys against the
/// non-unique public key hash tree (`drive.has_non_unique_public_key_hash`), mirroring Drive's
/// `insert_unique_public_key_hash_reference_to_identity_operations_v0`. Any collision is returned
/// as the version-appropriate consensus error so CheckTx never surfaces an internal `DriveError`.
/// Non-consensus mempool admission helper only.
pub(super) fn validate_public_key_hashes_not_in_state_for_check_tx(
    public_keys: &[IdentityPublicKeyInCreation],
    drive: &Drive,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    if public_keys.is_empty() {
        return Ok(SimpleConsensusValidationResult::default());
    }

    // Only hashable keys can be looked up in the key-hash trees. For
    // `IdentityCreateFromShieldedPool` on `FirstTimeCheck`, this runs before
    // `validate_shielded_proof` (which validates key structure and refuses malformed
    // key data such as wrong-length hash keys with `InvalidIdentityPublicKeyDataError`).
    // Skipping unhashable keys here lets `validate_shielded_proof` surface the consensus
    // error instead of propagating `key.hash()` as an internal `ProtocolError`.
    let mut hashable_keys: Vec<(&IdentityPublicKeyInCreation, [u8; 20])> =
        Vec::with_capacity(public_keys.len());
    let mut key_ids_map: HashMap<[u8; 20], KeyID> = HashMap::with_capacity(public_keys.len());
    for key in public_keys {
        if let Ok(key_hash) = key.hash() {
            hashable_keys.push((key, key_hash));
            key_ids_map.insert(key_hash, key.id());
        }
    }

    if key_ids_map.is_empty() {
        return Ok(SimpleConsensusValidationResult::default());
    }

    let unique_duplicates = drive.has_any_of_unique_public_key_hashes(
        key_ids_map.keys().copied().collect(),
        None,
        platform_version,
    )?;

    let duplicate_ids = if !unique_duplicates.is_empty() {
        unique_duplicates
            .into_iter()
            .map(|duplicate_key_hash| {
                key_ids_map
                    .get(duplicate_key_hash.as_slice())
                    .copied()
                    .ok_or(Error::Execution(ExecutionError::CorruptedDriveResponse(
                        "we should always have a value".to_string(),
                    )))
            })
            .collect::<Result<Vec<KeyID>, Error>>()?
    } else {
        let mut non_unique_duplicate_ids = Vec::new();
        for (key, key_hash) in hashable_keys {
            if !key.key_type().is_unique_key_type() {
                continue;
            }
            if drive.has_non_unique_public_key_hash(key_hash, None, &platform_version.drive)? {
                non_unique_duplicate_ids.push(key.id());
            }
        }
        non_unique_duplicate_ids
    };

    if duplicate_ids.is_empty() {
        return Ok(SimpleConsensusValidationResult::default());
    }

    let error: ConsensusError = match platform_version
        .drive_abci
        .validation_and_processing
        .state_transitions
        .common_validation_methods
        .validate_unique_identity_public_key_hashes_in_state
    {
        0 => BasicError::DuplicatedIdentityPublicKeyIdBasicError(
            DuplicatedIdentityPublicKeyIdBasicError::new(duplicate_ids),
        )
        .into(),
        1 => StateError::DuplicatedIdentityPublicKeyIdStateError(
            DuplicatedIdentityPublicKeyIdStateError::new(duplicate_ids),
        )
        .into(),
        version => {
            return Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                method: "validate_unique_identity_public_key_hashes_in_state".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }));
        }
    };

    Ok(SimpleConsensusValidationResult::new_with_error(error))
}

/// Judges the contract bounds of the keys `state_transition` adds to an identity, with the
/// validation a block runs for them (`validate_identity_public_keys_contract_bounds`, at the
/// generation the protocol version selects). A transition that adds no keys is valid.
///
/// A block judges the bounds in state validation, which check tx does not run. The fee estimate
/// of check tx then prices the references Drive writes for a bound key, and Drive answers with an
/// internal error where there is nothing to write them for: a contract or a document type that
/// asks for no bound keys of the key's purpose, or one that does not exist. The sender would be
/// answered with that internal error and no reason. Judged first, the answer is the consensus
/// error a block gives.
///
/// What the validation reads is added to `execution_context`, so the estimate counts it as a
/// block bills it.
///
/// Only the first check runs this. A contract update cannot change whether the contract or one
/// of its document types asks for bound keys, and no contract, document type or contract group
/// is ever removed, so bounds admitted once stay admissible. Only another update of the same
/// identity can add the key that a bound allowing one key conflicts with, and the revision an
/// update names takes a waiting update out of the mempool when another is committed.
///
/// Mempool admission only, at every protocol version. Block execution never runs this function,
/// so no block result changes.
pub(super) fn validate_added_keys_contract_bounds_for_check_tx<C>(
    state_transition: &StateTransition,
    platform: &PlatformRef<C>,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    // Nothing to judge, so the identity id is not derived either
    let has_bound_key = state_transition
        .public_keys_in_creation_field()
        .is_some_and(|keys| keys.iter().any(|key| key.contract_bounds().is_some()));
    if !has_bound_key {
        return Ok(SimpleConsensusValidationResult::default());
    }
    // The identity is named as the block's state validation of each kind names it
    let (identity_id, public_keys) = match state_transition {
        StateTransition::IdentityUpdate(update) => {
            (update.identity_id(), update.public_keys_to_add())
        }
        StateTransition::IdentityCreate(create) => (create.identity_id(), create.public_keys()),
        StateTransition::IdentityCreateFromAddresses(create) => {
            (create.identity_id_from_inputs()?, create.public_keys())
        }
        StateTransition::IdentityCreateFromShieldedPool(create) => (
            derive_identity_id_from_actions(create.actions()),
            create.public_keys(),
        ),
        _ => return Ok(SimpleConsensusValidationResult::default()),
    };
    validate_identity_public_keys_contract_bounds(
        identity_id,
        public_keys,
        platform.drive,
        platform.state.last_committed_block_epoch_ref(),
        None,
        execution_context,
        platform_version,
    )
}

/// Changes the state transition to the execution event.
/// As this is for check tx it normally does not need to be versioned.
/// We keep the version here just in case for a future radical change.
pub(super) fn state_transition_to_execution_event_for_check_tx_v0<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    state_transition: &StateTransition,
    archive_bytes: ArchiveBytes,
    check_tx_level: CheckTxLevel,
    proof_verifier: &CheckTxProofVerifier,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Option<CheckTxExecutionEvent<'a>>>, Error> {
    let mut state_transition_execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)?;
    state_transition_execution_context.set_archive_bytes(archive_bytes);
    // Generation 0 keeps the default context with only the archive byte counts
    // and passes no preloaded signer, preserving its state reads and fees.
    legacy_event(
        platform,
        state_transition,
        check_tx_level,
        proof_verifier,
        None,
        state_transition_execution_context,
        platform_version,
    )
}

/// Generation zero supplies the archive byte counts and no signer. A recheck that
/// loads the signer shares the same fee estimate with the key limits attached.
pub(super) fn legacy_event<'a, C: CoreRPCLike>(
    platform: &'a PlatformRef<C>,
    state_transition: &StateTransition,
    check_tx_level: CheckTxLevel,
    proof_verifier: &CheckTxProofVerifier,
    rechecked_identity: Option<PartialIdentity>,
    mut state_transition_execution_context: StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<Option<CheckTxExecutionEvent<'a>>>, Error> {
    // A block refuses an expired key too, but charges the payer for it. First, as it reads the
    // transition alone, and on a recheck too: a key may expire while its transition waits.
    let result = validate_identity_public_keys_not_expired(
        state_transition.public_keys_in_creation(),
        platform.state.last_block_info(),
        platform_version,
    )?;
    if !result.is_valid() {
        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
    }

    // TODO: There is no point to have it here. There is "_" arm implemented.
    #[allow(unreachable_patterns)]
    match check_tx_level {
        CheckTxLevel::FirstTimeCheck => {
            if state_transition.has_is_allowed_validation()? {
                let result = state_transition.validate_is_allowed(platform_version)?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            if state_transition.has_address_witness_validation(platform_version)? {
                let result = state_transition.validate_address_witnesses(
                    platform.drive,
                    None,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;
                if !result.is_valid() {
                    // If the witnesses are not valid
                    // Proposers should remove such transactions from the block
                    // Other validators should reject blocks with such transactions
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Start by validating addresses if the transition has input addresses
            let remaining_address_balances =
                if state_transition.has_addresses_balances_and_nonces_validation() {
                    // Here we validate that all input addresses have enough balance
                    // We also validate that nonces are bumped
                    let result = state_transition.validate_address_balances_and_nonces(
                        platform.drive,
                        &mut state_transition_execution_context,
                        None,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        // The nonces are not valid or there is not enough balance. The transaction is each replaying an input or there
                        // isn't enough balance, either way the transaction should be rejected.
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                    Some(result.into_data()?)
                } else {
                    None
                };

            // Only identity top up and identity create do not have nonces validation
            if state_transition.has_identity_nonce_validation(platform_version)? {
                let result = state_transition.validate_identity_nonces(
                    &platform.into(),
                    platform.state.last_block_info(),
                    None,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Only Data contract update does not have basic structure validation
            if state_transition.has_basic_structure_validation(platform_version) {
                // First we validate the basic structure
                let result = state_transition
                    .validate_basic_structure(platform.config.network, platform_version)?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Validate minimum fee for shielded spending transitions (stateless, uses public
            // value_balance). This is cheaper than proof verification so we check it first.
            // Only applies to ShieldedTransfer/Unshield/ShieldedWithdrawal — Shield pays from
            // address inputs and ShieldFromAssetLock pays from the asset lock.
            if state_transition.has_shielded_minimum_fee_validation() {
                // Shipped generations discard the byte charge, which is zero there.
                let result = state_transition.validate_minimum_shielded_fee(
                    state_transition_execution_context.archive_fee(platform_version)?,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Only identity create does not use identity in state validation, because it doesn't yet have the identity in state
            let mut maybe_identity = if state_transition.uses_identity_in_state() {
                // Validating signature for identity based state transitions (all those except identity create and identity top up)
                // As we already have removed identity create above, it just splits between identity top up (below - false) and
                // all other state transitions (above - true)
                let result = if state_transition.validates_signature_based_on_identity_info() {
                    state_transition.validate_identity_signed_state_transition(
                        platform.drive,
                        None,
                        &mut state_transition_execution_context,
                        platform_version,
                    )
                } else {
                    state_transition.retrieve_identity_info(
                        platform.drive,
                        None,
                        &mut state_transition_execution_context,
                        platform_version,
                    )
                }?;
                if !result.is_valid() {
                    // If the signature is not valid or if we could not retrieve identity info
                    // we do not have the user pay for the state transition.
                    // Since it is most likely not from them
                    // Proposers should remove such transactions from the block
                    // Other validators should reject blocks with such transactions
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
                Some(result.into_data()?)
            } else {
                None
            };

            // An emergency switch that is paused or off refuses what it gates, as a block
            // does, at the time of the last committed block. Not active before protocol
            // version 16.
            //
            // Check tx has no block of its own, so it reads the last committed block's time
            // and the statuses that block left. It is therefore one block behind in both
            // directions: a vote that reaches a share is acted on here once the next block has
            // counted it, and a pause that ended is lifted here once a block at or past its
            // end is committed. A transition refused in that last stretch is accepted when
            // sent again; one admitted too early is refused by the block without a fee.
            let result = state_transition.validate_emergency_switches(
                maybe_identity.as_ref(),
                platform.state,
                platform.state.last_block_info().time_ms,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // A contract create or update is held to the mempool's pattern bound before the
            // balance pre-check estimates its registration fee: before protocol version 15 the
            // estimate parses every index, compiling each `regexPattern` of a contested index,
            // and nothing has bounded how many there are or how large they compile. After the
            // signature, so only the holder of an identity's key has a contract's patterns
            // read. Mempool policy, as the bound describes; block execution never runs this
            // function.
            let result =
                validate_contract_schema_patterns_for_check_tx(state_transition, platform_version)?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // Validate DataContractCreate's stateless advanced structure (contract ID derivation,
            // and initial version on earlier protocol versions) on first admission so mismatched
            // contract IDs are refused in the mempool rather than entering blocks as paid errors.
            // Called directly on DataContractCreate instead of gating on
            // `has_advanced_structure_validation_without_state()`, because IdentityUpdate's
            // advanced structure also verifies proofs of possession, which are handled separately
            // below. Skipped on Recheck because contract ID derivation is stateless.
            if let StateTransition::DataContractCreate(contract_create) = state_transition {
                let identity = maybe_identity
                    .as_ref()
                    .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                    "identity must be known to validate data contract create advanced structure",
                )))?;
                let result = contract_create.validate_advanced_structure(
                    identity,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // For identity credit withdrawal and identity credit transfers we have a balance pre check that includes a
            // processing amount and the transfer amount.
            // For other state transitions we only check a min balance for an amount set per version.
            // This is not done for identity create and identity top up who don't have this check here
            if state_transition.has_identity_minimum_balance_pre_check_validation() {
                // Validating that we have sufficient balance for a transfer or withdrawal,
                // this must happen after validating the signature
                let identity =
                    maybe_identity
                        .as_mut()
                        .ok_or(ProtocolError::CorruptedCodeExecution(
                            "identity must be known to validate the balance".to_string(),
                        ))?;

                let result = state_transition.validate_identity_minimum_balance_pre_check(
                    identity,
                    state_transition_execution_context.archive_bytes(),
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Mempool admission policy for identity updates (non-consensus; applies to every
            // protocol version).
            //
            // First, enforce `current_revision + 1 == transition.revision` against the committed
            // identity revision already fetched during signature validation. Together with
            // revision-keyed mempool sender deduplication (`IdentityUpdateTransitionV0::unique_identifiers`)
            // and the matching recheck below, this keeps wrong-revision and stale updates out of
            // the mempool instead of letting them enter blocks as paid errors.
            //
            // Second, verify the proofs of possession of added keys after the identity signature:
            // the outer signature does not cover them, and from protocol version 15 a block
            // refuses a failing proof unpaid. Verifying them here with generation 0 refuses the
            // same invalid proofs and counts their verification in the fee estimate without taking
            // the check_tx shielded proof capacity.
            if let StateTransition::IdentityUpdate(identity_update) = state_transition {
                let revision = maybe_identity
                    .as_ref()
                    .and_then(|identity| identity.revision)
                    .ok_or(Error::Execution(ExecutionError::CorruptedCodeExecution(
                        "revision should exist for identity update",
                    )))?;

                if revision.checked_add(1) != Some(identity_update.revision()) {
                    return Ok(ConsensusValidationResult::new_with_error(
                        StateError::InvalidIdentityRevisionError(
                            InvalidIdentityRevisionError::new(
                                identity_update.identity_id(),
                                revision,
                            ),
                        )
                        .into(),
                    ));
                }

                let result = identity_update.validate_added_key_proofs_of_possession(
                    &state_transition.signable_bytes()?,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }

                // The fee estimate below reads the stored keys an update disables, and Drive
                // fails with an internal error on a key id the identity does not have. A block
                // refuses such an update in state validation, which check tx does not run, so
                // the same check runs here first and the client gets
                // `MissingIdentityPublicKeyIdsError` instead. Identity keys are never removed,
                // so a recheck cannot find a key missing that this check found. Admission is
                // not consensus, so every protocol version gets this.
                let key_ids_to_disable = identity_update.public_key_ids_to_disable();
                if !key_ids_to_disable.is_empty() {
                    let result = validate_identity_public_key_ids_exist_in_state(
                        identity_update.identity_id(),
                        key_ids_to_disable,
                        platform.drive,
                        &mut state_transition_execution_context,
                        None,
                        platform_version,
                    )?;

                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                // Fee estimation dry-runs Drive's key reference insertion, which returns an
                // internal `UniqueKeyAlreadyExists` error when an added key's hash already exists
                // in either the unique or non-unique key hash tree. Check after signature and
                // proofs of possession so CheckTx returns a consensus error instead.
                let result = validate_public_key_hashes_not_in_state_for_check_tx(
                    identity_update.public_keys_to_add(),
                    platform.drive,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // A signer who got through the pre-check on a request for gas sponsorship alone
            // could not pay for a failed batch, and a failed batch is never sponsored. Such a
            // batch is validated like a block would, state included, so that what a proposer
            // would execute for free never reaches the mempool. The validation mode stays
            // `CheckTx`: it names where validation runs, not how deep it goes.
            let relies_on_gas_sponsor_to_pay = match maybe_identity.as_ref() {
                Some(identity) => state_transition.relies_on_gas_sponsor_to_pay(
                    identity,
                    state_transition_execution_context.archive_fee(platform_version)?,
                    platform_version,
                )?,
                None => false,
            };

            // For address-based state transitions that transfer or withdraw, we have a balance pre-check
            // that validates addresses have enough remaining balance after the input amounts to cover fees.
            if state_transition.has_addresses_minimum_balance_pre_check_validation() {
                // Validating that addresses have sufficient remaining balance for fees,
                // this must happen after validating the address balances and nonces

                let address_balances = remaining_address_balances.as_ref().ok_or(
                    ProtocolError::CorruptedCodeExecution(
                        "address balances must be known to validate the minimum balance"
                            .to_string(),
                    ),
                )?;
                let result = state_transition.validate_addresses_minimum_balance_pre_check(
                    address_balances,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            let action = if state_transition
                .requires_advanced_structure_validation_with_state_on_check_tx()
            {
                let state_transition_action_result = transform_into_action_for_check_tx(
                    state_transition,
                    platform,
                    &remaining_address_balances,
                    maybe_identity.as_ref(),
                    ValidationMode::CheckTx,
                    relies_on_gas_sponsor_to_pay,
                    &mut state_transition_execution_context,
                    proof_verifier,
                )?;
                if !state_transition_action_result.is_valid_with_data() {
                    return Ok(ConsensusValidationResult::new_with_errors(
                        state_transition_action_result.errors,
                    ));
                }
                let action = state_transition_action_result.into_data()?;

                // Validating structure
                let result = state_transition.validate_advanced_structure_from_state(
                    platform.state.last_block_info(),
                    platform.config.network,
                    &action,
                    maybe_identity.as_ref(),
                    &mut state_transition_execution_context,
                    platform_version,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }

                // Check duplicate public key hashes after asset-lock / address-witness and
                // proof-of-possession authorization so dry-run fee estimation never returns an
                // internal `UniqueKeyAlreadyExists` error.
                let create_public_keys = match state_transition {
                    StateTransition::IdentityCreate(identity_create) => {
                        Some(identity_create.public_keys())
                    }
                    StateTransition::IdentityCreateFromAddresses(identity_create) => {
                        Some(identity_create.public_keys())
                    }
                    _ => None,
                };
                if let Some(public_keys) = create_public_keys {
                    let result = validate_public_key_hashes_not_in_state_for_check_tx(
                        public_keys,
                        platform.drive,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                Some(action)
            } else {
                None
            };

            // The batch, now built, names who pays. A signer who relied on a sponsor the
            // document types do not offer, or who is their own contract's owner, pays
            // themselves, and is held to the floor the pre-check holds an unsponsored batch to
            // before any of its state is validated
            if let (true, Some(identity), Some(action)) = (
                relies_on_gas_sponsor_to_pay,
                maybe_identity.as_ref(),
                action.as_ref(),
            ) {
                let result = state_transition
                    .validate_identity_minimum_balance_once_gas_payer_is_known(
                        identity,
                        action,
                        state_transition_execution_context.archive_fee(platform_version)?,
                        platform_version,
                    )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            let state_block_info = block_info_for_state_validation(
                state_transition,
                relies_on_gas_sponsor_to_pay,
                platform.state.last_block_info(),
            );
            let action = if let Some(block_info) = &state_block_info {
                let result = state_transition.validate_state(
                    action,
                    platform,
                    ValidationMode::CheckTx,
                    block_info,
                    &mut state_transition_execution_context,
                    None,
                )?;

                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
                result.data
            } else if matches!(state_transition, StateTransition::IdentityCreate(_)) {
                // An identity create keeps the action built for its advanced structure
                // validation, so its asset lock proof and signature are verified once. Every
                // other transition is transformed again below: keeping its action would change
                // its check_tx fee estimate, which counts the operations of both transforms (a
                // batch's transform adds the fees of the contracts and tokens it reads). Block
                // execution never runs this function, so this decides mempool admission only
                // and is inert for consensus at every protocol version.
                action
            } else {
                None
            };

            let action = if let Some(action) = action {
                action
            } else {
                let state_transition_action_result = transform_into_action_for_check_tx(
                    state_transition,
                    platform,
                    &remaining_address_balances,
                    maybe_identity.as_ref(),
                    ValidationMode::CheckTx,
                    relies_on_gas_sponsor_to_pay,
                    &mut state_transition_execution_context,
                    proof_verifier,
                )?;
                if !state_transition_action_result.is_valid_with_data() {
                    return Ok(ConsensusValidationResult::new_with_errors(
                        state_transition_action_result.errors,
                    ));
                }
                state_transition_action_result.into_data()?
            };

            // A funding whose outputs exceed its principal pays a penalty capped by
            // the lock, even when its inputs could cover the entire fee. Estimate
            // that action instead of charging the outputs it will never create.
            let action = match (state_transition, action) {
                (
                    StateTransition::AddressFundingFromAssetLock(funding),
                    StateTransitionAction::AddressFundingFromAssetLock(action),
                ) if platform_version.dpp.methods.archive_fee.is_some() => {
                    let result = funding.validate_advanced_structure_from_state_for_address_funding_from_asset_lock_transition(
                        action.clone(), &mut state_transition_execution_context, platform_version,
                    )?;
                    if result.is_valid() {
                        // Both block processors retain the original output indices, including
                        // a zero remainder removed from the validator's copy.
                        StateTransitionAction::AddressFundingFromAssetLock(action)
                    } else if matches!(
                        result.data,
                        Some(StateTransitionAction::PartiallyUseAssetLockAction(_))
                    ) {
                        result.into_data()?
                    } else {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }
                (_, action) => action,
            };

            // For IdentityCreateFromShieldedPool, reject duplicate public key hashes after the
            // shielded pool state checks and before Halo 2 proof verification, avoiding both
            // wasted proof capacity and an internal `UniqueKeyAlreadyExists` error during dry-run
            // fee estimation.
            if let StateTransition::IdentityCreateFromShieldedPool(identity_create) =
                state_transition
            {
                let result = validate_public_key_hashes_not_in_state_for_check_tx(
                    identity_create.public_keys(),
                    platform.drive,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // The fee estimate also prices the references of each added key that is bound to a
            // contract, and Drive fails with an internal error on bounds a block refuses, so
            // the bounds are judged first. For every transition that adds keys, after its
            // signatures and proofs of possession and, like the check above, before a shielded
            // proof takes any proof verification capacity.
            let result = validate_added_keys_contract_bounds_for_check_tx(
                state_transition,
                platform,
                &mut state_transition_execution_context,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // ShieldFromIdentity is deferred until the caller has performed
            // authoritative execution-event fee admission. Other shielded
            // transitions retain their existing proof-validation order.
            if state_transition.has_shielded_proof_validation()
                && state_transition
                    .shielded_proof_identity_nonce_admission_key()
                    .is_none()
            {
                let _permit = proof_verifier
                    .try_acquire(state_transition.shielded_proof_action_count())
                    .ok_or(Error::Execution(
                        ExecutionError::CheckTxProofVerificationBusy,
                    ))?;
                let result = state_transition.validate_shielded_proof(platform_version)?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }

            // Work a block bills for state check tx did not validate is reserved on top of the
            // estimate: an erase's refund work is inert before protocol version 15, where basic
            // structure validation above refuses the erase kind
            let mut reservation = if state_block_info.is_some() {
                CheckTxReservation::default()
            } else {
                let result = validate_token_pool_state_left_to_the_block(
                    state_transition,
                    TransitionForm::Legacy,
                    platform,
                    &mut state_transition_execution_context,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
                reserve_unvalidated_state_work(&action, platform, platform_version)?
            };
            // Even a batch whose state check tx validates asks no predicate here
            reservation.extend(predicate_reservation(
                &action,
                platform.drive,
                platform.state.last_block_info(),
                platform_version,
            )?);
            let reserved_bounds = reservation.bounds.clone();
            let unreserved_reads = reservation.unreserved_reads;
            state_transition_execution_context.add_operations(reservation.into_operations());

            let event = ExecutionEvent::create_from_state_transition_action(
                action,
                maybe_identity,
                platform.state.last_committed_block_epoch_ref(),
                state_transition_execution_context,
                platform_version,
            )?;

            Ok(ConsensusValidationResult::new_with_data(Some(
                CheckTxExecutionEvent {
                    event,
                    reserved_bounds,
                    unreserved_reads,
                },
            )))
        }
        CheckTxLevel::Recheck => {
            // A proof admitted under the previous schedule still binds its old value balance.
            if platform_version.dpp.methods.archive_fee.is_some()
                && state_transition.has_shielded_minimum_fee_validation()
            {
                let result = state_transition.validate_minimum_shielded_fee(
                    state_transition_execution_context.archive_fee(platform_version)?,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }
            }
            // A transition admitted before an emergency switch was flipped leaves the mempool
            // once the switch gates it. Even when key eligibility is not rechecked,
            // the signing key must be read while a switch gates its type:
            // without that, a transition signed with a key of a gated type would stay in every
            // mempool until a proposer tried it.
            let last_block_time_ms = platform.state.last_block_info().time_ms;
            // Generation 0 always passes None and performs its original switch lookup.
            let switch_identity = if rechecked_identity.is_none() {
                state_transition.emergency_switch_signing_identity_for_recheck(
                    platform.drive,
                    platform.state,
                    last_block_time_ms,
                    platform_version,
                )?
            } else {
                None
            };
            let result = state_transition.validate_emergency_switches(
                rechecked_identity.as_ref().or(switch_identity.as_ref()),
                platform.state,
                last_block_time_ms,
                platform_version,
            )?;
            if !result.is_valid() {
                return Ok(ConsensusValidationResult::new_with_errors(result.errors));
            }

            // Address funding exposes its proof separately. With archive fees enabled
            // it needs the lock and fee-strategy checks without rebuilding the action.
            let proof = match state_transition {
                StateTransition::AddressFundingFromAssetLock(funding)
                    if platform_version.dpp.methods.archive_fee.is_some() =>
                {
                    Some(funding.asset_lock_proof())
                }
                _ => state_transition.optional_asset_lock_proof(),
            };
            if let Some(asset_lock_proof) = proof {
                let mut signable_bytes_hasher =
                    SignableBytesHasher::Bytes(state_transition.signable_bytes()?);
                let minimum = state_transition
                    .required_asset_lock_balance_for_processing_start(platform_version)?;
                let validation_result = asset_lock_proof
                    .verify_is_not_spent_and_has_enough_balance(
                        platform,
                        &mut signable_bytes_hasher,
                        minimum,
                        None,
                        platform_version,
                    )?;

                if validation_result.is_valid() {
                    // The lock floor and the payer's ability to cover the fee are independent.
                    if platform_version.dpp.methods.archive_fee.is_some() {
                        let result = recheck_asset_lock(
                            platform,
                            state_transition,
                            asset_lock_proof,
                            validation_result.data.as_ref(),
                            minimum,
                            &mut state_transition_execution_context,
                            platform_version,
                        )?;
                        if !result.is_valid() {
                            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                        }
                    }
                    if let StateTransition::IdentityCreate(identity_create) = state_transition {
                        let result = validate_public_key_hashes_not_in_state_for_check_tx(
                            identity_create.public_keys(),
                            platform.drive,
                            platform_version,
                        )?;
                        if !result.is_valid() {
                            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                        }
                    }
                    Ok(ConsensusValidationResult::new_with_data(None))
                } else {
                    Ok(ConsensusValidationResult::new_with_errors(
                        validation_result.errors,
                    ))
                }
            } else {
                // Start by validating addresses if the transition has input addresses
                let remaining_address_balances =
                    if state_transition.has_addresses_balances_and_nonces_validation() {
                        // Here we validate that all input addresses have enough balance
                        // We also validate that nonces are bumped
                        let result = state_transition.validate_address_balances_and_nonces(
                            platform.drive,
                            &mut state_transition_execution_context,
                            None,
                            platform_version,
                        )?;
                        if !result.is_valid() {
                            // The nonces are not valid or there is not enough balance. The transaction is each replaying an input or there
                            // isn't enough balance, either way the transaction should be rejected.
                            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                        }
                        Some(result.into_data()?)
                    } else {
                        None
                    };

                if state_transition.has_identity_nonce_validation(platform_version)? {
                    let result = state_transition.validate_identity_nonces(
                        &platform.into(),
                        platform.state.last_block_info(),
                        None,
                        &mut state_transition_execution_context,
                        platform_version,
                    )?;

                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                // Generation 0 always passes None and still fetches the identity with its balance.
                let maybe_identity = if rechecked_identity.is_some() {
                    rechecked_identity
                } else if state_transition.uses_identity_in_state() {
                    if let Some(owner_id) = state_transition.owner_id() {
                        platform.drive.fetch_identity_with_balance(
                            owner_id.to_buffer(),
                            None,
                            platform_version,
                        )?
                    } else {
                        None
                    }
                } else {
                    None
                };

                // Mempool admission policy: evict stale identity updates whose target revision no
                // longer matches `committed_revision + 1` after another update committed.
                if let StateTransition::IdentityUpdate(identity_update) = state_transition {
                    let Some(revision) = platform.drive.fetch_identity_revision(
                        identity_update.identity_id().to_buffer(),
                        true,
                        None,
                        platform_version,
                    )?
                    else {
                        return Ok(ConsensusValidationResult::new_with_error(
                            SignatureError::IdentityNotFoundError(IdentityNotFoundError::new(
                                identity_update.identity_id(),
                            ))
                            .into(),
                        ));
                    };

                    if revision.checked_add(1) != Some(identity_update.revision()) {
                        return Ok(ConsensusValidationResult::new_with_error(
                            StateError::InvalidIdentityRevisionError(
                                InvalidIdentityRevisionError::new(
                                    identity_update.identity_id(),
                                    revision,
                                ),
                            )
                            .into(),
                        ));
                    }

                    let result = validate_public_key_hashes_not_in_state_for_check_tx(
                        identity_update.public_keys_to_add(),
                        platform.drive,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                if let StateTransition::IdentityCreateFromAddresses(identity_create) =
                    state_transition
                {
                    let result = validate_public_key_hashes_not_in_state_for_check_tx(
                        identity_create.public_keys(),
                        platform.drive,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                // What the first time check decided for a signer who relies on a gas sponsor
                // holds on every recheck: the tokens or the state the batch depends on may have
                // been spent since it was admitted, and nobody could be charged for its failure,
                // so its state is validated in full again.
                let relies_on_gas_sponsor_to_pay = match maybe_identity.as_ref() {
                    Some(identity) => state_transition.relies_on_gas_sponsor_to_pay(
                        identity,
                        state_transition_execution_context.archive_fee(platform_version)?,
                        platform_version,
                    )?,
                    None => false,
                };

                // As on the first check, before the non-validating parse compiles the patterns
                let result = validate_contract_schema_patterns_for_check_tx(
                    state_transition,
                    platform_version,
                )?;
                if !result.is_valid() {
                    return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                }

                let signer = relies_on_gas_sponsor_to_pay
                    .then(|| signer_for_recheck(platform, state_transition, platform_version))
                    .transpose()?;
                let state_transition_action_result = transform_into_action_for_check_tx(
                    state_transition,
                    platform,
                    &remaining_address_balances,
                    // Advanced structure validation is the only consumer of what
                    // this transformer resolves for the signer. Recheck runs it only
                    // for a batch whose failure nobody could be charged for.
                    signer.as_ref(),
                    ValidationMode::RecheckTx,
                    relies_on_gas_sponsor_to_pay,
                    &mut state_transition_execution_context,
                    proof_verifier,
                )?;

                if !state_transition_action_result.is_valid_with_data() {
                    return Ok(ConsensusValidationResult::new_with_errors(
                        state_transition_action_result.errors,
                    ));
                }
                let action = state_transition_action_result.into_data()?;

                // IdentityCreateFromShieldedPool re-runs dry-run fee estimation on Recheck via
                // `PaidFromShieldedPoolToNewIdentity`, so evict stale duplicate public keys as a
                // consensus error before `validate_fees_of_event`.
                if let StateTransition::IdentityCreateFromShieldedPool(identity_create) =
                    state_transition
                {
                    let result = validate_public_key_hashes_not_in_state_for_check_tx(
                        identity_create.public_keys(),
                        platform.drive,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                // As on the first check: a batch naming no sponsor is the signer's to pay
                if let (true, Some(identity)) =
                    (relies_on_gas_sponsor_to_pay, maybe_identity.as_ref())
                {
                    let result = state_transition
                        .validate_identity_minimum_balance_once_gas_payer_is_known(
                            identity,
                            &action,
                            state_transition_execution_context.archive_fee(platform_version)?,
                            platform_version,
                        )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                }

                // As on the first check: what a block would refuse without a fee leaves the
                // mempool, where it would hold its sender's nonce until it expires
                let state_block_info = block_info_for_state_validation(
                    state_transition,
                    relies_on_gas_sponsor_to_pay,
                    platform.state.last_block_info(),
                );
                let action = if let Some(block_info) = &state_block_info {
                    if relies_on_gas_sponsor_to_pay {
                        // A block judges the totals `propertyConstraints` read in its advanced
                        // structure validation, and other writes move them while a batch waits.
                        // What it meters is no part of the recheck's estimate
                        let result = state_transition.validate_advanced_structure_from_state(
                            block_info,
                            platform.config.network,
                            &action,
                            signer.as_ref(),
                            &mut StateTransitionExecutionContext::default_for_platform_version(
                                platform_version,
                            )?,
                            platform_version,
                        )?;
                        if !result.is_valid() {
                            return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                        }
                    }
                    let result = state_transition.validate_state(
                        Some(action),
                        platform,
                        ValidationMode::RecheckTx,
                        block_info,
                        &mut state_transition_execution_context,
                        None,
                    )?;

                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                    result.into_data()?
                } else {
                    action
                };

                // Advanced structure validation judged the action fee agreements of a batch on
                // the first check only. The amounts its contracts declare and the epoch's fee
                // multiplier can move while it waits, and a block would refuse it; the
                // transformer read both again, so the agreements are judged again off the
                // action, and a batch that no longer covers them leaves the mempool.
                if let StateTransitionAction::BatchAction(batch_action) = &action {
                    if let Err(error) = batch_action.validate_action_fee_agreements()? {
                        return Ok(ConsensusValidationResult::new_with_errors(vec![error]));
                    }
                    // Advanced structure validation also charged the batch for matching its
                    // documents' texts against patterns, as a block will: the signer has to be
                    // able to pay that still. Where a recheck runs that validation, for a
                    // sponsored batch, what it meters is dropped, so this is the one charge.
                    if let Some(error) = charge_pattern_matching(
                        batch_action,
                        &mut state_transition_execution_context,
                        platform_version,
                    )? {
                        return Ok(ConsensusValidationResult::new_with_errors(vec![error]));
                    }
                    // And for the list elements the rules judging its documents may look
                    // through, charged by the same validation.
                    charge_rule_list_reads(
                        batch_action,
                        &mut state_transition_execution_context,
                        platform_version,
                    )?;
                }

                // As on the first check, for a batch whose state was not validated
                let mut reservation = if state_block_info.is_some() {
                    CheckTxReservation::default()
                } else {
                    let result = validate_token_pool_state_left_to_the_block(
                        state_transition,
                        TransitionForm::Legacy,
                        platform,
                        &mut state_transition_execution_context,
                        platform_version,
                    )?;
                    if !result.is_valid() {
                        return Ok(ConsensusValidationResult::new_with_errors(result.errors));
                    }
                    reserve_unvalidated_state_work(&action, platform, platform_version)?
                };
                reservation.extend(predicate_reservation(
                    &action,
                    platform.drive,
                    platform.state.last_block_info(),
                    platform_version,
                )?);
                let reserved_bounds = reservation.bounds.clone();
                let unreserved_reads = reservation.unreserved_reads;
                state_transition_execution_context.add_operations(reservation.into_operations());

                let event = ExecutionEvent::create_from_state_transition_action(
                    action,
                    maybe_identity,
                    platform.state.last_committed_block_epoch_ref(),
                    state_transition_execution_context,
                    platform_version,
                )?;

                Ok(ConsensusValidationResult::new_with_data(Some(
                    CheckTxExecutionEvent {
                        event,
                        reserved_bounds,
                        unreserved_reads,
                    },
                )))
            }
        }
        _ => Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
            "CheckTxLevel must be first time check or recheck",
        ))),
    }
}

/// The token pool reads of a batch whose state check tx leaves to the block
/// (`validate_batch_token_pool_state_for_check_tx`): a stale anchor or a spent nullifier is
/// refused without a fee, and the reads of a batch that passes are charged to
/// `execution_context`, which its execution event is then built from. Valid without reading
/// anything for every other transition, and for a batch that spends from no token pool.
///
/// Where the state of a batch is validated in full, for a signer relying on a gas sponsor,
/// the pool actions' own state validation reads and charges the same, so this is not called.
///
/// Both generations of `state_transition_to_execution_event_for_check_tx` and the split form
/// call it, on the first check and on every recheck. Mempool admission only, so it is inert
/// for consensus at every protocol version: no block runs this module, and a block reads and
/// bills the pool in each pool action's state validation whatever admission concluded.
pub(super) fn validate_token_pool_state_left_to_the_block<C>(
    state_transition: &StateTransition,
    form: TransitionForm,
    platform: &PlatformRef<C>,
    execution_context: &mut StateTransitionExecutionContext,
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    let StateTransition::Batch(batch) = state_transition else {
        return Ok(SimpleConsensusValidationResult::new());
    };
    validate_batch_token_pool_state_for_check_tx(
        batch,
        form,
        platform.drive,
        &next_block_info(platform.state.last_block_info()),
        execution_context,
        platform_version,
    )
}

/// The operations check tx reserves, on top of the estimated fee of `action`, for the work a
/// block bills where check tx did not validate the state: what the `chooseFirst` checks of its
/// creates may bill (`choose_first_reservation`: their hashes and the competitor scan's budget),
/// the work the refunds of each of its erases cause for other identities
/// (`erase_refund_recipient_reservation`, priced at the epoch check tx estimates in), and the
/// `refersTo` reads of its creates and replaces (`reference_lookup_reservation`), including
/// the other contracts they name, the computed keys' hashes and deletes of consumed documents on
/// creates, and the permission
/// decisions of its document actions
/// (`permission_reservation`: an allowance for each role leaf and total a decision may read,
/// and the fetch of each other contract a leaf reads), the read of whether the recipient
/// of each of its transfers is an identity (`transfer_recipient_reservation`), and an allowance
/// for each repeated unique index the write may probe. From protocol version 12, each create
/// also reserves one allowance for its by-id read or, for an index-only type, its index probes.
/// A contract create or update reserves the reads that judge the fee shares it declares
/// (`fee_shares_reservation`), and a fee share item of a batch the reads of its state rules
/// (`share_transition_reservation`).
/// Each document action also reserves, from protocol version 16, the most the rules judged
/// once its state is read may be charged for the lists they look through
/// (`rule_list_read_reservation`).
/// Fee validation holds the payer to all of them; the gas check tx reports leaves out the
/// bounds (see `CheckTxReservation`).
///
/// Mempool admission only, at every protocol version: a block validates the state and bills
/// what it reads. No erase exists before protocol version 15, no lookup before 14 and no
/// permissions before 16, and no block reads a transfer's recipient before 16, so their
/// reservations add nothing there.
pub(in crate::execution) fn reserve_unvalidated_state_work<C>(
    action: &StateTransitionAction,
    platform: &PlatformRef<C>,
    platform_version: &PlatformVersion,
) -> Result<CheckTxReservation, Error> {
    let mut reserved = choose_first_reservation(action, platform_version)?;
    reserved.unreserved_reads = unreserved_reads(
        action,
        platform.drive,
        platform.state.last_block_info(),
        platform_version,
    )?;
    if let StateTransitionAction::BatchAction(batch) = action {
        let reserve_repeated_indexes = platform_version
            .drive
            .methods
            .document
            .index_uniqueness
            .validate_uniqueness_of_data
            == 3;
        let allowance = platform_version
            .fee_version
            .document_reference
            .lookup_query_credits_reserved;
        let existing_document_read_is_billed = platform_version
            .drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .fetch_document_with_id
            != 0;
        for transition in batch.transitions() {
            let BatchedTransitionAction::DocumentAction(document) = transition else {
                continue;
            };
            match document {
                DocumentTransitionAction::EraseAction(_) => {
                    reserved.billed.push(erase_refund_recipient_reservation(
                        platform.drive,
                        platform.state.last_committed_block_epoch_ref(),
                        platform_version,
                    )?);
                    continue;
                }
                DocumentTransitionAction::DeleteAction(_)
                | DocumentTransitionAction::IndexOnlyDeleteAction(_) => continue,
                DocumentTransitionAction::TransferAction(_) => {
                    reserved
                        .billed
                        .extend(transfer_recipient_reservation(platform_version)?);
                }
                DocumentTransitionAction::CreateAction(_) => {
                    if existing_document_read_is_billed {
                        reserved
                            .bounds
                            .push(ValidationOperation::PrecalculatedOperation(
                                FeeResult::new_from_processing_fee(allowance),
                            ));
                    }
                }
                DocumentTransitionAction::ReplaceAction(_)
                | DocumentTransitionAction::PurchaseAction(_)
                | DocumentTransitionAction::UpdatePriceAction(_) => {}
            }
            if !reserve_repeated_indexes {
                continue;
            }
            let document_type = document.base().document_type()?;
            // Index-only creates check their terminal entries separately.
            if document_type.index_only() {
                continue;
            }
            for index in document_type.indexes().values() {
                if index.unique && index.repeated_property().is_some() {
                    reserved
                        .bounds
                        .push(ValidationOperation::PrecalculatedOperation(
                            FeeResult::new_from_processing_fee(allowance),
                        ));
                }
            }
        }
    }
    reserved.extend(reference_lookup_reservation(
        action,
        platform.drive,
        platform.state.last_block_info(),
        platform_version,
    )?);
    reserved.extend(permission_reservation(
        action,
        platform.drive,
        platform.state.last_block_info(),
        platform_version,
    )?);
    // Reserves nothing at a protocol version whose contract state validation reads no fee shares,
    // which is every one before 16
    reserved.extend(fee_shares_reservation(
        action,
        platform.drive,
        platform.state.last_committed_block_epoch_ref(),
        platform_version,
    )?);
    // Reserves nothing for a batch without a fee share item, which is every batch a network
    // takes on protocol versions up to 15: decoding refuses one carrying such an item as not
    // active there
    reserved.extend(share_transition_reservation(action, platform_version)?);
    // Reserves nothing before protocol version 16, where a rule's lists are not charged
    reserved.extend(rule_list_read_reservation(action, platform_version)?);
    Ok(reserved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::check_tx::CheckTxLevel;
    use crate::execution::validation::state_transition::state_transitions::test_helpers::{
        create_dummy_serialized_action, insert_anchor_into_state, set_pool_total_balance,
        setup_platform,
    };
    use crate::execution::validation::state_transition::state_transitions::tests::setup_identity;
    use crate::platform_types::platform::PlatformRef;
    use crate::platform_types::platform_state::PlatformStateV0Methods;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
    use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
    use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
    use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
    use dpp::tests::json_document::json_document_to_contract_with_ids;
    use dpp::version::DefaultForPlatformVersion;
    use platform_version::version::PlatformVersion;

    /// Helper to build a signed DataContractCreate StateTransition and return it alongside
    /// the platform instance. This keeps individual tests concise.
    async fn setup_data_contract_create_transition(
        credits: dpp::fee::Credits,
    ) -> (
        crate::test::helpers::setup::TempPlatform<MockCoreRPCLike>,
        StateTransition,
    ) {
        let platform_version = PlatformVersion::latest();
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let (identity, signer, key) = setup_identity(&mut platform, 958, credits);

        let mut data_contract = json_document_to_contract_with_ids(
            "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
            None,
            None,
            false,
            platform_version,
        )
        .expect("expected to get contract");

        // Upgrade config to V1 (required since protocol version 12)
        data_contract
            .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

        let data_contract_create_transition = DataContractCreateTransition::new_from_data_contract(
            data_contract,
            1,
            &identity.into_partial_identity_info(),
            key.id(),
            &signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to create transition");

        let state_transition: StateTransition = data_contract_create_transition.into();

        (platform, state_transition)
    }

    mod first_time_check {
        use super::*;

        fn shielded_transfer_with_dummy_proof(anchor: [u8; 32]) -> StateTransition {
            let fee = dpp::shielded::compute_minimum_shielded_fee(1, PlatformVersion::latest())
                .expect("minimum shielded fee");

            StateTransition::ShieldedTransfer(ShieldedTransferTransition::V0(
                ShieldedTransferTransitionV0 {
                    actions: vec![create_dummy_serialized_action()],
                    value_balance: fee,
                    anchor,
                    proof: vec![0; 100],
                    binding_signature: [0; 64],
                },
            ))
        }

        #[test]
        fn shielded_state_admission_precedes_proof_capacity() {
            let platform_version = PlatformVersion::latest();
            let platform = setup_platform();
            set_pool_total_balance(&platform, 1_000_000_000);

            let verifier = CheckTxProofVerifier::new(1);
            let _held_permit = verifier.try_acquire(1).expect("held test permit");

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let missing_anchor = [42; 32];
            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &shielded_transfer_with_dummy_proof(missing_anchor),
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &verifier,
                platform_version,
            )
            .expect("state rejection must occur before proof admission");

            assert!(result.errors.iter().any(|error| matches!(
                error,
                ConsensusError::StateError(StateError::InvalidAnchorError(_))
            )));

            insert_anchor_into_state(&platform, &missing_anchor);
            let error = match state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &shielded_transfer_with_dummy_proof(missing_anchor),
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &verifier,
                platform_version,
            ) {
                Err(error) => error,
                Ok(_) => panic!("admissible proof work must fail fast when capacity is occupied"),
            };

            assert!(matches!(
                error,
                Error::Execution(ExecutionError::CheckTxProofVerificationBusy)
            ));
        }

        #[tokio::test]
        async fn should_return_valid_result_for_data_contract_create() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an error");
            let validation_result = result.unwrap();
            assert!(
                validation_result.is_valid(),
                "validation should succeed: {:?}",
                validation_result.errors
            );
            // For FirstTimeCheck, the execution event should be Some(Some(...))
            assert!(validation_result.data.is_some());
            assert!(validation_result.data.unwrap().is_some());
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_insufficient_balance() {
            let platform_version = PlatformVersion::latest();
            // Give the identity very little balance -- not enough for the data contract create.
            // The minimum balance pre-check should reject this.
            let (platform, state_transition) = setup_data_contract_create_transition(1).await;

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(
                result.is_ok(),
                "should not return an Error, just an invalid validation result"
            );
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "validation should fail for insufficient balance"
            );
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_bad_signature() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(2.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to get contract");

            // Upgrade config to V1 (required since protocol version 12)
            data_contract
                .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expected to create transition");

            let mut state_transition: StateTransition = data_contract_create_transition.into();

            // Corrupt the signature to make it invalid
            state_transition.set_signature(dpp::platform_value::BinaryData::new(vec![0u8; 65]));

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Error");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "validation should fail for bad signature"
            );
        }

        /// A transition whose owner identity does not exist in state must fail
        /// with an IdentityNotFoundError surfaced via the identity-signed
        /// validation branch (not an Err).
        #[tokio::test]
        async fn should_return_invalid_when_owner_identity_not_in_state() {
            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            // Build a transition, then drop the identity from the setup by
            // using setup_identity_without_adding_it so the signer exists but
            // the state does not contain the identity.
            use crate::execution::validation::state_transition::state_transitions::tests::setup_identity_without_adding_it;
            let (identity, signer, key) =
                setup_identity_without_adding_it(333, dash_to_credits!(2.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to get contract");

            data_contract
                .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

            let data_contract_create_transition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract,
                    1,
                    &identity.into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expected to create transition");

            let state_transition: StateTransition = data_contract_create_transition.into();

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Err");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "validation should fail: identity missing"
            );
            use dpp::consensus::signature::SignatureError;
            assert!(
                validation_result.errors.iter().any(|e| matches!(
                    e,
                    ConsensusError::SignatureError(SignatureError::IdentityNotFoundError(_))
                )),
                "expected IdentityNotFoundError, got: {:?}",
                validation_result.errors
            );
            // Silence unused: platform is mutable only to match existing setup function style.
            let _ = &mut platform;
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_replayed_nonce() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let platform_state = platform.state.load();

            // First, process the transition to consume the nonce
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

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Now try the same transition again -- the nonce should be invalid
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::FirstTimeCheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Error");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "should fail because the nonce has already been used"
            );
            assert!(
                validation_result.errors.iter().any(|e| matches!(
                    e,
                    ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
                )),
                "expected InvalidIdentityNonceError but got: {:?}",
                validation_result.errors
            );
        }

        #[tokio::test]
        async fn should_reject_data_contract_create_with_mismatched_contract_id_in_check_tx_and_keep_paid_error_in_block(
        ) {
            use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
            use dpp::consensus::basic::BasicError;
            use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
            use dpp::prelude::Identifier;
            use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;

            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, key) = setup_identity(&mut platform, 959, dash_to_credits!(2.0));

            let mut data_contract = json_document_to_contract_with_ids(
                "tests/supporting_files/contract/dpns/dpns-contract-contested-unique-index.json",
                None,
                None,
                false,
                platform_version,
            )
            .expect("expected to get contract");
            data_contract
                .set_config(DataContractConfig::default_for_version(platform_version).unwrap());

            let valid_transition: StateTransition =
                DataContractCreateTransition::new_from_data_contract(
                    data_contract.clone(),
                    1,
                    &identity.clone().into_partial_identity_info(),
                    key.id(),
                    &signer,
                    platform_version,
                    None,
                )
                .await
                .expect("expected to create valid transition");

            let valid_bytes = valid_transition
                .serialize_to_bytes()
                .expect("expected to serialize valid transition");

            let mut bad_contract = data_contract.clone();
            bad_contract.set_owner_id(identity.id());
            bad_contract.set_id(Identifier::new([0xAB; 32]));
            let bad_contract_serialized =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    &bad_contract,
                    platform_version,
                )
                .expect("expected to convert bad contract for transition");

            let mut invalid_transition = valid_transition.clone();
            match &mut invalid_transition {
                StateTransition::DataContractCreate(create) => {
                    create.set_data_contract(bad_contract_serialized);
                }
                _ => panic!("expected DataContractCreate"),
            }
            invalid_transition
                .sign_external(
                    &key,
                    &signer,
                    None::<
                        fn(
                            Identifier,
                            String,
                        )
                            -> Result<dpp::identity::SecurityLevel, dpp::ProtocolError>,
                    >,
                )
                .await
                .expect("expected to sign invalid transition");

            let invalid_bytes = invalid_transition
                .serialize_to_bytes()
                .expect("expected to serialize invalid transition");

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let valid_check = platform
                .check_tx(
                    valid_bytes.as_slice(),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok from check_tx for valid contract create");
            assert!(
                valid_check.is_valid(),
                "valid contract create must pass CheckTx: {:?}",
                valid_check.errors
            );

            let invalid_check = platform
                .check_tx(
                    invalid_bytes.as_slice(),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok with consensus error from check_tx");
            assert!(
                !invalid_check.is_valid(),
                "mismatched contract id must be rejected in CheckTx"
            );
            assert!(
                matches!(
                    invalid_check.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidDataContractIdError(_)
                    )]
                ),
                "expected InvalidDataContractIdError, got: {:?}",
                invalid_check.errors
            );

            // Block execution remains unchanged: mismatched contract ID is still a PaidConsensusError.
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    std::slice::from_ref(&invalid_bytes),
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected block execution to succeed with PaidConsensusError");
            assert!(
                matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::PaidConsensusError {
                        error: ConsensusError::BasicError(
                            BasicError::InvalidDataContractIdError(_)
                        ),
                        ..
                    }]
                ),
                "expected PaidConsensusError(InvalidDataContractIdError) in block execution, got: {:?}",
                processing_result.execution_results()
            );
        }

        #[tokio::test]
        async fn should_reject_identity_update_with_invalid_revision_in_check_tx_and_recheck() {
            use crate::execution::validation::state_transition::state_transitions::tests::setup_identity_return_master_key;
            use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
            use dpp::identity::signer::Signer;
            use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
            use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;

            let platform_version = PlatformVersion::latest();
            let mut platform = TestPlatformBuilder::new()
                .build_with_mock_rpc()
                .set_genesis_state();

            let (identity, signer, _, master_key) =
                setup_identity_return_master_key(&mut platform, 960, dash_to_credits!(1.0));

            let build_signed_update = |revision: u64, nonce: u64| {
                let identity_id = identity.id();
                let master_key = master_key.clone();
                let signer = signer.clone();
                async move {
                    let update: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                        identity_id,
                        revision,
                        nonce,
                        add_public_keys: vec![],
                        disable_public_keys: vec![1],
                        user_fee_increase: 0,
                        signature_public_key_id: master_key.id(),
                        signature: Default::default(),
                    }
                    .into();
                    let mut st: StateTransition = update.into();
                    let signable = st.signable_bytes().expect("expected signable bytes");
                    st.set_signature(
                        signer
                            .sign(&master_key, signable.as_slice())
                            .await
                            .expect("expected to sign"),
                    );
                    st.serialize_to_bytes().expect("expected to serialize")
                }
            };

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            // Identity starts at revision 0: revisions 0, 2, and u64::MAX must be rejected on FirstTimeCheck.
            for bad_revision in [0u64, 2, u64::MAX] {
                let raw_tx = build_signed_update(bad_revision, 1).await;
                let result = platform
                    .check_tx(
                        raw_tx.as_slice(),
                        CheckTxLevel::FirstTimeCheck,
                        &platform_ref,
                        platform_version,
                    )
                    .expect("expected Ok with consensus error");
                assert!(
                    !result.is_valid(),
                    "revision {bad_revision} must fail CheckTx"
                );
                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::StateError(
                            StateError::InvalidIdentityRevisionError(err)
                        )] if err.current_revision() == &0
                    ),
                    "revision {bad_revision}: expected InvalidIdentityRevisionError(0), got: {:?}",
                    result.errors
                );
            }

            // Valid revision 1 passes FirstTimeCheck and Recheck.
            let rev1_nonce1 = build_signed_update(1, 1).await;
            let valid_first = platform
                .check_tx(
                    rev1_nonce1.as_slice(),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok from FirstTimeCheck");
            assert!(
                valid_first.is_valid(),
                "valid revision 1 should pass FirstTimeCheck: {:?}",
                valid_first.errors
            );
            let valid_recheck = platform
                .check_tx(
                    rev1_nonce1.as_slice(),
                    CheckTxLevel::Recheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok from Recheck");
            assert!(
                valid_recheck.is_valid(),
                "valid revision 1 should pass Recheck: {:?}",
                valid_recheck.errors
            );

            // Commit rev1_nonce1 so on-chain revision becomes 1.
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    std::slice::from_ref(&rev1_nonce1),
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process update");
            assert!(
                matches!(
                    processing_result.execution_results().as_slice(),
                    [StateTransitionExecutionResult::SuccessfulExecution { .. }]
                ),
                "expected successful execution, got: {:?}",
                processing_result.execution_results()
            );
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");

            // A stale revision 1 tx with a fresh nonce (nonce 2) must be evicted at Recheck
            // because committed revision is now 1 (expected next revision is 2).
            let stale_rev1_nonce2 = build_signed_update(1, 2).await;
            let recheck_stale = platform
                .check_tx(
                    stale_rev1_nonce2.as_slice(),
                    CheckTxLevel::Recheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok with consensus error on Recheck");
            assert!(
                !recheck_stale.is_valid(),
                "stale revision 1 must be evicted on Recheck"
            );
            assert!(
                matches!(
                    recheck_stale.errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::InvalidIdentityRevisionError(err)
                    )] if err.current_revision() == &1
                ),
                "expected InvalidIdentityRevisionError(1) on Recheck, got: {:?}",
                recheck_stale.errors
            );

            // A fresh revision 2 tx passes FirstTimeCheck and Recheck after revision 1 has been committed.
            let rev2_bytes = build_signed_update(2, 2).await;

            let first_valid_rev2 = platform
                .check_tx(
                    rev2_bytes.as_slice(),
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok from FirstTimeCheck for revision 2");
            assert!(
                first_valid_rev2.is_valid(),
                "revision 2 should pass FirstTimeCheck after revision 1 committed: {:?}",
                first_valid_rev2.errors
            );

            let recheck_valid_rev2 = platform
                .check_tx(
                    rev2_bytes.as_slice(),
                    CheckTxLevel::Recheck,
                    &platform_ref,
                    platform_version,
                )
                .expect("expected Ok from Recheck for revision 2");
            assert!(
                recheck_valid_rev2.is_valid(),
                "revision 2 should pass Recheck after revision 1 committed: {:?}",
                recheck_valid_rev2.errors
            );
        }
    }

    mod recheck {
        use super::*;

        #[tokio::test]
        async fn should_return_valid_result_for_data_contract_create_recheck() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            // Recheck for a DataContractCreate: no asset lock proof, has identity nonce,
            // goes through the non-asset-lock recheck path
            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::Recheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an error");
            let validation_result = result.unwrap();
            assert!(
                validation_result.is_valid(),
                "recheck should pass for valid transition: {:?}",
                validation_result.errors
            );
            assert!(
                validation_result.data.is_some(),
                "should return an execution event for recheck"
            );
        }

        #[tokio::test]
        async fn should_return_invalid_result_for_replayed_nonce_on_recheck() {
            let platform_version = PlatformVersion::latest();
            let (platform, state_transition) =
                setup_data_contract_create_transition(dash_to_credits!(2.0)).await;

            let serialized = state_transition
                .serialize_to_bytes()
                .expect("expected to serialize");

            let platform_state = platform.state.load();

            // Process the transition first to consume the nonce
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

            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit transaction");

            // Recheck should fail because the nonce is spent
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };

            let result = state_transition_to_execution_event_for_check_tx_v0(
                &platform_ref,
                &state_transition,
                Default::default(),
                CheckTxLevel::Recheck,
                &platform.check_tx_proof_verifier,
                platform_version,
            );

            assert!(result.is_ok(), "should not return an Error");
            let validation_result = result.unwrap();
            assert!(
                !validation_result.is_valid(),
                "recheck should fail because nonce was consumed"
            );
            assert!(
                validation_result.errors.iter().any(|e| matches!(
                    e,
                    ConsensusError::StateError(StateError::InvalidIdentityNonceError(_))
                )),
                "expected InvalidIdentityNonceError but got: {:?}",
                validation_result.errors
            );
        }
    }

    mod duplicate_unique_public_key {
        use super::*;
        use crate::config::{PlatformConfig, PlatformTestConfig};
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            create_output_address_for, create_p2pqkh_address, insert_dummy_encrypted_notes,
            setup_address_with_balance, TestAddressSigner,
        };
        use crate::execution::validation::state_transition::state_transitions::tests::setup_identity_return_master_key;
        use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep};
        use dpp::dashcore::{Network, PrivateKey};
        use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::signer::Signer;
        use dpp::identity::{
            Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel,
        };
        use dpp::native_bls::NativeBlsModule;
        use dpp::platform_value::BinaryData;
        use dpp::prelude::Identifier;
        use dpp::shielded::SerializedAction;
        use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
        use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
        use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
        use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
        use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
        use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
        use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
        use rand::rngs::StdRng;
        use rand::SeedableRng;
        use simple_signer::signer::SimpleSigner;

        #[derive(Copy, Clone, Debug)]
        enum CollisionTree {
            Unique,
            NonUnique,
        }

        /// Inserts an existing identity holding `colliding_key` either directly in the unique
        /// public-key-hash tree or as a hash-typed key in the non-unique public-key-hash tree.
        fn insert_existing_identity_holding_key_hash(
            platform: &TempPlatform<MockCoreRPCLike>,
            existing_id_byte: u8,
            colliding_key: &IdentityPublicKey,
            tree: CollisionTree,
            platform_version: &PlatformVersion,
        ) {
            let stored_key: IdentityPublicKey = match tree {
                CollisionTree::Unique => colliding_key.clone(),
                CollisionTree::NonUnique => {
                    let hash = colliding_key
                        .public_key_hash()
                        .expect("expected colliding key hash");
                    IdentityPublicKeyV0 {
                        id: 0,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        contract_bounds: None,
                        key_type: KeyType::ECDSA_HASH160,
                        read_only: false,
                        data: BinaryData::new(hash.to_vec()),
                        disabled_at: None,
                    }
                    .into()
                }
            };

            let existing_identity: Identity = IdentityV0 {
                id: Identifier::new([existing_id_byte; 32]),
                public_keys: BTreeMap::from([(stored_key.id(), stored_key)]),
                balance: dash_to_credits!(1.0),
                revision: 0,
            }
            .into();

            platform
                .drive
                .add_new_identity(
                    existing_identity,
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to insert existing identity");
        }

        #[tokio::test]
        async fn should_reject_identity_create_with_duplicate_unique_key_as_consensus_error() {
            let platform_version = PlatformVersion::latest();
            for tree in [CollisionTree::Unique, CollisionTree::NonUnique] {
                let platform = TestPlatformBuilder::new()
                    .with_config(PlatformConfig {
                        testing_configs: PlatformTestConfig {
                            disable_instant_lock_signature_verification: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut rng = StdRng::seed_from_u64(7101);
                let mut signer = SimpleSigner::default();

                let (master_key, master_priv) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        0,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected master key");
                signer.add_identity_public_key(master_key.clone(), master_priv);

                let (dup_key, dup_priv) =
                    IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                        1,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected second key");
                signer.add_identity_public_key(dup_key.clone(), dup_priv);

                insert_existing_identity_holding_key_hash(
                    &platform,
                    0xA1,
                    &dup_key,
                    tree,
                    platform_version,
                );

                let (_, asset_lock_pk) = KeyType::ECDSA_SECP256K1
                    .random_public_and_private_key_data(&mut rng, platform_version)
                    .expect("expected asset lock key");
                let asset_lock_proof = instant_asset_lock_proof_fixture(
                    Some(PrivateKey::from_byte_array(&asset_lock_pk, Network::Testnet).unwrap()),
                    None,
                );
                let new_identity: Identity = IdentityV0 {
                    id: asset_lock_proof
                        .create_identifier()
                        .expect("expected identifier"),
                    public_keys: BTreeMap::from([(0, master_key), (1, dup_key)]),
                    balance: 0,
                    revision: 0,
                }
                .into();

                let transition: StateTransition =
                    IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                        &new_identity,
                        asset_lock_proof,
                        asset_lock_pk.as_slice(),
                        &signer,
                        &NativeBlsModule,
                        0,
                        platform_version,
                    )
                    .await
                    .expect("expected signed identity create");
                let raw_tx = transition.serialize_to_bytes().expect("serializes");

                let platform_state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &platform_state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                let result = platform
                    .check_tx(
                        raw_tx.as_slice(),
                        CheckTxLevel::FirstTimeCheck,
                        &platform_ref,
                        platform_version,
                    )
                    .unwrap_or_else(|err| {
                        panic!("IdentityCreate ({tree:?}) must return ConsensusError, got internal Err: {err:?}")
                    });

                assert!(
                    matches!(
                        result.errors.as_slice(),
                        [ConsensusError::StateError(
                            StateError::DuplicatedIdentityPublicKeyIdStateError(err)
                        )] if err.duplicated_ids() == &[1]
                    ),
                    "IdentityCreate ({tree:?}): expected DuplicatedIdentityPublicKeyIdStateError([1]), got: {:?}",
                    result.errors
                );
            }
        }

        #[tokio::test]
        async fn should_evict_identity_create_on_recheck_when_unique_key_becomes_occupied() {
            let platform_version = PlatformVersion::latest();
            for tree in [CollisionTree::Unique, CollisionTree::NonUnique] {
                let platform = TestPlatformBuilder::new()
                    .with_config(PlatformConfig {
                        testing_configs: PlatformTestConfig {
                            disable_instant_lock_signature_verification: true,
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut rng = StdRng::seed_from_u64(7107);
                let mut signer = SimpleSigner::default();

                let (master_key, master_priv) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        0,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected master key");
                signer.add_identity_public_key(master_key.clone(), master_priv);

                let (second_key, second_priv) =
                    IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                        1,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected second key");
                signer.add_identity_public_key(second_key.clone(), second_priv);

                let (_, asset_lock_pk) = KeyType::ECDSA_SECP256K1
                    .random_public_and_private_key_data(&mut rng, platform_version)
                    .expect("expected asset lock key");
                let asset_lock_proof = instant_asset_lock_proof_fixture(
                    Some(PrivateKey::from_byte_array(&asset_lock_pk, Network::Testnet).unwrap()),
                    None,
                );
                let new_identity: Identity = IdentityV0 {
                    id: asset_lock_proof
                        .create_identifier()
                        .expect("expected identifier"),
                    public_keys: BTreeMap::from([(0, master_key), (1, second_key.clone())]),
                    balance: 0,
                    revision: 0,
                }
                .into();

                let transition: StateTransition =
                    IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                        &new_identity,
                        asset_lock_proof,
                        asset_lock_pk.as_slice(),
                        &signer,
                        &NativeBlsModule,
                        0,
                        platform_version,
                    )
                    .await
                    .expect("expected signed identity create");
                let raw_tx = transition.serialize_to_bytes().expect("serializes");

                let platform_state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &platform_state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                // Non-colliding control: admitted on FirstTimeCheck and stays valid on Recheck.
                let first_check = platform
                    .check_tx(
                        raw_tx.as_slice(),
                        CheckTxLevel::FirstTimeCheck,
                        &platform_ref,
                        platform_version,
                    )
                    .expect("expected Ok on FirstTimeCheck");
                assert!(
                    first_check.is_valid(),
                    "IdentityCreate ({tree:?}) should pass FirstTimeCheck before collision: {:?}",
                    first_check.errors
                );

                let valid_recheck = platform
                    .check_tx(
                        raw_tx.as_slice(),
                        CheckTxLevel::Recheck,
                        &platform_ref,
                        platform_version,
                    )
                    .expect("expected Ok on Recheck before collision");
                assert!(
                    valid_recheck.is_valid(),
                    "IdentityCreate ({tree:?}) should pass Recheck before collision: {:?}",
                    valid_recheck.errors
                );

                // Another identity registers a colliding key in either the unique or non-unique tree.
                insert_existing_identity_holding_key_hash(
                    &platform,
                    0xA5,
                    &second_key,
                    tree,
                    platform_version,
                );

                // Recheck must evict the stale IdentityCreate with a consensus error.
                let stale_recheck = platform
                    .check_tx(
                        raw_tx.as_slice(),
                        CheckTxLevel::Recheck,
                        &platform_ref,
                        platform_version,
                    )
                    .expect("expected Ok with consensus error on Recheck after collision");
                assert!(
                    matches!(
                        stale_recheck.errors.as_slice(),
                        [ConsensusError::StateError(
                            StateError::DuplicatedIdentityPublicKeyIdStateError(err)
                        )] if err.duplicated_ids() == &[1]
                    ),
                    "IdentityCreate Recheck ({tree:?}): expected DuplicatedIdentityPublicKeyIdStateError([1]), got: {:?}",
                    stale_recheck.errors
                );
            }
        }

        #[tokio::test]
        async fn should_reject_identity_create_from_addresses_with_duplicate_unique_key_as_consensus_error(
        ) {
            let platform_version = PlatformVersion::latest();
            for tree in [CollisionTree::Unique, CollisionTree::NonUnique] {
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let mut rng = StdRng::seed_from_u64(7102);
                let mut address_signer = TestAddressSigner::new();
                let input_address = address_signer.add_p2pqkh([0x55; 32]);
                setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

                let mut identity_signer = SimpleSigner::default();
                let (master_key, master_priv) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        0,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected master key");
                identity_signer.add_identity_public_key(master_key.clone(), master_priv);

                let (dup_key, dup_priv) =
                    IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                        1,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected second key");
                identity_signer.add_identity_public_key(dup_key.clone(), dup_priv);

                insert_existing_identity_holding_key_hash(
                    &platform,
                    0xA2,
                    &dup_key,
                    tree,
                    platform_version,
                );

                let identity: Identity = IdentityV0 {
                    id: Identifier::new([0x33; 32]),
                    public_keys: BTreeMap::from([(0, master_key), (1, dup_key)]),
                    balance: 0,
                    revision: 0,
                }
                .into();

                let inputs = BTreeMap::from([(input_address, (1, dash_to_credits!(1.0)))]);
                let fee_strategy = AddressFundsFeeStrategy::from(vec![
                    AddressFundsFeeStrategyStep::DeductFromInput(0),
                ]);

                let transition =
                    IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                        &identity,
                        inputs,
                        None,
                        fee_strategy,
                        &identity_signer,
                        &address_signer,
                        0,
                        platform_version,
                    )
                    .await
                    .expect("expected signed identity create from addresses");
                let raw_tx = transition.serialize_to_bytes().expect("serializes");

                let platform_state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &platform_state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                    let result = platform
                        .check_tx(
                            raw_tx.as_slice(),
                            level,
                            &platform_ref,
                            platform_version,
                        )
                        .unwrap_or_else(|err| {
                            panic!(
                                "IdentityCreateFromAddresses ({tree:?}, {level:?}) must return ConsensusError, got internal Err: {err:?}"
                            )
                        });

                    assert!(
                        matches!(
                            result.errors.as_slice(),
                            [ConsensusError::StateError(
                                StateError::DuplicatedIdentityPublicKeyIdStateError(err)
                            )] if err.duplicated_ids() == &[1]
                        ),
                        "IdentityCreateFromAddresses ({tree:?}, {level:?}): expected DuplicatedIdentityPublicKeyIdStateError([1]), got: {:?}",
                        result.errors
                    );
                }
            }
        }

        #[tokio::test]
        async fn should_reject_identity_update_with_duplicate_unique_key_as_consensus_error() {
            let platform_version = PlatformVersion::latest();
            for tree in [CollisionTree::Unique, CollisionTree::NonUnique] {
                let mut platform = TestPlatformBuilder::new()
                    .build_with_mock_rpc()
                    .set_genesis_state();

                let (identity, mut signer, _, master_key) =
                    setup_identity_return_master_key(&mut platform, 7103, dash_to_credits!(1.0));

                let mut rng = StdRng::seed_from_u64(7104);
                let (dup_key, dup_priv) =
                    IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                        5,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected added key");
                signer.add_identity_public_key(dup_key.clone(), dup_priv);

                insert_existing_identity_holding_key_hash(
                    &platform,
                    0xA3,
                    &dup_key,
                    tree,
                    platform_version,
                );

                let key_in_creation: IdentityPublicKeyInCreation = dup_key.clone().into();
                let mut update: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                    identity_id: identity.id(),
                    revision: 1,
                    nonce: 1,
                    add_public_keys: vec![key_in_creation],
                    disable_public_keys: vec![],
                    user_fee_increase: 0,
                    signature_public_key_id: master_key.id(),
                    signature: Default::default(),
                }
                .into();

                let signable_bytes = StateTransition::from(update.clone())
                    .signable_bytes()
                    .expect("expected signable bytes");
                let pop_sig = signer
                    .sign(&dup_key, signable_bytes.as_slice())
                    .await
                    .expect("expected proof of possession signature");
                match &mut update {
                    IdentityUpdateTransition::V0(v0) => {
                        v0.add_public_keys[0].set_signature(pop_sig);
                    }
                }
                let mut st: StateTransition = update.into();
                let master_sig = signer
                    .sign(&master_key, signable_bytes.as_slice())
                    .await
                    .expect("expected master signature");
                st.set_signature(master_sig);
                let raw_tx = st.serialize_to_bytes().expect("serializes");

                let platform_state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &platform_state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                    let result = platform
                        .check_tx(
                            raw_tx.as_slice(),
                            level,
                            &platform_ref,
                            platform_version,
                        )
                        .unwrap_or_else(|err| {
                            panic!(
                                "IdentityUpdate ({tree:?}, {level:?}) must return ConsensusError, got internal Err: {err:?}"
                            )
                        });

                    assert!(
                        matches!(
                            result.errors.as_slice(),
                            [ConsensusError::StateError(
                                StateError::DuplicatedIdentityPublicKeyIdStateError(err)
                            )] if err.duplicated_ids() == &[5]
                        ),
                        "IdentityUpdate ({tree:?}, {level:?}): expected DuplicatedIdentityPublicKeyIdStateError([5]), got: {:?}",
                        result.errors
                    );
                }
            }
        }

        #[test]
        fn should_reject_identity_create_from_shielded_pool_with_duplicate_unique_key_as_consensus_error(
        ) {
            let platform_version = PlatformVersion::latest();
            const DENOMINATION: u64 = 10_000_000_000;
            const ANCHOR: [u8; 32] = [0x44; 32];

            for tree in [CollisionTree::Unique, CollisionTree::NonUnique] {
                let platform = setup_platform();
                set_pool_total_balance(&platform, DENOMINATION * 10);
                insert_anchor_into_state(&platform, &ANCHOR);
                insert_dummy_encrypted_notes(
                    &platform,
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .event_constants
                        .minimum_pool_notes_for_outgoing
                        .max(1),
                );

                let mut rng = StdRng::seed_from_u64(7105);
                let (master_key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        0,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected master key");
                let (dup_key, _) =
                    IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                        1,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected second key");

                insert_existing_identity_holding_key_hash(
                    &platform,
                    0xA4,
                    &dup_key,
                    tree,
                    platform_version,
                );

                let actions = vec![
                    SerializedAction {
                        nullifier: [0x11; 32],
                        rk: [0x22; 32],
                        cmx: [0x33; 32],
                        encrypted_note: vec![0x44; 216],
                        cv_net: [0x55; 32],
                        spend_auth_sig: [0x66; 64],
                    },
                    SerializedAction {
                        nullifier: [0x12; 32],
                        rk: [0x22; 32],
                        cmx: [0x33; 32],
                        encrypted_note: vec![0x44; 216],
                        cv_net: [0x55; 32],
                        spend_auth_sig: [0x66; 64],
                    },
                ];
                let identity_id = derive_identity_id_from_actions(&actions);
                let transition: StateTransition = IdentityCreateFromShieldedPoolTransition::V0(
                    IdentityCreateFromShieldedPoolTransitionV0 {
                        public_keys: vec![master_key.into(), dup_key.into()],
                        denomination: DENOMINATION,
                        actions,
                        anchor: ANCHOR,
                        proof: vec![0u8; 100],
                        binding_signature: [0u8; 64],
                        send_to_address_on_creation_failure: create_p2pqkh_address(0x5C),
                        identity_id,
                    },
                )
                .into();
                let raw_tx = transition.serialize_to_bytes().expect("serializes");

                let platform_state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &platform_state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                // Occupy proof capacity on FirstTimeCheck to prove duplicate-key rejection runs
                // BEFORE Halo 2 proof verification / proof capacity acquisition.
                let _held_permit = platform
                    .check_tx_proof_verifier
                    .try_acquire(usize::MAX)
                    .expect("expected to hold proof verifier permit");

                for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
                    let result = platform
                        .check_tx(
                            raw_tx.as_slice(),
                            level,
                            &platform_ref,
                            platform_version,
                        )
                        .unwrap_or_else(|err| {
                            panic!(
                                "IdentityCreateFromShieldedPool ({tree:?}, {level:?}) must return ConsensusError, got internal Err: {err:?}"
                            )
                        });

                    assert!(
                        matches!(
                            result.errors.as_slice(),
                            [ConsensusError::StateError(
                                StateError::DuplicatedIdentityPublicKeyIdStateError(err)
                            )] if err.duplicated_ids() == &[1]
                        ),
                        "IdentityCreateFromShieldedPool ({tree:?}, {level:?}): expected DuplicatedIdentityPublicKeyIdStateError([1]), got: {:?}",
                        result.errors
                    );
                }
            }
        }

        #[test]
        fn should_reject_identity_create_from_shielded_pool_with_wrong_length_hash_key_as_consensus_error(
        ) {
            use dpp::consensus::codes::ErrorWithCode;
            use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;

            const INVALID_IDENTITY_PUBLIC_KEY_DATA: u32 = 10511;
            const DENOMINATION: u64 = 10_000_000_000;
            const ANCHOR: [u8; 32] = [0x45; 32];

            for protocol_version in [15, PlatformVersion::latest().protocol_version] {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected platform version");
                let platform = TestPlatformBuilder::new()
                    .with_initial_protocol_version(protocol_version)
                    .build_with_mock_rpc()
                    .set_genesis_state();

                set_pool_total_balance(&platform, DENOMINATION * 10);
                insert_anchor_into_state(&platform, &ANCHOR);
                insert_dummy_encrypted_notes(
                    &platform,
                    platform_version
                        .drive_abci
                        .validation_and_processing
                        .event_constants
                        .minimum_pool_notes_for_outgoing
                        .max(1),
                );

                let mut rng = StdRng::seed_from_u64(7106);
                let (master_key, _) =
                    IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                        0,
                        &mut rng,
                        platform_version,
                    )
                    .expect("expected master key");

                let actions = vec![
                    SerializedAction {
                        nullifier: [0x21; 32],
                        rk: [0x22; 32],
                        cmx: [0x33; 32],
                        encrypted_note: vec![0x44; 216],
                        cv_net: [0x55; 32],
                        spend_auth_sig: [0x66; 64],
                    },
                    SerializedAction {
                        nullifier: [0x22; 32],
                        rk: [0x22; 32],
                        cmx: [0x33; 32],
                        encrypted_note: vec![0x44; 216],
                        cv_net: [0x55; 32],
                        spend_auth_sig: [0x66; 64],
                    },
                ];
                let identity_id = derive_identity_id_from_actions(&actions);
                let fallback_address = create_output_address_for(0x5C, platform_version);

                let platform_state = platform.state.load();
                let platform_ref = PlatformRef {
                    drive: &platform.drive,
                    state: &platform_state,
                    config: &platform.config,
                    core_rpc: &platform.core_rpc,
                };

                // Wrong-length hash keys (0, 19, 21 bytes) must return
                // InvalidIdentityPublicKeyDataError (10511) on both PV15 and PV16, never Err.
                for data_len in [0usize, 19, 21] {
                    let bad_hash_key: IdentityPublicKeyInCreation = IdentityPublicKeyInCreationV0 {
                        id: 1,
                        key_type: KeyType::ECDSA_HASH160,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        contract_bounds: None,
                        read_only: false,
                        data: BinaryData::new(vec![0x72; data_len]),
                        signature: BinaryData::default(),
                    }
                    .into();
                    let transition: StateTransition = IdentityCreateFromShieldedPoolTransition::V0(
                        IdentityCreateFromShieldedPoolTransitionV0 {
                            public_keys: vec![master_key.clone().into(), bad_hash_key],
                            denomination: DENOMINATION,
                            actions: actions.clone(),
                            anchor: ANCHOR,
                            proof: vec![0u8; 100],
                            binding_signature: [0u8; 64],
                            send_to_address_on_creation_failure: fallback_address,
                            identity_id,
                        },
                    )
                    .into();
                    let raw_tx = transition.serialize_to_bytes().expect("serializes");

                    let result = platform
                        .check_tx(
                            raw_tx.as_slice(),
                            CheckTxLevel::FirstTimeCheck,
                            &platform_ref,
                            platform_version,
                        )
                        .unwrap_or_else(|err| {
                            panic!(
                                "PV{protocol_version} len={data_len}: expected InvalidIdentityPublicKeyDataError (10511), got internal Err: {err:?}"
                            )
                        });
                    assert_eq!(
                        result.errors.len(),
                        1,
                        "PV{protocol_version} len={data_len}: {:?}",
                        result.errors
                    );
                    assert_eq!(
                        result.errors[0].code(),
                        INVALID_IDENTITY_PUBLIC_KEY_DATA,
                        "PV{protocol_version} len={data_len}: {:?}",
                        result.errors
                    );
                }

                // Valid non-colliding control: passes duplicate-key check without internal error
                // and reaches proof-of-possession verification in validate_shielded_proof.
                let valid_hash_key: IdentityPublicKeyInCreation = if protocol_version == 15 {
                    IdentityPublicKeyInCreationV0 {
                        id: 1,
                        key_type: KeyType::ECDSA_HASH160,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        contract_bounds: None,
                        read_only: false,
                        data: BinaryData::new(vec![0x73; 20]),
                        signature: BinaryData::default(),
                    }
                    .into()
                } else {
                    IdentityPublicKeyInCreationV0 {
                        id: 1,
                        key_type: KeyType::ML_DSA_65_HASH256,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::HIGH,
                        contract_bounds: None,
                        read_only: false,
                        data: BinaryData::new(vec![0x73; 32]),
                        signature: BinaryData::default(),
                    }
                    .into()
                };
                let control_transition: StateTransition =
                    IdentityCreateFromShieldedPoolTransition::V0(
                        IdentityCreateFromShieldedPoolTransitionV0 {
                            public_keys: vec![master_key.into(), valid_hash_key],
                            denomination: DENOMINATION,
                            actions,
                            anchor: ANCHOR,
                            proof: vec![0u8; 100],
                            binding_signature: [0u8; 64],
                            send_to_address_on_creation_failure: fallback_address,
                            identity_id,
                        },
                    )
                    .into();
                let control_raw_tx = control_transition.serialize_to_bytes().expect("serializes");

                let control_result = platform
                    .check_tx(
                        control_raw_tx.as_slice(),
                        CheckTxLevel::FirstTimeCheck,
                        &platform_ref,
                        platform_version,
                    )
                    .unwrap_or_else(|err| {
                        panic!("PV{protocol_version} control: unexpected internal Err: {err:?}")
                    });
                assert!(
                    matches!(
                        control_result.errors.as_slice(),
                        [ConsensusError::SignatureError(_)]
                    ),
                    "PV{protocol_version} control: expected SignatureError from placeholder PoP, got: {:?}",
                    control_result.errors
                );
            }
        }
    }

    mod contract_bounds_of_added_keys {
        use super::*;
        use crate::config::{PlatformConfig, PlatformTestConfig};
        use crate::execution::check_tx::CheckTxInput;
        use crate::execution::validation::state_transition::state_transitions::test_helpers::{
            create_p2pqkh_address, insert_dummy_encrypted_notes, setup_address_with_balance,
            TestAddressSigner,
        };
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use dpp::address_funds::{AddressFundsFeeStrategy, AddressFundsFeeStrategyStep};
        use dpp::consensus::basic::BasicError;
        use dpp::dashcore::{Network, PrivateKey};
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::config::v0::DataContractConfigSettersV0;
        use dpp::data_contract::storage_requirements::keys_for_document_type::StorageKeyRequirements;
        use dpp::data_contract::DataContractFactory;
        use dpp::identity::contract_bounds::ContractBounds;
        use dpp::identity::signer::Signer;
        use dpp::identity::{
            Identity, IdentityPublicKey, IdentityV0, KeyID, KeyType, Purpose, SecurityLevel,
        };
        use dpp::native_bls::NativeBlsModule;
        use dpp::platform_value::{platform_value, BinaryData};
        use dpp::prelude::Identifier;
        use dpp::shielded::SerializedAction;
        use dpp::state_transition::split_form::{
            slot_message, split_signed_part, RawStateTransition,
        };
        use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
        use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
        use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
        use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
        use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
        use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
        use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Setters;
        use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
        use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
        use dpp::tests::fixtures::instant_asset_lock_proof_fixture;
        use rand::rngs::StdRng;
        use rand::SeedableRng;
        use simple_signer::signer::SimpleSigner;

        /// The one document type of the contracts these tests store.
        const DOCUMENT_TYPE: &str = "note";
        /// The id of the key a transition of these tests adds with contract bounds.
        const BOUND_KEY_ID: KeyID = 5;

        /// The first protocol version these tests run at. From it on, the fee estimate of check
        /// tx reads what the contract asks of a key bound to it.
        const FIRST_PROTOCOL_VERSION: u32 = 14;

        fn new_platform(platform_version: &PlatformVersion) -> TempPlatform<MockCoreRPCLike> {
            TestPlatformBuilder::new()
                .with_config(PlatformConfig {
                    testing_configs: PlatformTestConfig {
                        disable_instant_lock_signature_verification: true,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .with_initial_protocol_version(platform_version.protocol_version)
                .build_with_mock_rpc()
                .set_genesis_state()
        }

        /// How a contract or a document type that asks for bound keys stores them in these
        /// tests: any number of them, the newest being the current one.
        const ANY_NUMBER: Option<StorageKeyRequirements> =
            Some(StorageKeyRequirements::MultipleReferenceToLatest);

        /// Stores a contract with the document type `note` and returns its id. The contract's
        /// config asks for encryption and decryption keys bound to the contract when
        /// `config_asks` names how they are stored, and the document type for keys bound to it
        /// when `document_type_asks` does.
        fn store_contract(
            platform: &TempPlatform<MockCoreRPCLike>,
            config_asks: Option<StorageKeyRequirements>,
            document_type_asks: Option<StorageKeyRequirements>,
            platform_version: &PlatformVersion,
        ) -> Identifier {
            let mut config = DataContractConfig::default_for_version(platform_version)
                .expect("expected a default config");
            config.set_requires_identity_encryption_bounded_key(config_asks);
            config.set_requires_identity_decryption_bounded_key(config_asks);
            let mut note = platform_value!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "position": 0_u64, "maxLength": 60_u64},
                },
                "additionalProperties": false,
            });
            if let Some(requirement) = document_type_asks {
                for keyword in [
                    "requiresIdentityEncryptionBoundedKey",
                    "requiresIdentityDecryptionBoundedKey",
                ] {
                    note.insert(
                        keyword.to_string(),
                        platform_value!(requirement as u8 as u64),
                    )
                    .expect("expected to set the keyword");
                }
            }
            let contract = DataContractFactory::new(platform_version.protocol_version)
                .expect("expected a factory")
                .create(
                    Identifier::from([0x0c; 32]),
                    1,
                    platform_value!({ DOCUMENT_TYPE: note }),
                    Some(config),
                    None,
                )
                .expect("expected to build the contract")
                .data_contract_owned();
            platform
                .drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("expected to store the contract");
            contract.id()
        }

        fn bound_to_document_type(contract_id: Identifier) -> ContractBounds {
            ContractBounds::SingleContractDocumentType {
                id: contract_id,
                document_type_name: DOCUMENT_TYPE.to_string(),
            }
        }

        /// A MEDIUM ECDSA_SECP256K1 key `id` for `purpose` with `bounds`, its private key held
        /// by `signer`.
        fn bound_key(
            id: KeyID,
            purpose: Purpose,
            bounds: ContractBounds,
            rng: &mut StdRng,
            signer: &mut SimpleSigner,
            platform_version: &PlatformVersion,
        ) -> IdentityPublicKey {
            let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
                id,
                rng,
                purpose,
                SecurityLevel::MEDIUM,
                KeyType::ECDSA_SECP256K1,
                Some(bounds),
                platform_version,
            )
            .expect("expected a bound key");
            signer.add_identity_public_key(key.clone(), private_key);
            key
        }

        /// A master key and a critical key, as an identity create needs, held by `signer`.
        fn identity_keys(
            rng: &mut StdRng,
            signer: &mut SimpleSigner,
            platform_version: &PlatformVersion,
        ) -> BTreeMap<KeyID, IdentityPublicKey> {
            let (master_key, master_private_key) =
                IdentityPublicKey::random_addable_master_authentication_key_with_rng(
                    0,
                    rng,
                    platform_version,
                )
                .expect("expected a master key");
            signer.add_identity_public_key(master_key.clone(), master_private_key);
            let (critical_key, critical_private_key) =
                IdentityPublicKey::random_addable_critical_level_authentication_key_with_rng(
                    1,
                    rng,
                    platform_version,
                )
                .expect("expected a critical key");
            signer.add_identity_public_key(critical_key.clone(), critical_private_key);
            BTreeMap::from([(0, master_key), (1, critical_key)])
        }

        /// An identity, its master key, and the signer and source of the keys it adds.
        struct Owner {
            id: Identifier,
            master_key: IdentityPublicKey,
            signer: SimpleSigner,
            rng: StdRng,
        }

        /// Adds an identity at revision 0 holding a master key to the platform.
        fn owner(
            platform: &TempPlatform<MockCoreRPCLike>,
            platform_version: &PlatformVersion,
        ) -> Owner {
            let mut rng = StdRng::seed_from_u64(7201);
            let mut signer = SimpleSigner::default();
            let (master_key, master_private_key) =
                IdentityPublicKey::random_ecdsa_master_authentication_key_with_rng(
                    0,
                    &mut rng,
                    platform_version,
                )
                .expect("expected a master key");
            signer.add_identity_public_key(master_key.clone(), master_private_key);
            let identity: Identity = IdentityV0 {
                id: Identifier::random_with_rng(&mut rng),
                public_keys: BTreeMap::from([(0, master_key.clone())]),
                balance: dash_to_credits!(1.0),
                revision: 0,
            }
            .into();
            let id = identity.id();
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
                .expect("expected to add the identity");
            Owner {
                id,
                master_key,
                signer,
                rng,
            }
        }

        /// An unsigned identity update of `owner` at `revision`, which is also its nonce, that
        /// adds `added_key`.
        fn unsigned_update(
            owner: &Owner,
            revision: u64,
            added_key: &IdentityPublicKey,
        ) -> StateTransition {
            let key_in_creation: IdentityPublicKeyInCreation = added_key.clone().into();
            IdentityUpdateTransition::from(IdentityUpdateTransitionV0 {
                identity_id: owner.id,
                revision,
                nonce: revision,
                add_public_keys: vec![key_in_creation],
                disable_public_keys: vec![],
                user_fee_increase: 0,
                signature_public_key_id: owner.master_key.id(),
                signature: Default::default(),
            })
            .into()
        }

        /// `transition` with `proof_of_possession` as the signature of the key it adds and
        /// `signature` as the identity's.
        fn signed_update(
            mut transition: StateTransition,
            proof_of_possession: BinaryData,
            signature: BinaryData,
        ) -> StateTransition {
            let StateTransition::IdentityUpdate(IdentityUpdateTransition::V0(update)) =
                &mut transition
            else {
                panic!("expected an identity update")
            };
            update.add_public_keys[0].set_signature(proof_of_possession);
            transition.set_signature(signature);
            transition
        }

        /// An identity update of `owner` at `revision` that adds the key `key_id` for `purpose`
        /// with `bounds`.
        async fn update_adding_a_bound_key(
            owner: &mut Owner,
            revision: u64,
            key_id: KeyID,
            purpose: Purpose,
            bounds: ContractBounds,
            platform_version: &PlatformVersion,
        ) -> StateTransition {
            let added_key = bound_key(
                key_id,
                purpose,
                bounds,
                &mut owner.rng,
                &mut owner.signer,
                platform_version,
            );
            let transition = unsigned_update(owner, revision, &added_key);
            let signable_bytes = transition
                .signable_bytes()
                .expect("expected signable bytes");
            let proof_of_possession = owner
                .signer
                .sign(&added_key, signable_bytes.as_slice())
                .await
                .expect("expected a proof of possession");
            let signature = owner
                .signer
                .sign(&owner.master_key, signable_bytes.as_slice())
                .await
                .expect("expected the master key's signature");
            signed_update(transition, proof_of_possession, signature)
        }

        /// The same update in the split form, whose signatures travel apart from what they
        /// sign: the identity signs slot 0 of the signed part and the added key slot 1.
        async fn split_update_adding_a_bound_key(
            owner: &mut Owner,
            revision: u64,
            key_id: KeyID,
            purpose: Purpose,
            bounds: ContractBounds,
            platform_version: &PlatformVersion,
        ) -> RawStateTransition {
            let added_key = bound_key(
                key_id,
                purpose,
                bounds,
                &mut owner.rng,
                &mut owner.signer,
                platform_version,
            );
            let transition = unsigned_update(owner, revision, &added_key);
            let signed_part =
                split_signed_part(&transition, platform_version).expect("expected a signed part");
            let slot = |index| slot_message(&signed_part, index).expect("expected a slot message");
            let proof_of_possession = owner
                .signer
                .sign(&added_key, &slot(1))
                .await
                .expect("expected a proof of possession");
            let signature = owner
                .signer
                .sign(&owner.master_key, &slot(0))
                .await
                .expect("expected the master key's signature");
            RawStateTransition::split(
                &signed_update(transition, proof_of_possession, signature),
                Some(owner.master_key.key_type()),
                platform_version,
            )
            .expect("expected to split the transition")
        }

        /// The consensus errors the first check of `transition` gives. An internal error fails
        /// the test: it is the answer a client cannot show a reason for.
        fn first_check(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            label: &str,
            platform_version: &PlatformVersion,
        ) -> Vec<ConsensusError> {
            let bytes = transition.serialize_to_bytes().expect("serializes");
            first_check_of(
                platform,
                CheckTxInput::Transaction(&bytes),
                label,
                platform_version,
            )
        }

        /// `first_check`, of a transition in either form.
        fn first_check_of(
            platform: &TempPlatform<MockCoreRPCLike>,
            input: CheckTxInput,
            label: &str,
            platform_version: &PlatformVersion,
        ) -> Vec<ConsensusError> {
            let platform_state = platform.state.load();
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &platform_state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            platform
                .check_tx(
                    input,
                    CheckTxLevel::FirstTimeCheck,
                    &platform_ref,
                    platform_version,
                )
                .unwrap_or_else(|error| {
                    panic!("{label}: check tx gave an internal error: {error:?}")
                })
                .errors
        }

        /// What a block gives for `transition`, of which nothing is kept.
        fn process_block(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            platform_version: &PlatformVersion,
        ) -> StateTransitionExecutionResult {
            process_block_committing(platform, transition, false, platform_version)
        }

        /// What a block gives for `transition`, kept when `commit`.
        fn process_block_committing(
            platform: &TempPlatform<MockCoreRPCLike>,
            transition: &StateTransition,
            commit: bool,
            platform_version: &PlatformVersion,
        ) -> StateTransitionExecutionResult {
            let platform_state = platform.state.load();
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition.serialize_to_bytes().expect("serializes")],
                    &platform_state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process the state transition");
            if commit {
                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit");
            }
            processing_result.execution_results()[0].clone()
        }

        fn is_bounds_not_present(error: &ConsensusError, contract_id: Identifier) -> bool {
            matches!(
                error,
                ConsensusError::BasicError(BasicError::DataContractBoundsNotPresentError(e))
                    if e.data_contract_id() == contract_id
            )
        }

        /// An identity update that adds a key with contract bounds a block refuses is refused
        /// by check tx with the same consensus error, so that the sender is told the reason.
        /// The block's refusal is the paid one it has always been.
        #[tokio::test]
        async fn should_refuse_an_identity_update_adding_a_key_with_contract_bounds_a_block_refuses(
        ) {
            #[derive(Copy, Clone, Debug)]
            enum Bounds {
                /// The contract's config asks for bound keys and the document type does not.
                DocumentTypeThatAsksForNone,
                /// Neither the contract's config nor the document type asks for bound keys.
                ContractThatAsksForNone,
                /// The contract has no such document type.
                DocumentTypeThatDoesNotExist,
                /// No such contract is stored.
                ContractThatDoesNotExist,
            }

            for protocol_version in
                FIRST_PROTOCOL_VERSION..=PlatformVersion::latest().protocol_version
            {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                for (bounds, purpose) in [
                    (Bounds::DocumentTypeThatAsksForNone, Purpose::ENCRYPTION),
                    (Bounds::DocumentTypeThatAsksForNone, Purpose::DECRYPTION),
                    (Bounds::ContractThatAsksForNone, Purpose::ENCRYPTION),
                    (Bounds::ContractThatAsksForNone, Purpose::DECRYPTION),
                    (Bounds::DocumentTypeThatDoesNotExist, Purpose::ENCRYPTION),
                    (Bounds::ContractThatDoesNotExist, Purpose::ENCRYPTION),
                ] {
                    let label =
                        format!("protocol version {protocol_version}, {bounds:?}, {purpose:?}");
                    let platform = new_platform(platform_version);
                    let (contract_bounds, contract_id) = match bounds {
                        Bounds::DocumentTypeThatAsksForNone => {
                            let id = store_contract(&platform, ANY_NUMBER, None, platform_version);
                            (bound_to_document_type(id), id)
                        }
                        Bounds::ContractThatAsksForNone => {
                            let id = store_contract(&platform, None, None, platform_version);
                            (ContractBounds::SingleContract { id }, id)
                        }
                        Bounds::DocumentTypeThatDoesNotExist => {
                            let id =
                                store_contract(&platform, ANY_NUMBER, ANY_NUMBER, platform_version);
                            (
                                ContractBounds::SingleContractDocumentType {
                                    id,
                                    document_type_name: "missing".to_string(),
                                },
                                id,
                            )
                        }
                        Bounds::ContractThatDoesNotExist => {
                            let id = Identifier::from([0x7e; 32]);
                            (ContractBounds::SingleContract { id }, id)
                        }
                    };
                    let is_expected = |error: &ConsensusError| match bounds {
                        Bounds::DocumentTypeThatAsksForNone | Bounds::ContractThatAsksForNone => {
                            is_bounds_not_present(error, contract_id)
                        }
                        Bounds::DocumentTypeThatDoesNotExist => matches!(
                            error,
                            ConsensusError::BasicError(BasicError::InvalidDocumentTypeError(e))
                                if e.data_contract_id() == contract_id
                                    && e.document_type() == "missing"
                        ),
                        Bounds::ContractThatDoesNotExist => matches!(
                            error,
                            ConsensusError::BasicError(BasicError::DataContractNotPresentError(e))
                                if e.data_contract_id() == contract_id
                        ),
                    };
                    let mut owner = owner(&platform, platform_version);
                    let transition = update_adding_a_bound_key(
                        &mut owner,
                        1,
                        BOUND_KEY_ID,
                        purpose,
                        contract_bounds,
                        platform_version,
                    )
                    .await;

                    let errors = first_check(&platform, &transition, &label, platform_version);
                    assert!(
                        matches!(errors.as_slice(), [error] if is_expected(error)),
                        "{label}: check tx gave {errors:?}"
                    );
                    let result = process_block(&platform, &transition, platform_version);
                    assert!(
                        matches!(
                            &result,
                            StateTransitionExecutionResult::PaidConsensusError { error, .. }
                                if is_expected(error)
                        ),
                        "{label}: a block gave {result:?}"
                    );
                }
            }
        }

        /// The bounds a contract asks for are admitted and stored as before: a key bound to a
        /// document type that asks for bound keys, and one bound to a contract whose config
        /// does.
        #[tokio::test]
        async fn should_admit_an_identity_update_adding_a_key_with_the_contract_bounds_its_contract_asks_for(
        ) {
            for protocol_version in
                FIRST_PROTOCOL_VERSION..=PlatformVersion::latest().protocol_version
            {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                for to_document_type in [true, false] {
                    for purpose in [Purpose::ENCRYPTION, Purpose::DECRYPTION] {
                        let label = format!(
                            "protocol version {protocol_version}, bound to the document type: {to_document_type}, {purpose:?}"
                        );
                        let platform = new_platform(platform_version);
                        let id = store_contract(
                            &platform,
                            ANY_NUMBER.filter(|_| !to_document_type),
                            ANY_NUMBER.filter(|_| to_document_type),
                            platform_version,
                        );
                        let bounds = if to_document_type {
                            bound_to_document_type(id)
                        } else {
                            ContractBounds::SingleContract { id }
                        };
                        let mut owner = owner(&platform, platform_version);
                        let transition = update_adding_a_bound_key(
                            &mut owner,
                            1,
                            BOUND_KEY_ID,
                            purpose,
                            bounds,
                            platform_version,
                        )
                        .await;

                        let errors = first_check(&platform, &transition, &label, platform_version);
                        assert!(errors.is_empty(), "{label}: check tx gave {errors:?}");
                        let result = process_block(&platform, &transition, platform_version);
                        assert!(
                            matches!(
                                result,
                                StateTransitionExecutionResult::SuccessfulExecution { .. }
                            ),
                            "{label}: a block gave {result:?}"
                        );
                    }
                }
            }
        }

        /// A document type may let an identity hold one key bound to it for a purpose. A block
        /// refuses a second one, and check tx gives that refusal as well, as it runs the whole
        /// validation of the bounds: before, it admitted the update and the block charged for
        /// refusing it.
        #[tokio::test]
        async fn should_refuse_an_identity_update_adding_a_second_key_where_the_bounds_allow_one() {
            for protocol_version in
                FIRST_PROTOCOL_VERSION..=PlatformVersion::latest().protocol_version
            {
                let platform_version =
                    PlatformVersion::get(protocol_version).expect("expected a platform version");
                let label = format!("protocol version {protocol_version}");
                let platform = new_platform(platform_version);
                let contract_id = store_contract(
                    &platform,
                    None,
                    Some(StorageKeyRequirements::Unique),
                    platform_version,
                );
                let mut owner = owner(&platform, platform_version);

                let first = update_adding_a_bound_key(
                    &mut owner,
                    1,
                    BOUND_KEY_ID,
                    Purpose::ENCRYPTION,
                    bound_to_document_type(contract_id),
                    platform_version,
                )
                .await;
                let errors = first_check(&platform, &first, &label, platform_version);
                assert!(errors.is_empty(), "{label}: check tx gave {errors:?}");
                let result = process_block_committing(&platform, &first, true, platform_version);
                assert!(
                    matches!(
                        result,
                        StateTransitionExecutionResult::SuccessfulExecution { .. }
                    ),
                    "{label}: a block gave {result:?}"
                );

                let second = update_adding_a_bound_key(
                    &mut owner,
                    2,
                    BOUND_KEY_ID + 1,
                    Purpose::ENCRYPTION,
                    bound_to_document_type(contract_id),
                    platform_version,
                )
                .await;
                let is_expected = |error: &ConsensusError| {
                    matches!(
                        error,
                        ConsensusError::StateError(
                            StateError::IdentityPublicKeyAlreadyExistsForUniqueContractBoundsError(e)
                        ) if e.identity_id() == owner.id
                            && e.contract_id() == contract_id
                            && e.new_key_id() == BOUND_KEY_ID + 1
                            && e.old_key_id() == BOUND_KEY_ID
                    )
                };
                let errors = first_check(&platform, &second, &label, platform_version);
                assert!(
                    matches!(errors.as_slice(), [error] if is_expected(error)),
                    "{label}: check tx gave {errors:?}"
                );
                let result = process_block(&platform, &second, platform_version);
                assert!(
                    matches!(
                        &result,
                        StateTransitionExecutionResult::PaidConsensusError { error, .. }
                            if is_expected(error)
                    ),
                    "{label}: a block gave {result:?}"
                );
            }
        }

        /// A transition in the split form, which exists from protocol version 16, takes its own
        /// path through check tx. That path judges the bounds as well: it refuses a key bound
        /// to a document type that asks for none, and admits one the document type asks for.
        #[tokio::test]
        async fn should_judge_the_contract_bounds_of_a_key_a_split_form_identity_update_adds() {
            let platform_version = PlatformVersion::latest();
            for document_type_asks in [false, true] {
                let label = format!("the document type asks for bound keys: {document_type_asks}");
                let platform = new_platform(platform_version);
                let contract_id = store_contract(
                    &platform,
                    ANY_NUMBER,
                    ANY_NUMBER.filter(|_| document_type_asks),
                    platform_version,
                );
                let mut owner = owner(&platform, platform_version);
                let raw = split_update_adding_a_bound_key(
                    &mut owner,
                    1,
                    BOUND_KEY_ID,
                    Purpose::ENCRYPTION,
                    bound_to_document_type(contract_id),
                    platform_version,
                )
                .await;

                let errors = first_check_of(
                    &platform,
                    CheckTxInput::Pair(&raw),
                    &label,
                    platform_version,
                );
                if document_type_asks {
                    assert!(errors.is_empty(), "{label}: check tx gave {errors:?}");
                } else {
                    assert!(
                        matches!(
                            errors.as_slice(),
                            [error] if is_bounds_not_present(error, contract_id)
                        ),
                        "{label}: check tx gave {errors:?}"
                    );
                }
            }
        }

        /// An identity create paid by an asset lock is held to the same check: one of its keys
        /// is bound to a document type that asks for no bound keys.
        #[tokio::test]
        async fn should_refuse_an_identity_create_adding_a_key_with_contract_bounds_a_block_refuses(
        ) {
            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let contract_id = store_contract(&platform, ANY_NUMBER, None, platform_version);

            let mut rng = StdRng::seed_from_u64(7202);
            let mut signer = SimpleSigner::default();
            let mut public_keys = identity_keys(&mut rng, &mut signer, platform_version);
            public_keys.insert(
                BOUND_KEY_ID,
                bound_key(
                    BOUND_KEY_ID,
                    Purpose::ENCRYPTION,
                    bound_to_document_type(contract_id),
                    &mut rng,
                    &mut signer,
                    platform_version,
                ),
            );
            let (_, asset_lock_private_key) = KeyType::ECDSA_SECP256K1
                .random_public_and_private_key_data(&mut rng, platform_version)
                .expect("expected an asset lock key");
            let asset_lock_proof = instant_asset_lock_proof_fixture(
                Some(
                    PrivateKey::from_byte_array(&asset_lock_private_key, Network::Testnet).unwrap(),
                ),
                None,
            );
            let identity: Identity = IdentityV0 {
                id: asset_lock_proof
                    .create_identifier()
                    .expect("expected an identifier"),
                public_keys,
                balance: 0,
                revision: 0,
            }
            .into();
            let transition: StateTransition =
                IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
                    &identity,
                    asset_lock_proof,
                    asset_lock_private_key.as_slice(),
                    &signer,
                    &NativeBlsModule,
                    0,
                    platform_version,
                )
                .await
                .expect("expected a signed identity create");

            let errors = first_check(&platform, &transition, "identity create", platform_version);
            assert!(
                matches!(errors.as_slice(), [error] if is_bounds_not_present(error, contract_id)),
                "check tx gave {errors:?}"
            );
            let result = process_block(&platform, &transition, platform_version);
            assert!(
                matches!(
                    &result,
                    StateTransitionExecutionResult::PaidConsensusError { error, .. }
                        if is_bounds_not_present(error, contract_id)
                ),
                "a block gave {result:?}"
            );
        }

        /// An identity create paid from Platform addresses is held to the same check.
        #[tokio::test]
        async fn should_refuse_an_identity_create_from_addresses_adding_a_key_with_contract_bounds_a_block_refuses(
        ) {
            let platform_version = PlatformVersion::latest();
            let mut platform = new_platform(platform_version);
            let contract_id = store_contract(&platform, ANY_NUMBER, None, platform_version);

            let mut rng = StdRng::seed_from_u64(7203);
            let mut address_signer = TestAddressSigner::new();
            let input_address = address_signer.add_p2pqkh([0x56; 32]);
            setup_address_with_balance(&mut platform, input_address, 0, dash_to_credits!(2.0));

            let mut signer = SimpleSigner::default();
            let mut public_keys = identity_keys(&mut rng, &mut signer, platform_version);
            public_keys.insert(
                BOUND_KEY_ID,
                bound_key(
                    BOUND_KEY_ID,
                    Purpose::ENCRYPTION,
                    bound_to_document_type(contract_id),
                    &mut rng,
                    &mut signer,
                    platform_version,
                ),
            );
            let identity: Identity = IdentityV0 {
                id: Identifier::new([0x34; 32]),
                public_keys,
                balance: 0,
                revision: 0,
            }
            .into();
            let transition = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
                &identity,
                BTreeMap::from([(input_address, (1, dash_to_credits!(1.0)))]),
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                &signer,
                &address_signer,
                0,
                platform_version,
            )
            .await
            .expect("expected a signed identity create from addresses");

            let errors = first_check(
                &platform,
                &transition,
                "identity create from addresses",
                platform_version,
            );
            assert!(
                matches!(errors.as_slice(), [error] if is_bounds_not_present(error, contract_id)),
                "check tx gave {errors:?}"
            );
            let result = process_block(&platform, &transition, platform_version);
            assert!(
                matches!(
                    &result,
                    StateTransitionExecutionResult::PaidConsensusError { error, .. }
                        if is_bounds_not_present(error, contract_id)
                ),
                "a block gave {result:?}"
            );
        }

        /// An identity create paid from the shielded pool is held to the same check, before
        /// its proof takes any of check tx's proof verification capacity.
        #[test]
        fn should_refuse_an_identity_create_from_the_shielded_pool_adding_a_key_with_contract_bounds_a_block_refuses(
        ) {
            const DENOMINATION: u64 = 10_000_000_000;
            const ANCHOR: [u8; 32] = [0x46; 32];

            let platform_version = PlatformVersion::latest();
            let platform = new_platform(platform_version);
            let contract_id = store_contract(&platform, ANY_NUMBER, None, platform_version);
            set_pool_total_balance(&platform, DENOMINATION * 10);
            insert_anchor_into_state(&platform, &ANCHOR);
            insert_dummy_encrypted_notes(
                &platform,
                platform_version
                    .drive_abci
                    .validation_and_processing
                    .event_constants
                    .minimum_pool_notes_for_outgoing
                    .max(1),
            );

            let mut rng = StdRng::seed_from_u64(7204);
            let mut signer = SimpleSigner::default();
            let mut public_keys = identity_keys(&mut rng, &mut signer, platform_version);
            public_keys.insert(
                BOUND_KEY_ID,
                bound_key(
                    BOUND_KEY_ID,
                    Purpose::ENCRYPTION,
                    bound_to_document_type(contract_id),
                    &mut rng,
                    &mut signer,
                    platform_version,
                ),
            );
            let actions: Vec<SerializedAction> = [0x31, 0x32]
                .into_iter()
                .map(|nullifier_byte| SerializedAction {
                    nullifier: [nullifier_byte; 32],
                    rk: [0x22; 32],
                    cmx: [0x33; 32],
                    encrypted_note: vec![0x44; 216],
                    cv_net: [0x55; 32],
                    spend_auth_sig: [0x66; 64],
                })
                .collect();
            let identity_id = derive_identity_id_from_actions(&actions);
            let transition: StateTransition = IdentityCreateFromShieldedPoolTransition::V0(
                IdentityCreateFromShieldedPoolTransitionV0 {
                    public_keys: public_keys.into_values().map(Into::into).collect(),
                    denomination: DENOMINATION,
                    actions,
                    anchor: ANCHOR,
                    proof: vec![0u8; 100],
                    binding_signature: [0u8; 64],
                    send_to_address_on_creation_failure: create_p2pqkh_address(0x5d),
                    identity_id,
                },
            )
            .into();

            let _held_permit = platform
                .check_tx_proof_verifier
                .try_acquire(usize::MAX)
                .expect("expected to hold the proof verification capacity");
            let errors = first_check(
                &platform,
                &transition,
                "identity create from the shielded pool",
                platform_version,
            );
            assert!(
                matches!(errors.as_slice(), [error] if is_bounds_not_present(error, contract_id)),
                "check tx gave {errors:?}"
            );
        }
    }
}
