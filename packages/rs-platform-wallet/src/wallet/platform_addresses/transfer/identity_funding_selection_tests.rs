use super::*;
use crate::{
    test_support::prelude::*,
    wallet::identity::network::{
        identity_create_size_for_inputs, identity_funding_fee_for_inputs, new_identity_keys,
    },
};
use dpp::version::LATEST_PLATFORM_VERSION;

const DASH: Credits = 100_000_000_000;

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn new_identitys_keys() -> Vec<IdentityPublicKey> {
    new_identity_keys(
        &[0x5A; 64],
        Network::Testnet,
        0,
        LATEST_PLATFORM_VERSION.protocol_version,
    )
    .unwrap()
    .keys
    .into_iter()
    .map(|key| key.key)
    .collect()
}

/// Nine ML-DSA-65 inputs make a registration of the six keys larger than a state transition
/// may be; eight still fit, since the key that signs exchanges is a 49 byte P-384 key.
#[test]
fn should_take_a_p2pkh_input_for_a_post_quantum_one_when_the_registration_would_not_fit() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_for_inputs =
        identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version).unwrap();
    let create_size = identity_create_size_for_inputs(&keys, None, 0);
    let ml_dsa: Vec<PlatformAddress> = (1..=9).map(p2pqkh).collect();
    let key_types: BTreeMap<PlatformAddress, KeyType> = ml_dsa
        .iter()
        .map(|address| (*address, KeyType::ML_DSA_65))
        .collect();
    let mut candidates: AutoSelectCandidates = ml_dsa
        .iter()
        .map(|address| (*address, 1_000_000_000))
        .collect();
    candidates.push((p2pkh(1), 990_000_000));
    let amount = 8_250_000_000;
    let limit = latest.system_limits.max_state_transition_size as usize;

    let preferred = select_identity_funding_inputs(
        candidates.clone(),
        amount,
        by_count(&fee_for_inputs),
        latest,
    )
    .unwrap();
    assert_eq!(preferred.len(), 9);
    assert!(preferred.keys().all(PlatformAddress::is_p2pqkh));
    let too_large = create_size(&preferred, &key_types).unwrap();
    assert!(too_large > limit, "{too_large}");

    let selected = select_identity_funding_inputs_within_limits(
        candidates.clone(),
        amount,
        by_count(&fee_for_inputs),
        |selected| create_size(selected, &key_types),
        &key_types,
        latest,
    )
    .unwrap();
    assert!(selected.contains_key(&p2pkh(1)), "{selected:?}");
    let size = create_size(&selected, &key_types).unwrap();
    assert!(size <= limit, "{size}");
    assert_first_input_pays(
        &selected,
        &candidates,
        amount,
        fee_for_inputs(selected.len()),
    );
}

#[test]
fn should_refuse_before_signing_when_no_selection_fits() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_for_inputs = by_count(
        identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version).unwrap(),
    );
    let create_size = identity_create_size_for_inputs(&keys, None, 0);
    let ml_dsa: Vec<PlatformAddress> = (1..=10).map(p2pqkh).collect();
    let key_types: BTreeMap<PlatformAddress, KeyType> = ml_dsa
        .iter()
        .map(|address| (*address, KeyType::ML_DSA_65))
        .collect();
    let candidates: AutoSelectCandidates = ml_dsa
        .iter()
        .map(|address| (*address, 1_000_000_000))
        .collect();

    let error = select_identity_funding_inputs_within_limits(
        candidates,
        9_250_000_000,
        &fee_for_inputs,
        |selected| create_size(selected, &key_types),
        &key_types,
        latest,
    )
    .unwrap_err();
    assert_matches!(&error, PlatformWalletError::AddressOperation(message)
            if message.contains("state transition of") && message.contains("65535"));
}

