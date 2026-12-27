use crate::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use crate::state_transition::StateTransitionStructureValidation;
use crate::validation::SimpleConsensusValidationResult;
use platform_version::version::PlatformVersion;

impl StateTransitionStructureValidation for ShieldFromAssetLockTransition {
    fn validate_structure(
        &self,
        platform_version: &PlatformVersion,
    ) -> SimpleConsensusValidationResult {
        // Each version applies every rule, the address its surplus is paid to included, in the
        // structure body both share.
        match self {
            ShieldFromAssetLockTransition::V0(v0) => v0.validate_structure(platform_version),
            ShieldFromAssetLockTransition::V1(v1) => v1.validate_structure(platform_version),
        }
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

    /// A concrete version 0, a concrete version 1 and the enum over either reach the same
    /// verdict on a `P2pkh` surplus output: refused at the latest version, accepted at protocol
    /// version 15. The rule lives in the structure body both versions share, so a caller that
    /// validates the concrete transition gets the enum's answer.
    #[test]
    fn should_give_the_same_verdict_on_a_p2pkh_surplus_output_for_concrete_and_enum_transitions() {
        let surplus_output = PlatformAddress::P2pkh([0x44; 20]);
        let version_15 = PlatformVersion::get(15).expect("protocol version 15");
        for (platform_version, refused) in [(PlatformVersion::latest(), true), (version_15, false)]
        {
            let [ShieldFromAssetLockTransition::V0(v0), ShieldFromAssetLockTransition::V1(v1)] =
                both_versions(Some(surplus_output))
            else {
                panic!("expected a version 0 and a version 1 transition");
            };
            let concrete_v0 = v0.validate_structure(platform_version);
            let concrete_v1 = v1.validate_structure(platform_version);
            let enum_v0 =
                ShieldFromAssetLockTransition::V0(v0).validate_structure(platform_version);
            let enum_v1 =
                ShieldFromAssetLockTransition::V1(v1).validate_structure(platform_version);

            let protocol_version = platform_version.protocol_version;
            for result in [&concrete_v0, &concrete_v1, &enum_v0, &enum_v1] {
                if refused {
                    assert_matches!(
                        result.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::DeprecatedPlatformAddressTypeError(error)
                        )] if error.address() == &surplus_output,
                        "at protocol version {protocol_version}"
                    );
                } else {
                    assert!(
                        result.is_valid(),
                        "at protocol version {protocol_version}: {:?}",
                        result.errors
                    );
                }
            }
            assert_eq!(concrete_v0.errors, enum_v0.errors);
            assert_eq!(concrete_v1.errors, enum_v1.errors);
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
