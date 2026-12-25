//! A contract a client holds, whole at a protocol version: the bytes it writes there read back
//! there as the same contract, its compiled document types included. A client's save and a
//! client's rebuild at another protocol version are both defined by that reading.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::accessors::v1::DataContractV1Getters;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::accessors::{
    DocumentTypeV0Getters, DocumentTypeV2Getters,
};
#[cfg(feature = "validation")]
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::{
    DocumentProperty, DocumentPropertyType, DocumentType, PropertyReference,
};
use crate::data_contract::errors::{
    DataContractNotWholeError, DataContractPartNotWhole, DocumentTypeBuiltOtherwise,
};
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::DataContract;
use crate::serialization::{
    PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted,
    PlatformSerializableWithPlatformVersion,
};
use crate::util::hash::hash_double_to_vec;
use crate::ProtocolError;
use indexmap::IndexMap;
use platform_version::version::PlatformVersion;

#[cfg(test)]
mod tests;

impl DataContract {
    /// The contract's bytes as a client is given them at `platform_version`
    /// ([`PlatformSerializableWithPlatformVersion::serialize_to_bytes_with_platform_version`]),
    /// refused unless the contract is whole there: read back at `platform_version` without
    /// validation, as a client reads bytes nothing vouches for
    /// ([`PlatformDeserializableWithPotentialValidationFromVersionedStructureUntrusted`]), they
    /// are a copy ([`Clone`]) of this contract. That is everything the contract declares,
    /// every document type compiled from it, the order a type's documents are written in,
    /// and the rules a copy checks documents against.
    ///
    /// One thing a contract may hold is no part of it, and is not compared. Through protocol
    /// version 14 a document type built under full validation keeps the schema as
    /// registration compiled it, for the documents checked on that very type, as a node of
    /// those versions kept it until it read the contract back. A copy of the type does not
    /// keep it and equality passes over it (`StatelessJsonSchemaLazyValidator`): a copy,
    /// like a reader, compiles the schema again from what the contract holds. The two
    /// compiles can decide a document otherwise, where a pattern is larger than one of their
    /// size limits allows, or where the type was compiled against `$defs` the contract does
    /// not hold. To check documents as a reader of the bytes will, check them on a copy of
    /// the contract or after [`Self::rebuild_at`].
    ///
    /// A client saving a contract calls this. The plain write lowers a contract to what the
    /// protocol version carries and says nothing: before protocol version 9 the format has no
    /// tokens, groups, keywords or description, and the config no `sizedIntegerTypes`. Beyond
    /// what a format drops, the bytes of a contract hold what it declares and not the document
    /// types compiled from that, so a reader builds them again, by its own rules: a keyword an
    /// earlier parser passes over builds another type there, and so does a contract whose
    /// document types were compiled from another config or other `$defs` than the ones it
    /// holds ([`DataContractV0Setters::set_config`],
    /// [`DataContractSchemaMethodsV0::set_document_schemas`]). Each of these is refused here
    /// with a [`DataContractNotWholeError`] naming the part a reader would hold otherwise,
    /// where a copy of the contract shows the difference: one confined to the schema
    /// registration kept on a type through protocol version 14 is no part of the contract
    /// (below), and is not a refusal.
    ///
    /// What is compared is the contract a reader holds, not a list of what a format lacks, so
    /// nothing is added here when a format or a parser changes. Two things are not held
    /// against a contract: the generation its config is written in, where the protocol
    /// version writes a later one in an earlier that holds every value of it (generation 0
    /// apart, which changes what document types are built), and the form its declarations are
    /// held in, JSON schemas or typed definitions.
    ///
    /// The way out of a refusal is to write at a protocol version that carries the contract
    /// whole, or to rebuild it at this one first ([`Self::rebuild_at`]).
    ///
    /// The bytes are whole at `platform_version`. Read at another protocol version they are
    /// built by that version's rules, and nothing in them says which version wrote them: a
    /// client that reads its saved contracts at a later version keeps the version beside the
    /// bytes, or rebuilds what it reads.
    ///
    /// Costs one read of the contract, which builds every document type. Not a consensus
    /// path: a node never calls this.
    pub fn serialize_whole_to_bytes(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let bytes = client_bytes(self, platform_version)?;
        let read_back = read_back(&bytes, platform_version)?;
        match first_part_not_whole(self, read_back, platform_version) {
            None => Ok(bytes),
            Some(part) => Err(not_whole(part, platform_version)),
        }
    }

