//! Generation 1 of the processing held to generation 0's results for the witnesses of address
//! inputs and the proofs of possession of added keys: the same transitions, from the same
//! state, checked and processed at protocol version 16 and at the mock that selects the
//! generations separating authorization from execution, as in `tests`.

use super::tests::{assert_unpaid_signature_error, asset_lock, sender, Sender, Twins};
use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    create_p2pqkh_address, setup_address_with_balance_and_system_credits, TestAddressSigner,
};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::address_funds::{
    AddressFundsFeeStrategy, AddressFundsFeeStrategyStep, AddressWitness, P2pqkhWitnessForm,
    P2pqshKeyWitness, PlatformAddress,
};
use dpp::consensus::basic::BasicError;
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dash_to_credits;
use dpp::fee::Credits;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::core_script::CoreScript;
use dpp::identity::{Identity, IdentityPublicKey, IdentityV0, KeyType, Purpose, SecurityLevel};
use dpp::native_bls::NativeBlsModule;
use dpp::platform_value::BinaryData;
use dpp::prelude::{AddressNonce, IdentityNonce, Revision};
use dpp::serialization::Signable;
use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::state_transition::address_funding_from_asset_lock_transition::methods::AddressFundingFromAssetLockTransitionMethodsV0;
use dpp::state_transition::address_funding_from_asset_lock_transition::v0::AddressFundingFromAssetLockTransitionV0;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::methods::IdentityCreateTransitionMethodsV0;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_topup_from_addresses_transition::methods::IdentityTopUpFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::public_key_in_creation::accessors::{
    IdentityPublicKeyInCreationV0Getters, IdentityPublicKeyInCreationV0Setters,
};
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use rand::prelude::StdRng;
use rand::SeedableRng;
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;

/// What each address holds before it is spent from: one Dash
const ADDRESS_BALANCE: Credits = 100_000_000_000;

/// What each transfer takes from its input: a tenth of a Dash
const SPENT: Credits = 10_000_000_000;

/// The seed of an address key, from one byte
pub(in crate::execution::validation::state_transition) fn seed(byte: u8) -> [u8; 32] {
    [byte; 32]
}

/// A signer of addresses with one address of each form a witness takes
pub(in crate::execution::validation::state_transition) struct Addresses {
    pub(in crate::execution::validation::state_transition) signer: TestAddressSigner,
    pub(in crate::execution::validation::state_transition) p2pkh: PlatformAddress,
    /// Four 2-of-3 scripts, so that each is spent once by another pair of its keys
    pub(in crate::execution::validation::state_transition) p2sh: [PlatformAddress; 4],
    /// Witnesses carry the public key, a composite one
    pub(in crate::execution::validation::state_transition) p2pqkh: PlatformAddress,
    /// The first witness asks to have the key stored, the next ones use the stored key
    pub(in crate::execution::validation::state_transition) p2pqkh_to_store: PlatformAddress,
    /// Witnesses use a stored key that was never stored
    pub(in crate::execution::validation::state_transition) p2pqkh_never_stored: PlatformAddress,
    /// Two of three keys of two types, signed by the second and the third
    pub(in crate::execution::validation::state_transition) p2pqsh: PlatformAddress,
}

impl Addresses {
    /// The addresses, each funded on `platform` with `ADDRESS_BALANCE` at nonce 0
    pub(in crate::execution::validation::state_transition) fn funded(
        platform: &mut TempPlatform<MockCoreRPCLike>,
    ) -> Self {
        let mut signer = TestAddressSigner::new();
        let p2pkh = signer.add_p2pkh(seed(1));
        let p2sh = [10, 20, 30, 40]
            .map(|byte| signer.add_p2sh_2of3(seed(byte), seed(byte + 1), seed(byte + 2)));
        let p2pqkh = signer.add_p2pqkh_of_key_type(KeyType::ML_DSA_65_ECDSA_P384, seed(50));
        let p2pqkh_to_store = signer.add_p2pqkh(seed(51));
        signer
            .set_p2pqkh_witness_form(&p2pqkh_to_store, P2pqkhWitnessForm::CarriesPublicKeyToStore);
        let p2pqkh_never_stored = signer.add_p2pqkh(seed(52));
        signer
            .set_p2pqkh_witness_form(&p2pqkh_never_stored, P2pqkhWitnessForm::UsesStoredPublicKey);
        let p2pqsh = signer.add_p2pqsh(
            2,
            &[
                (KeyType::ML_DSA_65, seed(60)),
                (KeyType::ML_DSA_65_ECDSA_P384, seed(61)),
                (KeyType::ML_DSA_65, seed(62)),
            ],
        );
        signer.set_p2pqsh_signers(&p2pqsh, &[1, 2]);
        let addresses = Addresses {
            signer,
            p2pkh,
            p2sh,
            p2pqkh,
            p2pqkh_to_store,
            p2pqkh_never_stored,
            p2pqsh,
        };
        for address in addresses.all() {
            setup_address_with_balance_and_system_credits(platform, address, 0, ADDRESS_BALANCE);
        }
        addresses
    }

