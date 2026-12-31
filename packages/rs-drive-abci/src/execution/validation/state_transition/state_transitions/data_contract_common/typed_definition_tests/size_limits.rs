//! Signed contract transitions through both mempool checks and a committed block.

use super::*;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::validation::state_transition::state_transitions::data_contract_common::contract_structure_test_harness::{check_and_process_at, pad_contract};
use crate::execution::validation::state_transition::state_transitions::tests::setup_identity_without_adding_it;
use crate::platform_types::platform::PlatformRef;
use dpp::contract_group::{generate_contract_group_id, ContractGroupRegistration};
use dpp::data_contract::accessors::v1::DataContractV1Setters;
use dpp::data_contract::config::v0::DataContractConfigSettersV0;
use dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::{KeyType, Purpose, SecurityLevel};
use dpp::util::{ml_dsa_44, ml_dsa_65, ml_dsa_65_ecdsa_p384, slh_dsa_sha2_128s};
use drive::drive::Drive;

fn assert_size_refusal(errors: &[ConsensusError], measured: usize) {
    assert_matches!(errors,
        [ConsensusError::BasicError(BasicError::DataContractMaxSerializedSizeExceededError(e))]
            if e.max_serialized_size() == 100_000 && e.serialized_size() as usize == measured,
        "expected refusal at {measured} bytes, got {errors:?}");
}

/// A check, including a refusal, must leave the entire committed tree untouched.
fn check_mempool(
    platform: &TempPlatform<MockCoreRPCLike>,
    bytes: &[u8],
    measured: usize,
    version: &PlatformVersion,
) {
    let state = platform.state.load();
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let root = || {
        platform
            .drive
            .grove
            .root_hash(None, &version.drive.grove_version)
            .value
            .unwrap()
    };
    let before = root();
    for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
        let result = platform
            .check_tx(bytes, level, &platform_ref, version)
            .unwrap();
        if measured > 100_000 {
            assert_size_refusal(&result.errors, measured);
        } else {
            assert!(result.errors.is_empty(), "mempool: {:?}", result.errors);
            let checked = result.data.unwrap();
            let gas = checked.gas_wanted;
            let archive =
                bytes.len() as u64 * version.fee_version.archive.transaction_credit_per_byte;
            assert_eq!(checked.fee_result.unwrap().archive_fee, archive);
            assert!(gas > archive && gas <= 57_631_392_000, "gas wanted: {gas}");
        }
        assert_eq!(root(), before);
    }
}

fn assert_charged(outcome: &Outcome, nonce: u64) {
    let StateTransitionExecutionResult::PaidConsensusError {
        error, actual_fees, ..
    } = &outcome.block
    else {
        panic!("expected a paid refusal, got {:?}", outcome.block)
    };
    assert_size_refusal(std::slice::from_ref(error), 100_001);
    let fee = actual_fees.total_base_fee();
    assert!(fee > 0);
    assert_eq!(
        outcome.balance_before.unwrap() - outcome.balance_after.unwrap(),
        fee
    );
    assert_ne!(outcome.nonce_before, outcome.nonce_after);
    assert_eq!(
        outcome.nonce_after.unwrap() & IDENTITY_NONCE_VALUE_FILTER,
        nonce
    );
}

fn verified_contract(
    platform: &TempPlatform<MockCoreRPCLike>,
    id: Identifier,
    version: &PlatformVersion,
) -> Option<DataContract> {
    let id = id.to_buffer();
    let proof = platform.drive.prove_contract(id, None, version).unwrap();
    let (root, proved) = Drive::verify_contract(&proof, None, false, false, id, version).unwrap();
    assert_eq!(
        root,
        platform
            .drive
            .grove
            .root_hash(None, &version.drive.grove_version)
            .value
            .unwrap()
    );
    let fetched = platform
        .drive
        .fetch_contract(id, None, None, None, version)
        .value
        .unwrap();
    assert_eq!(proved.as_ref(), fetched.as_ref().map(|info| &info.contract));
    proved
}

