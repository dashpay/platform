//! Contract update validation for a contract held as typed definitions: the result
//! [`DataContract::validate_update`] generation 2 gives on two contracts holding the schemas
//! their definitions write back to, with no schema read.
//!
//! The steps are generation 2's, in its order, so an update breaking several rules is refused
//! by the same one. A step that reads the parsed contracts is the step itself, called here as
//! its generation calls it. A step that reads what a contract is written as has a form that
//! reads the definitions the contract was built from:
//!
//! * each document type the contract has, against the same type of the update, through the
//!   document type's dispatcher, whose generation 3 reads two types held as definitions from
//!   them
//!   ([`DocumentTypeRef::validate_update`](crate::data_contract::document_type::DocumentTypeRef));
//! * the contract's `$defs`, compared keyword by keyword
//!   ([`SchemaDefinitions::incompatible_changes_to`]);
//! * the `required` lists of what the contract gains, through
//!   [`DataContract::validate_gained_requirements`], whose generation 1 reads them from the
//!   definitions
//!   ([`DocumentTypeRef::first_unmeetable_gained_requirement_of_definitions`](crate::data_contract::document_type::DocumentTypeRef));
//! * the order an object lists its members in ([`DefinitionMemberPositionOrder`]).
//!
//! One step of generation 2 has no form here. It refuses an update of a contract whose stored
//! schema names a key twice in one object (`validate_update_stored_schemas_repeat_no_key`), and
//! a definition cannot: a group of keywords holds each once, and a map of names is refused,
//! where it is read or decoded, when it names one twice.

#[cfg(all(test, feature = "json-conversion", feature = "system_contracts"))]
mod tests;

use crate::block::block_info::BlockInfo;
use crate::consensus::basic::data_contract::{
    DataContractInvalidRequiredFieldsUpdateError, IncompatibleDataContractSchemaError,
};
use crate::consensus::state::data_contract::document_type_update_error::DocumentTypeUpdateError;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::schema::DefinitionMemberPositionOrder;
use crate::data_contract::document_type::typed_update_rule::refuses;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::{DataContract, DocumentName};
use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// The typed definitions a contract was built from: those of its document types, by name, and
/// its `$defs`.
#[derive(Debug, Clone, Copy)]
pub struct DataContractDefinitions<'a> {
    /// The definition of each document type, by name.
    document_definitions: DocumentDefinitions<'a>,
    /// The definitions the document types refer to (`$defs`).
    pub definitions: Option<&'a SchemaDefinitions>,
}

/// Where the definition of each document type is found.
#[derive(Debug, Clone, Copy)]
enum DocumentDefinitions<'a> {
    /// In a map of them, as a contract in format version 3 holds them.
    Given(&'a BTreeMap<DocumentName, DocumentTypeDefinition>),
    /// In the document types of a contract held as definitions, each holding its own.
    Held(&'a BTreeMap<DocumentName, DocumentType>),
}

impl<'a> DataContractDefinitions<'a> {
    /// The definitions of a contract as a map holds them: `document_definitions`, those of its
    /// document types by name, and `definitions`, its `$defs`.
    pub fn new(
        document_definitions: &'a BTreeMap<DocumentName, DocumentTypeDefinition>,
        definitions: Option<&'a SchemaDefinitions>,
    ) -> Self {
        Self {
            document_definitions: DocumentDefinitions::Given(document_definitions),
            definitions,
        }
    }

    /// The definitions of a contract held as definitions: those `document_types`, its document
    /// types, hold, and `definitions`, its `$defs`
    /// ([`DataContract::held_definitions`]).
    pub(in crate::data_contract) fn held_by(
        document_types: &'a BTreeMap<DocumentName, DocumentType>,
        definitions: Option<&'a SchemaDefinitions>,
    ) -> Self {
        Self {
            document_definitions: DocumentDefinitions::Held(document_types),
            definitions,
        }
    }

    /// The definition of the document type `name`, `None` for a name the contract has no
    /// document type of.
    pub fn document_definition(&self, name: &str) -> Option<&'a DocumentTypeDefinition> {
        match self.document_definitions {
            DocumentDefinitions::Given(document_definitions) => document_definitions.get(name),
            DocumentDefinitions::Held(document_types) => document_types
                .get(name)
                .and_then(|document_type| document_type.as_ref().definition()),
        }
    }

    /// The definition the document type `name` was built from. Every document type of a
    /// contract built from definitions has one, so a name without one is the caller's error,
    /// not the contract's.
    fn of_document_type(&self, name: &str) -> Result<&'a DocumentTypeDefinition, ProtocolError> {
        self.document_definition(name).ok_or_else(|| {
            ProtocolError::CorruptedCodeExecution(format!(
                "document type \"{name}\" was built from no definition of the contract"
            ))
        })
    }
}

