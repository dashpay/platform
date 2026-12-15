use super::*;
use dpp::address_funds::PlatformAddress;
use dpp::version::LATEST_PLATFORM_VERSION;

fn reserve() -> Credits {
    shield_fee_reserve_credits(LATEST_PLATFORM_VERSION)
        .expect("latest shield fee reserve must be computable")
}

fn addr(b: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([b; 20])
}

fn indexed_addr(index: usize) -> PlatformAddress {
    let encoded = index.to_be_bytes();
    let mut hash = [0u8; 20];
    hash[20 - encoded.len()..].copy_from_slice(&encoded);
    PlatformAddress::P2pkh(hash)
}

fn min_input_amount() -> Credits {
    LATEST_PLATFORM_VERSION
        .dpp
        .state_transitions
        .address_funds
        .min_input_amount
}

fn max_address_inputs() -> usize {
    usize::from(
        LATEST_PLATFORM_VERSION
            .dpp
            .state_transitions
            .max_address_inputs,
    )
}

fn plan(
    candidates: Vec<(PlatformAddress, Credits)>,
) -> Result<ShieldedShieldInputPlan, PlatformWalletError> {
    plan_shield_inputs(
        candidates,
        reserve(),
        min_input_amount(),
        max_address_inputs(),
    )
}

#[test]
fn skips_leading_dust_address_below_reserve() {
    // addr(1) sorts first but is dust (== reserve, not > reserve);
    // addr(2) must become input 0.
    let candidates = vec![(addr(1), reserve()), (addr(2), 5 * reserve())];
    let plan = plan(candidates).unwrap();
    let chosen = plan.select_inputs(2 * reserve()).unwrap();
    assert!(
        !chosen.contains_key(&addr(1)),
        "dust leading address must be skipped"
    );
    assert_eq!(chosen.get(&addr(2)), Some(&(2 * reserve())));
}

#[test]
fn balance_exactly_at_reserve_is_not_viable_input_0() {
    // Strict `> reserve`: a sole address holding exactly the reserve
    // cannot be input 0.
    let candidates = vec![(addr(1), reserve())];
    let plan = plan(candidates).unwrap();
    assert_eq!(
        plan.preflight,
        ShieldedShieldPreflight {
            can_shield: false,
            account_balance_credits: reserve(),
            usable_balance_credits: 0,
            fee_reserve_credits: reserve(),
            max_shieldable_credits: 0,
            reason: plan.preflight.reason.clone(),
        }
    );
    assert!(plan.preflight.reason.is_some());
    let err = plan.select_inputs(1).unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
            if available == reserve() && required == 1 + reserve()
    ));
}

#[test]
fn amount_equal_to_total_minus_reserve_claims_exactly_amount() {
    // Single address holding exactly amount + reserve: claim ==
    // amount, leaving the full reserve for DeductFromInput(0).
    let amount = 3 * reserve();
    let candidates = vec![(addr(1), amount + reserve())];
    let plan = plan(candidates).unwrap();
    assert_eq!(plan.preflight.max_shieldable_credits, amount);
    let chosen = plan.select_inputs(amount).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen.get(&addr(1)), Some(&amount));
}

#[test]
fn accumulates_across_inputs_reserving_only_on_input_0() {
    let amount = 5 * reserve();
    // input 0 (addr 1) holds 2*reserve → contributes reserve after
    // its headroom; addr 2 covers the rest.
    let candidates = vec![(addr(1), 2 * reserve()), (addr(2), 5 * reserve())];
    let plan = plan(candidates).unwrap();
    let chosen = plan.select_inputs(amount).unwrap();
    assert_eq!(chosen.get(&addr(1)), Some(&reserve()));
    assert_eq!(chosen.get(&addr(2)), Some(&(4 * reserve())));
    assert_eq!(chosen.values().sum::<u64>(), amount);
}

#[test]
fn insufficient_usable_balance_errors() {
    // Needs amount + reserve = 5*reserve, only 2*reserve available.
    let candidates = vec![(addr(1), 2 * reserve())];
    let plan = plan(candidates).unwrap();
    let err = plan.select_inputs(4 * reserve()).unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::PlatformShieldCapacityExceeded { .. }
    ));
}

#[test]
fn regression_reports_max_from_usable_suffix_not_total_account_balance() {
    // Account snapshot whose leading address cannot pay the fee, so
    // capacity must come from the usable suffix, not the account total.
    // The leading balance is derived from the reserve — one credit below
    // the strict `> reserve` viability threshold, the largest balance that
    // must still be rejected as input 0 — so the shape holds whatever the
    // versioned fee schedule does next.
    let dust = reserve() - 1;
    let usable = 3_623_849_220;
    let candidates = vec![
        (addr(1), dust),
        (addr(2), 2_000_000_000),
        (addr(3), 1_623_849_220),
    ];
    let plan = plan(candidates).unwrap();
    let expected_max = usable - reserve();

    assert_eq!(plan.preflight.account_balance_credits, dust + usable);
    assert_eq!(plan.preflight.usable_balance_credits, usable);
    assert_eq!(plan.preflight.fee_reserve_credits, reserve());
    assert_eq!(plan.preflight.max_shieldable_credits, expected_max);
    assert!(plan.preflight.can_shield);
    assert_eq!(plan.preflight.reason, None);

    let chosen = plan.select_inputs(expected_max).unwrap();
    assert!(!chosen.contains_key(&addr(1)));
    assert_eq!(chosen.values().sum::<u64>(), expected_max);

    // `available` reports the usable suffix, never the account total —
    // the whole point of the regression.
    let err = plan.select_inputs(expected_max + 1).unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
            if available == usable && required == usable + 1
    ));
}

