//! The bytes Drive stores a contract as.

use crate::error::contract::DataContractError;
use crate::error::Error;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;

/// The bytes Drive stores `contract` as at `platform_version`
/// (`contract_storage_serialization_version`), refusing a contract whose bytes without
/// compiled document types are over `max_serialized_size`. Through protocol version 14 those
/// are the stored bytes; at protocol version 15 the contract in format version 1, the base of
/// format version 2; from protocol version 16 they follow the form the contract is held in.
/// A contract held as JSON schemas is stored in format version 2, as protocol version 15
/// stores it, and measured in format version 1, its schemas. A contract held as typed
/// definitions is stored as them alone, in format version 3, and its stored bytes are the
/// ones measured. A contract stored compiled (`DataContract::is_stored_compiled`) is also
/// refused over `max_compiled_contract_size`; one stored as definitions holds nothing
/// compiled and is not held to that cap. Registration, update and token configuration update
/// refuse both first as consensus errors (`DataContract::validate_compiled_size`).
///
/// No schema is read as a definition here.
pub(crate) fn serialize_contract_for_storage(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, Error> {
    let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
    let (stored, capped_size) =
        contract.serialize_to_storage_bytes_with_carried_size(platform_version)?;
    if capped_size as u64 > u64::from(max_serialized_size) {
        // This should normally be caught by DPP, but there is a rare possibility that the
        // re-serialized size is bigger than the original serialized data contract.
        return Err(Error::DataContract(DataContractError::ContractTooBig(
            format!(
                "Trying to insert a data contract of size {} that is over the max allowed insertion size {}",
                capped_size, max_serialized_size
            ),
        )));
    }
    // Through protocol version 15 every contract stored where the cap applies is stored
    // compiled, so this holds each of them to it as before. From protocol version 16 a
    // contract stored as its typed definitions holds nothing compiled
    if let Some(max_compiled_size) =
        compiled_contract_size_cap(platform_version).filter(|max_compiled_size| {
            contract.is_stored_compiled(platform_version)
                && stored.len() as u64 > u64::from(*max_compiled_size)
        })
    {
        return Err(Error::DataContract(DataContractError::ContractTooBig(
            format!(
                "Trying to insert a data contract compiled to {} bytes, over the max allowed compiled size {}",
                stored.len(),
                max_compiled_size
            ),
        )));
    }
    Ok(stored)
}

/// The most a contract stored compiled takes at `platform_version`
/// (`max_compiled_contract_size`), or `None` where contracts are not stored compiled.
fn compiled_contract_size_cap(platform_version: &PlatformVersion) -> Option<u32> {
    if platform_version
        .dpp
        .contract_versions
        .contract_storage_serialization_version
        >= 2
    {
        platform_version.system_limits.max_compiled_contract_size
    } else {
        None
    }
}

/// The size a fee estimate reads a stored contract at, as an estimate cannot read it:
/// `max_compiled_contract_size`, the most a contract stored compiled takes, where contracts
/// are stored compiled, and `estimated_contract_max_serialized_size` otherwise.
pub(crate) fn estimated_stored_contract_size(platform_version: &PlatformVersion) -> u32 {
    compiled_contract_size_cap(platform_version).unwrap_or(
        platform_version
            .system_limits
            .estimated_contract_max_serialized_size as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::serialize_contract_for_storage;
    use crate::drive::contract::paths::contract_root_path;
    use crate::drive::Drive;
    use crate::error::contract::DataContractError;
    use crate::error::Error;
    use crate::util::test_helpers::held_as_definitions::held_as_definitions;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::bincode::encode_to_vec;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::config::v0::DataContractConfigSettersV0;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::serialization::PlatformSerializableWithPlatformVersion;
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::PlatformVersion;
    use grovedb::Element;

    fn protocol_version_14() -> &'static PlatformVersion {
        PlatformVersion::get(14).expect("expected protocol version 14")
    }

    fn fixture_contract(platform_version: &PlatformVersion) -> DataContract {
        get_data_contract_fixture(None, 0, platform_version.protocol_version).data_contract_owned()
    }

    /// The bytes stored at the contract's key 0.
    fn stored_bytes(drive: &Drive, contract: &DataContract) -> Vec<u8> {
        let element = drive
            .grove
            .get(
                &contract_root_path(contract.id_ref().as_bytes()),
                &[0],
                None,
                &PlatformVersion::latest().drive.grove_version,
            )
            .unwrap()
            .expect("expected the contract to be stored");
        match element {
            Element::Item(bytes, _) => bytes,
            other => panic!("expected an item, got {other:?}"),
        }
    }

    fn apply(drive: &Drive, contract: &DataContract, platform_version: &PlatformVersion) {
        drive
            .apply_contract(
                contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to apply the contract");
    }

    /// Protocol version 14 stores a contract as its schemas, 15 with its compiled document
    /// types beside them, and 16 in the form the contract is held in: one held as schemas as
    /// 15 stores it, and one held as typed definitions as them alone, with nothing compiled.
    /// Fetched, each is the contract applied, held in the form it was applied in: the document
    /// types of the one stored as definitions are built from them when it is read.
    #[test]
    fn should_store_a_contract_compiled_from_protocol_version_15() {
        for (platform_version, as_definitions, format) in [
            (PlatformVersion::latest(), true, 3),
            (PlatformVersion::latest(), false, 2),
            (
                PlatformVersion::get(15).expect("expected protocol version 15"),
                false,
                2,
            ),
            (protocol_version_14(), false, 1),
        ] {
            let drive = setup_drive_with_initial_state_structure(None);
            let fixture = fixture_contract(platform_version);
            assert!(!fixture.is_held_as_definitions());
            let contract = if as_definitions {
                held_as_definitions(&fixture, platform_version)
            } else {
                fixture.clone()
            };
            apply(&drive, &contract, platform_version);
            assert_eq!(
                stored_bytes(&drive, &contract)[0],
                format,
                "protocol version {}, held as definitions {as_definitions}",
                platform_version.protocol_version
            );
            let fetched = drive
                .fetch_contract(
                    contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    platform_version,
                )
                .value
                .expect("expected the fetch to succeed")
                .expect("expected the contract");
            // Read back, it is the contract applied, in the form it was applied in
            assert_eq!(
                fetched.contract, contract,
                "protocol version {}, held as definitions {as_definitions}",
                platform_version.protocol_version
            );
            assert_eq!(fetched.contract.is_held_as_definitions(), as_definitions);
            // Read back from typed definitions it holds them, and declares what the contract
            // built from schemas declares without being equal to it as held
            assert!(fetched
                .contract
                .declares_the_same_as(&fixture, platform_version));
            assert_eq!(fetched.contract == fixture, !as_definitions);
            assert!(!fetched.contract.has_written_back_schema());
        }
    }

    /// The bytes held to `max_serialized_size` are the contract's without compiled document
    /// types. For a contract held as schemas those are its schemas, format version 1, the base
    /// of the format version 2 it is stored in: one whose stored bytes are over that cap and
    /// whose carried bytes are under it is stored and proved, and refused once the cap is
    /// under its carried bytes.
    #[test]
    fn should_store_and_prove_a_contract_compiled_over_the_cap_its_carried_bytes_are_under() {
        let platform_version = PlatformVersion::latest();
        let max_serialized_size =
            platform_version.dpp.contract_versions.max_serialized_size as usize;
        let mut contract = fixture_contract(platform_version);
        let schema = contract
            .document_schemas()
            .get("indexedDocument")
            .map(|schema| (*schema).clone())
            .expect("expected the fixture's indexed document type");
        // Copies of a document type until the contract's compiled bytes are over the cap
        let mut copies = 0;
        while contract
            .serialize_to_storage_bytes(platform_version)
            .expect("expected to serialize the contract for storage")
            .len()
            <= max_serialized_size
        {
            contract
                .set_document_schema(
                    &format!("copy{copies}"),
                    schema.clone(),
                    false,
                    &mut vec![],
                    platform_version,
                )
                .expect("expected to add a document type");
            copies += 1;
        }
        assert!(!contract.is_held_as_definitions());
        let carried_size = contract
            .serialize_to_bytes_with_platform_version(platform_version)
            .expect("expected to serialize the contract")
            .len();
        assert!(carried_size <= max_serialized_size);
        assert_eq!(
            contract
                .serialize_to_storage_bytes_with_carried_size(platform_version)
                .expect("expected to serialize the contract for storage")
                .1,
            carried_size
        );

        let drive = setup_drive_with_initial_state_structure(None);
        apply(&drive, &contract, platform_version);
        let stored = stored_bytes(&drive, &contract);
        assert_eq!(stored[0], 2);
        assert!(stored.len() > max_serialized_size);
        let proof = drive
            .prove_contract(contract.id().to_buffer(), None, platform_version)
            .expect("expected to prove the contract");
        let (_, verified) = Drive::verify_contract(
            &proof,
            Some(false),
            false,
            false,
            contract.id().to_buffer(),
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(verified, Some(contract.clone()));

        // With a cap its carried bytes are over, the contract is refused
        let mut capped = platform_version.clone();
        capped.dpp.contract_versions.max_serialized_size = carried_size as u32 - 1;
        assert!(matches!(
            serialize_contract_for_storage(&contract, &capped),
            Err(Error::DataContract(DataContractError::ContractTooBig(_)))
        ));
    }

    /// A contract held as typed definitions is stored as them alone, so its stored bytes are
    /// the ones held to `max_serialized_size`: the bytes of format version 3, which are also
    /// what a transition carries it as. Stored and proved, it reads back as the contract
    /// applied; with a cap one byte under its stored bytes it is refused; and it is held to no
    /// compiled cap, having nothing compiled.
    #[test]
    fn should_hold_a_contract_stored_as_definitions_to_the_serialized_size_cap_alone() {
        let platform_version = PlatformVersion::latest();
        let contract = held_as_definitions(&fixture_contract(platform_version), platform_version);
        let (bytes, measured) = contract
            .serialize_to_storage_bytes_with_carried_size(platform_version)
            .expect("expected to serialize the contract for storage");
        assert_eq!(bytes[0], 3);
        assert_eq!(measured, bytes.len());
        assert_eq!(
            bytes,
            encode_to_vec(
                DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                    &contract,
                    platform_version,
                )
                .expect("expected the contract as definitions"),
                PLATFORM_BINCODE_CONFIG,
            )
            .expect("expected to encode the contract")
        );
        assert!(!contract.is_stored_compiled(platform_version));

        let drive = setup_drive_with_initial_state_structure(None);
        apply(&drive, &contract, platform_version);
        assert_eq!(stored_bytes(&drive, &contract), bytes);
        let proof = drive
            .prove_contract(contract.id().to_buffer(), None, platform_version)
            .expect("expected to prove the contract");
        let (_, verified) = Drive::verify_contract(
            &proof,
            Some(false),
            false,
            false,
            contract.id().to_buffer(),
            platform_version,
        )
        .expect("expected the proof to verify");
        assert_eq!(verified, Some(contract.clone()));

        // At the cap it is stored, and one byte under its stored bytes it is refused
        let mut capped = platform_version.clone();
        capped.dpp.contract_versions.max_serialized_size = bytes.len() as u32;
        assert_eq!(
            serialize_contract_for_storage(&contract, &capped).expect("expected to store"),
            bytes
        );
        capped.dpp.contract_versions.max_serialized_size = bytes.len() as u32 - 1;
        assert!(matches!(
            serialize_contract_for_storage(&contract, &capped),
            Err(Error::DataContract(DataContractError::ContractTooBig(_)))
        ));
        // A compiled cap under its stored bytes does not refuse it, and refuses the same
        // contract held as schemas, which is stored compiled
        let mut capped = platform_version.clone();
        capped.system_limits.max_compiled_contract_size = Some(100);
        assert_eq!(
            serialize_contract_for_storage(&contract, &capped).expect("expected to store"),
            bytes
        );
        assert!(matches!(
            serialize_contract_for_storage(&fixture_contract(platform_version), &capped),
            Err(Error::DataContract(DataContractError::ContractTooBig(_)))
        ));
    }

    /// A contract a create at protocol version 16 built, under full validation, from the
    /// definitions its transition carries is stored as those definitions alone, and every
    /// loader of a node reads it back as that contract, held as definitions: the fetch from
    /// state, the contract cache filled from state and read again, the fetch of a range of
    /// contracts, and the fetch of a contract's history. Each builds the document types from
    /// the definitions, and none writes a schema back.
    #[test]
    fn should_read_a_contract_stored_as_definitions_back_as_it_was_built_in_every_loader() {
        let platform_version = PlatformVersion::latest();
        for keeps_history in [false, true] {
            let mut fixture = fixture_contract(platform_version);
            fixture.config_mut().set_keeps_history(keeps_history);
            let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
                &fixture,
                platform_version,
            )
            .expect("expected the contract as a transition carries it");
            assert!(matches!(carried, DataContractInSerializationFormat::V3(_)));
            let built = DataContract::try_from_platform_versioned(
                carried,
                true,
                &mut vec![],
                platform_version,
            )
            .expect("expected the carried contract to register");
            assert!(built.is_held_as_definitions());

            let drive = setup_drive_with_initial_state_structure(None);
            drive
                .apply_contract(
                    &built,
                    BlockInfo {
                        time_ms: 1_000,
                        ..Default::default()
                    },
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");
            if !keeps_history {
                assert_eq!(stored_bytes(&drive, &built)[0], 3);
            }
            let id = built.id().to_buffer();

            let fetched = drive
                .fetch_contract(id, None, None, None, platform_version)
                .value
                .expect("expected the fetch to succeed")
                .expect("expected the contract");
            let pulled = drive
                .get_contract_with_fetch_info(id, true, None, platform_version)
                .expect("expected to get the contract")
                .expect("expected the contract");
            let cached = drive
                .get_cached_contract_with_fetch_info(id, None, &platform_version.drive)
                .expect("expected to read the cache")
                .expect("expected the contract in the cache");
            let ranged = drive
                .fetch_contracts(None, 100, None, platform_version)
                .expect("expected to fetch a range of contracts")
                .into_iter()
                .find(|contract| contract.id() == built.id())
                .expect("expected the contract in the range");
            let mut loaded = vec![
                ("fetch", fetched.contract.clone()),
                ("cache fill", pulled.contract.clone()),
                ("cache", cached.contract.clone()),
                ("range", ranged),
            ];
            if keeps_history {
                let mut history = drive
                    .fetch_contract_with_history(id, None, 0, Some(10), None, platform_version)
                    .expect("expected to fetch the history");
                assert_eq!(history.len(), 1);
                loaded.push((
                    "history",
                    history.remove(&1_000).expect("expected the revision"),
                ));
            }
            for (loader, contract) in loaded {
                assert_eq!(contract, built, "{loader}, keeping history {keeps_history}");
                assert!(contract.is_held_as_definitions(), "{loader}");
                assert!(!contract.has_written_back_schema(), "{loader}");
            }
        }
    }

    #[test]
    fn should_refuse_to_store_a_contract_compiled_over_the_cap() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version.system_limits.max_compiled_contract_size = Some(100);
        let contract = fixture_contract(PlatformVersion::latest());
        assert!(matches!(
            super::serialize_contract_for_storage(&contract, &platform_version),
            Err(crate::error::Error::DataContract(
                crate::error::contract::DataContractError::ContractTooBig(_)
            ))
        ));
        // Where contracts are not stored compiled, the cap is not read
        let mut platform_version = protocol_version_14().clone();
        platform_version.system_limits.max_compiled_contract_size = Some(100);
        assert!(super::serialize_contract_for_storage(
            &fixture_contract(protocol_version_14()),
            &platform_version
        )
        .is_ok());
    }
}
