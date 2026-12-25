//! A client's edit of a contract's document schemas: the document types replaced together with
//! the `$defs` they are compiled against, in one step that does both or neither.

use crate::data_contract::document_type::HeldSchemaDefs;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::{DataContract, DefinitionName, DocumentName};
use crate::validation::operations::ProtocolValidationOperation;
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

impl DataContract {
    /// Replaces the contract's document types with those `schemas` compile to, together with
    /// the `$defs` they are compiled against, so the contract holds the `$defs` its document
    /// types were compiled from:
    ///
    /// * with `defs` given, the schemas are compiled against `defs`, which replace the
    ///   contract's `$defs`;
    /// * with none, against the `$defs` the contract holds, which it keeps: an update that
    ///   adds or changes a document type keeps `$defs` no schema refers to, as an update must.
    ///
    /// On an error the contract is left as it was.
    ///
    /// [`DataContractSchemaMethodsV0::set_document_schemas`] compiles against the `$defs` it is
    /// given, none included, and keeps the contract's own whatever they are, so the contract
    /// can hold document types compiled against other `$defs` than the ones it holds, which a
    /// reader of its bytes compiles against. A client editing a contract's schemas calls this
    /// instead. The `$defs` are removed with [`DataContractSchemaMethodsV0::set_schema_defs`]
    /// given none.
    ///
    /// Not a consensus path: a node builds a contract from the bytes it is given, never
    /// through this.
    pub fn replace_document_schemas(
        &mut self,
        schemas: BTreeMap<DocumentName, Value>,
        defs: Option<BTreeMap<DefinitionName, Value>>,
        full_validation: bool,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let compiled_against = match &defs {
            Some(defs) => Some(defs.clone()),
            None => self.schema_defs().cloned(),
        };
        // Replaces the document types once they compile, and nothing else
        self.set_document_schemas(
            schemas,
            compiled_against,
            full_validation,
            validation_operations,
            platform_version,
        )?;
        if let Some(defs) = defs {
            match self {
                DataContract::V0(v0) => v0.schema_defs = Some(defs),
                DataContract::V1(v1) => v1.schema_defs = Some(HeldSchemaDefs::Schemas(defs)),
            }
        }
        Ok(())
    }
}
