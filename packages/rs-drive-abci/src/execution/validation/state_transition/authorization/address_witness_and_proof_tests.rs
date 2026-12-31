//! The execution input holds no byte of an address witness but the public key it asks to have
//! stored, and no proof of possession; execution charges, refuses and stores the same with the
//! witness as without it; and the witnesses authorize only the transition execution reads, as
//! its declarations describe them.

use super::tests::WitnessOmitted;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::types::execution_operation::signature_verification_operation::SignatureVerificationOperation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::{
    StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
};
use crate::execution::validation::state_transition::authorization::{
    AddressInputDeclaration, AddressWitnessAuthorization, ExecutionInput, StateTransitionAuthorization,
};
use crate::execution::validation::state_transition::identity_update::StateTransitionAdvancedStructureValidationForIdentityUpdateTransition;
use crate::execution::validation::state_transition::processor::address_witnesses::{
    validate_address_witnesses, AddressWitnessesToCheck, StateTransitionAddressWitnessValidationV0,
};
use crate::execution::validation::state_transition::processor::v1::address_witness_and_proof_tests::{
    identity_create_from_address, identity_create_with_keys, transfer, update_adding,
    with_p2sh_signers, with_witnesses, Addresses,
};
use crate::execution::validation::state_transition::processor::v1::execute_state_transition;
use crate::execution::validation::state_transition::processor::v1::tests::{
    platform, sender, state_at,
};
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_dummy_serialized_action, TestAddressSigner,
};
use crate::platform_types::platform::PlatformRef;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use dpp::address_funds::{
    AddressWitness, P2pqkhWitnessForm, P2pqshKeyWitness, PlatformAddress,
};
use dpp::block::block_info::BlockInfo;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{KeyType, PartialIdentity, Purpose, SecurityLevel};
use dpp::platform_value::{BinaryData, Bytes32, Identifier};
use dpp::serialization::Signable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::v0::IdentityCreateFromShieldedPoolTransitionV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::address_funds::AddressFundsFeeStrategyStep;
use dpp::identity::signer::Signer;
use dpp::state_transition::shield_transition::v0::ShieldTransitionV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::split_form::{DecodedStateTransition, RawStateTransition, SlotDeclaration, SplitStateTransition};
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use drive::util::batch::drive_op_batch::AddressFundsOperationType;
use drive::util::batch::DriveOperation;
use platform_version::version::mocks::v9_test::TEST_PLATFORM_V9;
use platform_version::version::mocks::v7_test::{TEST_PLATFORM_V7, TEST_PROTOCOL_VERSION_7};
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use std::collections::{BTreeMap, BTreeSet};

fn execution_input(transition: &StateTransition) -> ExecutionInput {
    ExecutionInput::from_legacy_form(transition, 0, &TEST_PLATFORM_V7)
        .expect("expected the execution input")
}

/// The keys a transition adds, with their proofs
fn added_keys(transition: &StateTransition) -> Vec<IdentityPublicKeyInCreation> {
    match transition {
        StateTransition::IdentityCreate(st) => st.public_keys().to_vec(),
        StateTransition::IdentityUpdate(st) => st.public_keys_to_add().to_vec(),
        StateTransition::IdentityCreateFromAddresses(st) => st.public_keys().to_vec(),
        _ => panic!("expected a transition that adds keys"),
    }
}

/// The public keys an address funds transfer asks to have stored
fn keys_to_store(transition: &StateTransition) -> BTreeMap<PlatformAddress, Vec<u8>> {
    let StateTransition::AddressFundsTransfer(st) = transition else {
        panic!("expected an address funds transfer");
    };
    st.public_keys_to_store()
        .into_iter()
        .map(|(address, public_key)| (address, public_key.data().to_vec()))
        .collect()
}

/// Asserts `witness` holds no signature, redeem script, key hash or public key but the one it
/// asks to have stored
fn assert_holds_no_witness_bytes(witness: &AddressWitness) {
    match witness {
        AddressWitness::P2pkh { signature } | AddressWitness::P2pqkhStoredKey { signature, .. } => {
            assert!(signature.is_empty())
        }
        AddressWitness::P2sh {
            signatures,
            redeem_script,
        } => assert!(signatures.is_empty() && redeem_script.is_empty()),
        AddressWitness::P2pqkh {
            public_key,
            signature,
            store_public_key,
            ..
        } => {
            assert!(signature.is_empty());
            assert_eq!(public_key.is_empty(), !store_public_key);
        }
        AddressWitness::P2pqsh { keys, .. } => {
            for key in keys {
                match key {
                    P2pqshKeyWitness::Hash { key_hash, .. } => {
                        assert_eq!(key_hash, &Bytes32::default())
                    }
                    P2pqshKeyWitness::Signature {
                        public_key,
                        signature,
                        ..
                    } => assert!(public_key.is_empty() && signature.is_empty()),
                }
            }
        }
    }
}

