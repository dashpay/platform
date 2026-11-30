use crate::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

#[cfg(test)]
mod tests;
mod v0;

impl IdentityPublicKeyInCreation {
    /// Validate the state-independent purpose and security rules for this key's bounds.
    ///
    /// # Parameters
    /// `platform_version` selects the rules; versions before activation perform no checks.
    /// # Returns
    /// The static verdict only. Contracts, document types, groups and uniqueness still need
    /// state validation. Node callers must preserve state-error precedence when applying it.
    pub fn validate_contract_bounds(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match platform_version
            .dpp
            .state_transition_method_versions
            .public_key_in_creation_methods
            .validate_contract_bounds
        {
            None => Ok(SimpleConsensusValidationResult::new()),
            Some(0) => Ok(self.validate_contract_bounds_v0()),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "IdentityPublicKeyInCreation::validate_contract_bounds".to_string(),
                known_versions: vec![0],
                received: version,
            }),
        }
    }
}
