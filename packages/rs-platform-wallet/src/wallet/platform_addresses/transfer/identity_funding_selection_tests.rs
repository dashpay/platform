use super::*;
use crate::{
    test_support::prelude::*,
    wallet::identity::network::{
        identity_create_size_for_inputs, identity_funding_counted_archive_for_inputs,
        identity_funding_fee_for_inputs, identity_funding_fee_for_selection, new_identity_keys,
    },
};
use dpp::state_transition::identity_create_from_addresses_transition::IdentityCreateFromAddressesTransition;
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

/// The archive fee of the registration's bytes the estimate does not count, where the version
/// charges one: those of witnesses larger than the P2PKH one the estimate takes each input for.
fn uncounted_archive(
    keys: &[IdentityPublicKey],
    size: usize,
    input_count: usize,
    version: &PlatformVersion,
) -> Credits {
    if version.dpp.methods.archive_fee.is_none() {
        return 0;
    }
    let counted = IdentityCreateFromAddressesTransition::estimated_transaction_bytes_for_keys(
        keys,
        input_count,
    )
    .unwrap();
    (size as Credits).saturating_sub(counted)
        * version.fee_version.archive.transaction_credit_per_byte
}

/// The first input keeps the estimate for its number of inputs, which already counts the
/// archive fee of P2PKH inputs, and on top of it the archive fee of the bytes a `P2pqkh`
/// witness adds beyond those, and nothing more where no archive fee is charged.
#[test]
fn should_keep_the_archive_fee_only_of_the_witness_bytes_the_estimate_does_not_count() {
    let keys = new_identitys_keys();
    let create_size = identity_create_size_for_inputs(&keys, None, 0);
    let candidates = vec![(p2pkh(1), DASH), (p2pqkh(2), DASH)];
    let key_types = BTreeMap::from([(p2pqkh(2), KeyType::ML_DSA_65)]);
    let charging = LATEST_PLATFORM_VERSION;
    assert!(charging.dpp.methods.archive_fee.is_some());
    let before = PlatformVersion::get(15).unwrap();
    assert!(before.dpp.methods.archive_fee.is_none());
    for version in [charging, before] {
        let fee_for_inputs =
            identity_funding_fee_for_inputs(&keys, false, 0, version.protocol_version).unwrap();
        let counted_archive =
            identity_funding_counted_archive_for_inputs(&keys, version.protocol_version).unwrap();
        let kept = identity_funding_fee_for_selection(
            &fee_for_inputs,
            &counted_archive,
            &create_size,
            &candidates,
            &key_types,
            version.protocol_version,
        )
        .unwrap();
        assert_eq!(kept(&vec![(p2pkh(1), DASH)]), fee_for_inputs(1));
        for inputs in [vec![(p2pqkh(2), DASH)], candidates.clone()] {
            let size = create_size(&inputs.iter().copied().collect(), &key_types).unwrap();
            let uncounted = uncounted_archive(&keys, size, inputs.len(), version);
            assert_eq!(version.dpp.methods.archive_fee.is_some(), uncounted > 0);
            assert_eq!(kept(&inputs), fee_for_inputs(inputs.len()) + uncounted);
        }
    }
}

/// P2PKH inputs, which the estimate counts with their witnesses, keep exactly the estimate,
/// with or without an output, at any fee increase and for any number of inputs.
#[test]
fn should_keep_exactly_the_estimate_for_p2pkh_inputs_in_every_shape() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let counted_archive =
        identity_funding_counted_archive_for_inputs(&keys, latest.protocol_version).unwrap();
    let key_types = BTreeMap::new();
    for output in [None, Some((p2pkh(0xEE), DASH))] {
        for user_fee_increase in [0, 2_000] {
            let fee_for_inputs = identity_funding_fee_for_inputs(
                &keys,
                output.is_some(),
                user_fee_increase,
                latest.protocol_version,
            )
            .unwrap();
            let create_size = identity_create_size_for_inputs(&keys, output, user_fee_increase);
            for input_count in 1..=4u8 {
                let candidates: AutoSelectCandidates =
                    (1..=input_count).map(|byte| (p2pkh(byte), DASH)).collect();
                let kept = identity_funding_fee_for_selection(
                    &fee_for_inputs,
                    &counted_archive,
                    &create_size,
                    &candidates,
                    &key_types,
                    latest.protocol_version,
                )
                .unwrap();
                assert_eq!(
                    kept(&candidates),
                    fee_for_inputs(candidates.len()),
                    "{input_count} inputs, output {output:?}, increase {user_fee_increase}"
                );
            }
        }
    }
}

/// Where the archive fee is charged, a `P2pqkh` address holding the identity's credits and the
/// estimate for one input, but not the archive fee of the witness bytes the estimate does not
/// count, is refused before anything is signed, while a P2PKH address holding as much is taken.
#[test]
fn should_refuse_a_p2pqkh_input_that_keeps_the_estimate_but_not_its_witness_archive_fee() {
    let latest = LATEST_PLATFORM_VERSION;
    let keys = new_identitys_keys();
    let fee_for_inputs =
        identity_funding_fee_for_inputs(&keys, false, 0, latest.protocol_version).unwrap();
    let counted_archive =
        identity_funding_counted_archive_for_inputs(&keys, latest.protocol_version).unwrap();
    let create_size = identity_create_size_for_inputs(&keys, None, 0);
    let key_types = BTreeMap::from([(p2pqkh(2), KeyType::ML_DSA_65)]);
    let amount = DASH;
    let select = |address: PlatformAddress, balance: Credits| {
        let candidates = vec![(address, balance)];
        let kept = identity_funding_fee_for_selection(
            &fee_for_inputs,
            &counted_archive,
            &create_size,
            &candidates,
            &key_types,
            latest.protocol_version,
        )
        .unwrap();
        select_identity_funding_inputs_within_limits(
            candidates,
            amount,
            kept,
            |selected| create_size(selected, &key_types),
            &key_types,
            latest,
        )
    };
    let size = create_size(&BTreeMap::from([(p2pqkh(2), amount)]), &key_types).unwrap();
    let uncounted = uncounted_archive(&keys, size, 1, latest);

    let selected = select(p2pkh(1), amount + fee_for_inputs(1)).unwrap();
    assert_eq!(selected, BTreeMap::from([(p2pkh(1), amount)]));
    let error = select(p2pqkh(2), amount + fee_for_inputs(1)).unwrap_err();
    assert_matches!(error, PlatformWalletError::AddressOperation(_));
    let error = select(p2pqkh(2), amount + fee_for_inputs(1) + uncounted - 1).unwrap_err();
    assert_matches!(error, PlatformWalletError::AddressOperation(_));
    let selected = select(p2pqkh(2), amount + fee_for_inputs(1) + uncounted).unwrap();
    assert_eq!(selected, BTreeMap::from([(p2pqkh(2), amount)]));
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