/// One transfer for each form of address witness, with the declaration of its input
async fn transfers_of_each_witness_form(
    addresses: &mut Addresses,
) -> Vec<(StateTransition, AddressInputDeclaration)> {
    let signer = &addresses.signer;
    // A witness with all three signatures of a 2-of-3 is refused from protocol version 16, as
    // more signatures than the threshold, so only the pairs are spent here.
    let [p2sh_a, p2sh_b, p2sh_c, _] = addresses.p2sh;
    let key_to_store = signer
        .p2pqkh_public_key(&addresses.p2pqkh_to_store)
        .data()
        .clone();
    let mut transfers = vec![
        (
            transfer(signer, addresses.p2pkh, 1).await,
            AddressInputDeclaration::P2pkh,
        ),
        (
            with_p2sh_signers(transfer(signer, p2sh_a, 1).await, signer, &p2sh_a, &[0, 1]),
            AddressInputDeclaration::P2sh { checks: 2 },
        ),
        (
            with_p2sh_signers(transfer(signer, p2sh_b, 1).await, signer, &p2sh_b, &[0, 2]),
            AddressInputDeclaration::P2sh { checks: 3 },
        ),
        (
            with_p2sh_signers(transfer(signer, p2sh_c, 1).await, signer, &p2sh_c, &[1, 2]),
            AddressInputDeclaration::P2sh { checks: 3 },
        ),
        (
            transfer(signer, addresses.p2pqkh, 1).await,
            AddressInputDeclaration::P2pqkh {
                key_type: KeyType::ML_DSA_65_ECDSA_P384,
                public_key_to_store: None,
            },
        ),
        (
            transfer(signer, addresses.p2pqkh_to_store, 1).await,
            AddressInputDeclaration::P2pqkh {
                key_type: KeyType::ML_DSA_65,
                public_key_to_store: Some(key_to_store),
            },
        ),
        (
            transfer(signer, addresses.p2pqsh, 1).await,
            AddressInputDeclaration::P2pqsh {
                threshold: 2,
                key_types: vec![
                    KeyType::ML_DSA_65,
                    KeyType::ML_DSA_65_ECDSA_P384,
                    KeyType::ML_DSA_65,
                ],
                signer_counts: [(KeyType::ML_DSA_65, 1), (KeyType::ML_DSA_65_ECDSA_P384, 1)].into(),
            },
        ),
    ];
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_to_store,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    );
    transfers.push((
        transfer(&addresses.signer, addresses.p2pqkh_to_store, 1).await,
        AddressInputDeclaration::P2pqkhStoredKey {
            key_type: KeyType::ML_DSA_65,
        },
    ));
    transfers
}

fn assert_pruned_transfer(transition: &StateTransition, expected: AddressInputDeclaration) {
    let mut raw = RawStateTransition::split(transition, None, &TEST_PLATFORM_V8).unwrap();
    raw.witness = None;
    let DecodedStateTransition::Split(SplitStateTransition::V0(pruned)) =
        raw.decode(None, &TEST_PLATFORM_V8).unwrap()
    else {
        panic!("expected a split transfer");
    };
    let [SlotDeclaration::Address(slot)] = pruned.slots.as_slice() else {
        panic!("expected one address slot");
    };
    let declaration = AddressInputDeclaration::of_split_slot(slot);
    assert_eq!(declaration, expected);
    assert_eq!(
        pruned.transition.address_witnesses(),
        &[declaration.witness_without_signatures()]
    );
    assert_eq!(
        pruned.transition.address_witnesses(),
        execution_input(transition)
            .state_transition()
            .address_witnesses()
    );
}

