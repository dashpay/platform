//! What the activation of protocol version 16 makes of a contract stored before it.
//!
//! Through protocol version 15 a node stores a contract with the JSON schemas of its document
//! types: alone (format versions 0 and 1), or beside the document types compiled from them
//! (format version 2). From protocol version 16 a contract registered or updated is stored as
//! its typed definitions alone (format version 3). The first block of protocol version 16
//! rewrites the contracts already in state, every revision a contract keeping its history
//! holds included, and [`DataContract::stored_bytes_as_definitions`] says what one of them is
//! rewritten to.
//!
//! A stored contract is rewritten only when its definitions give a node the contract its
//! stored bytes give it: every document type compiles to the same stored form, what its
//! documents are checked against included, and every other field is equal. A schema
//! registered under earlier rules may read as no definition, or as one the typed readers do
//! not read as the schema readers read the schema. Such a contract is kept in the bytes it is
//! stored in ([`ContractKeptAsStored`]), and a node goes on reading it from its schemas, as it
//! does before the rewrite. Nothing a stored contract holds makes the rewrite fail: every
//! outcome is a pure function of the stored bytes and the protocol version, so every node
//! decides the same.

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::property_names::{CONTAINS, REF};
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::{is_transient, DocumentPropertyType, DocumentType};
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use platform_value::Value;
use thiserror::Error;

/// What the rewrite of stored contracts to typed definitions makes of one stored contract
/// ([`DataContract::stored_bytes_as_definitions`]).
#[derive(Debug, Clone, PartialEq)]
pub enum StoredContractAsDefinitions {
    /// The contract is stored as its typed definitions already (format version 3): there is
    /// nothing to rewrite.
    AlreadyDefinitions,
    /// The bytes to store in place of the ones given: the contract in format version 3, which
    /// a node reads back as the contract the given bytes hold.
    Rewritten(Vec<u8>),
    /// The contract stays in the bytes it is stored in, for the reason given.
    Kept(ContractKeptAsStored),
}

