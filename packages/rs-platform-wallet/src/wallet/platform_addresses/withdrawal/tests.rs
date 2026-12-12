use super::*;

fn addr(first_byte: u8) -> PlatformAddress {
    let mut bytes = [0u8; 20];
    bytes[0] = first_byte;
    PlatformAddress::P2pkh(bytes)
}

fn estimated_fee(input_count: usize, pv: &PlatformVersion) -> Credits {
    AddressCreditWithdrawalTransition::estimate_min_fee(input_count, false, pv)
}

#[test]
fn reserves_fee_headroom_on_single_input() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(1, pv);
    let balance = fee + dpp::dash_to_credits!(1.0);

    let mut input = BTreeMap::new();
    input.insert(addr(1), balance);

    let plan = reserve_withdrawal_fee_on_largest_input(input, &BTreeMap::new(), 1, pv)
        .expect("single funded input above the fee should select");

    assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(balance - fee));
    assert_eq!(
        plan.fee_strategy,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]
    );
    assert_eq!(plan.estimated_fee, fee);
    assert_eq!(plan.net_withdrawable, balance - fee);
}

#[test]
fn reserves_fee_on_largest_input_even_when_lex_smallest_is_tiny() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(2, pv);
    let small = dpp::dash_to_credits!(0.001);
    let large = dpp::dash_to_credits!(10.0);

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(1), small); // lex-smallest → BTreeMap index 0
    inputs.insert(addr(9), large); // larger → BTreeMap index 1

    let plan = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect("the larger peer can absorb the fee");

    assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(small));
    assert_eq!(plan.inputs.get(&addr(9)).copied(), Some(large - fee));
    assert_eq!(
        plan.fee_strategy,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(1)]
    );
    assert_eq!(plan.estimated_fee, fee);
    assert_eq!(plan.net_withdrawable, small + large - fee);
}

#[test]
fn emitted_index_points_at_largest_input_not_last() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(3, pv);
    let large = dpp::dash_to_credits!(10.0);
    let small_a = dpp::dash_to_credits!(0.01);
    let small_b = dpp::dash_to_credits!(0.02);

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(1), large); // lex-smallest → BTreeMap index 0, largest balance
    inputs.insert(addr(5), small_a); // index 1
    inputs.insert(addr(9), small_b); // index 2

    let plan = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect("the largest input can absorb the fee");

    assert_eq!(
        plan.fee_strategy,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]
    );
    assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(large - fee));
    assert_eq!(plan.inputs.get(&addr(5)).copied(), Some(small_a));
    assert_eq!(plan.inputs.get(&addr(9)).copied(), Some(small_b));
    assert_eq!(plan.estimated_fee, fee);
    assert_eq!(plan.net_withdrawable, large + small_a + small_b - fee);
}

#[test]
fn errors_when_largest_input_too_small_to_absorb_fee() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(3, pv);
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
    let min_withdrawal = min_withdrawal_amount_for(1, pv);

    let large = fee + min_input - 1;
    let peer = large / 2;

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(1), peer);
    inputs.insert(addr(5), peer);
    inputs.insert(addr(9), large);

    let accumulated = peer + peer + large;
    assert!(accumulated.saturating_sub(fee) >= min_withdrawal);

    let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect_err("largest input below fee + min_input must error");
    std::assert_matches!(err, PlatformWalletError::AddressOperation(_));
}

#[test]
fn errors_when_total_below_fee() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(1, pv);

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(1), fee - 1);

    let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect_err("balance below the fee must error");
    std::assert_matches!(err, PlatformWalletError::AddressOperation(_));
}

#[test]
fn plan_covers_fee_returns_expected_net() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(1, pv);
    let balance = fee + dpp::dash_to_credits!(2.0);

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(3), balance);

    let plan = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect("a balance above min_input + fee must plan successfully");

    assert_eq!(plan.estimated_fee, fee);
    assert_eq!(plan.net_withdrawable, balance - fee);
    assert_eq!(plan.inputs.get(&addr(3)).copied(), Some(balance - fee));
}

