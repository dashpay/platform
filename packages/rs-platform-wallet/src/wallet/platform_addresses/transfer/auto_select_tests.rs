use super::*;
use dpp::address_funds::AddressWitness;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::StateTransitionStructureValidation;
use dpp::version::LATEST_PLATFORM_VERSION;
fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

/// A transfer target the latest protocol version may credit: from protocol version 16 a
/// P2PKH or a P2SH address may not be paid to.
fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

fn outputs_for(target: PlatformAddress, amount: Credits) -> BTreeMap<PlatformAddress, Credits> {
    std::iter::once((target, amount)).collect()
}

/// Feed a selector result into dpp's `validate_structure` to confirm the
/// transition is shape-valid. Uses zero nonces and dummy P2PKH witnesses.
fn assert_selection_validates(
    selected: &BTreeMap<PlatformAddress, Credits>,
    outputs: &BTreeMap<PlatformAddress, Credits>,
    fee_strategy: Vec<AddressFundsFeeStrategyStep>,
    platform_version: &PlatformVersion,
) {
    let inputs = selected
        .iter()
        .map(|(addr, amount)| (*addr, (0u32, *amount)))
        .collect();
    let input_witnesses = (0..selected.len())
        .map(|_| AddressWitness::P2pkh {
            signature: vec![0u8; 65].into(),
        })
        .collect();
    let transition = AddressFundsTransferTransitionV0 {
        inputs,
        outputs: outputs.clone(),
        fee_strategy,
        user_fee_increase: 0,
        input_witnesses,
    };
    let result = transition.validate_structure(platform_version);
    assert!(
        result.is_valid(),
        "validate_structure rejected the selection: {:?}",
        result.errors,
    );
}

/// One address with a large balance, output amount well below it →
/// `selected[addr] == total_output` (NOT full balance, NOT `total_output + fee`).
/// Fee comes from the address's remaining balance via `DeductFromInput(0)`.
#[test]
fn single_input_oversized_balance_trims_to_output_amount() {
    let addr = p2pkh(0x11);
    let target = p2pqkh(0x22);
    let outputs = outputs_for(target, 10_000_000);
    let total_output = 10_000_000u64;
    let candidates = vec![(addr, 100_000_000u64)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
    let pv = LATEST_PLATFORM_VERSION;

    let selected =
        select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect("selection");

    assert_eq!(selected.get(&addr), Some(&10_000_000));
    let input_sum: Credits = selected.values().sum();
    assert_eq!(input_sum, outputs.values().copied().sum::<Credits>());

    assert_selection_validates(&selected, &outputs, fee_strategy, pv);
}

/// Balance-descending input — the order `auto_select_inputs` supplies —
/// with a single largest balance covering `total_output + fee` produces a
/// 1-input map.
#[test]
fn descending_order_picks_single_largest_when_sufficient() {
    let addr_small = p2pkh(0x01);
    let addr_large = p2pkh(0xFE);
    let target = p2pqkh(0xCC);
    let total_output = 30_000_000u64;
    let outputs = outputs_for(target, total_output);
    let candidates = vec![(addr_large, 100_000_000), (addr_small, 5_000_000)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
    let pv = LATEST_PLATFORM_VERSION;

    let selected =
        select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect("selection");

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[&addr_large], total_output);

    assert_selection_validates(&selected, &outputs, fee_strategy, pv);
}

/// Protocol-level proof: the inputs map a naive selector would produce
/// for `(20M, 50M)` / `total_output = 30M` / `[DeductFromInput(0)]`
/// (`{addr_a: 20M, addr_b: 10M}`), when fed to
/// `deduct_fee_from_outputs_or_remaining_balance_of_inputs`, returns
/// `fee_fully_covered = false` — drive's `validate_fees_of_event` would
/// reject the transition. The fixed selector retains `min_input_amount`
/// at addr_a so the fee deduction has headroom.
#[test]
fn pre_fix_buggy_selector_output_is_rejected_by_protocol_fee_deduction() {
    use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
    use dpp::prelude::AddressNonce;

    let addr_a = p2pkh(0x01);
    let addr_b = p2pkh(0x02);
    let target = p2pqkh(0xFF);
    let total_output = 30_000_000u64;
    let addr_a_balance = 20_000_000u64;
    let addr_b_balance = 50_000_000u64;
    let outputs = outputs_for(target, total_output);
    let fee_strategy: AddressFundsFeeStrategy =
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
    let pv = LATEST_PLATFORM_VERSION;

    let mut buggy_inputs_consumed: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    buggy_inputs_consumed.insert(addr_a, 20_000_000);
    buggy_inputs_consumed.insert(addr_b, 10_000_000);

    let mut input_current_balances: BTreeMap<PlatformAddress, (AddressNonce, Credits)> =
        BTreeMap::new();
    input_current_balances.insert(addr_a, (0, addr_a_balance - 20_000_000));
    input_current_balances.insert(addr_b, (0, addr_b_balance - 10_000_000));

    let fee: Credits = 1_000_000;
    let added_to_outputs: BTreeMap<PlatformAddress, Credits> = outputs.clone();

    let result = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
        input_current_balances.clone(),
        added_to_outputs,
        &fee_strategy,
        fee,
        pv,
    )
    .expect("deduction call must succeed (rejection is via fee_fully_covered)");

    assert!(
        !result.fee_fully_covered,
        "Pre-fix selector's output must be rejected by the protocol's fee deduction"
    );
    assert!(addr_b_balance - 10_000_000 >= fee);

    // Cross-check: the fixed selector at the same fixture produces a
    // map drive's fee deduction accepts. The defensive
    // balance-descending sort (QA-003) puts addr_b first; addr_b alone
    // covers `total_output + fee`, so the single-input prefix
    // `{addr_b: 30_000_000}` is what the fixed selector ships, and
    // addr_b retains 20M of headroom for the fee.
    let fixed = select_inputs_deduct_from_input(
        vec![(addr_a, addr_a_balance), (addr_b, addr_b_balance)],
        &outputs,
        total_output,
        &fee_strategy,
        pv,
    )
    .expect("fixed selector");
    assert_eq!(fixed.get(&addr_b), Some(&total_output));
    assert!(!fixed.contains_key(&addr_a));
    assert_selection_validates(&fixed, &outputs, fee_strategy, pv);
}

