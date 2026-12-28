use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::state_transitions::shielded_common::{
    read_pool_total_balance, validate_anchor_exists, validate_minimum_pool_notes,
    validate_nullifiers,
};
use dpp::consensus::basic::document::InvalidDocumentTypeError;
use dpp::consensus::state::data_contract::data_contract_not_found_error::DataContractNotFoundError;
use dpp::consensus::state::document::document_type_not_private_error::DocumentTypeNotPrivateError;
use dpp::consensus::state::document::private_document_bucket_not_found_error::PrivateDocumentBucketNotFoundError;
use dpp::consensus::state::document::private_document_entry_size_mismatch_error::PrivateDocumentEntrySizeMismatchError;
use dpp::consensus::state::shielded::invalid_shielded_proof_error::InvalidShieldedProofError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::fee::Credits;
use dpp::prelude::ConsensusValidationResult;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::{
    PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0, PrivateDocumentEntriesTargetRef,
};
use dpp::state_transition::private_document_create_from_shielded_pool_transition::PrivateDocumentCreateFromShieldedPoolTransition;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::shielded::private_document_create_from_shielded_pool::v0::PrivateDocumentEntriesActionTarget;
use drive::state_transition_action::shielded::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPoolTransitionAction;
use drive::state_transition_action::StateTransitionAction;

