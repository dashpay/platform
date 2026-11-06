use std::assert_matches;
#[test]
fn should_bound_token_pool_spends_and_price_them_as_consensus_does() {
    let platform_version = PlatformVersion::latest();
    for kind in [
        TokenPoolSpendKind::ShieldedTransfer,
        TokenPoolSpendKind::Unshield,
    ] {
        let max_token_notes = kind.max_token_notes(platform_version).unwrap();
        assert!(max_token_notes >= 1, "{kind:?}");
        let token_actions = token_pool_spend_token_actions(max_token_notes);
        assert!(
            kind.max_fee_notes(token_actions, platform_version).unwrap() >= 1,
            "{kind:?}: the largest token bundle still leaves room for a fee note"
        );
        assert_eq!(
            ShieldedFeeKind::TokenPoolSpend {
                kind,
                token_actions: 3
            }
            .compute(2, platform_version)
            .unwrap(),
            kind.fee(3, 2, platform_version).unwrap()
        );
    }
    assert_eq!(token_pool_spend_token_actions(1), 2);
    assert_eq!(token_pool_spend_token_actions(3), 3);
    assert_eq!(
        TokenPoolSpendKind::Unshield
            .fee(2, 2, platform_version)
            .unwrap(),
        compute_token_unshield_with_shielded_fee_fee(2, 2, platform_version).unwrap()
    );
    assert_eq!(
        TokenPoolSpendKind::ShieldedTransfer
            .fee(2, 2, platform_version)
            .unwrap(),
        compute_token_shielded_transfer_with_shielded_fee_fee(2, 2, platform_version).unwrap()
    );
}
use super::*;

fn test_note(value: u64, position: u64) -> ShieldedNote {
    ShieldedNote {
        note_data: Vec::new(),
        position,
        cmx: [0u8; 32],
        nullifier: [position as u8; 32],
        block_height: 0,
        is_spent: false,
        value,
    }
}

#[test]
fn test_equal_value_notes_select_the_same_in_any_insertion_order() {
    let platform_version = PlatformVersion::latest();
    let a = test_note(1_000_000_000_000, 1);
    let b = test_note(1_000_000_000_000, 2);
    let forward = vec![a.clone(), b.clone()];
    let reverse = vec![b, a];
    let plan = |notes: &[ShieldedNote]| {
        plan_spend(
            notes,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(1_000),
            platform_version,
        )
        .unwrap()
    };
    let (forward, reverse) = (plan(&forward), plan(&reverse));
    assert_eq!(forward.nullifiers, reverse.nullifiers);
    assert_eq!(forward.digest, reverse.digest);
    assert_eq!(forward.nullifiers, vec![[1u8; 32]]);
}

#[test]
fn test_select_exact_amount() {
    let notes = vec![test_note(100, 0), test_note(200, 1), test_note(300, 2)];
    let result = select_notes(&notes, 300, 0).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].value, 300);
}

#[test]
fn test_select_for_denomination_rejects_non_member_before_proof() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![test_note(u64::MAX / 2, 0)];
    let err = select_notes_for_denomination(&notes, 12_345, 1, 1, platform_version).unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedBuildError(ref m) if m.contains("not a member"));
}

#[test]
fn test_select_for_denomination_accepts_member() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64; // 0.1 DASH — a member of both the v12 and v13 sets.
    let notes = vec![test_note(denomination + 1, 0)];
    let (selected, total, _fee) =
        select_notes_for_denomination(&notes, denomination, 1, 1, platform_version).unwrap();
    assert_eq!(selected.len(), 1);
    assert!(total >= denomination);
}

#[test]
fn test_select_for_a_private_document_create_covers_its_fee_alone() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedFeeKind::PrivateDocumentCreate {
        entry_count: 1,
        entry_size: 589,
    };
    let fee = kind.compute(2, platform_version).unwrap();
    assert_eq!(
        fee,
        compute_private_document_create_from_shielded_pool_fee(2, 1, 589, platform_version)
            .unwrap()
    );
    assert_eq!(fee, 114_140_000 + (589 + 32) * 27_400 + 10_000_000);

    let notes = vec![test_note(fee, 0), test_note(fee - 1, 1)];
    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        0,
        2,
        kind,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, fee, fee));
    assert_matches!(
        select_notes_with_fee(
            &notes[1..],
            0,
            2,
            kind,
            ChangeRequirement::Optional,
            platform_version
        ),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
}

#[test]
fn should_reserve_a_token_purchase_price_plus_the_fee_the_builder_charges() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedFeeKind::TokenPurchase;
    for fee_actions in [2usize, 3, 7] {
        assert_eq!(
            kind.compute(fee_actions, platform_version).unwrap(),
            compute_token_purchase_from_shielded_pool_fee(2, fee_actions, platform_version)
                .unwrap()
        );
    }
    let fee = compute_token_purchase_from_pool_fee(2, platform_version).unwrap();
    let price = 5_000_000u64;

    let notes = vec![test_note(price + fee, 0), test_note(price + fee - 1, 1)];
    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        price,
        2,
        kind,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, price + fee, fee));
    assert_matches!(
        select_notes_with_fee(
            &notes[1..],
            price,
            2,
            kind,
            ChangeRequirement::Optional,
            platform_version
        ),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
}

#[test]
fn should_bound_a_token_purchase_to_the_notes_that_fit_the_size_limit() {
    let latest = PlatformVersion::latest();
    let action_cap = usize::from(latest.system_limits.max_shielded_transition_actions);
    assert_eq!(max_token_purchase_fee_notes(latest).unwrap(), action_cap);
    assert!(
        token_purchase_wire_size(action_cap).unwrap()
            <= latest.system_limits.max_state_transition_size
    );

    for protocol_version in [14, 15] {
        let platform_version = PlatformVersion::get(protocol_version).unwrap();
        let max = platform_version.system_limits.max_state_transition_size;
        assert_eq!(
            max_token_purchase_fee_notes(platform_version).unwrap(),
            3,
            "protocol version {protocol_version}"
        );
        assert!(token_purchase_wire_size(3).unwrap() <= max);
        assert!(token_purchase_wire_size(4).unwrap() > max);
    }
    assert_eq!(
        Proof::expected_proof_size(2) + Proof::expected_proof_size(4),
        19_072
    );
}