    /// Refuses a contract that is not whole at `platform_version`
    /// ([`Self::serialize_whole_to_bytes`], whose bytes are dropped): for a client about to
    /// give the contract out in another shape than its bytes, as an object or as JSON.
    pub fn ensure_whole_at(&self, platform_version: &PlatformVersion) -> Result<(), ProtocolError> {
        self.serialize_whole_to_bytes(platform_version).map(drop)
    }

    /// The double SHA-256 of the contract's whole bytes at `platform_version`
    /// ([`Self::serialize_whole_to_bytes`]): [`Self::hash`] for a client, refused where the
    /// bytes hashed would be those of another contract than the one held.
    pub fn hash_whole(&self, platform_version: &PlatformVersion) -> Result<Vec<u8>, ProtocolError> {
        Ok(hash_double_to_vec(
            self.serialize_whole_to_bytes(platform_version)?,
        ))
    }

    /// Makes the contract the one a reader at `platform_version` builds from what it declares,
    /// or leaves it as it was: the explicit step that takes a contract a client holds to
    /// another protocol version, before saving it there or registering it on a network at
    /// that version.
    ///
    /// The contract is written as a client is given it at `platform_version` and read back
    /// there without validation, so everything that follows the reading version follows it:
    /// the structure the contract is held in, the generation of its config, and every
    /// document type, built by that version's rules. Its config is first raised to the lowest
    /// generation `platform_version` registers, every value kept
    /// ([`DataContractConfig::raised_to_minimum_at`]): a generation 0 config becomes
    /// generation 1 with `sizedIntegerTypes` off, so integer properties stay 64-bit integers,
    /// while transferable and tradeable document types gain `$creatorId` and documents leave
    /// their first format, as they do for every contract a network at that version registers.
    /// The contract keeps the form it holds its declarations in where `platform_version` has
    /// that form: typed definitions from protocol version 16, JSON schemas before.
    ///
    /// Refused with a [`DataContractNotWholeError`], the contract left as it was, where
    /// `platform_version` cannot hold something the contract declares (tokens, groups,
    /// keywords or a description before protocol version 9, `sizedIntegerTypes` before 9,
    /// moderation before 14), or does not read it at all (a property that names the integer
    /// type it is stored as, before protocol version 16). What a contract declares is its
    /// document schemas or definitions, its `$defs`, the values of its config and every other
    /// field; keywords are compared without case, as a reader holds them in lower case.
    ///
    /// A contract rebuilt at `platform_version` is whole there
    /// ([`Self::serialize_whole_to_bytes`]). Its documents are written by the document types
    /// it now holds: documents written under the contract as it was before are read with the
    /// contract as it was before.
    ///
    /// Not a consensus path: a node builds a contract from the bytes it is given.
    pub fn rebuild_at(&mut self, platform_version: &PlatformVersion) -> Result<(), ProtocolError> {
        let mut raised = self.clone();
        raised.set_config(self.config().clone().raised_to_minimum_at(platform_version));
        let bytes = client_bytes(&raised, platform_version)?;
        let rebuilt = read_back(&bytes, platform_version)?;
        if let Some(part) = first_declaration_not_read(raised, rebuilt.clone()) {
            return Err(not_whole(part, platform_version));
        }
        *self = rebuilt;
        Ok(())
    }
}

/// The refusal of a contract not whole at `platform_version` in `part`.
fn not_whole(part: DataContractPartNotWhole, platform_version: &PlatformVersion) -> ProtocolError {
    DataContractNotWholeError::new(platform_version.protocol_version, part).into()
}