#[tokio::test]
async fn should_match_pruned_split_decoding_for_every_address_witness_form() {
    let mut platform = platform();
    let mut addresses = Addresses::funded(&mut platform);
    for (transition, declaration) in transfers_of_each_witness_form(&mut addresses).await {
        // Split encoding declares all three script keys even when two checks suffice.
        let expected = match declaration {
            AddressInputDeclaration::P2sh { .. } => AddressInputDeclaration::P2sh { checks: 3 },
            other => other,
        };
        assert_pruned_transfer(&transition, expected);
    }
}

#[tokio::test]
async fn should_preserve_p2pqsh_counts_without_committing_to_signer_positions() {
    let mut signer = TestAddressSigner::new();
    let a = KeyType::ML_DSA_65;
    let b = KeyType::ML_DSA_65_ECDSA_P384;
    let address = signer.add_p2pqsh(2, &[(a, [1; 32]), (a, [2; 32]), (b, [3; 32]), (b, [4; 32])]);
    let declaration =
        |threshold, key_types, counts: [(KeyType, u8); 2]| AddressInputDeclaration::P2pqsh {
            threshold,
            key_types,
            signer_counts: counts.into(),
        };
    for (positions, count_a) in [
        ([0, 1], 2),
        ([0, 2], 1),
        ([0, 3], 1),
        ([1, 2], 1),
        ([1, 3], 1),
        ([2, 3], 0),
    ] {
        signer.set_p2pqsh_signers(&address, &positions);
        let transition = transfer(&signer, address, 1).await;
        let counts = [(a, count_a), (b, 2 - count_a)];
        let expected = declaration(2, vec![a, a, b, b], counts);
        let input = execution_input(&transition);
        assert_eq!(
            input.address_input_declarations(),
            std::slice::from_ref(&expected)
        );
        assert_pruned_transfer(&transition, expected.clone());

        let signable_len = transition.signable_bytes().unwrap().len();
        let authorizes = |decl| {
            transition
                .authorize_address_witnesses(
                    input.state_transition(),
                    &[decl],
                    signable_len,
                    &BTreeMap::new(),
                    &TEST_PLATFORM_V7,
                )
                .unwrap()
                .is_valid()
        };
        assert!(authorizes(expected));
        assert!(!authorizes(declaration(1, vec![a, a, b, b], counts)));
        assert!(!authorizes(declaration(2, vec![a, b, a, b], counts)));
        let other_count = (count_a + 1) % 3;
        assert!(!authorizes(declaration(
            2,
            vec![a, a, b, b],
            [(a, other_count), (b, 2 - other_count)]
        )));
    }
}

/// Stores the public key of the address `p2pqkh_to_store` in the state, as a witness that asked
/// for it would have
fn store_the_key(platform: &TempPlatform<MockCoreRPCLike>, addresses: &Addresses) {
    platform
        .drive
        .apply_drive_operations(
            vec![DriveOperation::AddressFundsOperation(
                AddressFundsOperationType::StoreAddressPublicKey {
                    address: addresses.p2pqkh_to_store,
                    public_key: addresses
                        .signer
                        .p2pqkh_public_key(&addresses.p2pqkh_to_store),
                },
            )],
            true,
            &BlockInfo::default(),
            None,
            PlatformVersion::latest(),
        )
        .expect("expected to store the public key");
}

/// The execution input of each form of address witness holds its declaration, which says how
/// many keys of a P2SH script a verifier tries for each pair of signers, and the witness reduced
/// to it, with no signature, redeem script, key hash or checked public key. What else reads the
/// witnesses reads the same from it: the signable bytes, the public keys to store, the emergency
/// switches of the key types that sign and the protocol version each form exists from.
#[tokio::test]
async fn should_take_out_the_address_witnesses_and_leave_their_declarations() {
    let mut platform = platform();
    let mut addresses = Addresses::funded(&mut platform);
    for (transition, declaration) in transfers_of_each_witness_form(&mut addresses).await {
        let input = execution_input(&transition);
        let name = format!("{declaration:?}");
        assert_eq!(
            input.address_input_declarations(),
            &[declaration.clone()],
            "{name}"
        );
        let witnesses = input.state_transition().address_witnesses();
        assert_eq!(
            witnesses,
            &[declaration.witness_without_signatures()],
            "{name}"
        );
        assert_holds_no_witness_bytes(&witnesses[0]);
        assert_eq!(
            input.state_transition(),
            &with_witnesses(transition.clone(), witnesses.to_vec()),
            "{name}"
        );
        assert_eq!(
            input
                .state_transition()
                .signable_bytes()
                .expect("expected signable bytes"),
            transition
                .signable_bytes()
                .expect("expected signable bytes"),
            "{name}"
        );
        assert_eq!(
            keys_to_store(input.state_transition()),
            keys_to_store(&transition),
            "{name}"
        );
        assert_eq!(
            input.state_transition().gating_emergency_switches(None),
            transition.gating_emergency_switches(None),
            "{name}"
        );
        assert_eq!(
            witnesses[0].initial_protocol_version(),
            transition.address_witnesses()[0].initial_protocol_version(),
            "{name}"
        );
    }
}