#[test]
fn should_check_a_token_purchase_count_as_basic_structure_does() {
    assert!(ensure_token_purchase_count(1).is_ok());
    assert!(ensure_token_purchase_count(MAX_DISTRIBUTION_PARAM).is_ok());
    for count in [0, MAX_DISTRIBUTION_PARAM + 1, u64::MAX] {
        assert_matches!(
            ensure_token_purchase_count(count),
            Err(PlatformWalletError::InvalidParameter(_))
        );
    }
}

#[test]
fn should_price_a_multi_note_token_purchase_by_its_selected_note_count() {
    let platform_version = PlatformVersion::latest();
    let price = 1_000_000u64;
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(60_000_000, i)).collect();
    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        price,
        2,
        ShieldedFeeKind::TokenPurchase,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();
    assert!(selected.len() > 2);
    assert_eq!(
        exact_fee,
        compute_token_purchase_from_shielded_pool_fee(2, selected.len(), platform_version).unwrap()
    );
    assert!(total >= price + exact_fee);
}

#[test]
fn test_select_needs_multiple() {
    let notes = vec![test_note(100, 0), test_note(200, 1), test_note(150, 2)];
    let result = select_notes(&notes, 300, 0).unwrap();
    assert_eq!(result.len(), 2);
    let total: u64 = result.iter().map(|n| n.value).sum();
    assert!(total >= 300);
}

#[test]
fn test_select_with_fee() {
    let notes = vec![test_note(500, 0), test_note(300, 1)];
    let result = select_notes(&notes, 400, 50).unwrap();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].value, 500);
}

#[test]
fn test_select_insufficient_balance() {
    let notes = vec![test_note(100, 0), test_note(200, 1)];
    let result = select_notes(&notes, 400, 0);
    assert!(result.is_err());
    match result.unwrap_err() {
        PlatformWalletError::ShieldedInsufficientBalance {
            available,
            required,
        } => {
            assert_eq!(available, 300);
            assert_eq!(required, 400);
        }
        other => panic!("unexpected error: {:?}", other),
    }
}

#[test]
fn test_select_empty_notes() {
    let notes: Vec<ShieldedNote> = vec![];
    let result = select_notes(&notes, 100, 0);
    assert_matches!(
        result.unwrap_err(),
        PlatformWalletError::ShieldedNoUnspentNotes
    );
}

#[test]
fn test_select_overflow_protection() {
    let notes = vec![test_note(100, 0)];
    let result = select_notes(&notes, u64::MAX, 1);
    assert!(result.is_err());
}

