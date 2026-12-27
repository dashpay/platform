use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use dpp::consensus::state::identity::max_identity_public_key_limit_reached_error::MaxIdentityPublicKeyLimitReachedError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use platform_version::version::{PlatformVersion, ALL_VERSIONS};

#[test]
fn should_take_an_update_disabling_ten_keys_and_no_more() {
    for protocol_version in ALL_VERSIONS {
        let platform_version = PlatformVersion::get(protocol_version).expect("expected a version");
        let errors_of = |disabled_keys: u32| {
            let transition: IdentityUpdateTransition = IdentityUpdateTransitionV0 {
                disable_public_keys: (1..=disabled_keys).collect(),
                ..Default::default()
            }
            .into();
            transition
                .validate_basic_structure(Network::Testnet, platform_version)
                .expect("expected the basic structure to be judged")
                .errors
        };

        assert_eq!(errors_of(10), [], "protocol version {protocol_version}");
        assert_eq!(
            errors_of(11),
            [ConsensusError::from(
                MaxIdentityPublicKeyLimitReachedError::new(10)
            )],
            "protocol version {protocol_version}"
        );
    }
}
