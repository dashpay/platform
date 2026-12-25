use crate::util::hash::ripemd160_sha256;
use dashcore_crypto::ecdsa::{EcdsaError, EcdsaPublicKey, EcdsaRecSignature};

/// The key named by a slot, or the HASH160 of the compressed key when the slot names a hash.
pub enum Secp256k1Signer<'a> {
    /// The exact SEC1 serialization from the identity or redeem script.
    PublicKey(&'a [u8]),
    PublicKeyHash(&'a [u8; 20]),
}

/// Verify by recovery even for a known key. Comparing the recovered serialization binds
/// both header fields (recovery id and compression) to the key named by the slot.
pub fn verify_secp256k1(
    digest: &[u8; 32],
    signature: &[u8],
    signer: Secp256k1Signer<'_>,
) -> Result<(), EcdsaError> {
    let signature = EcdsaRecSignature::try_from(signature).map_err(|_| EcdsaError::VerifyFailed)?;
    if !signature.signature()?.is_low_s() {
        return Err(EcdsaError::VerifyFailed);
    }

    let compressed = signature.is_compressed()?;
    let recovered = EcdsaPublicKey::recover(digest, &signature)?;
    let matches = match signer {
        Secp256k1Signer::PublicKey(key) if compressed => key == recovered.to_compressed(),
        Secp256k1Signer::PublicKey(key) => key == recovered.to_uncompressed(),
        Secp256k1Signer::PublicKeyHash(hash) => {
            compressed && *hash == ripemd160_sha256(&recovered.to_compressed())
        }
    };
    if matches {
        Ok(())
    } else {
        Err(EcdsaError::VerifyFailed)
    }
}
