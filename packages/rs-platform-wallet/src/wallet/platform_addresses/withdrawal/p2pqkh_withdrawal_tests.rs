use super::*;
use crate::test_support::cold_mock_sdk_on_network_at;
use crate::wallet::platform_addresses::p2pqkh::signer::P2pqkhSeedSigner;
use crate::wallet::platform_addresses::transfer::p2pqkh_auto_select_tests::{
    wallet_on, SignsP2pqkhOnly,
};
use crate::wallet::platform_addresses::{
    P2pqkhAddressBook, P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE,
};
use dash_sdk::SdkBuilder;
use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
use dpp::version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
use key_wallet::{Mnemonic, Network};

/// One Dash, in credits.
const DASH: Credits = 100_000_000_000;

const CORE_FEE_PER_BYTE: u32 = 1;

// key-wallet's `derivation_hardened` test mnemonic
const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn ml_dsa_65<'a>(
    addresses: impl IntoIterator<Item = &'a PlatformAddress>,
) -> BTreeMap<PlatformAddress, KeyType> {
    addresses
        .into_iter()
        .filter(|address| address.is_p2pqkh())
        .map(|address| (*address, KeyType::ML_DSA_65))
        .collect()
}

/// `count` `P2pqkh` addresses, the first holding the most: `count` Dash, down to one.
fn post_quantum_balances(count: u8) -> BTreeMap<PlatformAddress, Credits> {
    (1..=count)
        .map(|index| (p2pqkh(index), u64::from(count - index + 1) * DASH))
        .collect()
}

/// The size worked out before signing is never below the size of the withdrawal the seed
/// signer then makes, and above it only by the bytes a small nonce saves.
#[tokio::test]
async fn should_work_out_a_size_no_smaller_than_the_signed_withdrawal() {
    let seed = Mnemonic::from_phrase(MNEMONIC)
        .expect("valid mnemonic")
        .to_seed("");
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed, Network::Testnet, &[branch])
        .expect("derives")
        .into_iter()
        .take(3)
    {
        book.insert_derived(slot, hash).expect("a new address");
    }
    let signer = P2pqkhSeedSigner::new(&seed, Network::Testnet, &book);
    let key_types: BTreeMap<PlatformAddress, KeyType> = book
        .records()
        .map(|record| (record.address(), record.slot.branch.key_type))
        .collect();
    let inputs: BTreeMap<PlatformAddress, Credits> =
        key_types.keys().map(|address| (*address, DASH)).collect();
    let platform_version = PlatformVersion::latest();

    let estimated = withdrawal_size_with_full_witnesses(
        &inputs,
        &key_types,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect("a size");
    let signed = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (1, *credits)))
            .collect(),
        None,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        CORE_FEE_PER_BYTE,
        Pooling::Never,
        CoreScript::new_p2sh([7; 20]),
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
    // Four bytes of nonce an input, and the two bytes a P2SH script is shorter by.
    assert!(
        estimated <= signed + 4 * inputs.len() + 2,
        "{estimated} > {signed} + 14"
    );
}