#[tokio::test]
async fn should_measure_a_create_after_stamping_the_creation_fields() {
    let version = PlatformVersion::latest();
    for measured in [100_000, 100_001] {
        let (platform, owner, signer, key) =
            platform_with_identity(DEFINITIONS_VERSION, 7350, dash_to_credits!(100.0));
        let id = owner.id();
        let mut create = DataContractCreateTransition::new_from_data_contract(
            fixture_contract(id, DEFINITIONS_VERSION),
            1,
            &owner.into_partial_identity_info(),
            key.id(),
            &signer,
            version,
            None,
        )
        .await
        .unwrap();
        let contract_id = carried_contract(&create).id();
        // Each of the three values in this block fits one byte beyond its option tag.
        let bytes = resign_with_contract(
            &mut create,
            |contract| pad_contract(contract, measured - 3, version),
            &key,
            &signer,
        )
        .await;
        assert!(bytes.len() <= 112_000);
        check_mempool(&platform, &bytes, measured, version);
        let outcome = check_and_process(
            &platform,
            id,
            bytes,
            |p| identity_nonce_of(p, id, version),
            version,
        );
        let fetched = verified_contract(&platform, contract_id, version);
        if measured == 100_000 {
            assert_admitted(&outcome);
            assert_eq!(
                fetched
                    .unwrap()
                    .serialize_to_storage_bytes_with_capped_sizes(version)
                    .unwrap()
                    .carried_size,
                measured
            );
        } else {
            assert_charged(&outcome, 1);
            assert!(fetched.is_none());
        }
    }
}

#[tokio::test]
async fn should_measure_updates_with_widest_times_in_the_mempool_and_actual_times_in_a_block() {
    let version = PlatformVersion::latest();
    for carried in [100_000 - 42, 100_001 - 42, 100_000 - 6, 100_001 - 6] {
        let (platform, owner, signer, key) =
            platform_with_identity(DEFINITIONS_VERSION, 7351, dash_to_credits!(100.0));
        let id = owner.id();
        let mut contract = fixture_contract(id, DEFINITIONS_VERSION);
        let contract_id = contract.id();
        contract.config_mut().set_readonly(false);
        contract.config_mut().set_keeps_history(true);
        let mut stored = registered_at_16(
            &DataContractInSerializationFormat::try_from_data_contract_with_definitions(
                &contract, version,
            )
            .unwrap(),
        );
        stored.set_created_at(Some(1));
        stored.set_created_at_block_height(Some(1));
        stored.set_created_at_epoch(Some(0));
        platform
            .drive
            .apply_contract(
                &stored,
                BlockInfo::default_with_height_and_time(1, 1),
                true,
                None,
                None,
                version,
            )
            .unwrap();
        let history = || {
            platform
                .drive
                .fetch_contract_with_history(contract_id.to_buffer(), None, 0, None, None, version)
                .unwrap()
        };
        let before = history();
        assert_eq!(before.len(), 1);
        contract.set_version(2);
        let mut update = DataContractUpdateTransition::new_from_data_contract(
            contract,
            &owner.into_partial_identity_info(),
            key.id(),
            UPDATE_NONCE,
            0,
            &signer,
            version,
            None,
        )
        .await
        .unwrap();
        let bytes = resign_with_contract(
            &mut update,
            |contract| pad_contract(contract, carried, version),
            &key,
            &signer,
        )
        .await;
        assert!(bytes.len() <= 112_000);
        check_mempool(&platform, &bytes, carried + 42, version);
        let outcome = check_and_process_at(
            &platform,
            id,
            bytes,
            |p| contract_nonce_of(p, id, contract_id, version),
            &BlockInfo::default_with_height_and_time(2, 2),
            version,
        );
        let fetched = verified_contract(&platform, contract_id, version).unwrap();
        if carried + 6 <= 100_000 {
            assert_matches!(
                outcome.block,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            );
            assert_eq!(fetched.version(), 2);
            assert_eq!(
                fetched
                    .serialize_to_storage_bytes_with_capped_sizes(version)
                    .unwrap()
                    .carried_size,
                carried + 6
            );
            assert_eq!(history().len(), 2);
        } else {
            assert_charged(&outcome, UPDATE_NONCE);
            assert_eq!(fetched, stored);
            assert_eq!(history(), before);
        }
    }
}

