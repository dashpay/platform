//! Post-quantum platform addresses (protocol version 16): spends from a `P2pqkh` address with
//! a witness that carries its public key, the public key stored on request, and the witness
//! that leaves it out.

use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    check_tx_errors, process_transition_and_commit, setup_address_with_balance, setup_platform,
    setup_platform_at_protocol_version, TestAddressSigner,
};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressPublicKey, AddressWitness, P2pqkhWitnessForm,
    PlatformAddress,
};
use dpp::consensus::signature::SignatureError;
use dpp::consensus::ConsensusError;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::StateTransition;
use dpp::util::ml_dsa_65;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

/// One Dash, in credits.
const STARTING_BALANCE: Credits = 100_000_000_000;
/// A hundredth of a Dash, in credits.
const AMOUNT: Credits = 1_000_000_000;

/// A transfer of [`AMOUNT`] from each of `inputs` to `output`, the fee taken from the first
/// input.
async fn transfer(
    signer: &TestAddressSigner,
    inputs: &[(PlatformAddress, AddressNonce)],
    output: PlatformAddress,
) -> StateTransition {
    let inputs: BTreeMap<_, _> = inputs
        .iter()
        .map(|(address, nonce)| (*address, (*nonce, AMOUNT)))
        .collect();
    let total = AMOUNT * inputs.len() as u64;
    AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        [(output, total)].into(),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .expect("should create signed transition")
}

fn first_witness_mut(transition: &mut StateTransition) -> &mut AddressWitness {
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(v0)) = transition
    else {
        panic!("expected an address funds transfer");
    };
    &mut v0.input_witnesses[0]
}

/// Runs `transition` in a block of its own and commits it.
fn process(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: StateTransition,
) -> StateTransitionExecutionResult {
    process_transition_and_commit(platform, transition, PlatformVersion::latest())
        .into_execution_results()
        .remove(0)
}

/// Runs `transition`, which check tx must admit and a block must apply, and returns its fee.
fn apply(platform: &TempPlatform<MockCoreRPCLike>, transition: StateTransition) -> FeeResult {
    assert_eq!(check_tx_errors(platform, &transition), vec![]);
    match process(platform, transition) {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => fee_result,
        other => panic!("expected the transfer to be applied, got {other:?}"),
    }
}

/// Runs `transition`, which check tx and a block must both refuse without a fee as a witness
/// that does not verify, and returns the message of the refusal.
fn refused_as_an_invalid_witness(
    platform: &TempPlatform<MockCoreRPCLike>,
    transition: StateTransition,
) -> String {
    assert_matches!(
        check_tx_errors(platform, &transition).as_slice(),
        [ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(_)
        )]
    );
    match process(platform, transition) {
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::SignatureError(
            SignatureError::InvalidStateTransitionSignatureError(error),
        )) => error.message().clone(),
        other => panic!("expected an unpaid signature error, got {other:?}"),
    }
}

fn balance_and_nonce(
    platform: &TempPlatform<MockCoreRPCLike>,
    address: &PlatformAddress,
) -> Option<(AddressNonce, Credits)> {
    platform
        .drive
        .fetch_balance_and_nonce(address, None, PlatformVersion::latest())
        .expect("expected to read the address")
}

fn stored_public_key(
    platform: &TempPlatform<MockCoreRPCLike>,
    address: &PlatformAddress,
) -> Option<AddressPublicKey> {
    platform
        .drive
        .fetch_address_public_keys([address], None, PlatformVersion::latest())
        .expect("expected to read the stored public keys")
        .remove(address)
}

/// What storing an ML-DSA-65 public key costs at the least: the byte of its key type and its
/// 1,952 bytes, at the price of a stored byte.
fn storage_fee_of_an_ml_dsa_65_key() -> Credits {
    (1 + ml_dsa_65::PUBLIC_KEY_SIZE as u64)
        * PlatformVersion::latest()
            .fee_version
            .storage
            .storage_disk_usage_credit_per_byte
}

