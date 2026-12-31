use super::*;
use crate::{
    test_support::{
        cold_mock_sdk_on_network_at, pinned_mock_sdk_on_network_at, platform_wallet_with_sdk,
        prelude::*, test_platform_wallet_manager_with, P2pqkhStoringTestPersister,
    },
    wallet::{
        identity::network::{identity_create_size_for_inputs, new_identity_keys},
        platform_addresses::{
            archive_reserve::version_without_archive_fee, p2pqkh::signer::P2pqkhSeedSigner,
            P2pqkhAddressBranch, WithP2pqkhSigner, DEFAULT_P2PQKH_KEY_TYPE,
        },
    },
    PaymentDelivery,
};
use dash_sdk::{platform::address_sync::AddressFunds, SdkBuilder};
use dpp::{
    consensus::{basic::BasicError, ConsensusError},
    state_transition::{
        address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0,
        identity_create_from_addresses_transition::{
            methods::IdentityCreateFromAddressesTransitionMethodsV0,
            IdentityCreateFromAddressesTransition,
        },
    },
    version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
};
use key_wallet::Mnemonic;
use simple_signer::signer::SimpleSigner;

const DASH: Credits = 100_000_000_000;

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn seed() -> zeroize::Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("")
}

fn book(count: usize) -> P2pqkhAddressBook {
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed(), Network::Testnet, &[branch])
        .unwrap()
        .into_iter()
        .take(count)
    {
        book.insert_derived(slot, hash).unwrap();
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
    .unwrap()
    .keys;
    let mut identity_signer = SimpleSigner::default();
    for key in &keys {
        identity_signer.add_identity_public_key_with_private_key_bytes(
            key.key.clone(),
            key.private_key.to_vec(),
        );
    }
    let identity = fixtures::identity(
        Default::default(),
        keys.iter()
            .map(|key| (key.key.id(), key.key.clone()))
            .collect(),
    );
    let output = Some((p2pqkh(0xEE), DASH / 10));

    let estimated = identity_create_size_for_inputs(identity.public_keys().values(), output, 7)(
        &inputs, &key_types,
    )
    .unwrap();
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
    .unwrap()
    .serialize_to_bytes()
    .unwrap()
    .len();

    assert!(estimated >= signed, "{estimated} < {signed}");
    assert!(
        estimated <= signed + 4 * inputs.len(),
        "{estimated} > {signed} + 12"
    );
    // Six keys and their proofs of possession: the composite MASTER key (2,001 + 3,405
    // bytes), the ML-DSA-44 HIGH key (1,312 + 2,420), two ML-DSA-65 keys (1,952 + 3,309
    // each), the ML-KEM key an exchange is written to (1,233, no proof) and the P-384 key
    // that signs exchanges (49 + 96); three ML-DSA-65 witnesses of some 5,261 bytes each.
    let keys_and_proofs = 2_001 + 3_405 + 1_312 + 2_420 + 2 * (1_952 + 3_309) + 1_233 + 49 + 96;
    let witnesses = 3 * 5_261;
    assert!(
        signed > keys_and_proofs + witnesses && signed < keys_and_proofs + witnesses + 1_000,
        "{signed}"
    );
}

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
    .unwrap()
    .unwrap();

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
    .unwrap()
    .serialize_to_bytes()
    .unwrap()
    .len();

    assert!(estimated >= signed, "{estimated} < {signed}");
    assert!(
        estimated <= signed + 4 * inputs.len(),
        "{estimated} > {signed} + 12"
    );
    assert!(signed > 3 * 5_261 && signed < 3 * 5_400, "{signed}");
}

