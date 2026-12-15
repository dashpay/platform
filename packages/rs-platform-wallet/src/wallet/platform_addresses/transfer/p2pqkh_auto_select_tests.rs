use super::*;
use crate::test_support::{
    cold_mock_sdk_on_network_at, platform_address_wallet_in, test_platform_wallet_manager_with,
    P2pqkhStoringTestPersister,
};
use crate::wallet::identity::network::{identity_create_size_for_inputs, new_identity_keys};
use crate::wallet::platform_addresses::p2pqkh::signer::P2pqkhSeedSigner;
use crate::wallet::platform_addresses::{
    P2pqkhAddressBranch, WithP2pqkhSigner, DEFAULT_P2PQKH_KEY_TYPE,
};
use dash_sdk::platform::address_sync::AddressFunds;
use dash_sdk::SdkBuilder;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::Identity;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::methods::IdentityCreateFromAddressesTransitionMethodsV0;
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
use dpp::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
use key_wallet::{Mnemonic, Network};
use simple_signer::signer::SimpleSigner;
use std::sync::Arc;

/// One Dash, in credits.
const DASH: Credits = 100_000_000_000;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn seed() -> zeroize::Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("")
}

/// A book of the first `count` ML-DSA-65 addresses of account 0 of the test mnemonic.
fn book(count: usize) -> P2pqkhAddressBook {
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed(), Network::Testnet, &[branch])
        .expect("derives")
        .into_iter()
        .take(count)
    {
        book.insert_derived(slot, hash).expect("a new address");
    }
    book
}

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn ml_dsa_65(addresses: &[PlatformAddress]) -> BTreeMap<PlatformAddress, KeyType> {
    addresses
        .iter()
        .filter(|address| address.is_p2pqkh())
        .map(|address| (*address, KeyType::ML_DSA_65))
        .collect()
}

/// `count` inputs of one Dash each, to one output of their sum.
#[allow(clippy::type_complexity)]
fn transfer_of(
    addresses: impl Iterator<Item = PlatformAddress>,
    count: usize,
) -> (
    BTreeMap<PlatformAddress, Credits>,
    BTreeMap<PlatformAddress, Credits>,
    Vec<AddressFundsFeeStrategyStep>,
) {
    let inputs: BTreeMap<_, _> = addresses.take(count).map(|a| (a, DASH)).collect();
    let total = DASH * inputs.len() as u64;
    (
        inputs,
        [(p2pqkh(0xEE), total)].into(),
        vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
    )
}

/// The size of an address-funded identity create worked out before signing is the size of
/// the create its signers then make, with the four `ML_DSA_65` keys of a new identity and
/// their proofs of possession, three ML-DSA-65 inputs, an output and a fee increase: never
/// below it, and above it only by the bytes a small nonce saves.
#[tokio::test]
async fn should_work_out_the_size_of_the_identity_registration_its_signers_will_make() {
    let book = book(3);
    let address_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let key_types: BTreeMap<_, _> = p2pqkh_addresses_of_account(&book, 0).into_iter().collect();
    let inputs: BTreeMap<PlatformAddress, Credits> =
        key_types.keys().map(|address| (*address, DASH)).collect();
    let platform_version = PlatformVersion::latest();
    let keys = new_identity_keys(
        &seed(),
        Network::Testnet,
        0,
        platform_version.protocol_version,
    )
    .expect("keys")
    .keys;
    let mut identity_signer = SimpleSigner::default();
    for key in &keys {
        identity_signer.add_identity_public_key(
            key.key.clone(),
            <[u8; 32]>::try_from(key.private_key.as_slice()).expect("a 32 byte seed"),
        );
    }
    let identity = Identity::V0(IdentityV0 {
        id: Default::default(),
        public_keys: keys
            .iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
        balance: 0,
        revision: 0,
    });
    let output = Some((p2pqkh(0xEE), DASH / 10));

    let estimated = identity_create_size_for_inputs(identity.public_keys().values(), output, 7)(
        &inputs, &key_types,
    )
    .expect("a size");
    let signed = IdentityCreateFromAddressesTransition::try_from_inputs_with_signer(
        &identity,
        inputs
            .iter()
            .map(|(address, credits)| (*address, (1, *credits)))
            .collect(),
        output,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        &identity_signer,
        &address_signer,
        7,
        platform_version,
    )
    .await
    .expect("signs")
    .serialize_to_bytes()
    .expect("serializes")
    .len();

    assert!(estimated >= signed, "{estimated} < {signed}");
    assert!(
        estimated <= signed + 4 * inputs.len(),
        "{estimated} > {signed} + 12"
    );
    // Four keys and their proofs of possession, three witnesses: each some 5,261 bytes.
    assert!(signed > 7 * 5_261 && signed < 7 * 5_400, "{signed}");
}