/// Phase 1 covers `total_output + fee` but the lex-smallest entry has no
/// headroom for the fee. Selection must error out rather than ship a
/// transition the validator will reject.
///
/// Fixture: the lex-smallest address has a balance below `min_input + fee`
/// (so its `fee_target_min` saturates to `min_input` while
/// `fee_target_max = balance − fee` is below that), and the larger peer
/// undershoots covering alone — together they cover, but the
/// lex-smallest entry cannot retain `estimated_fee` after consumption.
#[test]
fn fee_headroom_violation_errors() {
    let addr_tiny = p2pkh(0x01); // lex-smallest → fee target after the prefix grows
    let addr_b = p2pkh(0xA0);
    let target = p2pkh(0x99);
    let pv = LATEST_PLATFORM_VERSION;

    let total_output = 30_000_000u64;
    // addr_b alone undershoots `total_output + fee_1in ≈ 36.5M`, so the
    // prefix must include addr_tiny.
    let addr_b_balance = 35_000_000u64;
    // addr_tiny < fee_1in + min_input ≈ 6.6M → no fee headroom after the
    // sub-min-floor consumption.
    let addr_tiny_balance = 6_000_000u64;
    let outputs = outputs_for(target, total_output);
    let candidates = vec![(addr_tiny, addr_tiny_balance), (addr_b, addr_b_balance)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    let err =
        select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect_err("expected fee-headroom error");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(msg.contains("Cannot satisfy fee headroom"), "got {msg:?}");
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

/// Tail entry's tentative consumption falls below `min_input_amount`. The
/// selector folds the residue back into the fee target so every shipped
/// input ≥ `min_input_amount`.
#[test]
fn non_fee_target_below_min_input_redistributes() {
    let addr_x = p2pkh(0x01); // lex-smallest → fee target
    let addr_y = p2pkh(0x02); // sub-min peer; folds into fee target
    let addr_z = p2pkh(0x03); // large peer; absorbs the bulk
    let target = p2pqkh(0x99);
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    // Fixture (numbers chosen against fee schedule `500_000*N + 6_000_000`):
    // - prefix [x] (acc 10M) doesn't cover 10.5M (=4M+fee_1in).
    // - prefix [x,y] (acc 10.08M) doesn't cover 11M (=4M+fee_2in).
    // - prefix [x,y,z] (acc 12.08M) covers 11.5M.
    // - Phase 4: y's tentative=80k folds into fee target; z absorbs 2M.
    let total_output = 4_000_000u64;
    let addr_x_balance = 10_000_000u64;
    let addr_y_balance = 80_000u64; // below min_input_amount (100_000)
    let addr_z_balance = 2_000_000u64;
    let outputs = outputs_for(target, total_output);
    let candidates = vec![
        (addr_x, addr_x_balance),
        (addr_y, addr_y_balance),
        (addr_z, addr_z_balance),
    ];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    let selected =
        select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect("redistribute path must reach Ok");

    for (addr, amount) in selected.iter() {
        assert!(*amount >= min_input, "{addr} consumes {amount}");
    }
    assert!(
        !selected.contains_key(&addr_y),
        "sub-min y must be folded out"
    );
    let input_sum: Credits = selected.values().sum();
    assert_eq!(input_sum, total_output);

    assert_selection_validates(&selected, &outputs, fee_strategy, pv);
}

/// QA-004: Phase 1 sizes `estimated_fee` against `prefix.len()`, but the
/// residue-fold can leave `selected.len() < prefix.len()`. The post-Phase-4
/// recompute against the *actual* selected count must use the smaller fee
/// — otherwise feasible selections get falsely rejected as
/// "Cannot satisfy fee headroom".
///
/// Fixture: 3-entry prefix; the middle sub-min entry folds into the fee
/// target, so `selected = {fee_target, addr_z}` has len 2. The Phase-1
/// fee_3in would over-bound the fee target's headroom; the post-Phase-4
/// recompute with fee_2in must succeed.
#[test]
fn fee_recompute_after_residue_fold_succeeds() {
    let addr_x = p2pkh(0x01); // lex-smallest → fee target
    let addr_y = p2pkh(0x02); // sub-min residue, folds away
    let addr_z = p2pkh(0x03); // peer
    let target = p2pqkh(0x99);
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    // Numbers: same shape as `non_fee_target_below_min_input_redistributes`
    // — prefix [x,y,z] is needed by Phase-1 fee_3in, but final selected
    // is {x,z} so fee_2in applies. Both paths converge here because the
    // headroom is large; this asserts no false rejection.
    let total_output = 4_000_000u64;
    let candidates = vec![
        (addr_x, 10_000_000u64),
        (addr_y, 80_000u64), // < min_input → folds into fee target
        (addr_z, 2_000_000u64),
    ];
    let outputs = outputs_for(target, total_output);
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    let selected =
        select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect("post-Phase-4 fee recompute must accept the selection");

    assert_eq!(selected.len(), 2, "y folded into fee target");
    assert!(!selected.contains_key(&addr_y));
    for (addr, amount) in &selected {
        assert!(*amount >= min_input, "{addr} consumes {amount}");
    }
    assert_eq!(selected.values().copied().sum::<Credits>(), total_output);
    assert_selection_validates(&selected, &outputs, fee_strategy, pv);
}

/// QA-001: an address that is also a destination output must be excluded
/// from auto-selection candidates, even when it is the only address with
/// sufficient balance. Otherwise the protocol would reject the transition
/// with `Output address cannot also be an input address`.
#[test]
fn auto_select_inputs_excludes_output_addresses() {
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    let addr_a = p2pkh(0xA1);
    let addr_b = p2pkh(0xB2);
    let outputs = outputs_for(addr_a, min_input);

    let address_balances = vec![(addr_a, min_input * 3), (addr_b, min_input / 2)];
    let candidates = build_auto_select_candidates(address_balances.clone(), &outputs, min_input);
    assert!(candidates.is_empty(), "got {candidates:?}");

    let no_outputs = BTreeMap::new();
    let with_self_spend = build_auto_select_candidates(address_balances, &no_outputs, min_input);
    assert_eq!(with_self_spend, vec![(addr_a, min_input * 3)]);
}

/// Empty candidate list → error rather than panic / silent zero-input transition.
#[test]
fn no_candidates_errors() {
    let target = p2pkh(0x55);
    let outputs = outputs_for(target, 1_000_000);
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];
    let pv = LATEST_PLATFORM_VERSION;

    let err = select_inputs_deduct_from_input(Vec::new(), &outputs, 1_000_000, &fee_strategy, pv)
        .expect_err("expected error for empty candidates");
    assert!(matches!(err, PlatformWalletError::AddressOperation(_)));
}

/// A covering input set larger than `max_address_inputs` must NOT be
/// shippable: DPP's v0 validator rejects the whole transition with
/// `TransitionOverMaxInputsError` once `inputs.len()` exceeds the cap. The
/// Auto path uses one input per selected address, so the
/// `enforce_max_address_inputs` gate (called in `auto_select_inputs` after
/// the selector returns) must surface this as a typed "too many inputs"
/// error rather than letting `transfer` sign a guaranteed-rejected
/// transition. Mirrors withdrawal's `plan_more_than_max_inputs_cant_fund`.
/// We build the final selected map directly (one input per address, one
/// more than the cap) since the gate operates on the post-selection set.
#[test]
fn auto_select_more_than_max_inputs_cant_fund() {
    let pv = LATEST_PLATFORM_VERSION;
    let max_inputs = pv.dpp.state_transitions.max_address_inputs as usize;

    // One input per address, one more than the cap. The amounts are
    // irrelevant to the count cap — only `selected.len()` matters.
    let mut selected: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    for i in 0..=max_inputs {
        selected.insert(p2pkh(i as u8), 1_000_000u64);
    }
    assert_eq!(
        selected.len(),
        max_inputs + 1,
        "test setup: must hold one more input than the cap"
    );

    let err = enforce_max_address_inputs(&selected, pv)
        .expect_err("more than max_address_inputs selected inputs must not be fundable");
    match err {
        PlatformWalletError::AddressOperation(msg) => assert!(
            msg.contains("at most") && msg.contains("inputs"),
            "expected a too-many-inputs message, got: {msg}"
        ),
        other => panic!("expected AddressOperation too-many-inputs, got {other:?}"),
    }

    // Exactly at the cap must pass the gate (boundary check).
    let mut at_cap: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    for i in 0..max_inputs {
        at_cap.insert(p2pkh(i as u8), 1_000_000u64);
    }
    assert_eq!(at_cap.len(), max_inputs);
    enforce_max_address_inputs(&at_cap, pv)
        .expect("an input set exactly at the cap must be allowed");
}

/// `total_output < min_input_amount` is unsatisfiable. The selector must
/// reject upfront with a descriptive error.
#[test]
fn total_output_below_min_input_amount_errors() {
    let addr = p2pkh(0x10);
    let target = p2pkh(0x90);
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;
    let total_output = min_input - 1;
    let outputs = outputs_for(target, total_output);
    let candidates = vec![(addr, 100_000_000)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::DeductFromInput(0)];

    let err =
        select_inputs_deduct_from_input(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect_err("expected below-min-input error");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(
                msg.contains("below the protocol minimum input amount"),
                "{msg:?}"
            );
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

/// Single input fully covers `total_output`; the input is trimmed to
/// `total_output` (no fee headroom on inputs — output 0 absorbs the fee
/// at chain time).
#[test]
fn reduce_output_happy_path_single_input() {
    let addr = p2pkh(0x11);
    let target = p2pqkh(0x22);
    let total_output = 10_000_000u64;
    let outputs = outputs_for(target, total_output);
    let candidates = vec![(addr, 100_000_000u64)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];
    let pv = LATEST_PLATFORM_VERSION;

    let selected =
        select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect("selection");

    assert_eq!(selected.get(&addr), Some(&total_output));
    let input_sum: Credits = selected.values().sum();
    assert_eq!(input_sum, total_output);

    assert_selection_validates(&selected, &outputs, fee_strategy, pv);
}

/// Detector returns `OnlyOutputAddressesFunded` when every funded address
/// is also a destination, and `OnlyDustInputs` when every funded balance
/// is below `min_input_amount`. When both shapes apply simultaneously,
/// the address-collision signal wins (more actionable fix).
#[test]
fn detect_no_selectable_inputs_classifies_failure_shape() {
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    let addr_out = p2pkh(0xC3);
    let addr_dust = p2pkh(0xD4);
    let outputs = outputs_for(addr_out, min_input);

    // Output-collision only.
    let collision_only = [(addr_out, min_input * 5)];
    match detect_no_selectable_inputs(collision_only.iter().copied(), &outputs, min_input)
        .expect("collision case")
    {
        PlatformWalletError::OnlyOutputAddressesFunded {
            funded_outputs,
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        } => {
            assert_eq!(funded_outputs, vec![addr_out]);
            assert_eq!(sub_min_count, 0);
            assert_eq!(sub_min_aggregate, 0);
            assert_eq!(min_input_amount, min_input);
        }
        other => panic!("expected OnlyOutputAddressesFunded, got {other:?}"),
    }

    // Dust only.
    let no_outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let dust_only = [(addr_dust, min_input / 3)];
    match detect_no_selectable_inputs(dust_only.iter().copied(), &no_outputs, min_input)
        .expect("dust case")
    {
        PlatformWalletError::OnlyDustInputs {
            sub_min_count,
            sub_min_aggregate,
            min_input_amount,
        } => {
            assert_eq!(sub_min_count, 1);
            assert_eq!(sub_min_aggregate, min_input / 3);
            assert_eq!(min_input_amount, min_input);
        }
        other => panic!("expected OnlyDustInputs, got {other:?}"),
    }

    // Both: collision wins, dust info is preserved as auxiliary fields.
    let both = [(addr_out, min_input * 5), (addr_dust, min_input / 3)];
    match detect_no_selectable_inputs(both.iter().copied(), &outputs, min_input)
        .expect("combined case")
    {
        PlatformWalletError::OnlyOutputAddressesFunded {
            funded_outputs,
            sub_min_count,
            sub_min_aggregate,
            ..
        } => {
            assert_eq!(funded_outputs, vec![addr_out]);
            assert_eq!(sub_min_count, 1);
            assert_eq!(sub_min_aggregate, min_input / 3);
        }
        other => panic!("expected OnlyOutputAddressesFunded, got {other:?}"),
    }

    // No funded address → None (caller falls through to insufficient-balance).
    let no_funds = [(addr_out, 0u64), (addr_dust, 0u64)];
    assert!(detect_no_selectable_inputs(no_funds.iter().copied(), &outputs, min_input).is_none());
}

/// PA-001b: the change-address override must add exactly one extra output
/// absorbing `Σ inputs − Σ user_outputs`, leaving `Σ inputs == Σ outputs`
/// so the protocol's structural invariant still holds.
#[test]
fn augment_outputs_with_change_adds_residual_output() {
    let user_target = p2pkh(0x22);
    let change_addr = p2pkh(0x33);
    let user_outputs = outputs_for(user_target, 5_000_000);
    let pv = LATEST_PLATFORM_VERSION;
    let outputs =
        augment_outputs_with_change(user_outputs, change_addr, 60_000_000, pv).expect("augment");
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs.get(&user_target), Some(&5_000_000));
    assert_eq!(
        outputs.get(&change_addr),
        Some(&55_000_000),
        "change output must absorb exactly the surplus"
    );
    let output_sum: Credits = outputs.values().sum();
    assert_eq!(
        output_sum, 60_000_000,
        "Σ outputs must equal input sum (Σ inputs == Σ outputs invariant)"
    );
}

/// PA-001b: the override must reject a `change_addr` that already appears
/// in the caller's user outputs to prevent a silent merge.
#[test]
fn augment_outputs_with_change_rejects_duplicate_address() {
    let target = p2pkh(0x44);
    let user_outputs = outputs_for(target, 5_000_000);
    let pv = LATEST_PLATFORM_VERSION;
    let err = augment_outputs_with_change(user_outputs, target, 60_000_000, pv)
        .expect_err("change_addr equal to user output must be rejected");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(
                msg.contains("already appears in user_outputs"),
                "unexpected message: {msg}"
            );
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

/// PA-001b: when `Σ user_outputs ≥ Σ inputs` there is no surplus to route.
/// The wrapper must reject rather than emit a zero-credit (or underflowing)
/// change output.
#[test]
fn augment_outputs_with_change_rejects_no_surplus() {
    let target = p2pkh(0x55);
    let change_addr = p2pkh(0x66);
    let user_outputs = outputs_for(target, 60_000_000);
    let pv = LATEST_PLATFORM_VERSION;
    let err = augment_outputs_with_change(user_outputs, change_addr, 60_000_000, pv)
        .expect_err("equal sums must be rejected: nothing to route as change");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(msg.contains("no surplus"), "unexpected message: {msg}");
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

/// QA-001: residual in the `(0, min_output_amount)` band must be rejected
/// before the chain does (`OutputBelowMinimumError`, code 10810). The
/// existing tests cover residual=0 (no-surplus) and residual=55M (well
/// above min); this fills the gap in the middle.
#[test]
fn augment_outputs_with_change_rejects_sub_minimum_residual() {
    let target = p2pkh(0x77);
    let change_addr = p2pkh(0x88);
    let pv = LATEST_PLATFORM_VERSION;
    let min_output = pv.dpp.state_transitions.address_funds.min_output_amount;
    // Pick a residual strictly between 0 and min_output_amount.
    let residual = min_output - 1;
    let user_output_amount = 5_000_000u64;
    let user_outputs = outputs_for(target, user_output_amount);
    let input_sum = user_output_amount + residual;

    let err = augment_outputs_with_change(user_outputs, change_addr, input_sum, pv)
        .expect_err("sub-min residual must be rejected pre-broadcast");
    match err {
        PlatformWalletError::ChangeBelowMinimumOutput {
            change_amount,
            min_output_amount,
        } => {
            assert_eq!(change_amount, residual);
            assert_eq!(min_output_amount, min_output);
        }
        other => panic!("expected ChangeBelowMinimumOutput, got {other:?}"),
    }
}

/// `validate_change_address` rejects collisions with user_outputs OR
/// the input map; otherwise it accepts.
#[test]
fn validate_change_address_rejects_both_collision_shapes() {
    let target = p2pkh(0xAA);
    let input = p2pkh(0xBB);
    let other = p2pkh(0xCC);
    let user_outputs = outputs_for(target, 5_000_000);
    let input_keys = std::iter::once(&input);

    // Collision with user_outputs.
    let err = validate_change_address(&target, &user_outputs, input_keys.clone())
        .expect_err("user_outputs collision");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(msg.contains("already appears in user_outputs"), "{msg}");
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }

    // Collision with inputs.
    let err = validate_change_address(&input, &user_outputs, input_keys.clone())
        .expect_err("input collision");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(msg.contains("also appears in the input map"), "{msg}");
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }

    // Fresh address — accepted.
    validate_change_address(&other, &user_outputs, input_keys)
        .expect("fresh change_addr must validate");
}

/// `[ReduceOutput(0)]` Phase 3 success: two-input prefix where the trim
/// drops the last entry below `min_input_amount` and the donor has the
/// headroom to lift it back. Verifies the shift lands both entries
/// exactly at min_input and the donor's remaining consumption stays
/// ≥ min_input.
#[test]
fn reduce_output_phase3_donor_lift_success() {
    let addr_a = p2pkh(0xA1); // larger balance → donor
    let addr_b = p2pkh(0xB2); // smaller balance → last (gets trimmed)
    let target = p2pqkh(0x99);
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    // candidates are caller-supplied in balance-descending order.
    // total_output leaves only 10_000 on the last entry after trim,
    // forcing Phase 3 donor lift up to `min_input`.
    let addr_a_balance = 109_000_000u64;
    let addr_b_balance = min_input; // exactly min_input
    let total_output = addr_a_balance + min_input - 90_000;
    let outputs = outputs_for(target, total_output);
    let candidates = vec![(addr_a, addr_a_balance), (addr_b, addr_b_balance)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

    let selected =
        select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
            .expect("Phase 3 donor lift must succeed");

    // Both entries end exactly at expected post-shift values.
    let consumed_a = selected[&addr_a];
    let consumed_b = selected[&addr_b];
    assert_eq!(consumed_b, min_input, "last lifted back to min_input");
    assert_eq!(
        consumed_a,
        addr_a_balance - 90_000,
        "donor consumes its balance minus the shift"
    );
    let input_sum: Credits = selected.values().sum();
    assert_eq!(input_sum, total_output, "Σ inputs == total_output");

    assert_selection_validates(&selected, &outputs, fee_strategy, pv);
}

/// `[ReduceOutput(0)]` Phase 3 failure: trim drops the last entry below
/// `min_input_amount` and no peer has the headroom to donate. The
/// selector must error out rather than ship a sub-minimum input.
#[test]
fn reduce_output_phase3_redistribution_fails_when_no_donor() {
    let addr_a = p2pkh(0x01); // donor candidate (only peer); exactly min_input → no headroom
    let addr_b = p2pkh(0x02); // last entry, gets trimmed below min_input
    let target = p2pkh(0x99);
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    // Both candidates have exactly min_input balance. Prefix covers
    // total_output by including both; the trim drops addr_b below
    // min_input and addr_a (min_input == 100_000) cannot give any
    // positive amount without dropping below min_input itself.
    let addr_a_balance = min_input;
    let addr_b_balance = min_input;
    let total_output = min_input + (min_input / 10); // 110_000: requires both inputs
    let outputs = outputs_for(target, total_output);
    let candidates = vec![(addr_a, addr_a_balance), (addr_b, addr_b_balance)];
    let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

    let err = select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
        .expect_err("no donor with headroom — must error");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(
                msg.contains("Cannot satisfy per-input minimum"),
                "unexpected message: {msg}"
            );
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

/// `[ReduceOutput(0)]` Phase 1 failure: aggregate candidate balance is
/// below `total_output`. The selector must reject with the
/// insufficient-balance diagnostic.
#[test]
fn reduce_output_phase1_insufficient_aggregate_balance() {
    let addr_a = p2pkh(0x01);
    let addr_b = p2pkh(0x02);
    let target = p2pkh(0x99);
    let pv = LATEST_PLATFORM_VERSION;
    let min_input = pv.dpp.state_transitions.address_funds.min_input_amount;

    let candidates = vec![(addr_a, min_input), (addr_b, min_input)];
    let total_output = min_input * 3; // > Σ balances (= 2 * min_input)
    let outputs = outputs_for(target, total_output);
    let fee_strategy = vec![AddressFundsFeeStrategyStep::ReduceOutput(0)];

    let err = select_inputs_reduce_output(candidates, &outputs, total_output, &fee_strategy, pv)
        .expect_err("aggregate balance below total_output — must error");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(
                msg.contains("Insufficient balance"),
                "unexpected message: {msg}"
            );
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

/// Build a `PlatformAddressWallet` wired with a stub asset-lock manager
/// for tests that short-circuit before any I/O. The asset-lock manager
/// is constructed but never exercised — the rejection arms under test
/// fire before any of its methods are called.
fn build_short_circuit_wallet() -> crate::wallet::platform_addresses::PlatformAddressWallet {
    use crate::broadcaster::SpvBroadcaster;
    use crate::events::PlatformEventManager;
    use crate::spv::SpvRuntime;
    use crate::wallet::asset_lock::manager::AssetLockManager;
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::platform_addresses::PlatformAddressWallet;
    use std::sync::Arc;
    use tokio::sync::{Notify, RwLock};

    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let wallet_manager = Arc::new(RwLock::new(key_wallet_manager::WalletManager::new(
        sdk.network,
    )));
    let persister = WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence));
    let event_manager = Arc::new(PlatformEventManager::new(Vec::new()));
    let spv = Arc::new(SpvRuntime::new(Arc::clone(&wallet_manager), event_manager));
    let broadcaster = Arc::new(SpvBroadcaster::new(spv));
    let asset_locks = Arc::new(AssetLockManager::new(
        Arc::clone(&sdk),
        Arc::clone(&wallet_manager),
        [0u8; 32],
        Arc::new(Notify::new()),
        broadcaster,
        persister.clone(),
        // No wallet is registered under this id; nothing builds here.
        Arc::new(WalletGeneration::new()),
    ));
    PlatformAddressWallet::new_unbound(sdk, wallet_manager, [0u8; 32], asset_locks, persister)
}

/// CMT-007: `transfer_with_change_address` must reject
/// `InputSelection::Auto` before doing any I/O. The rejection happens
/// in the wrapper's own match arm, well before any wallet-manager or
/// broadcaster method is touched.
#[tokio::test]
async fn transfer_with_change_address_rejects_auto_selection() {
    let wallet = build_short_circuit_wallet();
    let signer = NullSigner;
    let target = p2pkh(0x77);
    let outputs: BTreeMap<PlatformAddress, Credits> = outputs_for(target, 10_000_000);
    let change_addr = p2pkh(0x88);
    let fee_strategy = FeeStrategyByAddress::reduce_output(target);

    let err = wallet
        .transfer_with_change_address(
            0,
            InputSelection::Auto,
            outputs,
            Some(change_addr),
            fee_strategy,
            None,
            &signer,
        )
        .await
        .expect_err("Auto + Some(change_addr) must error");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(
                msg.contains("InputSelection::Explicit"),
                "unexpected message: {msg}"
            );
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}

#[tokio::test]
async fn should_refuse_the_withdrawal_only_amount_selection_in_a_transfer() {
    let wallet = build_short_circuit_wallet();
    let signer = NullSigner;
    let outputs: BTreeMap<PlatformAddress, Credits> = outputs_for(p2pkh(0x77), 10_000_000);

    let err = wallet
        .transfer(
            0,
            InputSelection::AutoForAmount(10_000_000),
            outputs,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            None,
            &signer,
        )
        .await
        .expect_err("a transfer takes its amount from the outputs");

    assert!(
        matches!(err, PlatformWalletError::InvalidParameter(_)),
        "expected InvalidParameter, got {err:?}"
    );
}

/// Smoke test for the standard `transfer_with_change_address` entry: a
/// `BTreeMap` of user outputs reaches the "Auto + Some(change_addr)"
/// rejection arm without any I/O. Pins the public-API parameter type.
#[tokio::test]
async fn transfer_with_change_address_accepts_btreemap_outputs() {
    let wallet = build_short_circuit_wallet();
    let signer = NullSigner;
    let target = p2pkh(0x77);
    let outputs: BTreeMap<PlatformAddress, Credits> = outputs_for(target, 10_000_000);
    let change_addr = p2pkh(0x88);
    let fee_strategy = FeeStrategyByAddress::reduce_output(target);

    let err = wallet
        .transfer_with_change_address(
            0,
            InputSelection::Auto,
            outputs,
            Some(change_addr),
            fee_strategy,
            None,
            &signer,
        )
        .await
        .expect_err("Auto + Some(change_addr) must error");
    assert!(matches!(err, PlatformWalletError::AddressOperation(_)));
}

// The `inputs ∪ outputs` translation (external-recipient filtering,
// missing-info-as-zero) now lives in the shared reconciliation seam —
// see `build_entries_drops_unresolved_and_zeroes_missing_info` in
// `provider.rs`.

/// Signer used only by tests that exercise paths which short-circuit
/// before any signing happens. Never produces a signature.
#[derive(Debug)]
pub(super) struct NullSigner;

#[async_trait::async_trait]
impl dpp::identity::signer::Signer<PlatformAddress> for NullSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::platform_value::BinaryData, dpp::ProtocolError> {
        unreachable!("NullSigner used by a test path that should short-circuit before signing")
    }

    async fn sign_create_witness(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        unreachable!("NullSigner used by a test path that should short-circuit before signing")
    }

    fn can_sign_with(&self, _key: &PlatformAddress) -> bool {
        false
    }
}

// -- FeeStrategyByAddress::to_indexed -----------------------------------

/// Build a 3-row outputs map keyed by `addrs[0..3]` (assumed lex-ordered
/// by the caller). Values are arbitrary, only the keys matter for index
/// resolution.
fn three_output_map(addrs: [PlatformAddress; 3]) -> BTreeMap<PlatformAddress, Credits> {
    let mut m = BTreeMap::new();
    m.insert(addrs[0], 100);
    m.insert(addrs[1], 200);
    m.insert(addrs[2], 300);
    m
}

fn three_input_map(addrs: [PlatformAddress; 3]) -> BTreeMap<PlatformAddress, Credits> {
    let mut m = BTreeMap::new();
    m.insert(addrs[0], 10);
    m.insert(addrs[1], 20);
    m.insert(addrs[2], 30);
    m
}

#[test]
fn reduce_output_resolves_smallest_to_index_zero() {
    let a = p2pkh(0x01);
    let b = p2pkh(0x02);
    let c = p2pkh(0x03);
    let outputs = three_output_map([a, b, c]);
    let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let indexed = FeeStrategyByAddress::reduce_output(a)
        .to_indexed(&inputs, &outputs)
        .expect("resolve");
    assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
}

#[test]
fn reduce_output_resolves_middle_to_correct_index() {
    let a = p2pkh(0x01);
    let b = p2pkh(0x02);
    let c = p2pkh(0x03);
    let outputs = three_output_map([a, b, c]);
    let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let indexed = FeeStrategyByAddress::reduce_output(b)
        .to_indexed(&inputs, &outputs)
        .expect("resolve");
    assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(1)]);
}

