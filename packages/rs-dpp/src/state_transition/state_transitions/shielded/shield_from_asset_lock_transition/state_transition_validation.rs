use crate::address_funds::validate_credited_address_types;
use crate::state_transition::shield_from_asset_lock_transition::accessors::ShieldFromAssetLockTransitionAccessorsV0;
use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::StateTransitionStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;

impl StateTransitionStructureValidation for ShieldFromAssetLockTransition {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        let result = match self {
            ShieldFromAssetLockTransition::V0(v0) => v0.validate_structure(platform_version),
            ShieldFromAssetLockTransition::V1(v1) => v1.validate_structure(platform_version),
        };
        if !result.is_valid() {
            return result;
        }

        // The surplus output, of either transition version, may not be a P2PKH or a P2SH address
        // from protocol version 16, types that may no longer receive credits. Added in place:
        // `deprecated_output_address_types` is `None` in the tables of every earlier protocol
        // version, where this refuses nothing and the result is what it was.
        validate_credited_address_types(self.surplus_output(), platform_version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_funds::PlatformAddress;
    use crate::consensus::basic::BasicError;
    use crate::consensus::ConsensusError;
    use crate::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
    use crate::identity::state_transition::asset_lock_proof::AssetLockProof;
    use crate::shielded::SerializedAction;
    use crate::state_transition::shield_from_asset_lock_transition::v0::ShieldFromAssetLockTransitionV0;
    use crate::state_transition::shield_from_asset_lock_transition::v1::ShieldFromAssetLockTransitionV1;
    use assert_matches::assert_matches;
    use dashcore::OutPoint;
    use platform_value::BinaryData;

    /// A version 0 and a version 1 transition that pass every structure rule, each paying the
    /// surplus of its asset lock to `surplus_output`.
    fn both_versions(
        surplus_output: Option<PlatformAddress>,
    ) -> [ShieldFromAssetLockTransition; 2] {
        let v0 = ShieldFromAssetLockTransitionV0 {
            asset_lock_proof: AssetLockProof::Chain(ChainAssetLockProof {
                core_chain_locked_height: 100,
                out_point: OutPoint::from([11u8; 36]),
            }),
            actions: vec![SerializedAction {
                nullifier: [1u8; 32],
                rk: [2u8; 32],
                cmx: [3u8; 32],
                encrypted_note: vec![4u8; 216],
                cv_net: [5u8; 32],
                spend_auth_sig: [6u8; 64],
            }],
            value_balance: 1_000_000,
            anchor: [7u8; 32],
            proof: vec![8u8; 100],
            binding_signature: [9u8; 64],
            surplus_output,
            signature: BinaryData::new(vec![10u8; 65]),
        };
        let v1 = ShieldFromAssetLockTransitionV1 {
            asset_lock_proof: v0.asset_lock_proof.clone(),
            actions: v0.actions.clone(),
            value_balance: v0.value_balance,
            anchor: v0.anchor,
            proof: v0.proof.clone(),
            binding_signature: v0.binding_signature,
            surplus_output,
            signature: v0.signature.clone(),
        };
        [
            ShieldFromAssetLockTransition::V0(v0),
            ShieldFromAssetLockTransition::V1(v1),
        ]
    }

    #[test]
    fn should_refuse_a_p2pkh_or_p2sh_surplus_output() {
        let platform_version = PlatformVersion::latest();
        for surplus_output in [
            PlatformAddress::P2pkh([0x44; 20]),
            PlatformAddress::P2sh([0x44; 20]),
        ] {
            for transition in both_versions(Some(surplus_output)) {
                let result = transition.validate_structure(platform_version);
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::DeprecatedPlatformAddressTypeError(error)
                    )] if error.address() == &surplus_output
                );
            }
        }
    }

    #[test]
    fn should_accept_a_post_quantum_surplus_output_or_none() {
        let platform_version = PlatformVersion::latest();
        for surplus_output in [
            None,
            Some(PlatformAddress::P2pqkh([0x44; 32])),
            Some(PlatformAddress::P2pqsh([0x44; 32])),
        ] {
            for transition in both_versions(surplus_output) {
                let result = transition.validate_structure(platform_version);
                assert!(result.is_valid(), "{surplus_output:?}: {:?}", result.errors);
            }
        }
    }

    #[test]
    fn should_report_a_rule_of_the_bundle_before_a_p2pkh_surplus_output() {
        let platform_version = PlatformVersion::latest();
        for mut transition in both_versions(Some(PlatformAddress::P2pkh([0x44; 20]))) {
            match &mut transition {
                ShieldFromAssetLockTransition::V0(v0) => v0.anchor = [0u8; 32],
                ShieldFromAssetLockTransition::V1(v1) => v1.anchor = [0u8; 32],
            }
            let result = transition.validate_structure(platform_version);
            assert_matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::ShieldedZeroAnchorError(_)
                )]
            );
        }
    }

    #[test]
    fn should_accept_a_p2pkh_or_p2sh_surplus_output_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        for surplus_output in [
            PlatformAddress::P2pkh([0x44; 20]),
            PlatformAddress::P2sh([0x44; 20]),
        ] {
            for transition in both_versions(Some(surplus_output)) {
                let result = transition.validate_structure(platform_version);
                assert!(result.is_valid(), "{surplus_output}: {:?}", result.errors);
            }
        }
    }
}
