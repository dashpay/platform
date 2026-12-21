use super::*;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    declared_verification_operations, AddressInputDeclaration, AddressWitnessAuthorization,
};
use crate::execution::validation::state_transition::processor::address_witnesses::{
    validate_address_witnesses, AddressWitnessesToCheck,
};
use crate::execution::validation::state_transition::processor::v1::address_witness_and_proof_tests::{
    identity_create_from_address, transfer as address_transfer, with_tampered_witness, with_witnesses, Addresses,
};
use crate::execution::validation::state_transition::processor::v1::tests::address_funding;
use crate::execution::validation::state_transition::test_helpers::{
    create_p2pqkh_address, setup_address_with_balance_and_system_credits,
};
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, P2pqkhWitnessForm, PlatformAddress,
};
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::identity::core_script::CoreScript;
use dpp::state_transition::identity_create_from_shielded_pool_transition::{
    derive_identity_id_from_actions, IdentityCreateFromShieldedPoolTransition,
};
use dpp::state_transition::StateTransitionType;
use dpp::state_transition::address_credit_withdrawal_transition::{
    methods::AddressCreditWithdrawalTransitionMethodsV0, AddressCreditWithdrawalTransition,
};
use dpp::state_transition::address_funding_from_asset_lock_transition::{
    methods::AddressFundingFromAssetLockTransitionMethodsV0, v0::AddressFundingFromAssetLockTransitionV0,
};
use dpp::state_transition::address_funds_transfer_transition::{
    methods::AddressFundsTransferTransitionMethodsV0, v0::AddressFundsTransferTransitionV0,
};
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::{
    methods::IdentityTopUpFromAddressesTransitionMethodsV0, IdentityTopUpFromAddressesTransition,
};
use dpp::state_transition::split_form::{sign::AddressInput, AddressSlot};
use dpp::tests::utils::{high_s_twin, uncompressed_header_twin};
use dpp::util::witness_signature::{verify_secp256k1, Secp256k1Signer};
use dpp::version::DefaultForPlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::ProtocolError;
use platform_version::version::{mocks::v7_test::TEST_PLATFORM_V7, v16::PLATFORM_V16};
use std::collections::{BTreeMap, BTreeSet};

fn decoded_pair(mut raw: RawStateTransition) -> (SplitStateTransitionV0, SplitStateTransitionV0) {
    let complete = decode(&raw);
    raw.witness = None;
    let pruned = decode(&raw);
    let full = input(&complete);
    let replay = input(&pruned);
    assert_eq!(full, replay);
    assert_eq!(full.split_signed_part().unwrap(), complete.signed_part);
    assert_eq!(full.split_transaction_len().unwrap(), raw.transaction.len());
    assert_eq!(
        replay.split_transaction_len().unwrap(),
        raw.transaction.len()
    );
    assert_eq!(
        declared_verification_operations(
            full.address_input_declarations(),
            full.split_transaction_len().unwrap()
        ),
        declared_verification_operations(
            replay.address_input_declarations(),
            replay.split_transaction_len().unwrap()
        )
    );
    (complete, pruned)
}

pub(super) fn script_input(
    addresses: &Addresses,
    address: PlatformAddress,
    checks: u8,
) -> AddressInput<()> {
    let PlatformAddress::P2sh(hash) = address else {
        panic!()
    };
    let script = addresses.signer.get_p2sh_entry(&hash).unwrap();
    AddressInput::P2sh {
        redeem_script: script.redeem_script.clone().into(),
        signers: BTreeMap::from([(0, ()), (1, ())]),
        checks: Some(checks),
    }
}

#[tokio::test]
async fn should_report_an_internal_error_when_asked_for_address_witnesses_without_inputs() {
    let (complete, _) = pair(&create(905, KeyType::ML_DSA_65).await);
    assert_matches!(
        SplitStateTransitionAuthorization::new(&complete, VERSION).authorize_address_witnesses(
            input(&complete).state_transition(),
            &[],
            complete.transaction_len(),
            &BTreeMap::new(),
            VERSION,
        ),
        Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
    );
}