#[test]
fn should_keep_the_fee_the_increase_raises_on_the_first_input() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_at = |user_fee_increase| {
        identity_funding_fee_for_inputs(&keys, false, user_fee_increase, latest.protocol_version)
            .unwrap()
    };
    let default_fee = fee_at(0)(1);
    let raised_fee = fee_at(2_000)(1);
    assert!(raised_fee > default_fee);
    let amount = DASH;

    let keeps_the_default = vec![(p2pkh(1), amount + default_fee)];
    assert!(select_identity_funding_inputs(
        keeps_the_default.clone(),
        amount,
        by_count(fee_at(0)),
        latest
    )
    .is_ok());
    let error =
        select_identity_funding_inputs(keeps_the_default, amount, by_count(fee_at(2_000)), latest)
            .unwrap_err();
    assert_matches!(error, PlatformWalletError::AddressOperation(_));

    let keeps_the_raised = vec![(p2pkh(1), amount + raised_fee)];
    let selected = select_identity_funding_inputs(
        keeps_the_raised.clone(),
        amount,
        by_count(fee_at(2_000)),
        latest,
    )
    .unwrap();
    assert_first_input_pays(&selected, &keeps_the_raised, amount, raised_fee);
}

fn by_count(fee: impl Fn(usize) -> Credits) -> impl Fn(&AutoSelectCandidates) -> Credits {
    move |inputs| fee(inputs.len())
}

fn assert_first_input_pays(
    selected: &BTreeMap<PlatformAddress, Credits>,
    balances: &[(PlatformAddress, Credits)],
    amount: Credits,
    fee: Credits,
) {
    assert_eq!(selected.values().sum::<Credits>(), amount);
    let (first, consumed) = selected.iter().next().unwrap();
    let balance = balances
        .iter()
        .find(|(address, _)| address == first)
        .unwrap()
        .1;
    assert!(
        balance - consumed >= fee,
        "the first input {first} keeps {} below the fee {fee}",
        balance - consumed
    );
}

#[test]
fn should_keep_the_fee_on_the_first_input() {
    let balances = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
    let fee_for_inputs = |inputs: usize| 30_000_000 + inputs as Credits * 500_000;
    let amount = 3 * DASH / 2;
    let selected = select_identity_funding_inputs(
        balances.clone(),
        amount,
        by_count(fee_for_inputs),
        LATEST_PLATFORM_VERSION,
    )
    .unwrap();
    assert_eq!(selected.len(), 2);
    assert_first_input_pays(&selected, &balances, amount, fee_for_inputs(2));
}

#[test]
fn should_pick_an_input_that_can_pay_when_the_first_address_cannot() {
    let fee = 30_000_000;
    let balances = vec![(p2pkh(1), fee / 2), (p2pkh(2), 2 * DASH)];
    let amount = DASH;
    let selected =
        select_identity_funding_inputs(balances.clone(), amount, |_| fee, LATEST_PLATFORM_VERSION)
            .unwrap();
    assert!(!selected.contains_key(&p2pkh(1)), "{selected:?}");
    assert_first_input_pays(&selected, &balances, amount, fee);
}

#[test]
fn should_try_each_candidate_as_the_paying_input() {
    let fee = 7 * DASH / 10;
    let balances = vec![
        (p2pkh(1), 3 * DASH / 5),
        (p2pkh(2), 2 * DASH),
        (p2pkh(3), 11 * DASH / 20),
    ];
    let amount = 3 * DASH / 2;
    assert!(select_inputs_paying_the_fee_from_the_first_input(
        balances.clone(),
        amount,
        |_| fee,
        LATEST_PLATFORM_VERSION,
    )
    .is_err());
    let selected =
        select_identity_funding_inputs(balances.clone(), amount, |_| fee, LATEST_PLATFORM_VERSION)
            .unwrap();
    assert_eq!(selected.keys().next(), Some(&p2pkh(2)));
    assert_first_input_pays(&selected, &balances, amount, fee);
}

#[test]
fn should_refuse_when_no_input_can_keep_the_fee() {
    let balances = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
    let error =
        select_identity_funding_inputs(balances, 2 * DASH, |_| 30_000_000, LATEST_PLATFORM_VERSION)
            .unwrap_err();
    assert_matches!(error, PlatformWalletError::AddressOperation(_));
}
