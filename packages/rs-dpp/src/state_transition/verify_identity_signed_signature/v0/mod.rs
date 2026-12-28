use crate::consensus::signature::PublicKeyIsDisabledError;
use crate::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use crate::identity::{IdentityPublicKey, KeyType};
use crate::state_transition::errors::{
    InvalidIdentityPublicKeyTypeError, PublicKeyMismatchError, StateTransitionIsNotSignedError,
};
use crate::state_transition::StateTransition;
use crate::{BlsModule, ProtocolError};
use platform_version::version::PlatformVersion;

impl StateTransition {
    /// Kept as is for replay: the BLS verdict is dropped, so a BLS12_381 signature that does
    /// not verify passes.
    #[inline(always)]
    pub(super) fn verify_identity_signed_signature_v0(
        &self,
        public_key: &IdentityPublicKey,
        bls: &impl BlsModule,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        self.identity_signed_signature_verdict_v0(public_key, bls, platform_version)
            .map(|_| ())
    }

    /// The checks of generation 0, returning whether the signature verifies. Today only the
    /// BLS12_381 arm returns `false`, for a signature that is well formed but does not verify;
    /// the ECDSA arms report a failed check as an error. Generation 1 runs the same checks.
    ///
    /// The ECDSA_HASH160 arm reads `platform_version` only to select `verify_hash_signature`:
    /// 0, the check this arm made before, at protocol versions 1 to 14, and 1, which also refuses
    /// a high-S signature and a header naming an uncompressed key, from 15.
    pub(super) fn identity_signed_signature_verdict_v0(
        &self,
        public_key: &IdentityPublicKey,
        bls: &impl BlsModule,
        platform_version: &PlatformVersion,
    ) -> Result<bool, ProtocolError> {
        // self.verify_public_key_level_and_purpose(public_key)?;
        if public_key.disabled_at().is_some() {
            return Err(ProtocolError::PublicKeyIsDisabledError(
                PublicKeyIsDisabledError::new(public_key.id()),
            ));
        }

        let Some(signature) = self.signature() else {
            return Err(ProtocolError::CorruptedCodeExecution("verifying identity signature for a state transition that doesn't use identity signatures".to_string()));
        };
        if signature.is_empty() {
            return Err(ProtocolError::StateTransitionIsNotSignedError(
                StateTransitionIsNotSignedError::new(self.clone()),
            ));
        }

        if self.signature_public_key_id() != Some(public_key.id()) {
            return Err(ProtocolError::PublicKeyMismatchError(
                PublicKeyMismatchError::new(public_key.clone()),
            ));
        }

        let public_key_bytes = public_key.data().as_slice();
        match public_key.key_type() {
            KeyType::ECDSA_HASH160 => self
                .verify_ecdsa_hash_160_signature_by_public_key_hash(
                    public_key_bytes,
                    platform_version,
                )
                .map(|()| true),

            KeyType::ECDSA_SECP256K1 => self
                .verify_ecdsa_signature_by_public_key(public_key_bytes)
                .map(|()| true),

            KeyType::BLS12_381 => self.verify_bls_signature_by_public_key(public_key_bytes, bls),

            // No identity holds a key of this type before protocol version 16, so the versions
            // before it never reach this arm.
            KeyType::ML_DSA_65 => self
                .verify_ml_dsa_65_signature_by_public_key(public_key_bytes)
                .map(|()| true),

            // In place: an ML-KEM key encapsulates and cannot sign, by itself or in the
            // composite with a P-384 key exchange, so no signature is its own and the
            // transition is refused, not waved through as below. No identity holds a key of
            // these types before protocol version 16, so the versions before it never reach
            // this arm.
            KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 | KeyType::ML_KEM_768_ECDH_P384 => {
                Err(ProtocolError::InvalidIdentityPublicKeyTypeError(
                    InvalidIdentityPublicKeyTypeError::new(public_key.key_type()),
                ))
            }

            // No identity holds a key of this type before protocol version 16, so the versions
            // before it never reach this arm.
            KeyType::SLH_DSA_SHA2_128S => self
                .verify_slh_dsa_sha2_128s_signature_by_public_key(public_key_bytes)
                .map(|()| true),

            // As above, no identity holds a key of this type before protocol version 16. The
            // key's data is the hash of the public key the signature carries.
            KeyType::ML_DSA_65_HASH256 => self
                .verify_ml_dsa_65_signature_by_public_key_hash(public_key_bytes)
                .map(|()| true),

            // No identity holds a key of this type before protocol version 16, so the versions
            // before it never reach this arm.
            KeyType::ECDSA_P384 => self
                .verify_ecdsa_p384_signature_by_public_key(public_key_bytes)
                .map(|()| true),

            // No identity holds a key of this type before protocol version 16, so the versions
            // before it never reach this arm.
            KeyType::ML_DSA_65_ECDSA_P384 => self
                .verify_ml_dsa_65_ecdsa_p384_signature_by_public_key(public_key_bytes)
                .map(|()| true),

            // In place, and as above: no identity holds a key of this type before protocol
            // version 16. The key's data is the hash of the public key the signature carries.
            KeyType::ML_DSA_65_ECDSA_P384_HASH256 => self
                .verify_ml_dsa_65_ecdsa_p384_signature_by_public_key_hash(public_key_bytes)
                .map(|()| true),

            // No identity holds a key of this type before protocol version 16, so the versions
            // before it never reach this arm.
            KeyType::ML_DSA_44 => self
                .verify_ml_dsa_44_signature_by_public_key(public_key_bytes)
                .map(|()| true),

            // per https://github.com/dashevo/platform/pull/353, signing and verification is not supported
            KeyType::BIP13_SCRIPT_HASH | KeyType::EDDSA_25519_HASH160 => Ok(true),
        }
    }
}