#[tokio::test]
async fn should_spend_from_a_p2pqkh_address_with_a_witness_that_carries_its_public_key() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    let transition = transfer(&signer, &[(input, 1)], output).await;
    let fee = apply(&platform, transition);

    assert_eq!(balance_and_nonce(&platform, &output), Some((0, AMOUNT)));
    assert_eq!(
        balance_and_nonce(&platform, &input),
        Some((1, STARTING_BALANCE - AMOUNT - fee.total_base_fee()))
    );
    // The witness did not ask, so nothing is stored and no key's storage is charged.
    assert_eq!(stored_public_key(&platform, &input), None);
    assert!(fee.storage_fee < storage_fee_of_an_ml_dsa_65_key());
    // One ML-DSA-65 verification and the hashing of the key to the address, at the least.
    let fees = &platform_version.fee_version;
    assert!(
        fee.processing_fee
            >= fees.signature.verify_signature_ml_dsa_65
                + fees.hashing.single_sha256_base
                + 31 * fees.hashing.sha256_per_block,
        "{}",
        fee.processing_fee
    );
}

#[tokio::test]
async fn should_store_the_public_key_once_and_then_take_witnesses_that_leave_it_out() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    // The first spend carries the key and asks for it to be stored: the spender pays its
    // storage.
    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    let storing = apply(&platform, transfer(&signer, &[(input, 1)], output).await);
    assert_eq!(
        stored_public_key(&platform, &input),
        Some(signer.p2pqkh_public_key(&input))
    );
    assert!(
        storing.storage_fee >= storage_fee_of_an_ml_dsa_65_key(),
        "{}",
        storing.storage_fee
    );

    // From then on a witness leaves the key out.
    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::UsesStoredPublicKey);
    let stored = transfer(&signer, &[(input, 2)], output).await;
    let stored_size = stored
        .serialize_to_bytes()
        .expect("expected to serialize")
        .len();
    let with_stored_key = apply(&platform, stored);
    assert!(with_stored_key.storage_fee < storage_fee_of_an_ml_dsa_65_key());

    // A witness that carries the key stays valid. It differs from the one that leaves it out
    // by the key it carries on the wire, and in its fee by the hashing of that key in place of
    // the read of the stored one.
    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::CarriesPublicKey);
    let carrying = transfer(&signer, &[(input, 3)], output).await;
    let carrying_size = carrying
        .serialize_to_bytes()
        .expect("expected to serialize")
        .len();
    let with_carried_key = apply(&platform, carrying);
    // The key behind its three byte length, and the flag.
    assert_eq!(
        carrying_size - stored_size,
        ml_dsa_65::PUBLIC_KEY_SIZE + 3 + 1
    );
    let fees = &platform_version.fee_version;
    assert_eq!(
        with_carried_key.processing_fee - with_stored_key.processing_fee,
        fees.hashing.single_sha256_base + 31 * fees.hashing.sha256_per_block
            - fees.processing.fetch_address_public_key_processing_cost
    );

    // Asking again for a stored key writes nothing and charges no key's storage.
    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    let asking_again = apply(&platform, transfer(&signer, &[(input, 4)], output).await);
    assert!(asking_again.storage_fee < storage_fee_of_an_ml_dsa_65_key());
    assert_eq!(
        stored_public_key(&platform, &input),
        Some(signer.p2pqkh_public_key(&input))
    );

    assert_eq!(balance_and_nonce(&platform, &output), Some((0, 4 * AMOUNT)));
    assert_eq!(
        balance_and_nonce(&platform, &input).map(|(nonce, _)| nonce),
        Some(4)
    );
}

