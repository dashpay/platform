use super::*;
use crate::wallet::identity::network::{
    identity_create_size_for_inputs, identity_funding_fee_for_inputs, new_identity_keys,
};
use dpp::identity::IdentityPublicKey;
use dpp::version::LATEST_PLATFORM_VERSION;
use key_wallet::Network;

const DASH: Credits = 100_000_000_000;

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

/// The six keys a new identity registers at the latest protocol version: its four post-quantum
/// keys and the two it holds for key exchanges.
fn new_identitys_keys() -> Vec<IdentityPublicKey> {
    new_identity_keys(
        &[0x5A; 64],
        Network::Testnet,
        0,
        LATEST_PLATFORM_VERSION.protocol_version,
    )
    .expect("keys")
    .keys
    .into_iter()
    .map(|key| key.key)
    .collect()
}

/// Eight ML-DSA-65 addresses of 1,000,000,000 credits and a P2PKH one of 990,000,000, for an
/// identity of 7,300,000,000 credits registering the six keys of a new identity: the eight
/// largest balances cover it, but the keys with their proofs of possession and eight
/// ML-DSA-65 witnesses make a registration above 65,535 bytes. Seven of them and the P2PKH
/// address cover it too and fit, the P2PKH address keeping the fee, so that selection is
/// taken, before anything is signed.
#[test]
fn should_take_a_p2pkh_input_for_a_post_quantum_one_when_the_registration_would_not_fit() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_for_inputs = identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version)
        .expect("the fees");
    let create_size = identity_create_size_for_inputs(&keys, None, 0);
    let ml_dsa: Vec<PlatformAddress> = (1..=8).map(p2pqkh).collect();
    let key_types: BTreeMap<PlatformAddress, KeyType> = ml_dsa
        .iter()
        .map(|address| (*address, KeyType::ML_DSA_65))
        .collect();
    let mut candidates: AutoSelectCandidates = ml_dsa
        .iter()
        .map(|address| (*address, 1_000_000_000))
        .collect();
    candidates.push((p2pkh(1), 990_000_000));
    let amount = 7_300_000_000;
    let limit = latest.system_limits.max_state_transition_size as usize;

    let preferred =
        select_identity_funding_inputs(candidates.clone(), amount, &fee_for_inputs, latest)
            .expect("the eight largest balances cover it");
    assert_eq!(preferred.len(), 8);
    assert!(preferred.keys().all(PlatformAddress::is_p2pqkh));
    let too_large = create_size(&preferred, &key_types).expect("a size");
    assert!(too_large > limit, "{too_large}");

    let selected = select_identity_funding_inputs_within_limits(
        candidates.clone(),
        amount,
        &fee_for_inputs,
        |selected| create_size(selected, &key_types),
        &key_types,
        latest,
    )
    .expect("a selection that fits");
    assert!(selected.contains_key(&p2pkh(1)), "{selected:?}");
    let size = create_size(&selected, &key_types).expect("a size");
    assert!(size <= limit, "{size}");
    assert_first_input_pays(
        &selected,
        &candidates,
        amount,
        fee_for_inputs(selected.len()),
    );
}

/// When no choice of the addresses covers the amount and fits, the registration is refused
/// before anything is signed, naming its size and the limit.
#[test]
fn should_refuse_before_signing_when_no_selection_fits() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_for_inputs = identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version)
        .expect("the fees");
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
        9_300_000_000,
        &fee_for_inputs,
        |selected| create_size(selected, &key_types),
        &key_types,
        latest,
    )
    .expect_err("ten ML-DSA-65 inputs are needed, and they do not fit");
    assert!(
        matches!(&error, PlatformWalletError::AddressOperation(message)
            if message.contains("state transition of") && message.contains("65535")),
        "{error:?}"
    );
}

