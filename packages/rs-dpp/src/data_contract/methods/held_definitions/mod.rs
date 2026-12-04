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
#[cfg(feature = "json-conversion")]
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::DataContract;
#[cfg(feature = "json-conversion")]
use platform_version::version::PlatformVersion;
#[cfg(feature = "json-conversion")]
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

#[cfg(feature = "json-conversion")]
impl DataContract {
    /// Whether the two are the same contract, whichever form each holds its declaration in.
    ///
    /// A contract read back from state stored as definitions (from protocol version 16) holds
    /// definitions, and one built from JSON schemas holds schemas. A contract can also hold
    /// some of its document types as definitions and some as schemas: a client that replaces
    /// one schema of a contract it fetched (`set_document_schema`) holds that type's schema
    /// beside the definitions of the others. So the two are compared by the form each part is
    /// held in:
    ///
    /// * the two have the same document types by name, and each is the same type as the one
    ///   of that name in the other ([`DocumentType::declares_the_same_as`]): compared as held
    ///   (`==`) where both hold a schema or both a definition, and otherwise with the schema
    ///   read as the definition it declares;
    /// * their `$defs` are the same: compared as held where both hold schemas or both
    ///   definitions, and otherwise with the schemas read as definitions;
    /// * every other field is equal.
    ///
    /// Two contracts that hold every part in the same form are therefore the same contract
    /// exactly when they are equal (`==`): reading two schemas as definitions would take a
    /// schema and another way of writing it (a property type shorthand and its long form)
    /// for one declaration, which is not what two contracts holding those schemas declare. A
    /// schema that does not read as a definition is no definition's. Nothing is written back.
    ///
    /// Compiled with the `json-conversion` feature, which reads a schema as a definition: a
    /// build without it cannot tell two forms apart, and has no answer to give.
    pub fn declares_the_same_as(&self, other: &Self, platform_version: &PlatformVersion) -> bool {
        let (DataContract::V1(this), DataContract::V1(that)) = (self, other) else {
            // The structure of protocol versions 1 to 8 holds schemas alone
            return self == other;
        };
        this.document_types.len() == that.document_types.len()
            && this.document_types.iter().zip(&that.document_types).all(
                |((name, document_type), (other_name, other_document_type))| {
                    name == other_name
                        && document_type.declares_the_same_as(other_document_type, platform_version)
                },
            )
            && same_schema_defs(
                this.schema_defs.as_ref(),
                that.schema_defs.as_ref(),
                platform_version,
            )
            && without_its_declarations(this) == without_its_declarations(that)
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
            v1.schema_defs = Some(HeldSchemaDefs::of_definitions(
                SchemaDefinitions::try_from_schema_defs(schema_defs, platform_version).ok()?,
            ));
        }
        Some(contract)
    }
}

/// Whether the `$defs` of two contracts are the same, in the forms they are held in: as held
/// where both are schemas or both definitions, and otherwise with the schemas read as
/// definitions. `$defs` that do not read as definitions are no definitions'.
#[cfg(feature = "json-conversion")]
fn same_schema_defs(
    schema_defs: Option<&HeldSchemaDefs>,
    other: Option<&HeldSchemaDefs>,
    platform_version: &PlatformVersion,
) -> bool {
    match (schema_defs, other) {
        (Some(HeldSchemaDefs::Schemas(schemas)), Some(HeldSchemaDefs::Definitions(held)))
        | (Some(HeldSchemaDefs::Definitions(held)), Some(HeldSchemaDefs::Schemas(schemas))) => {
            SchemaDefinitions::try_from_schema_defs(schemas, platform_version)
                .is_ok_and(|read| read == *held.definitions())
        }
        (schema_defs, other) => schema_defs == other,
    }
}

/// `contract` without what it declares: every field but its document types and its `$defs`,
/// which [`DataContract::declares_the_same_as`] compares in the forms they are held in. Each
/// field is named, so a field added to the contract is compared too or does not compile.
#[cfg(feature = "json-conversion")]
fn without_its_declarations(contract: &DataContractV1) -> DataContractV1 {
    let DataContractV1 {
        id,
        version,
        owner_id,
        document_types: _,
        config,
        schema_defs: _,
        created_at,
        updated_at,
        created_at_block_height,
        updated_at_block_height,
        created_at_epoch,
        updated_at_epoch,
        groups,
        tokens,
        keywords,
        description,
    } = contract;
    DataContractV1 {
        id: *id,
        version: *version,
        owner_id: *owner_id,
        document_types: BTreeMap::new(),
        config: config.clone(),
        schema_defs: None,
        created_at: *created_at,
        updated_at: *updated_at,
        created_at_block_height: *created_at_block_height,
        updated_at_block_height: *updated_at_block_height,
        created_at_epoch: *created_at_epoch,
        updated_at_epoch: *updated_at_epoch,
        groups: groups.clone(),
        tokens: tokens.clone(),
        keywords: keywords.clone(),
        description: description.clone(),
    }
}
