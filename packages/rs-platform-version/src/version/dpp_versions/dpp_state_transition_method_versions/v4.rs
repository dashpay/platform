use crate::version::dpp_versions::dpp_state_transition_method_versions::v3::STATE_TRANSITION_METHOD_VERSIONS_V3;
use crate::version::dpp_versions::dpp_state_transition_method_versions::{
    DPPStateTransitionMethodVersions, PublicKeyInCreationMethodVersions,
};

/// V4 is protocol version 16's table. `validate_identity_public_keys_structure` 1 -> 2: a key
/// of a classical type, one a quantum computer breaks, may no longer be added to an identity or
/// registered with a new one, except as a temporary key (an ECDSA_SECP256K1 or ECDSA_P384 key
/// with an expiry), as an ECDSA_P384 key at the MEDIUM security level, and as an
/// ECDSA_SECP256K1 key for ENCRYPTION or DECRYPTION. Keys already registered keep working. V3
/// stays as is for replay.
pub const STATE_TRANSITION_METHOD_VERSIONS_V4: DPPStateTransitionMethodVersions =
    DPPStateTransitionMethodVersions {
        public_key_in_creation_methods: PublicKeyInCreationMethodVersions {
            validate_identity_public_keys_structure: 2,
            ..STATE_TRANSITION_METHOD_VERSIONS_V3.public_key_in_creation_methods
        },
        ..STATE_TRANSITION_METHOD_VERSIONS_V3
    };
