use super::v3::STATE_TRANSITION_METHOD_VERSIONS_V3;
use super::{DPPStateTransitionMethodVersions, PublicKeyInCreationMethodVersions};

/// Protocol v16 shares the static contract-bound key verdict with wallet preflight.
pub const STATE_TRANSITION_METHOD_VERSIONS_V4: DPPStateTransitionMethodVersions =
    DPPStateTransitionMethodVersions {
        public_key_in_creation_methods: PublicKeyInCreationMethodVersions {
            validate_contract_bounds: Some(0),
            ..STATE_TRANSITION_METHOD_VERSIONS_V3.public_key_in_creation_methods
        },
        ..STATE_TRANSITION_METHOD_VERSIONS_V3
    };
