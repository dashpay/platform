//! What a transfer leaves for its fee where Platform charges for its bytes.

use super::*;
use crate::wallet::platform_addresses::archive_reserve::version_charging_archive_fee;

const DEDUCT: [AddressFundsFeeStrategyStep; 1] = [AddressFundsFeeStrategyStep::DeductFromInput(0)];
const REDUCE: [AddressFundsFeeStrategyStep; 1] = [AddressFundsFeeStrategyStep::ReduceOutput(0)];
const AMOUNT: Credits = 1_000_000_000;

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn outputs(amount: Credits) -> BTreeMap<PlatformAddress, Credits> {
    BTreeMap::from([(p2pqkh(0xEE), amount)])
}

fn key_types(balances: &[(PlatformAddress, Credits)]) -> BTreeMap<PlatformAddress, KeyType> {
    balances
        .iter()
        .filter(|(address, _)| address.is_p2pqkh())
        .map(|(address, _)| (*address, KeyType::ML_DSA_65))
        .collect()
}

fn select(
    balances: &[(PlatformAddress, Credits)],
    amount: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    version: &PlatformVersion,
) -> Result<BTreeMap<PlatformAddress, Credits>, PlatformWalletError> {
    select_auto_inputs_within_limits(
        balances.to_vec(),
        &outputs(amount),
        amount,
        fee_strategy,
        &key_types(balances),
        version,
    )
}

/// What the network asks the paying row for before the archive fee, and the archive fee of the
/// bytes, which it charges on top of that.
fn fee_with_bytes(
    selected: &BTreeMap<PlatformAddress, Credits>,
    amount: Credits,
    fee_strategy: &[AddressFundsFeeStrategyStep],
    version: &PlatformVersion,
) -> Credits {
    let balances: Vec<_> = selected.iter().map(|(a, c)| (*a, *c)).collect();
    let size = selected_transfer_size(
        selected,
        &outputs(amount),
        fee_strategy,
        &key_types(&balances),
        version,
    )
    .unwrap() as Credits;
    transfer_admission_reserve(selected.keys(), outputs(amount).keys(), version)
        + size * version.fee_version.archive.transaction_credit_per_byte
}

#[test]
fn should_leave_the_archive_fee_on_the_first_input_of_every_kind_of_selection() {
    let version = version_charging_archive_fee();
    for balances in [
        vec![(p2pkh(1), 2 * AMOUNT)],
        vec![(p2pqkh(1), 2 * AMOUNT)],
        vec![(p2pkh(1), 2 * AMOUNT), (p2pkh(2), 2 * AMOUNT)],
        vec![(p2pqkh(1), 2 * AMOUNT), (p2pqkh(2), 2 * AMOUNT)],
        vec![(p2pkh(1), 2 * AMOUNT), (p2pqkh(2), 2 * AMOUNT)],
    ] {
        let held: Credits = balances.iter().map(|(_, balance)| balance).sum();
        let everything: BTreeMap<_, _> = balances.iter().copied().collect();
        // What is left after the amount is the fee, to the credit. Two inputs are both needed.
        let amount = held - fee_with_bytes(&everything, held, &DEDUCT, &version);
        let selected = select(&balances, amount, &DEDUCT, &version).unwrap();
        assert_eq!(selected.len(), balances.len());
        let (first, spent) = selected.first_key_value().unwrap();
        assert!(everything[first] - spent >= fee_with_bytes(&selected, amount, &DEDUCT, &version));

        // Credits that cover the estimate and not the bytes are refused, where the same
        // transfer is made while no archive fee is charged.
        select(&balances, amount + 100_000, &DEDUCT, &version).unwrap_err();
        let mut without = version.clone();
        without.dpp.methods.archive_fee = None;
        select(&balances, amount + 100_000, &DEDUCT, &without).unwrap();
    }
}