/// A stored key outlives the credits of its address: an address spent to nothing keeps its
/// key, and spends without it again once it is funded.
#[tokio::test]
async fn should_keep_the_stored_public_key_of_an_address_that_holds_nothing() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let funder = signer.add_p2pkh([2; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, funder, 0, STARTING_BALANCE);

    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    apply(&platform, transfer(&signer, &[(input, 1)], output).await);

    // Emptied by hand, as a spend of everything it holds leaves it.
    setup_address_with_balance(&mut platform, input, 1, 0);
    assert_eq!(balance_and_nonce(&platform, &input), Some((1, 0)));
    assert_eq!(
        stored_public_key(&platform, &input),
        Some(signer.p2pqkh_public_key(&input))
    );

    apply(&platform, transfer(&signer, &[(funder, 1)], input).await);
    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::UsesStoredPublicKey);
    setup_address_with_balance(&mut platform, input, 1, STARTING_BALANCE);
    apply(&platform, transfer(&signer, &[(input, 2)], output).await);
}

/// The storage of the key is part of the fee, and an address that cannot pay it is refused
/// before anything is written, without a fee, as any spend that cannot pay its fee is. The
/// same address still spends with a witness that does not ask for the key to be stored.
#[tokio::test]
async fn should_refuse_a_spend_that_cannot_pay_for_storing_its_key() {
    // What a spend costs with the key stored and without, each measured on a platform of
    // its own.
    let mut fees = Vec::new();
    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    ] {
        let mut platform = setup_platform();
        let mut signer = TestAddressSigner::new();
        let input = signer.add_p2pqkh([1; 32]);
        setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);
        signer.set_p2pqkh_witness_form(&input, form);
        let transition = transfer(&signer, &[(input, 1)], PlatformAddress::P2pqkh([9; 32])).await;
        fees.push(apply(&platform, transition).total_base_fee());
    }
    let (without_storing, with_storing) = (fees[0], fees[1]);
    assert!(with_storing - without_storing >= storage_fee_of_an_ml_dsa_65_key());

    // An address that holds enough for the first and not for the second.
    let balance = AMOUNT + (without_storing + with_storing) / 2;
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, balance);

    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    let storing = transfer(&signer, &[(input, 1)], output).await;
    assert!(!check_tx_errors(&platform, &storing).is_empty());
    let result = process(&platform, storing);
    assert_matches!(
        result,
        StateTransitionExecutionResult::UnpaidConsensusError(ConsensusError::StateError(_)),
        "{result:?}"
    );
    assert_eq!(balance_and_nonce(&platform, &input), Some((0, balance)));
    assert_eq!(stored_public_key(&platform, &input), None);

    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::CarriesPublicKey);
    apply(&platform, transfer(&signer, &[(input, 1)], output).await);
    assert_eq!(stored_public_key(&platform, &input), None);
}

#[tokio::test]
async fn should_refuse_a_witness_that_leaves_the_public_key_out_when_none_is_stored() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::UsesStoredPublicKey);
    let message =
        refused_as_an_invalid_witness(&platform, transfer(&signer, &[(input, 1)], output).await);
    assert!(message.contains("none is stored"), "{message}");

    // Nothing was charged and nothing moved.
    assert_eq!(
        balance_and_nonce(&platform, &input),
        Some((0, STARTING_BALANCE))
    );
    assert_eq!(balance_and_nonce(&platform, &output), None);
}

/// The key stored for an address is the only one a witness without a key verifies with: not
/// the stored key of another address, and not under another key type than the stored key's.
#[tokio::test]
async fn should_verify_a_witness_without_a_public_key_with_the_key_of_its_own_address() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let other = signer.add_p2pqkh([2; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, other, 0, STARTING_BALANCE);

    // Only `other` has a stored key.
    signer.set_p2pqkh_witness_form(&other, P2pqkhWitnessForm::CarriesPublicKeyToStore);
    apply(&platform, transfer(&signer, &[(other, 1)], output).await);

    signer.set_p2pqkh_witness_form(&input, P2pqkhWitnessForm::UsesStoredPublicKey);
    let message =
        refused_as_an_invalid_witness(&platform, transfer(&signer, &[(input, 1)], output).await);
    assert!(message.contains("none is stored"), "{message}");

    // A witness of `other` that names another key type than its stored key's.
    signer.set_p2pqkh_witness_form(&other, P2pqkhWitnessForm::UsesStoredPublicKey);
    let mut renamed = transfer(&signer, &[(other, 2)], output).await;
    *first_witness_mut(&mut renamed) = AddressWitness::P2pqkhStoredKey {
        key_type: KeyType::SLH_DSA_SHA2_128S,
        signature: BinaryData::new(vec![7; 7856]),
    };
    let message = refused_as_an_invalid_witness(&platform, renamed);
    assert!(message.contains("names a"), "{message}");

    // And the one it signed is taken.
    apply(&platform, transfer(&signer, &[(other, 2)], output).await);
}

