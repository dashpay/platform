use crate::error::Error;
use crate::execution::types::execution_operation::OperationLike;
use dpp::fee::Credits;
use dpp::identity::KeyType;
use dpp::version::PlatformVersion;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignatureVerificationOperation {
    pub signature_type: KeyType,
    /// Whether this is the check of what a key carries as its proof of possession when it is
    /// added, and not the check of a signature made with the key.
    proof_of_possession: bool,
}

impl SignatureVerificationOperation {
    /// The check of a signature made with a key of `signature_type`.
    pub fn new(signature_type: KeyType) -> Self {
        Self {
            signature_type,
            proof_of_possession: false,
        }
    }

    /// The check of what a key of `signature_type` carries as its proof of possession when it
    /// is added to an identity. It costs what `new` costs for every key type but
    /// ML_DSA_65_HASH256 and ML_DSA_65_ECDSA_P384_HASH256, which are added without a signature
    /// and are charged nothing (`KeyType::proof_of_possession_verify_cost`). No key of those
    /// types exists before protocol version 16, so for the versions before it this is `new`.
    pub fn for_proof_of_possession(signature_type: KeyType) -> Self {
        Self {
            signature_type,
            proof_of_possession: true,
        }
    }
}

impl OperationLike for SignatureVerificationOperation {
    fn processing_cost(&self, platform_version: &PlatformVersion) -> Result<Credits, Error> {
        Ok(if self.proof_of_possession {
            self.signature_type
                .proof_of_possession_verify_cost(platform_version)?
        } else {
            self.signature_type
                .signature_verify_cost(platform_version)?
        })
    }

    fn storage_cost(&self, _platform_version: &PlatformVersion) -> Result<Credits, Error> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_version::version::PlatformVersion;

    #[test]
    fn new_creates_operation_with_correct_type() {
        let op = SignatureVerificationOperation::new(KeyType::ECDSA_SECP256K1);
        assert_eq!(op.signature_type, KeyType::ECDSA_SECP256K1);
    }

    #[test]
    fn processing_cost_returns_nonzero_for_ecdsa() {
        let op = SignatureVerificationOperation::new(KeyType::ECDSA_SECP256K1);
        let cost = op.processing_cost(PlatformVersion::latest()).unwrap();
        assert!(cost > 0, "ECDSA verification cost should be nonzero");
    }

    #[test]
    fn processing_cost_returns_nonzero_for_bls() {
        let op = SignatureVerificationOperation::new(KeyType::BLS12_381);
        let cost = op.processing_cost(PlatformVersion::latest()).unwrap();
        assert!(cost > 0, "BLS verification cost should be nonzero");
    }

    #[test]
    fn processing_cost_returns_nonzero_for_eddsa() {
        let op = SignatureVerificationOperation::new(KeyType::EDDSA_25519_HASH160);
        let cost = op.processing_cost(PlatformVersion::latest()).unwrap();
        assert!(cost > 0, "EDDSA verification cost should be nonzero");
    }

    #[test]
    fn storage_cost_is_always_zero() {
        let op = SignatureVerificationOperation::new(KeyType::ECDSA_SECP256K1);
        let cost = op.storage_cost(PlatformVersion::latest()).unwrap();
        assert_eq!(cost, 0);
    }

    #[test]
    fn different_key_types_have_different_processing_costs() {
        let pv = PlatformVersion::latest();
        let ecdsa_cost = SignatureVerificationOperation::new(KeyType::ECDSA_SECP256K1)
            .processing_cost(pv)
            .unwrap();
        let bls_cost = SignatureVerificationOperation::new(KeyType::BLS12_381)
            .processing_cost(pv)
            .unwrap();
        // BLS verification is typically more expensive
        assert_ne!(ecdsa_cost, bls_cost);
    }

    /// The proof of possession of an added key costs what a signature check of its key type
    /// costs, as it did when one operation stood for both, for every key type but
    /// ML_DSA_65_HASH256 and ML_DSA_65_ECDSA_P384_HASH256: such a key is added without a
    /// signature and is charged nothing, while a signature made with it is charged its full
    /// rate.
    #[test]
    fn should_charge_a_proof_of_possession_as_a_signature_check_except_for_a_hashed_key() {
        let platform_version = PlatformVersion::latest();
        for key_type in KeyType::all_key_types() {
            let signature_check = SignatureVerificationOperation::new(key_type)
                .processing_cost(platform_version)
                .expect("expected a cost");
            let proof_of_possession =
                SignatureVerificationOperation::for_proof_of_possession(key_type)
                    .processing_cost(platform_version)
                    .expect("expected a cost");
            match key_type {
                KeyType::ML_DSA_65_HASH256 => {
                    assert_eq!(signature_check, 105_000);
                    assert_eq!(proof_of_possession, 0);
                }
                KeyType::ML_DSA_65_ECDSA_P384_HASH256 => {
                    assert_eq!(signature_check, 505_000);
                    assert_eq!(proof_of_possession, 0);
                }
                _ => assert_eq!(proof_of_possession, signature_check, "{key_type}"),
            }
        }
    }
}
