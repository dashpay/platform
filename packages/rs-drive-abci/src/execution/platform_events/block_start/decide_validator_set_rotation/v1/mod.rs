use crate::error::Error;
use crate::execution::types::validator_set_rotation::ValidatorSetRotation;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::dashcore::QuorumHash;
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::BlockSchedule;
use drive::grovedb::Transaction;

impl<C> Platform<C> {
    /// Reads from the schedule whether a new term starts with the next block. The schedule is that
    /// of the block below, whose first entry is for that block itself. The first block of the
    /// version finds none, and its quorum goes on.
    pub(super) fn decide_validator_set_rotation_v1(
        &self,
        block_platform_state: &mut PlatformState,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ValidatorSetRotation, Error> {
        let schedule = self
            .drive
            .fetch_block_schedule(Some(transaction), platform_version)?;
        let Some(BlockSchedule::V0(schedule)) = schedule else {
            return Ok(ValidatorSetRotation::NotDue);
        };
        let [_, this, next, _] = &schedule.rules;
        if this.term == next.term {
            return Ok(ValidatorSetRotation::NotDue);
        }
        let term = self.validator_term(next.term, transaction, platform_version)?;
        let quorum_hash = QuorumHash::from_byte_array(term.quorum_hash);
        block_platform_state.set_next_validator_set_quorum_hash(Some(quorum_hash));
        Ok(ValidatorSetRotation::To(quorum_hash))
    }
}
