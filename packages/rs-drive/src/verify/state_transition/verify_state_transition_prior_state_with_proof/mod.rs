//! Verifies the state a state transition's keys held before the transition executed.
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::query::ContractLookupFn;
use crate::verify::RootHash;
use dpp::block::block_info::BlockInfo;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

mod v0;
mod v1;

impl Drive {
    /// Whether [`Self::verify_state_transition_prior_state_with_proof`] reads the state before
    /// this state transition, decided from the transition alone.
    ///
    /// Generation 0 reads the kinds whose proof is a small, fixed set of keys that exist
    /// before and after the transition alike: credit transfers, top-ups and credit withdrawals
    /// of an identity. Generation 1 (protocol version 16) also reads a batch of documents or
    /// tokens, whose keys follow from its items and their contracts.
    ///
    /// The answer for a batch is of its kind, not of the batch at hand: a batch whose keys
    /// cannot be listed, as of a document type that keeps history, is still read as `None`
    /// by the reader.
    ///
    /// # Parameters
    ///
    /// - `state_transition`: the state transition.
    /// - `platform_version`: the caller's version, which selects the generation.
    ///
    /// # Returns
    ///
    /// Whether the state before the transition is read, or an error for a generation this build
    /// does not know.
    pub fn state_transition_prior_state_is_readable(
        state_transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_prior_state_with_proof
        {
            0 => Ok(Self::state_transition_prior_state_is_readable_v0(
                state_transition,
            )),
            1 => Ok(Self::state_transition_prior_state_is_readable_v1(
                state_transition,
            )),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "state_transition_prior_state_is_readable".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }

    /// Verifies a proof of a state transition's keys made at a block before the transition
    /// executed, and reads their state there.
    ///
    /// The proof is the one `prove_state_transition` makes for the transition, so the keys are
    /// the same ones the proof of the state after it holds. Unlike
    /// `verify_state_transition_was_executed_with_proof`, nothing is checked against what the
    /// transition leaves, and a key that does not exist yet is read as absent rather than
    /// refused: an identity created in the same block as a transfer to it has no balance
    /// before, and a document has no entry before its create.
    ///
    /// # Parameters
    ///
    /// - `state_transition`: the state transition the proof was made for.
    /// - `block_info`: the block that executed the transition. Generation 1 reads it to
    ///   compare an entry of a document type that stores no documents with what a create
    ///   would write; generation 0 does not read it.
    /// - `proof`: the GroveDB proof.
    /// - `known_contracts_provider_fn`: the contracts the caller trusts, by identifier.
    ///   Generation 1 builds the keys of a batch from them; generation 0 does not read them.
    /// - `query_platform_version`: the version of the node that made the proof, at the block
    ///   the proof is of, which selects the layout it proved. The caller authenticates it
    ///   together with the root. Generation 0 reads keys no version has moved and does not
    ///   read it.
    /// - `platform_version`: the caller's version, which selects the generation.
    ///
    /// # Returns
    ///
    /// `None` when the state before this state transition is not read: for a kind
    /// [`Self::state_transition_prior_state_is_readable`] refuses, without reading the proof,
    /// and in generation 1 for a batch the prover refuses to prove, one whose keys cannot be
    /// listed, or one whose producer does not prove the state before a batch. Otherwise the root hash of the proof and the state it
    /// holds, as the affected state: `VerifiedBalanceTransfer` for a credit transfer,
    /// `VerifiedPartialIdentity` for a top-up or a credit withdrawal, with `None` for a
    /// balance that does not exist, and `VerifiedBatchFinalState` for a batch, each key of
    /// each item as a value or as absent, with the credit balance of the batch's owner when it
    /// has one.
    ///
    /// # Errors
    ///
    /// A proof that does not verify for the transition's keys, a contract of a batch that the
    /// caller does not know, or a generation this build does not know, of this method in the
    /// caller's version or of what the producer's version builds a batch's keys with.
    pub fn verify_state_transition_prior_state_with_proof(
        state_transition: &StateTransition,
        block_info: &BlockInfo,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_state_transition_prior_state_with_proof
        {
            // The shipped generation reads three kinds from the transition and the proof alone
            0 => Self::verify_credit_move_prior_state_with_proof(
                state_transition,
                proof,
                platform_version,
            ),
            1 => Self::verify_state_transition_prior_state_with_proof_v1(
                state_transition,
                block_info,
                proof,
                known_contracts_provider_fn,
                query_platform_version,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_prior_state_with_proof".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }

    /// Generation 0's reading of the three kinds it reads, as every generation returns it: the
    /// affected state, with no owner's balance beside it, since the balances these kinds move
    /// are the state itself.
    fn verify_credit_move_prior_state_with_proof(
        state_transition: &StateTransition,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        Ok(Self::verify_state_transition_prior_state_with_proof_v0(
            state_transition,
            proof,
            platform_version,
        )?
        .map(|(root_hash, state)| {
            (
                root_hash,
                StateTransitionProofOutcome::affected_state(state),
            )
        }))
    }
}
