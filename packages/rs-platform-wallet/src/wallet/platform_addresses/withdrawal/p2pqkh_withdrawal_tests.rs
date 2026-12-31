use super::*;
use crate::{
    test_support::cold_mock_sdk_on_network_at,
    wallet::platform_addresses::{
        archive_reserve::{version_charging_archive_fee, version_without_archive_fee},
        p2pqkh::signer::P2pqkhSeedSigner,
        transfer::p2pqkh_auto_select_tests::{full_wallet_on, wallet_on, SignsP2pqkhOnly},
        P2pqkhAddressBook, P2pqkhAddressBranch, DEFAULT_P2PQKH_KEY_TYPE,
    },
    PaymentDelivery,
};
use dash_sdk::SdkBuilder;
use dpp::{
    state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0,
    version::feature_initial_protocol_versions::POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
};
use key_wallet::{Mnemonic, Network};

const DASH: Credits = 100_000_000_000;

const CORE_FEE_PER_BYTE: u32 = 1;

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

fn post_quantum_balances(count: u8) -> BTreeMap<PlatformAddress, Credits> {
    (1..=count)
        .map(|index| (p2pqkh(index), u64::from(count - index + 1) * DASH))
        .collect()
}

#[tokio::test]
async fn should_work_out_a_size_no_smaller_than_the_signed_withdrawal() {
    let seed = Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("");
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed, Network::Testnet, &[branch])
        .unwrap()
        .into_iter()
        .take(3)
    {
        book.insert_derived(slot, hash).unwrap();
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
    .unwrap();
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
    .unwrap()
    .serialize_to_bytes()
    .unwrap()
    .len();

    assert!(estimated >= signed, "{estimated} < {signed}");
    assert!(
        estimated <= signed + 4 * inputs.len() + 2,
        "{estimated} > {signed} + 14"
    );
}

#[test]
fn should_plan_an_amount_from_no_more_post_quantum_addresses_than_a_withdrawal_holds() {
    let platform_version = version_without_archive_fee();
    let balances = post_quantum_balances(16);
    let key_types = ml_dsa_65(balances.keys());

    let reachable = reachable_selections(
        balances.clone(),
        &key_types,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .unwrap();
    let most = reachable
        .iter()
        .max_by_key(|(inputs, _, _)| inputs.len())
        .unwrap();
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
    .unwrap();
    assert_eq!(plan.inputs.len(), 12);
    assert_eq!(plan.max_withdrawable, held_by_the_twelve - fee);

    let error = plan_withdrawal_of_amount(
        balances,
        &key_types,
        held_by_the_twelve,
        CORE_FEE_PER_BYTE,
        platform_version,
    )
    .unwrap_err();
    std::assert_matches!(
            error,
            PlatformWalletError::WithdrawalAmountOutOfRange { max, .. }
                if max == held_by_the_twelve - fee);
}

#[test]
fn should_take_a_p2pkh_address_beside_the_post_quantum_ones_that_fit() {
    let platform_version = PlatformVersion::latest();
    let mut balances = post_quantum_balances(13);
    balances.insert(p2pkh(1), DASH / 2);
    let key_types = ml_dsa_65(balances.keys());

    let reachable =
        reachable_selections(balances, &key_types, CORE_FEE_PER_BYTE, platform_version).unwrap();
    let (most, _, _) = reachable
        .iter()
        .max_by_key(|(_, covered, _)| *covered)
        .unwrap();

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
    .unwrap();
    assert_eq!(
        reachable.iter().map(|(inputs, _, _)| inputs.len()).max(),
        Some(16)
    );
}

#[test]
fn should_leave_out_a_larger_address_whose_witness_takes_the_room_of_smaller_ones() {
    let platform_version = version_without_archive_fee();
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
    .unwrap();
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
    .unwrap();

    let fee = AddressCreditWithdrawalTransition::estimate_min_fee(12, false, platform_version);
    assert_eq!(plan.inputs.len(), 12);
    assert!(!plan.inputs.contains_key(&slh_dsa));
    assert_eq!(plan.inputs.values().sum::<Credits>(), amount);
    assert_eq!(plan.max_withdrawable, 12 * DASH - fee);
}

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

    let plan = everything(12).unwrap();
    assert_eq!(plan.inputs.len(), 12);
    assert_eq!(plan.max_withdrawable, plan.net_withdrawable);

    let message = everything(13).unwrap_err().to_string();
    assert!(
        message.contains("13 of its 13 inputs are post-quantum addresses")
            && message.contains(&format!(
                "above the limit of {}",
                platform_version.system_limits.max_state_transition_size
            )),
        "{message}"
    );
}