pub(in crate::execution::validation::state_transition::state_transitions::private_document_create_from_shielded_pool) trait PrivateDocumentCreateFromShieldedPoolStateTransitionTransformIntoActionValidationV0
{
    fn transform_into_action_v0(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error>;
}

impl PrivateDocumentCreateFromShieldedPoolStateTransitionTransformIntoActionValidationV0
    for PrivateDocumentCreateFromShieldedPoolTransition
{
    /// The Orchard proof and the exact fee have already been checked by the processor. Every
    /// failure here is refused without a fee, as every check runs before execution. The pool
    /// checks come first, as `ShieldedTransfer`'s (the pool notes floor, the anchor, unspent
    /// nullifiers, the pool balance), so junk with a made-up anchor costs no contract read.
    /// Then each target, in the transition's order (`checked_target`): the contract and the
    /// type must exist, the type must be private, the entries must take its `entrySize`, the
    /// bucket must be one the type has (version 0 names none and appends to bucket 0, which
    /// every private type has), and its store must be there to take them, so no append in
    /// execution can fail. Both versions take the same checks; the bucket check is the only
    /// one version 0 can never fail, so a version 0 transition is judged as before buckets
    /// existed.
    ///
    /// A transition of version 0 has one target, so for it the checks and their order are what
    /// they were before a transition could name several: protocol version 15 selects this
    /// generation and admits version 0 only (`active_version_range` starts version 1 at 16).
    ///
    /// Generation 1 runs the same pool checks and the same checks of each target
    /// (`checked_pool_balance`, `checked_target`), and adds one of its own to each target.
    fn transform_into_action_v0(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
        let current_total_balance =
            match checked_pool_balance(self, drive, transaction, platform_version)? {
                Ok(current_total_balance) => current_total_balance,
                Err(refusal) => return Ok(refusal),
            };

        let mut targets = Vec::new();
        for target in self.targets() {
            match checked_target(drive, &target, &targets, transaction, platform_version)? {
                Ok(target) => targets.push(target),
                Err(refusal) => return Ok(ConsensusValidationResult::new_with_error(refusal)),
            }
        }

        Ok(action_appending_to(self, targets, current_total_balance))
    }
}

/// The pool checks of a private document create, the same in every generation: the pool notes
/// floor, the anchor, unspent nullifiers, and a pool balance that covers the fee. Gives the
/// pool's balance, or the refusal of the transition.
pub(in crate::execution::validation::state_transition::state_transitions::private_document_create_from_shielded_pool) fn checked_pool_balance(
    transition: &PrivateDocumentCreateFromShieldedPoolTransition,
    drive: &Drive,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Result<Credits, ConsensusValidationResult<StateTransitionAction>>, Error> {
    let value_balance = transition.value_balance();
    let anchor = transition.anchor();

    let nullifiers: Vec<[u8; 32]> = transition.actions().iter().map(|a| a.nullifier).collect();

    let mut drive_operations = vec![];
    let current_total_balance =
        read_pool_total_balance(drive, transaction, &mut drive_operations, platform_version)?;

    if let Some(consensus_error) =
        validate_minimum_pool_notes(drive, transaction, &mut drive_operations, platform_version)?
    {
        return Ok(Err(consensus_error));
    }

    if let Some(consensus_error) = validate_anchor_exists(
        drive,
        &anchor,
        transaction,
        &mut drive_operations,
        platform_version,
    )? {
        return Ok(Err(consensus_error));
    }

    if let Some(consensus_error) = validate_nullifiers(
        drive,
        &nullifiers,
        transaction,
        &mut drive_operations,
        platform_version,
    )? {
        return Ok(Err(consensus_error));
    }

    if current_total_balance < value_balance {
        return Ok(Err(ConsensusValidationResult::new_with_error(
            StateError::InvalidShieldedProofError(InvalidShieldedProofError::new(format!(
                "shielded pool has insufficient balance: pool has {} but the private \
                 document create's fee is {}",
                current_total_balance, value_balance
            )))
            .into(),
        )));
    }

    Ok(Ok(current_total_balance))
}

/// The action appending `transition`'s entries to `targets`, each checked against state, from
/// a pool holding `current_total_balance`.
///
/// The minimum fee validation held the value balance to the fee for these entries, each
/// target's at its first entry's size, which is its type's `entrySize`, so the whole value
/// balance is the fee.
pub(in crate::execution::validation::state_transition::state_transitions::private_document_create_from_shielded_pool) fn action_appending_to(
    transition: &PrivateDocumentCreateFromShieldedPoolTransition,
    targets: Vec<PrivateDocumentEntriesActionTarget>,
    current_total_balance: Credits,
) -> ConsensusValidationResult<StateTransitionAction> {
    PrivateDocumentCreateFromShieldedPoolTransitionAction::try_from_transition(
        transition,
        targets,
        current_total_balance,
        transition.value_balance(),
    )
    .map(|action| action.into())
}

/// One target of a private document create checked against state, as the action takes it, or
/// the consensus error that refuses the transition: the contract and the type must exist, the
/// type must be private, the entries must take its `entrySize`, and the bucket must be one the
/// type has. Its store must be there to take them: one missing is corrupted state, an error of
/// the node and no refusal. These are the checks every generation makes of a target; one that
/// adds a check makes it on what this gives, in its own module.
///
/// `checked` are the transition's targets before this one: a contract one of them names is
/// taken from it, not read and decoded again.
pub(in crate::execution::validation::state_transition::state_transitions::private_document_create_from_shielded_pool) fn checked_target(
    drive: &Drive,
    target: &PrivateDocumentEntriesTargetRef<'_>,
    checked: &[PrivateDocumentEntriesActionTarget],
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Result<PrivateDocumentEntriesActionTarget, ConsensusError>, Error> {
    let data_contract_id = target.data_contract_id;
    let document_type_name = target.document_type_name;
    let bucket = target.bucket;

    let already_read = checked
        .iter()
        .find(|target| target.data_contract.contract.id() == data_contract_id)
        .map(|target| target.data_contract.clone());
    let contract_fetch_info = match already_read {
        Some(contract_fetch_info) => Some(contract_fetch_info),
        None => drive.get_contract_with_fetch_info(
            data_contract_id.to_buffer(),
            false,
            transaction,
            platform_version,
        )?,
    };
    let Some(contract_fetch_info) = contract_fetch_info else {
        return Ok(Err(DataContractNotFoundError::new(data_contract_id).into()));
    };
    let Ok(document_type) = contract_fetch_info
        .contract
        .document_type_for_name(document_type_name)
    else {
        return Ok(Err(InvalidDocumentTypeError::new(
            document_type_name.to_string(),
            data_contract_id,
        )
        .into()));
    };
    let Some(private_document) = document_type.private_document() else {
        return Ok(Err(DocumentTypeNotPrivateError::new(
            data_contract_id,
            document_type_name.to_string(),
        )
        .into()));
    };
    let entry_size = private_document.entry_size();
    // Basic structure holds every entry of a target to its first one's size, and to a u32.
    let size = target
        .entries
        .first()
        .map(|entry| entry.len().min(u32::MAX as usize) as u32)
        .unwrap_or(0);
    if size != entry_size {
        return Ok(Err(PrivateDocumentEntrySizeMismatchError::new(
            data_contract_id,
            document_type_name.to_string(),
            entry_size,
            size,
        )
        .into()));
    }

    if !private_document.has_bucket(bucket) {
        return Ok(Err(PrivateDocumentBucketNotFoundError::new(
            data_contract_id,
            document_type_name.to_string(),
            private_document.buckets(),
            bucket,
        )
        .into()));
    }

    // Every path that registers a private type creates the store of each of its buckets;
    // one missing, or of another entry size, is corrupted state, which no transition is
    // executed against.
    let Some(store_chunk_power) = drive.private_document_store_chunk_power_taking_entries(
        &data_contract_id.to_buffer(),
        document_type_name,
        entry_size,
        bucket,
        transaction,
        platform_version,
    )?
    else {
        return Err(Error::Execution(ExecutionError::CorruptedDriveResponse(
            format!(
                "bucket {} of the private document type \"{}\" of contract {} has no store \
                 taking entries of {} bytes",
                bucket, document_type_name, data_contract_id, entry_size
            ),
        )));
    };

    Ok(Ok(PrivateDocumentEntriesActionTarget {
        data_contract: contract_fetch_info,
        document_type_name: document_type_name.to_string(),
        bucket,
        entries: target.entries.iter().map(|entry| entry.to_vec()).collect(),
        store_chunk_power,
    }))
}
