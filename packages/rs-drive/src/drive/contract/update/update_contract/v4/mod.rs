use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    /// Adds the operations for updating a contract.
    ///
    /// The generation 3 operations, plus the deletes of the entries the keyword search contract
    /// holds of what the contract no longer lists. Generation 3 updates the entries of a
    /// contract that lists keywords, and of one with a description, and leaves them otherwise,
    /// so a contract kept being found by what an update had removed from it. Here an update
    /// that lists no keywords deletes the contract's keyword entries, and one without a
    /// description deletes its `shortDescription` and `fullDescription` entries.
    ///
    /// What the search contract holds decides, not what `original_contract` listed: entries an
    /// update left behind before protocol version 16 are deleted by the next update of their
    /// contract that does not list them. A contract without entries gets no operation for it.
    ///
    /// The update that adds fee shares (`config.feeShares`) to a contract that declared none
    /// also creates the contract's fee shares tree, as `insert_contract` 4 does for a contract
    /// created with them: one holding per allocation. A contract that already declared fee
    /// shares keeps its tree as it is: the declaration never changes
    /// (`DataContractConfig::validate_update` 3), and the holdings say who holds what since.
    /// No protocol version admits a contract that declares fee shares yet, so no update on a
    /// network takes this branch.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn update_contract_add_operations_v4(
        &self,
        contract_element: Element,
        contract: &DataContract,
        original_contract: &DataContract,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // The fee shares the update adds, with the flags its trees take: those of the
        // contract's element, read before the element moves, and only for such an update.
        let added_fee_shares = match contract.config().fee_shares() {
            Some(fee_shares) if original_contract.config().fee_shares().is_none() => Some((
                fee_shares,
                StorageFlags::map_some_element_flags_ref(contract_element.get_flags())?,
            )),
            _ => None,
        };

        self.update_contract_add_operations_v3(
            contract_element,
            contract,
            original_contract,
            block_info,
            estimated_costs_only_with_layer_info,
            transaction,
            drive_operations,
            platform_version,
        )?;

        drive_operations.extend(self.delete_unlisted_search_entries_operations(
            contract,
            block_info,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )?);

        if let Some((fee_shares, storage_flags)) = added_fee_shares {
            self.insert_contract_fee_shares_operations(
                contract.id().to_buffer(),
                fee_shares,
                storage_flags.as_ref(),
                estimated_costs_only_with_layer_info,
                drive_operations,
                platform_version,
            )?;
        }

        Ok(())
    }

    /// The deletes of the entries the keyword search contract holds of `contract` though it
    /// lists no keywords, or has no description. Both are looked up in state, also for an
    /// estimate, which then prices the deletes of the entries there are. The lookups are
    /// charged for, also where they find nothing to delete.
    pub(in crate::drive::contract) fn delete_unlisted_search_entries_operations(
        &self,
        contract: &DataContract,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut operations = vec![];

        if contract.keywords().is_empty() {
            operations.extend(self.update_contract_keywords_operations(
                contract.id(),
                contract.owner_id(),
                &[],
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )?);
        }

        if contract.description().is_none() {
            operations.extend(self.update_contract_description_operations(
                contract.id(),
                contract.owner_id(),
                None,
                block_info,
                estimated_costs_only_with_layer_info,
                transaction,
                platform_version,
            )?);
        }

        Ok(operations)
    }

    /// What the estimate of an update adds to the registration it is priced as: the deletes
    /// of [`Self::delete_unlisted_search_entries_operations`] with their lookups, and the
    /// lookups an update makes of the entries of what `contract` lists, the one of
    /// `update_contract_keywords_operations` 1 and the one of
    /// `update_contract_description_operations` 1. A registration looks nothing up, so its
    /// operations hold none of them.
    pub(in crate::drive::contract) fn update_search_entries_estimate_operations(
        &self,
        contract: &DataContract,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut operations = self.delete_unlisted_search_entries_operations(
            contract,
            block_info,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        )?;

        let search_contract = self
            .cache
            .system_data_contracts
            .load_keyword_search(platform_version)?;
        let listed = [
            (!contract.keywords().is_empty()).then_some("contractKeywords"),
            contract.description().map(|_| "shortDescription"),
        ];
        for document_type_name in listed.into_iter().flatten() {
            self.fetch_contract_search_entries_operations(
                &search_contract,
                search_contract.document_type_for_name(document_type_name)?,
                contract.id(),
                block_info,
                transaction,
                &mut operations,
                platform_version,
            )?;
        }

        Ok(operations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::contract::update::search_entries::tests::search_entries_lookup_fee;
    use crate::util::storage_flags::StorageFlags;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::data_contract::accessors::v1::DataContractV1Setters;
    use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Setters;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
    use dpp::data_contract::DataContractFactory;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identifier::Identifier;
    use dpp::platform_value::platform_value;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use grovedb::query_result_type::QueryResultType;
    use grovedb::{PathQuery, Query};
    use std::collections::BTreeMap;

    /// The keywords and the description a contract lists.
    type Listing<'a> = (&'a [&'a str], Option<&'a str>);

    const NOTHING: Listing = (&[], None);

    /// The document types an update writes the entries of, and the one only a registration does.
    const LISTED: &[&str] = &["contractKeywords", "shortDescription"];
    const FULL_DESCRIPTION: &[&str] = &["fullDescription"];
    const ALL: &[&str] = &["contractKeywords", "shortDescription", "fullDescription"];

    /// The tables of the latest protocol version with generation 3, to compare with.
    fn latest_with_generation_3() -> PlatformVersion {
        let mut platform_version = PlatformVersion::latest().clone();
        let update = &mut platform_version.drive.methods.contract.update;
        update.update_contract = 3;
        platform_version
    }

    fn drive_with_search_contract(platform_version: &PlatformVersion) -> Drive {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let search = load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)
            .expect("load the keyword search contract");
        apply(&drive, &search, true, platform_version);
        drive
    }

    /// A small contract with one document type, listing `listing`. Its id follows `owner`.
    fn contract(owner: u8, listing: Listing, platform_version: &PlatformVersion) -> DataContract {
        let mut contract = DataContractFactory::new(platform_version.protocol_version)
            .expect("the contract factory")
            .create_with_value_config(
                Identifier::new([owner; 32]),
                1,
                platform_value!({
                    "note": {
                        "type": "object",
                        "properties": {
                            "message": { "type": "string", "position": 0, "maxLength": 10 }
                        },
                        "additionalProperties": false
                    }
                }),
                None,
                None,
            )
            .expect("the contract is built")
            .data_contract_owned();
        list(&mut contract, listing);
        contract
    }

    fn list(contract: &mut DataContract, (keywords, description): Listing) {
        contract.set_keywords(keywords.iter().map(|keyword| keyword.to_string()).collect());
        contract.set_description(description.map(str::to_string));
    }

    fn apply(
        drive: &Drive,
        contract: &DataContract,
        apply: bool,
        platform_version: &PlatformVersion,
    ) -> FeeResult {
        drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                apply,
                StorageFlags::optional_default_as_cow(),
                None,
                platform_version,
            )
            .expect("the contract is applied")
    }

    /// Updates `contract` to `listing`, and asserts that the estimate covers the fee.
    fn update(
        drive: &Drive,
        contract: &mut DataContract,
        listing: Listing,
        platform_version: &PlatformVersion,
    ) {
        list(contract, listing);
        contract.increment_version();
        let estimated = apply(drive, contract, false, platform_version);
        let applied = apply(drive, contract, true, platform_version);
        assert!(
            estimated.total_base_fee() >= applied.total_base_fee(),
            "estimated {estimated:?} under the applied {applied:?}"
        );
    }

    /// The path and key of every element under the entries of `document_types` in the search
    /// contract, the empty trees among them.
    fn search_entries(
        drive: &Drive,
        document_types: &[&str],
        platform_version: &PlatformVersion,
    ) -> Vec<Vec<Vec<u8>>> {
        let search = SystemDataContract::KeywordSearch.id();
        let mut paths: Vec<Vec<Vec<u8>>> = document_types
            .iter()
            .map(|document_type| {
                vec![
                    vec![crate::drive::RootTree::DataContractDocuments as u8],
                    search.to_vec(),
                    vec![1],
                    document_type.as_bytes().to_vec(),
                ]
            })
            .collect();
        let mut entries = vec![];
        while let Some(path) = paths.pop() {
            let (elements, _) = drive
                .grove
                .query_raw(
                    &PathQuery::new_unsized(path.clone(), Query::new_range_full()),
                    false,
                    true,
                    true,
                    QueryResultType::QueryKeyElementPairResultType,
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("the tree is read");
            for (key, element) in elements.to_key_elements() {
                let mut entry = path.clone();
                entry.push(key);
                if element.is_any_tree() {
                    paths.push(entry.clone());
                }
                entries.push(entry);
            }
        }
        entries.sort();
        entries
    }

    /// What the search contract holds of `document_types` when `contracts` are registered as
    /// they are.
    fn entries_of_registered(
        contracts: &[&DataContract],
        document_types: &[&str],
        platform_version: &PlatformVersion,
    ) -> Vec<Vec<Vec<u8>>> {
        let drive = drive_with_search_contract(platform_version);
        for contract in contracts {
            apply(&drive, contract, true, platform_version);
        }
        search_entries(&drive, document_types, platform_version)
    }

    fn assert_grovedb_is_sound(drive: &Drive, platform_version: &PlatformVersion) {
        let issues = drive
            .grove
            .verify_grovedb(None, true, false, &platform_version.drive.grove_version)
            .expect("verify_grovedb must run");
        assert!(issues.is_empty(), "grovedb reported issues: {issues:?}");
    }

    /// An update leaves in the search contract what a registration of the updated contract
    /// writes there, down to the trees: nothing of what it no longer lists, no empty group,
    /// and the entries of another contract with the same keyword and description untouched.
    /// The full description goes with the description, and does not come back with it.
    #[test]
    fn should_delete_the_search_entries_an_update_no_longer_lists() {
        let platform_version = PlatformVersion::latest();
        let description = Some("what the contract is for");
        let one: &[&str] = &["alpha"];
        let several: &[&str] = &["alpha", "bravo", "charlie", "delta"];
        let updates: [(Listing, Listing); 9] = [
            ((one, None), NOTHING),
            ((several, None), NOTHING),
            ((&[], description), NOTHING),
            ((one, description), NOTHING),
            ((several, description), NOTHING),
            ((several, description), (&[], description)),
            ((several, description), (several, None)),
            ((several, description), (one, None)),
            ((several, description), (&["echo"], None)),
        ];
        let neighbor = contract(9, (one, description), platform_version);
        for (before, after) in updates {
            for neighbors in [&[][..], &[&neighbor][..]] {
                let drive = drive_with_search_contract(platform_version);
                for neighbor in neighbors {
                    apply(&drive, neighbor, true, platform_version);
                }
                let mut updated = contract(8, before, platform_version);
                apply(&drive, &updated, true, platform_version);
                let mut has_full_description = before.1.is_some();

                // Back again after it, for what was deleted to be written once more, and
                // deleted once more
                for listing in [after, before, after] {
                    update(&drive, &mut updated, listing, platform_version);

                    let registered = contract(8, listing, platform_version);
                    let mut contracts = neighbors.to_vec();
                    contracts.push(&registered);
                    assert_eq!(
                        search_entries(&drive, LISTED, platform_version),
                        entries_of_registered(&contracts, LISTED, platform_version),
                        "{before:?} updated to {listing:?}"
                    );
                    has_full_description &= listing.1.is_some();
                    if !has_full_description {
                        contracts.pop();
                    }
                    assert_eq!(
                        search_entries(&drive, FULL_DESCRIPTION, platform_version),
                        entries_of_registered(&contracts, FULL_DESCRIPTION, platform_version),
                        "the full description, {before:?} updated to {listing:?}"
                    );
                    assert_grovedb_is_sound(&drive, platform_version);
                }
            }
        }
    }

    /// Protocol versions 14 and 15 leave the entries of what an update no longer lists. The
    /// next update of that contract at protocol version 16 deletes them, and those of a
    /// contract that is not updated stay.
    #[test]
    fn should_delete_what_an_update_before_version_16_left() {
        let latest = PlatformVersion::latest();
        let listing: Listing = (&["alpha", "bravo"], Some("what the contract is for"));
        for protocol_version in [14, 15] {
            let before = PlatformVersion::get(protocol_version).expect("a known version");
            let drive = drive_with_search_contract(before);
            let mut cleared = contract(8, listing, before);
            let mut cleared_neighbor = contract(9, listing, before);
            apply(&drive, &cleared, true, before);
            apply(&drive, &cleared_neighbor, true, before);
            let registered = search_entries(&drive, ALL, before);

            for contract in [&mut cleared, &mut cleared_neighbor] {
                update(&drive, contract, NOTHING, before);
            }
            assert_eq!(
                search_entries(&drive, ALL, before),
                registered,
                "protocol version {protocol_version} leaves every entry"
            );

            update(&drive, &mut cleared, NOTHING, latest);

            assert_eq!(
                search_entries(&drive, ALL, latest),
                entries_of_registered(&[&contract(9, listing, latest)], ALL, latest),
                "the entries of the contract updated at the latest version are gone"
            );
            assert_grovedb_is_sound(&drive, latest);
        }
    }

    /// The processing fee of looking up the entries of `document_types` the search contract
    /// holds of `contract`, as the state of `drive` is.
    fn lookup_fee(
        drive: &Drive,
        contract: &DataContract,
        document_types: &[&str],
        platform_version: &PlatformVersion,
    ) -> u64 {
        search_entries_lookup_fee(drive, contract.id(), document_types, platform_version)
    }

    /// The document types an update of a contract listing `listing` looks up to delete the
    /// entries of what it does not list.
    fn unlisted((keywords, description): Listing) -> Vec<&'static str> {
        let mut document_types = vec![];
        if keywords.is_empty() {
            document_types.push("contractKeywords");
        }
        if description.is_none() {
            document_types.extend(["shortDescription", "fullDescription"]);
        }
        document_types
    }

    /// The updates that reach this path with nothing to delete write what they did under
    /// generation 3, and cost what they did plus the lookups that find nothing: an ordinary
    /// update, a token configuration update, and the upgrade of a system contract, also where
    /// the search contract is not in state. The estimate is the same under both, as it prices
    /// the lookups of an update whatever its generation.
    #[test]
    fn should_charge_only_the_lookups_for_an_update_without_entries_to_delete() {
        let latest = PlatformVersion::latest();
        let generation_3 = latest_with_generation_3();

        let plain = contract(8, NOTHING, latest);
        let mut plain_updated = plain.clone();
        plain_updated.increment_version();

        let listing: Listing = (&["alpha", "bravo"], Some("what the contract is for"));
        let mut token = contract(8, listing, latest);
        token.set_tokens(BTreeMap::from([(
            0,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        )]));
        let mut token_updated = token.clone();
        token_updated
            .tokens_mut()
            .expect("the contract has tokens")
            .get_mut(&0)
            .expect("the token")
            .set_max_supply(Some(1_000_000));
        token_updated.increment_version();

        let version_15 = PlatformVersion::get(15).expect("a known version");
        let dashpay = |platform_version| {
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)
                .expect("load the DashPay contract")
        };

        let mut updates = vec![(true, listing, token.clone(), token_updated)];
        for search_contract_in_state in [true, false] {
            updates.push((
                search_contract_in_state,
                NOTHING,
                plain.clone(),
                plain_updated.clone(),
            ));
            updates.push((
                search_contract_in_state,
                NOTHING,
                dashpay(version_15),
                dashpay(latest),
            ));
        }
        for (search_contract_in_state, listing, original, updated) in updates {
            let run = |platform_version: &PlatformVersion| {
                let drive = if search_contract_in_state {
                    drive_with_search_contract(platform_version)
                } else {
                    setup_drive_with_initial_state_structure(Some(platform_version))
                };
                apply(&drive, &original, true, platform_version);
                let lookup_fee = lookup_fee(&drive, &updated, &unlisted(listing), platform_version);
                let estimated = apply(&drive, &updated, false, platform_version);
                let applied = apply(&drive, &updated, true, platform_version);
                let root_hash = drive
                    .grove
                    .root_hash(None, &platform_version.drive.grove_version)
                    .unwrap()
                    .expect("the root hash is read");
                (estimated, applied, root_hash, lookup_fee)
            };
            let (estimated, applied, root_hash, lookup_fee) = run(latest);
            let (estimated_3, mut applied_3, root_hash_3, lookup_fee_3) = run(&generation_3);
            assert_eq!(lookup_fee, lookup_fee_3, "{:?}", updated.id());
            assert_eq!(
                lookup_fee > 0,
                !unlisted(listing).is_empty(),
                "{:?}",
                updated.id()
            );
            applied_3.processing_fee += lookup_fee;
            assert_eq!(
                (estimated, applied, root_hash),
                (estimated_3, applied_3, root_hash_3),
                "{:?}",
                updated.id()
            );
        }
    }

    /// The fee of an update holds the lookups of the search entries of its contract, one of the
    /// keyword entries and one of the `shortDescription`, with one of the `fullDescription`
    /// when the contract has no description, and the estimate holds the same: a contract whose
    /// search entries take more to read pays that much more for an update that leaves them as
    /// they are, and is estimated that much higher.
    #[test]
    fn should_charge_and_estimate_the_lookups_of_what_an_update_lists() {
        let platform_version = PlatformVersion::latest();
        let few: Listing = (&["alpha"], Some("what"));
        let many: Listing = (
            &["alpha", "bravo", "charlie", "delta", "echo", "foxtrot"],
            Some("what the contract is for, at some length"),
        );
        let run = |listing: Listing| {
            let drive = drive_with_search_contract(platform_version);
            let mut updated = contract(8, listing, platform_version);
            apply(&drive, &updated, true, platform_version);
            let lookup_fee = lookup_fee(
                &drive,
                &updated,
                &["contractKeywords", "shortDescription"],
                platform_version,
            );
            updated.increment_version();
            let estimated = apply(&drive, &updated, false, platform_version);
            let applied = apply(&drive, &updated, true, platform_version);
            (estimated, applied, lookup_fee)
        };
        let (estimated_few, applied_few, lookup_fee_few) = run(few);
        let (estimated_many, applied_many, lookup_fee_many) = run(many);

        assert!(lookup_fee_many > lookup_fee_few);
        // The contracts differ in what they list, which is stored with them, so the fees of
        // their updates differ by more than the lookups
        for (few, many) in [(applied_few, applied_many), (estimated_few, estimated_many)] {
            assert!(
                many.processing_fee >= few.processing_fee + lookup_fee_many - lookup_fee_few,
                "{many:?} against {few:?}"
            );
        }
    }

    /// An update is estimated as the registration of the updated contract. One that clears the
    /// most entries a contract can have lists nothing, so only the deletes the estimate adds
    /// grow with them: the processing fee is covered with room for a much larger index.
    #[test]
    fn should_cover_the_clearing_of_the_most_entries_with_the_estimate() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_search_contract(platform_version);
        for owner in 10..110 {
            let keywords = [format!("first{owner}"), format!("second{owner}")];
            let neighbor = contract(
                owner,
                (&[&keywords[0], &keywords[1]], Some("another contract")),
                platform_version,
            );
            apply(&drive, &neighbor, true, platform_version);
        }
        let limits = &platform_version.system_limits;
        let keywords: Vec<String> = (0..limits.max_contract_keywords)
            .map(|number| {
                format!(
                    "{number:0>width$}",
                    width = usize::from(limits.max_contract_keyword_length)
                )
            })
            .collect();
        let keywords: Vec<&str> = keywords.iter().map(String::as_str).collect();
        let description = "d".repeat(usize::from(limits.max_contract_description_length));
        let mut cleared = contract(8, (&keywords, Some(&description)), platform_version);
        apply(&drive, &cleared, true, platform_version);

        list(&mut cleared, NOTHING);
        cleared.increment_version();
        let estimated = apply(&drive, &cleared, false, platform_version);
        let applied = apply(&drive, &cleared, true, platform_version);
        assert!(
            estimated.processing_fee > 5 * applied.processing_fee,
            "estimated {estimated:?} for the applied {applied:?}"
        );
    }

    /// The keyword search contract v2 says its documents may leave state (v16 note 51). That
    /// decides what may refer to one, and nothing about the entries: contracts are registered
    /// and updated for the same fee as under v1, estimated the same, and leave the same entries.
    #[test]
    fn should_store_and_charge_the_same_under_both_versions_of_the_search_contract() {
        let latest = PlatformVersion::latest();
        let mut with_version_1 = latest.clone();
        with_version_1.system_data_contracts.keyword_search = 1;
        let description = Some("what the contract is for");
        let several: &[&str] = &["alpha", "bravo", "charlie"];
        let listings: [Listing; 7] = [
            (several, description),
            (several, description),
            (&["alpha"], Some("another description")),
            (&["delta"], None),
            NOTHING,
            NOTHING,
            (several, description),
        ];
        let run = |platform_version: &PlatformVersion| {
            let drive = drive_with_search_contract(platform_version);
            let mut updated = contract(8, listings[0], platform_version);
            listings.map(|listing| {
                list(&mut updated, listing);
                let fees =
                    [false, true].map(|applied| apply(&drive, &updated, applied, platform_version));
                updated.increment_version();
                (fees, search_entries(&drive, ALL, platform_version))
            })
        };

        assert_eq!(run(latest), run(&with_version_1));
    }
}