#[test]
fn test_select_notes_with_fee_pads_to_orchard_min_actions() {
    let platform_version = PlatformVersion::latest();
    let min_fee_2 = compute_minimum_shielded_fee(2, platform_version).unwrap();
    let amount = 1_000_000u64;
    let notes = vec![test_note(amount + min_fee_2 + 5, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        1,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + min_fee_2 + 5);
    // One spend and one output still price as 2 actions: Orchard's BundleType::DEFAULT pads
    // every bundle to its 2-action minimum, and the selector inherits that from the shared
    // `shielded_bundle_action_count` layout rule rather than a caller-supplied floor.
    assert_eq!(exact_fee, min_fee_2);
}

/// A multi-output transfer reserves against `recipients + 1` outputs, because the bundle
/// publishes `max(spends, recipients + 1, 2)` actions and a ShieldedTransfer's
/// `value_balance` must equal `compute_minimum_shielded_fee(actions.len())` EXACTLY. If the
/// reservation used the 2-action floor instead, it would under-reserve and the builder's
/// carved fee would not match what was reserved.
#[test]
fn test_select_notes_with_fee_reserves_multi_output_action_floor() {
    let platform_version = PlatformVersion::latest();
    // Two recipient notes + change = 3 outputs → a 3-action bundle even with one spend.
    let num_outputs = 3;
    let min_fee_3 = compute_minimum_shielded_fee(3, platform_version).expect("fee");
    let min_fee_2 = compute_minimum_shielded_fee(2, platform_version).expect("fee");
    assert!(
        min_fee_3 > min_fee_2,
        "a 3-action bundle must cost more than a 2-action one"
    );

    let amount = 3_000_000_000u64; // the invite denomination, split across two notes
                                   // A single note covering amount + the 3-action fee (plus change).
    let notes = vec![test_note(amount + min_fee_3 + 1, 0)];

    let (selected, _total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        num_outputs,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    )
    .expect("selection ok");

    assert_eq!(selected.len(), 1);
    assert_eq!(
        exact_fee, min_fee_3,
        "one spend but three outputs must reserve the 3-action fee, not the 2-action floor"
    );
}

/// THE regression pin for the exact-fit selection bug.
///
/// `build_shielded_transfer_transition_multi` always emits a change output and so requires
/// the spent value to STRICTLY exceed `sum(amounts) + fee`. With notes valued
/// `[amount + fee, 1]`, largest-first selection used to stop on the exact-coverage note
/// alone: the reservation succeeded, the builder then rejected the spend, and a wallet that
/// could have funded it by taking the remaining credit reported a failure.
/// [`ChangeRequirement::StrictlyPositive`] makes the selector demand that extra credit.
#[test]
fn test_select_notes_with_fee_strict_change_takes_one_more_credit() {
    let platform_version = PlatformVersion::latest();
    // Two recipient notes + change = 3 outputs → the 3-action bundle the multi-output
    // transfer reserves against.
    let num_outputs = 3;
    let fee = compute_minimum_shielded_fee(num_outputs, platform_version).expect("fee");
    let amount = 3_000_000_000u64;

    // The reviewer's shape: one note covering `amount + fee` exactly, plus a single credit.
    let notes = vec![test_note(amount + fee, 0), test_note(1, 1)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        num_outputs,
        ShieldedFeeKind::Base,
        ChangeRequirement::StrictlyPositive,
        platform_version,
    )
    .expect("a wallet holding amount + fee + 1 must be able to fund a multi-output transfer");

    assert_eq!(
        selected.len(),
        2,
        "the exact-coverage note alone leaves zero change; the extra credit must be selected"
    );
    assert_eq!(
        exact_fee, fee,
        "two spends still sit under the 3-action floor"
    );
    assert!(
        total > amount.saturating_add(exact_fee),
        "the selection must leave STRICTLY positive change ({total} > {amount} + {exact_fee})"
    );

    // Same wallet under the permissive contract stops on the exact-coverage note — the state
    // the builder rejects. This is what the strict variant exists to prevent.
    let (permissive, permissive_total, permissive_fee) = select_notes_with_fee(
        &notes,
        amount,
        num_outputs,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    )
    .expect("selection ok");
    assert_eq!(permissive.len(), 1);
    assert_eq!(
        permissive_total,
        amount + permissive_fee,
        "the permissive contract accepts exact coverage — zero change"
    );
}

/// One credit short of the strict requirement is a genuine insufficient balance, and the
/// reported `required` must include the change credit so the caller sees the real shortfall.
#[test]
fn test_select_notes_with_fee_strict_change_reports_the_extra_credit_as_required() {
    let platform_version = PlatformVersion::latest();
    let num_outputs = 3;
    let fee = compute_minimum_shielded_fee(num_outputs, platform_version).expect("fee");
    let amount = 3_000_000_000u64;
    // Exactly `amount + fee` and not a credit more.
    let notes = vec![test_note(amount + fee, 0)];

    let err = select_notes_with_fee(
        &notes,
        amount,
        num_outputs,
        ShieldedFeeKind::Base,
        ChangeRequirement::StrictlyPositive,
        platform_version,
    )
    .expect_err("exact coverage cannot fund a builder that demands positive change");

    match err {
        PlatformWalletError::ShieldedInsufficientBalance {
            available,
            required,
        } => {
            assert_eq!(available, amount + fee);
            assert_eq!(
                required,
                amount + fee + 1,
                "the required figure must include the change credit"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

/// An UNREPRESENTABLE strict-change requirement must be an error, never a saturated success.
///
/// Boundary: `amount + exact_fee == u64::MAX` with strict change, so the full requirement
/// (`amount + exact_fee + 1`) overflows u64. A saturating comparison would clamp it to
/// `u64::MAX`, which a crafted/corrupt store totaling exactly `u64::MAX` then satisfies via
/// `>=` — an `Ok` selection whose positive-change postcondition cannot hold (the builder
/// rejects it downstream). The note shape forces the greedy pass past the estimate-phase
/// target so the OVERFLOWING requirement is only reachable at the convergence re-check,
/// where the old code saturated (`select_notes`' own gates are checked and never see it).
#[test]
fn test_select_notes_with_fee_strict_change_overflow_is_an_error_not_saturation() {
    let platform_version = PlatformVersion::latest();
    let num_outputs = 2;
    let fee_2 = compute_minimum_shielded_fee(2, platform_version).expect("fee");
    let fee_3 = compute_minimum_shielded_fee(3, platform_version).expect("fee");
    assert!(fee_3 > fee_2, "the fee must grow with the action count");
    let fee_step = fee_3 - fee_2;

    // amount + fee_3 == u64::MAX exactly → the strict requirement is u64::MAX + 1.
    let amount = u64::MAX - fee_3;

    // Three notes summing to exactly u64::MAX, shaped so largest-first must take all three
    // to reach the estimate-phase target (the top two together stay strictly below it):
    // the selection lands on 3 actions, the fee converges from fee_2 up to fee_3, and the
    // re-check computes the overflowing full requirement.
    let notes = vec![
        test_note(u64::MAX - 2 * (fee_step + 10), 0),
        test_note(fee_step + 10, 1),
        test_note(fee_step + 10, 2),
    ];

    let err = select_notes_with_fee(
        &notes,
        amount,
        num_outputs,
        ShieldedFeeKind::Base,
        ChangeRequirement::StrictlyPositive,
        platform_version,
    )
    .expect_err("an unrepresentable requirement must be an error, not a saturated Ok");
    assert!(
        matches!(
            err,
            PlatformWalletError::ShieldedBuildError(ref m)
                if m.contains("overflows")
        ),
        "expected an overflow ShieldedBuildError, got: {err:?}"
    );
}

/// The strict floor must survive fee convergence: when the selector adds notes, the action
/// count (and therefore the fee) is recomputed, and the strict `total > amount + fee`
/// postcondition must hold against the RECOMPUTED fee, not the initial estimate.
#[test]
fn test_select_notes_with_fee_strict_change_holds_after_fee_reconvergence() {
    let platform_version = PlatformVersion::latest();
    let num_outputs = 3;
    let amount = 1_000_000u64;
    // Many equal mid-size notes, so several must be selected and the action count — and with
    // it the fee — climbs past the 3-action floor during convergence.
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(60_000_000, i)).collect();

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        num_outputs,
        ShieldedFeeKind::Base,
        ChangeRequirement::StrictlyPositive,
        platform_version,
    )
    .expect("selection ok");

    let expected_fee = compute_minimum_shielded_fee(
        shielded_bundle_action_count(selected.len(), num_outputs, 0, platform_version)
            .expect("shape within ceilings"),
        platform_version,
    )
    .expect("fee");
    assert_eq!(
        exact_fee, expected_fee,
        "the returned fee must match the selected action count"
    );
    assert!(
        total > amount.saturating_add(exact_fee),
        "strict change must hold against the recomputed fee"
    );
}

/// Two sub-denomination notes on one key are STRUCTURALLY forced to both be selected when
/// the spend targets the full denomination: the greedy selector takes the largest note first
/// and only stops once the accumulated value covers the target, and neither note alone can.
/// This is what removes Orchard's padding action (and its random, unreproducible dummy
/// nullifier) from the claim bundle.
#[test]
fn test_two_sub_denomination_notes_are_both_selected() {
    // The two shipped invite denominations, each split floor(D/2) + ceil(D/2).
    for denomination in [3_000_000_000u64, 25_000_000_000u64] {
        let lo = denomination / 2;
        let hi = denomination - lo;
        assert!(
            lo < denomination && hi < denomination,
            "each half must be strictly below the denomination"
        );

        let notes = vec![test_note(hi, 0), test_note(lo, 1)];
        // The claim targets the denomination exactly (fee metered from it, not added).
        let selected = select_notes(&notes, denomination, 0).expect("selection ok");
        assert_eq!(
            selected.len(),
            2,
            "both sub-denomination notes must be selected for denomination {denomination}"
        );
        let total: u64 = selected.iter().map(|n| n.value).sum();
        assert_eq!(total, denomination);
    }
}

/// Contrast: a SINGLE note worth the whole denomination stops the greedy selector after one
/// note — the one-note invite shape that leaves Orchard to pad the bundle with a dummy.
#[test]
fn test_single_full_denomination_note_selects_alone() {
    let denomination = 3_000_000_000u64;
    let notes = vec![test_note(denomination, 0)];
    let selected = select_notes(&notes, denomination, 0).expect("selection ok");
    assert_eq!(
        selected.len(),
        1,
        "a single full-denomination note covers the target alone, so the bundle needs padding"
    );
}

#[test]
fn test_select_notes_with_fee_uses_actual_action_count() {
    let platform_version = PlatformVersion::latest();
    let amount = 1_000_000u64;
    // Many equal mid-size notes so several are needed; the convergence loop must settle on
    // a fee that matches the actual selected-note (action) count, not Orchard's minimum pad.
    let note_val = 60_000_000u64;
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(note_val, i)).collect();

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();

    let expected_fee =
        compute_minimum_shielded_fee(selected.len().max(2), platform_version).unwrap();
    assert_eq!(exact_fee, expected_fee);
    assert!(total >= amount.saturating_add(exact_fee));
    assert!(selected.len() >= 2);
}

#[test]
fn test_select_notes_with_fee_withdrawal_reserves_document_cost() {
    let platform_version = PlatformVersion::latest();
    let base_fee_2 = compute_minimum_shielded_fee(2, platform_version).unwrap();
    let withdrawal_fee_2 = compute_shielded_withdrawal_fee(2, platform_version).unwrap();
    assert!(withdrawal_fee_2 > base_fee_2);

    let amount = 1_000_000u64;
    let notes = vec![test_note(amount + withdrawal_fee_2, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Withdrawal,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + withdrawal_fee_2);
    assert_eq!(exact_fee, withdrawal_fee_2);
}

#[test]
fn test_select_notes_with_fee_unshield_reserves_address_write_cost() {
    let platform_version = PlatformVersion::latest();
    let base_fee_2 = compute_minimum_shielded_fee(2, platform_version).unwrap();
    let unshield_fee_2 = compute_shielded_unshield_fee(2, platform_version).unwrap();
    assert!(unshield_fee_2 > base_fee_2);

    let amount = 1_000_000u64;
    let notes = vec![test_note(amount + unshield_fee_2, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Unshield,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + unshield_fee_2);
    assert_eq!(exact_fee, unshield_fee_2);
}

#[test]
fn test_select_notes_for_denomination_targets_denomination_only() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64; // 0.1 DASH in credits (a member of the set)
    let notes = vec![test_note(denomination, 0)];

    let (selected, total, predicted_fee) =
        select_notes_for_denomination(&notes, denomination, 1, 1, platform_version).unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(total, denomination);
    // The predicted fee is informational and must be strictly below the denomination (otherwise
    // the gate rejects). It equals the consensus identity-create fee for this action/key count.
    let expected_fee = compute_shielded_identity_create_fee(2, 1, platform_version).unwrap();
    assert_eq!(predicted_fee, expected_fee);
    assert!(predicted_fee < denomination);
}

#[test]
fn test_select_notes_for_denomination_fee_scales_with_keys() {
    let platform_version = PlatformVersion::latest();
    let denomination = 100_000_000_000u64; // 1 DASH in credits
    let notes = vec![test_note(denomination, 0)];

    let (_, _, fee_1_key) =
        select_notes_for_denomination(&notes, denomination, 1, 1, platform_version).unwrap();
    let (_, _, fee_5_keys) =
        select_notes_for_denomination(&notes, denomination, 1, 5, platform_version).unwrap();

    assert!(
        fee_5_keys > fee_1_key,
        "more identity keys must predict a higher fee ({fee_5_keys} > {fee_1_key})"
    );
}

#[test]
fn test_select_notes_for_denomination_rejects_denomination_below_fee() {
    let platform_version = PlatformVersion::latest();
    let predicted_fee = compute_shielded_identity_create_fee(2, 1, platform_version).unwrap();
    let denomination = predicted_fee;
    let notes = vec![test_note(denomination, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 1, 1, platform_version);
    assert_matches!(result, Err(PlatformWalletError::ShieldedBuildError(_)));
}

#[test]
fn test_select_notes_for_denomination_insufficient_balance() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64;
    let notes = vec![test_note(denomination - 1, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 1, 1, platform_version);
    assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
}

const NOTE: u64 = 100_000_000_000;

#[test]
fn should_plan_a_five_note_spend_at_the_five_action_fee() {
    let platform_version = PlatformVersion::latest();
    let notes: Vec<ShieldedNote> = (0..6).map(|i| test_note(NOTE, i)).collect();
    let amount = 4 * NOTE + 1;

    let plan = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(amount),
        platform_version,
    )
    .unwrap();

    let five_action_fee = compute_minimum_shielded_fee(5, platform_version).unwrap();
    assert_eq!(plan.fee, five_action_fee);
    assert!(plan.fee > compute_minimum_shielded_fee(2, platform_version).unwrap());
    assert_eq!(plan.note_count(), 5);
    assert_eq!(plan.amount, amount);
    assert_eq!(plan.total_input, 5 * NOTE);
    assert_eq!(plan.total_debited(), amount + five_action_fee);
    let (selected, total, fee) = select_notes_with_fee(
        &notes,
        amount,
        SPEND_MIN_ACTIONS,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();
    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    assert_eq!(
        (plan.nullifiers, plan.total_input, plan.fee),
        (nullifiers, total, fee)
    );
}

#[test]
fn should_plan_each_kind_against_its_spend_fee() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![test_note(NOTE, 0)];
    for (kind, fee) in [
        (
            ShieldedSpendKind::Transfer,
            compute_minimum_shielded_fee(2, platform_version),
        ),
        (
            ShieldedSpendKind::Unshield,
            compute_shielded_unshield_fee(2, platform_version),
        ),
        (
            withdrawal(1),
            compute_shielded_withdrawal_fee(2, platform_version),
        ),
        (
            ShieldedSpendKind::IdentityTopUp,
            compute_shielded_identity_top_up_fee(2, platform_version),
        ),
    ] {
        let plan = plan_spend(
            &notes,
            kind,
            ShieldedSpendAmount::Exact(NOTE / 2),
            platform_version,
        )
        .unwrap();
        assert_eq!(plan.fee, fee.unwrap(), "{kind:?}");
        assert_eq!((plan.kind, plan.note_count()), (kind, 1));
    }
}

#[test]
fn should_plan_a_sweep_as_the_balance_minus_the_fee_for_every_note() {
    let platform_version = PlatformVersion::latest();
    let mut notes: Vec<ShieldedNote> = (0..3).map(|i| test_note(NOTE + i, i)).collect();
    let mut spent = test_note(NOTE, 9);
    spent.is_spent = true;
    notes.push(spent);
    let balance = 3 * NOTE + 3;

    let plan = plan_spend(
        &notes,
        ShieldedSpendKind::Unshield,
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .unwrap();

    let fee = compute_shielded_unshield_fee(3, platform_version).unwrap();
    assert_eq!(plan.amount, balance - fee);
    assert_eq!(plan.fee, fee);
    assert_eq!(plan.total_debited(), balance);
    assert_eq!(plan.note_count(), 3);
}

#[test]
fn should_refuse_a_sweep_the_fee_eats() {
    let platform_version = PlatformVersion::latest();
    let fee = compute_minimum_shielded_fee(2, platform_version).unwrap();
    let notes = vec![test_note(fee, 0)];
    assert_matches!(
        plan_spend(
            &notes,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Sweep,
            platform_version,
        ),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
    assert_matches!(
        plan_spend(
            &[],
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Sweep,
            platform_version,
        ),
        Err(PlatformWalletError::ShieldedNoUnspentNotes)
    );
}

#[test]
fn should_refuse_to_plan_a_zero_amount() {
    let notes = vec![test_note(NOTE, 0)];
    assert_matches!(
        plan_spend(
            &notes,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(0),
            PlatformVersion::latest(),
        ),
        Err(PlatformWalletError::ShieldedBuildError(_))
    );
}

#[test]
fn should_hold_a_plan_only_for_its_own_selection() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedSpendKind::Transfer;
    let notes: Vec<ShieldedNote> = (0..3).map(|i| test_note(NOTE, i)).collect();
    let amount = ShieldedSpendAmount::Exact(2 * NOTE);
    let plan = plan_spend(&notes, kind, amount, platform_version).unwrap();
    fn selected<'a>(
        notes: &'a [ShieldedNote],
        kind: ShieldedSpendKind,
        platform_version: &PlatformVersion,
    ) -> (Vec<&'a ShieldedNote>, u64, u64) {
        select_notes_with_fee(
            notes,
            2 * NOTE,
            2,
            kind.fee_kind(),
            ChangeRequirement::Optional,
            platform_version,
        )
        .unwrap()
    }

    let (same, _, fee) = selected(&notes, kind, platform_version);
    ensure_plan_holds(&plan.digest, kind, 2 * NOTE, fee, &same, platform_version).unwrap();

    let mut grown = notes.clone();
    grown.push(test_note(10 * NOTE, 7));
    let (moved, _, fee) = selected(&grown, kind, platform_version);
    let err =
        ensure_plan_holds(&plan.digest, kind, 2 * NOTE, fee, &moved, platform_version).unwrap_err();
    assert_matches!(
        err,
        PlatformWalletError::ShieldedPlanChanged {
            fresh_selection: Some(ShieldedFreshSelection { note_count: 1, .. }),
        }
    );
    assert_ne!(
        plan_spend(&grown, kind, amount, platform_version)
            .unwrap()
            .digest,
        plan.digest
    );
    let err = ensure_plan_holds(
        &plan.digest,
        kind,
        2 * NOTE - 1,
        plan.fee,
        &same,
        platform_version,
    )
    .unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedPlanChanged { .. });
}

#[test]
fn should_sweep_the_large_note_when_dust_costs_more_than_it_adds() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![
        test_note(150_000_000, 0),
        test_note(1, 1),
        test_note(1, 2),
        test_note(1, 3),
    ];
    let two_action_fee = compute_minimum_shielded_fee(2, platform_version).unwrap();
    assert!(compute_minimum_shielded_fee(4, platform_version).unwrap() > 150_000_003);

    let plan = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .unwrap();

    assert_eq!(plan.note_count(), 2);
    assert!(plan.nullifiers.contains(&[0; 32]));
    assert_eq!(plan.fee, two_action_fee);
    assert_eq!(plan.amount, 150_000_001 - two_action_fee);
    assert_eq!(plan.total_debited(), plan.total_input);
}

#[test]
fn should_sweep_fewer_notes_than_all_when_one_costs_more_than_it_adds() {
    let platform_version = PlatformVersion::latest();
    let dust = 1_000;
    let notes = vec![
        test_note(NOTE, 0),
        test_note(NOTE, 1),
        test_note(NOTE, 2),
        test_note(dust, 3),
    ];
    let fee = |actions| compute_minimum_shielded_fee(actions, platform_version).unwrap();
    assert!(fee(4) - fee(3) > dust);

    let plan = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .unwrap();

    assert_eq!(plan.note_count(), 3);
    assert_eq!(plan.fee, fee(3));
    assert_eq!(plan.amount, 3 * NOTE - fee(3));
    assert_eq!(plan.total_debited(), plan.total_input);
    let (selected, total, selected_fee) = select_notes_with_fee(
        &notes,
        plan.amount,
        SPEND_MIN_ACTIONS,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    )
    .unwrap();
    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    assert_eq!(
        (nullifiers, total, selected_fee),
        (plan.nullifiers, plan.total_input, plan.fee)
    );
}

#[test]
fn should_sweep_no_more_notes_than_one_transition_spends() {
    let platform_version = PlatformVersion::latest();
    let max = usize::from(max_shielded_actions_per_transition(platform_version));
    let notes: Vec<ShieldedNote> = (0..=max as u64).map(|i| test_note(NOTE, i)).collect();

    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let plan = plan_spend(&notes, kind, ShieldedSpendAmount::Sweep, platform_version).unwrap();
        let fee = kind.fee_kind().compute(max, platform_version).unwrap();
        assert_eq!(plan.note_count(), max, "{kind:?}");
        assert_eq!(plan.fee, fee, "{kind:?}");
        assert_eq!(plan.amount, max as u64 * NOTE - fee, "{kind:?}");
    }
}