/// The fee the first input keeps is the one at the fee increase the create is submitted
/// with, which Drive applies to the processing before it checks the input can pay: an
/// address that keeps the default fee is refused at 2,000 percent, and one that keeps the
/// raised fee is taken.
#[test]
fn should_keep_the_fee_the_increase_raises_on_the_first_input() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_at = |user_fee_increase| {
        identity_funding_fee_for_inputs(&keys, false, user_fee_increase, latest.protocol_version)
            .expect("the fees")
    };
    let default_fee = fee_at(0)(1);
    let raised_fee = fee_at(2_000)(1);
    assert!(raised_fee > default_fee);
    let amount = DASH;

    let keeps_the_default = vec![(p2pkh(1), amount + default_fee)];
    assert!(
        select_identity_funding_inputs(keeps_the_default.clone(), amount, fee_at(0), latest)
            .is_ok()
    );
    let error = select_identity_funding_inputs(keeps_the_default, amount, fee_at(2_000), latest)
        .expect_err("short of the raised fee");
    assert!(
        matches!(error, PlatformWalletError::AddressOperation(_)),
        "{error:?}"
    );

    let keeps_the_raised = vec![(p2pkh(1), amount + raised_fee)];
    let selected =
        select_identity_funding_inputs(keeps_the_raised.clone(), amount, fee_at(2_000), latest)
            .expect("keeps the raised fee");
    assert_first_input_pays(&selected, &keeps_the_raised, amount, raised_fee);
}

/// Asserts `selected` consumes `amount` and that its first input keeps `fee` of its
/// `balances` entry.
fn assert_first_input_pays(
    selected: &BTreeMap<PlatformAddress, Credits>,
    balances: &[(PlatformAddress, Credits)],
    amount: Credits,
    fee: Credits,
) {
    assert_eq!(selected.values().sum::<Credits>(), amount);
    let (first, consumed) = selected.iter().next().expect("an input");
    let balance = balances
        .iter()
        .find(|(address, _)| address == first)
        .expect("a candidate")
        .1;
    assert!(
        balance - consumed >= fee,
        "the first input {first} keeps {} below the fee {fee}",
        balance - consumed
    );
}

/// The first input, the lowest address, which pays the fee, keeps at least the fee the
/// identity create's estimate gives for the number of inputs taken.
#[test]
fn should_keep_the_fee_on_the_first_input() {
    let balances = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
    let fee_for_inputs = |inputs: usize| 30_000_000 + inputs as Credits * 500_000;
    let amount = 3 * DASH / 2;
    let selected = select_identity_funding_inputs(
        balances.clone(),
        amount,
        fee_for_inputs,
        LATEST_PLATFORM_VERSION,
    )
    .expect("a selection");
    assert_eq!(selected.len(), 2);
    assert_first_input_pays(&selected, &balances, amount, fee_for_inputs(2));
}

/// The address that sorts first cannot pay the fee; the selection leaves it out and the
/// address that can pays, rather than taking the addresses in their order.
#[test]
fn should_pick_an_input_that_can_pay_when_the_first_address_cannot() {
    let fee = 30_000_000;
    let balances = vec![(p2pkh(1), fee / 2), (p2pkh(2), 2 * DASH)];
    let amount = DASH;
    let selected =
        select_identity_funding_inputs(balances.clone(), amount, |_| fee, LATEST_PLATFORM_VERSION)
            .expect("a selection");
    assert!(!selected.contains_key(&p2pkh(1)), "{selected:?}");
    assert_first_input_pays(&selected, &balances, amount, fee);
}

/// The largest balances, taken first, need an address that sorts first and cannot keep the
/// fee, so that selection fails; the selection with each candidate as the paying input is
/// then tried, and the one paid by an address that can keep the fee is taken.
#[test]
fn should_try_each_candidate_as_the_paying_input() {
    let fee = 7 * DASH / 10;
    let balances = vec![
        (p2pkh(1), 3 * DASH / 5),
        (p2pkh(2), 2 * DASH),
        (p2pkh(3), 11 * DASH / 20),
    ];
    let amount = 3 * DASH / 2;
    assert!(
        select_inputs_paying_the_fee_from_the_first_input(
            balances.clone(),
            amount,
            |_| fee,
            LATEST_PLATFORM_VERSION,
        )
        .is_err(),
        "the largest balances first leave the first input short"
    );
    let selected =
        select_identity_funding_inputs(balances.clone(), amount, |_| fee, LATEST_PLATFORM_VERSION)
            .expect("a selection");
    assert_eq!(selected.keys().next(), Some(&p2pkh(2)), "{selected:?}");
    assert_first_input_pays(&selected, &balances, amount, fee);
}

/// When no address can keep the fee after the amount, the selection is refused before
/// anything is signed.
#[test]
fn should_refuse_when_no_input_can_keep_the_fee() {
    let balances = vec![(p2pkh(1), DASH), (p2pkh(2), DASH)];
    let error =
        select_identity_funding_inputs(balances, 2 * DASH, |_| 30_000_000, LATEST_PLATFORM_VERSION)
            .expect_err("nothing is left for the fee");
    assert!(
        matches!(error, PlatformWalletError::AddressOperation(_)),
        "{error:?}"
    );
}