/// The size worked out before signing is the size of the transition the signer then
/// makes: never below it, and above it only by the bytes a small nonce saves.
#[tokio::test]
async fn should_work_out_the_size_of_the_transfer_its_signer_will_make() {
    let book = book(3);
    let signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let key_types: BTreeMap<_, _> = p2pqkh_addresses_of_account(&book, 0).into_iter().collect();
    let (inputs, outputs, fee_strategy) = transfer_of(key_types.keys().copied(), 3);
    let platform_version = PlatformVersion::latest();

    let estimated = transfer_size_with_full_witnesses(
        &inputs,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("serializes")
    .expect("every input has a witness of a known size");

    let signed = AddressFundsTransferTransition::try_from_inputs_with_signer(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (1, *credits)))
            .collect(),
        outputs,
        fee_strategy,
        &signer,
        0,
        platform_version,
    )
    .await
    .expect("signs")
    .serialize_to_bytes()
    .expect("serializes")
    .len();

    assert!(estimated >= signed, "{estimated} < {signed}");
    assert!(
        estimated <= signed + 4 * inputs.len(),
        "{estimated} > {signed} + 12"
    );
    // An ML-DSA-65 input is its 1,952 byte key and its 3,309 byte signature, and little
    // else.
    assert!(signed > 3 * 5_261 && signed < 3 * 5_400, "{signed}");
}