/// The witnesses of a transition are not part of what it signs, so whoever relays one can
/// rewrite them. A witness whose request to store the key was added or removed does not
/// verify, so nobody can make a spender pay for storage they did not ask for.
#[tokio::test]
async fn should_refuse_a_spend_whose_request_to_store_the_key_was_changed() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    for form in [
        P2pqkhWitnessForm::CarriesPublicKey,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    ] {
        signer.set_p2pqkh_witness_form(&input, form);
        let mut transition = transfer(&signer, &[(input, 1)], output).await;
        let AddressWitness::P2pqkh {
            store_public_key, ..
        } = first_witness_mut(&mut transition)
        else {
            panic!("expected a witness that carries the public key");
        };
        *store_public_key = !*store_public_key;
        let message = refused_as_an_invalid_witness(&platform, transition);
        assert!(message.contains("verification failed"), "{message}");
    }
    assert_eq!(stored_public_key(&platform, &input), None);
    assert_eq!(
        balance_and_nonce(&platform, &input),
        Some((0, STARTING_BALANCE))
    );
}

#[tokio::test]
async fn should_refuse_a_witness_of_another_key_than_the_address_is_the_hash_of() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh([1; 32]);
    let other = signer.add_p2pqkh([2; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, other, 0, STARTING_BALANCE);

    // A valid witness of `other`, handed in for `input`.
    let from_other = transfer(&signer, &[(other, 1)], output).await;
    let mut transition = transfer(&signer, &[(input, 1)], output).await;
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(v0)) = from_other
    else {
        panic!("expected an address funds transfer");
    };
    *first_witness_mut(&mut transition) = v0.input_witnesses[0].clone();
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(
        message.contains("does not hash to the address"),
        "{message}"
    );

    // A witness of an earlier address type.
    let mut transition = transfer(&signer, &[(input, 1)], output).await;
    *first_witness_mut(&mut transition) = AddressWitness::P2pkh {
        signature: BinaryData::new(vec![0; 65]),
    };
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(message.contains("requires P2pqkh witness"), "{message}");
}

#[tokio::test]
async fn should_pay_a_p2pqkh_address_from_a_p2pkh_address_and_spend_it_on() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let p2pkh = signer.add_p2pkh([1; 32]);
    let p2pqkh = signer.add_p2pqkh([2; 32]);
    setup_address_with_balance(&mut platform, p2pkh, 0, STARTING_BALANCE);

    // Paying to the new address type needs no key of it.
    let paid = STARTING_BALANCE / 2;
    let funding = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(p2pkh, (1, paid))].into(),
        [(p2pqkh, paid)].into(),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .expect("should create signed transition");
    apply(&platform, funding);
    assert_eq!(balance_and_nonce(&platform, &p2pqkh), Some((0, paid)));

    // And on, the two address types side by side as inputs of one transfer. The P2PKH
    // address stays spendable, though it may no longer be paid to.
    let onward = PlatformAddress::P2pqkh([9; 32]);
    apply(
        &platform,
        transfer(&signer, &[(p2pkh, 2), (p2pqkh, 1)], onward).await,
    );
    assert_eq!(balance_and_nonce(&platform, &onward), Some((0, 2 * AMOUNT)));
    assert_eq!(
        balance_and_nonce(&platform, &p2pqkh),
        Some((1, paid - AMOUNT))
    );
}

