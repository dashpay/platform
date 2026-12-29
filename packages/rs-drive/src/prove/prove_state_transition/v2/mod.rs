use crate::drive::Drive;
use crate::error::Error;
use crate::prove::prove_state_transition::ProofCreationResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Version 2: the proof of a state transition that creates, updates or tops up an
    /// identity names the keys the transition names, with the identity's balance and revision
    /// where the transition changes them, in place of every key the identity holds. Its size
    /// then follows from the transition, whatever the identity has grown to.
    ///
    /// The proof of a claim of a contract's owner fee pot is of one set of keys, whatever the
    /// contract declares: the claimant's balance, the pot, its last claim, what the holders
    /// of the contract's fee shares were paid out and the claimant's holding, each proved
    /// absent where it does not exist (`Drive::contract_owner_pot_claim_queries`). An update
    /// may add fee shares to a contract in the block that pays its owner pot out, so the keys
    /// must not follow from the declaration: the state before that block and the state after
    /// it are read with one query. A claim of the moderators pot proves as in version 1.
    ///
    /// Every other transition proves as in version 1.
    pub(super) fn prove_state_transition_v2(
        &self,
        state_transition: &StateTransition,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ProofCreationResult<Vec<u8>>, Error> {
        self.prove_state_transition_internal(
            state_transition,
            transaction,
            true,
            true,
            true,
            platform_version,
        )
    }
}
