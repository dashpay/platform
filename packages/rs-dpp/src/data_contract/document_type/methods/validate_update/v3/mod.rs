use crate::data_contract::document_type::DocumentTypeRef;
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

#[cfg(all(test, feature = "validation", feature = "json-conversion"))]
mod tests;

impl DocumentTypeRef<'_> {
    /// Generation 3 (protocol version 16): the rules of generation 2, in its order, read from
    /// the typed definitions of the two document types where both hold theirs
    /// ([`Self::validate_update_from_definitions`]), with no JSON schema written. This is the
    /// check the contract update runs for each document type of two contracts held as
    /// definitions, so a caller judging two such types by themselves gets its verdict.
    ///
    /// A document type of a contract stored before protocol version 16 holds its JSON schema,
    /// and is judged by generation 2, as it was, against the schema of the new type.
    ///
    /// Where this type holds a definition and the new one a schema, the new type is read as
    /// the definition its schema declares and the two are judged by the typed rules, as the
    /// contract check does for a contract a client built from JSON
    /// ([`DataContract::validate_update`] generation 3): the transition the client then builds
    /// carries that definition, so this is the verdict a node gives. A node never holds the
    /// two this way, since the contract an update carries is built from definitions. A schema
    /// that reads as no definition is one no transition carries, and is left to generation 2.
    #[inline(always)]
    pub(super) fn validate_update_v3(
        &self,
        new_document_type: DocumentTypeRef,
        new_contract_version: u32,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        match (self.definition(), new_document_type.definition()) {
            (Some(definition), Some(new_definition)) => self.validate_update_from_definitions(
                definition,
                new_document_type,
                new_definition,
                new_contract_version,
            ),
            (Some(definition), None) => {
                let carried = new_document_type.holding_its_definition(platform_version);
                match carried
                    .as_ref()
                    .and_then(|carried| Some((carried.as_ref(), carried.definition()?)))
                {
                    Some((carried, new_definition)) => self.validate_update_from_definitions(
                        definition,
                        carried,
                        new_definition,
                        new_contract_version,
                    ),
                    None => self.validate_update_v2(
                        new_document_type,
                        new_contract_version,
                        platform_version,
                    ),
                }
            }
            (None, _) => {
                self.validate_update_v2(new_document_type, new_contract_version, platform_version)
            }
        }
    }
}
