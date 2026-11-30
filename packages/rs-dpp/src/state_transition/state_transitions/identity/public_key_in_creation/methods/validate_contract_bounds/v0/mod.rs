use crate::consensus::basic::identity::{
    InvalidIdentityPublicKeySecurityLevelError, InvalidKeyPurposeForContractBoundsError,
};
use crate::identity::{Purpose, SecurityLevel};
use crate::state_transition::public_key_in_creation::{
    accessors::IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreation,
};
use crate::validation::SimpleConsensusValidationResult;

impl IdentityPublicKeyInCreation {
    pub(super) fn validate_contract_bounds_v0(&self) -> SimpleConsensusValidationResult {
        let Some(bounds) = self.contract_bounds() else {
            return SimpleConsensusValidationResult::new();
        };
        let purpose = self.purpose();
        if bounds.contract_group_id().is_some() && purpose != Purpose::AUTHENTICATION {
            return SimpleConsensusValidationResult::new_with_error(
                InvalidKeyPurposeForContractBoundsError::new(
                    purpose,
                    vec![Purpose::AUTHENTICATION],
                )
                .into(),
            );
        }
        if purpose == Purpose::AUTHENTICATION {
            if self.security_level() == SecurityLevel::MASTER {
                return SimpleConsensusValidationResult::new_with_error(
                    InvalidIdentityPublicKeySecurityLevelError::new(
                        self.id(),
                        purpose,
                        self.security_level(),
                        Some(vec![
                            SecurityLevel::CRITICAL,
                            SecurityLevel::HIGH,
                            SecurityLevel::MEDIUM,
                        ]),
                    )
                    .into(),
                );
            }
        } else if !matches!(purpose, Purpose::ENCRYPTION | Purpose::DECRYPTION) {
            return SimpleConsensusValidationResult::new_with_error(
                InvalidKeyPurposeForContractBoundsError::new(
                    purpose,
                    vec![Purpose::ENCRYPTION, Purpose::DECRYPTION],
                )
                .into(),
            );
        }
        SimpleConsensusValidationResult::new()
    }
}
