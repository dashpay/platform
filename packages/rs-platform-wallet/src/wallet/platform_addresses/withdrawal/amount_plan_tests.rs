use super::*;

/// One Dash in credits.
const DASH: Credits = 100_000_000_000;
const CORE_FEE_PER_BYTE: u32 = 1;

fn addr(first_byte: u8) -> PlatformAddress {
    let mut bytes = [0u8; 20];
    bytes[0] = first_byte;
    PlatformAddress::P2pkh(bytes)
}

fn fee_for(input_count: usize) -> Credits {
    AddressCreditWithdrawalTransition::estimate_min_fee(
        input_count,
        false,
        PlatformVersion::latest(),
    )
}

fn min_input_amount() -> Credits {
    PlatformVersion::latest()
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount
}

fn balances<const N: usize>(entries: [(u8, Credits); N]) -> BTreeMap<PlatformAddress, Credits> {
    entries
        .into_iter()
        .map(|(byte, balance)| (addr(byte), balance))
        .collect()
}

fn plan(
    balances: &BTreeMap<PlatformAddress, Credits>,
    amount: Credits,
) -> Result<WithdrawalPlan, PlatformWalletError> {
    plan_withdrawal_of_amount(
        balances.clone(),
        &BTreeMap::new(),
        amount,
        CORE_FEE_PER_BYTE,
        PlatformVersion::latest(),
    )
}

/// What the chain requires of any plan: the inputs add up to the amount,
/// each is at least the per-input minimum and at most the address holds,
/// there are no more than the protocol allows, and the address the fee
/// strategy points at keeps the fee.
fn assert_plan_is_valid(
    plan: &WithdrawalPlan,
    balances: &BTreeMap<PlatformAddress, Credits>,
    amount: Credits,
) {
    let platform_version = PlatformVersion::latest();
    assert_eq!(plan.net_withdrawable, amount);
    assert_eq!(plan.inputs.values().sum::<Credits>(), amount);
    assert!(
        plan.inputs.len() <= platform_version.dpp.state_transitions.max_address_inputs as usize
    );
    assert_eq!(plan.estimated_fee, fee_for(plan.inputs.len()));
    for (address, planned) in &plan.inputs {
        assert!(*planned >= min_input_amount(), "{address} gives {planned}");
        assert!(*planned <= balances[address], "{address} gives {planned}");
    }
    let [AddressFundsFeeStrategyStep::DeductFromInput(index)] = plan.fee_strategy.as_slice() else {
        panic!(
            "expected one DeductFromInput step, got {:?}",
            plan.fee_strategy
        );
    };
    let (fee_source, planned) = plan
        .inputs
        .iter()
        .nth(*index as usize)
        .expect("the fee strategy points at a planned input");
    assert!(balances[fee_source] - planned >= plan.estimated_fee);
    assert_eq!(
        balances[fee_source],
        *balances.values().max().expect("balances are not empty"),
        "the fee comes from the largest address"
    );
}

#[test]
fn should_draw_five_from_the_two_largest_of_four_three_and_one() {
    // The largest address sorts last, so the fee strategy has to find it.
    let balances = balances([(1, DASH), (2, 3 * DASH), (9, 4 * DASH)]);

    let plan = plan(&balances, 5 * DASH).expect("4 + 3 covers 5 and the fee");

    assert_eq!(
        plan.inputs,
        BTreeMap::from([(addr(2), 3 * DASH), (addr(9), 2 * DASH)])
    );
    assert_eq!(
        plan.fee_strategy,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(1)]
    );
    assert_plan_is_valid(&plan, &balances, 5 * DASH);
}