/// At the latest protocol version the size limit holds twelve ML-DSA-65 inputs and not
/// thirteen, where the input cap would allow sixteen. The limit is dpp's, read from the
/// version tables, so this pins the count and fails when the limit moves.
#[test]
fn should_refuse_a_selection_of_more_post_quantum_inputs_than_a_transition_holds() {
    let platform_version = PlatformVersion::latest();
    let addresses: Vec<PlatformAddress> = (1..=16).map(p2pqkh).collect();
    let key_types = ml_dsa_65(&addresses);
    let check = |count: usize| {
        let (inputs, outputs, fee_strategy) = transfer_of(addresses.iter().copied(), count);
        enforce_max_address_inputs(&inputs, platform_version).expect("within the input cap");
        enforce_max_transfer_size(
            &inputs,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
    };

    check(1).expect("one input fits");
    check(12).expect("twelve inputs fit");
    let error = check(13).expect_err("thirteen inputs do not fit");
    let message = error.to_string();
    assert!(
        message.contains("13 of its 13 inputs are post-quantum addresses")
            && message.contains(&format!(
                "above the limit of {}",
                platform_version.system_limits.max_state_transition_size
            )),
        "{message}"
    );

    // Sixteen P2PKH inputs, the input cap, are nowhere near the limit, alone or beside
    // post-quantum ones.
    let legacy: Vec<PlatformAddress> = (1..=16).map(p2pkh).collect();
    let (inputs, outputs, fee_strategy) = transfer_of(legacy.iter().copied(), 16);
    enforce_max_transfer_size(
        &inputs,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("sixteen P2PKH inputs fit");
    let (inputs, outputs, fee_strategy) = transfer_of(
        legacy
            .iter()
            .take(4)
            .chain(addresses.iter().take(12))
            .copied(),
        16,
    );
    enforce_max_transfer_size(
        &inputs,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("twelve post-quantum inputs and four P2PKH ones fit");
}

/// An SLH-DSA witness is larger than an ML-DSA-65 one (a 7,856 byte signature), so fewer
/// of them fit: the limit is met by size, not by a count of inputs.
#[test]
fn should_count_the_size_of_each_inputs_own_witness() {
    let platform_version = PlatformVersion::latest();
    let addresses: Vec<PlatformAddress> = (1..=12).map(p2pqkh).collect();
    let size_with = |key_type: KeyType, count: usize| {
        let key_types: BTreeMap<_, _> = addresses
            .iter()
            .map(|address| (*address, key_type))
            .collect();
        let (inputs, outputs, fee_strategy) = transfer_of(addresses.iter().copied(), count);
        (
            transfer_size_with_full_witnesses(
                &inputs,
                &outputs,
                &fee_strategy,
                &key_types,
                platform_version,
            )
            .expect("serializes")
            .expect("known sizes"),
            enforce_max_transfer_size(
                &inputs,
                &outputs,
                &fee_strategy,
                &key_types,
                platform_version,
            ),
        )
    };
    let (ml_dsa, _) = size_with(KeyType::ML_DSA_65, 1);
    let (slh_dsa, _) = size_with(KeyType::SLH_DSA_SHA2_128S, 1);
    assert!(slh_dsa > ml_dsa + 2_000, "{slh_dsa} {ml_dsa}");
    assert!(size_with(KeyType::SLH_DSA_SHA2_128S, 8).1.is_ok());
    assert!(size_with(KeyType::SLH_DSA_SHA2_128S, 9).1.is_err());
}

/// An input whose witness the address does not show the size of has no known size, and a
/// selection that held one would be refused: automatic selection never offers one.
#[test]
fn should_know_no_size_for_an_input_without_a_witness_of_a_known_size() {
    let platform_version = PlatformVersion::latest();
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), 5)].into();
    for input in [
        p2pqkh(1),
        PlatformAddress::P2sh([1; 20]),
        PlatformAddress::P2pqsh([1; 32]),
    ] {
        let inputs: BTreeMap<_, _> = [(input, 5)].into();
        assert_eq!(
            transfer_size_with_full_witnesses(
                &inputs,
                &outputs,
                &[],
                &BTreeMap::new(),
                platform_version
            )
            .expect("no error"),
            None,
            "{input}"
        );
        assert!(enforce_max_transfer_size(
            &inputs,
            &outputs,
            &[],
            &BTreeMap::new(),
            platform_version
        )
        .is_err());
    }
}

/// Every `P2pqkh` address of the account is offered to the selection, also one the book
/// holds as proven empty: that is the address the wallet hands out to receive at, and a
/// payment to it since then is read from Platform, not from what the book last saw.
#[test]
fn should_offer_an_address_the_book_holds_as_empty() {
    let mut book = book(3);
    let records: Vec<_> = book.records().collect();
    let funds = |balance| AddressFunds {
        balance,
        nonce: 0,
        as_of_height: 9,
    };
    book.apply_proven(&records[0].hash, funds(700));
    book.apply_proven(&records[1].hash, funds(0));
    // records[2] has no proven state.
    let other_account = P2pqkhAddressBranch::new(1, DEFAULT_P2PQKH_KEY_TYPE).slot(0);
    book.insert_derived(other_account, [0x77; 32])
        .expect("a new address");

    assert_eq!(
        p2pqkh_addresses_of_account(&book, 0),
        records
            .iter()
            .map(|record| (record.address(), DEFAULT_P2PQKH_KEY_TYPE))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        p2pqkh_addresses_of_account(&book, 1),
        vec![(p2pqkh(0x77), DEFAULT_P2PQKH_KEY_TYPE)]
    );
}

/// A signer of another kind of address: it signs for every `P2pkh` address it is given
/// in `holds`, and for no other.
#[derive(Debug)]
struct LegacySigner {
    holds: Vec<PlatformAddress>,
}