#[tokio::test]
async fn should_commit_split_address_transfers_with_full_and_reduced_script_bounds() {
    let mut platforms = [platform(), platform()];
    let [addresses, _] = platforms.each_mut().map(Addresses::funded);
    for (address, checks) in [
        (addresses.p2pkh, None),
        (addresses.p2sh[0], Some(3)),
        (addresses.p2sh[1], Some(2)),
    ] {
        let st = address_transfer(&addresses.signer, address, 1).await;
        let choice = match checks {
            Some(bound) => script_input(&addresses, address, bound),
            None => AddressInput::P2pkh(()),
        };
        let signing = st
            .sign_address_inputs_external_split(
                &BTreeMap::from([(address, choice)]),
                &addresses.signer,
                VERSION,
            )
            .await
            .unwrap();
        let (complete, pruned) = decoded_pair(signing.into_raw(VERSION).unwrap());
        if let Some(bound) = checks {
            // Both scripts have two signers. The declaration prices the checks.
            for split in [&complete, &pruned] {
                let operations = declared_verification_operations(
                    input(split).address_input_declarations(),
                    split.transaction_len(),
                )
                .unwrap();
                assert_eq!(operations.ecdsa_signature_verifications, u16::from(bound));
            }
        }
        commit_pair(&platforms, &complete, &pruned, true);
    }
}

#[tokio::test]
async fn should_charge_the_transaction_length_for_split_address_hashing_even_after_pruning() {
    let mut platforms = [platform(), platform()];
    let [addresses, _] = platforms.each_mut().map(Addresses::funded);
    // Two outputs put the signed part and the transaction on opposite sides
    // of a SHA-256 padding boundary.
    let amount = dash_to_credits!(0.01);
    let transfer = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        BTreeMap::from([(addresses.p2pkh, (1, 2 * amount))]),
        BTreeMap::from([
            (create_p2pqkh_address(200), amount),
            (create_p2pqkh_address(201), amount),
        ]),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &addresses.signer,
        0,
        VERSION,
    )
    .await
    .unwrap();
    let st = sign_inputs(transfer, &addresses).await;
    let raw = RawStateTransition::split(&st, None, VERSION).unwrap();
    let transaction_len = raw.transaction.len();
    let (complete, pruned) = decoded_pair(raw);
    let blocks = |len: usize| (len + 9).div_ceil(64) as u16 + 1;
    assert_eq!(
        blocks(transaction_len),
        blocks(complete.signed_part.len()) + 1
    );
    let auth: &dyn StateTransitionAuthorization =
        &SplitStateTransitionAuthorization::new(&complete, VERSION);
    for (split, authorization) in [(&complete, auth), (&pruned, &WitnessOmitted)] {
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(VERSION).unwrap();
        let validation = validate_address_witnesses(
            AddressWitnessesToCheck::ExecutionInput {
                execution_input: &input(split),
                authorization,
            },
            &platforms[0].drive,
            None,
            &mut context,
            VERSION,
        )
        .unwrap();
        assert!(validation.is_valid());
        let hashes: Vec<_> = context
            .operations_consume()
            .into_iter()
            .filter_map(|op| match op {
                ValidationOperation::DoubleSha256(count) => Some(count),
                _ => None,
            })
            .collect();
        assert_eq!(hashes, [blocks(transaction_len)]);
    }
    commit_pair(&platforms, &complete, &pruned, true);
}

pub(super) async fn sign_inputs(st: StateTransition, addresses: &Addresses) -> StateTransition {
    let bytes = split_signed_part(&st, VERSION).unwrap();
    let mut witnesses = vec![];
    for address in st.inputs().unwrap().keys() {
        witnesses.push(
            addresses
                .signer
                .sign_create_witness(address, &bytes)
                .await
                .unwrap(),
        );
    }
    with_witnesses(st, witnesses)
}

fn commit_address(platforms: &[Platform; 2], st: &StateTransition) {
    let (complete, pruned) = decoded_pair(RawStateTransition::split(st, None, VERSION).unwrap());
    let (bad, _) = decoded_pair(
        RawStateTransition::split(&with_tampered_witness(st.clone()), None, VERSION).unwrap(),
    );
    assert_matches!(
        assert_unpaid(&platforms[0], &bad),
        ConsensusError::SignatureError(_)
    );
    commit_pair(platforms, &complete, &pruned, true);
}

