use crate::drive::document::query::QueryDocumentsOutcomeV0Methods;
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::fees::op::LowLevelDriveOperation::PreCalculatedFeeResult;
use crate::query::{DriveDocumentQuery, WhereClause, WhereOperator};
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contract::DataContract;
use dpp::document::Document;
use dpp::fee::fee_result::FeeResult;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// The documents of `document_type` the keyword search contract holds of `contract_id`,
    /// with the processing fee of looking them up added to `drive_operations`.
    ///
    /// The lookup reads state, also for an estimate, and costs the same in both. The updates
    /// of a contract's keywords and of its description make it from generation 1 (protocol
    /// version 16). Generation 0 of both reads the entries without charging for it.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::drive::contract) fn fetch_contract_search_entries_operations(
        &self,
        search_contract: &DataContract,
        document_type: DocumentTypeRef,
        contract_id: Identifier,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<Document>, Error> {
        let mut query = DriveDocumentQuery::all_items_query(search_contract, document_type, None);
        query.internal_clauses.equal_clauses.insert(
            "contractId".to_string(),
            WhereClause {
                field: "contractId".to_string(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(contract_id.to_buffer()),
            },
        );

        let query_outcome = self.query_documents(
            query,
            Some(&block_info.epoch),
            false,
            transaction,
            Some(platform_version.protocol_version),
        )?;

        drive_operations.push(PreCalculatedFeeResult(FeeResult {
            processing_fee: query_outcome.cost(),
            ..Default::default()
        }));

        Ok(query_outcome.documents_owned())
    }
}