#[async_trait::async_trait]
impl Signer<PlatformAddress> for LegacySigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        unreachable!("a candidate rule asks what a signer can sign, and signs nothing")
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        unreachable!("a candidate rule asks what a signer can sign, and signs nothing")
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.holds.contains(key)
    }
}

/// The selection never holds an input the transfer's signer cannot sign for, and a
/// signer from before `P2pqkh` addresses existed gets the candidates it always got.
#[test]
fn should_offer_only_what_the_signer_can_sign_for() {
    let book = book(3);
    let post_quantum = p2pqkh_addresses_of_account(&book, 0);
    let legacy: BTreeSet<PlatformAddress> = [p2pkh(1), p2pkh(2)].into();
    let seed_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let candidates_of = |signer: &dyn Fn() -> (BTreeSet<PlatformAddress>, BTreeMap<_, _>)| signer();

    // A signer that signs for no `P2pqkh` address: every `P2pkh` address, unasked (this
    // one would say no to each), and nothing else.
    let none = auto_select_tests::NullSigner;
    let (candidates, key_types) = candidates_of(&|| {
        auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &none)
    });
    assert_eq!(candidates, legacy);
    assert!(key_types.is_empty());

    // The seed signer by itself holds no `P2pkh` key: only the `P2pqkh` addresses, so a
    // larger `P2pkh` balance is never chosen for it to fail on.
    let (candidates, key_types) = candidates_of(&|| {
        auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &seed_signer)
    });
    assert_eq!(
        candidates,
        post_quantum.iter().map(|(address, _)| *address).collect()
    );
    assert_eq!(key_types.len(), 3);

    // In front of a signer that holds one of the two `P2pkh` keys: that one and the
    // `P2pqkh` addresses.
    let other = LegacySigner {
        holds: vec![p2pkh(2)],
    };
    let both = WithP2pqkhSigner {
        p2pqkh: &seed_signer,
        other: &other,
    };
    let (candidates, _) = candidates_of(&|| {
        auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &both)
    });
    assert_eq!(candidates.len(), 4);
    assert!(candidates.contains(&p2pkh(2)) && !candidates.contains(&p2pkh(1)));

    // A seed signer built before the last address was derived is not offered that one.
    let earlier = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &self::book(2));
    let (_, key_types) = candidates_of(&|| {
        auto_select_candidate_addresses(BTreeSet::new(), post_quantum.clone(), &earlier)
    });
    assert_eq!(key_types.len(), 2);
}