#[test]
fn should_use_one_address_when_it_covers_the_amount() {
    let balances = balances([(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);

    let plan = plan(&balances, DASH).expect("the largest address covers 1");

    assert_eq!(plan.inputs, BTreeMap::from([(addr(1), DASH)]));
    assert_plan_is_valid(&plan, &balances, DASH);
}

#[test]
fn should_plan_the_ceiling_like_a_withdrawal_of_everything() {
    let balances = balances([(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);
    let everything = reserve_withdrawal_fee_on_largest_input(
        balances.clone(),
        &BTreeMap::new(),
        CORE_FEE_PER_BYTE,
        PlatformVersion::latest(),
    )
    .expect("the account can withdraw everything");

    let plan = plan(&balances, everything.net_withdrawable).expect("the ceiling is reachable");

    assert_eq!(plan.inputs, everything.inputs);
    assert_eq!(plan.fee_strategy, everything.fee_strategy);
    assert_eq!(plan.estimated_fee, everything.estimated_fee);
    assert_eq!(plan.max_withdrawable, everything.net_withdrawable);
    assert_eq!(plan.min_withdrawable, everything.min_withdrawable);
}

#[test]
fn should_refuse_an_amount_outside_the_range_with_both_bounds() {
    let balances = balances([(1, 4 * DASH), (2, 3 * DASH), (3, DASH)]);
    let min = min_withdrawal_amount_for(CORE_FEE_PER_BYTE, PlatformVersion::latest());
    let max = 8 * DASH - fee_for(3);

    for requested in [min - 1, max + 1] {
        let err = plan(&balances, requested).expect_err("the amount is out of range");
        assert!(
            matches!(
                err,
                PlatformWalletError::WithdrawalAmountOutOfRange { requested: r, min: lo, max: hi }
                    if r == requested && lo == min && hi == max
            ),
            "unexpected error for {requested}: {err:?}"
        );
    }
    assert_plan_is_valid(&plan(&balances, min).expect("the minimum"), &balances, min);
    assert_plan_is_valid(&plan(&balances, max).expect("the ceiling"), &balances, max);
}

#[test]
fn should_keep_the_largest_input_at_the_minimum_when_the_rest_of_the_amount_is_smaller() {
    // Two equal addresses and an amount just over one of them: the rest of
    // the amount is half the per-input minimum, too small to be an input.
    let balances = balances([(1, DASH), (2, DASH)]);
    let amount = DASH + min_input_amount() / 2;

    let plan = plan(&balances, amount).expect("two addresses cover the amount");

    assert_eq!(
        plan.inputs,
        BTreeMap::from([
            (addr(1), min_input_amount()),
            (addr(2), DASH - min_input_amount() / 2),
        ])
    );
    assert_plan_is_valid(&plan, &balances, amount);
}

#[test]
fn should_use_no_more_addresses_than_one_transition_may_spend() {
    let platform_version = PlatformVersion::latest();
    let max_inputs = platform_version.dpp.state_transitions.max_address_inputs as usize;
    let balances: BTreeMap<PlatformAddress, Credits> = (0..max_inputs as u8 + 4)
        .map(|byte| (addr(byte), DASH))
        .collect();
    let max = max_inputs as Credits * DASH - fee_for(max_inputs);

    let plan_at_max = plan(&balances, max).expect("the largest addresses cover the ceiling");
    assert_eq!(plan_at_max.inputs.len(), max_inputs);
    assert_plan_is_valid(&plan_at_max, &balances, max);

    let err = plan(&balances, max + 1).expect_err("more would need another input");
    assert!(matches!(
        err,
        PlatformWalletError::WithdrawalAmountOutOfRange { max: hi, .. } if hi == max
    ));
}

#[test]
fn should_leave_out_an_address_that_adds_more_fee_than_it_holds() {
    let small = min_input_amount();
    assert!(
        fee_for(2) - fee_for(1) > small,
        "the test needs an input to cost more than the per-input minimum"
    );
    let balances = balances([(1, 4 * DASH), (2, small)]);
    let max = 4 * DASH - fee_for(1);

    let plan = plan(&balances, max).expect("the large address alone reaches the ceiling");

    assert_eq!(plan.max_withdrawable, max);
    assert_eq!(plan.inputs.len(), 1);
    assert_plan_is_valid(&plan, &balances, max);
}

#[test]
fn should_report_the_same_ceiling_for_the_full_balance_as_for_an_amount() {
    let small = min_input_amount();
    assert!(
        fee_for(2) - fee_for(1) > small,
        "the test needs an input to cost more than the per-input minimum"
    );
    let balances = balances([(1, 4 * DASH), (2, small)]);
    let ceiling = 4 * DASH - fee_for(1);

    let everything = reserve_withdrawal_fee_on_largest_input(
        balances.clone(),
        &BTreeMap::new(),
        CORE_FEE_PER_BYTE,
        PlatformVersion::latest(),
    )
    .expect("the account can withdraw everything");
    let amount = plan(&balances, ceiling).expect("the ceiling can be withdrawn");

    // Withdrawing everything spends both addresses and nets less than
    // the large one alone, but the ceiling it reports is the account's.
    assert_eq!(everything.inputs.len(), 2);
    assert_eq!(everything.net_withdrawable, 4 * DASH + small - fee_for(2));
    assert_eq!(everything.max_withdrawable, ceiling);
    assert_eq!(amount.max_withdrawable, ceiling);
}

#[test]
fn should_say_the_largest_address_cannot_hold_the_fee() {
    // Together the two cover the fee, but neither can hold it back and
    // still give the per-input minimum.
    let each = fee_for(1) + min_input_amount() - 1;
    let balances = balances([(1, each), (2, each)]);

    let err = plan(&balances, min_input_amount()).expect_err("no address can hold the fee");

    assert!(
        matches!(&err, PlatformWalletError::AddressOperation(reason)
            if reason.starts_with("Cannot reserve the withdrawal fee")),
        "unexpected error: {err:?}"
    );
}

#[test]
fn should_report_insufficient_balance_when_no_amount_can_be_withdrawn() {
    // The only address cannot hold the fee back and still give the minimum.
    let balances = balances([(1, min_input_amount() + fee_for(1) - 1)]);

    let err = plan(&balances, DASH).expect_err("nothing can be withdrawn");

    assert!(
        matches!(err, PlatformWalletError::AddressOperation(_)),
        "unexpected error: {err:?}"
    );
}

/// The ceiling is the most one withdrawal may reserve, which from protocol
/// version 16 is the largest output plus the Core fee: the amount that
/// pays out exactly the largest withdrawal has to be plannable.
#[test]
fn should_cap_the_ceiling_at_the_largest_withdrawal_the_protocol_allows() {
    let protocol_max = max_withdrawal_amount_for(CORE_FEE_PER_BYTE, PlatformVersion::latest())
        .expect("expected the maximum");
    assert!(
        protocol_max
            > PlatformVersion::latest()
                .system_limits
                .max_withdrawal_amount,
        "from protocol version 16 the Core fee comes on top of the largest output"
    );
    let balances = balances([(1, protocol_max + 10 * DASH)]);

    let plan = plan(&balances, protocol_max).expect("the protocol maximum is allowed");
    assert_eq!(plan.max_withdrawable, protocol_max);
    assert_plan_is_valid(&plan, &balances, protocol_max);

    let err = plan_withdrawal_of_amount(
        balances,
        &BTreeMap::new(),
        protocol_max + 1,
        CORE_FEE_PER_BYTE,
        PlatformVersion::latest(),
    )
    .expect_err("above the protocol maximum");
    assert!(matches!(
        err,
        PlatformWalletError::WithdrawalAmountOutOfRange { max: hi, .. } if hi == protocol_max
    ));
}

/// Withdrawing everything and withdrawing an amount report one ceiling
/// where the account holds more than one withdrawal may reserve, and up
/// to protocol version 15 that ceiling is `max_withdrawal_amount` itself.
#[test]
fn should_report_the_protocol_maximum_as_the_ceiling_on_both_paths() {
    let latest = PlatformVersion::latest();
    let v15 = PlatformVersion::get(15).expect("expected protocol version 15");
    assert_eq!(
        max_withdrawal_amount_for(CORE_FEE_PER_BYTE, v15).expect("expected the maximum"),
        v15.system_limits.max_withdrawal_amount
    );

    let protocol_max =
        max_withdrawal_amount_for(CORE_FEE_PER_BYTE, latest).expect("expected the maximum");
    // One address that nets the protocol maximum exactly.
    let fee = AddressCreditWithdrawalTransition::estimate_min_fee(1, false, latest);
    let mut exactly_the_maximum = BTreeMap::new();
    exactly_the_maximum.insert(addr(1), protocol_max + fee);

    let everything = reserve_withdrawal_fee_on_largest_input(
        exactly_the_maximum.clone(),
        &BTreeMap::new(),
        CORE_FEE_PER_BYTE,
        latest,
    )
    .expect("a net at the maximum is withdrawable");
    let amount = plan_withdrawal_of_amount(
        exactly_the_maximum,
        &BTreeMap::new(),
        protocol_max,
        CORE_FEE_PER_BYTE,
        latest,
    )
    .expect("the maximum is withdrawable as an amount");

    assert_eq!(everything.net_withdrawable, protocol_max);
    assert_eq!(everything.max_withdrawable, protocol_max);
    assert_eq!(amount.max_withdrawable, protocol_max);
}
