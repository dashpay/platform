//! Post-quantum platform addresses (protocol version 16): spends from a `P2pqsh` address, the
//! hash of a threshold and a set of keys.

use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    check_tx_errors, process_transition_and_commit, setup_address_with_balance, setup_platform,
    setup_platform_at_protocol_version, TestAddressSigner,
};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressKeySet, AddressWitness, P2pqshKeyWitness, PlatformAddress,
};
use dpp::consensus::signature::SignatureError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::hashes::{sha256, Hash};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::KeyType;
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::prelude::AddressNonce;
use dpp::serialization::{PlatformSerializable, Signable};
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::StateTransition;
use platform_version::version::PlatformVersion;
use std::collections::BTreeMap;

const ML_DSA: KeyType = KeyType::ML_DSA_65;
const SLH_DSA: KeyType = KeyType::SLH_DSA_SHA2_128S;
const COMPOSITE: KeyType = KeyType::ML_DSA_65_ECDSA_P384;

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

/// A transfer of [`AMOUNT`] from `input` to `output`, the fee taken from the input, with the
/// witness `witness` makes of its signable bytes.
fn transfer_with_witness(
    input: PlatformAddress,
    output: PlatformAddress,
    witness: impl FnOnce(&[u8]) -> AddressWitness,
) -> StateTransition {
    let mut transition = AddressFundsTransferTransitionV0 {
        inputs: [(input, (1, AMOUNT))].into(),
        outputs: [(output, AMOUNT)].into(),
        fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        user_fee_increase: 0,
        input_witnesses: vec![],
    };
    let signable_bytes = StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(
        transition.clone(),
    ))
    .signable_bytes()
    .expect("expected signable bytes");
    transition.input_witnesses = vec![witness(&signable_bytes)];
    StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(transition))
}

/// The hash of the address of the set of `threshold` and `keys`, each a key type and a key
/// hash, hashed by hand as a BIP-340 tagged hash under `DASH_PLATFORM_P2PQSH`:
/// `AddressKeySet::new` does not build a set that breaks its rules.
fn set_hash_by_hand(threshold: u8, keys: &[(KeyType, [u8; 32])]) -> [u8; 32] {
    let tag_hash = sha256::Hash::hash(b"DASH_PLATFORM_P2PQSH").to_byte_array();
    let mut preimage = [tag_hash, tag_hash].concat();
    preimage.extend_from_slice(&[threshold, keys.len() as u8]);
    for (key_type, key_hash) in keys {
        preimage.push(*key_type as u8);
        preimage.extend_from_slice(key_hash);
    }
    sha256::Hash::hash(&preimage).to_byte_array()
}

/// The witness of `address`, an input of `transition`.
fn witness_mut<'a>(
    transition: &'a mut StateTransition,
    address: &PlatformAddress,
) -> &'a mut AddressWitness {
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(v0)) = transition
    else {
        panic!("expected an address funds transfer");
    };
    let index = v0
        .inputs
        .keys()
        .position(|input| input == address)
        .expect("expected the address to be an input");
    &mut v0.input_witnesses[index]
}

/// The signature of the first key of a `P2pqsh` witness, which signs.
fn first_key_signature_mut(witness: &mut AddressWitness) -> &mut BinaryData {
    let AddressWitness::P2pqsh { keys, .. } = witness else {
        panic!("expected a P2pqsh witness");
    };
    let P2pqshKeyWitness::Signature { signature, .. } = &mut keys[0] else {
        panic!("expected the first key to sign");
    };
    signature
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

#[tokio::test]
async fn should_spend_from_a_two_of_three_p2pqsh_address_with_any_two_of_its_keys() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqsh(
        2,
        &[(ML_DSA, [1; 32]), (ML_DSA, [2; 32]), (ML_DSA, [3; 32])],
    );
    let output = PlatformAddress::P2pqsh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    let mut fees = Vec::new();
    for (nonce, signers) in [(1, [0, 1]), (2, [0, 2]), (3, [1, 2])] {
        signer.set_p2pqsh_signers(&input, &signers);
        fees.push(apply(
            &platform,
            transfer(&signer, &[(input, nonce)], output).await,
        ));
    }
    assert_eq!(balance_and_nonce(&platform, &output), Some((0, 3 * AMOUNT)));
    assert_eq!(
        balance_and_nonce(&platform, &input).map(|(nonce, _)| nonce),
        Some(3)
    );
    // Two ML-DSA-65 verifications, the two revealed keys hashed (31 blocks each) and the set
    // (2 blocks), at the least. Which two keys sign does not change what is charged.
    let fee_version = &platform_version.fee_version;
    assert!(
        fees[1].processing_fee
            >= 2 * fee_version.signature.verify_signature_ml_dsa_65
                + fee_version.hashing.single_sha256_base
                + 64 * fee_version.hashing.sha256_per_block
    );
    assert_eq!(fees[1].processing_fee, fees[2].processing_fee);
}