#[test]
fn should_refuse_a_selection_of_more_post_quantum_inputs_than_a_transition_holds() {
    let platform_version = PlatformVersion::latest();
    let addresses: Vec<PlatformAddress> = (1..=16).map(p2pqkh).collect();
    let key_types = ml_dsa_65(&addresses);
    let check = |count: usize| {
        let (inputs, outputs, fee_strategy) = transfer_of(addresses.iter().copied(), count);
        enforce_max_address_inputs(&inputs, platform_version).unwrap();
        enforce_max_transfer_size(
            &inputs,
            &outputs,
            &fee_strategy,
            &key_types,
            platform_version,
        )
    };

    check(1).unwrap();
    check(12).unwrap();
    let error = check(13).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("13 of its 13 inputs are post-quantum addresses")
            && message.contains(&format!(
                "above the limit of {}",
                platform_version.system_limits.max_state_transition_size
            )),
        "{message}"
    );

    let legacy: Vec<PlatformAddress> = (1..=16).map(p2pkh).collect();
    let (inputs, outputs, fee_strategy) = transfer_of(legacy.iter().copied(), 16);
    enforce_max_transfer_size(
        &inputs,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap();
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
    .unwrap();
}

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
            .unwrap()
            .unwrap(),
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
            .unwrap(),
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
    let other_account = P2pqkhAddressBranch::new(1, DEFAULT_P2PQKH_KEY_TYPE).slot(0);
    book.insert_derived(other_account, [0x77; 32]).unwrap();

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
    ) -> Result<BinaryData, dpp::ProtocolError> {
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

#[test]
fn should_offer_only_what_the_signer_can_sign_for() {
    let book = book(3);
    let post_quantum = p2pqkh_addresses_of_account(&book, 0);
    let legacy: BTreeSet<PlatformAddress> = [p2pkh(1), p2pkh(2)].into();
    let seed_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let candidates_of = |signer: &dyn Fn() -> (BTreeSet<PlatformAddress>, BTreeMap<_, _>)| signer();

    let none = auto_select_tests::NullSigner;
    let (candidates, key_types) = candidates_of(&|| {
        auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &none)
    });
    assert_eq!(candidates, legacy);
    assert!(key_types.is_empty());

    let (candidates, key_types) = candidates_of(&|| {
        auto_select_candidate_addresses(legacy.clone(), post_quantum.clone(), &seed_signer)
    });
    assert_eq!(
        candidates,
        post_quantum.iter().map(|(address, _)| *address).collect()
    );
    assert_eq!(key_types.len(), 3);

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

    let earlier = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &self::book(2));
    let (_, key_types) = candidates_of(&|| {
        auto_select_candidate_addresses(BTreeSet::new(), post_quantum.clone(), &earlier)
    });
    assert_eq!(key_types.len(), 2);
}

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
    .unwrap();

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
    .unwrap();

    candidates.pop();
    let error = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("13 of its 13 inputs are post-quantum addresses"),
        "{error}"
    );
}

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

    let preferred = select_inputs_reduce_output(
        candidates.clone(),
        &outputs,
        amount,
        &fee_strategy,
        &ArchiveReserve::none(),
        platform_version,
    )
    .unwrap();
    assert!(preferred.contains_key(&slh_dsa));
    enforce_max_transfer_size(
        &preferred,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap_err();

    let selected = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap();
    assert_eq!(selected.keys().copied().collect::<Vec<_>>(), ml_dsa);
    assert_eq!(selected.values().sum::<Credits>(), amount);
}