#[test]
fn no_viable_address_is_a_normal_zero_capacity_preflight() {
    // Both addresses are funded but neither strictly exceeds the reserve,
    // so no address can serve as the fee-paying input 0.
    let below_reserve = reserve() / 2;
    let plan = plan(vec![(addr(2), below_reserve), (addr(1), reserve())]).unwrap();

    assert!(!plan.preflight.can_shield);
    assert_eq!(
        plan.preflight.account_balance_credits,
        reserve() + below_reserve
    );
    assert_eq!(plan.preflight.usable_balance_credits, 0);
    assert_eq!(plan.preflight.max_shieldable_credits, 0);
    assert!(plan
        .preflight
        .reason
        .as_deref()
        .is_some_and(|reason| reason.contains("Platform payment account")));
}

#[test]
fn planner_sorts_lexicographically_and_reserves_only_on_input_zero() {
    let below_reserve = reserve() / 2;
    let plan = plan(vec![
        (addr(3), 2 * reserve()),
        (addr(1), below_reserve),
        (addr(2), 2 * reserve()),
    ])
    .unwrap();

    assert_eq!(
        plan.preflight.account_balance_credits,
        4 * reserve() + below_reserve
    );
    assert_eq!(plan.preflight.usable_balance_credits, 4 * reserve());
    assert_eq!(plan.preflight.max_shieldable_credits, 3 * reserve());
    let chosen = plan.select_inputs(2 * reserve()).unwrap();
    assert_eq!(chosen.get(&addr(2)), Some(&reserve()));
    assert_eq!(chosen.get(&addr(3)), Some(&reserve()));
    assert!(!chosen.contains_key(&addr(1)));
}

#[test]
fn planner_rejects_credit_sum_overflow() {
    let err = plan(vec![(addr(1), u64::MAX), (addr(2), 1)]).unwrap_err();
    assert!(matches!(err, PlatformWalletError::InputSumOverflow));
}

#[test]
fn versioned_input_cap_excludes_max_plus_one_candidate_from_capacity_and_selection() {
    let max_inputs = max_address_inputs();
    assert!(max_inputs > 0, "latest protocol must permit shield inputs");

    let candidates = (1..=max_inputs + 1)
        .map(|index| (indexed_addr(index), 2 * reserve()))
        .collect();
    let plan = plan(candidates).unwrap();
    let expected_account_balance = (max_inputs as u64 + 1) * 2 * reserve();
    let expected_usable_balance = max_inputs as u64 * 2 * reserve();
    let expected_max = expected_usable_balance - reserve();

    assert_eq!(
        plan.preflight.account_balance_credits,
        expected_account_balance
    );
    assert_eq!(
        plan.preflight.usable_balance_credits,
        expected_usable_balance
    );
    assert_eq!(plan.preflight.max_shieldable_credits, expected_max);
    assert_eq!(plan.usable_candidates.len(), max_inputs);

    let selected = plan.select_inputs(expected_max).unwrap();
    assert_eq!(selected.len(), max_inputs);
    assert!(!selected.contains_key(&indexed_addr(max_inputs + 1)));

    let err = plan.select_inputs(expected_max + 1).unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
            if available == expected_usable_balance
                && required == expected_usable_balance + 1
    ));
}

#[test]
fn excludes_later_address_below_versioned_minimum_from_max() {
    let dust = min_input_amount() - 1;
    let plan = plan(vec![(addr(1), 2 * reserve()), (addr(2), dust)]).unwrap();

    assert_eq!(plan.preflight.account_balance_credits, 2 * reserve() + dust);
    assert_eq!(plan.preflight.usable_balance_credits, 2 * reserve());
    assert_eq!(plan.preflight.max_shieldable_credits, reserve());
    let chosen = plan.select_inputs(reserve()).unwrap();
    assert_eq!(chosen.len(), 1);
    assert_eq!(chosen.get(&addr(1)), Some(&reserve()));
    assert!(!chosen.contains_key(&addr(2)));

    let err = plan.select_inputs(reserve() + 1).unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::PlatformShieldCapacityExceeded { available, required }
            if available == 2 * reserve() && required == 2 * reserve() + 1
    ));
}

#[test]
fn lifts_non_first_greedy_tail_to_versioned_minimum() {
    let minimum = min_input_amount();
    let plan = plan(vec![
        (addr(1), 2 * reserve()),
        (addr(2), minimum.saturating_mul(2)),
    ])
    .unwrap();

    let amount = reserve() + 1;
    let chosen = plan.select_inputs(amount).unwrap();
    assert_eq!(chosen.get(&addr(1)), Some(&reserve()));
    assert_eq!(chosen.get(&addr(2)), Some(&minimum));
    assert_eq!(chosen.values().sum::<u64>(), amount + minimum - 1);
    assert!(chosen
        .iter()
        .skip(1)
        .all(|(_, requested)| *requested >= minimum));
}
