use dashcore_crypto::ml_dsa::{MlDsa44Error, MlDsa44PublicKey, ML_DSA_44_SIG_LEN};

/// Verify an ML-DSA-44 signature under the caller's FIPS 204 context.
pub fn verify_ml_dsa_44(
    message: &[u8],
    signature: &[u8],
    public_key: &[u8],
    context: &[u8],
) -> Result<(), MlDsa44Error> {
    // Reading the key expands its matrix. Reject a wrongly sized signature first.
    if signature.len() != ML_DSA_44_SIG_LEN {
        return Err(MlDsa44Error::InvalidSignatureLength(signature.len()));
    }
    MlDsa44PublicKey::from_bytes(public_key)?.verify(message, context, signature)
}