#[tokio::test]
async fn should_commit_split_post_quantum_transfers_and_use_the_key_stored_by_the_previous_transfer(
) {
    let mut platforms = [platform(), platform()];
    let [mut addresses, _] = platforms.each_mut().map(Addresses::funded);
    addresses
        .signer
        .set_p2pqsh_signers(&addresses.p2pqsh, &[0, 2]);
    for address in [
        addresses.p2pqkh,
        addresses.p2pqkh_to_store,
        addresses.p2pqsh,
    ] {
        let st = sign_inputs(
            address_transfer(&addresses.signer, address, 1).await,
            &addresses,
        )
        .await;
        if address == addresses.p2pqsh {
            let mut split = decode(&RawStateTransition::split(&st, None, VERSION).unwrap());
            let SlotDeclaration::Address(AddressSlot::P2pqsh { signer_counts, .. }) =
                &mut split.slots[0]
            else {
                panic!()
            };
            assert_eq!(signer_counts[&KeyType::ML_DSA_65_ECDSA_P384], 0);
            signer_counts.insert(KeyType::ML_DSA_65_ECDSA_P384, 1);
            signer_counts.insert(KeyType::ML_DSA_65, 1);
            assert_matches!(
                assert_unpaid(&platforms[0], &split),
                ConsensusError::SignatureError(_)
            );
        }
        commit_address(&platforms, &st);
    }
    let address = addresses.p2pqkh_to_store;
    addresses
        .signer
        .set_p2pqkh_witness_form(&address, P2pqkhWitnessForm::UsesStoredPublicKey);
    let st = sign_inputs(
        address_transfer(&addresses.signer, address, 2).await,
        &addresses,
    )
    .await;
    let split = decode(&RawStateTransition::split(&st, None, VERSION).unwrap());
    let execution = input(&split);
    for keys in [
        BTreeMap::new(),
        BTreeMap::from([(
            address,
            addresses
                .signer
                .p2pqkh_public_key(&addresses.p2pqkh_never_stored),
        )]),
        BTreeMap::from([(
            address,
            addresses.signer.p2pqkh_public_key(&addresses.p2pqkh),
        )]),
    ] {
        assert!(!SplitStateTransitionAuthorization::new(&split, VERSION)
            .authorize_address_witnesses(
                execution.state_transition(),
                execution.address_input_declarations(),
                split.transaction_len(),
                &keys,
                VERSION
            )
            .unwrap()
            .is_valid());
    }
    commit_address(&platforms, &st);
}

#[tokio::test]
async fn should_commit_split_top_up_and_withdrawal() {
    let mut platforms = [platform(), platform()];
    let [addresses, _] = platforms.each_mut().map(Addresses::funded);
    let [owner, _] = platforms
        .each_mut()
        .map(|p| sender(p, 1100, dash_to_credits!(1.0)));
    let inputs = BTreeMap::from([
        (addresses.p2pkh, (1, dash_to_credits!(0.1))),
        (addresses.p2sh[0], (1, dash_to_credits!(0.1))),
    ]);
    let top_up = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
        &owner.identity,
        inputs,
        &addresses.signer,
        0,
        VERSION,
        None,
    )
    .await
    .unwrap();
    let top_up = sign_inputs(top_up, &addresses).await;
    // An otherwise valid first witness must not hide an invalid second one.
    let mut witnesses = top_up.address_witnesses().to_vec();
    let AddressWitness::P2sh { signatures, .. } = &mut witnesses[1] else {
        panic!()
    };
    signatures[0] = high_s_twin(signatures[0].as_slice()).into();
    let changed = with_witnesses(top_up.clone(), witnesses);
    let bad = decode(&RawStateTransition::split(&changed, None, VERSION).unwrap());
    assert_matches!(
        assert_unpaid(&platforms[0], &bad),
        ConsensusError::SignatureError(_)
    );
    commit_address(&platforms, &top_up);
    let withdrawal = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
        BTreeMap::from([(addresses.p2pkh, (2, dash_to_credits!(0.1)))]),
        None,
        AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]),
        1,
        Pooling::Never,
        CoreScript::new_p2pkh([9; 20]),
        &addresses.signer,
        0,
        VERSION,
    )
    .await
    .unwrap();
    commit_address(&platforms, &sign_inputs(withdrawal, &addresses).await);
}

