use crate::identity::{KeyType, Purpose, SecurityLevel};
use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

pub mod v0;
pub mod v1;
pub mod v2;

impl IdentityPublicKeyInCreation {
    /// Whether a transition at `platform_version` may add a key of `key_type`, for `purpose` at
    /// `security_level`, with or without an expiry, as far as its key type goes. The type must
    /// exist at that version ([`KeyType::initial_protocol_version`], the same definition the
    /// transitions' activation check uses: 16 for the post-quantum types and ECDSA_P384). Then,
    /// before protocol version 16, every key type may be added wherever the other rules allow;
    /// from 16 a classical key type only in the exceptions of generation 2 (a temporary
    /// ECDSA_SECP256K1 or ECDSA_P384 key, an ECDSA_P384 key at MEDIUM, an ECDSA_SECP256K1
    /// ENCRYPTION or DECRYPTION key). The other rules of the structure check (purposes a type
    /// serves, security levels, limits) still apply, and so does an emergency switch that turns
    /// a key type off, which is chain state this function does not read. For a wallet or a test
    /// that chooses the type of a key before it registers one.
    pub fn key_type_may_be_added(
        key_type: KeyType,
        purpose: Purpose,
        security_level: SecurityLevel,
        has_expiry: bool,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        if key_type.initial_protocol_version() > platform_version.protocol_version {
            return Ok(false);
        }
        match platform_version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_identity_public_keys_structure
        {
            0 | 1 => Ok(true),
            2 => Ok(v2::may_be_added(
                key_type,
                purpose,
                security_level,
                has_expiry,
            )),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKeyInCreation::key_type_may_be_added".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            }),
        }
    }

    pub fn validate_identity_public_keys_structure(
        identity_public_keys_with_witness: &[IdentityPublicKeyInCreation],
        in_create_identity: bool,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_identity_public_keys_structure
        {
            0 => Self::validate_identity_public_keys_structure_v0(
                identity_public_keys_with_witness,
                in_create_identity,
                platform_version,
            ),
            1 => Self::validate_identity_public_keys_structure_v1(
                identity_public_keys_with_witness,
                in_create_identity,
                platform_version,
            ),
            2 => Self::validate_identity_public_keys_structure_v2(
                identity_public_keys_with_witness,
                in_create_identity,
                platform_version,
            ),
            version => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKeyInCreation::validate_identity_public_keys_structure"
                    .to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            }),
        }
    }
}