/// Why a stored contract is not rewritten to its typed definitions, and stays in the bytes it
/// is stored in.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum ContractKeptAsStored {
    /// The stored bytes do not decode as a contract.
    #[error("the stored bytes do not decode as a contract: {0}")]
    DoesNotDecode(String),

    /// The stored bytes decode, and no contract is read from them at this protocol version.
    #[error("no contract is read from the stored bytes: {0}")]
    DoesNotLoad(String),

    /// An integer property of the contract is given no name for the type it is stored as: its
    /// bounds are ones the schema parser reads no type from, or its schemas, with the types
    /// named, build no contract.
    #[error("an integer property of the contract names no type it is stored as: {0}")]
    NamesNoIntegerType(String),

    /// A schema of the contract, a document type's or one of its `$defs`, reads as no typed
    /// definition.
    #[error("a schema of the contract reads as no typed definition: {0}")]
    ReadsAsNoDefinition(String),

    /// The definitions do not encode, or no contract is read back from what they encode to.
    #[error("no contract is read back from its typed definitions: {0}")]
    DefinitionsDoNotBuild(String),

    /// A client reading a proof builds no contract from the definitions' bytes: it holds
    /// bytes nothing has authenticated yet to bounds a node reading its own state does not
    /// apply ([`DataContract::try_from_unauthenticated_stored_format`]), among them the walk
    /// of registration, which a contract registered under earlier rules may not pass.
    #[error("a client reading a proof builds no contract from its typed definitions: {0}")]
    NotReadFromAProof(String),

    /// A document type built from its definition does not compile to what the one read from
    /// the stored bytes compiles to, or one of the two does not compile.
    #[error("the document type {document_type} is another one built from its definition{}", .error.as_ref().map(|error| format!(": {error}")).unwrap_or_default())]
    BuildsAnotherDocumentType {
        /// The name of the document type.
        document_type: String,
        /// The error of compiling one of the two, where one did not compile.
        error: Option<String>,
    },

    /// The contract read back from its definitions differs from the one read from the stored
    /// bytes outside what its document types compile to: in the document types it has, in
    /// its `$defs`, or in another field.
    #[error("the contract read back from its typed definitions is another contract")]
    HoldsAnotherContract,

    /// The rules of registration admit the contract read from its schemas and refuse it read
    /// from its definitions. They were written for schemas first, and hold a definition to
    /// more in places: the `$defs` of a contract with no document type are checked as
    /// definitions and not as schemas. A client that reads a contract under full validation
    /// would be refused the contract it read before the rewrite.
    #[error(
        "the rules of registration admit the contract from its schemas and refuse it from its \
         typed definitions: {0}"
    )]
    RefusedFromDefinitionsUnderRegistrationRules(String),

    /// The contract read back from its definitions is not stored in the bytes written for it,
    /// or is not stored at all.
    #[error("the contract read back from its typed definitions is not stored as it was rewritten{}", .0.as_ref().map(|error| format!(": {error}")).unwrap_or_default())]
    NotStoredAsRewritten(Option<String>),

    /// The contract's definitions take more bytes than a stored contract may.
    #[error("its typed definitions take {size} bytes, and a stored contract at most {max_size}")]
    PastSerializedSizeCap {
        /// The bytes the contract's definitions are stored in.
        size: u64,
        /// `max_serialized_size`.
        max_size: u64,
    },

    /// The contract's definitions, with the document types they build compiled, take more
    /// bytes than a stored contract may build to.
    #[error(
        "its typed definitions and the document types they build compile to {size} bytes, and \
         a stored contract to at most {max_size}"
    )]
    PastCompiledSizeCap {
        /// The bytes of the definitions and of the compiled document types.
        size: u64,
        /// `max_compiled_contract_size`.
        max_size: u64,
    },

    /// With its integer types named, the contract would refuse a document it accepts as it
    /// is stored. A property that names its type holds a value to the range of the type,
    /// which is what its stored form held it to already; a value that is never stored was
    /// held to no range, and naming a type would give it one. That is a transient integer
    /// property, whose value is dropped before the document is stored, and a `contains`
    /// reading a definition of the contract through a `$ref`, which matches elements and
    /// stores none.
    #[error("with its integer types named the contract would refuse documents it accepts: {0}")]
    NamedTypesRefuseAcceptedDocuments(String),
}

