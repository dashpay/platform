use crate::ProtocolError;
use dashcore::Network;

pub trait IdentityPublicKeyHashMethodsV0 {
    /// Get the original public key hash
    fn public_key_hash(&self) -> Result<[u8; 20], ProtocolError>;

    /// Verifies that the private key bytes match this identity public key. An
    /// `ECDSA_SECP256K1` key is matched by its point: key data of 33 bytes against the
    /// compressed encoding, of 65 bytes against the uncompressed one, as
    /// `IdentityPublicKey::sign_with_private_key` matches it. An `ECDSA_HASH160` key is matched
    /// by the hash of the compressed encoding.
    fn validate_private_key_bytes(
        &self,
        private_key_bytes: &[u8; 32],
        network: Network,
    ) -> Result<bool, ProtocolError>;

    /// Verifies that a private key of any key type, given as bytes of whatever length the
    /// caller holds, matches this identity public key. An ML-KEM key is matched by its 64 byte
    /// seed, every other key by its 32 byte private key as
    /// [`Self::validate_private_key_bytes`] does. A private key of another size than the key
    /// type takes is an error, not a mismatch.
    fn validate_private_key_slice(
        &self,
        private_key: &[u8],
        network: Network,
    ) -> Result<bool, ProtocolError>;
}