    fn all(&self) -> Vec<PlatformAddress> {
        let mut all = vec![
            self.p2pkh,
            self.p2pqkh,
            self.p2pqkh_to_store,
            self.p2pqkh_never_stored,
            self.p2pqsh,
        ];
        all.extend(self.p2sh);
        all
    }
}

/// A transfer of `SPENT` from `input` at `nonce` to a P2PQKH address, signed by `signer`
pub(in crate::execution::validation::state_transition) async fn transfer(
    signer: &TestAddressSigner,
    input: PlatformAddress,
    nonce: AddressNonce,
) -> StateTransition {
    let mut inputs = BTreeMap::new();
    inputs.insert(input, (nonce, SPENT));
    let mut outputs = BTreeMap::new();
    outputs.insert(create_p2pqkh_address(200), SPENT);
    AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs,
        outputs,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .expect("expected a transfer")
}

/// `transition` with the witnesses `witnesses`
pub(in crate::execution::validation::state_transition) fn with_witnesses(
    mut transition: StateTransition,
    witnesses: Vec<AddressWitness>,
) -> StateTransition {
    match &mut transition {
        StateTransition::AddressFundsTransfer(st) => st.set_witnesses(witnesses),
        StateTransition::AddressFundingFromAssetLock(st) => st.set_witnesses(witnesses),
        StateTransition::AddressCreditWithdrawal(st) => st.set_witnesses(witnesses),
        StateTransition::IdentityCreateFromAddresses(st) => st.set_witnesses(witnesses),
        StateTransition::IdentityTopUpFromAddresses(st) => st.set_witnesses(witnesses),
        StateTransition::Shield(st) => st.set_witnesses(witnesses),
        _ => panic!("expected a transition that spends from addresses"),
    }
    transition
}

/// `transition` with the witness of its P2SH input `address` signed by the keys of its script
/// at `positions`, in that order
pub(in crate::execution::validation::state_transition) fn with_p2sh_signers(
    transition: StateTransition,
    signer: &TestAddressSigner,
    address: &PlatformAddress,
    positions: &[usize],
) -> StateTransition {
    let PlatformAddress::P2sh(hash) = address else {
        panic!("expected a P2SH address");
    };
    let entry = signer.get_p2sh_entry(hash).expect("expected the script");
    let signable_bytes = transition
        .signable_bytes()
        .expect("expected signable bytes");
    let witness = AddressWitness::P2sh {
        signatures: positions
            .iter()
            .map(|position| {
                BinaryData::new(TestAddressSigner::sign_data(
                    &signable_bytes,
                    &entry.secret_keys[*position],
                ))
            })
            .collect(),
        redeem_script: BinaryData::new(entry.redeem_script.clone()),
    };
    let index = transition
        .inputs()
        .expect("expected inputs")
        .keys()
        .position(|input| input == address)
        .expect("expected the address among the inputs");
    let mut witnesses = transition.address_witnesses().to_vec();
    witnesses[index] = witness;
    with_witnesses(transition, witnesses)
}

fn tamper(signature: &mut BinaryData) {
    let mut bytes = signature.to_vec();
    bytes[10] ^= 0x01;
    *signature = BinaryData::new(bytes);
}

