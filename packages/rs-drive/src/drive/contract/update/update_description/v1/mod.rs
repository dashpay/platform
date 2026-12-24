use crate::drive::document::query::QueryDocumentsOutcomeV0Methods;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::query::{DriveDocumentQuery, WhereClause, WhereOperator};
use crate::util::estimated_layers::EstimatedLayers;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::DocumentV0Getters;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Creates and returns the LowLeveLDriveOperations needed to update
    /// the documents in the Keyword Search contract for the contract description.
    ///
    /// v1 (protocol version 16) is v0 for a contract with a description. For one without it
    /// deletes the documents of an earlier one, those the search contract holds: the
    /// `shortDescription`, and the `fullDescription`, which only a registration writes. A
    /// contract that gets a description again has a `shortDescription` alone.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_contract_description_operations_v1(
        &self,
        contract_id: Identifier,
        owner_id: Identifier,
        description: Option<&String>,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        if let Some(description) = description {
            return self.update_contract_description_operations_v0(
                contract_id,
                owner_id,
                description,
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            );
        }

        let contract = self
            .cache
            .system_data_contracts
            .load_keyword_search(platform_version)?;

        let mut operations: Vec<LowLevelDriveOperation> = vec![];
        for document_type_name in ["shortDescription", "fullDescription"] {
            let document_type = contract.document_type_for_name(document_type_name)?;

            let mut query = DriveDocumentQuery::all_items_query(&contract, document_type, None);
            query.internal_clauses.equal_clauses.insert(
                "contractId".to_string(),
                WhereClause {
                    field: "contractId".to_string(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(contract_id.to_buffer()),
                },
            );

            // todo: deal with cost of this operation
            let query_outcome = self.query_documents(
                query,
                Some(&block_info.epoch),
                false,
                transaction,
                Some(platform_version.protocol_version),
            )?;

            for document in query_outcome.documents_owned() {
                operations.extend(self.force_delete_document_for_contract_operations(
                    document.id(),
                    &contract,
                    document_type,
                    block_info,
                    None,
                    None,
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?);
            }
        }

        Ok(operations)
    }
}
