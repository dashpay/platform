//! The contract a reader builds from stored bytes nothing has authenticated yet.
//!
//! A node reads a stored contract from its own state, and a client from a proof of that
//! state. The client decodes a proof's item before it has checked the proof against a signed
//! root, so the bytes it builds a contract from may be anyone's. A contract stored as typed
//! definitions (format version 3, from protocol version 16) holds no compiled document type:
//! each is built from its definition, and what a build makes of the bytes is not bounded by
//! their length. [`DataContract::try_from_unauthenticated_stored_format`] is the build for
//! such a reader. It refuses bytes no node stored early. It gives two guarantees, and neither
//! is a count of the memory the build uses:
//!
//! * One document type builds no more properties than the contract's definitions declare:
//!   the walk that runs first holds a document type to reaching each definition once, so no
//!   definition is built into one document type twice. The bytes a built property takes are
//!   not the bytes its declaration takes: a property nested in objects is also kept under
//!   its whole dotted path, which the declaration writes one name at a time.
//! * The build stops after the first document type that takes a sum over the cap a stored
//!   contract is held to. The sum is a lower bound of the bytes the document types built so
//!   far compile to, so it stops no contract a node stored. It measures what they would be
//!   stored as, not what they take in memory, and the document type that takes the sum over
//!   the cap is built whole before it is counted.
//!
//! The walk itself reads the contract's definitions once for all its document types, and each
//! document type once: it no longer costs the number of document types times the size of the
//! definitions. Its cost is not the size of the contract alone. Each distinct `$ref` is
//! followed through the names of the maps on its way, so it costs what those maps are wide,
//! and many `$ref`s into a wide map cost their number times its width. Both are within what
//! the caller held the bytes to, `max_serialized_size`. A contract the walk refuses costs one
//! walk more, of the document type at fault with the definitions.
//!
//! A block builds a transition's contract, and a node reads its state, through
//! [`DataContract::try_from_platform_versioned`], as before. A mempool builds a transition's
//! contract without validation too, before a block has validated it, and under the same
//! bound on what it compiles to ([`DataContract::try_from_carried_format_for_mempool`]).

#[cfg(feature = "validation")]
use crate::consensus::basic::data_contract::DataContractCompiledMaxSizeExceededError;
use crate::data_contract::document_type::definition::v0::index::MAX_INDEX_PROPERTIES;
use crate::data_contract::document_type::definition::DocumentTypeDefinition;
use crate::data_contract::document_type::serialized_version::CompiledSizeFloorBudget;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::DataContract;
use crate::validation::operations::ProtocolValidationOperation;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use thiserror::Error;

/// Why a contract was not built from stored bytes nothing has authenticated.
#[derive(Debug, Error)]
pub enum UnauthenticatedContractError {
    /// Its typed definitions fail the depth, `$ref` cycle and reference walk of registration,
    /// which ran before any document type was built from them. Registration ran the same
    /// walk, so no node stored the contract.
    #[error(
        "its typed definitions fail the walk of registration, which ran before any document \
         type was built from them: {0}"
    )]
    DefinitionsWalk(ProtocolError),

    /// An index lists more properties than registration admits, so no node stored the
    /// contract. Nothing was built: a document type's index structure is as deep as its
    /// longest index, and is built, compared and dropped by recursion.
    #[error(
        "the index {index} of its document type {document_type} lists {properties} \
         properties, and a registered index lists at most {max_properties}"
    )]
    IndexListsTooManyProperties {
        /// The document type declaring the index.
        document_type: String,
        /// The index's name.
        index: String,
        /// How many properties it lists.
        properties: usize,
        /// The most a registered index lists.
        max_properties: usize,
    },

    /// The document types built so far compile to more than `max_compiled_contract_size`,
    /// which registration and Drive hold every stored contract to, so no node stored the
    /// contract. The build stopped there.
    #[error(
        "its first {document_types_built} document types compile to at least \
         {compiled_size_floor} bytes, over the {max_compiled_size} bytes the largest \
         registered contract compiles to"
    )]
    BuildsPastCompiledSizeCap {
        /// How many document types were built before the build stopped.
        document_types_built: usize,
        /// A lower bound of the bytes those document types compile to.
        compiled_size_floor: u64,
        /// The most a registered contract compiles to.
        max_compiled_size: u32,
    },

    /// The build's own error, as [`DataContract::try_from_platform_versioned`] gives it.
    #[error(transparent)]
    Build(ProtocolError),
}

