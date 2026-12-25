use crate::version::dpp_versions::dpp_state_transition_method_versions::{
    DPPStateTransitionMethodVersions, PublicKeyInCreationMethodVersions,
};

/// V2 is protocol version 14's table. `validate_identity_public_keys_structure` 0 -> 1: a public
/// key in creation may carry a budget or an expiry, which v1 only admits on AUTHENTICATION keys
/// below the MASTER security level and with a non-zero budget, and the data of a hash key must
/// be 20 bytes. `verify_identity_signed_signature` 0 -> 1: a BLS12_381 signature must verify,
/// where 0 accepted one that is well formed but does not. V1 stays as is for replay.
pub const STATE_TRANSITION_METHOD_VERSIONS_V2: DPPStateTransitionMethodVersions =
    DPPStateTransitionMethodVersions {
        public_key_in_creation_methods: PublicKeyInCreationMethodVersions {
            from_public_key_signed_with_private_key: 0,
            from_public_key_signed_external: 0,
            hash: 0,
            duplicated_key_ids_witness: 0,
            duplicated_keys_witness: 0,
            validate_identity_public_keys_structure: 1,
        },
        verify_identity_signed_signature: 1,
        verify_hash_signature: 0,
        verify_p2sh_witness: 0,
        verify_token_payment_signing_key: None,
    };