/// `transition` with one byte of a signature of its first witness changed
pub(in crate::execution::validation::state_transition) fn with_tampered_witness(
    transition: StateTransition,
) -> StateTransition {
    let mut witnesses = transition.address_witnesses().to_vec();
    match &mut witnesses[0] {
        AddressWitness::P2pkh { signature }
        | AddressWitness::P2pqkh { signature, .. }
        | AddressWitness::P2pqkhStoredKey { signature, .. } => tamper(signature),
        AddressWitness::P2sh { signatures, .. } => tamper(&mut signatures[0]),
        AddressWitness::P2pqsh { keys, .. } => {
            let signature = keys
                .iter_mut()
                .find_map(|key| match key {
                    P2pqshKeyWitness::Signature { signature, .. } => Some(signature),
                    P2pqshKeyWitness::Hash { .. } => None,
                })
                .expect("expected a key that signs");
            tamper(signature)
        }
    }
    with_witnesses(transition, witnesses)
}

/// `transition` with one byte of the proof of possession of its first added key changed. The
/// proofs are not signed, so the transition's other witnesses still verify.
pub(in crate::execution::validation::state_transition) fn with_tampered_proof(
    mut transition: StateTransition,
) -> StateTransition {
    let key = match &mut transition {
        StateTransition::IdentityCreate(st) => &mut st.public_keys_mut()[0],
        StateTransition::IdentityUpdate(st) => &mut st.public_keys_to_add_mut()[0],
        StateTransition::IdentityCreateFromAddresses(st) => &mut st.public_keys_mut()[0],
        _ => panic!("expected a transition that adds keys"),
    };
    let mut proof = key.signature().clone();
    tamper(&mut proof);
    key.set_signature(proof);
    transition
}

fn assert_successful(result: &StateTransitionExecutionResult) {
    assert_matches!(
        result,
        StateTransitionExecutionResult::SuccessfulExecution { .. },
        "{result:?}"
    );
}

fn assert_refused_witness(result: &StateTransitionExecutionResult) {
    assert_unpaid_signature_error(result, |error| {
        matches!(
            error,
            SignatureError::InvalidStateTransitionSignatureError(_)
        )
    });
}

/// Every form of address witness, valid and tampered, spent through address funds transfers:
/// P2PKH; P2SH 2-of-3 signed by each pair of its keys, which the walk of the script charges two,
/// three and three ECDSA verifications, and by all three, which protocol version 16 refuses as
/// more signatures than the threshold; P2PQKH carrying a composite
/// key; P2PQKH asking to have its key stored, then spending with the stored key, and spending
/// with a key that was never stored; P2PQSH signed by its second and third keys; and a transfer
/// with no witness for its input. Alike under both generations, check tx, fees and state roots
/// included, so the key stored in the first block is the same.
#[tokio::test]
async fn should_process_every_form_of_address_witness_alike_under_both_generations() {
    let mut twins = Twins::new();
    let mut addresses = twins.setup(Addresses::funded);
    let signer = &addresses.signer;
    let [p2sh_0_1, p2sh_0_2, p2sh_1_2, p2sh_all] = addresses.p2sh;

    let all_three = {
        let transition = transfer(signer, p2sh_all, 1).await;
        let witness = signer
            .sign_p2sh_all_keys(
                p2sh_all,
                &transition
                    .signable_bytes()
                    .expect("expected signable bytes"),
            )
            .expect("expected a witness");
        with_witnesses(transition, vec![witness])
    };
    let without_witness = with_witnesses(transfer(signer, addresses.p2pkh, 2).await, vec![]);

    let results = twins.process(&[
        transfer(signer, addresses.p2pkh, 1).await,
        with_tampered_witness(transfer(signer, addresses.p2pkh, 2).await),
        with_p2sh_signers(
            transfer(signer, p2sh_0_1, 1).await,
            signer,
            &p2sh_0_1,
            &[0, 1],
        ),
        with_p2sh_signers(
            transfer(signer, p2sh_0_2, 1).await,
            signer,
            &p2sh_0_2,
            &[0, 2],
        ),
        with_p2sh_signers(
            transfer(signer, p2sh_1_2, 1).await,
            signer,
            &p2sh_1_2,
            &[1, 2],
        ),
        all_three,
        with_tampered_witness(transfer(signer, p2sh_0_1, 2).await),
        transfer(signer, addresses.p2pqkh, 1).await,
        with_tampered_witness(transfer(signer, addresses.p2pqkh, 2).await),
        transfer(signer, addresses.p2pqkh_to_store, 1).await,
        transfer(signer, addresses.p2pqsh, 1).await,
        with_tampered_witness(transfer(signer, addresses.p2pqsh, 2).await),
        without_witness,
        transfer(signer, addresses.p2pqkh_never_stored, 1).await,
    ]);
    for valid in [0, 2, 3, 4, 7, 9, 10] {
        assert_successful(&results[valid]);
    }
    for refused in [1, 5, 6, 8, 11, 12, 13] {
        assert_refused_witness(&results[refused]);
    }

    // The key stored by the first block verifies the next witnesses of its address
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_to_store,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    );
    let signer = &addresses.signer;
    let results = twins.process(&[
        transfer(signer, addresses.p2pqkh_to_store, 2).await,
        with_tampered_witness(transfer(signer, addresses.p2pqkh_to_store, 3).await),
        transfer(signer, addresses.p2pkh, 2).await,
    ]);
    for valid in [0, 2] {
        assert_successful(&results[valid]);
    }
    assert_refused_witness(&results[1]);
}