#[test]
fn should_refuse_wire_overflow_before_charging_or_changing_either_nonce() {
    for (protocol, tag, size, limit) in [
        (15, 0, 20_481, 20_480),
        (15, 0, 100_000, 20_480),
        (15, 1, 100_000, 20_480),
        (16, 0, 112_001, 112_000),
        (16, 1, 112_001, 112_000),
        (16, 2, 65_536, 65_535),
    ] {
        let version = platform_version(protocol);
        let (platform, owner, _, _) = platform_with_identity(protocol, 7352, dash_to_credits!(1.0));
        let id = owner.id();
        let root = || {
            platform
                .drive
                .grove
                .root_hash(None, &version.drive.grove_version)
                .value
                .unwrap()
        };
        let before = root();
        let outcome = check_and_process(
            &platform,
            id,
            vec![tag; size],
            |p| identity_nonce_of(p, id, version),
            version,
        );
        let (paid, error) = refusal_of(&outcome);
        assert!(!paid);
        assert_eq!(
            outcome.check_tx.as_deref().unwrap(),
            std::slice::from_ref(&error)
        );
        assert_matches!(error, ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(e))
            if e.max_size_bytes() == limit && e.actual_size_bytes() == size as u64);
        assert_eq!(outcome.nonce_before, outcome.nonce_after);
        assert_eq!(outcome.balance_before, outcome.balance_after);
        assert_eq!(root(), before);
    }
}

