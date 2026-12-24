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
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::platform_value::Value;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

impl Drive {
    /// Creates and returns the LowLeveLDriveOperations needed to update
    /// the documents in the Keyword Search contract for the contract keywords.
    ///
    /// v1 (protocol version 16) is v0, except that the deletes of the keywords the update
    /// drops are built knowing what else the update does to the group tree that references all
    /// keyword documents of a contract, `byContractId/<contract id>`. Deleting the last
    /// reference of a group deletes its trees with it, and v0 builds every delete as if it were
    /// the only operation:
    ///
    /// * With keywords in `keywords` the group stays. v0 cannot replace a contract's only
    ///   keyword, because its delete takes the group the new ones go into. Here the deletes
    ///   know the inserts, see that the batch writes into the group, and leave its trees. They
    ///   are not told of each other, which would change nothing but their cost: every such
    ///   update v0 can apply gets the operations v0 builds, for the same fee.
    /// * With none the deletes empty the group. v0 leaves its trees behind when there are
    ///   several, because each delete still sees the references of the others. Here each knows
    ///   the ones before it, and the last takes the trees with it. `update_contract` asks for
    ///   this from generation 4.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_contract_keywords_operations_v1(
        &self,
        contract_id: Identifier,
        owner_id: Identifier,
        keywords: &[String],
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        // The existing keywords tell which documents to delete and which keywords to add
        let contract = self
            .cache
            .system_data_contracts
            .load_keyword_search(platform_version)?;
        let document_type = contract.document_type_for_name("contractKeywords")?;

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

        let mut existing: BTreeMap<String, Identifier> = BTreeMap::new();
        for doc in query_outcome.documents_owned() {
            let kw = doc.properties().get_string("keyword")?;
            existing.insert(kw, doc.id());
        }

        // The inserts are built first, for the deletes to know them
        let keywords_to_add: Vec<String> = keywords
            .iter()
            .filter(|kw| !existing.contains_key(*kw))
            .cloned()
            .collect();
        let mut insert_operations = self.add_new_contract_keywords_operations(
            contract_id,
            owner_id,
            &keywords_to_add,
            block_info,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )?;

        // If an existing keyword is not in the new keyword set, we delete it
        let mut operations: Vec<LowLevelDriveOperation> = vec![];
        for (kw, doc_id) in &existing {
            if !keywords.contains(kw) {
                let known_operations = if keywords.is_empty() {
                    &mut operations
                } else {
                    &mut insert_operations
                };
                let delete_operations = self.force_delete_document_for_contract_operations(
                    *doc_id,
                    &contract,
                    document_type,
                    block_info,
                    None,
                    Some(known_operations),
                    estimated_costs_only_with_layer_info,
                    transaction,
                    platform_version,
                )?;
                operations.extend(delete_operations);
            }
        }

        operations.append(&mut insert_operations);

        Ok(operations)
    }
}

#[cfg(test)]
mod tests {
    use super::super::v0::tests::{
        contract_keywords_path, keyword_names, keywords_indexed_by_contract_id,
        sorted_document_keys, subtree_keys,
    };
    use crate::drive::Drive;
    use crate::error::Error;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identifier::Identifier;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use std::collections::BTreeSet;

    const CONTRACT: Identifier = Identifier::new([7; 32]);
    const NEIGHBOR: Identifier = Identifier::new([9; 32]);
    const OWNER: Identifier = Identifier::new([8; 32]);

