//! Format version 4 of a data contract: the stored format from protocol version 16, written
//! only to state, never carried by a state transition. It holds format version 3, the typed
//! definitions of the document types and of the `$defs`, and beside it each document type
//! compiled ([`DocumentTypeInSerializationFormat`]), as format version 2 holds format version
//! 1 and the compiled types. It holds no JSON schema.
//!
//! A node reading its state, or a client verifying a proof of it, reads the document types
//! back from their compiled forms, each with its definition. A reader that decodes bytes
//! nothing vouches for builds the document types from the definitions instead, and one that
//! asks for full validation also checks that the compiled types are what the definitions
//! compile to.
//!
//! Only a contract held as definitions is stored in this format: one registered or updated
//! from protocol version 16. A contract held as JSON schemas, a system contract built from its
//! JSON or a contract stored before protocol version 16 that is stored again, keeps format
//! version 2. A contract with no document type and no `$defs` holds no schema, so it is held
//! as definitions, none, and stored in this format wherever it was read from, a contract
//! stored before protocol version 16 too
//! (`DataContractInSerializationFormat::try_from_data_contract_for_storage`).

#[cfg(all(
    test,
    feature = "validation",
    feature = "system_contracts",
    feature = "random-documents"
))]
mod tests;

use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::{HeldDefinition, HeldSchemaDefinitions};
use crate::data_contract::serialized_version::v1::DataContractInSerializationFormatV1;
use crate::data_contract::serialized_version::v3::DataContractInSerializationFormatV3;
use crate::data_contract::{DataContract, DocumentName};
#[cfg(feature = "json-conversion")]
use crate::serialization::json_safe_fields;
use crate::ProtocolError;
use bincode::{Decode, DecodeUntrusted, Encode};
use platform_version::version::PlatformVersion;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// On the serde wire (JSON, platform values) format version 3's keys with `documentTypes`
/// beside them; on the bincode wire format version 3's bytes followed by the compiled types.
#[cfg_attr(feature = "json-conversion", json_safe_fields)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Encode, Decode, DecodeUntrusted)]
#[serde(rename_all = "camelCase")]
pub struct DataContractInSerializationFormatV4 {
    /// The contract in format version 3: everything but the compiled document types.
    #[serde(flatten)]
    pub base: DataContractInSerializationFormatV3,

    /// Each document type of the base's document definitions, compiled, under the same name
    pub document_types: BTreeMap<DocumentName, DocumentTypeInSerializationFormat>,
}

impl DataContractInSerializationFormatV4 {
    /// `contract`, held as typed definitions, in format version 4: its format version 3 with
    /// each document type compiled. Its config is stored as the contract holds it, as format
    /// version 2 stores it.
    pub(in crate::data_contract) fn try_from_data_contract(
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<Self, ProtocolError> {
        let contract_definitions = contract.contract_definitions();
        let document_types = contract
            .document_types()
            .iter()
            .map(|(name, document_type)| {
                Ok((
                    name.clone(),
                    DocumentTypeInSerializationFormat::try_from_document_type(
                        document_type.as_ref(),
                        contract_definitions,
                        platform_version,
                    )?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, ProtocolError>>()?;
        let mut base = DataContractInSerializationFormatV3::try_from_data_contract(
            contract,
            platform_version,
        )?;
        base.config = contract.config().clone();
        Ok(Self {
            base,
            document_types,
        })
    }

    /// The contract in format version 1, without the compiled document types: each document
    /// type's schema and the `$defs` written back from the definitions the contract is stored
    /// as. A query without proof answers with a contract in this format, so this is where a
    /// node writes the schemas of a stored contract it has not built; a later change of what
    /// queries return takes it away.
    pub(in crate::data_contract) fn into_schema_form(self) -> DataContractInSerializationFormatV1 {
        let DataContractInSerializationFormatV3 {
            id,
            config,
            version,
            owner_id,
            definitions,
            document_definitions,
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
        } = self.base;
        DataContractInSerializationFormatV1 {
            id,
            config,
            version,
            owner_id,
            schema_defs: definitions
                .map(|definitions| HeldSchemaDefinitions::new(definitions).into_schema_defs()),
            document_schemas: document_definitions
                .into_iter()
                .map(|(name, definition)| (name, HeldDefinition::new(definition).into_schema()))
                .collect(),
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
        }
    }
}

/// Format version 3 of the same contract: the definitions without the compiled document
/// types, which were compiled from them.
impl From<DataContractInSerializationFormatV4> for DataContractInSerializationFormatV3 {
    fn from(value: DataContractInSerializationFormatV4) -> Self {
        value.base
    }
}