/// The key type of the master key of a test identity whose other keys are of `key_type`: the
/// same for a classical type, and ML_DSA_65_ECDSA_P384 for a post-quantum one, as protocol
/// version 16 takes no master key of the post-quantum types the tests use for the other keys.
pub(in crate::execution::validation::state_transition) fn master_key_type(
    key_type: KeyType,
) -> KeyType {
    if key_type.initial_protocol_version() < 16 {
        key_type
    } else {
        KeyType::ML_DSA_65_ECDSA_P384
    }
}

/// An identity whose keys are of `key_type`, but for its master key, key 0, which is of
/// [`master_key_type`], and the signer of their proofs
pub(in crate::execution::validation::state_transition) fn identity_with_keys(
    seed: u64,
    key_type: KeyType,
) -> (Identity, SimpleSigner) {
    let platform_version = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64(seed);
    let mut signer = SimpleSigner::default();
    let mut public_keys = BTreeMap::new();
    for (id, purpose, security_level) in [
        (0, Purpose::AUTHENTICATION, SecurityLevel::MASTER),
        (1, Purpose::AUTHENTICATION, SecurityLevel::CRITICAL),
        (2, Purpose::TRANSFER, SecurityLevel::CRITICAL),
    ] {
        let (key, private_key) = IdentityPublicKey::random_key_with_private_key_bytes(
            id,
            &mut rng,
            purpose,
            security_level,
            if security_level == SecurityLevel::MASTER {
                master_key_type(key_type)
            } else {
                key_type
            },
            None,
            platform_version,
        )
        .expect("expected a key");
        signer.add_identity_public_key(key.clone(), private_key);
        public_keys.insert(id, key);
    }
    let identity = IdentityV0 {
        id: [seed as u8; 32].into(),
        public_keys,
        balance: 0,
        revision: 0,
    }
    .into();
    (identity, signer)
}

/// An identity create from the asset lock of `seed`, adding keys of `key_type` with their
/// proofs of possession
pub(in crate::execution::validation::state_transition) async fn identity_create_with_keys(
    seed: u64,
    key_type: KeyType,
) -> StateTransition {
    let platform_version = PlatformVersion::latest();
    let (proof, private_key) = asset_lock(seed);
    let (mut identity, signer) = identity_with_keys(seed + 1, key_type);
    identity.set_id(proof.create_identifier().expect("expected an identifier"));
    IdentityCreateTransition::try_from_identity_with_signer_and_private_key(
        &identity,
        proof,
        &private_key,
        &signer,
        &NativeBlsModule,
        0,
        platform_version,
    )
    .await
    .expect("expected an identity create")
}

/// An identity create from `input`, spending `SPENT` at `nonce`, adding keys of `key_type` with
/// their proofs of possession
pub(in crate::execution::validation::state_transition) async fn identity_create_from_address(
    seed: u64,
    key_type: KeyType,
    address_signer: &TestAddressSigner,
    input: PlatformAddress,
    nonce: AddressNonce,
) -> StateTransition {
    let (identity, signer) = identity_with_keys(seed, key_type);
    let mut inputs = BTreeMap::new();
    inputs.insert(input, (nonce, SPENT));
    IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
        &identity,
        inputs,
        None,
        AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]),
        &signer,
        address_signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .expect("expected an identity create from addresses")
}