#[test]
fn plan_largest_input_below_min_plus_fee_cant_fund() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(2, pv);
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
    let min_withdrawal = min_withdrawal_amount_for(1, pv);

    let large = fee + min_input - 1;
    let peer = min_withdrawal + min_input; // ≥ min_input, < large
    assert!(peer < large);

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(2), peer);
    inputs.insert(addr(8), large);

    let accumulated = peer + large;
    assert!(accumulated.saturating_sub(fee) >= min_withdrawal);

    let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect_err("the largest input below min_input + fee cannot fund a withdrawal");
    std::assert_matches!(err, PlatformWalletError::AddressOperation(_));
}

#[test]
fn plan_aggregate_below_min_withdrawal_cant_fund() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(1, pv);
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
    let min_withdrawal = min_withdrawal_amount_for(1, pv);

    let balance = fee + min_withdrawal - 1;
    assert!(balance >= min_input);
    assert!(balance > fee);

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(4), balance);

    let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect_err("an input that nets below the withdrawal floor cannot fund a withdrawal");
    std::assert_matches!(err, PlatformWalletError::AddressOperation(_));
}

#[test]
fn plan_net_at_the_bare_minimum_cant_fund_from_v14() {
    let v13 = PlatformVersion::get(13).unwrap();
    let v14 = PlatformVersion::get(14).unwrap();
    let bare_minimum = v14.system_limits.min_withdrawal_amount;
    assert!(
        min_withdrawal_amount_for(1, v14) > bare_minimum
            && min_withdrawal_amount_for(1, v13) == bare_minimum
    );

    let inputs = |pv: &PlatformVersion| {
        let mut inputs = BTreeMap::new();
        inputs.insert(addr(4), estimated_fee(1, pv) + bare_minimum);
        inputs
    };

    let plan =
        reserve_withdrawal_fee_on_largest_input(inputs(v13), &BTreeMap::new(), 1, v13).unwrap();
    assert_eq!(plan.net_withdrawable, bare_minimum);

    let err = reserve_withdrawal_fee_on_largest_input(inputs(v14), &BTreeMap::new(), 1, v14)
        .expect_err("v14 floors at the minimum plus the Core fee");
    std::assert_matches!(err, PlatformWalletError::AddressOperation(_));

    let mut funded = BTreeMap::new();
    funded.insert(
        addr(4),
        estimated_fee(1, v14) + min_withdrawal_amount_for(1, v14),
    );
    let plan = reserve_withdrawal_fee_on_largest_input(funded, &BTreeMap::new(), 1, v14)
        .expect("a net at the fee-inclusive floor funds a v14 withdrawal");
    assert_eq!(plan.net_withdrawable, min_withdrawal_amount_for(1, v14));
}

#[test]
fn zero_rate_floors_like_the_minimum_rate() {
    let v14 = PlatformVersion::get(14).unwrap();
    assert_eq!(
        min_withdrawal_amount_for(0, v14),
        min_withdrawal_amount_for(MIN_CORE_FEE_PER_BYTE, v14)
    );
    assert!(min_withdrawal_amount_for(0, v14) > v14.system_limits.min_withdrawal_amount);
}

/// 0 means the default rate, as in rs-sdk-ffi: `withdraw` and the planner
/// both resolve it, so a preflight and a withdrawal at 0 agree on 144.
#[test]
fn should_pay_the_default_core_fee_rate_for_a_rate_of_zero() {
    assert_eq!(
        core_fee_per_byte_or_default(0),
        DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
    );
    assert_eq!(core_fee_per_byte_or_default(1), 1);
    assert_eq!(core_fee_per_byte_or_default(4), 4);
}

