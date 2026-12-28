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

#[cfg(test)]
pub(in crate::drive::contract::update) mod tests {
    use crate::drive::document::query::QueryDocumentsOutcomeV0Methods;
    use crate::drive::Drive;
    use crate::fees::op::LowLevelDriveOperation::PreCalculatedFeeResult;
    use crate::query::{DriveDocumentQuery, WhereClause, WhereOperator};
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::document::DocumentV0Getters;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identifier::Identifier;
    use dpp::platform_value::Value;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;

    /// The processing fee of looking up the entries of `document_types` the search contract
    /// holds of `contract_id`, as the state of `drive` is. It is what the queries themselves
    /// report, and is not taken from the method that charges for them.
    pub(in crate::drive::contract::update) fn search_entries_lookup_fee(
        drive: &Drive,
        contract_id: Identifier,
        document_types: &[&str],
        platform_version: &PlatformVersion,
    ) -> u64 {
        let search = load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
            .expect("load the keyword search contract");
        document_types
            .iter()
            .map(|document_type| {
                let document_type = search
                    .document_type_for_name(document_type)
                    .expect("the document type");
                let mut query = DriveDocumentQuery::all_items_query(&search, document_type, None);
                query.internal_clauses.equal_clauses.insert(
                    "contractId".to_string(),
                    WhereClause {
                        field: "contractId".to_string(),
                        operator: WhereOperator::Equal,
                        value: Value::Identifier(contract_id.to_buffer()),
                    },
                );
                drive
                    .query_documents(
                        query,
                        Some(&BlockInfo::default().epoch),
                        false,
                        None,
                        Some(platform_version.protocol_version),
                    )
                    .expect("the entries are queried")
                    .cost()
            })
            .sum()
    }

    /// A lookup adds one operation, the processing fee the query reports, once, whether it
    /// finds documents or none, and returns the documents the search contract holds.
    #[test]
    fn should_add_the_fee_of_the_query_once() {
        let platform_version = PlatformVersion::latest();
        let contract_id = Identifier::new([7; 32]);
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let search = load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
            .expect("load the keyword search contract");
        drive
            .apply_contract(
                &search,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("apply the keyword search contract");
        let document_type = search
            .document_type_for_name("contractKeywords")
            .expect("the keyword document type");

        let mut fees = vec![];
        for keywords in [vec![], vec!["alpha".to_string(), "bravo".to_string()]] {
            drive
                .update_contract_keywords(
                    contract_id,
                    Identifier::new([8; 32]),
                    &keywords,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("set the keywords");
            let expected = search_entries_lookup_fee(
                &drive,
                contract_id,
                &["contractKeywords"],
                platform_version,
            );

            let mut operations = vec![];
            let documents = drive
                .fetch_contract_search_entries_operations(
                    &search,
                    document_type,
                    contract_id,
                    &BlockInfo::default(),
                    None,
                    &mut operations,
                    platform_version,
                )
                .expect("the entries are looked up");

            let mut found: Vec<String> = documents
                .iter()
                .map(|document| {
                    document
                        .properties()
                        .get("keyword")
                        .and_then(Value::as_text)
                        .expect("a keyword")
                        .to_string()
                })
                .collect();
            found.sort();
            assert_eq!(found, keywords);
            assert!(expected > 0, "the lookup of {keywords:?} costs nothing");
            assert!(
                matches!(
                    operations.as_slice(),
                    [PreCalculatedFeeResult(fee)] if *fee == FeeResult {
                        processing_fee: expected,
                        ..Default::default()
                    }
                ),
                "{operations:?} for a lookup of {expected}"
            );
            fees.push(expected);
        }
        assert!(
            fees[1] > fees[0],
            "reading documents costs more than finding none"
        );
    }
}