/// An update of `sender` to `revision`, at identity nonce `nonce`, adding a key of `key_type`
/// with its proof of possession, signed with the master key
pub(in crate::execution::validation::state_transition) async fn update_adding(
    sender: &Sender,
    key_type: KeyType,
    revision: Revision,
    nonce: IdentityNonce,
    seed: u64,
) -> StateTransition {
    let platform_version = PlatformVersion::latest();
    let mut rng = StdRng::seed_from_u64(seed);
    let (key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
        10 + revision as u32,
        &mut rng,
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        key_type,
        None,
        platform_version,
    )
    .expect("expected a key");
    let mut signer = sender.signer.clone();
    signer.add_identity_public_key(key.clone(), private_key);
    // An update names the revision it moves the identity to
    let mut identity = sender.identity.clone();
    identity.set_revision(revision);
    IdentityUpdateTransition::try_from_identity_with_signer(
        &identity,
        &0,
        vec![key],
        vec![],
        nonce,
        0,
        &signer,
        platform_version,
        None,
    )
    .await
    .expect("expected an identity update")
}

/// The proofs of possession of the keys each kind adds: identity creates, identity creates
/// from addresses and identity updates adding ML-DSA-65 keys with valid proofs, with a proof
/// changed (refused unpaid), and adding keys that carry no proof (hashes of ML-DSA-65 keys);
/// an identity create from addresses adding keys of a classical type that may not be added,
/// a paid failure that bumps its input nonce and does not store the key its witness asks to
/// store; and an identity update to a revision the identity is not at, a paid failure. Alike
/// under both generations.
#[tokio::test]
async fn should_process_proofs_of_possession_alike_under_both_generations() {
    let mut twins = Twins::new();
    let mut addresses = twins.setup(Addresses::funded);
    let sender = twins.setup(|platform| sender(platform, 800, dash_to_credits!(5.0)));
    let signer = &addresses.signer;

    let results = twins.process(&[
        identity_create_with_keys(810, KeyType::ML_DSA_65).await,
        with_tampered_proof(identity_create_with_keys(820, KeyType::ML_DSA_65).await),
        identity_create_with_keys(830, KeyType::ML_DSA_65_HASH256).await,
        identity_create_from_address(840, KeyType::ML_DSA_65, signer, addresses.p2pkh, 1).await,
        with_tampered_proof(
            identity_create_from_address(850, KeyType::ML_DSA_65, signer, addresses.p2pqkh, 1)
                .await,
        ),
        identity_create_from_address(860, KeyType::ML_DSA_65_HASH256, signer, addresses.p2pqsh, 1)
            .await,
        // Classical keys that may no longer be added, from an input whose witness asks to have
        // its key stored
        identity_create_from_address(
            870,
            KeyType::ECDSA_HASH160,
            signer,
            addresses.p2pqkh_to_store,
            1,
        )
        .await,
        update_adding(&sender, KeyType::ML_DSA_65, 1, 1, 880).await,
        with_tampered_proof(update_adding(&sender, KeyType::ML_DSA_65, 2, 2, 881).await),
        update_adding(&sender, KeyType::ML_DSA_65_HASH256, 2, 2, 882).await,
        update_adding(&sender, KeyType::ML_DSA_65, 7, 3, 883).await,
    ]);
    for valid in [0, 2, 3, 5, 7, 9] {
        assert_successful(&results[valid]);
    }
    // The tampered proof is that of the new identity's master key, or of the key an update adds
    for refused in [1, 4] {
        assert_unpaid_signature_error(&results[refused], |error| {
            matches!(error, SignatureError::BasicMLDSAECDSAP384Error(_))
        });
    }
    assert_unpaid_signature_error(&results[8], |error| {
        matches!(error, SignatureError::BasicMLDSAError(_))
    });
    assert_matches!(
        results[6],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::BasicError(
                BasicError::ClassicalIdentityPublicKeyNotAllowedError(_)
            ),
            ..
        }
    );
    assert_matches!(
        results[10],
        StateTransitionExecutionResult::PaidConsensusError {
            error: ConsensusError::StateError(StateError::InvalidIdentityRevisionError(_)),
            ..
        }
    );

    // The paid failure stored no key: its address still has none to spend with
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_to_store,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    );
    let results = twins.process(&[transfer(&addresses.signer, addresses.p2pqkh_to_store, 2).await]);
    assert_refused_witness(&results[0]);
}

