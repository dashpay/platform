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

impl Drive {
    /// Whether [`Self::verify_state_transition_prior_state_with_proof`] reads the state before
    /// this state transition, decided from the transition alone.
    ///
    /// The state before a block is proved and read from protocol version 16 on: at an earlier
    /// version the answer is `false` for every kind. Generation 0 reads the kinds whose proof
    /// is a small, fixed set of keys: credit transfers, top-ups and credit withdrawals of an
    /// identity, whose keys exist before and after the transition alike, and a batch of one
    /// document or token item, whose keys follow from the item and its contract.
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
    /// Whether the state before the transition is read, `false` at a version that selects no
    /// generation, or an error for a generation this build does not know.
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
            // Before the protocol version that introduces it, no state before a block is
            // proved or read
            None => Ok(false),
            Some(0) => Ok(Self::state_transition_prior_state_is_readable_v0(
                state_transition,
            )),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "state_transition_prior_state_is_readable".to_string(),
                known_versions: vec![0],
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
    /// - `block_info`: the block that executed the transition. It is read for a batch, to
    ///   compare an entry of a document type that stores no documents with what a create
    ///   would write.
    /// - `proof`: the GroveDB proof.
    /// - `known_contracts_provider_fn`: the contracts the caller trusts, by identifier. The
    ///   keys of a batch are built from them.
    /// - `query_platform_version`: the version of the node that made the proof, at the block
    ///   the proof is of. It says whether that node proves the state before a block at all,
    ///   and selects the layout of a batch's keys. The caller authenticates it together with
    ///   the root.
    /// - `platform_version`: the caller's version, which selects the generation.
    ///
    /// # Returns
    ///
    /// `None` when the state before this state transition is not read: for a kind
    /// [`Self::state_transition_prior_state_is_readable`] refuses, without reading the proof,
    /// for a producer at a version that proves no state before a block, and for a batch the
    /// prover refuses to prove or whose keys cannot be listed. Otherwise the root hash of the
    /// proof and the state it holds, as the affected state: `VerifiedBalanceTransfer` for a credit transfer,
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
            None => Ok(None),
            Some(0) => Self::verify_state_transition_prior_state_with_proof_v0(
                state_transition,
                block_info,
                proof,
                known_contracts_provider_fn,
                query_platform_version,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_state_transition_prior_state_with_proof".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}