/// Existing identities can sign with classical keys as well as the post-quantum
/// key types. Use a fresh state for each key so the first nonce stays the same.
#[tokio::test]
async fn should_store_and_prove_full_contracts_signed_with_each_key_size() {
    let version = PlatformVersion::latest();
    let seed = [0x57; 32];
    let hybrid = [0x57; ml_dsa_65_ecdsa_p384::PRIVATE_KEY_SIZE];
    for (key_type, data) in [
        (KeyType::ECDSA_SECP256K1, vec![]),
        (KeyType::ML_DSA_44, ml_dsa_44::public_key_from_seed(&seed)),
        (KeyType::ML_DSA_65, ml_dsa_65::public_key_from_seed(&seed)),
        (
            KeyType::ML_DSA_65_HASH256,
            ml_dsa_65::public_key_hash_from_seed(&seed).to_vec(),
        ),
        (
            KeyType::ML_DSA_65_ECDSA_P384,
            ml_dsa_65_ecdsa_p384::public_key_from_private_key(&hybrid).unwrap(),
        ),
        (
            KeyType::ML_DSA_65_ECDSA_P384_HASH256,
            ml_dsa_65_ecdsa_p384::public_key_hash_from_private_key(&hybrid)
                .unwrap()
                .to_vec(),
        ),
        (
            KeyType::SLH_DSA_SHA2_128S,
            slh_dsa_sha2_128s::public_key_from_seed(&seed),
        ),
    ] {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(DEFINITIONS_VERSION)
            .build_with_mock_rpc()
            .set_genesis_state();
        let (mut owner, mut signer, mut key) =
            setup_identity_without_adding_it(7353, dash_to_credits!(100.0));
        if key_type != KeyType::ECDSA_SECP256K1 {
            key = IdentityPublicKeyV0 {
                id: 2,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: data.into(),
                disabled_at: None,
            }
            .into();
            owner.add_public_key(key.clone());
            if matches!(
                key_type,
                KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256
            ) {
                signer.add_identity_public_key_with_private_key_bytes(key.clone(), hybrid.to_vec());
            } else {
                signer.add_identity_public_key(key.clone(), seed);
            }
        }
        platform
            .drive
            .add_new_identity(
                owner.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                version,
            )
            .unwrap();
        let id = owner.id();
        let mut fixture = fixture_contract(id, DEFINITIONS_VERSION);
        fixture.config_mut().set_readonly(false);
        let contract_id = fixture.id();
        let partial = owner.into_partial_identity_info();
        let mut create = DataContractCreateTransition::new_from_data_contract(
            fixture.clone(),
            1,
            &partial,
            key.id(),
            &signer,
            version,
            Some(0),
        )
        .await
        .unwrap();
        let bytes = resign_with_contract(
            &mut create,
            |c| pad_contract(c, 99_997, version),
            &key,
            &signer,
        )
        .await;
        assert_eq!(&bytes[..2], &[0, 0]);
        check_mempool(&platform, &bytes, 100_000, version);
        assert_admitted(&check_and_process(
            &platform,
            id,
            bytes,
            |p| identity_nonce_of(p, id, version),
            version,
        ));
        let stored = verified_contract(&platform, contract_id, version).unwrap();
        assert_eq!(
            stored
                .serialize_to_storage_bytes_with_capped_sizes(version)
                .unwrap()
                .carried_size,
            100_000
        );

        fixture.set_version(2);
        let mut update = DataContractUpdateTransition::new_from_data_contract(
            fixture,
            &partial,
            key.id(),
            UPDATE_NONCE,
            0,
            &signer,
            version,
            None,
        )
        .await
        .unwrap();
        let bytes = resign_with_contract(
            &mut update,
            |c| pad_contract(c, 99_958, version),
            &key,
            &signer,
        )
        .await;
        check_mempool(&platform, &bytes, 100_000, version);
        assert_admitted(&check_and_process(
            &platform,
            id,
            bytes,
            |p| contract_nonce_of(p, id, contract_id, version),
            version,
        ));
        assert_eq!(
            verified_contract(&platform, contract_id, version)
                .unwrap()
                .version(),
            2
        );

        if key_type == KeyType::SLH_DSA_SHA2_128S {
            let admins = (0..16)
                .map(|i| {
                    setup_identity(&mut platform, 7400 + i, dash_to_credits!(1.0))
                        .0
                        .id()
                })
                .collect();
            let registration = ContractGroupRegistration {
                admins,
                name: Some("𐀀".repeat(64)),
                description: Some("𐀀".repeat(256)),
            };
            let group = generate_contract_group_id(&id, 2);
            let memberships = (0..16)
                .map(|i| ContractGroupMembership {
                    contract_group_id: group,
                    member: ContractGroupMember::DocumentType(format!("d{i:063}")),
                })
                .collect();
            let grouped =
                get_data_contract_fixture(Some(id), 2, DEFINITIONS_VERSION).data_contract_owned();
            let grouped_id = grouped.id();
            let mut create =
                DataContractCreateTransition::new_from_data_contract_with_contract_group(
                    grouped,
                    2,
                    Some(registration),
                    memberships,
                    &partial,
                    key.id(),
                    &signer,
                    version,
                    None,
                )
                .await
                .unwrap();
            let bytes = resign_with_contract(
                &mut create,
                |contract| {
                    let DataContractInSerializationFormat::V3(v3) = contract else {
                        panic!("typed contract")
                    };
                    for i in 0..16 {
                        v3.document_definitions
                            .insert(format!("d{i:063}"), dense_definition(1));
                    }
                    pad_contract(contract, 99_997, version);
                },
                &key,
                &signer,
            )
            .await;
            assert_eq!(&bytes[..2], &[0, 1]);
            assert!((111_000..=112_000).contains(&bytes.len()));
            check_mempool(&platform, &bytes, 100_000, version);
            assert_admitted(&check_and_process(
                &platform,
                id,
                bytes,
                |p| identity_nonce_of(p, id, version),
                version,
            ));
            assert_eq!(
                verified_contract(&platform, grouped_id, version)
                    .unwrap()
                    .serialize_to_storage_bytes_with_capped_sizes(version)
                    .unwrap()
                    .carried_size,
                100_000
            );
        }
    }
}