/// At the latest protocol version a withdrawal holds twelve ML-DSA-65 inputs and not
/// thirteen, where the input cap would allow sixteen. The limit is dpp's, read from the
/// version tables, so this pins the count and fails when the limit moves. The most an
/// amount may be is what the twelve largest hold.
#[test]
fn should_plan_an_amount_from_no_more_post_quantum_addresses_than_a_withdrawal_holds() {
    let platform_version = PlatformVersion::latest();
    let balances = post_quantum_balances(16);
    let key_types = ml_dsa_65(balances.keys());

    let reachable = reachable_selections(
        balances.clone(),
        &key_types,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect("selections");
    let most = reachable
        .iter()
        .max_by_key(|(inputs, _, _)| inputs.len())
        .expect("a selection");
    assert_eq!(
        most.0,
        (1..=12u8)
            .map(|index| (p2pqkh(index), u64::from(17 - index) * DASH))
            .collect::<Vec<_>>()
    );

    let held_by_the_twelve = most.1;
    let fee = AddressCreditWithdrawalTransition::estimate_min_fee(12, false, platform_version);
    let plan = plan_withdrawal_of_amount(
        balances.clone(),
        &key_types,
        held_by_the_twelve - fee,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect("the most the twelve can give");
    assert_eq!(plan.inputs.len(), 12);
    assert_eq!(plan.max_withdrawable, held_by_the_twelve - fee);

    let error = plan_withdrawal_of_amount(
        balances,
        &key_types,
        held_by_the_twelve,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect_err("more than one withdrawal holds");
    assert!(
        matches!(
            error,
            PlatformWalletError::WithdrawalAmountOutOfRange { max, .. }
                if max == held_by_the_twelve - fee
        ),
        "{error}"
    );
}

/// A `P2pkh` address is still taken beside as many `P2pqkh` addresses as fit, and sixteen
/// `P2pkh` addresses, the input cap, are all taken.
#[test]
fn should_take_a_p2pkh_address_beside_the_post_quantum_ones_that_fit() {
    let platform_version = PlatformVersion::latest();
    let mut balances = post_quantum_balances(13);
    balances.insert(p2pkh(1), DASH / 2);
    let key_types = ml_dsa_65(balances.keys());

    let reachable = reachable_selections(balances, &key_types, CORE_FEE_PER_BYTE, platform_version)
        .expect("selections");
    let (most, _, _) = reachable
        .iter()
        .max_by_key(|(_, covered, _)| *covered)
        .expect("a selection");

    assert_eq!(most.len(), 13);
    assert_eq!(most.iter().filter(|(a, _)| a.is_p2pqkh()).count(), 12);
    assert_eq!(most.last(), Some(&(p2pkh(1), DASH / 2)));
    assert!(!most.contains(&(p2pqkh(13), DASH)));

    let legacy: BTreeMap<PlatformAddress, Credits> =
        (1..=16).map(|index| (p2pkh(index), DASH)).collect();
    let reachable = reachable_selections(
        legacy,
        &BTreeMap::new(),
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect("selections");
    assert_eq!(
        reachable.iter().map(|(inputs, _, _)| inputs.len()).max(),
        Some(16)
    );
}

/// An SLH-DSA witness is half as large again as an ML-DSA-65 one, so the largest address
/// being an SLH-DSA one must not cost the withdrawal a twelfth ML-DSA-65 input: with 1.1
/// Dash at an SLH-DSA address and one Dash at each of twelve ML-DSA-65 addresses, 11.8
/// Dash is withdrawn from the twelve, which fit together where eleven and the SLH-DSA one
/// do not, and the ceiling is what the twelve give.
#[test]
fn should_leave_out_a_larger_address_whose_witness_takes_the_room_of_smaller_ones() {
    let platform_version = PlatformVersion::latest();
    let slh_dsa = p2pqkh(100);
    let mut balances: BTreeMap<PlatformAddress, Credits> =
        (1..=12).map(|index| (p2pqkh(index), DASH)).collect();
    let mut key_types = ml_dsa_65(balances.keys());
    balances.insert(slh_dsa, DASH + DASH / 10);
    key_types.insert(slh_dsa, KeyType::SLH_DSA_SHA2_128S);

    let with_the_slh_dsa_one: BTreeMap<PlatformAddress, Credits> = balances
        .iter()
        .filter(|(address, _)| **address != p2pqkh(12))
        .map(|(address, balance)| (*address, *balance))
        .collect();
    let size = withdrawal_size_with_full_witnesses(
        &with_the_slh_dsa_one,
        &key_types,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect("a size");
    assert!(
        validate_state_transition_size(size as u64, platform_version).is_err(),
        "eleven ML-DSA-65 inputs and an SLH-DSA one fit in {size} bytes"
    );

    let amount = 11 * DASH + 8 * (DASH / 10);
    let plan = plan_withdrawal_of_amount(
        balances,
        &key_types,
        amount,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .expect("the twelve ML-DSA-65 addresses cover it");

    let fee = AddressCreditWithdrawalTransition::estimate_min_fee(12, false, platform_version);
    assert_eq!(plan.inputs.len(), 12);
    assert!(!plan.inputs.contains_key(&slh_dsa));
    assert_eq!(plan.inputs.values().sum::<Credits>(), amount);
    assert_eq!(plan.max_withdrawable, 12 * DASH - fee);
}

/// A withdrawal of everything takes every funded address or none: twelve ML-DSA-65
/// addresses are withdrawn from, thirteen are refused with the size and the count, not
/// trimmed to the twelve that fit.
#[test]
fn should_refuse_to_withdraw_everything_from_more_post_quantum_addresses_than_fit() {
    let platform_version = PlatformVersion::latest();
    let everything = |count: u8| {
        let balances = post_quantum_balances(count);
        let key_types = ml_dsa_65(balances.keys());
        reserve_withdrawal_fee_on_largest_input(
            balances,
            &key_types,
            CORE_FEE_PER_BYTE,
            platform_version,
        )
    };

    let plan = everything(12).expect("twelve fit");
    assert_eq!(plan.inputs.len(), 12);
    assert_eq!(plan.max_withdrawable, plan.net_withdrawable);

    let message = everything(13).expect_err("thirteen do not fit").to_string();
    assert!(
        message.contains("13 of its 13 inputs are post-quantum addresses")
            && message.contains(&format!(
                "above the limit of {}",
                platform_version.system_limits.max_state_transition_size
            )),
        "{message}"
    );
}

/// A selected input whose witness size the address does not show is an internal error,
/// not a size of zero: a `P2pqkh` address without its key type.
#[test]
fn should_not_guess_the_size_of_an_input_without_a_key_type() {
    let error = withdrawal_size_with_full_witnesses(
        &BTreeMap::from([(p2pqkh(1), DASH)]),
        &BTreeMap::new(),
        CORE_FEE_PER_BYTE,
        PlatformVersion::latest(),
    )
    .expect_err("no key type, no size");
    assert!(
        error.to_string().contains("no witness of a known size"),
        "{error}"
    );
}

/// A funded `P2pqkh` address on `sdk`'s answer to the lookup of `addresses`: the first
/// holds five Dash, the others nothing.
fn answer_funding_the_first(sdk: &mut dash_sdk::Sdk, addresses: &[PlatformAddress]) {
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
}

/// A wallet on a network at protocol version 16, whose SDK has made no proved read yet,
/// with its credits at a `P2pqkh` address and a signer that signs for it: the withdrawal
/// of everything and the withdrawal of an amount are both planned from that address, and
/// the preflight with the signer gives the plan the spend makes.
#[tokio::test]
async fn should_plan_a_withdrawal_from_a_p2pqkh_address_the_signer_can_sign_for() {
    let (platform, addresses) = wallet_on(|addresses| {
        let mut sdk = cold_mock_sdk_on_network_at(16);
        answer_funding_the_first(&mut sdk, addresses);
        sdk
    })
    .await;

    let everything = platform
        .plan_withdrawal(0, None, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly, None)
        .await
        .expect("the funded address is found");
    let fee = AddressCreditWithdrawalTransition::estimate_min_fee(1, false, platform.sdk.version());
    assert_eq!(
        everything.inputs,
        BTreeMap::from([(addresses[0], 5 * DASH - fee)])
    );
    assert_eq!(everything.net_withdrawable, 5 * DASH - fee);

    let preflight = platform
        .preflight_withdrawal_with_signer(0, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly)
        .await
        .expect("the same plan");
    assert_eq!(preflight.inputs, everything.inputs);
    assert_eq!(preflight.fee_strategy, everything.fee_strategy);

    let amount = platform
        .preflight_withdrawal_amount_with_signer(0, 2 * DASH, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly)
        .await
        .expect("an amount of it");
    assert_eq!(amount.inputs, BTreeMap::from([(addresses[0], 2 * DASH)]));
    assert_eq!(amount.max_withdrawable, 5 * DASH - fee);
}

/// A signer for `P2pqkh` addresses whose every witness asks Platform to store the
/// input's public key.
#[derive(Debug)]
struct StoresItsPublicKeys;

#[async_trait::async_trait]
impl Signer<PlatformAddress> for StoresItsPublicKeys {
    async fn sign(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        Ok(dpp::platform_value::BinaryData::new(vec![1; 65]))
    }

    async fn sign_create_witness(
        &self,
        _: &PlatformAddress,
        _: &[u8],
    ) -> Result<AddressWitness, dpp::ProtocolError> {
        let AddressWitness::P2pqkh {
            key_type,
            public_key,
            signature,
            ..
        } = AddressWitness::unsigned_placeholder(&p2pqkh(1), Some(KeyType::ML_DSA_65))
            .expect("a witness of the full size")
        else {
            unreachable!("a P2pqkh address has a P2pqkh witness");
        };
        Ok(AddressWitness::P2pqkh {
            key_type,
            public_key,
            signature,
            store_public_key: true,
        })
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        address.is_p2pqkh()
    }
}

/// The plan of an automatic withdrawal leaves the fee-source input the fee without the
/// cost of storing a public key, so a signer that asks Platform to store one is refused
/// when it signs: the withdrawal ends as not sent, with the reason, and not as a fee the
/// network found too low.
#[tokio::test]
async fn should_refuse_an_automatic_withdrawal_whose_signer_stores_a_public_key() {
    let (platform, _) = wallet_on(|addresses| {
        let mut sdk = cold_mock_sdk_on_network_at(16);
        answer_funding_the_first(&mut sdk, addresses);
        answer_funding_the_first(&mut sdk, &addresses[..1]);
        sdk
    })
    .await;

    let error = platform
        .withdraw(
            0,
            InputSelection::Auto,
            CoreScript::new_p2pkh([7; 20]),
            CORE_FEE_PER_BYTE,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            None,
            &StoresItsPublicKeys,
        )
        .await
        .expect_err("a stored key is not paid for");

    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(
        error
            .to_string()
            .contains("asked Platform to store an input's public key"),
        "{error}"
    );
}

/// On a network shown below the version that brought `P2pqkh` addresses, for a caller
/// whose own planning version is below it, and on an SDK pinned below it whatever the
/// network runs, none is looked up: the SDKs here answer no lookup, and the plan ends for
/// want of candidates, not on a refused query.
#[tokio::test]
async fn should_plan_no_p2pqkh_input_where_the_type_does_not_exist() {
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
            .plan_withdrawal(0, None, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly, explicit)
            .await
            .expect_err("nothing to withdraw from");
        assert!(
            matches!(&error, PlatformWalletError::AddressOperation(message)
                if message == "No funded addresses available for withdrawal"),
            "{case}: {error}"
        );
    }
}
