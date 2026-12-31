use crate::consensus::basic::state_transition::StateTransitionNotActiveError;
use crate::data_contract::config::fee_shares::{
    ContractFeeShares, CONTRACT_FEE_SHARES_FEATURE_NAME,
};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::feature_initial_protocol_versions::CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION;
use platform_version::version::PlatformVersion;

mod v0;

impl ContractFeeShares {
    /// Whether `platform_version` selects fee shares (`validate_fee_shares`). Where it does
    /// not, a contract declaring them is refused as not active.
    pub fn is_active_at(platform_version: &PlatformVersion) -> bool {
        platform_version
            .dpp
            .contract_versions
            .methods
            .validate_fee_shares
            .is_some()
    }

    /// The pure-data rules of the declaration: a total from 1 to
    /// `SystemLimits::max_contract_fee_shares`; at least one and at most
    /// `SystemLimits::max_contract_fee_share_allocations` allocations, each to a different
    /// identity and of at least one share; allocations adding up to the total exactly;
    /// every release rule well formed; and every time named (`lockedUntil`, and those of the
    /// release rules) from `SystemLimits::min_contract_fee_share_time_ms` to
    /// `SystemLimits::max_contract_fee_share_time_ms`, which a time in seconds or microseconds
    /// is not. The first rule broken is the one reported.
    ///
    /// Whether the identities exist is state validation, done where the declaration is
    /// stored.
    ///
    /// # Parameters
    ///
    /// * `platform_version`: the platform version judging the declaration.
    ///
    /// # Returns
    ///
    /// A valid result for a declaration that keeps the rules, a result holding
    /// `InvalidContractFeeSharesError` for one that breaks one, and a result holding
    /// `StateTransitionNotActiveError` where the platform version does not select fee shares.
    pub fn validate(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .methods
            .validate_fee_shares
        {
            None => Ok(SimpleConsensusValidationResult::new_with_error(
                StateTransitionNotActiveError::new(
                    CONTRACT_FEE_SHARES_FEATURE_NAME,
                    platform_version.protocol_version,
                    CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION,
                )
                .into(),
            )),
            Some(0) => Ok(self.validate_v0(platform_version)),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "ContractFeeShares::validate".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consensus::basic::BasicError;
    use crate::consensus::codes::ErrorWithCode;
    use crate::consensus::ConsensusError;
    use crate::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
    use crate::data_contract::config::fee_shares::ContractFeeShareAllocation;
    use platform_value::Identifier;

    fn declaration() -> ContractFeeShares {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 10,
            locked_until: None,
            allocations: vec![ContractFeeShareAllocation {
                identity: Identifier::new([1; 32]),
                shares: 10,
                release: None,
            }],
        })
    }

    /// Fee shares exist from protocol version 16. Every protocol version before it refuses a
    /// declaration as not active, whatever it holds, naming 16 as the version to reach.
    #[test]
    fn should_refuse_fee_shares_as_not_active_before_protocol_version_16() {
        assert_eq!(CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION, 16);
        for protocol_version in 1..CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("a known protocol version");
            assert!(!ContractFeeShares::is_active_at(platform_version));
            let result = declaration()
                .validate(platform_version)
                .expect("the version has an answer");
            match result.errors.as_slice() {
                [ConsensusError::BasicError(BasicError::StateTransitionNotActiveError(error))] => {
                    assert_eq!(
                        error.state_transition_type(),
                        CONTRACT_FEE_SHARES_FEATURE_NAME
                    );
                    assert_eq!(error.current_protocol_version(), protocol_version);
                    assert_eq!(
                        error.required_protocol_version(),
                        CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION
                    );
                }
                errors => panic!("protocol version {protocol_version}: {errors:?}"),
            }
            assert_eq!(result.errors[0].code(), 10603);
        }
    }

    /// From protocol version 16 a declaration is judged by its rules.
    #[test]
    fn should_judge_fee_shares_from_protocol_version_16() {
        for protocol_version in CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION
            ..=PlatformVersion::latest().protocol_version
        {
            let platform_version =
                PlatformVersion::get(protocol_version).expect("a known protocol version");
            assert!(ContractFeeShares::is_active_at(platform_version));
            let result = declaration()
                .validate(platform_version)
                .expect("the version has an answer");
            assert!(result.is_valid(), "{:?}", result.errors);
        }
    }

    #[test]
    fn should_report_a_generation_it_does_not_know() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .dpp
            .contract_versions
            .methods
            .validate_fee_shares = Some(1);
        assert!(matches!(
            declaration().validate(&platform_version),
            Err(ProtocolError::UnknownVersionMismatch { received: 1, .. })
        ));
    }
}
