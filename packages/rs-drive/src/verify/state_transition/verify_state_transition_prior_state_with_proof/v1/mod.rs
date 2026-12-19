use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::ContractLookupFn;
use crate::util::common::batch_proof::items_query;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::block::block_info::BlockInfo;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::version::PlatformVersion;
use grovedb::Error as GroveError;
use grovedb_query::error::Error as QueryError;

#[cfg(all(test, feature = "full"))]
mod tests;

impl Drive {
    /// The kinds of generation 0, and a batch of one document or token item.
    ///
    /// A batch of several items is not read yet: a wait answers one with no state before its
    /// block, so a node that proved it would prove for nobody.
    pub(super) fn state_transition_prior_state_is_readable_v1(
        state_transition: &StateTransition,
    ) -> bool {
        matches!(state_transition, StateTransition::Batch(batch) if batch.transitions_len() == 1)
            || Self::state_transition_prior_state_is_readable_v0(state_transition)
    }

    pub(super) fn verify_state_transition_prior_state_with_proof_v1(
        state_transition: &StateTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        let StateTransition::Batch(batch) = state_transition else {
            // The three kinds generation 0 reads, as it reads them
            return Self::verify_credit_move_prior_state_with_proof(
                state_transition,
                proof,
                platform_version,
            );
        };
        Self::verify_batch_prior_state_with_proof_v1(
            batch,
            block_info,
            proof,
            known_contracts_provider_fn,
            query_platform_version,
            platform_version,
        )
    }

    /// Reads the state of the keys the one item of a batch names, and of the batch's owner's
    /// credit balance, from a proof made before the batch executed.
    ///
    /// The keys are the ones the proof of the executed batch is of: the query of the item,
    /// built from the item and its contract, merged with the owner's balance. Each is read as
    /// a value or as absent, and the proof may hold no other key.
    fn verify_batch_prior_state_with_proof_v1(
        batch: &BatchTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        // A producer whose own tables do not read the state before a batch does not prove it
        // either, and one that proves no owner's balance beside a batch proves another query
        if !Self::producer_proves_the_state_before_a_batch(query_platform_version)?
            || !Self::proof_carries_owner_balance(query_platform_version)?
        {
            return Ok(None);
        }
        Self::proof_document_history_layout(query_platform_version)?;

        let items: Vec<BatchedTransitionRef> = batch.transitions_iter().collect();
        if items.len() != 1 {
            return Ok(None);
        }
        let max_proof_bytes = query_platform_version.system_limits.max_batch_proof_bytes as usize;
        if proof.len() > max_proof_bytes {
            return Err(Error::Proof(ProofError::IncorrectProof(format!(
                "the proof of the state before a batch is {} bytes, more than the {} a batch's \
                 proof may be",
                proof.len(),
                max_proof_bytes
            ))));
        }
        // The item's own query and the owner's balance: what generation 1 of
        // `prove_state_transition` proves for a batch of one item
        let plan = items_query(
            batch.owner_id(),
            &items,
            known_contracts_provider_fn,
            query_platform_version,
        );
        let plan = match plan {
            Ok(plan) => plan,
            // A batch the prover refuses to prove, as a replace on a document type that stores
            // no documents: no node made a proof of it, and nothing of this one is read
            Err(Error::Proof(ProofError::InvalidTransition(_))) => return Ok(None),
            // Keys that cannot be listed, or more of them than a proof may name: the state
            // before them is not read
            Err(Error::GroveDB(error))
                if matches!(
                    error.as_ref(),
                    GroveError::QueryError(
                        QueryError::NotSupported(_) | QueryError::RequestAmountExceeded(_)
                    )
                ) =>
            {
                return Ok(None)
            }
            // Anything else is the caller's to act on: a contract it does not know, or a
            // generation of the producer's that this build does not know
            Err(error) => return Err(error),
        };
        require_supported_grovedb_proof_envelope(proof, "prior state proof")?;

        let (root_hash, state, owner_balance) = Self::read_batch_items(
            batch.owner_id(),
            &items,
            plan,
            block_info,
            proof,
            query_platform_version,
            platform_version,
        )?;
        Ok(Some((
            root_hash,
            // An owner created in the batch's own block has no balance before it
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedBatchFinalState(state),
            )
            .with_owner_balance(owner_balance),
        )))
    }

    /// Whether a producer at `query_platform_version` proves the state before a batch: its own
    /// generation of this reader says which kinds a node proves before their block. A
    /// generation this build does not know is refused, as an unknown layout of the
    /// producer's is.
    fn producer_proves_the_state_before_a_batch(
        query_platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match query_platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_prior_state_with_proof
        {
            0 => Ok(false),
            1 => Ok(true),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_prior_state_with_proof".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