#[test]
fn plan_more_than_max_inputs_cant_fund() {
    let pv = PlatformVersion::latest();
    let max_inputs = pv.dpp.state_transitions.max_address_inputs as usize;
    let per_input = dpp::dash_to_credits!(1.0);

    let mut inputs = BTreeMap::new();
    for i in 0..=max_inputs {
        let mut bytes = [0u8; 20];
        bytes[0] = i as u8;
        inputs.insert(PlatformAddress::P2pkh(bytes), per_input);
    }
    assert_eq!(inputs.len(), max_inputs + 1);

    let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect_err("more than max_address_inputs funded inputs cannot withdraw at once");
    match err {
        PlatformWalletError::AddressOperation(msg) => assert!(
            msg.contains("at most") && msg.contains("inputs"),
            "expected a too-many-inputs message, got: {msg}"
        ),
        other => panic!("expected AddressOperation too-many-inputs, got {other:?}"),
    }
}

#[test]
fn plan_aggregate_above_max_withdrawal_cant_fund() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(1, pv);
    let max_withdrawal = max_withdrawal_amount_with_core_fee(1, pv).unwrap();
    assert!(max_withdrawal > pv.system_limits.max_withdrawal_amount);

    let mut at_the_maximum = BTreeMap::new();
    at_the_maximum.insert(addr(7), fee + max_withdrawal);
    reserve_withdrawal_fee_on_largest_input(at_the_maximum, &BTreeMap::new(), 1, pv)
        .expect("a net at the maximum withdrawal is withdrawable");

    let balance = fee + max_withdrawal + 1;

    let mut inputs = BTreeMap::new();
    inputs.insert(addr(7), balance);

    let err = reserve_withdrawal_fee_on_largest_input(inputs, &BTreeMap::new(), 1, pv)
        .expect_err("a net above the maximum withdrawal cannot be withdrawn in one go");
    match err {
        PlatformWalletError::AddressOperation(msg) => assert!(
            msg.contains("exceeds the maximum"),
            "expected an exceeds-maximum message, got: {msg}"
        ),
        other => panic!("expected AddressOperation exceeds-maximum, got {other:?}"),
    }
}

#[test]
fn select_withdrawable_inputs_excludes_dust_keeps_fundable() {
    let pv = PlatformVersion::latest();
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    let dust = min_input - 1; // below the per-input minimum
    let fundable_a = min_input; // exactly at the minimum is withdrawable
    let fundable_b = dpp::dash_to_credits!(1.0);

    let funded = vec![
        (addr(1), dust),
        (addr(5), fundable_a),
        (addr(9), fundable_b),
    ];

    let selected =
        select_withdrawable_inputs(funded, pv).expect("fundable peers exist beside the dust");

    assert_eq!(selected.get(&addr(1)).copied(), None);
    assert_eq!(selected.get(&addr(5)).copied(), Some(fundable_a));
    assert_eq!(selected.get(&addr(9)).copied(), Some(fundable_b));
    assert_eq!(selected.len(), 2);
}

#[test]
fn select_withdrawable_inputs_only_dust_errors_typed() {
    let pv = PlatformVersion::latest();
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    let dust_a = min_input - 1;
    let dust_b = min_input / 2;
    let funded = vec![(addr(1), dust_a), (addr(9), dust_b)];

    let err =
        select_withdrawable_inputs(funded, pv).expect_err("an all-dust account cannot withdraw");
    match err {
        PlatformWalletError::OnlyDustInputs {
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        } => {
            assert_eq!(sub_min_count, 2);
            assert_eq!(sub_min_aggregate, dust_a + dust_b);
            assert_eq!(min_input_amount, min_input);
        }
        other => panic!("expected OnlyDustInputs, got {other:?}"),
    }
}

#[test]
fn select_withdrawable_inputs_no_funds_errors_generic() {
    let pv = PlatformVersion::latest();
    let funded = vec![(addr(1), 0u64), (addr(9), 0u64)];

    let err =
        select_withdrawable_inputs(funded, pv).expect_err("a zero-balance account cannot withdraw");
    std::assert_matches!(err, PlatformWalletError::AddressOperation(_));
}