#[test]
fn should_leave_no_archive_fee_where_none_is_charged() {
    for number in [11, 14, 15] {
        let version = PlatformVersion::get(number).unwrap();
        let fee = transfer_admission_reserve([&p2pkh(1)], outputs(AMOUNT).keys(), version);
        let balances = [(p2pkh(1), AMOUNT + fee)];
        let selected = select(&balances, AMOUNT, &DEDUCT, version).unwrap();
        assert_eq!(selected, BTreeMap::from([(p2pkh(1), AMOUNT)]));
        select(&balances, AMOUNT + 1, &DEDUCT, version).unwrap_err();
    }
}

#[test]
fn should_take_smaller_witnesses_when_the_largest_balances_cannot_pay_for_their_own() {
    let version = version_charging_archive_fee();
    let balances = [
        (p2pqkh(1), 55_000_000),
        (p2pkh(1), 50_000_000),
        (p2pkh(2), 50_000_000),
        (p2pqkh(2), 10_000_000),
    ];
    let amount = 71_000_000;
    let archive = ArchiveReserve::new(
        &balances,
        |inputs| {
            selected_transfer_size(
                inputs,
                &outputs(amount),
                &DEDUCT,
                &key_types(&balances),
                &version,
            )
        },
        &version,
    )
    .unwrap();
    select_inputs_deduct_from_input(
        balances.to_vec(),
        &outputs(amount),
        amount,
        &DEDUCT,
        &archive,
        &version,
    )
    .unwrap_err();

    let selected = select(&balances, amount, &DEDUCT, &version).unwrap();
    assert_eq!(
        selected.keys().copied().collect::<Vec<_>>(),
        [p2pkh(1), p2pkh(2)]
    );
    assert!(
        50_000_000 - selected[&p2pkh(1)] >= fee_with_bytes(&selected, amount, &DEDUCT, &version)
    );
}

#[test]
fn should_refuse_an_output_that_cannot_absorb_the_archive_fee() {
    let version = version_charging_archive_fee();
    let balances = [(p2pqkh(1), AMOUNT)];
    let fee = fee_with_bytes(
        &BTreeMap::from([(p2pqkh(1), 40_000_000)]),
        40_000_000,
        &REDUCE,
        &version,
    );
    select(&balances, fee, &REDUCE, &version).unwrap();
    let error = select(&balances, fee - 1, &REDUCE, &version).unwrap_err();
    assert!(
        error.to_string().contains("cannot absorb estimated fee"),
        "{error}"
    );
}

#[test]
fn should_count_named_inputs_at_the_least_their_witnesses_can_take() {
    let version = version_charging_archive_fee();
    let least = |inputs: &BTreeMap<PlatformAddress, Credits>, version: &PlatformVersion| {
        let balances: Vec<_> = inputs.iter().map(|(a, c)| (*a, *c)).collect();
        least_archive_fee(
            inputs,
            &outputs(AMOUNT),
            &REDUCE,
            &key_types(&balances),
            version,
        )
        .unwrap()
    };
    let full = |inputs: &BTreeMap<PlatformAddress, Credits>| {
        fee_with_bytes(inputs, AMOUNT, &REDUCE, &version)
            - transfer_admission_reserve(inputs.keys(), outputs(AMOUNT).keys(), &version)
    };
    let per_byte = version.fee_version.archive.transaction_credit_per_byte;
    let classic = BTreeMap::from([(p2pkh(1), AMOUNT)]);
    let post_quantum = BTreeMap::from([(p2pqkh(1), AMOUNT)]);

    // Four bytes of nonce apart.
    assert_eq!(least(&classic, &version), full(&classic) - 4 * per_byte);
    // An ML-DSA-65 signature without its 1,952-byte public key.
    let (least_pq, full_pq) = (least(&post_quantum, &version), full(&post_quantum));
    assert!(least_pq > 3_309 * per_byte && least_pq < full_pq - 1_952 * per_byte);
    assert_eq!(least(&post_quantum, PlatformVersion::get(15).unwrap()), 0);
}