#[tokio::test]
async fn should_record_the_split_tag_for_address_funding_and_require_both_signatures() {
    // An asset lock may be the sole funding source.
    let only_lock = sign_lock(address_funding(1104).await, 1104);
    commit_both(&[platform(), platform()], &only_lock);

    for short in [false, true] {
        let mut platforms = [platform(), platform()];
        let [addresses, _] = platforms.each_mut().map(Addresses::funded);
        let (proof, private) = asset_lock(1102);
        let outpoint = Bytes36::new(proof.out_point().unwrap().into());
        let mut outputs = BTreeMap::from([(create_p2pqkh_address(202), None)]);
        if short {
            outputs.insert(create_p2pqkh_address(201), Some(dash_to_credits!(50.0)));
        }
        let st = AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof, &private, BTreeMap::from([(addresses.p2pkh, (1, dash_to_credits!(0.1)))]),
            outputs, AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
            &addresses.signer, 0, VERSION,
        ).await.unwrap();
        let st = sign_lock(sign_inputs(st, &addresses).await, 1102);
        let (complete, pruned) =
            decoded_pair(RawStateTransition::split(&st, None, VERSION).unwrap());
        let tag = Bytes32::new(hash_double(&complete.signed_part));
        assert_ne!(tag, Bytes32::new(hash_double(st.signable_bytes().unwrap())));
        let (hasher, fee_len) = input(&complete)
            .asset_lock_signing_message()
            .unwrap()
            .into_hasher_and_fee_length();
        assert_eq!(hasher.into_hashed_bytes(), tag);
        assert_eq!(fee_len, complete.transaction_len());
        let mut invalid = st.clone();
        invalid.set_signature(vec![0; 65].into());
        for bad in [invalid, with_tampered_witness(st)] {
            let split = decode(&RawStateTransition::split(&bad, None, VERSION).unwrap());
            assert_matches!(
                assert_unpaid(&platforms[0], &split),
                ConsensusError::SignatureError(_)
            );
        }
        commit_pair(&platforms, &complete, &pruned, !short);
        for platform in &platforms {
            let info = platform
                .drive
                .fetch_asset_lock_outpoint_info(&outpoint, None, &VERSION.drive)
                .unwrap();
            if short {
                let StoredAssetLockInfo::PartiallyConsumed(value) = info else {
                    panic!("expected partial consumption")
                };
                assert_eq!(value.used_tags_ref(), &[tag]);
            } else {
                assert_matches!(info, StoredAssetLockInfo::FullyConsumed);
            }
        }
    }
}

async fn create_from_script(addresses: &Addresses, hash_type: KeyType) -> RawStateTransition {
    let address = addresses.p2sh[0];
    let mut st =
        identity_create_from_address(1101, KeyType::ML_DSA_65, &addresses.signer, address, 1).await;
    let (_, signer) = identity_with_keys(1101, KeyType::ML_DSA_65);
    let hash_st =
        identity_create_from_address(1103, hash_type, &addresses.signer, address, 1).await;
    let StateTransition::IdentityCreateFromAddresses(create) = &mut st else {
        panic!()
    };
    create.public_keys_mut()[2] = hash_st.public_keys_in_creation()[2].clone();
    let choice = script_input(addresses, address, 2);
    let mut signing = st
        .sign_address_inputs_external_split(
            &BTreeMap::from([(address, choice)]),
            &addresses.signer,
            VERSION,
        )
        .await
        .unwrap();
    for index in [0, 1] {
        signing
            .sign_proof_of_possession_external(index, &signer)
            .await
            .unwrap();
    }
    signing.into_raw(VERSION).unwrap()
}

