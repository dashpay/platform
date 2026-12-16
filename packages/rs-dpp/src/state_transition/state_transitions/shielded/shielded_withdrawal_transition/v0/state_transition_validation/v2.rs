use crate::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use crate::validation::SimpleConsensusValidationResult;
use crate::withdrawal::validate_core_fee_per_byte_cap;
use platform_version::version::PlatformVersion;

impl ShieldedWithdrawalTransitionV0 {
    pub(super) fn validate_structure_v2(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        if platform_version.dpp.methods.archive_fee.is_none() {
            return self.validate_structure_v1(platform_version);
        }
        // Only the minimum-fee gate has the wire lengths needed to subtract the
        // full Platform fee before testing both bounds on the Core reserve.
        let result = self.validate_structure_v0(platform_version);
        if !result.is_valid() {
            return result;
        }
        validate_core_fee_per_byte_cap(self.core_fee_per_byte, platform_version)
    }
}
