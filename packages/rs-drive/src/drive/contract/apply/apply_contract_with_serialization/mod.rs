use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::util::estimated_layers::EstimatedLayers;
use crate::util::storage_flags::StorageFlags;
use dpp::block::block_info::BlockInfo;
use dpp::data_contract::DataContract;
use dpp::fee::fee_result::FeeResult;

use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::borrow::Cow;

mod v0;
mod v1;
mod v2;

/// Drive contract application methods.
impl Drive {
    /// Applies a contract with its serialization.
    ///
    /// This method delegates the contract application to the appropriate versioned method
    /// according to the drive version.
    ///
    /// # Arguments
    ///
    /// * `contract` - A reference to the `DataContract` to be applied.
    /// * `contract_serialization` - The bytes Drive stores the contract as at `platform_version`
    ///   ([`DataContract::serialize_to_storage_bytes`]): from protocol version 15 its compiled
    ///   form (format version 2, and from protocol version 16 format version 4 for a contract
    ///   held as typed definitions), not the bytes state transitions carry.
    /// * `block_info` - A `BlockInfo` object containing information about the block where
    ///   the contract is being applied.
    /// * `apply` - A boolean indicating whether the contract should be applied (`true`) or not (`false`).
    /// * `storage_flags` - An optional `Cow<StorageFlags>` containing the storage flags for the contract.
    /// * `transaction` - A `TransactionArg` object representing the transaction to be used
    ///   for applying the contract.
    /// * `drive_version` - The `DriveVersion` to determine which version of contract application to use.
    ///
    /// # Returns
    ///
    /// * `Result<FeeResult, Error>` - If successful, returns a `FeeResult` representing the fee
    ///   for applying the contract. If an error occurs during the contract application or fee calculation,
    ///   returns an `Error`.
    ///
    /// # Errors
    ///
    /// This function returns an error if the contract application or fee calculation fails, or if
    /// the provided drive version does not match any known versions.
    ///
    /// Crate-private: the bytes are trusted to be what [`serialize_contract_for_storage`]
    /// gives for `contract`, so only Drive's own writers, which make them with it, pass them.
    ///
    /// [`serialize_contract_for_storage`]: crate::drive::contract::serialize_contract_for_storage
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_contract_with_serialization(
        &self,
        contract: &DataContract,
        contract_serialization: Vec<u8>,
        block_info: BlockInfo,
        apply: bool,
        storage_flags: Option<Cow<StorageFlags>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .apply
            .apply_contract_with_serialization
        {
            0 => self.apply_contract_with_serialization_v0(
                contract,
                contract_serialization,
                block_info,
                apply,
                storage_flags,
                transaction,
                platform_version,
            ),
            1 => self.apply_contract_with_serialization_v1(
                contract,
                contract_serialization,
                block_info,
                apply,
                storage_flags,
                transaction,
                platform_version,
            ),
            2 => self.apply_contract_with_serialization_v2(
                contract,
                contract_serialization,
                block_info,
                apply,
                storage_flags,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "apply_contract_with_serialization".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }

    /// Gets the operations for applying a contract with its serialization.
    ///
    /// This method delegates the operation gathering for applying a contract to the appropriate versioned method
    /// according to the drive version.
    ///
    /// # Arguments
    ///
    /// * `contract` - A reference to the `DataContract` to be applied.
    /// * `contract_serialization` - The bytes Drive stores the contract as at `platform_version`
    ///   ([`DataContract::serialize_to_storage_bytes`]): from protocol version 15 its compiled
    ///   form (format version 2, and from protocol version 16 format version 4 for a contract
    ///   held as typed definitions), not the bytes state transitions carry.
    /// * `block_info` - A `BlockInfo` object containing information about the block where
    ///   the contract is being applied.
    /// * `estimated_costs_only_with_layer_info` - A mutable reference to an `Option` of an `EstimatedLayers`
    ///   containing estimated layer information. If provided (`Some`), only the estimated costs will be updated.
    /// * `storage_flags` - An optional `Cow<StorageFlags>` containing the storage flags for the contract.
    /// * `transaction` - A `TransactionArg` object representing the transaction to be used
    ///   for applying the contract.
    /// * `drive_version` - The `DriveVersion` to determine which version of contract operations application to use.
    ///
    /// # Returns
    ///
    /// * `Result<Vec<LowLevelDriveOperation>, Error>` - If successful, returns a vector of `LowLevelDriveOperation`
    ///   containing the operations for applying the contract. If an error occurs during the operation gathering,
    ///   returns an `Error`.
    ///
    /// # Errors
    ///
    /// This function returns an error if the operation gathering fails, or if the provided drive version does not
    /// match any known versions.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_contract_with_serialization_operations(
        &self,
        contract: &DataContract,
        contract_serialization: Vec<u8>,
        block_info: &BlockInfo,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        storage_flags: Option<Cow<StorageFlags>>,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .apply
            .apply_contract_with_serialization
        {
            0 => self.apply_contract_with_serialization_operations_v0(
                contract,
                contract_serialization,
                block_info,
                estimated_costs_only_with_layer_info,
                storage_flags,
                transaction,
                platform_version,
            ),
            1 => self.apply_contract_with_serialization_operations_v1(
                contract,
                contract_serialization,
                block_info,
                estimated_costs_only_with_layer_info,
                storage_flags,
                transaction,
                platform_version,
            ),
            2 => self.apply_contract_with_serialization_operations_v2(
                contract,
                contract_serialization,
                block_info,
                estimated_costs_only_with_layer_info,
                storage_flags,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "apply_contract_with_serialization_operations".to_string(),
                known_versions: vec![0, 1, 2],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
    use crate::drive::Drive;
    use crate::error::drive::DriveError;
    use crate::error::Error;
    use crate::util::test_helpers::held_as_definitions::held_as_definitions;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::config::v0::DataContractConfigSettersV0;
    use dpp::data_contract::DataContract;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::PlatformVersion;
    use grovedb::Element;

    fn protocol_version_14() -> &'static PlatformVersion {
        PlatformVersion::get(14).expect("expected protocol version 14")
    }

    fn fixture_contract(platform_version: &PlatformVersion) -> DataContract {
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned()
    }

    /// The bytes stored for the contract: at its key 0, or the latest revision a contract
    /// keeping history refers to there.
    fn stored_bytes(drive: &Drive, contract: &DataContract) -> Vec<u8> {
        let grove_version = &PlatformVersion::latest().drive.grove_version;
        let id = contract.id_ref().as_bytes();
        let element = match drive
            .grove
            .get_raw((&contract_root_path(id)).into(), &[0], None, grove_version)
            .unwrap()
            .expect("expected the contract to be stored")
        {
            Element::Tree(..) => drive
                .grove
                .get(
                    &contract_keeping_history_root_path(id),
                    &[0],
                    None,
                    grove_version,
                )
                .unwrap()
                .expect("expected the latest revision"),
            element => element,
        };
        match element {
            Element::Item(bytes, _) => bytes,
            other => panic!("expected an item, got {other:?}"),
        }
    }

    fn apply_at(
        drive: &Drive,
        contract: &DataContract,
        time_ms: u64,
        platform_version: &PlatformVersion,
    ) {
        let block_info = BlockInfo {
            time_ms,
            ..Default::default()
        };
        drive
            .apply_contract(contract, block_info, true, None, None, platform_version)
            .expect("expected to apply the contract");
    }

    /// The times of the revisions Drive holds of a contract keeping history. A contract
    /// written again at a later time gets another revision, so an apply that leaves the
    /// contract alone is told from one that writes the same bytes again.
    fn revision_times(drive: &Drive, contract: &DataContract) -> Vec<u64> {
        drive
            .fetch_contract_with_history(
                contract.id().to_buffer(),
                None,
                0,
                None,
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to fetch the contract's history")
            .keys()
            .copied()
            .collect()
    }

    #[test]
    fn should_not_rewrite_an_unchanged_contract_stored_before_protocol_version_15() {
        let drive = setup_drive_with_initial_state_structure(None);
        let contract = fixture_contract(protocol_version_14());
        apply_at(&drive, &contract, 0, protocol_version_14());
        let stored = stored_bytes(&drive, &contract);
        assert_eq!(stored[0], 1);

        apply_at(&drive, &contract, 0, PlatformVersion::latest());
        assert_eq!(stored_bytes(&drive, &contract), stored);
    }

    #[test]
    fn should_not_rewrite_an_unchanged_contract_keeping_history_stored_before_protocol_version_15()
    {
        let drive = setup_drive_with_initial_state_structure(None);
        let mut contract = fixture_contract(protocol_version_14());
        contract.config_mut().set_keeps_history(true);
        apply_at(&drive, &contract, 1_000, protocol_version_14());
        let stored = stored_bytes(&drive, &contract);
        assert_eq!(stored[0], 1);

        // A rewrite at a later time would add a revision
        apply_at(&drive, &contract, 2_000, PlatformVersion::latest());
        assert_eq!(stored_bytes(&drive, &contract), stored);
        assert_eq!(revision_times(&drive, &contract), vec![1_000]);
    }

    /// An update stores the contract in the format its protocol version stores, and from
    /// protocol version 16 in the form it is held in: with its schemas and its compiled
    /// document types at protocol version 15 (format version 2), the same from protocol
    /// version 16 for a contract held as schemas, and as its typed definitions with them
    /// (format version 4) for a contract held as definitions.
    #[test]
    fn should_store_a_contract_updated_from_protocol_version_15_compiled() {
        let latest = PlatformVersion::latest();
        for (platform_version, as_definitions, format) in [
            (
                PlatformVersion::get(15).expect("expected protocol version 15"),
                false,
                2,
            ),
            (latest, false, 2),
            (latest, true, 4),
        ] {
            let drive = setup_drive_with_initial_state_structure(None);
            let mut contract = fixture_contract(protocol_version_14());
            apply_at(&drive, &contract, 0, protocol_version_14());
            assert_eq!(stored_bytes(&drive, &contract)[0], 1);

            contract.set_version(2);
            let contract = if as_definitions {
                held_as_definitions(&contract, platform_version)
            } else {
                contract
            };
            assert_eq!(contract.is_held_as_definitions(), as_definitions);
            apply_at(&drive, &contract, 0, platform_version);
            assert_eq!(
                stored_bytes(&drive, &contract)[0],
                format,
                "protocol version {}, held as definitions {as_definitions}",
                platform_version.protocol_version
            );
        }
    }

    /// A contract applied again at the version it is stored at, declaring something else, is
    /// another contract: it is written, whether the stored one holds its schemas (protocol
    /// version 15, and a contract held as schemas from 16) or its typed definitions (a
    /// contract held as definitions from 16). Only a contract that declares what the stored
    /// one declares is left as it is: one keeping history, applied again at a later time,
    /// gets no revision.
    #[test]
    fn should_rewrite_a_contract_applied_changed_at_the_version_it_is_stored_at() {
        let latest = PlatformVersion::latest();
        for keeps_history in [false, true] {
            for (platform_version, as_definitions, format) in [
                (
                    PlatformVersion::get(15).expect("expected protocol version 15"),
                    false,
                    2,
                ),
                (latest, false, 2),
                (latest, true, 4),
            ] {
                let case = format!(
                    "protocol version {}, held as definitions {as_definitions}, keeping history \
                     {keeps_history}",
                    platform_version.protocol_version
                );
                let drive = setup_drive_with_initial_state_structure(None);
                let mut contract = fixture_contract(platform_version);
                contract.config_mut().set_keeps_history(keeps_history);
                if as_definitions {
                    contract = held_as_definitions(&contract, platform_version);
                }
                apply_at(&drive, &contract, 1_000, platform_version);
                let stored = stored_bytes(&drive, &contract);
                assert_eq!(stored[0], format, "{case}");

                // A default of the contract's config: read from the contract, it changes no
                // document type the contract already holds
                contract.config_mut().set_can_be_deleted(true);
                apply_at(&drive, &contract, 2_000, platform_version);
                let rewritten = stored_bytes(&drive, &contract);
                assert_ne!(rewritten, stored, "{case}");
                assert_eq!(rewritten[0], format, "{case}");

                // And the contract as it now stands is left alone: written again at a later
                // time, it would get another revision
                apply_at(&drive, &contract, 3_000, platform_version);
                assert_eq!(stored_bytes(&drive, &contract), rewritten, "{case}");
                if keeps_history {
                    assert_eq!(
                        revision_times(&drive, &contract),
                        vec![1_000, 2_000],
                        "{case}"
                    );
                }
            }
        }
    }

    /// A contract stored with its schemas at protocol version 15 (format version 2) and
    /// applied again unchanged from protocol version 16, held as schemas, is the contract
    /// applied: nothing is written, and it stays in the format it was stored in. Updated from
    /// protocol version 16 held as schemas it keeps format version 2, and held as definitions
    /// it is stored as them (format version 4); applied again, neither is rewritten. A
    /// contract keeping history shows it: each apply is at a later time, and only an apply
    /// that writes the contract adds a revision.
    #[test]
    fn should_not_rewrite_an_unchanged_contract_stored_with_its_schemas_at_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let latest = PlatformVersion::latest();
        for keeps_history in [false, true] {
            let drive = setup_drive_with_initial_state_structure(None);
            let mut contract = fixture_contract(version_15);
            contract.config_mut().set_keeps_history(keeps_history);
            assert!(!contract.is_held_as_definitions());
            // The revisions a contract keeping history has, when it keeps it
            let assert_revisions = |contract: &DataContract, expected: &[u64]| {
                if keeps_history {
                    assert_eq!(revision_times(&drive, contract), expected);
                }
            };
            apply_at(&drive, &contract, 1_000, version_15);
            let stored = stored_bytes(&drive, &contract);
            assert_eq!(stored[0], 2);

            apply_at(&drive, &contract, 2_000, latest);
            assert_eq!(stored_bytes(&drive, &contract), stored);
            assert_revisions(&contract, &[1_000]);

            // Updated held as schemas, it is stored with them, and applied again not
            // rewritten
            let mut updated = contract.clone();
            updated.set_version(2);
            apply_at(&drive, &updated, 3_000, latest);
            let stored = stored_bytes(&drive, &updated);
            assert_eq!(stored[0], 2);
            apply_at(&drive, &updated, 4_000, latest);
            assert_eq!(stored_bytes(&drive, &updated), stored);
            assert_revisions(&updated, &[1_000, 3_000]);

            // Updated held as definitions, it is stored as them, and applied again not
            // rewritten
            let mut updated = held_as_definitions(&updated, latest);
            updated.set_version(3);
            apply_at(&drive, &updated, 5_000, latest);
            let stored = stored_bytes(&drive, &updated);
            assert_eq!(stored[0], 4);
            apply_at(&drive, &updated, 6_000, latest);
            assert_eq!(stored_bytes(&drive, &updated), stored);
            assert_revisions(&updated, &[1_000, 3_000, 5_000]);
        }
    }

    /// A contract applied again at its own version in the other form than the stored one is
    /// held in counts as changed, and is written in the form it is held in: nothing reads the
    /// schemas of one as the definitions of the other to tell that the two declare the same.
    /// Written, it is then the stored contract, and applied again it is left alone: one
    /// keeping history gets a revision when it is written in the other form, and none when it
    /// is applied again at a later time.
    #[test]
    fn should_rewrite_a_contract_applied_in_the_other_form_than_it_is_stored_in() {
        let latest = PlatformVersion::latest();
        for keeps_history in [false, true] {
            let mut as_schemas = fixture_contract(latest);
            as_schemas.config_mut().set_keeps_history(keeps_history);
            let as_definitions = held_as_definitions(&as_schemas, latest);
            assert!(as_definitions.declares_the_same_as(&as_schemas, latest));
            for (first, first_format, second, second_format) in [
                (&as_schemas, 2, &as_definitions, 4),
                (&as_definitions, 4, &as_schemas, 2),
            ] {
                let drive = setup_drive_with_initial_state_structure(None);
                apply_at(&drive, first, 1_000, latest);
                assert_eq!(stored_bytes(&drive, first)[0], first_format);

                apply_at(&drive, second, 2_000, latest);
                let rewritten = stored_bytes(&drive, second);
                assert_eq!(rewritten[0], second_format);

                apply_at(&drive, second, 3_000, latest);
                assert_eq!(stored_bytes(&drive, second), rewritten);
                if keeps_history {
                    assert_eq!(revision_times(&drive, second), vec![1_000, 2_000]);
                }
            }
        }
    }

    /// A contract applied in the other form than the stored one is held in counts as changed,
    /// and a changed contract goes through the rules of an update, which refuse to change a
    /// read-only contract: the apply fails, and the stored contract stays as it is, in the
    /// form it was stored in.
    #[test]
    fn should_refuse_to_rewrite_a_read_only_contract_applied_in_the_other_form() {
        let latest = PlatformVersion::latest();
        let mut as_schemas = fixture_contract(latest);
        as_schemas.config_mut().set_readonly(true);
        let as_definitions = held_as_definitions(&as_schemas, latest);
        assert!(as_definitions.declares_the_same_as(&as_schemas, latest));
        for (first, first_format, second) in [
            (&as_schemas, 2, &as_definitions),
            (&as_definitions, 4, &as_schemas),
        ] {
            let drive = setup_drive_with_initial_state_structure(None);
            apply_at(&drive, first, 0, latest);
            let stored = stored_bytes(&drive, first);
            assert_eq!(stored[0], first_format);

            let result =
                drive.apply_contract(second, BlockInfo::default(), true, None, None, latest);
            assert!(
                matches!(
                    result,
                    Err(Error::Drive(DriveError::UpdatingReadOnlyImmutableContract(
                        _
                    )))
                ),
                "stored in format version {first_format}: {result:?}"
            );
            assert_eq!(stored_bytes(&drive, first), stored);

            // In the form it is stored in, it is the stored contract, and is left alone
            apply_at(&drive, first, 0, latest);
            assert_eq!(stored_bytes(&drive, first), stored);
        }
    }
}
