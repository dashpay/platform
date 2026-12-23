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
    /// names keys that can be listed: credit transfers, top-ups and credit withdrawals of an
    /// identity, a batch of document and token items, and every other kind, read as
    /// entries.
    ///
    /// A batch is read with one item, or with several in the newer wire form. Whether a
    /// batch of several items was proved at all follows from the version of the node that
    /// made the proof, which this does not know: where that node's merged prover
    /// (`prove_batch_state_transition`) does not take the batch, the reader answers `None`.
    ///
    /// The kinds that create, update or top up an identity are read from a producer whose
    /// proof names the keys the transition names (generation 2 of `prove_state_transition`,
    /// from protocol version 16). An older producer proves every key the identity holds, a
    /// range, and the reader answers `None` for its proof.
    ///
    /// For a kind whose keys follow from a contract the transition only names, the answer is
    /// of the kind, not of the transition at hand: a batch or a moderation whose keys turn
    /// out not to be listable is still read as `None` by the reader.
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
    /// For a batch the state read is the one the block before left for each item's keys.
    /// Items of one batch that name the same key are each given that one state, so the pair
    /// shows what the block changed and not what one item left for the next.
    ///
    /// # Parameters
    ///
    /// - `state_transition`: the state transition the proof was made for.
    /// - `block_info`: the block that executed the transition. It is read for a batch, to
    ///   compare an entry of a document type that stores no documents with what a create
    ///   would write.
    /// - `proof`: the GroveDB proof.
    /// - `known_contracts_provider_fn`: the contracts the caller trusts, by identifier. The
    ///   keys of a batch, a moderation and a fee claim are built from them.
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
    /// for a producer at a version that proves no state before a block or no batch of several
    /// items, and for a transition
    /// the prover refuses to prove or whose keys cannot be listed. Otherwise the root hash of
    /// the proof and the state it holds, as the affected state: `VerifiedBalanceTransfer` for
    /// a credit transfer, `VerifiedPartialIdentity` for a top-up or a credit withdrawal, with
    /// `None` for a balance that does not exist, `VerifiedBatchFinalState` for a batch, and
    /// `VerifiedStateEntries` for the kinds read as entries. In the last two each key is a value
    /// or absent, and the credit balance of the transition's owner is reported beside them
    /// when the proof carries it.
    ///
    /// # Errors
    ///
    /// A proof that does not verify for the transition's keys, a contract the transition's
    /// keys follow from that the caller does not know, or a generation this build does not know, of this method in the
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
