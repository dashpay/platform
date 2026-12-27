use crate::bls::{BlsError, PublicKey, Signature};

/// Verify one Basic IETF BLS signature in compressed form.
pub fn verify_bls(message: &[u8], signature: &[u8], public_key: &[u8]) -> Result<(), BlsError> {
    let bytes = signature
        .try_into()
        .map_err(|_| BlsError::InvalidSignature)?;
    let signature = Signature::from_compressed(bytes).ok_or(BlsError::InvalidSignature)?;
    signature.verify(&PublicKey::try_from(public_key)?, message)
}
