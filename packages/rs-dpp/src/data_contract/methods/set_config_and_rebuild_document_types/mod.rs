//! A client's edit of a contract's config: the config replaced and the document types built
//! from it again, in one step that does both or neither.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::config::v1::DataContractConfigGettersV1;
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::DocumentTypeDefinition;
use crate::data_contract::document_type::HeldSchemaDefs;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::v1::serialization::document_types_built_from_definitions;
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::{DataContract, DocumentName};
use crate::ProtocolError;
use platform_value::Value;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

impl DataContract {
    /// Replaces the contract's config with `config` and builds its document types again from
    /// it at `platform_version`, as one edit: the contract is left holding `config` and the
    /// document types its declarations compile to under `config`, or, on an error, exactly as
    /// it was.
    ///
    /// A document type is compiled from the contract's config as well as from its own
    /// declaration: `sizedIntegerTypes` picks the type of each integer property a schema
    /// declares as `"type": "integer"` (a property that names its type, as every one of a
    /// typed definition does, keeps the type named whatever the config says), and the
    /// contract defaults (`documentsKeepHistoryContractDefault`,
    /// `documentsMutableContractDefault`, `documentsCanBeDeletedContractDefault`, ...) fill in
    /// what a document type does not declare. [`DataContractV0Setters::set_config`] assigns
    /// the config alone, so the contract then holds document types compiled from another
    /// config than the one it holds, while whoever reads its bytes compiles them from the one
    /// it holds: they may not compile at all (an integer property whose `maximum` is `1.5`,
    /// once sizing is on), or compile to other types (an integer property bounded 0..255 is
    /// `I64` unsized and `U8` sized), which changes the bytes and hashes of its documents. A
    /// client editing a contract's config calls this instead.
    ///
    /// The document types are built from the form the contract holds its declarations in,
    /// by the builder a reader of that form uses, so the contract keeps that form:
    ///
    /// * a contract held as typed definitions ([`Self::is_held_as_definitions`]) that declares
    ///   a document type or `$defs` is built from its definitions, as a contract read back
    ///   from them is (from protocol version 16; refused before), and stays held as them;
    /// * any other contract is built from its JSON schemas and `$defs`
    ///   ([`DataContractSchemaMethodsV0::set_document_schemas`]), as a contract read back from
    ///   its schemas is. A contract holding some document types as definitions beside others
    ///   as schemas, as one does after `set_document_schema`, is given to a client as schemas,
    ///   and is rebuilt holding the schemas its definitions write back to. A contract that
    ///   declares no document type and no `$defs`, one of tokens alone, has nothing to build.
    ///
    /// The document types are built as a reader that does not validate builds them, not under
    /// the rules of registration: those are the node's to apply to the update carrying the
    /// contract.
    ///
    /// A contract is edited in the structure `platform_version` reads contracts into
    /// (`contract_structure_version`), so its documents are written in the format of the
    /// contract a reader of its bytes at that version holds. One of the structure of protocol
    /// versions 1 to 8 edited at 9 or later is upgraded: it becomes the contract a reader at
    /// `platform_version` builds from its bytes, holding `config` (its format version 1, read
    /// by [`DataContract::try_from_platform_versioned`]).
    ///
    /// Refused with `ProtocolError::NotSupported`, the contract left as it was, where
    /// `platform_version` cannot hold the contract as edited, as a reader of its bytes at that
    /// version would then hold another contract:
    ///
    /// * a contract of the later structure edited at a protocol version before 9, which reads
    ///   contracts into the structure of protocol versions 1 to 8 and has no form for what the
    ///   later one holds. Read the contract at `platform_version` first;
    /// * a moderation declaration before protocol version 14
    ///   ([`DataContractConfig::ensure_admitted_by_platform_version`]);
    /// * `sizedIntegerTypes` before protocol version 9, whose config has no such field: the
    ///   contract read back would hold every integer property as a 64-bit integer
    ///   ([`DataContractConfig::loses_sized_integer_types_at`], as a contract transition
    ///   refuses it).
    ///
    /// Success means the config and the document types agree, not that every draft the
    /// contract holds reads back: a reader also refuses what is not the config's to decide,
    /// such as a property `requiredSince` a contract version later than the contract's own.
    /// Finish such an edit (bump the version) before saving the contract.
    ///
    /// Not a consensus path: a node builds a contract from the bytes it is given, never
    /// through this.
    pub fn set_config_and_rebuild_document_types(
        &mut self,
        config: DataContractConfig,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let upgraded = self.is_upgraded_at(platform_version)?;
        config.ensure_admitted_by_platform_version(platform_version)?;
        if config.loses_sized_integer_types_at(platform_version) {
            return Err(sized_integer_types_lost_error(platform_version));
        }
        let built_from_definitions = self.is_built_from_definitions();
        let rebuilt = match &*self {
            contract if upgraded => upgraded_holding(contract, config, platform_version)?,
            DataContract::V1(v1) if built_from_definitions => {
                DataContract::V1(rebuilt_from_definitions(v1, config, platform_version)?)
            }
            contract => rebuilt_from_schemas(contract, config, platform_version)?,
        };
        *self = rebuilt;
        Ok(())
    }