impl DataContract {
    /// The contract `value` holds, built without the rules of registration from stored bytes
    /// nothing has authenticated yet: a proof's item, decoded before the proof is checked
    /// against a signed root. The contract built is the one
    /// [`Self::try_from_platform_versioned`] builds from `value` without full validation, or
    /// a refusal of bytes no node stored.
    ///
    /// A contract in format version 0, 1 or 2 is built as it always was: 0 and 1 parse their
    /// schemas, and 2 reads its document types back from their compiled forms, which are in
    /// the bytes and so bounded by them. A contract of schemas stored before protocol version
    /// 15 was held to no compiled size, so it is not held to one here either.
    ///
    /// A contract in format version 3 holds typed definitions alone, and its build is bounded
    /// in four ways:
    ///
    /// 1. The definitions pass the depth, `$ref` cycle and reference walk of registration
    ///    before anything is built
    ///    ([`DataContractInSerializationFormat::ensure_definitions_walk_before_unvalidated_build`]).
    ///    It holds each document type to reaching each of the contract's definitions once,
    ///    through however many definitions it reaches it, so no definition is built into
    ///    one document type twice and one document type builds no more properties than the
    ///    definitions declare. That counts properties, not bytes: a nested property is also
    ///    kept under its whole dotted path. The contract's definitions are read once for
    ///    all its document types, and each document type once; each distinct `$ref` is
    ///    followed through the names of the maps on its way, and costs what they are wide.
    ///    All of it is within the size the caller held the bytes to. It runs before the
    ///    budget of the next step and is not counted by it.
    /// 2. The document types are built one at a time, and a lower bound of what each
    ///    compiles to is added to a running sum ([`CompiledSizeFloorBudget`]). Once the sum
    ///    is over `max_compiled_contract_size` the build stops, after the document type that
    ///    took it over, which is built whole first: registration and Drive hold a
    ///    stored contract's bytes plus its compiled document types to that cap
    ///    ([`Self::serialize_to_storage_bytes_with_capped_sizes`]), and the sum never exceeds
    ///    the compiled document types, so no stored contract is refused. The sum is of bytes
    ///    as stored, not of memory in use.
    /// 3. No pattern of a contested index is compiled: each is left to its first match.
    /// 4. No index lists more properties than registration admits
    ///    ([`MAX_INDEX_PROPERTIES`]), checked before anything is built: the index structure
    ///    of a document type is as deep as its longest index and is built, compared and
    ///    dropped by recursion, so its depth is held to the one a registered contract has.
    ///
    /// The steps before this one are the caller's: the bytes held to the size of their
    /// format, decoded under a memory budget, and read to their last byte.
    ///
    /// At a protocol version that builds no document type from a definition (before 16) a
    /// contract in format version 3 is refused by its build as not supported, as it always
    /// was, without the walk.
    pub fn try_from_unauthenticated_stored_format(
        value: DataContractInSerializationFormat,
        platform_version: &PlatformVersion,
    ) -> Result<Self, UnauthenticatedContractError> {
        // A protocol version that builds no document type from a definition refuses a
        // contract of them in its build, as it always did, and has no walk of them to run
        let builds_definitions = platform_version
            .dpp
            .contract_versions
            .document_type_versions
            .class_method_versions
            .create_document_types_from_definitions
            .is_some();
        if builds_definitions {
            value
                .ensure_definitions_walk_before_unvalidated_build(platform_version)
                .map_err(UnauthenticatedContractError::DefinitionsWalk)?;
            if let Some(refusal) = first_index_listing_too_many_properties(&value) {
                return Err(refusal);
            }
        }
        Self::built_within_the_compiled_size_cap(value, false, platform_version)
    }

