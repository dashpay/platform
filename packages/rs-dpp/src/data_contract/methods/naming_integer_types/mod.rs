//! A contract written for protocol version 15 and below, with its integer properties naming
//! the types they are stored as.
//!
//! From protocol version 16 an integer property names its type (`"type": "u16"`), and a
//! contract transition carries no `"type": "integer"` for a value that is stored. A contract
//! written before that says `"type": "integer"` and leaves the type to its bounds and to its
//! config's `sizedIntegerTypes`. [`DataContract::naming_integer_types`] rewrites such a
//! contract into the one that names what was read off them
//! ([`DocumentType::schema_naming_integer_types`]), so that it builds the document types it
//! built before: what a client does once to a contract of its own before it registers or
//! updates it, and what a node does to the contracts it holds.

use crate::data_contract::config::v1::DataContractConfigGettersV1;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::DataContract;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;
use platform_version::TryIntoPlatformVersioned;

impl DataContractInSerializationFormat {
    /// The contract with each `"type": "integer"` of a value it stores, in its document
    /// schemas and its `$defs`, naming the integer type the schema parser of protocol version
    /// 15 stores it as under the contract's config
    /// ([`DocumentType::schema_naming_integer_types`]). Nothing else changes.
    ///
    /// A contract in format version 3 holds typed definitions, which name their types
    /// already, and is returned as it is. One in format version 2, the stored format, is
    /// returned in format version 1: its compiled document types would no longer be those of
    /// the schemas rewritten.
    pub fn naming_integer_types(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let mut format = self.into_schema_form();
        if matches!(format, DataContractInSerializationFormat::V3(_)) {
            return Ok(format);
        }
        let sized_integer_types = format.config().sized_integer_types();
        let named_schema_defs = format
            .schema_defs()
            .map(|schema_defs| {
                DocumentType::schema_defs_naming_integer_types(
                    schema_defs,
                    sized_integer_types,
                    platform_version,
                )
            })
            .transpose()?
            .flatten();
        let mut named_schemas = Vec::new();
        for (name, schema) in format.document_schemas() {
            if let Some(named) = DocumentType::schema_naming_integer_types(
                schema,
                format.schema_defs(),
                sized_integer_types,
                platform_version,
            )? {
                named_schemas.push((name.clone(), named));
            }
        }
        let document_schemas = format.document_schemas_mut()?;
        for (name, named) in named_schemas {
            document_schemas.insert(name, named);
        }
        if let Some(named_schema_defs) = named_schema_defs {
            match &mut format {
                DataContractInSerializationFormat::V0(v0) => {
                    v0.schema_defs = Some(named_schema_defs)
                }
                DataContractInSerializationFormat::V1(v1) => {
                    v1.schema_defs = Some(named_schema_defs)
                }
                // Neither is reached: format version 2 was put in format version 1 above, and
                // format version 3 returned
                DataContractInSerializationFormat::V2(_)
                | DataContractInSerializationFormat::V3(_) => {}
            }
        }
        Ok(format)
    }
}

impl DataContract {
    /// This contract with each of its integer properties naming the type it is stored as: the
    /// contract its schemas build once every `"type": "integer"` of a value that is stored
    /// names the integer type this contract stores it as
    /// ([`DataContractInSerializationFormat::naming_integer_types`]). Its document types are
    /// the ones it has: a property keeps its type, which it now names.
    ///
    /// A contract held as typed definitions names its types already and is returned as it
    /// is, as is one whose schemas hold no `"type": "integer"` to name. Any other is read
    /// again from its rewritten schemas, without the rules of
    /// registration, at `platform_version`, which reads the names (protocol version 16 and
    /// later: an earlier one refuses a schema naming an integer type).
    pub fn naming_integer_types(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<DataContract, ProtocolError> {
        if self.is_held_as_definitions() {
            return Ok(self.clone());
        }
        let format: DataContractInSerializationFormat =
            self.try_into_platform_versioned(platform_version)?;
        let named = format.clone().naming_integer_types(platform_version)?;
        // A contract with no `"type": "integer"` left to name is the one it is
        if named == format {
            return Ok(self.clone());
        }
        DataContract::try_from_platform_versioned(named, false, &mut vec![], platform_version)
    }
}