/// The execution input of an identity create, an identity create from addresses and an identity
/// update holds the keys they add without their proofs of possession, and the rest as it is. An
/// identity create from the shielded pool loses its proofs too, with the witness of its bundle:
/// they are verified with its bundle.
#[tokio::test]
async fn should_take_out_the_proofs_of_possession() {
    let mut platform = platform();
    let addresses = Addresses::funded(&mut platform);
    let sender = sender(&mut platform, 30, dash_to_credits!(1.0));
    for transition in [
        identity_create_with_keys(31, KeyType::ML_DSA_65).await,
        identity_create_from_address(
            33,
            KeyType::ML_DSA_65,
            &addresses.signer,
            addresses.p2pkh,
            1,
        )
        .await,
        update_adding(&sender, KeyType::ML_DSA_65, 1, 1, 34).await,
    ] {
        let input = execution_input(&transition);
        let keys = added_keys(&transition);
        assert!(keys.iter().all(|key| !key.signature().is_empty()));
        let input_keys = added_keys(input.state_transition());
        let keys_without_proofs: Vec<_> = keys
            .into_iter()
            .map(|mut key| {
                key.set_signature(BinaryData::default());
                key
            })
            .collect();
        assert_eq!(input_keys, keys_without_proofs, "{}", transition.name());
        assert_eq!(
            input
                .state_transition()
                .signable_bytes()
                .expect("expected signable bytes"),
            transition
                .signable_bytes()
                .expect("expected signable bytes"),
            "{}",
            transition.name()
        );
        assert_eq!(
            input.state_transition().gating_emergency_switches(None),
            transition.gating_emergency_switches(None)
        );
    }

    let from_shielded_pool: StateTransition =
        IdentityCreateFromShieldedPoolTransition::V0(IdentityCreateFromShieldedPoolTransitionV0 {
            public_keys: vec![IdentityPublicKeyInCreation::V0(
                IdentityPublicKeyInCreationV0 {
                    id: 0,
                    key_type: KeyType::ML_DSA_65_ECDSA_P384,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::MASTER,
                    contract_bounds: None,
                    read_only: false,
                    data: BinaryData::new(vec![1; 2001]),
                    signature: BinaryData::new(vec![7; 3405]),
                },
            )],
            denomination: 5,
            actions: vec![],
            anchor: [2; 32],
            proof: vec![3],
            binding_signature: [4; 64],
            send_to_address_on_creation_failure: addresses.p2pkh,
            identity_id: Identifier::from([5; 32]),
        })
        .into();
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(executed),
    ) = execution_input(&from_shielded_pool)
        .state_transition()
        .clone()
    else {
        panic!("expected an identity create from the shielded pool");
    };
    let StateTransition::IdentityCreateFromShieldedPool(
        IdentityCreateFromShieldedPoolTransition::V0(mut expected),
    ) = from_shielded_pool
    else {
        panic!("expected an identity create from the shielded pool");
    };
    for key in expected.public_keys.iter_mut() {
        key.set_signature(BinaryData::default());
    }
    expected.proof = vec![0];
    expected.binding_signature = [0; 64];
    assert_eq!(executed, expected);
}

/// The result and the operations of the address witness check of `witnesses_to_check` at
/// `platform_version`
fn address_witness_check(
    platform: &TempPlatform<MockCoreRPCLike>,
    witnesses_to_check: AddressWitnessesToCheck,
    platform_version: &PlatformVersion,
) -> (String, Vec<ValidationOperation>) {
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("expected an execution context");
    let result = validate_address_witnesses(
        witnesses_to_check,
        &platform.drive,
        None,
        &mut execution_context,
        platform_version,
    )
    .expect("expected the check to run");
    (
        format!("{result:?}"),
        execution_context.operations_consume(),
    )
}