    /// The contract `value` holds, built under the rules of registration from bytes nothing
    /// vouches for, as [`Self::try_from_platform_versioned`] builds it under full validation,
    /// and stopped as [`Self::try_from_unauthenticated_stored_format`] stops: once the
    /// document types built from typed definitions compile to more than
    /// `max_compiled_contract_size`.
    ///
    /// The rules of registration run the walk and hold each index to its properties
    /// themselves, but the size a contract compiles to is not one of them: registration
    /// holds a contract to it in a step of its own, after the contract is built
    /// (`DataContract::validate_compiled_size`). A reader that asks for full validation
    /// would otherwise build a contract whole that no node stores.
    ///
    /// Kept to the contract's own readers: the walk of registration runs before the first
    /// document type is counted, and costs the number of document types times the size of
    /// the definitions, so the caller must have held the bytes the format was decoded from to
    /// `max_serialized_size`, as the untrusted decoders do.
    pub(in crate::data_contract) fn try_from_untrusted_format_under_registration_rules(
        value: DataContractInSerializationFormat,
        platform_version: &PlatformVersion,
    ) -> Result<Self, UnauthenticatedContractError> {
        Self::built_within_the_compiled_size_cap(value, true, platform_version)
    }

    /// The contract a transition carries, built as a mempool builds it before a block has
    /// validated it: without the rules of registration, as
    /// [`Self::try_from_platform_versioned`] builds it without full validation, and stopped
    /// once the document types built compile to more than a block holds the contract to
    /// ([`Self::compiled_size_cap`]).
    ///
    /// A definition shared through `$defs`, or a `$ref` in a schema, is built into every
    /// document type that refers to it, so a contract within `max_serialized_size` can build to
    /// far more than its cap. A block builds such a contract whole and then refuses it
    /// (`DataContract::validate_compiled_size`); here the build stops after the first document
    /// type that takes a lower bound of the compiled size over the cap
    /// ([`CompiledSizeFloorBudget`]), and the contract is refused with the error the block
    /// refuses it with, a `DataContractCompiledMaxSizeExceededError`, carrying that lower bound
    /// as its size. The bound never exceeds the compiled size, so nothing a block accepts is
    /// refused. At a protocol version whose blocks hold no contract to a compiled size the
    /// contract is built whole, as a block builds it, with nothing counted.
    ///
    /// The bound counts what a document type's properties are stored as, not its indexes, rules
    /// or validation schema. A contract whose compiled size is mostly what it does not count
    /// is built whole, and the caller's exact check refuses it, as before.
    ///
    /// A contract over `max_serialized_size` and the compiled cap both is refused here for its
    /// compiled size where the build stops early; where it does not, the caller's exact check
    /// refuses it for what it finds first, its serialized size at protocol version 16. A block
    /// refuses it for its serialized size.
    ///
    /// For a contract carried as typed definitions, a pattern of a contested index is compiled
    /// on its first match, not as the contract is built, so an invalid one is not refused here.
    /// The schema parser compiles them as it builds the indexes, so for a contract carried as
    /// schemas an invalid one is. A caller that must refuse patterns before either format is
    /// built calls [`DataContractInSerializationFormat::validate_schema_patterns_for_mempool`]
    /// first, as `check_tx` does.
    ///
    /// Compiled with the `validation` feature, as the check of a block it stands in for is.
    #[cfg(feature = "validation")]
    pub fn try_from_carried_format_for_mempool(
        value: DataContractInSerializationFormat,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        // Where blocks hold no contract to a compiled size there is nothing to stop the build
        // for, and nothing to count
        let Some(max_compiled_size) = Self::compiled_size_cap(platform_version)? else {
            return Self::try_from_platform_versioned(
                value,
                false,
                validation_operations,
                platform_version,
            );
        };
        let budget = CompiledSizeFloorBudget::with_cap(Some(max_compiled_size));
        let (built, budget) = Self::built_counting_compiled_size(
            value,
            false,
            CountedFormats::DefinitionsAndSchemas,
            budget,
            validation_operations,
            platform_version,
        );
        built.map_err(|error| match budget.exceeded_cap() {
            Some(max_compiled_size) => ProtocolError::ConsensusError(Box::new(
                DataContractCompiledMaxSizeExceededError::new(
                    budget.compiled_size_floor(),
                    max_compiled_size,
                )
                .into(),
            )),
            None => error,
        })
    }

