use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::object_size_info::{DocumentAndContractInfo, DocumentInfo, OwnedDocumentInfo};
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::{DocumentV0Getters, DocumentV0Setters};
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Creates and returns the LowLeveLDriveOperations needed to update
    /// the documents in the Keyword Search contract for the contract description.
    ///
    /// v1 (protocol version 16) writes what v0 does for a contract with a description. For one
    /// without it deletes the documents of an earlier one, those the search contract holds: the
    /// `shortDescription`, and the `fullDescription`, which only a registration writes. A
    /// contract that gets a description again has a `shortDescription` alone.
    ///
    /// Every lookup of the documents there are is charged for, which v0 leaves out: its
    /// processing fee is one of the operations returned, whatever the update then writes.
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
        let contract = self
            .cache
            .system_data_contracts
            .load_keyword_search(platform_version)?;

        let mut operations: Vec<LowLevelDriveOperation> = vec![];

        let Some(description) = description else {
            for document_type_name in ["shortDescription", "fullDescription"] {
                let document_type = contract.document_type_for_name(document_type_name)?;

                let existing_documents = self.fetch_contract_search_entries_operations(
                    &contract,
                    document_type,
                    contract_id,
                    block_info,
                    transaction,
                    &mut operations,
                    platform_version,
                )?;

                for document in existing_documents {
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

            return Ok(operations);
        };

        let document_type = contract.document_type_for_name("shortDescription")?;

        let mut existing_documents = self.fetch_contract_search_entries_operations(
            &contract,
            document_type,
            contract_id,
            block_info,
            transaction,
            &mut operations,
            platform_version,
        )?;

        if existing_documents.len() > 1 {
            return Err(Error::Drive(DriveError::CorruptedContractIndexes(
                "There should be only one `shortDescription` document per contract in the Keyword Search contract".to_string(),
            )));
        }

        if existing_documents.is_empty() {
            // Add the new one
            operations.extend(self.add_new_contract_description_operations(
                contract_id,
                owner_id,
                description,
                true,
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )?);
        } else {
            // Replace the existing one
            let mut new_document = existing_documents.remove(0);
            new_document.set("description", Value::Text(description.clone()));
            new_document.set_updated_at(Some(block_info.time_ms));
            new_document.bump_revision();

            let info = DocumentAndContractInfo {
                owned_document_info: OwnedDocumentInfo {
                    document_info: DocumentInfo::DocumentOwnedInfo((new_document, None)),
                    owner_id: Some(owner_id.to_buffer()),
                },
                contract: &contract,
                document_type,
            };

            operations.extend(self.update_document_for_contract_operations(
                info,
                block_info,
                &mut None,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )?);
        }

        Ok(operations)
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::Drive;
    use crate::fees::op::LowLevelDriveOperation;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identifier::Identifier;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;

    const CONTRACT: Identifier = Identifier::new([7; 32]);
    const OWNER: Identifier = Identifier::new([8; 32]);

    /// A drive with the keyword search contract, where `CONTRACT` has `description`.
    fn drive_with_description(
        description: Option<&str>,
        platform_version: &PlatformVersion,
    ) -> Drive {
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
        if let Some(description) = description {
            drive
                .add_new_contract_description(
                    CONTRACT,
                    OWNER,
                    &description.to_string(),
                    false,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("add the description");
        }
        drive
    }

    /// The processing fee of looking up the entries of `document_types` the search contract
    /// holds of `CONTRACT`, as the state of `drive` is.
    fn lookup_fee(
        drive: &Drive,
        document_types: &[&str],
        platform_version: &PlatformVersion,
    ) -> u64 {
        let keyword_search =
            load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
                .expect("load keyword_search");
        let mut operations = vec![];
        for document_type in document_types {
            drive
                .fetch_contract_search_entries_operations(
                    &keyword_search,
                    keyword_search
                        .document_type_for_name(document_type)
                        .expect("the document type"),
                    CONTRACT,
                    &BlockInfo::default(),
                    None,
                    &mut operations,
                    platform_version,
                )
                .expect("the entries are looked up");
        }
        fee_of(drive, operations, platform_version).processing_fee
    }

    fn fee_of(
        drive: &Drive,
        operations: Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> FeeResult {
        drive
            .calculate_fee(
                None,
                Some(operations),
                &BlockInfo::default().epoch,
                platform_version,
            )
            .expect("the fee is calculated")
    }

    fn root_hash(drive: &Drive, platform_version: &PlatformVersion) -> [u8; 32] {
        drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("the root hash is read")
    }

    /// Setting a description, on a contract that has one and on one that has none, writes what
    /// generation 0 writes, and costs what it costs there plus the lookup of the existing
    /// `shortDescription`, which generation 0 reads for nothing. The estimate gains the same.
    #[test]
    fn should_write_what_generation_0_does_and_charge_the_lookup_on_top() {
        let latest = PlatformVersion::latest();
        let mut with_generation_0 = latest.clone();
        with_generation_0
            .drive
            .methods
            .contract
            .update
            .update_description = 0;
        for before in [None, Some("what the contract was for")] {
            let run = |platform_version: &PlatformVersion| {
                let drive = drive_with_description(before, platform_version);
                let lookup_fee = lookup_fee(&drive, &["shortDescription"], platform_version);
                let [estimated, applied] = [false, true].map(|apply| {
                    drive
                        .update_contract_description(
                            CONTRACT,
                            OWNER,
                            &"what the contract is for".to_string(),
                            &BlockInfo::default(),
                            apply,
                            None,
                            platform_version,
                        )
                        .expect("the description is set")
                });
                (
                    estimated,
                    applied,
                    root_hash(&drive, platform_version),
                    lookup_fee,
                )
            };

            let (estimated, applied, root_hash, lookup_fee) = run(latest);
            let (mut estimated_0, mut applied_0, root_hash_0, lookup_fee_0) =
                run(&with_generation_0);
            assert!(lookup_fee > 0, "the lookup of {before:?} costs nothing");
            assert_eq!(lookup_fee, lookup_fee_0, "{before:?}");
            estimated_0.processing_fee += lookup_fee;
            applied_0.processing_fee += lookup_fee;
            assert_eq!(
                (estimated, applied, root_hash),
                (estimated_0, applied_0, root_hash_0),
                "{before:?}"
            );
        }
    }

    /// A contract without a description pays for the lookups of both description entries,
    /// also when the search contract holds none of it and nothing is written.
    #[test]
    fn should_charge_both_lookups_of_a_contract_without_a_description() {
        let platform_version = PlatformVersion::latest();
        for before in [None, Some("what the contract was for")] {
            let drive = drive_with_description(before, platform_version);
            let lookup_fee = lookup_fee(
                &drive,
                &["shortDescription", "fullDescription"],
                platform_version,
            );
            assert!(lookup_fee > 0, "the lookups of {before:?} cost nothing");

            let operations = drive
                .update_contract_description_operations(
                    CONTRACT,
                    OWNER,
                    None,
                    &BlockInfo::default(),
                    &mut None,
                    None,
                    platform_version,
                )
                .expect("the operations are built");
            let writes = operations
                .iter()
                .filter(|operation| matches!(operation, LowLevelDriveOperation::GroveOperation(_)))
                .count();
            assert_eq!(writes > 0, before.is_some(), "{before:?}");

            let mut applied = vec![];
            drive
                .apply_batch_low_level_drive_operations(
                    None,
                    None,
                    operations,
                    &mut applied,
                    &platform_version.drive,
                )
                .expect("the operations are applied");
            let fee = fee_of(&drive, applied, platform_version);

            if before.is_none() {
                assert_eq!(
                    fee,
                    FeeResult {
                        processing_fee: lookup_fee,
                        ..Default::default()
                    }
                );
            } else {
                assert!(
                    fee.processing_fee > lookup_fee,
                    "{fee:?} holds the lookups, {lookup_fee}, and the deletes"
                );
            }
        }
    }
}