/// For each form of address witness, generation 2 of the address witness check reads the stored
/// key and charges the verification of the witness as generation 1 does, from execution, whether
/// the witness is verified from the transition or not verified at all; the execution input holds
/// no witness, so it cannot authorize itself.
#[tokio::test]
async fn should_charge_the_address_witnesses_from_execution_whatever_the_witness() {
    let mut platform = platform();
    let mut addresses = Addresses::funded(&mut platform);
    store_the_key(&platform, &addresses);
    for (transition, declaration) in transfers_of_each_witness_form(&mut addresses).await {
        let mut generation_1_context =
            StateTransitionExecutionContext::default_for_platform_version(&TEST_PLATFORM_V9)
                .expect("expected an execution context");
        let generation_1 = transition
            .validate_address_witnesses(
                &platform.drive,
                None,
                &mut generation_1_context,
                &TEST_PLATFORM_V9,
            )
            .expect("expected the check to run");
        assert!(generation_1.is_valid(), "{declaration:?}: {generation_1:?}");
        let generation_1 = (
            format!("{generation_1:?}"),
            generation_1_context.operations_consume(),
        );
        assert!(
            generation_1.1.iter().any(|operation| matches!(
                operation,
                ValidationOperation::SignatureVerification(_)
            )),
            "{declaration:?}"
        );

        let input = execution_input(&transition);
        let witnesses: [&dyn StateTransitionAuthorization; 2] = [&transition, &WitnessOmitted];
        for authorization in witnesses {
            assert_eq!(
                address_witness_check(
                    &platform,
                    AddressWitnessesToCheck::ExecutionInput {
                        execution_input: &input,
                        authorization,
                    },
                    &TEST_PLATFORM_V7,
                ),
                generation_1,
                "{declaration:?}"
            );
        }
        let (refused, _) = address_witness_check(
            &platform,
            AddressWitnessesToCheck::ExecutionInput {
                execution_input: &input,
                authorization: input.state_transition(),
            },
            &TEST_PLATFORM_V7,
        );
        assert!(
            refused.contains("InvalidStateTransitionSignatureError"),
            "{declaration:?}: {refused}"
        );
    }
}

/// What the tests compare of an execution event: everything it applies and charges
fn describe(event: &ExecutionEvent) -> String {
    match event {
        ExecutionEvent::PaidFromAddressInputs {
            input_current_balances,
            added_to_balance_outputs,
            fee_strategy,
            operations,
            execution_operations,
            additional_fixed_fee_cost,
            user_fee_increase,
            ..
        } => format!(
            "{input_current_balances:?} {added_to_balance_outputs:?} {fee_strategy:?} \
             {operations:?} {execution_operations:?} {additional_fixed_fee_cost:?} \
             {user_fee_increase:?}"
        ),
        ExecutionEvent::Paid {
            identity,
            removed_balance,
            added_to_balance_outputs,
            operations,
            execution_operations,
            additional_fixed_fee_cost,
            user_fee_increase,
            ..
        } => format!(
            "{identity:?} {removed_balance:?} {added_to_balance_outputs:?} {operations:?} \
             {execution_operations:?} {additional_fixed_fee_cost:?} {user_fee_increase:?}"
        ),
        ExecutionEvent::PaidFromAssetLock {
            identity,
            added_balance,
            operations,
            execution_operations,
            user_fee_increase,
            ..
        } => format!(
            "{identity:?} {added_balance:?} {operations:?} {execution_operations:?} \
             {user_fee_increase:?}"
        ),
        _ => panic!("an execution event these tests do not make"),
    }
}

/// The errors and the event of executing `input` with `authorization` at the mock, against the
/// state of `platform`
fn execute(
    platform: &TempPlatform<MockCoreRPCLike>,
    input: &ExecutionInput,
    authorization: &dyn StateTransitionAuthorization,
) -> (Vec<ConsensusError>, Option<String>) {
    let state = state_at(platform, TEST_PROTOCOL_VERSION_7);
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let result = execute_state_transition(
        &platform_ref,
        &BlockInfo::default(),
        input,
        authorization,
        None,
        &TEST_PLATFORM_V7,
    )
    .expect("expected the transition to be executed");
    (result.errors.clone(), result.data.as_ref().map(describe))
}