    /// `value` built, a contract of typed definitions one document type at a time under the
    /// compiled size budget, and any other as it always was.
    fn built_within_the_compiled_size_cap(
        value: DataContractInSerializationFormat,
        full_validation: bool,
        platform_version: &PlatformVersion,
    ) -> Result<Self, UnauthenticatedContractError> {
        let (built, budget) = Self::built_counting_compiled_size(
            value,
            full_validation,
            CountedFormats::Definitions,
            CompiledSizeFloorBudget::new(platform_version),
            &mut vec![],
            platform_version,
        );
        built.map_err(|error| match budget.exceeded_cap() {
            Some(max_compiled_size) => UnauthenticatedContractError::BuildsPastCompiledSizeCap {
                document_types_built: budget.document_types_built(),
                compiled_size_floor: budget.compiled_size_floor(),
                max_compiled_size,
            },
            None => UnauthenticatedContractError::Build(error),
        })
    }

    /// `value` built, each document type counted against `budget` as it is built where `value`
    /// is in one of the formats `counted`, at the contract structure that builds one document
    /// type at a time. The build stops once the budget is over its cap, and the budget is
    /// given back with what it counted, so that refusal can be told from the build's own. Any
    /// other contract is built as it always was, with nothing counted: one read back from its
    /// compiled document types (format version 2), whose bytes bound it, and any at a contract
    /// structure that builds no contract this way.
    fn built_counting_compiled_size(
        value: DataContractInSerializationFormat,
        full_validation: bool,
        counted: CountedFormats,
        mut budget: CompiledSizeFloorBudget,
        validation_operations: &mut Vec<ProtocolValidationOperation>,
        platform_version: &PlatformVersion,
    ) -> (Result<Self, ProtocolError>, CompiledSizeFloorBudget) {
        let counts_schemas = counted == CountedFormats::DefinitionsAndSchemas;
        let built = match (
            value,
            platform_version
                .dpp
                .contract_versions
                .contract_structure_version,
        ) {
            (DataContractInSerializationFormat::V3(definitions), 1) => {
                DataContractV1::try_from_platform_versioned_v3(
                    definitions,
                    full_validation,
                    Some(&mut budget),
                    validation_operations,
                    platform_version,
                )
            }
            (DataContractInSerializationFormat::V1(schemas), 1) if counts_schemas => {
                DataContractV1::try_from_platform_versioned_v1(
                    schemas,
                    full_validation,
                    Some(&mut budget),
                    validation_operations,
                    platform_version,
                )
            }
            (DataContractInSerializationFormat::V0(schemas), 1) if counts_schemas => {
                DataContractV1::try_from_platform_versioned_v0(
                    schemas,
                    full_validation,
                    Some(&mut budget),
                    validation_operations,
                    platform_version,
                )
            }
            (value, _) => {
                let built = Self::try_from_platform_versioned(
                    value,
                    full_validation,
                    validation_operations,
                    platform_version,
                );
                return (built, budget);
            }
        };
        (built.map(DataContract::from), budget)
    }
}

/// The formats a build counts against the compiled size budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountedFormats {
    /// Typed definitions (format version 3) alone: the readers of stored bytes. A contract of
    /// schemas stored before protocol version 15 was held to no compiled size, and is read
    /// whole, as it always was.
    Definitions,
    /// Typed definitions and JSON schemas (format versions 0 and 1): a mempool, which builds a
    /// contract a block will hold to the compiled size cap where the version has one.
    DefinitionsAndSchemas,
}

/// The refusal of the first index of `value`'s typed definitions, in the order of the document
/// types' names, that lists more properties than registration admits. `None` where every
/// index is within it, and for a contract of schemas, whose document types are parsed or read
/// back as they always were.
fn first_index_listing_too_many_properties(
    value: &DataContractInSerializationFormat,
) -> Option<UnauthenticatedContractError> {
    value.document_definitions()?.iter().find_map(
        |(document_type, DocumentTypeDefinition::V0(definition))| {
            definition
                .indices
                .iter()
                .flatten()
                .find(|index| index.lists_too_many_properties())
                .map(
                    |index| UnauthenticatedContractError::IndexListsTooManyProperties {
                        document_type: document_type.clone(),
                        index: index.name.clone(),
                        properties: index.properties_count(),
                        max_properties: MAX_INDEX_PROPERTIES,
                    },
                )
        },
    )
}