    /// The keywords an update starts from, and the ones it sets.
    type Update = (&'static [&'static str], &'static [&'static str]);

    /// A drive with the keyword search contract, where `CONTRACT` has `keywords`.
    fn drive_with_keywords(keywords: &[&str], platform_version: &PlatformVersion) -> Drive {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let keyword_search =
            load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                .expect("load keyword_search");
        drive
            .apply_contract(
                &keyword_search,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("apply keyword_search");
        update(&drive, CONTRACT, keywords, true, platform_version).expect("add the keywords");
        drive
    }

    fn update(
        drive: &Drive,
        contract_id: Identifier,
        keywords: &[&str],
        apply: bool,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let keywords: Vec<String> = keywords.iter().map(|keyword| keyword.to_string()).collect();
        drive.update_contract_keywords(
            contract_id,
            OWNER,
            &keywords,
            &BlockInfo::default(),
            apply,
            None,
            platform_version,
        )
    }

    /// Asserts that the search index holds the keywords of `contracts` and nothing else, at
    /// every level of its trees: primary storage, the groups of both indexes, and what each
    /// group references.
    fn assert_index_holds_exactly(
        drive: &Drive,
        contracts: &[(Identifier, &[&str])],
        platform_version: &PlatformVersion,
    ) {
        let keyword_search =
            load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                .expect("load keyword_search");
        let keys_under = |segments: &[&[u8]]| {
            let mut path = contract_keywords_path(&keyword_search);
            path.extend(segments.iter().map(|segment| segment.to_vec()));
            subtree_keys(drive, path, platform_version)
        };

        let mut documents = vec![];
        for (contract_id, keywords) in contracts {
            let indexed = keywords_indexed_by_contract_id(drive, *contract_id, platform_version);
            let mut expected = keywords.to_vec();
            expected.sort();
            assert_eq!(keyword_names(&indexed), expected);
            assert_eq!(
                keys_under(&[b"contractId", contract_id.as_slice(), &[0]]),
                sorted_document_keys(&indexed),
                "the group of a contract references its keyword documents"
            );
            documents.extend(indexed);
        }

        assert_eq!(
            keys_under(&[&[0]]),
            sorted_document_keys(&documents),
            "primary storage holds the indexed documents alone"
        );
        let contract_ids: BTreeSet<Vec<u8>> = contracts.iter().map(|(id, _)| id.to_vec()).collect();
        assert_eq!(
            keys_under(&[b"contractId"]),
            Vec::from_iter(contract_ids),
            "every contract with keywords has a group, and no other"
        );
        let keywords: BTreeSet<&String> = documents.iter().map(|(keyword, _)| keyword).collect();
        assert_eq!(
            keys_under(&[b"keyword"]),
            Vec::from_iter(keywords.iter().map(|keyword| keyword.as_bytes().to_vec())),
            "every indexed keyword has a group, and no other"
        );
        for keyword in keywords {
            let with_keyword: Vec<_> = documents
                .iter()
                .filter(|(other, _)| other == keyword)
                .cloned()
                .collect();
            assert_eq!(
                keys_under(&[b"keyword", keyword.as_bytes(), &[0]]),
                sorted_document_keys(&with_keyword),
                "the group of {keyword} references the documents with it"
            );
        }

        let issues = drive
            .grove
            .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("verify_grovedb must run");
        assert!(issues.is_empty(), "grovedb reported issues: {issues:?}");
    }

    fn assert_estimate_covers(estimated: &FeeResult, applied: &FeeResult) {
        assert!(
            estimated.storage_fee >= applied.storage_fee
                && estimated.processing_fee >= applied.processing_fee,
            "estimated {estimated:?} under the applied {applied:?}"
        );
    }

    #[test]
    fn should_replace_a_contracts_only_keyword() {
        let platform_version = PlatformVersion::latest();
        let updates: [Update; 2] = [
            (&["alpha"], &["bravo"]),
            (&["alpha"], &["bravo", "charlie", "delta"]),
        ];
        for (before, after) in updates {
            let drive = drive_with_keywords(before, platform_version);

            // Twice, for the second to start from what the first left; and back again, which
            // for a single keyword is a third replacement of an only one
            for keywords in [after, &["echo"], before] {
                let estimated = update(&drive, CONTRACT, keywords, false, platform_version)
                    .expect("the replacement is estimated");
                let applied = update(&drive, CONTRACT, keywords, true, platform_version)
                    .expect("the replacement is applied");

                assert_estimate_covers(&estimated, &applied);
                assert_index_holds_exactly(&drive, &[(CONTRACT, keywords)], platform_version);
            }
        }
    }

    /// A keyword group another contract is in stays when this contract leaves it, and is the
    /// one this contract joins.
    #[test]
    fn should_replace_a_contracts_only_keyword_beside_a_contract_sharing_one() {
        let platform_version = PlatformVersion::latest();
        for shared in ["alpha", "bravo"] {
            let drive = drive_with_keywords(&["alpha"], platform_version);
            update(&drive, NEIGHBOR, &[shared], true, platform_version)
                .expect("add the neighbor's keyword");

            update(&drive, CONTRACT, &["bravo"], true, platform_version)
                .expect("the replacement is applied");

            assert_index_holds_exactly(
                &drive,
                &[(CONTRACT, &["bravo"]), (NEIGHBOR, &[shared])],
                platform_version,
            );
        }
    }

    /// Clearing the keywords leaves neither a document nor a group of the contract behind,
    /// where generation 0 left the group of several, empty. A contract sharing one keeps its
    /// own.
    #[test]
    fn should_leave_no_trees_behind_when_clearing_a_contracts_keywords() {
        let platform_version = PlatformVersion::latest();
        let keyword_sets: [&[&str]; 3] = [
            &["alpha"],
            &["alpha", "bravo"],
            &["alpha", "bravo", "charlie", "delta"],
        ];
        for keywords in keyword_sets {
            for neighbor_keywords in [None, Some(&["alpha"][..])] {
                let drive = drive_with_keywords(keywords, platform_version);
                let mut left: Vec<(Identifier, &[&str])> = vec![];
                if let Some(neighbor_keywords) = neighbor_keywords {
                    update(&drive, NEIGHBOR, neighbor_keywords, true, platform_version)
                        .expect("add the neighbor's keyword");
                    left.push((NEIGHBOR, neighbor_keywords));
                }

                let estimated = update(&drive, CONTRACT, &[], false, platform_version)
                    .expect("the clearing is estimated");
                let applied = update(&drive, CONTRACT, &[], true, platform_version)
                    .expect("the clearing is applied");

                assert_estimate_covers(&estimated, &applied);
                assert_index_holds_exactly(&drive, &left, platform_version);
            }
        }
    }

    /// Every update generation 0 can apply that leaves the contract a keyword leaves the same
    /// state for the same fee, and is estimated the same. Both generations run under the latest
    /// protocol version, so nothing but the keyword update differs.
    #[test]
    fn should_write_and_charge_what_generation_0_does_for_updates_it_can_apply() {
        let latest = PlatformVersion::latest();
        let mut with_generation_0 = latest.clone();
        with_generation_0
            .drive
            .methods
            .contract
            .update
            .update_keywords = 0;
        let updates: [Update; 7] = [
            (&["alpha"], &["alpha", "bravo"]),
            (&["alpha", "bravo"], &["alpha", "bravo"]),
            (&["alpha", "bravo"], &["alpha"]),
            (&["alpha", "bravo"], &["charlie"]),
            (&["alpha", "bravo"], &["charlie", "delta"]),
            (&["alpha", "bravo", "charlie"], &["bravo", "delta"]),
            // A single delete empties the group alone, which generation 0 does as well
            (&["alpha"], &[]),
        ];
        for (before, after) in updates {
            let run = |platform_version: &PlatformVersion| {
                let drive = drive_with_keywords(before, platform_version);
                let estimated = update(&drive, CONTRACT, after, false, platform_version)
                    .expect("the update is estimated");
                let applied = update(&drive, CONTRACT, after, true, platform_version)
                    .expect("the update is applied");
                assert_estimate_covers(&estimated, &applied);
                let root_hash = drive
                    .grove
                    .root_hash(None, &platform_version.drive.grove_version)
                    .unwrap()
                    .expect("the root hash is read");
                (estimated, applied, root_hash)
            };

            assert_eq!(
                run(latest),
                run(&with_generation_0),
                "{before:?} to {after:?}"
            );
        }
    }
}
