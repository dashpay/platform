use crate::prelude::DataContract;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

impl DataContract {
    /// Generation 1 (protocol version 16): generation 0's rule, read from the typed
    /// definitions of a contract held as definitions
    /// ([`DocumentTypeRef::first_unmeetable_gained_requirement_of_definitions`](crate::data_contract::document_type::DocumentTypeRef)),
    /// with no JSON schema written: each document type's `required` lists from its definition,
    /// and a `$ref` followed into the contract's definitions. From protocol version 16 the
    /// contract a registration or an update carries is built from definitions, so this is the
    /// form it takes there. A contract held as JSON schemas is judged by generation 0.
    #[inline(always)]
    pub(super) fn validate_gained_requirements_v1(
        &self,
        stored: Option<&DataContract>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match self.held_definitions() {
            Some(definitions) => {
                self.validate_gained_requirements_of_definitions(definitions, stored)
            }
            None => Ok(self.validate_gained_requirements_v0(stored, platform_version)),
        }
    }
}
