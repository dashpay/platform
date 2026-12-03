//! A contract create or update transition is verified against the proved contract in the
//! format it carries: format version 1 through protocol version 15, format version 3, the
//! typed definitions, from 16.

use super::*;
use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::identity::accessors::IdentitySettersV0;
use dpp::identity::Identity;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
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
