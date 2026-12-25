use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::document_type::accessors::DocumentTypeV0Getters;
use crate::data_contract::document_type::class_methods::consensus_or_protocol_data_contract_error;
use crate::data_contract::errors::DataContractError;
use crate::data_contract::DataContract;
use crate::ProtocolError;

impl DataContract {
    pub(super) fn validate_distinct_index_properties_v0(&self) -> Result<(), ProtocolError> {
        for (name, document_type) in self.document_types() {
            for index in document_type.indexes().values() {
                if let Some(property) = index.repeated_property() {
                    return Err(consensus_or_protocol_data_contract_error(
                        DataContractError::InvalidContractStructure(format!(
                            "document type {name} index {} repeats property {property}",
                            index.name
                        )),
                    ));
                }
            }
        }
        Ok(())
    }
}
