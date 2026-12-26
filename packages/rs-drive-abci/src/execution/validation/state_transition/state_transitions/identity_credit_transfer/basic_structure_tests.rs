use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use dpp::consensus::basic::identity::InvalidIdentityCreditTransferAmountError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use platform_version::version::{PlatformVersion, ALL_VERSIONS};

#[test]
fn should_take_a_transfer_of_a_hundred_thousand_credits_and_no_less() {
    for protocol_version in ALL_VERSIONS {
        let platform_version = PlatformVersion::get(protocol_version).expect("expected a version");
        let errors_of = |amount| {
            let transition: IdentityCreditTransferTransition = IdentityCreditTransferTransitionV0 {
                identity_id: Identifier::new([1; 32]),
                recipient_id: Identifier::new([2; 32]),
                amount,
                ..Default::default()
            }
            .into();
            transition
                .validate_basic_structure(Network::Testnet, platform_version)
                .expect("expected the basic structure to be judged")
                .errors
        };

        assert_eq!(
            errors_of(100_000),
            [],
            "protocol version {protocol_version}"
        );
        assert_eq!(
            errors_of(99_999),
            [ConsensusError::from(
                InvalidIdentityCreditTransferAmountError::new(99_999, 100_000)
            )],
            "protocol version {protocol_version}"
        );
    }
}