/// `contract`'s bytes as a client is given them at `platform_version`, the plain write. A
/// config declaration that write refuses for the version
/// ([`DataContractConfig::ensure_admitted_by_platform_version`]) is refused here by its name.
fn client_bytes(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, ProtocolError> {
    let config = contract.config();
    if config
        .ensure_admitted_by_platform_version(platform_version)
        .is_err()
    {
        // The rule is the config's: this only tells which of its two declarations it refused
        let admitted_without_moderation = config
            .clone()
            .with_moderation(None)
            .ensure_admitted_by_platform_version(platform_version)
            .is_ok();
        let part = if admitted_without_moderation {
            DataContractPartNotWhole::Moderation
        } else {
            DataContractPartNotWhole::Roles
        };
        return Err(not_whole(part, platform_version));
    }
    contract.serialize_to_bytes_with_platform_version(platform_version)
}

/// The contract a client reads `bytes` as at `platform_version`, without validation. Bytes
/// that do not read are those of no contract a reader there holds.
fn read_back(
    bytes: &[u8],
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    DataContract::versioned_deserialize_untrusted(bytes, false, platform_version).map_err(|error| {
        not_whole(
            DataContractPartNotWhole::NotRead(error.to_string()),
            platform_version,
        )
    })
}

/// `contract` with its config in the newest generation, a generation 0 config apart: two
/// configs of later generations that hold the same values are the same config to a reader,
/// while generation 0 builds other document types and writes documents otherwise.
fn with_comparable_config(mut contract: DataContract) -> DataContract {
    let config = match contract.config().clone() {
        generation_0 @ DataContractConfig::V0(_) => generation_0,
        later => DataContractConfig::V3(later.values_in_newest_generation()),
    };
    contract.set_config(config);
    contract
}

/// The first part of `held` that `read_back`, the contract a reader holds from its bytes, does
/// not hold as `held` does, or `None` where the two are the same contract: equal as held, or
/// equal once both hold their declarations as JSON schemas, the form a contract held as
/// definitions, in part or in whole, may be read back in. The compiled document types are
/// compared with the rest.
///
/// Two contracts that are equal can still handle documents otherwise, in two ways equality
/// passes over on purpose, as Drive relies on it for the contracts a node reads back: the
/// order of a type's properties, which documents are written in, and the rules a type checks
/// its documents against. Both are compared here beside it
/// ([`document_type_handling_documents_otherwise`]).
fn first_part_not_whole(
    held: &DataContract,
    read_back: DataContract,
    platform_version: &PlatformVersion,
) -> Option<DataContractPartNotWhole> {
    // A copy: it does not keep the schema registration through protocol version 14 compiled
    // on each type, which is no part of the contract
    let held = with_comparable_config(held.clone());
    let read_back = with_comparable_config(read_back);
    if held == read_back {
        return document_type_handling_documents_otherwise(&held, &read_back, platform_version);
    }
    let held = held.into_schema_holding();
    let read_back = read_back.into_schema_holding();
    if held == read_back {
        return document_type_handling_documents_otherwise(&held, &read_back, platform_version);
    }
    Some(part_held_otherwise(&held, &read_back))
}

/// The first document type of `held` that `read_back`, an equal contract, would write or check
/// documents otherwise than, or `None`: one whose properties are in another order, at any
/// depth, or whose documents are checked against other rules.
fn document_type_handling_documents_otherwise(
    held: &DataContract,
    read_back: &DataContract,
    platform_version: &PlatformVersion,
) -> Option<DataContractPartNotWhole> {
    let read_document_types = read_back.document_types();
    held.document_types()
        .iter()
        .find_map(|(name, document_type)| {
            let read_document_type = read_document_types.get(name)?;
            let difference =
                if !in_the_same_order(document_type.properties(), read_document_type.properties())
                    || !in_the_same_order(
                        document_type.flattened_properties(),
                        read_document_type.flattened_properties(),
                    )
                {
                    DocumentTypeBuiltOtherwise::PropertyOrder
                } else if !checks_documents_alike(
                    (held, document_type),
                    (read_back, read_document_type),
                    platform_version,
                ) {
                    DocumentTypeBuiltOtherwise::ValidationRules
                } else {
                    return None;
                };
            Some(DataContractPartNotWhole::DocumentType {
                name: name.clone(),
                difference,
            })
        })
}

/// Whether two maps of properties, equal as maps, list their properties in the same order,
/// the members of an object among them included. A map of properties compares equal whatever
/// its order, and a document is written in it.
fn in_the_same_order(
    properties: &IndexMap<String, DocumentProperty>,
    read_properties: &IndexMap<String, DocumentProperty>,
) -> bool {
    properties.len() == read_properties.len()
        && properties.iter().zip(read_properties).all(
            |((name, property), (read_name, read_property))| {
                name == read_name
                    && match (&property.property_type, &read_property.property_type) {
                        (
                            DocumentPropertyType::Object(members),
                            DocumentPropertyType::Object(read_members),
                        ) => in_the_same_order(members, read_members),
                        _ => true,
                    }
            },
        )
}

/// Whether two equal document types, each of its contract, check documents against the same
/// rules: the two are compiled as a node stores a compiled document type, which holds the
/// validation schema the type's documents are checked against, the one it was built with
/// where it holds one, and compared. A type neither contract compiles at `platform_version`
/// is not held against either.
///
/// Compiling a document type takes the `validation` feature. A build without it does not
/// check documents against a validation schema either, and takes the two as alike.
#[cfg(feature = "validation")]
fn checks_documents_alike(
    (contract, document_type): (&DataContract, &DocumentType),
    (read_contract, read_document_type): (&DataContract, &DocumentType),
    platform_version: &PlatformVersion,
) -> bool {
    let compiled = |contract: &DataContract, document_type: &DocumentType| {
        DocumentTypeInSerializationFormat::try_from_document_type(
            document_type.as_ref(),
            contract.contract_definitions(),
            platform_version,
        )
        .ok()
    };
    compiled(contract, document_type) == compiled(read_contract, read_document_type)
}

#[cfg(not(feature = "validation"))]
fn checks_documents_alike(
    _held: (&DataContract, &DocumentType),
    _read_back: (&DataContract, &DocumentType),
    _platform_version: &PlatformVersion,
) -> bool {
    true
}

/// The part to name for two contracts that differ, both holding JSON schemas: the first of
/// their parts that differs, from the ones a format leaves out to the ones a reader builds.
fn part_held_otherwise(held: &DataContract, read_back: &DataContract) -> DataContractPartNotWhole {
    if held.tokens() != read_back.tokens() {
        return DataContractPartNotWhole::Tokens;
    }
    if held.groups() != read_back.groups() {
        return DataContractPartNotWhole::Groups;
    }
    if held.keywords() != read_back.keywords() {
        return DataContractPartNotWhole::Keywords;
    }
    if held.description() != read_back.description() {
        return DataContractPartNotWhole::Description;
    }
    if let Some(part) = config_part_held_otherwise(held.config(), read_back.config()) {
        return part;
    }
    if held.config() != read_back.config() {
        return DataContractPartNotWhole::Config;
    }
    if held.system_version_type() != read_back.system_version_type() {
        return DataContractPartNotWhole::StructureVersion {
            held: held.system_version_type(),
            read: read_back.system_version_type(),
        };
    }
    let (document_types, read_document_types) = (held.document_types(), read_back.document_types());
    if !document_types.keys().eq(read_document_types.keys()) {
        return DataContractPartNotWhole::DocumentTypes;
    }
    let built_otherwise = document_types
        .iter()
        .zip(read_document_types.values())
        .find(|((_, document_type), read_document_type)| document_type != read_document_type);
    if let Some(((name, document_type), read_document_type)) = built_otherwise {
        return DataContractPartNotWhole::DocumentType {
            name: name.clone(),
            difference: how_built_otherwise(document_type, read_document_type),
        };
    }
    if held.schema_defs() != read_back.schema_defs() {
        return DataContractPartNotWhole::SchemaDefs;
    }
    DataContractPartNotWhole::OtherField
}

/// The first value of `config` that `read_back` does not hold, by the name of the declaration,
/// or `None` where the two hold the same values whatever their generations.
fn config_part_held_otherwise(
    config: &DataContractConfig,
    read_back: &DataContractConfig,
) -> Option<DataContractPartNotWhole> {
    let config = config.clone().values_in_newest_generation();
    let read_back = read_back.clone().values_in_newest_generation();
    if config.sized_integer_types != read_back.sized_integer_types {
        return Some(DataContractPartNotWhole::SizedIntegerTypes);
    }
    if config.moderation != read_back.moderation {
        return Some(DataContractPartNotWhole::Moderation);
    }
    if config.roles != read_back.roles {
        return Some(DataContractPartNotWhole::Roles);
    }
    (config != read_back).then_some(DataContractPartNotWhole::Config)
}

/// The first thing `contract` declares that `rebuilt`, the contract a reader built from its
/// bytes, does not declare, or `None` where the two declare the same. Both are taken in the
/// one format that holds everything a contract declares as JSON schemas (format version 1), so
/// neither the structure a contract is held in, nor the generation of its config, nor the
/// document types built from the declarations is compared. Every field of the format is named,
/// so one added to it is compared too or does not compile.
fn first_declaration_not_read(
    contract: DataContract,
    rebuilt: DataContract,
) -> Option<DataContractPartNotWhole> {
    let DataContractInSerializationFormatV1 {
        id,
        config,
        version,
        owner_id,
        schema_defs,
        document_schemas,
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
    } = contract.into();
    let read: DataContractInSerializationFormatV1 = rebuilt.into();

    if tokens != read.tokens {
        return Some(DataContractPartNotWhole::Tokens);
    }
    if groups != read.groups {
        return Some(DataContractPartNotWhole::Groups);
    }
    let same_keywords = keywords.len() == read.keywords.len()
        && keywords
            .iter()
            .zip(&read.keywords)
            .all(|(keyword, read_keyword)| keyword.to_lowercase() == read_keyword.to_lowercase());
    if !same_keywords {
        return Some(DataContractPartNotWhole::Keywords);
    }
    if description != read.description {
        return Some(DataContractPartNotWhole::Description);
    }
    if let Some(part) = config_part_held_otherwise(&config, &read.config) {
        return Some(part);
    }
    let other_fields = (
        (id, version, owner_id),
        (created_at, updated_at),
        (created_at_block_height, updated_at_block_height),
        (created_at_epoch, updated_at_epoch),
    );
    let other_fields_read = (
        (read.id, read.version, read.owner_id),
        (read.created_at, read.updated_at),
        (read.created_at_block_height, read.updated_at_block_height),
        (read.created_at_epoch, read.updated_at_epoch),
    );
    if other_fields != other_fields_read {
        return Some(DataContractPartNotWhole::OtherField);
    }
    if schema_defs != read.schema_defs {
        return Some(DataContractPartNotWhole::SchemaDefs);
    }
    if !document_schemas.keys().eq(read.document_schemas.keys()) {
        return Some(DataContractPartNotWhole::DocumentTypes);
    }
    document_schemas
        .iter()
        .zip(read.document_schemas.values())
        .find(|((_, schema), read_schema)| schema != read_schema)
        .map(|((name, _), _)| DataContractPartNotWhole::DocumentType {
            name: name.clone(),
            difference: DocumentTypeBuiltOtherwise::Declaration,
        })
}

/// What the values of a property of `property_type` must refer to, whatever their number: a
/// list that may hold more or fewer references refers to the same thing.
fn referred_to(property_type: &DocumentPropertyType) -> Option<PropertyReference<'_>> {
    property_type.reference().map(|reference| match reference {
        PropertyReference::Elements { target, .. } => PropertyReference::Elements {
            target,
            max_items: 0,
        },
        reference => reference,
    })
}