/// Execution of the execution input applies, charges and stores the same with the transition as
/// its authorization and with an authorization that verifies nothing, as a node that executes a
/// block without its witnesses does: for each form of address witness, among them one that asks
/// to have its key stored, which is stored either way; for the kinds that add keys with proofs
/// of possession; and for a paid failure whose witness asks to have its key stored, which stores
/// it neither way.
#[tokio::test]
async fn should_execute_alike_and_store_the_same_key_without_the_witness() {
    let mut platform = platform();
    let mut addresses = Addresses::funded(&mut platform);
    store_the_key(&platform, &addresses);
    let sender = sender(&mut platform, 40, dash_to_credits!(1.0));
    let mut transitions: Vec<StateTransition> = transfers_of_each_witness_form(&mut addresses)
        .await
        .into_iter()
        .map(|(transition, _)| transition)
        .collect();
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_to_store,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    );
    let store = transfer(&addresses.signer, addresses.p2pqkh_to_store, 1).await;
    let paid_failure = identity_create_from_address(
        41,
        KeyType::ECDSA_SECP256K1,
        &addresses.signer,
        addresses.p2pqkh_to_store,
        1,
    )
    .await;
    transitions.extend([
        identity_create_with_keys(42, KeyType::ML_DSA_65).await,
        identity_create_from_address(
            43,
            KeyType::ML_DSA_65,
            &addresses.signer,
            addresses.p2pkh,
            1,
        )
        .await,
        update_adding(&sender, KeyType::ML_DSA_65, 1, 1, 44).await,
    ]);

    for transition in transitions.iter().chain([&store, &paid_failure]) {
        let input = execution_input(transition);
        let with_witness = execute(&platform, &input, transition);
        let without_witness = execute(&platform, &input, &WitnessOmitted);
        assert!(
            with_witness.1.is_some(),
            "{}: {with_witness:?}",
            transition.name()
        );
        assert_eq!(without_witness, with_witness, "{}", transition.name());
    }

    let stored_key = format!(
        "StoreAddressPublicKey {{ address: {:?}, public_key: {:?} }}",
        addresses.p2pqkh_to_store,
        addresses
            .signer
            .p2pqkh_public_key(&addresses.p2pqkh_to_store)
    );
    let (errors, event) = execute(&platform, &execution_input(&store), &WitnessOmitted);
    assert!(errors.is_empty());
    assert!(
        event.expect("expected an event").contains(&stored_key),
        "the key is stored without the witness"
    );
    let (errors, event) = execute(&platform, &execution_input(&paid_failure), &WitnessOmitted);
    assert!(!errors.is_empty());
    assert!(!event
        .expect("expected a paid failure")
        .contains("StoreAddressPublicKey"));
}

/// The result and the operations of the advanced structure validation of `transition`, an
/// identity update of an identity at revision 0, at `platform_version`, with `authorization`
fn identity_update_structure(
    transition: &StateTransition,
    authorization: &dyn StateTransitionAuthorization,
    platform_version: &PlatformVersion,
) -> (String, Vec<ValidationOperation>) {
    let StateTransition::IdentityUpdate(update) = transition else {
        panic!("expected an identity update");
    };
    let identity = PartialIdentity {
        id: Identifier::default(),
        loaded_public_keys: BTreeMap::new(),
        balance: None,
        revision: Some(0),
        not_found_public_keys: BTreeSet::new(),
    };
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(platform_version)
            .expect("expected an execution context");
    let result = update
        .validate_advanced_structure_for_identity_update_transition(
            transition
                .signable_bytes()
                .expect("expected signable bytes"),
            &identity,
            authorization,
            &mut execution_context,
            platform_version,
        )
        .expect("expected the validation to run");
    (
        format!("{result:?}"),
        execution_context.operations_consume(),
    )
}

/// Generation 2 of the advanced structure of an identity update charges the verification of
/// each added key's proof of possession, by its key type, as generation 1 does, whether the
/// proofs are verified from the transition or not verified at all; the execution input holds no
/// proof, so it cannot authorize itself.
#[tokio::test]
async fn should_charge_the_proofs_of_possession_from_execution_whatever_the_witness() {
    let mut platform = platform();
    let sender = sender(&mut platform, 50, dash_to_credits!(1.0));
    let update = update_adding(&sender, KeyType::ML_DSA_65, 1, 1, 51).await;
    let generation_1 = identity_update_structure(&update, &update, &TEST_PLATFORM_V9);
    assert_eq!(
        generation_1.1,
        vec![ValidationOperation::SignatureVerification(
            SignatureVerificationOperation::for_proof_of_possession(KeyType::ML_DSA_65)
        )]
    );
    let input = execution_input(&update);
    let witnesses: [&dyn StateTransitionAuthorization; 2] = [&update, &WitnessOmitted];
    for authorization in witnesses {
        assert_eq!(
            identity_update_structure(input.state_transition(), authorization, &TEST_PLATFORM_V7),
            generation_1
        );
    }
    let (refused, _) = identity_update_structure(
        input.state_transition(),
        input.state_transition(),
        &TEST_PLATFORM_V7,
    );
    assert!(refused.contains("BasicMLDSAError"), "{refused}");
}