    /// [`Self::set_config_and_rebuild_document_types`] with the config in its value form, as a
    /// binding is given it, read at `platform_version` ([`DataContractConfig::from_value`]).
    ///
    /// A config that leaves `sizedIntegerTypes` out (or gives it as null) keeps the contract's
    /// own, `false` for a config version 0, which has no such field. The documents of a
    /// contract are written at the widths its integer properties have, so an edit changes them
    /// only where it says so: read with the default of the config version `platform_version`
    /// reads, `true` from protocol version 9, a config version 0 set back as the contract gave
    /// it would size every integer property.
    ///
    /// Reading it at a protocol version before 9 reads config version 0, which has no
    /// `sizedIntegerTypes` and passes over the key: a `sizedIntegerTypes: true`, requested or
    /// the contract's own, would be dropped while the rest of the config is set. It is refused
    /// instead, as the edit refuses a config that sizes integer properties there
    /// ([`DataContractConfig::sized_integer_types_lost_at`]), and the contract is left as it
    /// was.
    pub fn set_config_from_value_and_rebuild_document_types(
        &mut self,
        mut config: Value,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        self.is_upgraded_at(platform_version)?;
        if config
            .get_optional_value(SIZED_INTEGER_TYPES_KEY)?
            .is_none()
        {
            config.set_value(
                SIZED_INTEGER_TYPES_KEY,
                Value::Bool(self.config().sized_integer_types()),
            )?;
        }
        let requests_sized_integer_types = matches!(
            config.get_optional_bool(SIZED_INTEGER_TYPES_KEY),
            Ok(Some(true))
        );
        if DataContractConfig::sized_integer_types_lost_at(
            requests_sized_integer_types,
            platform_version,
        ) {
            return Err(sized_integer_types_lost_error(platform_version));
        }
        let config = DataContractConfig::from_value(config, platform_version)?;
        self.set_config_and_rebuild_document_types(config, platform_version)
    }

    /// [`Self::set_config_from_value_and_rebuild_document_types`] with a config made of the
    /// contract's own and `patch`, a map in the config's value form of the fields to change:
    /// each field `patch` gives replaces the contract's, and every other keeps its value.
    ///
    /// The contract's config is taken in its value form. A patch that leaves sizing out leaves
    /// the contract's integer properties as they are, as a config that leaves it out does
    /// ([`Self::set_config_from_value_and_rebuild_document_types`]). A result that sizes
    /// integer properties where `platform_version` cannot hold it is refused, whether `patch`
    /// asked for it or the contract held it. On an error the contract is left as it was.
    pub fn patch_config_and_rebuild_document_types(
        &mut self,
        patch: Value,
        platform_version: &PlatformVersion,
    ) -> Result<(), ProtocolError> {
        let mut config = platform_value::to_value(self.config())?;
        for (field, value) in patch.into_map()? {
            config.set_value(field.to_str()?, value)?;
        }
        self.set_config_from_value_and_rebuild_document_types(config, platform_version)
    }

    /// Whether an edit of the contract at `platform_version` upgrades it to the structure that
    /// version reads contracts into (`contract_structure_version`): one of the structure of
    /// protocol versions 1 to 8 edited at 9 or later. Refuses the reverse, a contract of the
    /// later structure edited before 9, which has no form for what it holds.
    fn is_upgraded_at(&self, platform_version: &PlatformVersion) -> Result<bool, ProtocolError> {
        let structure_version = platform_version
            .dpp
            .contract_versions
            .contract_structure_version;
        match (self, structure_version) {
            (DataContract::V0(_), 0) | (DataContract::V1(_), 1) => Ok(false),
            (DataContract::V0(_), 1) => Ok(true),
            (DataContract::V1(_), 0) => Err(ProtocolError::NotSupported(format!(
                "a contract of structure version {} is not edited at protocol version {}, which \
                 reads contracts into structure version {structure_version}: read the contract \
                 at protocol version {} first",
                self.system_version_type(),
                platform_version.protocol_version,
                platform_version.protocol_version
            ))),
            (_, version) => Err(ProtocolError::UnknownVersionMismatch {
                method: "DataContract::set_config_and_rebuild_document_types".to_string(),
                known_versions: vec![0, 1],
                received: version,
            }),
        }
    }