/// A set holds an ML_DSA_65_ECDSA_P384 key beside keys of the other schemes. Two of three, an
/// ML-DSA-65 key, a composite key and an SLH-DSA key: whichever two sign, the spend is taken,
/// and each signature is charged at the fee of its own key type.
#[tokio::test]
async fn should_spend_from_a_p2pqsh_address_whose_set_holds_a_composite_key() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqsh(
        2,
        &[(ML_DSA, [1; 32]), (COMPOSITE, [2; 32]), (SLH_DSA, [3; 32])],
    );
    let output = PlatformAddress::P2pqsh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    // The first spend pays to an address that holds nothing yet, so it is not compared.
    let mut fees = Vec::new();
    for (nonce, signers) in [(1, [1, 2]), (2, [0, 1]), (3, [0, 2]), (4, [1, 2])] {
        signer.set_p2pqsh_signers(&input, &signers);
        fees.push(apply(
            &platform,
            transfer(&signer, &[(input, nonce)], output).await,
        ));
    }
    assert_eq!(balance_and_nonce(&platform, &output), Some((0, 4 * AMOUNT)));

    // The ML-DSA-65 key signs the second and third spends, with the composite key and then
    // with the SLH-DSA key: they differ by those two verification fees and by the blocks of
    // the two revealed keys, 32 for the composite key and 1 for the SLH-DSA key.
    let fee_version = &platform_version.fee_version;
    assert_eq!(
        fees[1].processing_fee - fees[2].processing_fee,
        fee_version.signature.verify_signature_ml_dsa_65_ecdsa_p384
            - fee_version.signature.verify_signature_slh_dsa_sha2_128s
            + 31 * fee_version.hashing.sha256_per_block
    );

    // A signature the composite key made for its own P2PQKH address is not one for the set.
    signer.set_p2pqsh_signers(&input, &[1, 2]);
    let composite_address = signer.add_p2pqkh_of_key_type(COMPOSITE, [2; 32]);
    let mut replayed = transfer(&signer, &[(input, 5)], output).await;
    let signable_bytes = replayed.signable_bytes().expect("expected signable bytes");
    let AddressWitness::P2pqkh {
        signature: for_its_address,
        ..
    } = Signer::sign_create_witness(&signer, &composite_address, &signable_bytes)
        .await
        .expect("expected a witness")
    else {
        panic!("expected a witness that carries the public key");
    };
    let AddressWitness::P2pqsh { keys, .. } = witness_mut(&mut replayed, &input) else {
        panic!("expected a P2pqsh witness");
    };
    let P2pqshKeyWitness::Signature { signature, .. } = &mut keys[1] else {
        panic!("expected the composite key to sign");
    };
    *signature = for_its_address;
    let message = refused_as_an_invalid_witness(&platform, replayed);
    assert!(message.contains("verification failed"), "{message}");
}

/// A set holding an `ECDSA_SECP256K1` key is refused, though it hashes to the address it
/// spends from and the signature of its other key is valid: a set holds post-quantum keys
/// only.
#[tokio::test]
async fn should_refuse_a_p2pqsh_witness_of_a_set_holding_an_ecdsa_secp256k1_key() {
    let mut platform = setup_platform();
    let ml_dsa_seed = [2; 32];
    let ml_dsa_public_key = AddressKeySet::public_key_from_private_key(ML_DSA, &ml_dsa_seed)
        .expect("expected a public key");
    let ml_dsa_key_hash =
        AddressKeySet::key_hash(ML_DSA, &ml_dsa_public_key).expect("expected a key hash");
    let ecdsa_key_hash = [1; 32];
    let address_hash = set_hash_by_hand(
        1,
        &[
            (KeyType::ECDSA_SECP256K1, ecdsa_key_hash),
            (ML_DSA, ml_dsa_key_hash),
        ],
    );
    let input = PlatformAddress::P2pqsh(address_hash);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    let transition =
        transfer_with_witness(input, output, |signable_bytes| AddressWitness::P2pqsh {
            threshold: 1,
            keys: vec![
                P2pqshKeyWitness::Hash {
                    key_type: KeyType::ECDSA_SECP256K1,
                    key_hash: Bytes32::new(ecdsa_key_hash),
                },
                P2pqshKeyWitness::Signature {
                    key_type: ML_DSA,
                    public_key: ml_dsa_public_key.into(),
                    signature: AddressKeySet::sign(
                        ML_DSA,
                        &ml_dsa_seed,
                        &address_hash,
                        signable_bytes,
                    )
                    .expect("expected to sign")
                    .into(),
                },
            ],
        });
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(message.contains("does not take a key of type"), "{message}");

    // Nothing was charged and nothing moved.
    assert_eq!(
        balance_and_nonce(&platform, &input),
        Some((0, STARTING_BALANCE))
    );
    assert_eq!(balance_and_nonce(&platform, &output), None);
}