#[test]
fn should_refuse_an_amount_that_needs_more_notes_than_one_transition_spends() {
    let platform_version = PlatformVersion::latest();
    let max = usize::from(max_shielded_actions_per_transition(platform_version));
    let notes: Vec<ShieldedNote> = (0..=max as u64).map(|i| test_note(NOTE, i)).collect();
    let too_many = max as u64 * NOTE;

    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let planned = plan_spend(
            &notes,
            kind,
            ShieldedSpendAmount::Exact(too_many),
            platform_version,
        );
        assert_matches!(
                planned,
                Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed, max: limit })
                    if needed == max + 1 && limit == max,
            "{kind:?}: got {planned:?}");
        let selected = select_notes_with_fee(
            &notes,
            too_many,
            SPEND_MIN_ACTIONS,
            kind.fee_kind(),
            ChangeRequirement::Optional,
            platform_version,
        );
        assert!(
            matches!(
                selected,
                Err(PlatformWalletError::ShieldedSpendTooManyNotes { .. })
            ),
            "{kind:?}: got {:?}",
            selected.map(|(notes, ..)| notes.len())
        );

        let fits = plan_spend(
            &notes,
            kind,
            ShieldedSpendAmount::Exact((max as u64 - 1) * NOTE),
            platform_version,
        )
        .unwrap();
        assert_eq!(fits.note_count(), max, "{kind:?}");
    }
}

