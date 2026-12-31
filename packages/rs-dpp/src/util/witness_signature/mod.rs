//! Strict verification of split-form witness entries. Callers supply the signed message
//! (a 32-byte digest for secp256k1) and the signing context of the slot where applicable.

#[cfg(feature = "bls-signatures")]
mod bls;
mod lengths;
mod secp256k1;

#[cfg(feature = "bls-signatures")]
pub use bls::verify_bls;
pub use lengths::{identity_entry_len, SignatureScheme};
pub use secp256k1::{verify_secp256k1, Secp256k1Signer};

pub use super::ecdsa_p384::verify_data_signature as verify_ecdsa_p384;
pub use super::ml_dsa_44::verify_data_signature_with_context as verify_ml_dsa_44;
pub use super::ml_dsa_65::verify_data_signature_with_context as verify_ml_dsa_65;
pub use super::ml_dsa_65::verify_data_signature_with_public_key as verify_ml_dsa_65_hash256;
pub use super::ml_dsa_65_ecdsa_p384::verify_data_signature_under_context as verify_ml_dsa_65_ecdsa_p384;
pub use super::ml_dsa_65_ecdsa_p384::verify_data_signature_with_public_key as verify_ml_dsa_65_ecdsa_p384_hash256;
pub use super::slh_dsa_sha2_128s::verify_data_signature_with_context as verify_slh_dsa_sha2_128s;

#[cfg(test)]
mod tests;
