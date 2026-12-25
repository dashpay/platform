//! The bytes Drive stores a contract as.

use crate::error::contract::DataContractError;
use crate::error::Error;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;

/// The bytes Drive stores `contract` as at `platform_version`
/// (`contract_storage_serialization_version`), refusing a contract over either size a stored
/// contract is held to. Both are measured by DPP, once, with the bytes
/// (`DataContract::serialize_to_storage_bytes_with_capped_sizes`), and checked here in the
/// order validation checks them.
///
/// `max_serialized_size` holds the contract's bytes without compiled document types. Through
/// protocol version 14 those are the stored bytes; at protocol version 15 the contract in
/// format version 1, the base of format version 2; from protocol version 16 they follow the
/// form the contract is held in. A contract held as JSON schemas is stored in format version
/// 2, as protocol version 15 stores it but with its document types compiled in form 1, and
/// measured in format version 1, its schemas. A
/// contract held as typed definitions is stored as them alone, in format version 3, and its
/// stored bytes are the ones measured.
///
/// `max_compiled_contract_size` holds the contract with its compiled document types, from the
/// protocol version that stores contracts compiled. For a contract stored compiled that is
/// the bytes stored. For one stored as its definitions it is the stored bytes plus the bytes
/// its compiled document types encode to, which DPP compiles to measure and Drive stores
/// nowhere: a definition shared through `$defs` is stored once and built into every document
/// type that refers to it, so only this cap bounds what a stored contract builds to.
/// Registration, update and token configuration update refuse both first as consensus errors
/// (`DataContract::validate_compiled_size`).
pub(crate) fn serialize_contract_for_storage(
    contract: &DataContract,
    platform_version: &PlatformVersion,
) -> Result<Vec<u8>, Error> {
    let max_serialized_size = platform_version.dpp.contract_versions.max_serialized_size;
    let stored = contract.serialize_to_storage_bytes_with_capped_sizes(platform_version)?;
    if stored.carried_size as u64 > u64::from(max_serialized_size) {
        // This should normally be caught by DPP, but there is a rare possibility that the
        // re-serialized size is bigger than the original serialized data contract.
        return Err(Error::DataContract(DataContractError::ContractTooBig(
            format!(
                "Trying to insert a data contract of size {} that is over the max allowed insertion size {}",
                stored.carried_size, max_serialized_size
            ),
        )));
    }
    // Through protocol version 15 the compiled size is the length of the bytes stored, and
    // every contract stored where the cap applies is stored compiled, so this holds each of
    // them to it as before. From protocol version 16 it also counts the compiled document
    // types of a contract stored without them, as its typed definitions
    if let Some(max_compiled_size) = compiled_contract_size_cap(platform_version)
        .filter(|max_compiled_size| stored.compiled_size as u64 > u64::from(*max_compiled_size))
    {
        return Err(Error::DataContract(DataContractError::ContractTooBig(
            format!(
                "Trying to insert a data contract compiled to {} bytes, over the max allowed compiled size {}",
                stored.compiled_size, max_compiled_size
            ),
        )));
    }
    Ok(stored.bytes)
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
    use crate::util::test_helpers::held_as_definitions::{
        held_as_definitions, object_of_integers, object_of_objects_of_integers,
        stored_definitions_referring_to_shared,
    };
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::bincode::encode_to_vec;
    use dpp::block::block_info::BlockInfo;
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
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
            // Nothing asked the contract read back for a schema it does not hold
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
                .serialize_to_storage_bytes_with_capped_sizes(platform_version)
                .expect("expected to serialize the contract for storage")
                .carried_size,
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
    /// applied; with a cap one byte under its stored bytes it is refused. It is also held to
    /// the compiled size cap, on its stored bytes plus the bytes its document types compile
    /// to, though nothing compiled is stored: at that size it is stored, and one byte under
    /// it refused.
    #[test]
    fn should_hold_a_contract_stored_as_definitions_to_both_size_caps() {
        let platform_version = PlatformVersion::latest();
        let contract = held_as_definitions(&fixture_contract(platform_version), platform_version);
        let measured = contract
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .expect("expected to serialize the contract for storage");
        let bytes = measured.bytes;
        assert_eq!(bytes[0], 3);
        assert_eq!(measured.carried_size, bytes.len());
        assert!(measured.compiled_size > bytes.len());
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
        // At a compiled cap of its stored bytes plus its compiled document types it is
        // stored, and one byte under it refused, though its stored bytes are far under it
        let mut capped = platform_version.clone();
        capped.system_limits.max_compiled_contract_size = Some(measured.compiled_size as u32);
        assert_eq!(
            serialize_contract_for_storage(&contract, &capped).expect("expected to store"),
            bytes
        );
        capped.system_limits.max_compiled_contract_size = Some(measured.compiled_size as u32 - 1);
        let refusal = serialize_contract_for_storage(&contract, &capped);
        assert!(
            matches!(
                &refusal,
                Err(Error::DataContract(DataContractError::ContractTooBig(message)))
                    if message.contains(&format!(
                        "compiled to {} bytes, over the max allowed compiled size {}",
                        measured.compiled_size,
                        measured.compiled_size - 1
                    ))
            ),
            "{refusal:?}"
        );
    }

    /// A definition shared through `$defs` is stored once and built into every document type
    /// that refers to it. 200 document types each referring to an object of 8 objects of 100
    /// integers are stored in a fraction of `max_serialized_size`, build 160,000 properties,
    /// and compile to several times `max_compiled_contract_size`: Drive refuses to store the
    /// contract, as it refuses one stored compiled over the cap.
    #[test]
    fn should_refuse_to_store_definitions_that_build_over_the_compiled_size_cap() {
        let platform_version = PlatformVersion::latest();
        let format = stored_definitions_referring_to_shared(
            200,
            object_of_objects_of_integers(8, 100),
            platform_version,
        );
        let contract =
            DataContract::try_from_platform_versioned(format, false, &mut vec![], platform_version)
                .expect("expected the contract to build");
        assert!(contract.is_held_as_definitions());
        let measured = contract
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .expect("expected to measure the contract");
        assert_eq!(measured.bytes[0], 3);
        assert!(
            measured.carried_size * 4
                < platform_version.dpp.contract_versions.max_serialized_size as usize,
            "{} stored bytes",
            measured.carried_size
        );
        let max_compiled_size = platform_version
            .system_limits
            .max_compiled_contract_size
            .expect("expected the latest version to cap compiled contracts");
        assert!(measured.compiled_size > 4 * max_compiled_size as usize);

        let refusal = serialize_contract_for_storage(&contract, platform_version);
        assert!(
            matches!(
                &refusal,
                Err(Error::DataContract(DataContractError::ContractTooBig(message)))
                    if message.contains(&format!(
                        "compiled to {} bytes, over the max allowed compiled size \
                         {max_compiled_size}",
                        measured.compiled_size
                    ))
            ),
            "{refusal:?}"
        );
        let drive = setup_drive_with_initial_state_structure(None);
        assert!(matches!(
            drive.apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            ),
            Err(Error::DataContract(DataContractError::ContractTooBig(_)))
        ));
    }

    /// The most document types, each referring to one shared object of 100 integers, whose
    /// contract registration admits: with one more the contract is over the compiled size
    /// cap. Registered under the rules of registration, it passes the size check, is stored
    /// as its definitions alone, and is proved and verified, which builds it from the proof's
    /// bytes under the bound of a build nothing has authenticated: a contract just under the
    /// cap is not refused by that bound.
    #[test]
    fn should_store_and_prove_definitions_that_build_just_under_the_compiled_size_cap() {
        let platform_version = PlatformVersion::latest();
        let max_compiled_size = platform_version
            .system_limits
            .max_compiled_contract_size
            .expect("expected the latest version to cap compiled contracts")
            as usize;
        let registered = |types: usize| {
            DataContract::try_from_platform_versioned(
                stored_definitions_referring_to_shared(
                    types,
                    object_of_integers(100),
                    platform_version,
                ),
                true,
                &mut vec![],
                platform_version,
            )
            .expect("expected the contract to register")
        };
        let compiled_size = |contract: &DataContract| {
            contract
                .serialize_to_storage_bytes_with_capped_sizes(platform_version)
                .expect("expected to measure the contract")
                .compiled_size
        };
        // Each document type compiles to about the same bytes: as many as fit the cap
        let one = compiled_size(&registered(1));
        let per_type = compiled_size(&registered(2)) - one;
        let mut types = 1 + (max_compiled_size - one) / per_type;
        while compiled_size(&registered(types)) > max_compiled_size {
            types -= 1;
        }
        while compiled_size(&registered(types + 1)) <= max_compiled_size {
            types += 1;
        }
        let contract = registered(types);
        let measured = contract
            .serialize_to_storage_bytes_with_capped_sizes(platform_version)
            .expect("expected to measure the contract");
        assert!(measured.compiled_size <= max_compiled_size);
        assert!(measured.compiled_size + per_type + per_type / 2 > max_compiled_size);
        assert!(measured.carried_size < measured.compiled_size / 20);

        // Admitted by the size check, and stored as its definitions alone
        assert!(contract
            .validate_compiled_size(&mut vec![], platform_version)
            .expect("expected to validate")
            .is_valid());
        let drive = setup_drive_with_initial_state_structure(None);
        apply(&drive, &contract, platform_version);
        let stored = stored_bytes(&drive, &contract);
        assert_eq!(stored[0], 3);
        assert_eq!(stored, measured.bytes);
        // Proved and verified: the verifier builds the contract from the proof's bytes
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
        assert_eq!(verified, Some(contract));

        // One more document type and the contract is refused, by the size check and by Drive
        let over = registered(types + 1);
        let result = over
            .validate_compiled_size(&mut vec![], platform_version)
            .expect("expected to validate");
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::DataContractCompiledMaxSizeExceededError(_)
                )]
            ),
            "{:?}",
            result.errors
        );
        assert!(matches!(
            serialize_contract_for_storage(&over, platform_version),
            Err(Error::DataContract(DataContractError::ContractTooBig(_)))
        ));
    }

    /// A contract a create at protocol version 16 built, under full validation, from the
    /// definitions its transition carries is stored as those definitions alone, and every
    /// loader of a node reads it back as that contract, held as definitions: the fetch from
    /// state, the contract cache filled from state and read again, the fetch of a range of
    /// contracts, and the fetch of a contract's history. Each builds the document types from
    /// the definitions, and the contract each gives holds no schema: no document type of it,
    /// and not its `$defs`, was asked for the schema its definition writes back to, which is
    /// what `has_written_back_schema` reads. That is the schema a holder keeps once asked
    /// for it. It does not say that no schema was written while the contract was built: the
    /// build of a document type from a definition writes the definition back once, to refuse
    /// one that does not write, and drops what it wrote.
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