impl DataContract {
    /// Verifies that the update of this contract to `new_data_contract` is valid, as
    /// [`validate_update`](super::DataContractUpdateValidationMethodsV0::validate_update)
    /// generation 2 does, for two contracts held as the definitions they were built from.
    ///
    /// The two contracts are held as the definitions given
    /// ([`DataContract::held_definitions`]): the steps that judge a document type and what
    /// the contract gains go through their own dispatchers, which read the definition each
    /// document type holds.
    ///
    /// # Parameters
    ///
    /// - `definitions`: the definitions this contract, the one stored, holds.
    /// - `new_data_contract`: the contract the update writes, built under full validation.
    /// - `new_definitions`: the definitions `new_data_contract` holds.
    /// - `block_info`: the block the update is judged in.
    ///
    /// # Returns
    ///
    /// The first step's refusal, or a valid result; an error for a document type that has no
    /// definition among those given, and for a value of a definition that does not write.
    pub(crate) fn validate_update_from_definitions(
        &self,
        definitions: DataContractDefinitions,
        new_data_contract: &DataContract,
        new_definitions: DataContractDefinitions,
        block_info: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        // Generation 2 first refuses a stored schema that names a key twice. A definition
        // names none twice, so that step has no form here (see the module documentation)

        // The steps of generation 0
        let result = self.validate_update_ownership_and_version(new_data_contract);
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_config(new_data_contract, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_existing_document_types_from_definitions(
            definitions,
            new_data_contract,
            new_definitions,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }

        let result =
            self.validate_update_definitions(definitions.definitions, new_definitions.definitions)?;
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_groups(new_data_contract);
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_tokens(new_data_contract, block_info);
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_keywords(new_data_contract, platform_version);
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_description(new_data_contract, platform_version);
        if !result.is_valid() {
            return Ok(result);
        }

        // The steps generation 1 adds
        let result = self.validate_update_new_document_types_required_since(new_data_contract);
        if !result.is_valid() {
            return Ok(result);
        }

        let result = self.validate_update_new_tokens_pre_programmed_amounts(
            new_data_contract,
            platform_version,
        )?;
        if !result.is_valid() {
            return Ok(result);
        }

        // The steps generation 2 adds. Through the dispatcher, so the version table selects
        // the rule: for a contract held as definitions its generation 1 reads the lists from
        // them, and a version without the rule refuses nothing
        let result =
            new_data_contract.validate_gained_requirements(Some(self), platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        self.validate_update_member_position_order_of_definitions(
            definitions,
            new_data_contract,
            new_definitions,
            platform_version,
        )
    }

    /// `validate_update_existing_document_types` for contracts held as definitions: a document
    /// type is never removed, and each is judged against the same type of the update, through
    /// the document type's own dispatcher ([`DocumentTypeRef::validate_update`](crate::data_contract::document_type::DocumentTypeRef)),
    /// so the version table selects its rules: generation 3 judges two types that hold their
    /// definitions by the typed rules.
    fn validate_update_existing_document_types_from_definitions(
        &self,
        definitions: DataContractDefinitions,
        new_data_contract: &DataContract,
        new_definitions: DataContractDefinitions,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        for (document_type_name, old_document_type) in self.document_types() {
            // Make sure that existing document aren't removed
            let Some(new_document_type) =
                new_data_contract.document_type_optional_for_name(document_type_name)
            else {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DocumentTypeUpdateError::new(
                        self.id(),
                        document_type_name,
                        "document type can't be removed",
                    )
                    .into(),
                ));
            };

            // Each type of two contracts held as definitions holds its own: one that does
            // not is the caller's error, and is not left to the rules of a type of schemas
            definitions.of_document_type(document_type_name)?;
            new_definitions.of_document_type(document_type_name)?;

            // Validate document type update rules
            let validate_update_result = old_document_type.as_ref().validate_update(
                new_document_type,
                new_data_contract.version(),
                platform_version,
            )?;

            if !validate_update_result.is_valid() {
                return Ok(SimpleConsensusValidationResult::new_with_errors(
                    validate_update_result.errors,
                ));
            }
        }

        Ok(SimpleConsensusValidationResult::new())
    }

