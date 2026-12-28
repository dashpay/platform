//! The state before a batch of document and token items.
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::ContractLookupFn;
use crate::util::common::batch_proof::{check_wire_bounds, items_query, merged_batch};
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::block::block_info::BlockInfo;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dpp::state_transition::StateTransitionOwned;
use dpp::version::PlatformVersion;
use grovedb::Error as GroveError;
use grovedb_query::error::Error as QueryError;

impl Drive {
    /// Reads the state of the keys the items of a batch name, and of the batch's owner's
    /// credit balance, from a proof made before the batch executed.
    ///
    /// The keys are the ones the proof of the executed batch is of: the query of each item,
    /// built from the item and its contract, merged with the owner's balance. Each is read as
    /// a value or as absent, and the proof may hold no other key.
    ///
    /// The state read is the one the block before the batch's left. Items of one batch that
    /// name the same key are each given that one state: nothing here shows what an earlier
    /// item of the batch left for a later one.
    ///
    /// `None` when the producer makes no proof of the batch: a batch of several items at a
    /// version that proves none, or in a form or of a content its prover refuses.
    pub(super) fn verify_batch_prior_state_with_proof_v0(
        batch: &BatchTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        // A producer that proves no owner's balance beside a batch proves another query
        if !Self::proof_carries_owner_balance(query_platform_version)? {
            return Ok(None);
        }
        Self::proof_document_history_layout(query_platform_version)?;

        // Several items are proved by the producer's merged prover, where its version has one
        // and takes this many items. Every other batch is proved as its one item, so a batch
        // of several items the merged prover does not take is proved by no node
        let merged = merged_batch(batch, query_platform_version)?;
        if merged.is_none() && batch.transitions_len() != 1 {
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
        // What the merged prover refuses before it looks a contract up, asked as the prover
        // asks it: an item that must stand alone, a second shielded bundle, or more keys than
        // a proof may name. No node made a proof of such a batch
        if let Some(merged) = merged {
            if check_wire_bounds(merged, 0, query_platform_version).is_err() {
                return Ok(None);
            }
        }
        let items: Vec<BatchedTransitionRef> = batch.transitions_iter().collect();
        // Each item's own query and the owner's balance: what the merged prover proves for
        // several items, and what `prove_state_transition` proves for a batch of one item from
        // its generation 1 on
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
}