#[test]
fn reduce_output_resolves_largest_to_last_index() {
    let a = p2pkh(0x01);
    let b = p2pkh(0x02);
    let c = p2pkh(0x03);
    let outputs = three_output_map([a, b, c]);
    let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let indexed = FeeStrategyByAddress::reduce_output(c)
        .to_indexed(&inputs, &outputs)
        .expect("resolve");
    assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(2)]);
}

#[test]
fn deduct_from_input_resolves_at_each_position() {
    let a = p2pkh(0x10);
    let b = p2pkh(0x20);
    let c = p2pkh(0x30);
    let inputs = three_input_map([a, b, c]);
    let outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let cases = [(a, 0u16), (b, 1u16), (c, 2u16)];
    for (addr, expected) in cases {
        let indexed = FeeStrategyByAddress::deduct_from_input(addr)
            .to_indexed(&inputs, &outputs)
            .expect("resolve");
        assert_eq!(
            indexed,
            vec![AddressFundsFeeStrategyStep::DeductFromInput(expected)]
        );
    }
}

#[test]
fn multi_step_resolves_each_independently() {
    let in_a = p2pkh(0x10);
    let in_b = p2pkh(0x20);
    let out_a = p2pkh(0x40);
    let out_b = p2pkh(0x50);
    let inputs = {
        let mut m = BTreeMap::new();
        m.insert(in_a, 10u64);
        m.insert(in_b, 20u64);
        m
    };
    let outputs = {
        let mut m = BTreeMap::new();
        m.insert(out_a, 100u64);
        m.insert(out_b, 200u64);
        m
    };

    let strategy = FeeStrategyByAddress(vec![
        FeeStrategyStepByAddress::DeductFromInputAddress(in_b),
        FeeStrategyStepByAddress::ReduceOutputAddress(out_b),
    ]);
    let indexed = strategy.to_indexed(&inputs, &outputs).expect("resolve");
    assert_eq!(
        indexed,
        vec![
            AddressFundsFeeStrategyStep::DeductFromInput(1),
            AddressFundsFeeStrategyStep::ReduceOutput(1),
        ]
    );
}