impl DataContract {
    /// What the rewrite of stored contracts to typed definitions, which the first block of
    /// protocol version 16 runs, makes of the contract a node stores as `stored`.
    ///
    /// A contract in format version 0, 1 or 2 is rewritten to format version 3 when all of
    /// this holds, checked in this order, and is otherwise kept as stored with the first that
    /// does not ([`ContractKeptAsStored`]):
    ///
    /// 1. The bytes decode, and a contract is read from them as a node reads its state.
    /// 2. Each of its schemas reads as a typed definition, once each integer property names
    ///    the type the contract stores it as ([`DataContract::naming_integer_types`]): a
    ///    schema stored before this version says `"type": "integer"` and leaves the type to
    ///    its bounds, and a definition names it.
    /// 3. The definitions' bytes are within `max_serialized_size`, which needs nothing
    ///    built and comes before anything is. They are not held to the bytes of `stored`.
    ///    Definitions take about half the bytes of the schemas they stand for, and more only
    ///    where there is next to nothing to declare: a contract with no document type whose
    ///    `$defs` are empty takes one byte more. The rewrite keeps the storage flags of the
    ///    element a contract is stored in and charges and refunds nothing, for the bytes it
    ///    frees as for a byte it adds.
    /// 4. A client reading a proof builds a contract from the definitions
    ///    ([`DataContract::try_from_unauthenticated_stored_format`]): a contract a node
    ///    stores is one a proof of it can be read with. That build stops once the document
    ///    types compile to more than a node stores, so it comes before the next, which
    ///    builds them all.
    /// 5. A node reads a contract back from the definitions' bytes.
    /// 6. Each document type of the contract read back compiles to what the one of the
    ///    stored contract compiles to, in the stored form of a document type, which holds
    ///    everything a node derives from a declaration: properties, indexes, rules, and what
    ///    the type's documents are checked against. A property is stored as the same type in
    ///    both, which the definition names and the stored schema left to its bounds; what
    ///    the documents are checked against differs in that name alone, which is compared as
    ///    the `integer` the stored schema wrote. The name holds a value to the range of the
    ///    type it is stored as, outside which no document could be stored. The constraints of a typed array's
    ///    elements (`minimum`, `maximum`, `enum`) are compared as the numbers they are: a
    ///    schema may hold the bound of unsigned elements as a signed integer, where a
    ///    definition holds a number of zero or more as unsigned, and nothing reads the kind.
    /// 7. The two are the same contract in every other field
    ///    ([`DataContract::declares_the_same_as`]).
    /// 8. A reader that applies the rules of registration, as a client reading under full
    ///    validation does, is not refused from the definitions a contract it read from the
    ///    schemas.
    /// 9. Storing the contract read back gives the bytes written, and with its document
    ///    types compiled it is within `max_compiled_contract_size`: a contract stored before
    ///    protocol version 15 was never held to that size.
    ///
    /// No step returns an error for what a stored contract holds: a contract is rewritten or
    /// kept. The one error is a `platform_version` that does not store a contract as typed
    /// definitions (`contract_storage_serialization_version` other than 3), where there is
    /// nothing to rewrite to.
    pub fn stored_bytes_as_definitions(
        stored: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<StoredContractAsDefinitions, ProtocolError> {
        let storage_version = platform_version
            .dpp
            .contract_versions
            .contract_storage_serialization_version;
        if storage_version != 3 {
            return Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::stored_bytes_as_definitions".to_string(),
                known_versions: vec![3],
                received: storage_version,
            });
        }
        Ok(match rewritten(stored, platform_version) {
            Ok(Some(bytes)) => StoredContractAsDefinitions::Rewritten(bytes),
            Ok(None) => StoredContractAsDefinitions::AlreadyDefinitions,
            Err(kept) => StoredContractAsDefinitions::Kept(kept),
        })
    }
}

/// What `named`, the contract `loaded` with its integer types named, holds to the range of
/// an integer type though its value is never stored, so that `loaded` holds it to none: the
/// first transient integer property, or the first `contains` that reads a definition of the
/// contract the naming changed. `None` where there is neither, or nothing was named.
fn value_never_stored_given_a_range(loaded: &DataContract, named: &DataContract) -> Option<String> {
    let schemas = loaded.document_schemas();
    let named_schemas = named.document_schemas();
    let definitions_named = loaded.schema_defs() != named.schema_defs();
    if !definitions_named && schemas == named_schemas {
        return None;
    }
    for (name, document_type) in loaded.document_types() {
        let transient_integer =
            document_type
                .flattened_properties()
                .iter()
                .find(|(path, property)| {
                    is_stored_as_integers(&property.property_type)
                        && is_transient(document_type.as_ref(), path)
                });
        if let Some((path, _)) = transient_integer {
            return Some(format!(
                "`{path}` of document type {name} is a transient integer property"
            ));
        }
    }
    if definitions_named {
        let reading_a_definition = schemas
            .iter()
            .map(|(name, schema)| (format!("document type {name}"), *schema))
            .chain(
                loaded
                    .schema_defs()
                    .into_iter()
                    .flatten()
                    .map(|(name, definition)| (format!("the definition {name}"), definition)),
            )
            .find(|(_, schema)| contains_reads_a_reference(schema));
        if let Some((holder, _)) = reading_a_definition {
            return Some(format!(
                "a `contains` of {holder} reads a definition of the contract through a `$ref`"
            ));
        }
    }
    None
}