/// The largest balances first is the fewest inputs, not the fewest bytes. Thirteen
/// post-quantum addresses of one Dash each rank ahead of a `P2pkh` address of 0.9 Dash, and
/// thirteen of them do not fit in a transition. Twelve and the `P2pkh` address cover the
/// same 12.8 Dash and do, so that is what is selected.
#[test]
fn should_select_a_smaller_input_when_the_largest_ones_do_not_fit() {
    let platform_version = PlatformVersion::latest();
    let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
    let legacy = p2pkh(1);
    let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
        .iter()
        .map(|address| (*address, DASH))
        .collect();
    candidates.push((legacy, DASH / 10 * 9));
    let amount = DASH / 10 * 128;
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let key_types = ml_dsa_65(&post_quantum);

    let selected = select_auto_inputs_within_limits(
        candidates.clone(),
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("twelve post-quantum inputs and the P2PKH one cover it and fit");

    assert_eq!(selected.len(), 13);
    assert_eq!(selected.keys().filter(|a| a.is_p2pqkh()).count(), 12);
    assert!(selected.contains_key(&legacy));
    assert_eq!(selected.values().sum::<Credits>(), amount);
    enforce_max_transfer_size(
        &selected,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("the selection fits");

    // Without the `P2pkh` address nothing smaller covers the amount: the refusal is the
    // one for the selection the wallet would have made, and says why.
    candidates.pop();
    let error = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect_err("thirteen post-quantum inputs do not fit and twelve do not cover it");
    assert!(
        error
            .to_string()
            .contains("13 of its 13 inputs are post-quantum addresses"),
        "{error}"
    );
}

/// The input to leave out is not always the one with the smallest balance. One SLH-DSA
/// address of 1.1 Dash ranks ahead of twelve ML-DSA-65 addresses of one Dash each, and
/// with eleven of them it covers 11.8 Dash in a transition that is too large, an SLH-DSA
/// witness being half as large again. The twelve ML-DSA-65 addresses cover it and fit.
#[test]
fn should_leave_out_the_larger_kind_of_input_when_the_other_kind_fits() {
    let platform_version = PlatformVersion::latest();
    let slh_dsa = p2pqkh(100);
    let ml_dsa: Vec<PlatformAddress> = (1..=12).map(p2pqkh).collect();
    let mut candidates = vec![(slh_dsa, DASH / 10 * 11)];
    candidates.extend(ml_dsa.iter().map(|address| (*address, DASH)));
    let amount = DASH / 10 * 118;
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let mut key_types = ml_dsa_65(&ml_dsa);
    key_types.insert(slh_dsa, KeyType::SLH_DSA_SHA2_128S);

    // What the selector prefers does not fit.
    let preferred = select_inputs_reduce_output(
        candidates.clone(),
        &outputs,
        amount,
        &fee_strategy,
        platform_version,
    )
    .expect("selects");
    assert!(preferred.contains_key(&slh_dsa));
    enforce_max_transfer_size(
        &preferred,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect_err("the SLH-DSA input and eleven ML-DSA-65 ones are too large");

    let selected = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("the twelve ML-DSA-65 inputs cover it and fit");
    assert_eq!(
        selected.keys().copied().collect::<Vec<_>>(),
        ml_dsa,
        "the twelve ML-DSA-65 addresses and not the SLH-DSA one"
    );
    assert_eq!(selected.values().sum::<Credits>(), amount);
}

/// Under `DeductFromInput(0)` the fee comes out of the input with the lowest address, and
/// a larger balance is not always the better one to take. Thirteen ML-DSA-65 addresses of
/// one Dash cover 12 Dash and 85 million credits but do not fit. Twelve fit, and need
/// `P2pkh` credits beside them: the two largest `P2pkh` balances, 90 and 10 million,
/// include the lowest address, whose 10 million cannot pay the fee; 90 and 9 million,
/// with the 90 million address first, can.
#[test]
fn should_find_a_selection_whose_first_input_can_pay_the_fee() {
    let platform_version = PlatformVersion::latest();
    const MILLION: Credits = 1_000_000;
    let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
    let (cannot_pay, pays, small) = (p2pkh(0x01), p2pkh(0x50), p2pkh(0xF0));
    let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
        .iter()
        .map(|address| (*address, DASH))
        .collect();
    candidates.extend([
        (pays, 90 * MILLION),
        (cannot_pay, 10 * MILLION),
        (small, 9 * MILLION),
    ]);
    let amount = 12 * DASH + 85 * MILLION;
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::DeductFromInput(0)];
    let key_types = ml_dsa_65(&post_quantum);

    // What the selector prefers is the thirteen post-quantum inputs, which do not fit.
    let preferred = select_inputs_deduct_from_input(
        candidates.clone(),
        &outputs,
        amount,
        &fee_strategy,
        platform_version,
    )
    .expect("selects");
    assert_eq!(preferred.keys().filter(|a| a.is_p2pqkh()).count(), 13);

    let selected = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("twelve post-quantum inputs and the two P2PKH ones that can pay fit");

    assert_eq!(selected.keys().filter(|a| a.is_p2pqkh()).count(), 12);
    assert!(selected.contains_key(&pays) && selected.contains_key(&small));
    assert!(!selected.contains_key(&cannot_pay));
    assert_eq!(
        selected.keys().next(),
        Some(&pays),
        "the input that pays the fee"
    );
    assert_eq!(selected.values().sum::<Credits>(), amount);
    enforce_max_transfer_size(
        &selected,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("the selection fits");
}

/// Of the selections that fit, the one with the fewest inputs is taken. Thirteen
/// ML-DSA-65 addresses of one Dash do not fit; twelve with one `P2pkh` address of one
/// Dash do, and so would eleven with two `P2pkh` addresses, with as many inputs. A third
/// `P2pkh` address is not needed and not taken.
#[test]
fn should_take_the_fewest_inputs_of_the_selections_that_fit() {
    let platform_version = PlatformVersion::latest();
    let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
    let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
        .iter()
        .map(|address| (*address, DASH))
        .collect();
    candidates.extend((1..=3).map(|byte| (p2pkh(byte), DASH)));
    let amount = 13 * DASH;
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let key_types = ml_dsa_65(&post_quantum);

    let selected = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("a selection that fits");
    assert_eq!(selected.len(), 13, "no more inputs than cover the amount");
    assert_eq!(selected.values().sum::<Credits>(), amount);
    enforce_max_transfer_size(
        &selected,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .expect("the selection fits");
}

/// The selections looked at are described by how many inputs of each kind they take, at
/// most as many as a kind has and as a transition may have in all.
#[test]
fn should_list_every_count_of_each_kind_within_the_input_cap() {
    assert_eq!(counts_per_kind(&[], 16), vec![Vec::<usize>::new()]);
    let counts = counts_per_kind(&[2, 20], 3);
    assert_eq!(
        counts,
        vec![
            vec![0, 0],
            vec![0, 1],
            vec![0, 2],
            vec![0, 3],
            vec![1, 0],
            vec![1, 1],
            vec![1, 2],
            vec![2, 0],
            vec![2, 1],
        ]
    );

    let kinds = candidates_by_witness_kind(
        vec![
            (p2pqkh(1), 9),
            (p2pkh(1), 8),
            (p2pqkh(2), 7),
            (p2pqkh(3), 6),
            (p2pkh(2), 5),
        ],
        &[
            (p2pqkh(1), KeyType::ML_DSA_65),
            (p2pqkh(2), KeyType::SLH_DSA_SHA2_128S),
            (p2pqkh(3), KeyType::ML_DSA_65),
        ]
        .into(),
    );
    assert_eq!(
        kinds,
        vec![
            vec![(p2pqkh(1), 9), (p2pqkh(3), 6)],
            vec![(p2pkh(1), 8), (p2pkh(2), 5)],
            vec![(p2pqkh(2), 7)],
        ],
        "one group per kind, each with its largest balance first"
    );
}

/// A node answers for a limited number of addresses in one query. An account with more
/// candidates than that is asked for in several queries and loses none of them.
#[test]
fn should_ask_for_the_candidates_in_batches_a_node_answers() {
    let limit = PlatformVersion::latest()
        .drive_abci
        .query
        .max_returned_elements as usize;
    let addresses: BTreeSet<PlatformAddress> = (0..=limit)
        .map(|index| {
            let mut hash = [0u8; 20];
            hash[..8].copy_from_slice(&(index as u64).to_be_bytes());
            PlatformAddress::P2pkh(hash)
        })
        .collect();
    assert_eq!(addresses.len(), limit + 1);

    let batches = address_lookup_batches(addresses.clone(), limit);
    assert_eq!(
        batches.iter().map(BTreeSet::len).collect::<Vec<_>>(),
        vec![limit, 1]
    );
    assert_eq!(
        batches.into_iter().flatten().collect::<BTreeSet<_>>(),
        addresses
    );
    assert!(address_lookup_batches(BTreeSet::new(), limit).is_empty());
}

/// A signer that signs for `P2pqkh` addresses only, as the seed signer by itself does.
#[derive(Debug)]
pub(in crate::wallet::platform_addresses) struct SignsP2pqkhOnly;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for SignsP2pqkhOnly {
    async fn sign(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        Err(dpp::ProtocolError::Generic(
            "selection signs nothing".into(),
        ))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        Err(dpp::ProtocolError::Generic(
            "selection signs nothing".into(),
        ))
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        address.is_p2pqkh()
    }
}

/// A wallet's platform address handle on `sdk`, holding the `P2pqkh` addresses its
/// wallet derived at registration, and those addresses.
pub(in crate::wallet::platform_addresses) async fn wallet_on(
    sdk: impl FnOnce(&[PlatformAddress]) -> dash_sdk::Sdk,
) -> (PlatformAddressWallet, Vec<PlatformAddress>) {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet handle");
    let held = wallet.platform().p2pqkh_book().clone();
    let addresses: Vec<PlatformAddress> = held.records().map(|record| record.address()).collect();
    assert!(!addresses.is_empty(), "derived at registration");
    let platform = platform_address_wallet_in(
        Arc::new(sdk(&addresses)),
        Arc::clone(wallet.wallet_manager()),
        wallet_id,
    );
    platform.hold_p2pqkh_addresses(&held);
    (platform, addresses)
}

/// A wallet reopened on a network at protocol version 16, whose SDK has made no proved
/// read yet and is still at its starting version, with its credits at a `P2pqkh` address
/// and the seed signer alone. Automatic selection asks the network, not the SDK's own
/// version, and finds the address; it does not report "available 0 credits".
#[tokio::test]
async fn should_select_a_p2pqkh_input_on_an_sdk_that_has_not_learned_the_networks_version() {
    let (platform, addresses) = wallet_on(|addresses| {
        let mut sdk = cold_mock_sdk_on_network_at(16);
        let mut answer = dash_sdk::query_types::AddressInfos::new();
        for (index, address) in addresses.iter().enumerate() {
            answer.insert(
                *address,
                (index == 0).then_some(AddressInfo {
                    address: *address,
                    nonce: 0,
                    balance: 5 * DASH,
                }),
            );
        }
        futures::executor::block_on(async {
            sdk.mock()
                .expect_fetch_many::<PlatformAddress, AddressInfo, _, dash_sdk::query_types::AddressInfos>(
                    addresses.iter().copied().collect::<BTreeSet<_>>(),
                    Some(answer),
                )
                .await
                .expect("an address lookup expectation");
        });
        sdk
    })
    .await;
    assert!(
        platform.sdk.version().protocol_version
            < POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
        "the SDK's own version is still below the one that brought the addresses"
    );
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();

    let selected = platform
        .auto_select_inputs(
            0,
            &outputs,
            &[AddressFundsFeeStrategyStep::ReduceOutput(0)],
            &SignsP2pqkhOnly,
            None,
        )
        .await
        .expect("the funded address is found and selected");

    assert_eq!(selected, BTreeMap::from([(addresses[0], DASH)]));
}

/// On a network shown below the version that brought `P2pqkh` addresses, for a caller
/// whose own planning version is below it, and on an SDK pinned below it whatever the
/// network runs, none is looked up: the SDKs here answer no lookup, and the selection ends
/// for want of candidates, not on a refused query.
#[tokio::test]
async fn should_look_up_no_p2pqkh_address_where_the_type_does_not_exist() {
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let older = PlatformVersion::get(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION - 1)
        .expect("the version before the addresses");
    let pinned_older_on_network_at_16 = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(older)
        .build()
        .expect("mock sdk");
    pinned_older_on_network_at_16
        .mock_verified_protocol_version(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION)
        .expect("a mock SDK takes a verified version");

    let cases = [
        ("a network at 15", cold_mock_sdk_on_network_at(15), None),
        (
            "a caller planning at 15 on a network at 16",
            cold_mock_sdk_on_network_at(16),
            Some(older),
        ),
        (
            "an SDK pinned at 15 on a network at 16",
            pinned_older_on_network_at_16,
            None,
        ),
    ];
    for (case, sdk, explicit) in cases {
        let (platform, _) = wallet_on(|_| sdk).await;
        let error = platform
            .auto_select_inputs(0, &outputs, &fee_strategy, &SignsP2pqkhOnly, explicit)
            .await
            .expect_err("nothing to select from");
        assert!(
            !matches!(error, PlatformWalletError::Sdk(_)),
            "{case}: {error}"
        );
    }

    assert!(explicit_version_is_below(
        Some(older),
        older.protocol_version + 1
    ));
    assert!(!explicit_version_is_below(
        Some(older),
        older.protocol_version
    ));
    assert!(!explicit_version_is_below(None, u32::MAX));
}

/// A transfer that names a `P2pqkh` address, as an input the caller chose or as an
/// output, is refused on a network that does not have the address type yet, before a
/// nonce is looked up or anything is built: the refusal is the wallet's own (the SDKs
/// here answer no lookup). On a network that has the type the same transfers pass that
/// check, and fail only where the SDK is asked.
#[tokio::test]
async fn should_refuse_a_transfer_that_names_a_p2pqkh_address_until_the_network_has_the_type() {
    let since = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    let to_p2pkh: BTreeMap<_, _> = [(p2pkh(0xEE), DASH)].into();
    let to_p2pqkh: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();
    let transfers = || {
        [
            (
                "an explicit P2PQKH input",
                InputSelection::Explicit([(p2pqkh(1), DASH)].into()),
                to_p2pkh.clone(),
            ),
            (
                "an explicit P2PQKH input with its nonce",
                InputSelection::ExplicitWithNonces([(p2pqkh(1), (1, DASH))].into()),
                to_p2pkh.clone(),
            ),
            (
                "a P2PQKH output of explicit inputs",
                InputSelection::Explicit([(p2pkh(1), DASH)].into()),
                to_p2pqkh.clone(),
            ),
            (
                "a P2PQKH output of automatic selection",
                InputSelection::Auto,
                to_p2pqkh.clone(),
            ),
        ]
    };
    let dormant = |error: &PlatformWalletError| {
        matches!(error, PlatformWalletError::AddressOperation(message)
            if message.contains(&format!("P2PQKH addresses exist from protocol version {since}")))
    };

    for (network, refused) in [(since - 1, true), (since, false)] {
        let (platform, _) = wallet_on(|_| cold_mock_sdk_on_network_at(network)).await;
        for (case, input_selection, outputs) in transfers() {
            let error = platform
                .transfer(
                    0,
                    input_selection,
                    outputs,
                    vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                    None,
                    &SignsP2pqkhOnly,
                )
                .await
                .expect_err("the mock SDK completes no transfer");
            assert_eq!(dormant(&error), refused, "{case} at {network}: {error:?}");
        }
    }
}

/// The `P2pqkh` candidates count from the protocol version that brought the address
/// type; an account without any asks nothing of the network's version.
#[test]
fn should_know_the_protocol_version_p2pqkh_candidates_count_from() {
    assert_eq!(p2pqkh_candidates_since(&BTreeMap::new()), None);
    assert_eq!(
        p2pqkh_candidates_since(&ml_dsa_65(&[p2pqkh(1), p2pqkh(2)])),
        Some(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION)
    );
}

/// A selection that fits is the one the selector makes: the size check takes nothing out
/// of it.
#[test]
fn should_leave_a_selection_that_fits_as_the_selector_made_it() {
    let platform_version = PlatformVersion::latest();
    let candidates = vec![
        (p2pqkh(1), 3 * DASH),
        (p2pkh(1), 2 * DASH),
        (p2pqkh(2), DASH),
    ];
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), 4 * DASH)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let selected = select_auto_inputs_within_limits(
        candidates.clone(),
        &outputs,
        4 * DASH,
        &fee_strategy,
        &ml_dsa_65(&[p2pqkh(1), p2pqkh(2)]),
        platform_version,
    )
    .expect("selects");
    assert_eq!(
        selected,
        select_inputs_reduce_output(
            candidates,
            &outputs,
            4 * DASH,
            &fee_strategy,
            platform_version
        )
        .expect("selects")
    );
}
