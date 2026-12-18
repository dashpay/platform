//! A contract create or update transition is verified against the proved contract in the
//! format it carries: format version 1 through protocol version 15, format version 3, the
//! typed definitions, from 16.

use super::*;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::Identity;
use dpp::state_transition::data_contract_create_transition::{
    DataContractCreateTransition, DataContractCreateTransitionV0,
};
use dpp::state_transition::data_contract_update_transition::{
    DataContractUpdateTransition, DataContractUpdateTransitionV0,
};
use platform_version::TryFromPlatformVersioned;
use std::sync::Arc;

/// The contract a transition built at `platform_version` carries, as a node registers it from
/// that, at `version`.
fn registered(version: u32, platform_version: &PlatformVersion) -> DataContract {
    let mut contract = load_system_data_contract(SystemDataContract::Dashpay, platform_version)
        .expect("expected the DashPay contract");
    contract.set_version(version);
    let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
        &contract,
        platform_version,
    )
    .expect("expected the contract in the format a transition carries");
    DataContract::try_from_platform_versioned(carried, true, &mut vec![], platform_version)
        .expect("expected the carried contract to register")
}

/// Proves `transition` against a drive holding `contract`, and verifies the proof.
fn verified(
    contract: &DataContract,
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
    let drive = setup_drive_with_initial_state_structure(Some(platform_version));
    drive
        .insert_contract(contract, BlockInfo::default(), true, None, platform_version)
        .expect("expected the contract to be stored");
    // The proof of a fee-paying transition carries its owner's balance
    let mut owner =
        Identity::random_identity(1, Some(16), platform_version).expect("expected an identity");
    owner.set_id(contract.owner_id());
    owner.set_balance(1_000_000);
    drive
        .add_new_identity(
            owner,
            false,
            &BlockInfo::default(),
            true,
            None,
            platform_version,
        )
        .expect("expected the owner to be stored");
    let proof = drive
        .prove_state_transition(transition, None, platform_version)
        .expect("expected a proof")
        .into_data()
        .expect("expected proof bytes");
    Drive::verify_state_transition_was_executed_with_proof(
        transition,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(Some(Arc::new(contract.clone()))),
        platform_version,
    )
}

#[test]
fn should_verify_a_contract_create_and_update_in_the_format_they_carry() {
    for protocol_version in [15, 16] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the version");
        let created = registered(1, platform_version);
        let create: StateTransition = DataContractCreateTransition::try_from_platform_versioned(
            created.clone(),
            platform_version,
        )
        .expect("expected a create")
        .into();
        let updated = registered(2, platform_version);
        let update: StateTransition = DataContractUpdateTransition::try_from_platform_versioned(
            (updated.clone(), 2),
            platform_version,
        )
        .expect("expected an update")
        .into();
        for (contract, transition) in [(&created, &create), (&updated, &update)] {
            let carried = match transition {
                StateTransition::DataContractCreate(create) => create.data_contract(),
                StateTransition::DataContractUpdate(update) => update.data_contract(),
                _ => panic!("expected a contract transition"),
            };
            assert_eq!(
                matches!(carried, DataContractInSerializationFormat::V3(_)),
                protocol_version >= 16
            );
            let (_, outcome) =
                verified(contract, transition, platform_version).unwrap_or_else(|error| {
                    panic!("{protocol_version}: expected it to verify: {error}")
                });
            assert!(
                matches!(outcome.result(), VerifiedDataContract(_)),
                "{protocol_version}"
            );
        }

        // A proved contract other than the one carried is refused
        let other = registered(3, platform_version);
        let refusal = verified(&other, &update, platform_version);
        assert!(
            matches!(refusal, Err(Error::Proof(ProofError::IncorrectProof(_)))),
            "{protocol_version}: {refusal:?}"
        );
    }
}

