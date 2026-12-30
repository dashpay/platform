use crate::version::dpp_versions::dpp_state_transition_method_versions::v3::STATE_TRANSITION_METHOD_VERSIONS_V3;
use crate::version::dpp_versions::dpp_state_transition_method_versions::{
    DPPStateTransitionMethodVersions, PublicKeyInCreationMethodVersions,
};

/// V4 is protocol version 16's table. `validate_identity_public_keys_structure` 1 -> 2: a key
/// of a classical type, one a quantum computer breaks, may no longer be added to an identity or
/// registered with a new one, except as an ECDSA_SECP256K1 key at any security level (the type
/// of every identity from before protocol version 16, still taken while identities move to
/// post-quantum keys), as a temporary key (an ECDSA_P384 key with an expiry, and a total budget
/// of at most `max_temporary_classical_key_budget`) and as an ECDSA_P384 key at the MEDIUM
/// security level; and a key added at MASTER is an ML_DSA_65_ECDSA_P384, an
/// ML_DSA_65_ECDSA_P384_HASH256, an SLH_DSA_SHA2_128S or an ECDSA_SECP256K1 key. Keys already
/// registered keep working.
/// `verify_p2sh_witness` 0 -> 1: a P2SH witness carries exactly `threshold` signatures, each a
/// 65-byte compact signature in the one form its signer makes, so nobody can pad a signed
/// transition with entries the check never reads or rewrite a signature; the witness of a script
/// whose keys are distinct has one encoding, and a script naming one key twice keeps only a few
/// orderings of the same signatures. `verify_token_payment_signing_key` `None` -> `Some(0)`: a
/// client signs a document action whose token cost is paid in another contract's token only
/// with a key that could transfer that token, as the batch `advanced_structure` 3 requires. V3
/// stays as is for replay.
pub const STATE_TRANSITION_METHOD_VERSIONS_V4: DPPStateTransitionMethodVersions =
    DPPStateTransitionMethodVersions {
        public_key_in_creation_methods: PublicKeyInCreationMethodVersions {
            validate_identity_public_keys_structure: 2,
            ..STATE_TRANSITION_METHOD_VERSIONS_V3.public_key_in_creation_methods
        },
        verify_p2sh_witness: 1,
        verify_token_payment_signing_key: Some(0),
        ..STATE_TRANSITION_METHOD_VERSIONS_V3
    };