fn refused_witness_message(result: &str) -> bool {
    result.contains("InvalidStateTransitionSignatureError")
}

/// Address witnesses authorize the transition execution reads, as declared, and nothing else: a
/// witness of another transition is refused; so are the witnesses of the same transition that
/// differ from its declarations, one that does not ask to have the key stored where the
/// declaration stores it and the reverse, and a P2SH witness signed by another pair of keys than
/// the declaration charges for.
#[tokio::test]
async fn should_refuse_address_witnesses_that_do_not_authorize_the_transition_as_declared() {
    let mut platform = platform();
    let mut addresses = Addresses::funded(&mut platform);
    let signer = &addresses.signer;
    let [p2sh, _, _, _] = addresses.p2sh;
    let check = |input: &ExecutionInput, authorization: &dyn StateTransitionAuthorization| {
        address_witness_check(
            &platform,
            AddressWitnessesToCheck::ExecutionInput {
                execution_input: input,
                authorization,
            },
            &TEST_PLATFORM_V7,
        )
        .0
    };

    let first = transfer(signer, addresses.p2pkh, 1).await;
    let second = transfer(signer, addresses.p2pkh, 2).await;
    assert!(check(&execution_input(&first), &first).contains("errors: []"));
    assert!(refused_witness_message(&check(
        &execution_input(&first),
        &second
    )));

    let signed_by_first_pair =
        with_p2sh_signers(transfer(signer, p2sh, 1).await, signer, &p2sh, &[0, 1]);
    let signed_by_last_pair =
        with_p2sh_signers(transfer(signer, p2sh, 1).await, signer, &p2sh, &[1, 2]);
    for (input, authorization) in [
        (&signed_by_first_pair, &signed_by_last_pair),
        (&signed_by_last_pair, &signed_by_first_pair),
    ] {
        assert!(check(&execution_input(authorization), authorization).contains("errors: []"));
        let refused = check(&execution_input(input), authorization);
        assert!(
            refused.contains("the address witnesses do not match their declarations"),
            "{refused}"
        );
    }

    let storing = transfer(signer, addresses.p2pqkh_to_store, 1).await;
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_to_store,
        P2pqkhWitnessForm::CarriesPublicKey,
    );
    let not_storing = transfer(&addresses.signer, addresses.p2pqkh_to_store, 1).await;
    assert_eq!(
        storing.signable_bytes().expect("expected signable bytes"),
        not_storing
            .signable_bytes()
            .expect("expected signable bytes")
    );
    for (input, authorization) in [(&storing, &not_storing), (&not_storing, &storing)] {
        assert!(check(&execution_input(authorization), authorization).contains("errors: []"));
        let refused = check(&execution_input(input), authorization);
        assert!(
            refused.contains("the address witnesses do not match their declarations"),
            "{refused}"
        );
    }
}

/// Proofs of possession authorize adding the keys of the transition execution reads and nothing
/// else: the proofs of another update are refused, and so are those of a transition of a kind
/// that adds no key, which has none.
#[tokio::test]
async fn should_refuse_proofs_of_possession_of_another_transition() {
    let mut platform = platform();
    let addresses = Addresses::funded(&mut platform);
    let sender = sender(&mut platform, 60, dash_to_credits!(1.0));
    let update = update_adding(&sender, KeyType::ML_DSA_65, 1, 1, 61).await;
    let other_update = update_adding(&sender, KeyType::ML_DSA_65, 1, 1, 62).await;
    let other_kind = transfer(&addresses.signer, addresses.p2pkh, 1).await;
    let input = execution_input(&update);
    assert!(
        identity_update_structure(input.state_transition(), &update, &TEST_PLATFORM_V7)
            .0
            .contains("errors: []")
    );
    for authorization in [&other_update, &other_kind] {
        let (refused, _) =
            identity_update_structure(input.state_transition(), authorization, &TEST_PLATFORM_V7);
        assert!(refused.contains("BasicMLDSAError"), "{refused}");
    }
}

