//! Builds the document types of a contract from their typed definitions, as
//! `create_document_types_from_document_schemas` builds them from schemas.

mod v0;

use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::{DocumentTypeDefinition, SchemaDefinitions};
use crate::data_contract::document_type::serialized_version::CompiledSizeFloorBudget;
#[cfg(doc)]
use crate::data_contract::document_type::ContestedPatterns;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::{DocumentName, TokenConfiguration, TokenContractPosition};
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_value::Identifier;
use std::collections::BTreeMap;

impl DocumentType {
    /// Builds every document type of the contract `data_contract_id` from its definition in
    /// `document_definitions`, with the contract's `$defs` as `definitions`: the twin of
    /// [`DocumentType::create_document_types_from_document_schemas`], doing for definitions what
    /// it does for schemas, in the same order, and refusing a contract it refuses.
    ///
    /// One difference is deliberate. Under full validation a contract without document types
    /// (one of tokens alone) has its `definitions` checked against the rules a document type
    /// holds them to, and is refused with an `InvalidDocumentTypeDefinitionError` naming no
    /// document type when one breaks them. Schemas are not checked there, so such a contract
    /// registers from schemas and not from definitions. Without the check, the update adding
    /// the contract's first document type could be refused over a definition it does not use.
    /// An empty `definitions` is not checked, as schemas leave it.
    ///
    /// `full_validation` applies the rules of registration; `validation_operations` records
    /// what they cost, the size of each definition billed as the bytes it encodes to
    /// ([`DocumentType::try_from_definition`]).
    ///
    /// `unauthenticated` is the bound of a build from stored bytes nothing has authenticated
    /// yet, a proof's item before the proof is checked against a signed root, and `None` for
    /// every other build: a transition's contract, in a mempool and in a block, and a contract
    /// a node reads from its state. Given one, the document types are built one at a time and
    /// each is counted against it ([`CompiledSizeFloorBudget`]), which stops the build once
    /// they compile to more than a registered contract does, and no pattern of a contested
    /// index is compiled ([`ContestedPatterns::CompiledOnFirstMatch`]). The caller has run the
    /// depth, `$ref` cycle and reference walk of registration on the definitions, which holds
    /// each document type to reaching each of the contract's definitions once, so one
    /// document type is built in time linear in the definitions. No caller asks for it with
    /// `full_validation`, whose rules compile patterns of their own.
    ///
    /// Not present before protocol version 16.
    #[allow(clippy::too_many_arguments)]
    pub fn create_document_types_from_definitions(
        data_contract_id: Identifier,
        data_contract_system_version: u16,
        contract_config_version: u16,
        document_definitions: &BTreeMap<DocumentName, DocumentTypeDefinition>,
        definitions: Option<&SchemaDefinitions>,
        token_configurations: &BTreeMap<TokenContractPosition, TokenConfiguration>,
        data_contact_config: &DataContractConfig,
        full_validation: bool,
        has_tokens: bool,
        unauthenticated: Option<&mut CompiledSizeFloorBudget>,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<String, DocumentType>, ProtocolError> {
        match platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .create_document_types_from_definitions
        {
            Some(0) => DocumentType::create_document_types_from_definitions_v0(
                data_contract_id,
                data_contract_system_version,
                contract_config_version,
                document_definitions,
                definitions,
                token_configurations,
                data_contact_config,
                full_validation,
                has_tokens,
                unauthenticated,
                validation_operations,
                platform_version,
            ),
            Some(version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DocumentType::create_document_types_from_definitions".to_string(),
                known_versions: vec![0],
                received: version,
            }),
            None => Err(ProtocolError::NotSupported(format!(
                "the document types of a contract are not built from typed definitions at \
                 protocol version {}",
                platform_version.protocol_version
            ))),
        }
    }
}