    /// Whether the contract's document types are built from typed definitions: it is held as
    /// them and declares a document type or `$defs`. A contract that declares neither holds
    /// no schema either, and is built by the builder of schemas, which every protocol version
    /// has. Never the case for the structure of protocol versions 1 to 8, which holds no
    /// definitions.
    fn is_built_from_definitions(&self) -> bool {
        self.is_held_as_definitions()
            && (!self.document_types().is_empty() || self.definitions().is_some())
    }
}

/// The key a config's value form declares `sizedIntegerTypes` under: config versions 1 and 2
/// read it (their fields are camel case), and version 0 passes over it.
const SIZED_INTEGER_TYPES_KEY: &str = "sizedIntegerTypes";

/// The refusal of a config that sizes integer properties at `platform_version`, whose config
/// has no `sizedIntegerTypes` ([`DataContractConfig::sized_integer_types_lost_at`]).
fn sized_integer_types_lost_error(platform_version: &PlatformVersion) -> ProtocolError {
    ProtocolError::NotSupported(format!(
        "a contract at protocol version {} holds contract config version 0, which has no \
         `sizedIntegerTypes`: the contract read back would read every integer property as a \
         64-bit integer",
        platform_version.protocol_version
    ))
}

/// `contract` holding `config`, its document types built from its JSON schemas and `$defs`
/// under it ([`DataContractSchemaMethodsV0::set_document_schemas`]), without the rules of
/// registration. Built on a copy, made to hold the schemas any definition it holds writes
/// back to ([`DataContract::into_schema_holding`]), so `contract` is left as it is.
fn rebuilt_from_schemas(
    contract: &DataContract,
    config: DataContractConfig,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let mut rebuilt = contract.clone().into_schema_holding();
    let document_schemas = rebuilt
        .document_schemas()
        .into_iter()
        .map(|(name, schema)| (name, schema.clone()))
        .collect();
    // Compiled against the `$defs` the copy holds, as schemas, which it keeps
    let schema_defs = rebuilt.schema_defs().cloned();
    rebuilt.set_config(config);
    rebuilt.set_document_schemas(
        document_schemas,
        schema_defs,
        false,
        &mut vec![],
        platform_version,
    )?;
    Ok(rebuilt)
}

/// `contract`, of the structure of protocol versions 1 to 8, as a reader at
/// `platform_version`, which reads contracts into the later structure, builds it from its
/// bytes, holding `config`: its format version 1 ([`DataContractInSerializationFormatV1`]),
/// with `config` in place of its own, read at `platform_version` without the rules of
/// registration ([`DataContract::try_from_platform_versioned`]). Its document types are built
/// from its schemas under `config`.
fn upgraded_holding(
    contract: &DataContract,
    config: DataContractConfig,
    platform_version: &PlatformVersion,
) -> Result<DataContract, ProtocolError> {
    let mut format = DataContractInSerializationFormatV1::from(contract.clone());
    format.config = config;
    DataContract::try_from_platform_versioned(format.into(), false, &mut vec![], platform_version)
}

/// `contract`, held as typed definitions, holding `config`, its document types built from
/// its definitions and those of its `$defs` under it, as a contract read back from them is
/// ([`document_types_built_from_definitions`]), without the rules of registration. Nothing is
/// written back.
fn rebuilt_from_definitions(
    contract: &DataContractV1,
    config: DataContractConfig,
    platform_version: &PlatformVersion,
) -> Result<DataContractV1, ProtocolError> {
    let document_definitions = contract
        .document_types
        .iter()
        .map(|(name, document_type)| {
            let definition = document_type.definition().cloned().ok_or_else(|| {
                ProtocolError::CorruptedCodeExecution(format!(
                    "document type {name} of a contract held as definitions holds none"
                ))
            })?;
            Ok((name.clone(), definition))
        })
        .collect::<Result<BTreeMap<DocumentName, DocumentTypeDefinition>, ProtocolError>>()?;
    let document_types = document_types_built_from_definitions(
        contract.id,
        &config,
        &document_definitions,
        contract
            .schema_defs
            .as_ref()
            .and_then(HeldSchemaDefs::definitions),
        &contract.tokens,
        false,
        None,
        &mut vec![],
        platform_version,
    )?;
    let mut rebuilt = contract.clone();
    rebuilt.config = config;
    rebuilt.document_types = document_types;
    Ok(rebuilt)
}