#[test]
fn should_refuse_an_action_floor_past_the_transition_size_limit() {
    let platform_version = PlatformVersion::latest();
    let max = max_notes_per_transition(platform_version);
    let notes = vec![test_note(1_000 * NOTE, 0)];

    let selected = select_notes_with_fee(
        &notes,
        NOTE,
        max + 1,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version,
    );
    assert!(
        matches!(
            selected,
            Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed, max: limit })
                if needed == max + 1 && limit == max),
        "got {:?}",
        selected.map(|(notes, ..)| notes.len())
    );
    assert!(select_notes_with_fee(
        &notes,
        NOTE,
        max,
        ShieldedFeeKind::Base,
        ChangeRequirement::Optional,
        platform_version
    )
    .is_ok());
}

#[test]
fn should_refuse_an_amount_that_needs_more_notes_than_fit_the_transition_size() {
    let platform_version = PlatformVersion::get(15).unwrap();
    let notes: Vec<ShieldedNote> = (0..10).map(|i| test_note(NOTE, i)).collect();

    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let planned = plan_spend(
            &notes,
            kind,
            ShieldedSpendAmount::Exact(6 * NOTE),
            platform_version,
        );
        assert_matches!(
            planned,
            Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed: 7, max: 6 }),
            "{kind:?}: got {planned:?}"
        );
        let selected = select_notes_with_fee(
            &notes,
            6 * NOTE,
            SPEND_MIN_ACTIONS,
            kind.fee_kind(),
            ChangeRequirement::Optional,
            platform_version,
        );
        assert!(
            matches!(
                selected,
                Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed: 7, max: 6 })
            ),
            "{kind:?}: got {:?}",
            selected.map(|(notes, ..)| notes.len())
        );
    }
}