// ---- ADDR-04 spendability regression ------------------------------------
//
// The withdrawal that fails at spend time does so because an input's
// planned withdraw amount exceeds the address's on-chain balance, so the
// spend path's `ensure_address_balance(on_chain, requested)` throws
// `AddressNotEnoughFundsError`. The planner math itself never over-
// requests: a non-fee-source input is planned at exactly its balance and
// the fee-source input at `balance − fee`. These tests pin that invariant
// — "every per-input requested amount ≤ that input's balance" — so a
// future change to `reserve_withdrawal_fee_on_largest_input` can't
// reintroduce an over-request. A stale/doubled cached balance would be a
// WRONG INPUT to this function; `plan_withdrawal` sources balances from
// the same on-chain `AddressInfo::fetch_many` proof the spend re-checks,
// so the values fed here are the authoritative ones.

fn assert_plan_spendable(plan: &WithdrawalPlan, balances: &BTreeMap<PlatformAddress, Credits>) {
    for (addr, &requested) in plan.inputs.iter() {
        let balance = balances
            .get(addr)
            .copied()
            .expect("every planned input was among the selected balances");
        assert!(
            requested <= balance,
            "planned withdraw amount {requested} for {addr} exceeds its balance \
             {balance} — the spend path would reject this with \
             AddressNotEnoughFundsError",
        );
    }
}

#[test]
fn plan_min_input_amount_input_is_spendable_at_full_balance() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(2, pv);
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    let min_amount = min_input;
    let large = fee + dpp::dash_to_credits!(1.0);

    let mut balances = BTreeMap::new();
    balances.insert(addr(1), min_amount); // lex-smallest, exactly the minimum
    balances.insert(addr(9), large); // larger → fee source

    let plan = reserve_withdrawal_fee_on_largest_input(balances.clone(), &BTreeMap::new(), 1, pv)
        .expect("an exactly-minimum input beside a fundable fee source must plan");

    assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(min_amount));
    assert_eq!(plan.inputs.get(&addr(9)).copied(), Some(large - fee));
    assert_eq!(
        plan.fee_strategy,
        vec![AddressFundsFeeStrategyStep::DeductFromInput(1)]
    );
    assert_eq!(plan.estimated_fee, fee);
    assert_eq!(plan.net_withdrawable, min_amount + large - fee);

    // Core spendability invariant: nothing is requested beyond balance.
    assert_plan_spendable(&plan, &balances);
}

#[test]
fn plan_does_not_over_request_small_recipient_input() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(2, pv);

    let recipient_balance: Credits = 100_000_000;
    let origin_balance = fee + dpp::dash_to_credits!(0.0488);

    let mut balances = BTreeMap::new();
    balances.insert(addr(1), recipient_balance);
    balances.insert(addr(9), origin_balance);

    let plan = reserve_withdrawal_fee_on_largest_input(balances.clone(), &BTreeMap::new(), 1, pv)
        .expect("both inputs clear the minimums and the origin absorbs the fee");

    assert_eq!(plan.inputs.get(&addr(1)).copied(), Some(recipient_balance));
    assert_ne!(
        plan.inputs.get(&addr(1)).copied(),
        Some(recipient_balance * 2)
    );
    assert_eq!(
        plan.inputs.get(&addr(9)).copied(),
        Some(origin_balance - fee)
    );

    assert_plan_spendable(&plan, &balances);
}

#[test]
fn plan_every_input_is_spendable_and_only_fee_source_is_reduced() {
    let pv = PlatformVersion::latest();
    let fee = estimated_fee(4, pv);

    let mut balances = BTreeMap::new();
    balances.insert(addr(1), dpp::dash_to_credits!(0.01));
    balances.insert(addr(4), dpp::dash_to_credits!(0.05));
    balances.insert(addr(7), dpp::dash_to_credits!(5.0)); // largest → fee source
    balances.insert(addr(9), dpp::dash_to_credits!(0.02));

    let plan = reserve_withdrawal_fee_on_largest_input(balances.clone(), &BTreeMap::new(), 1, pv)
        .expect("a spread of fundable inputs must plan");

    assert_plan_spendable(&plan, &balances);

    let fee_source = addr(7);
    for (addr, &requested) in plan.inputs.iter() {
        let balance = balances[addr];
        if *addr == fee_source {
            assert_eq!(requested, balance - fee);
        } else {
            assert_eq!(requested, balance);
        }
    }
}