#[test]
fn unknown_input_address_yields_input_not_found() {
    let known = p2pkh(0x10);
    let unknown = p2pkh(0xFF);
    let mut inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    inputs.insert(known, 10);
    let outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let err = FeeStrategyByAddress::deduct_from_input(unknown)
        .to_indexed(&inputs, &outputs)
        .expect_err("must fail");
    assert!(matches!(
        err,
        FeeStrategyResolveError::InputAddressNotFound(addr) if addr == unknown
    ));
}

#[test]
fn unknown_output_address_yields_output_not_found() {
    let known = p2pkh(0x40);
    let unknown = p2pkh(0xFF);
    let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    let mut outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    outputs.insert(known, 100);

    let err = FeeStrategyByAddress::reduce_output(unknown)
        .to_indexed(&inputs, &outputs)
        .expect_err("must fail");
    assert!(matches!(
        err,
        FeeStrategyResolveError::OutputAddressNotFound(addr) if addr == unknown
    ));
}

/// Regression: with `user_outputs = { 0x02, 0x03 }` and a lex-smaller
/// change address `0x01` inserted by augmentation, a fee strategy
/// targeting `0x03` must resolve to index **2**, not 1. The pre-refactor
/// indexed API silently produced index 1 (caller's pre-augmentation
/// position), misrouting the fee. The address-keyed API resolves against
/// the final outputs map and produces index 2.
#[test]
fn reduce_output_handles_non_zero_index_shift_after_augmentation() {
    let change = p2pkh(0x01);
    let user_a = p2pkh(0x02);
    let user_b = p2pkh(0x03);

    // Final outputs as seen by the signer (post-augmentation).
    let mut final_outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    final_outputs.insert(change, 50);
    final_outputs.insert(user_a, 100);
    final_outputs.insert(user_b, 200);

    let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let indexed = FeeStrategyByAddress::reduce_output(user_b)
        .to_indexed(&inputs, &final_outputs)
        .expect("resolve");
    assert_eq!(
        indexed,
        vec![AddressFundsFeeStrategyStep::ReduceOutput(2)],
        "user_b is at index 2 of the post-augmentation lex order, not 1"
    );
}