/// A create or update a caller builds in memory around a contract in format version 2, which
/// only state holds, is no transition a node accepts: decoding one refuses it at its tag. It
/// is refused as a format mismatch before any declaration is compared, at protocol version 15
/// as it always was, and at 16, where a carried contract of schemas is read as the definitions
/// the proved contract is held as: the same contract carried in format version 1 is compared
/// that way and verifies, so without the refusal the stored format would verify too.
#[test]
fn should_refuse_a_transition_carrying_the_stored_format_before_comparing_declarations() {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    for protocol_version in [15, 16] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the version");
        let contract = registered(1, platform_version);
        assert_eq!(contract.is_held_as_definitions(), protocol_version >= 16);
        // The proved contract's own declarations, as schemas: in the format a transition
        // carried before protocol version 16, and in the stored format a node writes at 15
        let as_schemas = contract.clone().into_schema_holding();
        let carried_schemas: DataContractInSerializationFormat = as_schemas
            .clone()
            .try_into_platform_versioned(version_15)
            .expect("expected the contract in format version 1");
        assert!(matches!(
            carried_schemas,
            DataContractInSerializationFormat::V1(_)
        ));
        let stored_format = DataContractInSerializationFormat::try_from_data_contract_for_storage(
            &as_schemas,
            version_15,
        )
        .expect("expected the contract in the stored format");
        assert!(matches!(
            stored_format,
            DataContractInSerializationFormat::V2(_)
        ));
        let create = |data_contract: DataContractInSerializationFormat| -> StateTransition {
            DataContractCreateTransition::V0(DataContractCreateTransitionV0 {
                data_contract,
                identity_nonce: 0,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            })
            .into()
        };
        let update = |data_contract: DataContractInSerializationFormat| -> StateTransition {
            DataContractUpdateTransition::V0(DataContractUpdateTransitionV0 {
                identity_contract_nonce: 2,
                data_contract,
                user_fee_increase: 0,
                signature_public_key_id: 0,
                signature: Default::default(),
            })
            .into()
        };

        for (kind, transition) in [
            ("create", create(stored_format.clone())),
            ("update", update(stored_format.clone())),
        ] {
            let refusal = verified(&contract, &transition, platform_version);
            assert!(
                matches!(
                    &refusal,
                    Err(Error::Proof(ProofError::IncorrectProof(message)))
                        if message.contains(&DataContractMismatch::FormatVersionMismatch.to_string())
                ),
                "{protocol_version} {kind}: {refusal:?}"
            );
        }
        // The same declarations in a format transitions carried verify, so the refusal above
        // is of the stored format, not of what the contract declares
        for (kind, transition) in [
            ("create", create(carried_schemas.clone())),
            ("update", update(carried_schemas.clone())),
        ] {
            let outcome = verified(&contract, &transition, platform_version);
            assert!(
                matches!(&outcome, Ok((_, outcome)) if matches!(outcome.result(), VerifiedDataContract(_))),
                "{protocol_version} {kind}: {outcome:?}"
            );
        }
    }
}

/// Proves `transition` against a drive at `producer` holding `contract`, and verifies the proof
/// at `verifier` with the producer's layout, as a client checks a proof whose version the
/// quorum signed.
fn verified_across(
    contract: &DataContract,
    transition: &StateTransition,
    producer: &PlatformVersion,
    verifier: &PlatformVersion,
) -> Result<(RootHash, StateTransitionProofOutcome), Error> {
    let drive = setup_drive_with_initial_state_structure(Some(producer));
    drive
        .insert_contract(contract, BlockInfo::default(), true, None, producer)
        .expect("expected the contract to be stored");
    let mut owner = Identity::random_identity(1, Some(16), producer).expect("expected an identity");
    owner.set_id(contract.owner_id());
    owner.set_balance(1_000_000);
    drive
        .add_new_identity(owner, false, &BlockInfo::default(), true, None, producer)
        .expect("expected the owner to be stored");
    let proof = drive
        .prove_state_transition(transition, None, producer)
        .expect("expected a proof")
        .into_data()
        .expect("expected proof bytes");
    Drive::verify_state_transition_was_executed_with_proof_for_query_version(
        transition,
        &BlockInfo::default(),
        &proof,
        &|_| Ok(Some(Arc::new(contract.clone()))),
        producer,
        verifier,
    )
}

