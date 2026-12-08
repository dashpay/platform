use crate::address_funds::{validate_credited_address_types, PlatformAddress};
use crate::consensus::basic::state_transition::ShieldedInvalidValueBalanceError;
use crate::consensus::basic::BasicError;
use crate::shielded::SerializedAction;
use crate::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
use crate::state_transition::state_transitions::shielded::common_validation::{
    validate_actions_count, validate_anchor_not_zero, validate_encrypted_note_sizes,
    validate_proof_not_empty,
};
use crate::state_transition::StateTransitionStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;

impl StateTransitionStructureValidation for ShieldFromAssetLockTransitionV0 {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        validate_shield_from_asset_lock_structure(
            &self.actions,
            self.value_balance,
            &self.proof,
            &self.anchor,
            self.surplus_output.as_ref(),
            platform_version,
        )
    }
}

/// The structure rules of a `ShieldFromAssetLock`, shared by every transition version: the
/// versions differ only in the preimage their bundle is proved against, not in their fields.
///
/// Extracting this body out of the version 0 implementation is output-identical for the two
/// protocol versions that admit a version 0 transition: the six checks keep their order, so the
/// same first failure wins, and each returns the same error with the same message. Those versions
/// admit version 0 alone, and the version that admits version 1 refuses version 0 outright.
///
/// `surplus_output` is the address the asset lock's surplus is paid to, checked last against
/// the address types a transition may credit, so every transition version, and every caller,
/// concrete or through the `ShieldFromAssetLockTransition` dispatcher, applies that rule once.
pub(in crate::state_transition::state_transitions::shielded::shield_from_asset_lock_transition) fn validate_shield_from_asset_lock_structure(
    actions: &[SerializedAction],
    value_balance: u64,
    proof: &[u8],
    anchor: &[u8; 32],
    surplus_output: Option<&PlatformAddress>,
    platform_version: &PlatformVersion,
) -> SimpleConsensusValidationResult {
    // Actions count must be in [1, max]
    let result = validate_actions_count(
        actions,
        platform_version
            .system_limits
            .max_shielded_transition_actions,
    );
    if !result.is_valid() {
        return result;
    }

    // Each action's encrypted_note must be exactly ENCRYPTED_NOTE_SIZE bytes
    let result = validate_encrypted_note_sizes(actions);
    if !result.is_valid() {
        return result;
    }

    // value_balance must be > 0 (credits flowing into pool)
    if value_balance == 0 {
        return SimpleConsensusValidationResult::new_with_error(
            BasicError::ShieldedInvalidValueBalanceError(ShieldedInvalidValueBalanceError::new(
                "shield_from_asset_lock value_balance must be greater than 0".to_string(),
            ))
            .into(),
        );
    }

    // value_balance must fit in i64 (Orchard protocol uses i64 internally)
    if value_balance > i64::MAX as u64 {
        return SimpleConsensusValidationResult::new_with_error(
            BasicError::ShieldedInvalidValueBalanceError(ShieldedInvalidValueBalanceError::new(
                "shield_from_asset_lock value_balance exceeds i64::MAX".to_string(),
            ))
            .into(),
        );
    }

    // Proof must not be empty
    let result = validate_proof_not_empty(proof);
    if !result.is_valid() {
        return result;
    }

    // Anchor must not be all zeros
    let result = validate_anchor_not_zero(anchor);
    if !result.is_valid() {
        return result;
    }

    // The surplus output, of either transition version, may not be a P2PKH or a P2SH address from
    // protocol version 16, types that may no longer receive credits; checked last, so a rule of
    // the bundle is reported first. Added in place: `deprecated_output_address_types` is `None`
    // in the tables of every earlier protocol version, where this refuses nothing and the result
    // is what it was.
    validate_credited_address_types(surplus_output, platform_version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::ConsensusError;
    use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use crate::identity::state_transition::asset_lock_proof::AssetLockProof;
    use assert_matches::assert_matches;
    use dashcore::OutPoint;
    use platform_value::BinaryData;

    fn dummy_action() -> crate::shielded::SerializedAction {
        crate::shielded::SerializedAction {
            nullifier: [1u8; 32],
            rk: [2u8; 32],
            cmx: [3u8; 32],
            encrypted_note: vec![4u8; 216],
            cv_net: [5u8; 32],
            spend_auth_sig: [6u8; 64],
        }
    }

    fn valid_shield_from_asset_lock_transition() -> ShieldFromAssetLockTransitionV0 {
        let chain_proof = ChainAssetLockProof {
            core_chain_locked_height: 100,
            out_point: OutPoint::from([11u8; 36]),
        };

        ShieldFromAssetLockTransitionV0 {
            asset_lock_proof: AssetLockProof::Chain(chain_proof),
            actions: vec![dummy_action()],
            value_balance: 1_000_000u64,
            anchor: [7u8; 32],
            proof: vec![8u8; 100],
            binding_signature: [9u8; 64],
            surplus_output: None,
            signature: BinaryData::new(vec![10u8; 65]),
        }
    }

    #[test]
    fn should_validate_a_valid_transition() {
        let platform_version = PlatformVersion::latest();
        let transition = valid_shield_from_asset_lock_transition();
        let result = transition.validate_structure(platform_version);
        assert!(
            result.is_valid(),
            "Expected valid result, got errors: {:?}",
            result.errors
        );
    }

    #[test]
    fn should_reject_invalid_encrypted_note_size() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.actions[0].encrypted_note = vec![4u8; 100]; // Wrong size

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedEncryptedNoteSizeMismatchError(_)
            )]
        );
    }

    #[test]
    fn should_reject_empty_actions() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.actions.clear();

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedNoActionsError(_)
            )]
        );
    }

    #[test]
    fn should_reject_too_many_actions() {
        let platform_version = PlatformVersion::latest();
        let max = platform_version
            .system_limits
            .max_shielded_transition_actions;
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.actions = vec![dummy_action(); max as usize + 1];

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedTooManyActionsError(_)
            )]
        );
    }

    #[test]
    fn should_reject_zero_value_balance() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.value_balance = 0;

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedInvalidValueBalanceError(_)
            )]
        );
    }

    #[test]
    fn should_reject_value_balance_exceeding_i64_max() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.value_balance = i64::MAX as u64 + 1;

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedInvalidValueBalanceError(_)
            )]
        );
    }

    #[test]
    fn should_accept_value_balance_at_i64_max() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.value_balance = i64::MAX as u64;

        let result = transition.validate_structure(platform_version);
        assert!(
            result.is_valid(),
            "Expected valid result, got errors: {:?}",
            result.errors
        );
    }

    #[test]
    fn should_reject_empty_proof() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.proof.clear();

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedEmptyProofError(_)
            )]
        );
    }

    #[test]
    fn should_reject_zero_anchor() {
        let platform_version = PlatformVersion::latest();
        let mut transition = valid_shield_from_asset_lock_transition();
        transition.anchor = [0u8; 32];

        let result = transition.validate_structure(platform_version);
        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::ShieldedZeroAnchorError(_)
            )]
        );
    }
}