/// The kinds other than an address funds transfer that spend from addresses, each through its
/// own transformer: an identity top up from a P2SH input signed by its second and third keys and
/// from a P2PQKH input that asks to have its key stored; an address credit withdrawal from a
/// P2PQSH input and a P2PKH input; an address funding from an asset lock and a P2SH input; each
/// valid and with a tampered witness. And an address funding whose outputs ask for more than it
/// has, a paid failure, from an input whose witness asks to have its key stored, which stores
/// it under neither generation. Alike under both generations, state roots included, so each
/// kind stores the same keys.
#[tokio::test]
async fn should_process_every_kind_spending_from_addresses_alike_under_both_generations() {
    let mut twins = Twins::new();
    let mut addresses = twins.setup(Addresses::funded);
    let sender = twins.setup(|platform| sender(platform, 900, dash_to_credits!(1.0)));

    // Short of its outputs, from an input that asks to have its key stored
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_never_stored,
        P2pqkhWitnessForm::CarriesPublicKeyToStore,
    );
    let short_funding = {
        let mut inputs = BTreeMap::new();
        inputs.insert(addresses.p2pqkh_never_stored, (1, SPENT));
        let mut outputs = BTreeMap::new();
        outputs.insert(create_p2pqkh_address(201), Some(dash_to_credits!(50.0)));
        outputs.insert(create_p2pqkh_address(202), None);
        let (proof, private_key) = asset_lock(930);
        AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
            proof,
            &private_key,
            inputs,
            outputs,
            AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
            &addresses.signer,
            0,
            PlatformVersion::latest(),
        )
        .await
        .expect("expected an address funding")
    };
    addresses.signer.set_p2pqkh_witness_form(
        &addresses.p2pqkh_never_stored,
        P2pqkhWitnessForm::UsesStoredPublicKey,
    );
    let signer = &addresses.signer;
    let [p2sh_a, p2sh_b, _, _] = addresses.p2sh;

    let top_up = |nonce: AddressNonce| {
        let mut inputs = BTreeMap::new();
        inputs.insert(p2sh_a, (nonce, SPENT));
        inputs.insert(addresses.p2pqkh_to_store, (nonce, SPENT));
        let identity = sender.identity.clone();
        async move {
            let transition = IdentityTopUpFromAddressesTransition::try_from_inputs_with_signer(
                &identity,
                inputs,
                signer,
                0,
                PlatformVersion::latest(),
                None,
            )
            .await
            .expect("expected a top up from addresses");
            with_p2sh_signers(transition, signer, &p2sh_a, &[1, 2])
        }
    };
    let withdrawal = |nonce: AddressNonce| {
        let mut inputs = BTreeMap::new();
        inputs.insert(addresses.p2pqsh, (nonce, SPENT));
        inputs.insert(addresses.p2pkh, (nonce, SPENT));
        let mut rng = StdRng::seed_from_u64(901);
        async move {
            AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
                inputs,
                None,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::DeductFromInput(
                    0,
                )]),
                1,
                Pooling::Never,
                CoreScript::random_p2pkh(&mut rng),
                signer,
                0,
                PlatformVersion::latest(),
            )
            .await
            .expect("expected a withdrawal from addresses")
        }
    };
    let funding = |seed: u64, nonce: AddressNonce| {
        let mut inputs = BTreeMap::new();
        inputs.insert(p2sh_b, (nonce, SPENT));
        let mut outputs = BTreeMap::new();
        outputs.insert(create_p2pqkh_address(seed as u8), None);
        async move {
            let (proof, private_key) = asset_lock(seed);
            AddressFundingFromAssetLockTransitionV0::try_from_asset_lock_with_signer_and_private_key(
                proof,
                &private_key,
                inputs,
                outputs,
                AddressFundsFeeStrategy::from(vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]),
                signer,
                0,
                PlatformVersion::latest(),
            )
            .await
            .expect("expected an address funding")
        }
    };

    let results = twins.process(&[
        top_up(1).await,
        with_tampered_witness(top_up(2).await),
        withdrawal(1).await,
        with_tampered_witness(withdrawal(2).await),
        funding(910, 1).await,
        with_tampered_witness(funding(920, 2).await),
        short_funding,
    ]);
    for valid in [0, 2, 4] {
        assert_successful(&results[valid]);
    }
    for refused in [1, 3, 5] {
        assert_refused_witness(&results[refused]);
    }
    assert_matches!(
        results[6],
        StateTransitionExecutionResult::PaidConsensusError { .. }
    );

    // The paid failure stored no key: its address still has none to spend with
    let results = twins.process(&[transfer(signer, addresses.p2pqkh_never_stored, 2).await]);
    assert_refused_witness(&results[0]);
}