/// A set holding one key twice is refused, though it hashes to the address it spends from
/// and both of its signatures are valid: one key would meet a threshold of two.
#[tokio::test]
async fn should_refuse_a_p2pqsh_witness_of_a_set_holding_a_key_twice() {
    let mut platform = setup_platform();
    let seed = [2; 32];
    let public_key =
        AddressKeySet::public_key_from_private_key(ML_DSA, &seed).expect("expected a public key");
    let key_hash = AddressKeySet::key_hash(ML_DSA, &public_key).expect("expected a key hash");
    let address_hash = set_hash_by_hand(2, &[(ML_DSA, key_hash), (ML_DSA, key_hash)]);
    let input = PlatformAddress::P2pqsh(address_hash);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    let transition = transfer_with_witness(input, output, |signable_bytes| {
        let signing = P2pqshKeyWitness::Signature {
            key_type: ML_DSA,
            public_key: public_key.clone().into(),
            signature: AddressKeySet::sign(ML_DSA, &seed, &address_hash, signable_bytes)
                .expect("expected to sign")
                .into(),
        };
        AddressWitness::P2pqsh {
            threshold: 2,
            keys: vec![signing.clone(), signing],
        }
    });
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(message.contains("more than once"), "{message}");

    // Nothing was charged and nothing moved.
    assert_eq!(
        balance_and_nonce(&platform, &input),
        Some((0, STARTING_BALANCE))
    );
    assert_eq!(balance_and_nonce(&platform, &output), None);
}

/// Two sets that hold the same key, both inputs of one transfer: the signature the key made
/// for one set, handed in for the other, is refused, so one signature does not count for
/// both. With each set's own signature the transfer from both is applied.
#[tokio::test]
async fn should_refuse_a_signature_made_for_another_p2pqsh_set_holding_the_key() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let shared = (ML_DSA, [1; 32]);
    let first = signer.add_p2pqsh(1, &[shared, (ML_DSA, [2; 32])]);
    let second = signer.add_p2pqsh(1, &[shared, (ML_DSA, [3; 32])]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, first, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, second, 0, STARTING_BALANCE);

    let signed = transfer(&signer, &[(first, 1), (second, 1)], output).await;
    let mut forged = signed.clone();
    let for_the_first = first_key_signature_mut(witness_mut(&mut forged, &first)).clone();
    let for_the_second = first_key_signature_mut(witness_mut(&mut forged, &second));
    assert_ne!(*for_the_second, for_the_first);
    *for_the_second = for_the_first;
    let message = refused_as_an_invalid_witness(&platform, forged);
    assert!(
        message.contains("signature verification failed"),
        "{message}"
    );
    // Nothing was charged and nothing moved.
    for input in [first, second] {
        assert_eq!(
            balance_and_nonce(&platform, &input),
            Some((0, STARTING_BALANCE))
        );
    }
    assert_eq!(balance_and_nonce(&platform, &output), None);

    apply(&platform, signed);
    assert_eq!(balance_and_nonce(&platform, &output), Some((0, 2 * AMOUNT)));
}

/// A key with a backup of another scheme: either spends.
#[tokio::test]
async fn should_spend_from_a_one_of_two_p2pqsh_address_with_the_backup_key() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqsh(1, &[(ML_DSA, [1; 32]), (SLH_DSA, [2; 32])]);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    apply(&platform, transfer(&signer, &[(input, 1)], output).await);
    signer.set_p2pqsh_signers(&input, &[1]);
    apply(&platform, transfer(&signer, &[(input, 2)], output).await);
    assert_eq!(balance_and_nonce(&platform, &output), Some((0, 2 * AMOUNT)));
}