#[tokio::test]
async fn should_spend_from_a_p2pqkh_address_of_an_slh_dsa_key() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqkh_of_key_type(KeyType::SLH_DSA_SHA2_128S, [1; 32]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    let fee = apply(&platform, transfer(&signer, &[(input, 1)], output).await);
    let fees = &platform_version.fee_version;
    // One SLH-DSA verification and one block of hashing for its 32 byte key.
    assert!(
        fee.processing_fee
            >= fees.signature.verify_signature_slh_dsa_sha2_128s
                + fees.hashing.single_sha256_base
                + fees.hashing.sha256_per_block
    );
    assert_eq!(balance_and_nonce(&platform, &output), Some((0, AMOUNT)));
}

/// As many `P2pqkh` inputs as the state transition size limit of the network holds, each
/// with a witness that carries its ML-DSA-65 key. The limit is read from the version tables.
#[tokio::test]
async fn should_spend_from_as_many_p2pqkh_addresses_as_the_size_limit_holds() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let max_size = platform_version.system_limits.max_state_transition_size as usize;
    let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    // An input is its address, nonce and credits, and a witness of 5,270 bytes.
    let input_count = (max_size / 5400).min(max_inputs);
    assert!(input_count >= 1, "the size limit holds no P2PQKH input");

    let inputs: Vec<(PlatformAddress, AddressNonce)> = (1..=input_count as u8)
        .map(|seed| {
            let address = signer.add_p2pqkh([seed; 32]);
            setup_address_with_balance(&mut platform, address, 0, STARTING_BALANCE);
            (address, 1)
        })
        .collect();
    let output = PlatformAddress::P2pqkh([200; 32]);
    let transition = transfer(&signer, &inputs, output).await;
    let size = transition
        .serialize_to_bytes()
        .expect("expected to serialize")
        .len();
    assert!(size <= max_size, "{size} > {max_size}");

    apply(&platform, transition);
    assert_eq!(
        balance_and_nonce(&platform, &output),
        Some((0, AMOUNT * input_count as u64))
    );
}

/// Before protocol version 16 a transition that names a `P2pqkh` address is refused as bytes
/// that do not decode, without a fee, whether it spends from one or only pays to one.
#[tokio::test]
async fn should_refuse_a_p2pqkh_address_before_protocol_version_16() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let mut platform = setup_platform_at_protocol_version(15);
    let mut signer = TestAddressSigner::new();
    let p2pkh = signer.add_p2pkh([1; 32]);
    let p2pqkh = signer.add_p2pqkh([2; 32]);
    setup_address_with_balance(&mut platform, p2pkh, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, p2pqkh, 0, STARTING_BALANCE);

    for transition in [
        transfer(&signer, &[(p2pqkh, 1)], PlatformAddress::P2pkh([9; 20])).await,
        transfer(&signer, &[(p2pkh, 1)], PlatformAddress::P2pqkh([9; 32])).await,
    ] {
        assert!(!check_tx_errors(&platform, &transition).is_empty());
        let result = process_transition_and_commit(&platform, transition, platform_version)
            .into_execution_results()
            .remove(0);
        assert_matches!(
            result,
            StateTransitionExecutionResult::UnpaidConsensusError(_),
            "{result:?}"
        );
    }
    assert_eq!(
        balance_and_nonce(&platform, &p2pkh),
        Some((0, STARTING_BALANCE))
    );
    assert_eq!(
        balance_and_nonce(&platform, &p2pqkh),
        Some((0, STARTING_BALANCE))
    );
    // A transfer between the earlier address types is taken as before.
    let transition = transfer(&signer, &[(p2pkh, 1)], PlatformAddress::P2pkh([9; 20])).await;
    assert_eq!(check_tx_errors(&platform, &transition), vec![]);
}