    /// `validate_update_schema_defs` for contracts held as definitions: `$defs` may not be
    /// removed, and changed `$defs` must remain compatible with previously created data.
    fn validate_update_definitions(
        &self,
        definitions: Option<&SchemaDefinitions>,
        new_definitions: Option<&SchemaDefinitions>,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let Some(definitions) = definitions else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        // If the new contract has no `$defs`, they were removed and compatibility is broken
        if refuses(new_definitions.is_none()) {
            return Ok(SimpleConsensusValidationResult::new_with_error(
                IncompatibleDataContractSchemaError::new(
                    self.id(),
                    "remove".to_string(),
                    "/$defs".to_string(),
                )
                .into(),
            ));
        }
        let Some(new_definitions) = new_definitions.filter(|new| *new != definitions) else {
            return Ok(SimpleConsensusValidationResult::new());
        };
        // A document type keeps each `$ref` it has, so definitions that stay compatible keep
        // the document types compatible
        let errors = definitions
            .incompatible_changes_to(new_definitions)?
            .into_iter()
            .map(|operation| {
                IncompatibleDataContractSchemaError::new(self.id(), operation.name, operation.path)
                    .into()
            })
            .collect();
        Ok(SimpleConsensusValidationResult::new_with_errors(errors))
    }

    /// [`Self::validate_gained_requirements`] of this contract, held as `definitions`, against
    /// `stored`, the contract before the update, or `None` for a contract being registered.
    pub(in crate::data_contract) fn validate_gained_requirements_of_definitions(
        &self,
        definitions: DataContractDefinitions,
        stored: Option<&DataContract>,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let contract_definitions = definitions
            .definitions
            .map(|SchemaDefinitions::V0(definitions)| definitions);
        for (name, document_type) in self.document_types() {
            let stored_type = stored
                .and_then(|stored| stored.document_types().get(name))
                .map(DocumentType::as_ref);
            let DocumentTypeDefinition::V0(definition) = definitions.of_document_type(name)?;
            if let Some(details) = document_type
                .as_ref()
                .first_unmeetable_gained_requirement_of_definitions(
                    definition,
                    stored_type,
                    contract_definitions,
                    self.version(),
                )
            {
                return Ok(SimpleConsensusValidationResult::new_with_error(
                    DataContractInvalidRequiredFieldsUpdateError::new(name.clone(), details).into(),
                ));
            }
        }
        Ok(SimpleConsensusValidationResult::new())
    }

    /// `validate_update_member_position_order` for contracts held as definitions.
    fn validate_update_member_position_order_of_definitions(
        &self,
        definitions: DataContractDefinitions,
        new_data_contract: &DataContract,
        new_definitions: DataContractDefinitions,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError> {
        let judge = DefinitionMemberPositionOrder::for_update(
            definitions.definitions,
            new_definitions.definitions,
            platform_version,
        );
        for name in new_data_contract.document_types().keys() {
            let old_definition = definitions.document_definition(name);
            if let Some(error) = judge.first_error_of_updated_document_type(
                old_definition,
                new_definitions.of_document_type(name)?,
            ) {
                return Ok(self.member_position_order_refusal(error, Some(name)));
            }
        }
        if let Some((_, error)) = judge.first_error_of_updated_definitions() {
            return Ok(self.member_position_order_refusal(error, None));
        }

        Ok(SimpleConsensusValidationResult::new())
    }
}
