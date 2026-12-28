//! The schedule that a block stores for those after it, for states that a test makes up.

use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::validator_set::v0::ValidatorSetV0Getters;
use crate::test::helpers::setup::TempPlatform;
use dpp::version::PlatformVersion;
use drive::drive::system::block_schedule::{
    BlockRulesV0, BlockSchedule, BlockScheduleV0, TermMemberV0, ValidatorTermV0, ValidatorTerms,
};

/// Writes what the last block of a state that a test makes up would have settled: that nothing
/// changes. Nothing before protocol version 18.
pub fn store_schedule<C>(
    platform: &TempPlatform<C>,
    platform_state: &PlatformState,
    time_ms: u64,
    platform_version: &PlatformVersion,
) {
    let system = &platform_version.drive.methods.platform_system;
    if system.store_block_schedule.is_none() {
        return;
    }
    let rules = BlockRulesV0 {
        protocol_version: platform_version.protocol_version,
        params_version: platform_version.protocol_version,
        term: 1,
        ordered_from: 0,
    };
    let schedule = BlockScheduleV0 {
        block_times_ms: vec![time_ms],
        rules: std::array::from_fn(|_| rules.clone()),
        term_since_ms: time_ms,
    };
    let quorum = platform_state.current_validator_set().ok();
    let members = quorum.map(|quorum| quorum.members().keys());
    let members = members.into_iter().flatten().map(|member| TermMemberV0 {
        pro_tx_hash: member.to_byte_array(),
        proposes: true,
    });
    let term = ValidatorTermV0 {
        number: 1,
        quorum_hash: platform_state
            .current_validator_set_quorum_hash()
            .to_byte_array(),
        threshold_public_key: quorum
            .map(|quorum| quorum.threshold_public_key().to_bytes().to_vec())
            .unwrap_or_default(),
        members: members.collect(),
    };
    platform
        .drive
        .store_block_schedule(&BlockSchedule::V0(schedule), None, platform_version)
        .expect("expected to store the schedule");
    platform
        .drive
        .store_validator_terms(&ValidatorTerms::V0(vec![term]), None, platform_version)
        .expect("expected to store the validators");
}
