use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::config::v3::DataContractConfigGettersV3;
use crate::data_contract::document_type::definition::expanded_size_of;
use crate::data_contract::document_type::serialized_version::DocumentTypeInSerializationFormat;
use crate::data_contract::document_type::DocumentType;
use crate::data_contract::DataContract;
use crate::fee::Credits;
use crate::ProtocolError;
use platform_version::version::PlatformVersion;

#[cfg(all(test, feature = "json-conversion"))]
mod tests;

impl DataContract {
    /// What building the contract's document types from what the state holds costs, as a node does
    /// that no longer has it in memory. A definition they share is stored once and built into each
    /// of them, so this goes by what they expand to. Of a contract that is held as schemas, that is
    /// known only roughly.
    pub fn cost_to_build(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, ProtocolError> {
        let document_types = self.document_types().values();
        let size = if self.is_held_as_definitions() {
            expanded_size_of(
                document_types.filter_map(DocumentType::definition),
                self.definitions(),
                self.config().roles(),
            )?
        } else {
            document_types
                .map(|document_type| {
                    DocumentTypeInSerializationFormat::compiled_size_floor(
                        document_type.as_ref(),
                        platform_version,
                    )
                })
                .sum::<Result<_, _>>()?
        };
        let cost = cost_of(self.document_types().len() as u64, size, platform_version);
        Ok(cost.min(Self::max_cost_to_build(platform_version)))
    }

    /// The most [`Self::cost_to_build`] comes to: what the definitions cost that expand as far as
    /// a contract may now. One that was registered under no such limit costs no more.
    pub fn max_cost_to_build(platform_version: &PlatformVersion) -> Credits {
        let limits = &platform_version.system_limits;
        let size = limits
            .max_expanded_definitions_size
            .map_or(u64::MAX, u64::from);
        cost_of(0, size, platform_version)
    }
}

fn cost_of(
    document_types: u64,
    definition_bytes: u64,
    platform_version: &PlatformVersion,
) -> Credits {
    let costs = &platform_version.fee_version.processing;
    [
        (1, costs.build_data_contract_processing_cost),
        (document_types, costs.build_document_type_processing_cost),
        (
            definition_bytes,
            costs.build_definition_byte_processing_cost,
        ),
    ]
    .into_iter()
    .map(|(count, for_each)| count.saturating_mul(for_each))
    .fold(0, u64::saturating_add)
}