#[tokio::test]
async fn should_authorize_split_proofs_before_charging_address_key_structure_failures() {
    for hash_type in [KeyType::ML_DSA_65_HASH256, KeyType::ECDSA_HASH160] {
        let mut platforms = [platform(), platform()];
        let [addresses, _] = platforms.each_mut().map(Addresses::funded);
        let raw = create_from_script(&addresses, hash_type).await;
        let address = addresses.p2sh[0];
        let nonce_and_balance = || {
            platforms[0]
                .drive
                .fetch_balance_and_nonce(&address, None, VERSION)
                .unwrap()
                .unwrap()
        };
        let before = nonce_and_balance();
        let mut bad = decode(&raw);
        bad.transition = with_tampered_proof(bad.transition);
        assert_matches!(
            assert_unpaid(&platforms[0], &bad),
            ConsensusError::SignatureError(SignatureError::BasicMLDSAError(_))
        );
        assert_eq!(nonce_and_balance(), before);
        let (complete, pruned) = decoded_pair(raw);
        assert_matches!(
            complete.slots.as_slice(),
            [
                SlotDeclaration::ProofOfPossession { .. },
                SlotDeclaration::ProofOfPossession { .. },
                SlotDeclaration::Address(AddressSlot::P2sh { checks: 2 })
            ]
        );
        let success = hash_type == KeyType::ML_DSA_65_HASH256;
        if !success {
            let p = &platforms[0];
            let state = state_at(p, VERSION.protocol_version);
            let platform_ref = PlatformRef {
                drive: &p.drive,
                config: &p.config,
                core_rpc: &p.core_rpc,
                state: &state,
            };
            let block = BlockInfo::default();
            let tx = p.drive.grove.start_transaction();
            let validation = execute_state_transition(
                &platform_ref,
                &block,
                &input(&complete),
                &SplitStateTransitionAuthorization::new(&complete, VERSION),
                Some(&tx),
                VERSION,
            )
            .unwrap();
            assert_matches!(
                validation.errors.as_slice(),
                [
                    ConsensusError::BasicError(
                        BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
                    ),
                    ..
                ]
            );
            let Some(ExecutionEvent::PaidFromAddressInputs {
                execution_operations,
                additional_fixed_fee_cost,
                ..
            }) = validation.data
            else {
                panic!("expected a paid refusal")
            };
            assert_eq!(
                additional_fixed_fee_cost,
                Some(
                    VERSION
                        .drive_abci
                        .validation_and_processing
                        .penalties
                        .validation_of_added_keys_structure_failure
                )
            );
            let signatures: Vec<_> = execution_operations
                .iter()
                .filter_map(|op| match op {
                    ValidationOperation::SignatureVerification(sig) => Some(*sig),
                    _ => None,
                })
                .collect();
            let script = SignatureVerificationOperation::new(KeyType::ECDSA_SECP256K1);
            let proof = SignatureVerificationOperation::for_proof_of_possession(KeyType::ML_DSA_65);
            assert_eq!(signatures, [script, script, proof, proof]);
        }
        commit_pair(&platforms, &complete, &pruned, success);
        assert_eq!(nonce_and_balance().0, 1);
    }
}