#[test]
fn should_sweep_no_more_notes_than_fit_the_transition_size() {
    let platform_version = PlatformVersion::get(15).unwrap();
    let notes: Vec<ShieldedNote> = (0..10).map(|i| test_note(NOTE, i)).collect();

    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let plan = plan_spend(&notes, kind, ShieldedSpendAmount::Sweep, platform_version).unwrap();
        assert_eq!(plan.note_count(), 6, "{kind:?}");
    }
}

#[test]
fn should_bound_a_spend_by_the_action_cap_from_protocol_version_16() {
    let platform_version = PlatformVersion::latest();
    assert_eq!(max_notes_per_transition(platform_version), 16);
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(NOTE, i)).collect();

    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let plan = plan_spend(&notes, kind, ShieldedSpendAmount::Sweep, platform_version).unwrap();
        assert_eq!(plan.note_count(), 16, "{kind:?}");

        let planned = plan_spend(
            &notes,
            kind,
            ShieldedSpendAmount::Exact(16 * NOTE),
            platform_version,
        );
        assert_matches!(
            planned,
            Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                needed: 17,
                max: 16
            }),
            "{kind:?}: got {planned:?}"
        );
    }
}

fn withdrawal(core_fee_per_byte: u32) -> ShieldedSpendKind {
    ShieldedSpendKind::Withdrawal { core_fee_per_byte }
}

#[test]
fn should_report_a_withdrawals_recipient_amount_net_of_the_core_fee() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![test_note(NOTE, 0)];
    let plan = plan_spend(
        &notes,
        withdrawal(5),
        ShieldedSpendAmount::Exact(NOTE / 2),
        platform_version,
    )
    .unwrap();
    let core_fee = dpp::withdrawal::core_fee_in_credits(5).unwrap();
    assert_eq!(plan.amount, NOTE / 2);
    assert_eq!(plan.recipient_amount, NOTE / 2 - core_fee);

    let transfer = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(NOTE / 2),
        platform_version,
    )
    .unwrap();
    assert_eq!(transfer.recipient_amount, transfer.amount);
}

#[test]
fn should_send_a_withdrawal_reserve_whole_below_the_core_fee_carve_out() {
    let v13 = PlatformVersion::get(13).unwrap();
    let notes = vec![test_note(NOTE, 0)];
    let plan = plan_spend(
        &notes,
        withdrawal(5),
        ShieldedSpendAmount::Exact(NOTE / 2),
        v13,
    )
    .unwrap();
    assert_eq!(plan.recipient_amount, plan.amount);
}

