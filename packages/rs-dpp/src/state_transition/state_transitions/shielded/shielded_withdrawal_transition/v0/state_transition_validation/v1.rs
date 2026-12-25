use crate::shielded::compute_shielded_withdrawal_fee;
use crate::state_transition::shielded_withdrawal_transition::v0::ShieldedWithdrawalTransitionV0;
use crate::validation::SimpleConsensusValidationResult;
use crate::withdrawal::{
    max_withdrawal_amount_with_core_fee_or_unsupported, min_withdrawal_amount_with_core_fee,
    validate_core_fee_per_byte_cap, validate_withdrawal_reserved_amount_range,
};
use platform_version::version::PlatformVersion;

impl ShieldedWithdrawalTransitionV0 {
    /// Stateless rules from protocol version 14: the v0 rules plus a cap on `core_fee_per_byte`
    /// and a range check on the amount reserved for Core, which must leave
    /// `min_withdrawal_amount` above the Core fee. From v14 the Core fee is carved out of the
    /// withdrawn amount instead of being drawn from the Core credit pool on top of it.
    pub(super) fn validate_structure_v1(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let result = self.validate_structure_v0(platform_version);
        if !result.is_valid() {
            return result;
        }

        let result = validate_core_fee_per_byte_cap(self.core_fee_per_byte, platform_version);
        if !result.is_valid() {
            return result;
        }

        // The withdrawal document carries the unshielding amount net of the Platform fee. An
        // unshielding amount that does not even cover that fee is left to the shielded state
        // validation, which reports it as an insufficient fee rather than a short withdrawal.
        // The same state validation recomputes this fee and surfaces any error in computing
        // it, so a computation failure here also defers to it.
        let Ok(platform_fee) =
            compute_shielded_withdrawal_fee(self.actions.len(), platform_version)
        else {
            return SimpleConsensusValidationResult::new();
        };
        let Some(reserved_amount) = self.unshielding_amount.checked_sub(platform_fee) else {
            return SimpleConsensusValidationResult::new();
        };

        let minimum_reserved_amount =
            min_withdrawal_amount_with_core_fee(self.core_fee_per_byte, platform_version);
        // In-place change to a shipped generation, inert: the maximum is read through
        // `max_withdrawal_amount_with_core_fee`, whose gate is `None` at every protocol version
        // up to 15, where it returns `system_limits.max_withdrawal_amount` whatever the rate,
        // the number this check compared against and reported before.
        let max_withdrawal_amount = match max_withdrawal_amount_with_core_fee_or_unsupported(
            self.core_fee_per_byte,
            platform_version,
        ) {
            Ok(max_withdrawal_amount) => max_withdrawal_amount,
            Err(error) => return SimpleConsensusValidationResult::new_with_error(error),
        };

        // In-place change to a shipped generation, inert: the two inline range checks moved
        // unchanged into `validate_withdrawal_reserved_amount_range`, which the shielded
        // withdrawal preflight shares. It tests the same comparisons in the same order (below the
        // minimum first, then above the maximum) and returns the same errors built from the same
        // reserved amount, minimum and maximum: `WithdrawalBelowMinAmountError` and
        // `InvalidIdentityCreditWithdrawalTransitionAmountError`, as `BasicError`s. This
        // generation is `validate_withdrawal_structure` 1, which protocol versions 14 and 15
        // select.
        validate_withdrawal_reserved_amount_range(
            reserved_amount,
            minimum_reserved_amount,
            max_withdrawal_amount,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::identity::core_script::CoreScript;
    use crate::shielded::SerializedAction;
    use crate::state_transition::StateTransitionStructureValidation;
    use crate::withdrawal::{core_fee_in_credits, Pooling};
    use assert_matches::assert_matches;

    fn transition(
        unshielding_amount: u64,
        core_fee_per_byte: u32,
    ) -> ShieldedWithdrawalTransitionV0 {
        ShieldedWithdrawalTransitionV0 {
            actions: vec![SerializedAction {
                nullifier: [1; 32],
                rk: [2; 32],
                cmx: [3; 32],
                encrypted_note: vec![4; 216],
                cv_net: [5; 32],
                spend_auth_sig: [6; 64],
            }],
            unshielding_amount,
            anchor: [7; 32],
            proof: vec![8; 100],
            binding_signature: [9; 64],
            core_fee_per_byte,
            pooling: Pooling::Never,
            output_script: CoreScript::new_p2pkh([11; 20]),
        }
    }

    #[test]
    fn should_enforce_core_fee_limit_and_output_floor() {
        let platform_version = PlatformVersion::get(15).unwrap();
        let platform_fee =
            compute_shielded_withdrawal_fee(1, platform_version).expect("platform fee");
        let minimum_reserved_amount = platform_version.system_limits.min_withdrawal_amount
            + core_fee_in_credits(6_765).expect("Core fee");

        assert_matches!(
            transition(platform_fee + minimum_reserved_amount, 10_946)
                .validate_structure(platform_version)
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::InvalidCreditWithdrawalTransitionCoreFeeError(_)
            )]
        );
        assert_matches!(
            transition(platform_fee + minimum_reserved_amount - 1, 6_765)
                .validate_structure(platform_version)
                .errors
                .as_slice(),
            [ConsensusError::BasicError(
                BasicError::WithdrawalBelowMinAmountError(_)
            )]
        );
        assert!(transition(platform_fee + minimum_reserved_amount, 6_765)
            .validate_structure(platform_version)
            .is_valid());
    }

    #[test]
    fn should_leave_an_unshielding_amount_below_the_platform_fee_to_state_validation() {
        let platform_version = PlatformVersion::latest();
        let platform_fee =
            compute_shielded_withdrawal_fee(1, platform_version).expect("platform fee");

        assert!(transition(platform_fee - 1, 1)
            .validate_structure(platform_version)
            .is_valid());
    }

    #[test]
    fn should_keep_the_v0_rules() {
        let platform_version = PlatformVersion::latest();
        let mut zero_anchor = transition(2_000_000_000, 1);
        zero_anchor.anchor = [0; 32];

        assert!(!zero_anchor.validate_structure(platform_version).is_valid());
    }

    /// The shielded fee gate checks the net amount once archive pricing applies.
    #[test]
    fn should_defer_the_withdrawal_maximum_from_protocol_version_16() {
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        let latest = PlatformVersion::latest();

        for core_fee_per_byte in [1, 6_765] {
            let core_fee = core_fee_in_credits(core_fee_per_byte).expect("Core fee");
            for (platform_version, largest) in [
                (
                    latest,
                    latest.system_limits.max_withdrawal_amount + core_fee,
                ),
                (version_15, version_15.system_limits.max_withdrawal_amount),
            ] {
                let platform_fee =
                    compute_shielded_withdrawal_fee(1, platform_version).expect("platform fee");
                assert!(transition(platform_fee + largest, core_fee_per_byte)
                    .validate_structure(platform_version)
                    .is_valid());
                if platform_version.protocol_version >= 16 {
                    assert!(transition(platform_fee + largest + 1, core_fee_per_byte)
                        .validate_structure(platform_version)
                        .is_valid());
                    continue;
                }
                assert_matches!(
                    transition(platform_fee + largest + 1, core_fee_per_byte)
                        .validate_structure(platform_version)
                        .errors
                        .as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(error)
                    )] if error.max_amount() == largest
                );
            }
        }
    }
}