/// A shield spends from addresses, and its address witnesses are authorization's as those of the
/// other kinds are: its execution input holds their declarations and its bundle without the
/// witness the address witnesses sign, and generation 2 of the address witness check charges
/// them as generation 1 does, with the witness or without it, over signable bytes of the length
/// they have with the bundle witness.
#[tokio::test]
async fn should_take_out_and_charge_the_address_witnesses_of_a_shield_and_its_bundle_witness() {
    let mut platform = platform();
    let addresses = Addresses::funded(&mut platform);
    let signer = &addresses.signer;
    let p2sh = addresses.p2sh[1];
    let mut inputs = BTreeMap::new();
    inputs.insert(addresses.p2pqkh_to_store, (1, dash_to_credits!(0.1)));
    inputs.insert(p2sh, (1, dash_to_credits!(0.1)));
    let unsigned: StateTransition = ShieldTransition::V0(ShieldTransitionV0 {
        inputs: inputs.clone(),
        actions: vec![create_dummy_serialized_action()],
        amount: dash_to_credits!(0.2),
        anchor: [2; 32],
        proof: vec![3; 10],
        binding_signature: [4; 64],
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        user_fee_increase: 0,
        input_witnesses: vec![],
    })
    .into();
    let signable_bytes = unsigned.signable_bytes().expect("expected signable bytes");
    let mut witnesses = vec![];
    for address in inputs.keys() {
        witnesses.push(
            signer
                .sign_create_witness(address, &signable_bytes)
                .await
                .expect("expected a witness"),
        );
    }
    let shield = with_p2sh_signers(with_witnesses(unsigned, witnesses), signer, &p2sh, &[1, 2]);

    let input = execution_input(&shield);
    let StateTransition::Shield(ShieldTransition::V0(original)) = &shield else {
        panic!("expected a shield");
    };
    let StateTransition::Shield(ShieldTransition::V0(executed)) = input.state_transition() else {
        panic!("expected a shield");
    };
    let actions_without_signatures: Vec<_> = original
        .actions
        .iter()
        .map(|action| SerializedAction {
            spend_auth_sig: [0; 64],
            ..action.clone()
        })
        .collect();
    assert!(original
        .actions
        .iter()
        .all(|action| action.spend_auth_sig != [0; 64]));
    assert_eq!(
        (
            &executed.actions,
            executed.amount,
            executed.anchor,
            &executed.proof,
            executed.binding_signature
        ),
        (
            &actions_without_signatures,
            original.amount,
            original.anchor,
            &vec![0; original.proof.len()],
            [0; 64]
        )
    );
    assert_eq!(
        input
            .state_transition()
            .signable_bytes()
            .expect("expected signable bytes")
            .len(),
        shield
            .signable_bytes()
            .expect("expected signable bytes")
            .len()
    );
    assert_eq!(
        input.state_transition().address_witnesses(),
        input
            .address_input_declarations()
            .iter()
            .map(AddressInputDeclaration::witness_without_signatures)
            .collect::<Vec<_>>()
    );
    for witness in input.state_transition().address_witnesses() {
        assert_holds_no_witness_bytes(witness);
    }
    assert!(input
        .address_input_declarations()
        .contains(&AddressInputDeclaration::P2sh { checks: 3 }));

    let mut generation_1_context =
        StateTransitionExecutionContext::default_for_platform_version(&TEST_PLATFORM_V9)
            .expect("expected an execution context");
    let generation_1 = shield
        .validate_address_witnesses(
            &platform.drive,
            None,
            &mut generation_1_context,
            &TEST_PLATFORM_V9,
        )
        .expect("expected the check to run");
    assert!(generation_1.is_valid(), "{generation_1:?}");
    let generation_1 = (
        format!("{generation_1:?}"),
        generation_1_context.operations_consume(),
    );
    let witnesses: [&dyn StateTransitionAuthorization; 2] = [&shield, &WitnessOmitted];
    for authorization in witnesses {
        assert_eq!(
            address_witness_check(
                &platform,
                AddressWitnessesToCheck::ExecutionInput {
                    execution_input: &input,
                    authorization,
                },
                &TEST_PLATFORM_V7,
            ),
            generation_1
        );
    }
}