#[tokio::test]
async fn should_bind_the_split_address_message_and_declarations_and_keep_legacy_versions_isolated()
{
    let mut p = platform();
    let addresses = Addresses::funded(&mut p);
    let legacy = address_transfer(&addresses.signer, addresses.p2sh[0], 1).await;
    let st = sign_inputs(legacy.clone(), &addresses).await;
    let raw = RawStateTransition::split(&st, None, VERSION).unwrap();
    let (complete, pruned) = decoded_pair(raw.clone());
    let execution = input(&complete);
    let transition = execution.state_transition();
    let declarations = execution.address_input_declarations();
    let len = complete.transaction_len();
    let authorize = |split: &SplitStateTransitionV0,
                     st: &StateTransition,
                     declared: &[AddressInputDeclaration],
                     length| {
        SplitStateTransitionAuthorization::new(split, VERSION)
            .authorize_address_witnesses(st, declared, length, &BTreeMap::new(), VERSION)
            .unwrap()
            .is_valid()
    };
    assert!(!authorize(
        &complete,
        transition,
        declarations,
        complete.signed_part.len()
    ));
    assert!(authorize(&complete, transition, declarations, len));
    assert!(!authorize(&pruned, transition, declarations, len));
    assert!(!authorize(&complete, transition, declarations, len + 1));
    assert!(!authorize(
        &complete,
        transition,
        &[AddressInputDeclaration::P2sh { checks: 2 }],
        len
    ));
    let mut other = transition.clone();
    other.set_user_fee_increase(1);
    assert!(!authorize(&complete, &other, declarations, len));
    for version in [&PLATFORM_V16, &TEST_PLATFORM_V7] {
        assert!(ExecutionInput::from_split_form(&complete, version).is_err());
        assert!(ExecutionInput::from_split_form(&pruned, version).is_err());
        assert!(raw.decode(None, version).is_err());
        assert_matches!(
            SplitStateTransitionAuthorization::new(&complete, VERSION).authorize_address_witnesses(
                transition,
                declarations,
                len,
                &BTreeMap::new(),
                version,
            ),
            Err(Error::Protocol(
                ProtocolError::UnsupportedVersionMismatch { .. }
            ))
        );
        let legacy_input = ExecutionInput::from_legacy_form(&legacy, 0, version).unwrap();
        assert_matches!(
            legacy_input.split_transaction_len(),
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
        );
        assert!(legacy
            .authorize_address_witnesses(
                legacy_input.state_transition(),
                legacy_input.address_input_declarations(),
                legacy.signable_bytes().unwrap().len(),
                &BTreeMap::new(),
                version,
            )
            .unwrap()
            .is_valid());
    }
    let mut changed = decode(&raw);
    changed.signed_part[4] ^= 1;
    assert_matches!(
        assert_unpaid(&p, &changed),
        ConsensusError::SignatureError(_)
    );
    let mut changed = decode(&raw);
    changed.transition.set_user_fee_increase(1);
    assert_matches!(
        assert_unpaid(&p, &changed),
        ConsensusError::SignatureError(_)
    );
    let mut changed = decode(&raw);
    changed.slots[0] = SlotDeclaration::Address(AddressSlot::P2sh { checks: 2 });
    assert_matches!(
        assert_unpaid(&p, &changed),
        ConsensusError::SignatureError(_)
    );
    changed.slots.clear();
    assert_matches!(
        ExecutionInput::from_split_form(&changed, VERSION),
        Err(ProtocolError::ConsensusError(error)) if matches!(*error, ConsensusError::SignatureError(_))
    );
    let mut changed = decode(&raw);
    changed.transition = with_witnesses(changed.transition, vec![]);
    assert_matches!(
        ExecutionInput::from_split_form(&changed, VERSION),
        Err(ProtocolError::ConsensusError(error)) if matches!(*error, ConsensusError::SignatureError(_))
    );
}

#[tokio::test]
async fn should_refuse_noncanonical_split_compact_signatures_unpaid() {
    let mut p = platform();
    let addresses = Addresses::funded(&mut p);
    for address in [addresses.p2pkh, addresses.p2sh[0]] {
        let st = sign_inputs(
            address_transfer(&addresses.signer, address, 1).await,
            &addresses,
        )
        .await;
        for twin in [high_s_twin, uncompressed_header_twin] {
            let mut witnesses = st.address_witnesses().to_vec();
            let sig = match &mut witnesses[0] {
                AddressWitness::P2pkh { signature } => signature,
                AddressWitness::P2sh { signatures, .. } => &mut signatures[0],
                _ => panic!(),
            };
            *sig = twin(sig.as_slice()).into();
            let bad = with_witnesses(st.clone(), witnesses);
            let split = decode(&RawStateTransition::split(&bad, None, VERSION).unwrap());
            assert_matches!(assert_unpaid(&p, &split), ConsensusError::SignatureError(_));
        }
    }
}

