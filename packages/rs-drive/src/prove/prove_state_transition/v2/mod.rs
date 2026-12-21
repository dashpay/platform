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
    /// then follows from the transition, whatever the identity has grown to. Every other
    /// transition proves as in version 1.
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
            platform_version,
        )
    }
}