#[test]
fn should_commit_a_withdrawal_plan_to_its_core_fee_rate() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![test_note(NOTE, 0)];
    let amount = ShieldedSpendAmount::Exact(NOTE / 2);
    let at_1 = plan_spend(&notes, withdrawal(1), amount, platform_version).unwrap();
    let at_5 = plan_spend(&notes, withdrawal(5), amount, platform_version).unwrap();
    assert_ne!(at_1.digest, at_5.digest);

    let selected: Vec<&ShieldedNote> = notes.iter().collect();
    ensure_plan_holds(
        &at_1.digest,
        withdrawal(1),
        at_1.amount,
        at_1.fee,
        &selected,
        platform_version,
    )
    .unwrap();
    let err = ensure_plan_holds(
        &at_1.digest,
        withdrawal(5),
        at_1.amount,
        at_1.fee,
        &selected,
        platform_version,
    )
    .unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedPlanChanged { .. });
}

#[test]
fn should_refuse_a_withdrawal_amount_outside_the_protocol_bounds() {
    let platform_version = PlatformVersion::latest();
    let rate = 5;
    let min = dpp::withdrawal::min_withdrawal_amount_with_core_fee(rate, platform_version);
    let max = max_withdrawal_amount_with_core_fee(rate, platform_version).unwrap();
    let notes = vec![test_note(2 * max, 0)];
    for amount in [1, min - 1, max + 1] {
        let planned = plan_spend(
            &notes,
            withdrawal(rate),
            ShieldedSpendAmount::Exact(amount),
            platform_version,
        );
        assert_matches!(
                planned,
                Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange {
                    amount: a, min: lo, max: hi
                }) if (a, lo, hi) == (amount, min, max));
    }
    for amount in [min, max] {
        plan_spend(
            &notes,
            withdrawal(rate),
            ShieldedSpendAmount::Exact(amount),
            platform_version,
        )
        .unwrap_or_else(|e| panic!("{amount} is in range: {e:?}"));
    }
}

#[test]
fn should_cap_a_withdrawal_sweep_at_the_protocol_maximum_and_refuse_one_below_the_minimum() {
    let platform_version = PlatformVersion::latest();
    let max = max_withdrawal_amount_with_core_fee(5, platform_version).unwrap();
    let plan = plan_spend(
        &[test_note(2 * max, 0)],
        withdrawal(5),
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .unwrap();
    assert_eq!(plan.amount, max);
    assert_eq!(plan.note_count(), 1);

    let fee = compute_shielded_withdrawal_fee(2, platform_version).unwrap();
    let planned = plan_spend(
        &[test_note(fee + 1, 0)],
        withdrawal(5),
        ShieldedSpendAmount::Sweep,
        platform_version,
    );
    assert_matches!(
        planned,
        Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { amount: 1, .. })
    );
}

#[test]
fn should_refuse_a_withdrawal_core_fee_rate_above_the_protocol_cap() {
    let platform_version = PlatformVersion::latest();
    let cap = platform_version
        .system_limits
        .max_core_fee_per_byte
        .unwrap();
    let notes = vec![test_note(NOTE, 0)];
    let planned = plan_spend(
        &notes,
        withdrawal(cap + 1),
        ShieldedSpendAmount::Exact(NOTE / 2),
        platform_version,
    );
    assert_matches!(planned, Err(PlatformWalletError::ShieldedBuildError(_)));
}

#[test]
fn should_report_the_rounded_output_dpp_pays_for_a_non_duff_aligned_exact_amount() {
    let v14 = PlatformVersion::get(14).unwrap();
    let notes = vec![test_note(NOTE, 0)];
    let plan = plan_spend(
        &notes,
        withdrawal(1),
        ShieldedSpendAmount::Exact(1_000_000_001),
        v14,
    )
    .unwrap();
    assert_eq!(plan.amount, 1_000_000_001);
    assert_eq!(plan.recipient_amount, 999_810_000);
    assert_eq!(plan.total_debited(), 1_000_000_001 + plan.fee);
}

#[test]
fn should_report_the_rounded_output_for_a_non_duff_aligned_sweep() {
    let v14 = PlatformVersion::get(14).unwrap();
    let fee = compute_shielded_withdrawal_fee(2, v14).unwrap();
    let plan = plan_spend(
        &[test_note(fee + 2_000_000_999, 0)],
        withdrawal(1),
        ShieldedSpendAmount::Sweep,
        v14,
    )
    .unwrap();
    assert_eq!(plan.amount, 2_000_000_999);
    assert_eq!(plan.recipient_amount, (2_000_000 - 190) * 1_000);
}

#[test]
fn should_round_a_withdrawal_reserve_to_whole_duffs_below_the_core_fee_carve_out() {
    let v13 = PlatformVersion::get(13).unwrap();
    let plan = plan_spend(
        &[test_note(NOTE, 0)],
        withdrawal(5),
        ShieldedSpendAmount::Exact(1_000_000_999),
        v13,
    )
    .unwrap();
    assert_eq!(plan.amount, 1_000_000_999);
    assert_eq!(plan.recipient_amount, 1_000_000_000);
}

#[test]
fn should_refuse_a_zero_or_non_fibonacci_withdrawal_rate_before_and_after_the_cap() {
    for version in [13, 14] {
        let platform_version = PlatformVersion::get(version).unwrap();
        let notes = vec![test_note(NOTE, 0)];
        for rate in [0, 4] {
            for amount in [
                ShieldedSpendAmount::Exact(NOTE / 2),
                ShieldedSpendAmount::Sweep,
            ] {
                let planned = plan_spend(&notes, withdrawal(rate), amount, platform_version);
                assert_matches!(
                    planned,
                    Err(PlatformWalletError::ShieldedBuildError(_)),
                    "v{version} rate {rate} {amount:?}: got {planned:?}"
                );
            }
        }
    }
}