#[tokio::test]
async fn should_refuse_distinct_valid_signatures_for_a_repeated_script_key() {
    let mut platforms = [platform(), platform()];
    let [mut addresses, _] = platforms.each_mut().map(Addresses::funded);
    let address = addresses.signer.add_p2sh_multisig(2, &[[92; 32]; 2]);
    for p in &mut platforms {
        setup_address_with_balance_and_system_credits(p, address, 0, dash_to_credits!(1.0));
    }
    let PlatformAddress::P2sh(hash) = address else {
        panic!()
    };
    let key = &addresses.signer.get_p2sh_entry(&hash).unwrap().secret_keys[0];
    let st = sign_inputs(
        address_transfer(&addresses.signer, address, 1).await,
        &addresses,
    )
    .await;
    let digest = hash_double(split_signed_part(&st, VERSION).unwrap());
    let mut witnesses = st.address_witnesses().to_vec();
    let AddressWitness::P2sh { signatures, .. } = &mut witnesses[0] else {
        panic!()
    };
    assert_eq!(signatures[0], signatures[1]);
    // Low-R grinding produces a second low-S signature on this fixture.
    let compact = key.sign(&digest).to_bytes();
    let alternate = (31..=34)
        .map(|header| [&[header][..], &compact].concat())
        .find(|sig| {
            verify_secp256k1(
                &digest,
                sig,
                Secp256k1Signer::PublicKey(&key.public_key().to_compressed()),
            )
            .is_ok()
        })
        .unwrap();
    assert_ne!(signatures[0].as_slice(), alternate);
    signatures[1] = alternate.into();
    let bad = with_witnesses(st.clone(), witnesses);
    let split = decode(&RawStateTransition::split(&bad, None, VERSION).unwrap());
    assert_matches!(
        assert_unpaid(&platforms[0], &split),
        ConsensusError::SignatureError(_)
    );
    commit_address(&platforms, &st);
}

#[tokio::test]
async fn should_carry_billable_declarations_for_every_executable_split_kind() {
    let pv = &TEST_PLATFORM_V8;
    let mut p = platform();
    let addresses = Addresses::funded(&mut p);
    let signer = &addresses.signer;
    let address = addresses.p2pkh;
    let owner = sender(&mut p, 1100, dash_to_credits!(1.0));
    let inputs = BTreeMap::from([(address, (1, dash_to_credits!(0.1)))]);
    let mut transitions = transitions_with_a_moved_signature();
    transitions.retain(|st| {
        !matches!(
            st,
            StateTransition::ShieldFromAssetLock(_)
                | StateTransition::ShieldFromIdentity(_)
                | StateTransition::IdentityCreate(_)
                | StateTransition::IdentityTopUp(_)
                | StateTransition::AddressFundingFromAssetLock(_)
        )
    });
    transitions.extend(transitions_with_a_bundle().into_iter().filter(|st| {
        !matches!(
            st,
            StateTransition::ShieldFromAssetLock(ShieldFromAssetLockTransition::V0(_))
        )
    }));
    transitions.extend([
        create(1104, KeyType::ML_DSA_65).await,
        top_up(&owner.identity, 1105),
        address_funding(1106).await,
        identity_create_from_address(1101, KeyType::ML_DSA_65, signer, address, 1).await,
        IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
            &owner.identity,
            inputs.clone(),
            signer,
            0,
            pv,
            None,
        )
        .await
        .unwrap(),
        address_transfer(signer, address, 1).await,
        AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
            inputs,
            None,
            AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]),
            1,
            Pooling::Never,
            CoreScript::new_p2pkh([9; 20]),
            signer,
            0,
            pv,
        )
        .await
        .unwrap(),
    ]);
    let mut covered = BTreeSet::new();
    for mut st in transitions {
        let kind = st.state_transition_type();
        covered.insert(kind as u8);
        clear_split_bundle_witnesses(&mut st);
        if let StateTransition::IdentityCreateFromShieldedPool(
            IdentityCreateFromShieldedPoolTransition::V0(create),
        ) = &mut st
        {
            create.identity_id = derive_identity_id_from_actions(&create.actions);
        }
        let mut raw =
            RawStateTransition::split(&st, None, pv).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let len = raw.witness.take().unwrap().len() as u64;
        let split = decode(&raw);
        let input = ExecutionInput::from_split_form(&split, pv).unwrap();
        let ty = st
            .signature_public_key_id()
            .map(|_| KeyType::ECDSA_SECP256K1);
        let declared = input.declared_witness_bytes().total(ty).unwrap();
        assert_eq!(declared, len, "{kind:?}");
        assert!(declared > 0, "{kind:?}");
        let bytes = ArchiveBytes {
            tx_bytes: input.tx_bytes(),
            declared_witness_bytes: declared,
        };
        assert!(
            archive_fee(bytes, pv).unwrap() > 6_750 * bytes.tx_bytes,
            "{kind:?}"
        );
    }
    // Adding a transition type requires a fixture so every transition kind stays covered.
    assert_eq!(
        covered,
        (0..=u8::MAX)
            .filter(|n| StateTransitionType::try_from(*n).is_ok())
            .collect()
    );
}