/// A create carrying typed definitions, built at protocol version 16, of a contract registered
/// at 15 from schemas with the same owner and nonce, and so the same id: the genuine proof a
/// node at 15 gives of that contract matches the request once written as definitions, and is
/// only a proof of the state, as no create carrying definitions executes at 15. The create
/// carrying schemas that registered it is still proved executed by the same proof.
#[test]
fn should_not_prove_the_execution_of_a_create_at_16_with_a_proof_from_15() {
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
    let version_16 = PlatformVersion::get(16).expect("expected protocol version 16");
    let registered_at_15 = registered(1, version_15);
    let create_at_15: StateTransition = DataContractCreateTransition::try_from_platform_versioned(
        registered_at_15.clone(),
        version_15,
    )
    .expect("expected a create")
    .into();
    // A create at 16 carries definitions, which name the type each integer property is
    // stored as: the types the schemas registered at 15 left to their bounds
    let named_at_16 = registered_at_15
        .naming_integer_types(version_16)
        .expect("expected the contract to name its integer types");
    let create_at_16: StateTransition =
        DataContractCreateTransition::try_from_platform_versioned(named_at_16, version_16)
            .expect("expected a create")
            .into();
    let StateTransition::DataContractCreate(rebuilt) = &create_at_16 else {
        panic!("expected a create");
    };
    assert!(matches!(
        rebuilt.data_contract(),
        DataContractInSerializationFormat::V3(_)
    ));

    let (_, outcome) = verified_across(&registered_at_15, &create_at_16, version_15, version_16)
        .expect("expected the proof to verify");
    assert!(!outcome.is_execution_proved(), "{outcome:?}");
    assert!(
        matches!(outcome.result(), VerifiedDataContract(contract) if contract == &registered_at_15)
    );

    let (_, outcome) = verified_across(&registered_at_15, &create_at_15, version_15, version_16)
        .expect("expected the proof to verify");
    assert!(outcome.is_execution_proved(), "{outcome:?}");

    // The other way round: a producer at 16 may hold a contract a create carrying definitions
    // left, which a create carrying schemas can be written to match, so its proof of a create
    // carrying schemas is of the state alone. The producer stores the contract that create
    // left as its typed definitions, and the proved contract holds them: the schemas the
    // create carries are read as definitions to compare, and the contract is the one
    // registered, held in another form
    let left_by_the_create_at_16 = DataContract::try_from_platform_versioned(
        rebuilt.data_contract().clone(),
        true,
        &mut vec![],
        version_16,
    )
    .expect("expected the carried definitions to register");
    assert!(left_by_the_create_at_16.is_held_as_definitions());
    let (_, outcome) = verified_across(
        &left_by_the_create_at_16,
        &create_at_15,
        version_16,
        version_16,
    )
    .expect("expected the proof to verify");
    assert!(!outcome.is_execution_proved(), "{outcome:?}");
    assert!(matches!(
        outcome.result(),
        VerifiedDataContract(contract)
            if contract.is_held_as_definitions()
                && !contract.has_written_back_schema()
                && contract == &left_by_the_create_at_16
                && contract.declares_the_same_as(&registered_at_15, version_16)
    ));

    // A producer at 16 holding the contract as it was registered at 15, with its schemas,
    // stores it with them and proves it as the contract registered: the proof is of the state
    // alone as well, for either create
    for create in [&create_at_15, &create_at_16] {
        let (_, outcome) = verified_across(&registered_at_15, create, version_16, version_16)
            .expect("expected the proof to verify");
        assert!(!outcome.is_execution_proved(), "{outcome:?}");
        assert!(matches!(
            outcome.result(),
            VerifiedDataContract(contract)
                if !contract.is_held_as_definitions() && contract == &registered_at_15
        ));
    }
}

/// A create carrying typed definitions that executed at protocol version 16 is proved as the
/// state it left, not as its execution: the proof holds the contract, which a create of the same
/// id carrying schemas before 16 would have left as well. At 15 a create, carrying schemas, is
/// proved executed as before, and an update is the state it left at both.
#[test]
fn should_prove_the_state_a_create_carrying_definitions_left_at_16() {
    for protocol_version in [15, 16] {
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected the version");
        let created = registered(1, platform_version);
        let create: StateTransition = DataContractCreateTransition::try_from_platform_versioned(
            created.clone(),
            platform_version,
        )
        .expect("expected a create")
        .into();
        let updated = registered(2, platform_version);
        let update: StateTransition = DataContractUpdateTransition::try_from_platform_versioned(
            (updated.clone(), 2),
            platform_version,
        )
        .expect("expected an update")
        .into();

        let (_, outcome) = verified(&created, &create, platform_version)
            .unwrap_or_else(|error| panic!("{protocol_version}: expected it to verify: {error}"));
        assert_eq!(
            outcome.is_execution_proved(),
            protocol_version == 15,
            "{protocol_version}: {outcome:?}"
        );
        assert!(
            matches!(outcome.result(), VerifiedDataContract(contract) if contract == &created),
            "{protocol_version}"
        );

        let (_, outcome) = verified(&updated, &update, platform_version)
            .unwrap_or_else(|error| panic!("{protocol_version}: expected it to verify: {error}"));
        assert!(!outcome.is_execution_proved(), "{protocol_version}");
    }
}