/// Selector-to-builder bundle-layout parity (#4312 review finding f5106ba1c721).
///
/// The fee the selector reserves is priced from an action count, and the builders price
/// theirs from [`shielded_bundle_action_count`] — the shared DPP abstraction that delegates
/// to Orchard's own `BundleType::num_actions` (and is itself pinned against a real Orchard
/// bundle by `shielded_bundle_action_count_matches_a_real_bundle` in `dpp`). For every
/// bundle shape a wallet can produce within the size-derived action ceiling, the fee the
/// selection reserves MUST equal the fee computed from that shared entry point: if either
/// side drifts — a bundle-layout change in Orchard/DPP or a formula change here — this goes
/// red.
///
/// The sweep covers 1..=6 spends × 1..=4 outputs, which includes the min-actions padding
/// edge (1 spend × 1 output pads to Orchard's 2-action minimum) and the output-dominated
/// shapes (outputs > spends) where a spends-only formula would under-count.
#[test]
fn selector_reserved_fee_matches_builder_bundle_layout_across_shapes() {
    let platform_version = PlatformVersion::latest();
    // Each note dwarfs any flat shielded fee, so the fee target never changes how many
    // notes the greedy pass takes — the spend count is pinned by `amount` alone.
    const NOTE: u64 = 1_000_000_000_000; // 10 DASH in credits

    for num_spends in 1usize..=6 {
        for num_outputs in 1usize..=4 {
            // Builder side: the action count the real bundle layout produces for this
            // shape, via the shared DPP entry point every builder routes through.
            let builder_actions =
                shielded_bundle_action_count(num_spends, num_outputs, 0, platform_version)
                    .expect("shape is within the size-derived action ceiling");
            let expected_fee = compute_minimum_shielded_fee(builder_actions, platform_version)
                .expect("fee computation should not overflow");
            assert!(
                expected_fee < NOTE / 2,
                "test premise: the fee must not perturb the forced spend count"
            );

            // Selector side: force exactly `num_spends` equal notes to be selected.
            let notes: Vec<ShieldedNote> =
                (0..num_spends).map(|i| test_note(NOTE, i as u64)).collect();
            let amount = NOTE * num_spends as u64 - NOTE / 2;

            let (selected, _total, exact_fee) = select_notes_with_fee(
                &notes,
                amount,
                num_outputs,
                ShieldedFeeKind::Base,
                ChangeRequirement::Optional,
                platform_version,
            )
            .expect("selection ok");

            assert_eq!(
                selected.len(),
                num_spends,
                "test premise: the note shape must force exactly {num_spends} spends"
            );
            assert_eq!(
                exact_fee, expected_fee,
                "shape ({num_spends} spends, {num_outputs} outputs): the selector must \
                 reserve the fee for the {builder_actions} actions the builder's bundle \
                 layout actually publishes"
            );
        }
    }
}

#[test]
fn should_refuse_a_withdrawal_rate_above_the_cap_only_from_the_version_that_caps_it() {
    let v13 = PlatformVersion::get(13).unwrap();
    plan_spend(
        &[test_note(NOTE, 0)],
        withdrawal(10_946),
        ShieldedSpendAmount::Exact(NOTE / 2),
        v13,
    )
    .unwrap();
}

#[test]
fn should_refuse_an_identity_top_up_plan_before_the_version_that_activates_it() {
    let notes = [test_note(NOTE, 0)];
    let plan_at = |version| {
        plan_spend(
            &notes,
            ShieldedSpendKind::IdentityTopUp,
            ShieldedSpendAmount::Exact(NOTE / 2),
            PlatformVersion::get(version).unwrap(),
        )
    };

    assert_matches!(plan_at(13), Err(PlatformWalletError::ShieldedBuildError(_)));
    plan_at(14).unwrap();
}

#[test]
fn should_refuse_a_shielded_spend_plan_only_before_the_shielded_pool_activates() {
    let notes = [test_note(NOTE, 0)];
    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
    ] {
        let plan_at = |version| {
            plan_spend(
                &notes,
                kind,
                ShieldedSpendAmount::Exact(NOTE / 2),
                PlatformVersion::get(version).unwrap(),
            )
        };
        assert_matches!(
            plan_at(11),
            Err(PlatformWalletError::ShieldedBuildError(_)),
            "{kind:?} is not active at protocol 11"
        );
        plan_at(12).unwrap_or_else(|e| panic!("{kind:?} is active at protocol 12: {e}"));
    }
}

/// Denomination-path sibling of
/// [`selector_reserved_fee_matches_builder_bundle_layout_across_shapes`]: the
/// identity-create predictor must price the same action count
/// `build_identity_create_from_shielded_pool_transition` derives from the shared entry
/// point for its fixed 1-output shape (the change note; the key-set envelope only tightens
/// the size ceiling, it never changes the action count).
#[test]
fn selector_denomination_predicted_fee_matches_builder_bundle_layout() {
    let platform_version = PlatformVersion::latest();
    let denomination = 100_000_000_000u64; // 1 DASH — a member of the exit set
    let num_keys = 1usize;

    for num_spends in 1usize..=4 {
        let builder_actions = shielded_bundle_action_count(num_spends, 1, 0, platform_version)
            .expect("shape is within the size-derived action ceiling");
        let expected_fee =
            compute_shielded_identity_create_fee(builder_actions, num_keys, platform_version)
                .expect("fee computation should not overflow");

        // One large note plus (num_spends - 1) small ones summing to the denomination
        // exactly, so largest-first must take all of them.
        let small = 1_000u64;
        let mut notes = vec![test_note(denomination - (num_spends as u64 - 1) * small, 0)];
        notes.extend((1..num_spends).map(|i| test_note(small, i as u64)));

        let (selected, total, predicted_fee) =
            select_notes_for_denomination(&notes, denomination, 1, num_keys, platform_version)
                .expect("selection ok");

        assert_eq!(
            selected.len(),
            num_spends,
            "test premise: the note shape must force exactly {num_spends} spends"
        );
        assert_eq!(total, denomination);
        assert_eq!(
            predicted_fee, expected_fee,
            "shape ({num_spends} spends, 1 output): the predictor must price the \
             {builder_actions} actions the builder's bundle layout actually publishes"
        );
    }
}