#[tokio::test]
async fn should_refuse_a_p2pqsh_witness_that_does_not_spend_from_its_address() {
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pqsh(
        2,
        &[(ML_DSA, [1; 32]), (ML_DSA, [2; 32]), (ML_DSA, [3; 32])],
    );
    let other = signer.add_p2pqsh(
        2,
        &[(ML_DSA, [4; 32]), (ML_DSA, [5; 32]), (ML_DSA, [6; 32])],
    );
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, other, 0, STARTING_BALANCE);

    // Fewer keys sign than the threshold, and more.
    for signers in [&[0][..], &[0, 1, 2][..]] {
        signer.set_p2pqsh_signers(&input, signers);
        let message = refused_as_an_invalid_witness(
            &platform,
            transfer(&signer, &[(input, 1)], output).await,
        );
        assert!(message.contains("exactly that many sign"), "{message}");
    }
    signer.set_p2pqsh_signers(&input, &[0, 1]);

    // A valid witness of another set, handed in for this address.
    let StateTransition::AddressFundsTransfer(AddressFundsTransferTransition::V0(from_other)) =
        transfer(&signer, &[(other, 1)], output).await
    else {
        panic!("expected an address funds transfer");
    };
    let mut transition = transfer(&signer, &[(input, 1)], output).await;
    *witness_mut(&mut transition, &input) = from_other.input_witnesses[0].clone();
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(
        message.contains("does not hash to the address"),
        "{message}"
    );

    // The witness with a lower threshold written into it.
    let mut transition = transfer(&signer, &[(input, 1)], output).await;
    let AddressWitness::P2pqsh { threshold, .. } = witness_mut(&mut transition, &input) else {
        panic!("expected a P2pqsh witness");
    };
    *threshold = 1;
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(
        message.contains("does not hash to the address"),
        "{message}"
    );

    // A signature of one key in the place of another's.
    let mut transition = transfer(&signer, &[(input, 1)], output).await;
    let AddressWitness::P2pqsh { keys, .. } = witness_mut(&mut transition, &input) else {
        panic!("expected a P2pqsh witness");
    };
    let P2pqshKeyWitness::Signature {
        signature: second, ..
    } = keys[1].clone()
    else {
        panic!("expected the second key to sign");
    };
    let P2pqshKeyWitness::Signature { signature, .. } = &mut keys[0] else {
        panic!("expected the first key to sign");
    };
    *signature = second;
    let message = refused_as_an_invalid_witness(&platform, transition);
    assert!(
        message.contains("signature verification failed"),
        "{message}"
    );

    // Nothing was charged and nothing moved.
    assert_eq!(
        balance_and_nonce(&platform, &input),
        Some((0, STARTING_BALANCE))
    );
    assert_eq!(balance_and_nonce(&platform, &output), None);
}

/// As many keys as a set may hold, with one that signs. The limit is read from the version
/// tables.
#[tokio::test]
async fn should_spend_from_a_p2pqsh_address_of_as_many_keys_as_a_set_holds() {
    let platform_version = PlatformVersion::latest();
    let max = platform_version
        .system_limits
        .max_p2pqsh_keys
        .expect("expected a limit at the latest version");
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let keys: Vec<(KeyType, [u8; 32])> = (1..=max).map(|seed| (SLH_DSA, [seed; 32])).collect();
    let input = signer.add_p2pqsh(1, &keys);
    let output = PlatformAddress::P2pqkh([9; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    signer.set_p2pqsh_signers(&input, &[usize::from(max) - 1]);
    let transition = transfer(&signer, &[(input, 1)], output).await;
    let size = transition
        .serialize_to_bytes()
        .expect("expected to serialize")
        .len();
    assert!(size <= platform_version.system_limits.max_state_transition_size as usize);
    apply(&platform, transition);
}

/// Before protocol version 16 a transition that names a `P2pqsh` address is refused as bytes
/// that do not decode, without a fee.
#[tokio::test]
async fn should_refuse_a_p2pqsh_address_before_protocol_version_16() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let mut platform = setup_platform_at_protocol_version(15);
    let mut signer = TestAddressSigner::new();
    let p2pkh = signer.add_p2pkh([1; 32]);
    let p2pqsh = signer.add_p2pqsh(1, &[(ML_DSA, [2; 32])]);
    setup_address_with_balance(&mut platform, p2pkh, 0, STARTING_BALANCE);
    setup_address_with_balance(&mut platform, p2pqsh, 0, STARTING_BALANCE);

    for transition in [
        transfer(&signer, &[(p2pqsh, 1)], PlatformAddress::P2pkh([9; 20])).await,
        transfer(&signer, &[(p2pkh, 1)], PlatformAddress::P2pqsh([9; 32])).await,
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
        balance_and_nonce(&platform, &p2pqsh),
        Some((0, STARTING_BALANCE))
    );
}
