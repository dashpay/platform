//! What a contract holds of its declaration: JSON schemas, as a contract built from schemas
//! does, or typed definitions, as one built from definitions or read back from a contract
//! stored as definitions does (protocol version 16).

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::definition::SchemaDefinitions;
use crate::data_contract::document_type::{
    ContractSchemaDefinitions, DocumentType, HeldSchemaDefs,
};
#[cfg(feature = "validation")]
use crate::data_contract::methods::validate_update::DataContractDefinitions;
use crate::data_contract::{DataContract, DefinitionName};
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

#[cfg(all(test, feature = "validation", feature = "json-conversion"))]
mod tests;

impl DataContract {
    /// The contract's `$defs` in the form it holds them, for a reader that takes either:
    /// JSON schemas, typed definitions, or nothing for a contract that declares none.
    pub fn contract_definitions(&self) -> ContractSchemaDefinitions<'_> {
        match self {
            DataContract::V0(v0) => {
                ContractSchemaDefinitions::of_schema_defs(v0.schema_defs.as_ref())
            }
            DataContract::V1(v1) => ContractSchemaDefinitions::of_held(v1.schema_defs.as_ref()),
        }
    }

    /// The contract's `$defs` as typed definitions, `None` for a contract that declares none
    /// or holds them as JSON schemas.
    pub fn definitions(&self) -> Option<&SchemaDefinitions> {
        match self {
            DataContract::V0(_) => None,
            DataContract::V1(v1) => v1
                .schema_defs
                .as_ref()
                .and_then(HeldSchemaDefs::definitions),
        }
    }

    /// Whether the contract is held as typed definitions: it holds no JSON schema, for a
    /// document type or for its `$defs`. A contract built from schemas is not, as every
    /// contract stored before protocol version 16 is when it is read. A contract with no
    /// document type and no `$defs` holds no schema, and is.
    pub fn is_held_as_definitions(&self) -> bool {
        self.contract_definitions().typed().is_ok()
            && self
                .document_types()
                .values()
                .all(|document_type| document_type.definition().is_some())
    }

    /// The typed definitions the contract is held as: those of its document types and its
    /// `$defs`. `None` for a contract not held as definitions
    /// ([`Self::is_held_as_definitions`]).
    #[cfg(feature = "validation")]
    pub fn held_definitions(&self) -> Option<DataContractDefinitions<'_>> {
        let definitions = self.contract_definitions().typed().ok()?;
        self.is_held_as_definitions()
            .then(|| DataContractDefinitions::held_by(self.document_types(), definitions))
    }

    /// Whether a schema was written back from a definition the contract holds, a document
    /// type's or its `$defs`: something asked the contract for a JSON schema it does not
    /// hold. Never the case for a contract built from schemas.
    pub fn has_written_back_schema(&self) -> bool {
        let definitions_written_back = match self {
            DataContract::V0(_) => false,
            DataContract::V1(v1) => matches!(
                &v1.schema_defs,
                Some(HeldSchemaDefs::Definitions(held)) if held.is_written_back()
            ),
        };
        definitions_written_back
            || self
                .document_types()
                .values()
                .any(DocumentType::has_written_back_schema)
    }

    /// The contract holding JSON schemas and no typed definition: itself when it was built
    /// from schemas, and otherwise the same contract with each document type holding the
    /// schema its definition writes back to, and the contract the `$defs` its definitions
    /// write back to. This is what a contract built from definitions held before contracts
    /// were stored as definitions, and what a reader that needs every schema at once can ask
    /// for.
    pub fn into_schema_holding(self) -> Self {
        match self {
            DataContract::V1(mut v1) => {
                v1.document_types = v1
                    .document_types
                    .into_iter()
                    .map(|(name, document_type)| (name, document_type.into_schema_holding()))
                    .collect();
                v1.schema_defs = v1
                    .schema_defs
                    .map(|held| HeldSchemaDefs::Schemas(held.into_schema_defs()));
                DataContract::V1(v1)
            }
            contract => contract,
        }
    }
}

impl DataContract {
    /// Whether the two are the same contract, whichever form each holds its declaration in.
    /// Two contracts that hold it in the same form are compared as they are (`==`). A contract
    /// read back from state stored as definitions (from protocol version 16) holds definitions,
    /// and one built from JSON schemas holds schemas: the two are never equal as held, and are
    /// the same contract when the schemas read as the definitions
    /// ([`DocumentType::declares_the_same_as`], and the `$defs` likewise) and every other field
    /// is equal. A schema that does not read as a definition is no definition's. Nothing is
    /// written back.
    pub fn declares_the_same_as(&self, other: &Self, platform_version: &PlatformVersion) -> bool {
        // Two contracts held in one form are the same contract when they are equal, and only
        // then: reading two schemas as definitions would take a schema and another way of
        // writing it (a property type shorthand and its long form) for one declaration
        if self.is_held_as_definitions() == other.is_held_as_definitions() {
            return self == other;
        }
        match (
            self.holding_definitions(platform_version),
            other.holding_definitions(platform_version),
        ) {
            (Some(this), Some(other)) => this == other,
            _ => false,
        }
    }

    /// This contract holding typed definitions and no JSON schema: itself when it holds
    /// definitions already, and otherwise the same contract with each schema it holds read as
    /// the definition it declares. `None` for a schema that does not read as a definition.
    pub(in crate::data_contract) fn holding_definitions(
        &self,
        platform_version: &PlatformVersion,
    ) -> Option<Self> {
        let mut contract = self.clone();
        let DataContract::V1(v1) = &mut contract else {
            // The structure of protocol versions 1 to 8 holds no definitions
            return self.document_types().is_empty().then_some(contract);
        };
        for document_type in v1.document_types.values_mut() {
            if document_type.definition().is_none() {
                *document_type = document_type.holding_its_definition(platform_version)?;
            }
        }
        if let Some(HeldSchemaDefs::Schemas(schema_defs)) = &v1.schema_defs {
            v1.schema_defs = Some(HeldSchemaDefs::from(schema_definitions_read_from(
                schema_defs,
                platform_version,
            )?));
        }
        Some(contract)
    }
}

/// `schema_defs`, a contract's `$defs`, read as definitions, `None` where they do not read.
#[cfg(feature = "json-conversion")]
fn schema_definitions_read_from(
    schema_defs: &BTreeMap<DefinitionName, Value>,
    platform_version: &PlatformVersion,
) -> Option<SchemaDefinitions> {
    SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version).ok()
}

/// `$defs` are read as definitions with the `json-conversion` feature only.
#[cfg(not(feature = "json-conversion"))]
fn schema_definitions_read_from(
    _schema_defs: &BTreeMap<DefinitionName, Value>,
    _platform_version: &PlatformVersion,
) -> Option<SchemaDefinitions> {
    None
}
