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
    /// identity and of at least one share; allocations adding up to the total exactly; and
    /// every release rule well formed. The first rule broken is the one reported.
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
    use platform_version::version::mocks::v10_test::TEST_PLATFORM_V10;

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

    /// No protocol version a network runs selects fee shares: protocol versions 16 and 17, and
    /// every one before them, refuse a declaration as not active, whatever it holds.
    #[test]
    fn should_refuse_fee_shares_as_not_active_on_every_protocol_version() {
        for protocol_version in 1..=PlatformVersion::latest().protocol_version {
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
        assert_eq!(PlatformVersion::latest().protocol_version, 17);
    }

    /// The test version that selects fee shares judges the declaration by its rules.
    #[test]
    fn should_judge_fee_shares_where_a_version_selects_them() {
        assert!(ContractFeeShares::is_active_at(&TEST_PLATFORM_V10));
        let result = declaration()
            .validate(&TEST_PLATFORM_V10)
            .expect("the version has an answer");
        assert!(result.is_valid(), "{:?}", result.errors);
    }

    #[test]
    fn should_report_a_generation_it_does_not_know() {
        let mut platform_version = TEST_PLATFORM_V10;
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