/// The old wrapper rejected `[ReduceOutput(0)]` when the change address
/// was lex-smaller than every user output, because it assumed the index
/// referred to the caller's mental model rather than the final map. With
/// the address-keyed API this is now a legitimate, supported call:
/// targeting the change row by address resolves to whatever index it
/// occupies in the final outputs map.
#[test]
fn reduce_output_targeting_lex_smallest_change_address_is_allowed() {
    let change = p2pkh(0x01);
    let user_a = p2pkh(0x02);
    let user_b = p2pkh(0x03);

    let mut final_outputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    final_outputs.insert(change, 50);
    final_outputs.insert(user_a, 100);
    final_outputs.insert(user_b, 200);

    let inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();

    let indexed = FeeStrategyByAddress::reduce_output(change)
        .to_indexed(&inputs, &final_outputs)
        .expect("resolve must succeed; old heuristic is gone");
    assert_eq!(indexed, vec![AddressFundsFeeStrategyStep::ReduceOutput(0)]);
}

/// CMT-003: when the wrapper resolves `ReduceOutputAddress` to an output
/// row whose amount is below the static `estimated_fee`, it must reject
/// pre-broadcast with a typed `AddressOperation` error rather than letting
/// the chain refuse it with a generic `fee_fully_covered = false`.
#[tokio::test]
async fn transfer_with_change_address_rejects_sub_fee_reduce_output_target() {
    let wallet = build_short_circuit_wallet();
    let signer = NullSigner;
    let target = p2pkh(0x77);
    let input_addr = p2pkh(0x11);
    // Target output amount well below `estimate_min_fee(1, 1, _)`
    // (≈6.5M credits): the guard must fire.
    let outputs = outputs_for(target, 100_000);
    let mut inputs: BTreeMap<PlatformAddress, Credits> = BTreeMap::new();
    inputs.insert(input_addr, 100_000);
    let fee_strategy = FeeStrategyByAddress::reduce_output(target);

    let err = wallet
        .transfer_with_change_address(
            0,
            InputSelection::Explicit(inputs),
            outputs,
            None,
            fee_strategy,
            None,
            &signer,
        )
        .await
        .expect_err("sub-fee ReduceOutput target must be rejected");
    match err {
        PlatformWalletError::AddressOperation(msg) => {
            assert!(
                msg.contains("cannot absorb estimated fee"),
                "unexpected message: {msg}"
            );
            assert!(
                msg.contains("ReduceOutput target at index"),
                "unexpected message: {msg}"
            );
        }
        other => panic!("expected AddressOperation, got {other:?}"),
    }
}