/// Whether a property of `property_type` is stored as an integer a schema names, or as a
/// typed array of them.
fn is_stored_as_integers(property_type: &DocumentPropertyType) -> bool {
    match property_type {
        DocumentPropertyType::TypedArray(array) => array.item_type.integer_type_name().is_some(),
        other => other.integer_type_name().is_some(),
    }
}

/// Whether `schema` holds a `contains` with a `$ref` anywhere inside it. Walked without
/// recursion: a stored schema was loaded, and is as deep as it was registered.
fn contains_reads_a_reference(schema: &Value) -> bool {
    let mut to_visit = vec![(schema, false)];
    while let Some((value, inside_contains)) = to_visit.pop() {
        match value {
            Value::Map(entries) => {
                for (key, member) in entries {
                    let key = key.as_text();
                    if inside_contains && key == Some(REF) {
                        return true;
                    }
                    to_visit.push((member, inside_contains || key == Some(CONTAINS)));
                }
            }
            Value::Array(items) => {
                to_visit.extend(items.iter().map(|item| (item, inside_contains)));
            }
            _ => {}
        }
    }
    false
}

/// The bytes `stored` is rewritten to, `None` for a contract stored as definitions already.
fn rewritten(
    stored: &[u8],
    platform_version: &PlatformVersion,
) -> Result<Option<Vec<u8>>, ContractKeptAsStored> {
    let (format, _): (DataContractInSerializationFormat, usize) =
        bincode::borrow_decode_from_slice(stored, PLATFORM_BINCODE_CONFIG)
            .map_err(|error| ContractKeptAsStored::DoesNotDecode(error.to_string()))?;
    if matches!(format, DataContractInSerializationFormat::V3(_)) {
        return Ok(None);
    }
    let loaded = DataContract::try_from_platform_versioned(
        format.clone(),
        false,
        &mut vec![],
        platform_version,
    )
    .map_err(|error| ContractKeptAsStored::DoesNotLoad(error.to_string()))?;

    // The contract with each integer property naming the type it is stored as, which a
    // definition holds and a schema stored before this version left to its bounds
    let named = loaded
        .naming_integer_types(platform_version)
        .map_err(|error| ContractKeptAsStored::NamesNoIntegerType(error.to_string()))?;
    if let Some(narrowed) = value_never_stored_given_a_range(&loaded, &named) {
        return Err(ContractKeptAsStored::NamedTypesRefuseAcceptedDocuments(
            narrowed,
        ));
    }
    let definitions = DataContractInSerializationFormatV3::try_from_data_contract_for_storage(
        &named,
        platform_version,
    )
    .map_err(|error| ContractKeptAsStored::ReadsAsNoDefinition(error.to_string()))?;
    let definitions = DataContractInSerializationFormat::V3(definitions);
    let bytes = bincode::encode_to_vec(&definitions, PLATFORM_BINCODE_CONFIG)
        .map_err(|error| ContractKeptAsStored::DefinitionsDoNotBuild(error.to_string()))?;

    // The limit on the bytes comes first: it needs nothing built
    let max_serialized_size = u64::from(platform_version.dpp.contract_versions.max_serialized_size);
    if bytes.len() as u64 > max_serialized_size {
        return Err(ContractKeptAsStored::PastSerializedSizeCap {
            size: bytes.len() as u64,
            max_size: max_serialized_size,
        });
    }
    // Then the build that stops once the document types compile past what a node stores,
    // before the one that builds them all: a contract stored before protocol version 15 was
    // held to no such size
    DataContract::try_from_unauthenticated_stored_format(definitions.clone(), platform_version)
        .map_err(|error| ContractKeptAsStored::NotReadFromAProof(error.to_string()))?;
    let read_back = DataContract::versioned_deserialize_trusted(&bytes, false, platform_version)
        .map_err(|error| ContractKeptAsStored::DefinitionsDoNotBuild(error.to_string()))?;

    for (name, document_type) in loaded.document_types() {
        let another =
            |error: Option<ProtocolError>| ContractKeptAsStored::BuildsAnotherDocumentType {
                document_type: name.clone(),
                error: error.map(|error| error.to_string()),
            };
        let Some(read_back_type) = read_back.document_types().get(name) else {
            return Err(ContractKeptAsStored::HoldsAnotherContract);
        };
        // The type read back names its integer types, where the stored one wrote `integer`,
        // and its validator is built by the generation that reads those names, where one
        // stored compiled at protocol version 15 keeps the generation before: what the
        // documents of each are checked against is compared with the names read as
        // `integer`, by either generation
        let compiled = DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            loaded.contract_definitions(),
            platform_version,
        )
        .and_then(DocumentTypeInSerializationFormat::with_integer_type_names_as_integer)
        .map_err(|error| another(Some(error)))?;
        let read_back_compiled = DocumentTypeInSerializationFormat::try_from_document_type(
            read_back_type.as_ref(),
            read_back.contract_definitions(),
            platform_version,
        )
        .and_then(DocumentTypeInSerializationFormat::with_integer_type_names_as_integer)
        .map_err(|error| another(Some(error)))?;
        if read_back_compiled != compiled {
            // A number among the constraints of a typed array's elements is the same one in
            // whichever kind of integer the schema and the definition hold it. Few contracts
            // declare one in two kinds, so the types are compiled again for those alone
            let compiled_in_one_kind = |document_type: &DocumentType, contract: &DataContract| {
                DocumentTypeInSerializationFormat::try_from_document_type(
                    document_type
                        .clone()
                        .with_element_constraint_integers_in_one_kind()
                        .as_ref(),
                    contract.contract_definitions(),
                    platform_version,
                )
                .and_then(DocumentTypeInSerializationFormat::with_integer_type_names_as_integer)
                .map_err(|error| another(Some(error)))
            };
            if compiled_in_one_kind(read_back_type, &read_back)?
                != compiled_in_one_kind(document_type, &loaded)?
            {
                return Err(another(None));
            }
        }
    }
    // Against the stored contract with its integer types named: a schema that leaves one to
    // its bounds reads as no definition
    if !read_back.declares_the_same_as(&named, platform_version) {
        return Err(ContractKeptAsStored::HoldsAnotherContract);
    }

    // The definitions are read under the rules of registration first: most contracts pass,
    // and only one that does not has its schemas read under them too
    if let Err(refusal) =
        DataContract::try_from_platform_versioned(definitions, true, &mut vec![], platform_version)
    {
        let admitted_from_schemas = DataContract::try_from_platform_versioned(
            format.into_schema_form(),
            true,
            &mut vec![],
            platform_version,
        )
        .is_ok();
        if admitted_from_schemas {
            return Err(
                ContractKeptAsStored::RefusedFromDefinitionsUnderRegistrationRules(
                    refusal.to_string(),
                ),
            );
        }
    }

    // The bytes are the ones Drive stores for the contract read back, and the size they are
    // measured at with the compiled document types, which the bounded build only bounded
    // from below, is within the cap
    let stored_again = read_back
        .serialize_to_storage_bytes_with_capped_sizes(platform_version)
        .map_err(|error| ContractKeptAsStored::NotStoredAsRewritten(Some(error.to_string())))?;
    if stored_again.bytes != bytes {
        return Err(ContractKeptAsStored::NotStoredAsRewritten(None));
    }
    if let Some(max_compiled_size) = platform_version
        .system_limits
        .max_compiled_contract_size
        .map(u64::from)
        .filter(|max_compiled_size| stored_again.compiled_size as u64 > *max_compiled_size)
    {
        return Err(ContractKeptAsStored::PastCompiledSizeCap {
            size: stored_again.compiled_size as u64,
            max_size: max_compiled_size,
        });
    }
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests;