#[test]
fn should_not_guess_the_size_of_an_input_without_a_key_type() {
    let error = withdrawal_size_with_full_witnesses(
        &BTreeMap::from([(p2pqkh(1), DASH)]),
        &BTreeMap::new(),
        CORE_FEE_PER_BYTE,
        PlatformVersion::latest(),
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("no witness of a known size"),
        "{error}"
    );
}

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
            .unwrap();
    });
}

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
        .unwrap();
    let funded = BTreeMap::from([(addresses[0], 5 * DASH)]);
    let version = platform.sdk.version();
    let size = withdrawal_size_with_full_witnesses(
        &funded,
        &ml_dsa_65(funded.keys()),
        CORE_FEE_PER_BYTE,
        version,
    )
    .unwrap();
    let fee = withdrawal_fee(1, size, version);
    assert_eq!(
        everything.inputs,
        BTreeMap::from([(addresses[0], 5 * DASH - fee)])
    );
    assert_eq!(everything.net_withdrawable, 5 * DASH - fee);

    let preflight = platform
        .preflight_withdrawal_with_signer(0, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly)
        .await
        .unwrap();
    assert_eq!(preflight.inputs, everything.inputs);
    assert_eq!(preflight.fee_strategy, everything.fee_strategy);

    let amount = platform
        .preflight_withdrawal_amount_with_signer(0, 2 * DASH, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly)
        .await
        .unwrap();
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
        } = AddressWitness::unsigned_placeholder(&p2pqkh(1), Some(KeyType::ML_DSA_65)).unwrap()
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

#[tokio::test]
async fn should_refuse_an_automatic_withdrawal_whose_signer_stores_a_public_key() {
    let (wallet, _) = full_wallet_on(|addresses| {
        let mut sdk = cold_mock_sdk_on_network_at(16);
        answer_funding_the_first(&mut sdk, addresses);
        answer_funding_the_first(&mut sdk, &addresses[..1]);
        sdk
    })
    .await;

    let error = wallet
        .platform()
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
        .unwrap_err();

    assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        error
            .to_string()
            .contains("asked Platform to store an input's public key"),
        "{error}"
    );
}

/// A withdrawal whose plan would keep more for the fee than the limit is refused before
/// anything is signed, with the fee it would keep. At the limit it goes on to its signer.
#[tokio::test]
async fn should_refuse_a_withdrawal_above_its_fee_limit_before_signing() {
    let (wallet, addresses) = full_wallet_on(|addresses| {
        let mut sdk = cold_mock_sdk_on_network_at(16);
        answer_funding_the_first(&mut sdk, addresses);
        answer_funding_the_first(&mut sdk, &addresses[..1]);
        sdk
    })
    .await;
    let platform = wallet.platform();
    let fee = platform
        .plan_withdrawal(0, Some(DASH), CORE_FEE_PER_BYTE, &SignsP2pqkhOnly, None)
        .await
        .unwrap()
        .estimated_fee;
    let withdraw = |inputs: InputSelection, limit: Option<Credits>| {
        platform.withdraw_within_fee_limit(
            0,
            inputs,
            CoreScript::new_p2pkh([7; 20]),
            CORE_FEE_PER_BYTE,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            limit,
            None,
            &SignsP2pqkhOnly,
        )
    };

    let refusal = withdraw(InputSelection::AutoForAmount(DASH), Some(fee - 1))
        .await
        .unwrap_err();
    assert!(
        matches!(
            refusal,
            PlatformWalletError::AddressFeeAboveLimit { fee_credits, max_fee_credits }
                if fee_credits == fee && max_fee_credits == fee - 1
        ),
        "{refusal}"
    );
    assert_eq!(refusal.payment_delivery(), crate::PaymentDelivery::NotSent);

    // At the limit the withdrawal is built, and fails where this signer signs nothing.
    let passed = withdraw(InputSelection::AutoForAmount(DASH), Some(fee))
        .await
        .unwrap_err();
    assert!(
        passed.to_string().contains("selection signs nothing"),
        "{passed}"
    );

    // The wallet plans no fee for inputs the caller named, so it holds no limit for them.
    let named = withdraw(
        InputSelection::Explicit(BTreeMap::from([(addresses[0], DASH)])),
        Some(fee),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(named, PlatformWalletError::InvalidParameter(_)),
        "{named}"
    );
}