#[test]
fn should_find_a_selection_whose_first_input_can_pay_the_fee() {
    let platform_version = version_without_archive_fee();
    const MILLION: Credits = 1_000_000;
    let post_quantum: Vec<PlatformAddress> = (1..=13).map(p2pqkh).collect();
    let (cannot_pay, pays, small) = (p2pkh(0x01), p2pkh(0x50), p2pkh(0xF0));
    let mut candidates: Vec<(PlatformAddress, Credits)> = post_quantum
        .iter()
        .map(|address| (*address, DASH))
        .collect();
    candidates.extend([
        (pays, 900 * MILLION),
        (cannot_pay, 100 * MILLION),
        (small, 90 * MILLION),
    ]);
    let amount = 12 * DASH + 850 * MILLION;
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), amount)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::DeductFromInput(0)];
    let key_types = ml_dsa_65(&post_quantum);

    // What the selector prefers is the thirteen post-quantum inputs, which do not fit.
    let preferred = select_inputs_deduct_from_input(
        candidates.clone(),
        &outputs,
        amount,
        &fee_strategy,
        &ArchiveReserve::none(),
        platform_version,
    )
    .unwrap();
    assert_eq!(preferred.keys().filter(|a| a.is_p2pqkh()).count(), 13);

    let selected = select_auto_inputs_within_limits(
        candidates,
        &outputs,
        amount,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap();

    assert_eq!(selected.keys().filter(|a| a.is_p2pqkh()).count(), 12);
    assert!(selected.contains_key(&pays) && selected.contains_key(&small));
    assert!(!selected.contains_key(&cannot_pay));
    assert_eq!(selected.keys().next(), Some(&pays));
    assert_eq!(selected.values().sum::<Credits>(), amount);
    enforce_max_transfer_size(
        &selected,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap();
}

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
    .unwrap();
    assert_eq!(selected.len(), 13);
    assert_eq!(selected.values().sum::<Credits>(), amount);
    enforce_max_transfer_size(
        &selected,
        &outputs,
        &fee_strategy,
        &key_types,
        platform_version,
    )
    .unwrap();
}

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
        ]
    );
}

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
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, dpp::ProtocolError> {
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

/// The addresses of [`full_wallet_on`], for a test that sends nothing: a send needs the wallet
/// they are a part of.
pub(in crate::wallet::platform_addresses) async fn wallet_on(
    sdk: impl FnOnce(&[PlatformAddress]) -> dash_sdk::Sdk,
) -> (PlatformAddressWallet, Vec<PlatformAddress>) {
    let (wallet, addresses) = full_wallet_on(sdk).await;
    (wallet.platform().clone(), addresses)
}

/// A wallet holding `P2pqkh` addresses, on the SDK `sdk` makes for them.
pub(in crate::wallet::platform_addresses) async fn full_wallet_on(
    sdk: impl FnOnce(&[PlatformAddress]) -> dash_sdk::Sdk,
) -> (PlatformWallet, Vec<PlatformAddress>) {
    let (manager, wallet_id) =
        test_platform_wallet_manager_with(Arc::new(P2pqkhStoringTestPersister)).await;
    let registered = manager.registered_wallet(&wallet_id).await;
    let held = registered.platform().p2pqkh_book().clone();
    let addresses: Vec<PlatformAddress> = held.records().map(|record| record.address()).collect();
    assert!(!addresses.is_empty());
    let wallet = platform_wallet_with_sdk(
        Arc::clone(registered.wallet_manager()),
        wallet_id,
        sdk(&addresses),
    )
    .await;
    wallet.platform().hold_p2pqkh_addresses(&held);
    (wallet, addresses)
}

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
                .unwrap();
        });
        sdk
    })
    .await;
    assert!(
        platform.sdk.version().protocol_version
            < POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION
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
        .unwrap();

    assert_eq!(selected, BTreeMap::from([(addresses[0], DASH)]));
}