/// How `read_back`, the document type a reader builds, differs from `held`, the one a
/// contract holds, for two that are not equal: the first difference of the kinds a client can
/// act on, in the order it meets them. This names a difference the comparison of the two
/// types found; it does not decide whether they differ.
fn how_built_otherwise(
    held: &DocumentType,
    read_back: &DocumentType,
) -> DocumentTypeBuiltOtherwise {
    if held.schema() != read_back.schema() {
        return DocumentTypeBuiltOtherwise::Declaration;
    }
    let width = |document_type: &DocumentType| {
        if document_type.uses_big_sums() {
            128
        } else {
            64
        }
    };
    if width(held) != width(read_back) {
        return DocumentTypeBuiltOtherwise::SummedValueWidth {
            held: width(held),
            read: width(read_back),
        };
    }
    let (properties, read_properties) = (
        held.flattened_properties(),
        read_back.flattened_properties(),
    );
    if !properties.keys().eq(read_properties.keys()) {
        return DocumentTypeBuiltOtherwise::Properties;
    }
    let held_otherwise =
        properties
            .iter()
            .zip(read_properties.values())
            .find(|((_, property), read_property)| {
                property.property_type != read_property.property_type
            });
    if let Some(((path, property), read_property)) = held_otherwise {
        let (held, read) = (&property.property_type, &read_property.property_type);
        let property = path.clone();
        if held.name() != read.name() {
            return DocumentTypeBuiltOtherwise::PropertyType {
                property,
                held: held.name(),
                read: read.name(),
            };
        }
        // Two types of one name: they differ in what the value refers to, in a size, or in
        // something neither names. How many elements may refer is a count, not a reference
        if referred_to(held) != referred_to(read) {
            return DocumentTypeBuiltOtherwise::PropertyReference { property };
        }
        return match (held, read) {
            (DocumentPropertyType::String(_), DocumentPropertyType::String(_))
            | (DocumentPropertyType::ByteArray(_), DocumentPropertyType::ByteArray(_)) => {
                DocumentTypeBuiltOtherwise::PropertyBounds { property }
            }
            _ => DocumentTypeBuiltOtherwise::PropertyRules { property },
        };
    }
    if held.indexes() != read_back.indexes() {
        return DocumentTypeBuiltOtherwise::Indexes;
    }
    DocumentTypeBuiltOtherwise::Other
}