#[tokio::test]
async fn should_plan_no_p2pqkh_input_where_the_type_does_not_exist() {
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
            .plan_withdrawal(0, None, CORE_FEE_PER_BYTE, &SignsP2pqkhOnly, explicit)
            .await
            .unwrap_err();
        std::assert_matches!(&error, PlatformWalletError::AddressOperation(message)
                if message == "No funded addresses available for withdrawal",
            "{case}: {error}");
    }
}

#[tokio::test]
async fn should_refuse_a_named_p2pqkh_input_where_the_type_does_not_exist() {
    let since = POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION;
    let (wallet, addresses) = full_wallet_on(|_| cold_mock_sdk_on_network_at(since - 1)).await;
    for inputs in [
        InputSelection::Explicit([(addresses[0], DASH)].into()),
        InputSelection::ExplicitWithNonces([(addresses[0], (1, DASH))].into()),
    ] {
        let error = wallet
            .platform()
            .withdraw(
                0,
                inputs,
                CoreScript::new_p2pkh([7; 20]),
                CORE_FEE_PER_BYTE,
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                None,
                &SignsP2pqkhOnly,
            )
            .await
            .unwrap_err();
        std::assert_matches!(
            &error,
            PlatformWalletError::Sdk(dash_sdk::Error::ProtocolVersionNotActive { required, .. })
                if *required == POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION,
            "{error}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}

/// Seven or more `P2pqkh` inputs are charged more for their bytes than the estimate by the number
/// of inputs leaves spare.
#[test]
fn should_leave_the_archive_fee_on_the_input_that_pays_for_a_withdrawal() {
    let version = version_charging_archive_fee();
    for count in [1, 7, 12] {
        let balances = post_quantum_balances(count);
        let key_types = ml_dsa_65(balances.keys());
        let size =
            withdrawal_size_with_full_witnesses(&balances, &key_types, CORE_FEE_PER_BYTE, &version)
                .unwrap() as Credits;
        let fee =
            AddressCreditWithdrawalTransition::estimate_min_fee(count.into(), false, &version)
                + size * version.fee_version.archive.transaction_credit_per_byte;
        let held: Credits = balances.values().sum();

        let everything = reserve_withdrawal_fee_on_largest_input(
            balances.clone(),
            &key_types,
            CORE_FEE_PER_BYTE,
            &version,
        )
        .unwrap();
        let amount = plan_withdrawal_of_amount(
            balances.clone(),
            &key_types,
            held - fee,
            CORE_FEE_PER_BYTE,
            &version,
        )
        .unwrap();
        for plan in [everything, amount] {
            assert_eq!(plan.estimated_fee, fee);
            assert_eq!(plan.net_withdrawable, held - fee);
            assert_eq!(plan.max_withdrawable, held - fee);
            let [AddressFundsFeeStrategyStep::DeductFromInput(payer)] = plan.fee_strategy[..]
            else {
                panic!("one input pays");
            };
            let (payer, spent) = plan.inputs.iter().nth(payer.into()).unwrap();
            assert_eq!(balances[payer] - spent, fee);
        }
    }
}