#[tokio::test]
async fn should_look_up_no_p2pqkh_address_where_the_type_does_not_exist() {
    let outputs: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();
    let fee_strategy = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let older =
        PlatformVersion::get(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION - 1).unwrap();
    let pinned_older_on_network_at_16 = SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(older)
        .build()
        .unwrap();
    pinned_older_on_network_at_16
        .mock_verified_protocol_version(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION)
        .unwrap();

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
            .unwrap_err();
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
/// output, or a `P2pqsh` address as an output, is refused on a network that does not have
/// the address types yet, before a nonce is looked up or anything is built: the refusal is
/// the wallet's own (the SDKs here answer no lookup), it says which protocol version the
/// network lacks, and it says that nothing was sent. On a network that has the types the
/// same transfers pass that check, and fail only where the SDK is asked.
#[tokio::test]
async fn should_refuse_a_transfer_that_names_a_post_quantum_address_until_the_network_has_the_type()
{
    let since = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    let to_p2pkh: BTreeMap<_, _> = [(p2pkh(0xEE), DASH)].into();
    let to_p2pqkh: BTreeMap<_, _> = [(p2pqkh(0xEE), DASH)].into();
    let to_p2pqsh: BTreeMap<_, _> = [(PlatformAddress::P2pqsh([0xEE; 32]), DASH)].into();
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
                "an explicit P2PQSH input",
                InputSelection::Explicit([(PlatformAddress::P2pqsh([1; 32]), DASH)].into()),
                to_p2pkh.clone(),
            ),
            (
                "an explicit P2PQSH input with its nonce",
                InputSelection::ExplicitWithNonces(
                    [(PlatformAddress::P2pqsh([1; 32]), (1, DASH))].into(),
                ),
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
            (
                "a P2PQSH output of explicit inputs",
                InputSelection::Explicit([(p2pkh(1), DASH)].into()),
                to_p2pqsh.clone(),
            ),
            (
                "a P2PQSH output of automatic selection",
                InputSelection::Auto,
                to_p2pqsh.clone(),
            ),
        ]
    };
    let dormant = |error: &PlatformWalletError| {
        matches!(
            error,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive {
                required,
                pinned: false,
                ..
            }) if *required == since
        ) && error.payment_delivery() == PaymentDelivery::NotSent
    };

    for (network, refused) in [(since - 1, true), (since, false)] {
        let (wallet, _) = full_wallet_on(|_| cold_mock_sdk_on_network_at(network)).await;
        for (case, input_selection, outputs) in transfers() {
            let error = wallet
                .platform()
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

/// An SDK pinned below the version of the post-quantum addresses, on a network that runs it.
fn mock_sdk_pinned_before_the_type_on_network_at(network: u32) -> dash_sdk::Sdk {
    let before = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION - 1;
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .with_version(PlatformVersion::get(before).expect("a known version"))
        .build()
        .expect("mock sdk");
    sdk.mock_verified_protocol_version(network)
        .expect("a mock SDK takes a verified version");
    sdk
}

/// From the protocol version that credits the post-quantum address types alone, a transfer to
/// a `P2pkh` or `P2sh` address is refused before anything is built, with the consensus error a
/// node gives it, and as not sent. The network's version decides, whatever this SDK's own is:
/// one that has learned it, one that has not yet, and one pinned below it.
#[tokio::test]
async fn should_refuse_a_transfer_to_an_address_type_no_longer_credited_as_not_sent() {
    let since = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    type SdkOnNetworkAt = fn(u32) -> dash_sdk::Sdk;
    let sdks: [(&str, SdkOnNetworkAt); 3] = [
        (
            "pinned at the latest version",
            pinned_mock_sdk_on_network_at,
        ),
        ("cold", cold_mock_sdk_on_network_at),
        (
            "pinned before the type",
            mock_sdk_pinned_before_the_type_on_network_at,
        ),
    ];
    for destination in [p2pkh(0xEE), PlatformAddress::P2sh([0xEE; 20])] {
        let input_selections: [fn() -> InputSelection; 3] = [
            || InputSelection::Auto,
            || InputSelection::Explicit([(p2pkh(1), DASH)].into()),
            || InputSelection::ExplicitWithNonces([(p2pkh(1), (1, DASH))].into()),
        ];
        for input_selection in input_selections {
            for (sdk_case, sdk_on) in sdks {
                // Before the network has the type, the same transfer is not refused for its
                // destination.
                let (earlier, _) = full_wallet_on(|_| cold_mock_sdk_on_network_at(since - 1)).await;
                let error = earlier
                    .platform()
                    .transfer(
                        0,
                        input_selection(),
                        [(destination, DASH)].into(),
                        vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                        None,
                        &SignsP2pqkhOnly,
                    )
                    .await
                    .expect_err("the mock SDK completes no transfer");
                assert!(
                    !matches!(
                        error.consensus_error(),
                        Some(ConsensusError::BasicError(
                            BasicError::DeprecatedPlatformAddressTypeError(_)
                        ))
                    ),
                    "{destination} before the type: {error:?}"
                );

                let (wallet, _) = full_wallet_on(|_| sdk_on(since)).await;
                let error = wallet
                    .platform()
                    .transfer(
                        0,
                        input_selection(),
                        [(destination, DASH)].into(),
                        vec![AddressFundsFeeStrategyStep::ReduceOutput(0)],
                        None,
                        &SignsP2pqkhOnly,
                    )
                    .await
                    .expect_err("the address type is not credited");
                assert!(
                    matches!(
                        error.consensus_error(),
                        Some(ConsensusError::BasicError(
                            BasicError::DeprecatedPlatformAddressTypeError(refused)
                        )) if refused.address() == &destination
                    ),
                    "{destination}, an SDK {sdk_case}: {error:?}"
                );
                assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            }
        }
    }
}

#[test]
fn should_know_the_protocol_version_p2pqkh_candidates_count_from() {
    assert_eq!(p2pqkh_candidates_since(&BTreeMap::new()), None);
    assert_eq!(
        p2pqkh_candidates_since(&ml_dsa_65(&[p2pqkh(1), p2pqkh(2)])),
        Some(POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION)
    );
}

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
    .unwrap();
    assert_eq!(
        selected,
        select_inputs_reduce_output(
            candidates,
            &outputs,
            4 * DASH,
            &fee_strategy,
            &ArchiveReserve::none(),
            platform_version
        )
        .unwrap()
    );
}
