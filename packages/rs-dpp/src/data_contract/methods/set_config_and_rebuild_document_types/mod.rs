//! A client's edit of a contract's config: the config replaced and the document types built
//! from it again, in one step that does both or neither.

use crate::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use crate::data_contract::config::DataContractConfig;
use crate::data_contract::document_type::definition::DocumentTypeDefinition;
use crate::data_contract::document_type::HeldSchemaDefs;
use crate::data_contract::schema::DataContractSchemaMethodsV0;
use crate::data_contract::v1::serialization::document_types_built_from_definitions;
use crate::data_contract::v1::DataContractV1;
use crate::data_contract::{DataContract, DocumentName};
use crate::ProtocolError;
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
    /// declaration: `sizedIntegerTypes` picks the type of each integer property, and the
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
    /// Refused with `ProtocolError::NotSupported`, the contract left as it was, where
    /// `platform_version` cannot hold the contract as edited, as a reader of its bytes at that
    /// version would then hold another contract:
    ///
    /// * a contract of another structure than the one `platform_version` reads contracts into
    ///   (`contract_structure_version`): one of protocol versions 1 to 8 edited at 9 or later,
    ///   or the reverse. Its documents would be written in the format of the structure it
    ///   holds, and those of the contract read back in another. Read the contract at
    ///   `platform_version` first;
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
        let structure_version = platform_version
            .dpp
            .contract_versions
            .contract_structure_version;
        if self.system_version_type() != structure_version {
            return Err(ProtocolError::NotSupported(format!(
                "a contract of structure version {} is not edited at protocol version {}, which \
                 reads contracts into structure version {structure_version}: read the contract \
                 at protocol version {} first",
                self.system_version_type(),
                platform_version.protocol_version,
                platform_version.protocol_version
            )));
        }
        config.ensure_admitted_by_platform_version(platform_version)?;
        if config.loses_sized_integer_types_at(platform_version) {
            return Err(ProtocolError::NotSupported(format!(
                "a contract at protocol version {} holds contract config version 0, which has no \
                 `sizedIntegerTypes`: the contract read back would read every integer property \
                 as a 64-bit integer",
                platform_version.protocol_version
            )));
        }
        let built_from_definitions = self.is_built_from_definitions();
        let rebuilt = match &*self {
            DataContract::V1(v1) if built_from_definitions => {
                DataContract::V1(rebuilt_from_definitions(v1, config, platform_version)?)
            }
            contract => rebuilt_from_schemas(contract, config, platform_version)?,
        };
        *self = rebuilt;
        Ok(())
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
