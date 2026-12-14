/// Types 26 and 27 spend at least one token note with a one-note fee
/// bundle, and their fee kind charges the consensus formula for both
/// bundles' action counts.
#[test]
fn should_bound_token_pool_spends_and_price_them_as_consensus_does() {
    let platform_version = PlatformVersion::latest();
    for kind in [
        TokenPoolSpendKind::ShieldedTransfer,
        TokenPoolSpendKind::Unshield,
    ] {
        let max_token_notes = kind.max_token_notes(platform_version).expect("limit");
        assert!(max_token_notes >= 1, "{kind:?}");
        let token_actions = token_pool_spend_token_actions(max_token_notes);
        assert!(
            kind.max_fee_notes(token_actions, platform_version)
                .expect("fee notes")
                >= 1,
            "{kind:?}: the largest token bundle still leaves room for a fee note"
        );
        assert_eq!(
            ShieldedFeeKind::TokenPoolSpend {
                kind,
                token_actions: 3
            }
            .compute(2, platform_version)
            .expect("fee"),
            kind.fee(3, 2, platform_version).expect("consensus fee")
        );
    }
    assert_eq!(token_pool_spend_token_actions(1), 2);
    assert_eq!(token_pool_spend_token_actions(3), 3);
    assert_eq!(
        TokenPoolSpendKind::Unshield
            .fee(2, 2, platform_version)
            .expect("fee"),
        compute_token_unshield_with_shielded_fee_fee(2, 2, platform_version).expect("fee")
    );
    assert_eq!(
        TokenPoolSpendKind::ShieldedTransfer
            .fee(2, 2, platform_version)
            .expect("fee"),
        compute_token_shielded_transfer_with_shielded_fee_fee(2, 2, platform_version).expect("fee")
    );
}
use super::*;

/// Create a test ShieldedNote with the given value.
fn test_note(value: u64, position: u64) -> ShieldedNote {
    ShieldedNote {
        // We use a dummy note field -- in tests the orchard::Note is not needed
        // for note selection, only value and is_spent matter.
        note_data: Vec::new(),
        position,
        cmx: [0u8; 32],
        nullifier: [position as u8; 32],
        block_height: 0,
        is_spent: false,
        value,
    }
}

/// Notes of equal value are ordered by nullifier, so the same notes held in another order
/// select the same notes and plan the same digest.
#[test]
fn test_equal_value_notes_select_the_same_in_any_insertion_order() {
    let platform_version = PlatformVersion::latest();
    let a = test_note(1_000_000_000_000, 1);
    let b = test_note(1_000_000_000_000, 2);
    let forward = vec![a.clone(), b.clone()];
    let reverse = vec![b, a];
    // One note covers the amount, so which of the two enters the plan is the tie-break.
    let plan = |notes: &[ShieldedNote]| {
        plan_spend(
            notes,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(1_000),
            platform_version,
        )
        .expect("one note covers the amount")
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
    // Largest-first: should pick 300 alone
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].value, 300);
}

#[test]
fn test_select_for_denomination_rejects_non_member_before_proof() {
    // A non-member denomination must fail fast (before any note selection / Orchard prove),
    // even when the wallet holds more than enough value — consensus would reject it anyway at
    // validate_structure, so burning the prove path on it is pure waste.
    let platform_version = PlatformVersion::latest();
    let notes = vec![test_note(u64::MAX / 2, 0)];
    let err = select_notes_for_denomination(&notes, 12_345, 2, 1, platform_version)
        .expect_err("a non-member denomination must be rejected");
    assert!(
        matches!(err, PlatformWalletError::ShieldedBuildError(ref m) if m.contains("not a member")),
        "expected a not-a-member ShieldedBuildError, got: {err:?}"
    );
}

#[test]
fn test_select_for_denomination_accepts_member() {
    // A member denomination with enough value selects successfully.
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64; // 0.1 DASH — a member of both the v12 and v13 sets.
    let notes = vec![test_note(denomination + 1, 0)];
    let (selected, total, _fee) =
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version)
            .expect("a member denomination with enough value must select");
    assert_eq!(selected.len(), 1);
    assert!(total >= denomination);
}

/// A private document create selects notes for its fee alone, the fee consensus pins for
/// its action count and its entries' number and size: one DashPay entry from two actions is
/// the 114,140,000-credit base plus the entry's storage and its processing fee.
#[test]
fn test_select_for_a_private_document_create_covers_its_fee_alone() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedFeeKind::PrivateDocumentCreate {
        entry_count: 1,
        entry_size: 589,
    };
    let fee = kind.compute(2, platform_version).expect("the fee");
    assert_eq!(
        fee,
        compute_private_document_create_from_shielded_pool_fee(2, 1, 589, platform_version)
            .expect("the consensus fee")
    );
    assert_eq!(fee, 114_140_000 + (589 + 32) * 27_400 + 10_000_000);

    let notes = vec![test_note(fee, 0), test_note(fee - 1, 1)];
    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, 0, 2, kind, platform_version).expect("covers the fee");
    assert_eq!((selected.len(), total, exact_fee), (1, fee, fee));
    assert!(matches!(
        select_notes_with_fee(&notes[1..], 0, 2, kind, platform_version),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    ));
}

/// A token purchase reserves the price plus the fee the builder charges: the consensus
/// formula over the token bundle's two actions and the fee bundle's `max(selected, 2)`. A
/// note one credit short of price plus fee does not cover it.
#[test]
fn should_reserve_a_token_purchase_price_plus_the_fee_the_builder_charges() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedFeeKind::TokenPurchase;
    for fee_actions in [2usize, 3, 7] {
        assert_eq!(
            kind.compute(fee_actions, platform_version)
                .expect("the fee"),
            compute_token_purchase_from_shielded_pool_fee(2, fee_actions, platform_version)
                .expect("the consensus fee"),
            "{fee_actions} fee actions"
        );
    }
    let fee = compute_token_purchase_from_pool_fee(2, platform_version).expect("the fee");
    let price = 5_000_000u64;

    let notes = vec![test_note(price + fee, 0), test_note(price + fee - 1, 1)];
    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, price, 2, kind, platform_version)
            .expect("covers price plus fee");
    assert_eq!((selected.len(), total, exact_fee), (1, price + fee, fee));
    assert!(matches!(
        select_notes_with_fee(&notes[1..], price, 2, kind, platform_version),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    ));
}

/// Through protocol version 15 a token purchase pays from three notes at most: with the
/// token bundle's two-action proof, a fee bundle of three actions fits the 20,480-byte
/// transition limit and one of four does not. From protocol version 16 the limit is 65,535
/// bytes, a fee bundle of the action cap fits it, and the cap is the bound.
#[test]
fn should_bound_a_token_purchase_to_the_notes_that_fit_the_size_limit() {
    let latest = PlatformVersion::latest();
    let action_cap = usize::from(latest.system_limits.max_shielded_transition_actions);
    assert_eq!(
        max_token_purchase_fee_notes(latest).expect("the bound"),
        action_cap
    );
    assert!(
        token_purchase_wire_size(action_cap).expect("the size")
            <= latest.system_limits.max_state_transition_size
    );

    for protocol_version in [14, 15] {
        let platform_version = PlatformVersion::get(protocol_version).expect("the version");
        let max = platform_version.system_limits.max_state_transition_size;
        assert_eq!(
            max_token_purchase_fee_notes(platform_version).expect("the bound"),
            3,
            "protocol version {protocol_version}"
        );
        assert!(token_purchase_wire_size(3).expect("the size") <= max);
        assert!(token_purchase_wire_size(4).expect("the size") > max);
    }
    // The proof share the bound rests on: a two-action and a four-action proof alone.
    assert_eq!(
        Proof::expected_proof_size(2) + Proof::expected_proof_size(4),
        19_072
    );
}

/// Basic structure accepts token counts from 1 to `MAX_DISTRIBUTION_PARAM`, and so does the
/// local check.
#[test]
fn should_check_a_token_purchase_count_as_basic_structure_does() {
    assert!(ensure_token_purchase_count(1).is_ok());
    assert!(ensure_token_purchase_count(MAX_DISTRIBUTION_PARAM).is_ok());
    for count in [0, MAX_DISTRIBUTION_PARAM + 1, u64::MAX] {
        assert!(matches!(
            ensure_token_purchase_count(count),
            Err(PlatformWalletError::InvalidParameter(_))
        ));
    }
}

/// When several notes pay a token purchase, the reserved fee is the one for that many fee
/// bundle actions, as the builder computes it from `max(spends, 2)`.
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
        platform_version,
    )
    .expect("selection ok");
    assert!(selected.len() > 2, "expected more than two notes selected");
    assert_eq!(
        exact_fee,
        compute_token_purchase_from_shielded_pool_fee(2, selected.len(), platform_version)
            .expect("the consensus fee")
    );
    assert!(total >= price + exact_fee);
}

#[test]
fn test_select_needs_multiple() {
    let notes = vec![test_note(100, 0), test_note(200, 1), test_note(150, 2)];
    let result = select_notes(&notes, 300, 0).unwrap();
    // Largest-first: 200 + 150 = 350 >= 300
    assert_eq!(result.len(), 2);
    let total: u64 = result.iter().map(|n| n.value).sum();
    assert!(total >= 300);
}

#[test]
fn test_select_with_fee() {
    let notes = vec![test_note(500, 0), test_note(300, 1)];
    let result = select_notes(&notes, 400, 50).unwrap();
    // Need 450 total. 500 >= 450, so just one note.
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
    assert!(matches!(
        result.unwrap_err(),
        PlatformWalletError::ShieldedNoUnspentNotes
    ));
}

#[test]
fn test_select_overflow_protection() {
    let notes = vec![test_note(100, 0)];
    let result = select_notes(&notes, u64::MAX, 1);
    assert!(result.is_err());
}

#[test]
fn test_select_notes_with_fee_floors_to_min_actions() {
    let platform_version = PlatformVersion::latest();
    let min_fee_2 = compute_minimum_shielded_fee(2, platform_version)
        .expect("fee computation should not overflow");
    let amount = 1_000_000u64;
    // A single note covering amount + the 2-action fee.
    let notes = vec![test_note(amount + min_fee_2 + 5, 0)];

    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, amount, 2, ShieldedFeeKind::Base, platform_version)
            .expect("selection ok");

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + min_fee_2 + 5);
    // One selected note → num_actions = max(1, min_actions=2) = 2, so the fee is the
    // 2-action minimum even though only one note is spent (the Orchard bundle pads to 2).
    assert_eq!(exact_fee, min_fee_2);
}

#[test]
fn test_select_notes_with_fee_uses_actual_action_count() {
    let platform_version = PlatformVersion::latest();
    let amount = 1_000_000u64;
    // Many equal mid-size notes so several are needed; the convergence loop must settle on
    // a fee that matches the actual selected-note (action) count, not the min_actions floor.
    let note_val = 60_000_000u64;
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(note_val, i)).collect();

    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, amount, 2, ShieldedFeeKind::Base, platform_version)
            .expect("selection ok");

    let expected_fee =
        compute_minimum_shielded_fee(selected.len().max(2), platform_version).unwrap();
    assert_eq!(
        exact_fee, expected_fee,
        "fee must match the selected action count"
    );
    assert!(
        total >= amount.saturating_add(exact_fee),
        "selection must cover amount + fee"
    );
    assert!(selected.len() >= 2, "expected multiple notes selected");
}

#[test]
fn test_select_notes_with_fee_withdrawal_reserves_document_cost() {
    // A ShieldedWithdrawal must reserve against `compute_shielded_withdrawal_fee` (base +
    // flat document cost), which is strictly larger than `compute_minimum_shielded_fee`.
    // Reserving with `ShieldedFeeKind::Withdrawal` must therefore return the higher fee.
    let platform_version = PlatformVersion::latest();
    let base_fee_2 = compute_minimum_shielded_fee(2, platform_version)
        .expect("fee computation should not overflow");
    let withdrawal_fee_2 = compute_shielded_withdrawal_fee(2, platform_version)
        .expect("fee computation should not overflow");
    assert!(
        withdrawal_fee_2 > base_fee_2,
        "withdrawal fee must exceed the base shielded fee (it includes the document cost)"
    );

    let amount = 1_000_000u64;
    // A single note that covers amount + the 2-action WITHDRAWAL fee exactly.
    let notes = vec![test_note(amount + withdrawal_fee_2, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Withdrawal,
        platform_version,
    )
    .expect("selection ok");

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + withdrawal_fee_2);
    assert_eq!(
        exact_fee, withdrawal_fee_2,
        "withdrawal note selection must reserve the withdrawal-inclusive fee"
    );
}

#[test]
fn test_select_notes_with_fee_unshield_reserves_address_write_cost() {
    // An Unshield must reserve against `compute_shielded_unshield_fee` (base + flat
    // `AddBalanceToAddress` output-write cost), which is strictly larger than
    // `compute_minimum_shielded_fee`. Reserving with `ShieldedFeeKind::Unshield` must therefore
    // return the higher fee.
    let platform_version = PlatformVersion::latest();
    let base_fee_2 = compute_minimum_shielded_fee(2, platform_version)
        .expect("fee computation should not overflow");
    let unshield_fee_2 = compute_shielded_unshield_fee(2, platform_version)
        .expect("fee computation should not overflow");
    assert!(
        unshield_fee_2 > base_fee_2,
        "unshield fee must exceed the base shielded fee (it includes the address-write cost)"
    );

    let amount = 1_000_000u64;
    // A single note that covers amount + the 2-action UNSHIELD fee exactly.
    let notes = vec![test_note(amount + unshield_fee_2, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Unshield,
        platform_version,
    )
    .expect("selection ok");

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + unshield_fee_2);
    assert_eq!(
        exact_fee, unshield_fee_2,
        "unshield note selection must reserve the unshield-inclusive fee"
    );
}

#[test]
fn test_select_notes_for_denomination_targets_denomination_only() {
    // IdentityCreateFromShieldedPool uses the exact-equality model: the whole denomination
    // leaves the pool and the fee is metered FROM it, so selection targets the denomination
    // itself (NOT denomination + fee). A single note worth exactly the denomination must
    // therefore satisfy the selection.
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64; // 0.1 DASH in credits (a member of the set)
    let notes = vec![test_note(denomination, 0)];

    let (selected, total, predicted_fee) =
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version)
            .expect("selection ok");

    assert_eq!(selected.len(), 1);
    assert_eq!(total, denomination);
    // The predicted fee is informational and must be strictly below the denomination (otherwise
    // the gate rejects). It equals the consensus identity-create fee for this action/key count.
    let expected_fee = compute_shielded_identity_create_fee(2, 1, platform_version)
        .expect("fee computation should not overflow");
    assert_eq!(predicted_fee, expected_fee);
    assert!(
        predicted_fee < denomination,
        "predicted fee must be below the denomination"
    );
}

#[test]
fn test_select_notes_for_denomination_fee_scales_with_keys() {
    // The identity-create fee scales with the number of keys, so a larger key set yields a
    // larger predicted fee for the same denomination + action count.
    let platform_version = PlatformVersion::latest();
    let denomination = 100_000_000_000u64; // 1 DASH in credits
    let notes = vec![test_note(denomination, 0)];

    let (_, _, fee_1_key) =
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version)
            .expect("selection ok");
    let (_, _, fee_5_keys) =
        select_notes_for_denomination(&notes, denomination, 2, 5, platform_version)
            .expect("selection ok");

    assert!(
        fee_5_keys > fee_1_key,
        "more identity keys must predict a higher fee ({fee_5_keys} > {fee_1_key})"
    );
}

#[test]
fn test_select_notes_for_denomination_rejects_denomination_below_fee() {
    // If the denomination doesn't exceed the predicted fee, the new identity would be created
    // with a non-positive balance — the selection must reject up-front.
    let platform_version = PlatformVersion::latest();
    let predicted_fee = compute_shielded_identity_create_fee(2, 1, platform_version)
        .expect("fee computation should not overflow");
    // A denomination equal to the fee (the boundary) must be rejected (`denomination <= fee`).
    let denomination = predicted_fee;
    let notes = vec![test_note(denomination, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 2, 1, platform_version);
    assert!(
        matches!(result, Err(PlatformWalletError::ShieldedBuildError(_))),
        "denomination == fee must reject (non-positive resulting balance)"
    );
}

#[test]
fn test_select_notes_for_denomination_insufficient_balance() {
    // Not enough unspent value to cover the denomination → insufficient-balance error
    // (the denomination is the selection target).
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64;
    let notes = vec![test_note(denomination - 1, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 2, 1, platform_version);
    assert!(matches!(
        result,
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    ));
}

/// A note worth 1 DASH, so the fee never decides how many notes an amount needs.
const NOTE: u64 = 100_000_000_000;

/// An amount that needs five notes is planned at the fee for five actions, not two, and
/// lists exactly those five notes.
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
    .expect("five notes cover the amount");

    let five_action_fee = compute_minimum_shielded_fee(5, platform_version).expect("fee");
    assert_eq!(plan.fee, five_action_fee);
    assert!(plan.fee > compute_minimum_shielded_fee(2, platform_version).expect("fee"));
    assert_eq!(plan.note_count(), 5);
    assert_eq!(plan.amount, amount);
    assert_eq!(plan.total_input, 5 * NOTE);
    assert_eq!(plan.total_debited(), amount + five_action_fee);
    // The plan is the spend's own selection.
    let (selected, total, fee) = select_notes_with_fee(
        &notes,
        amount,
        SPEND_MIN_ACTIONS,
        ShieldedFeeKind::Base,
        platform_version,
    )
    .expect("selects");
    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    assert_eq!(
        (plan.nullifiers, plan.total_input, plan.fee),
        (nullifiers, total, fee)
    );
}

/// Each kind plans against its own fee formula.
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
        .expect("one note covers it");
        assert_eq!(plan.fee, fee.expect("fee"), "{kind:?}");
        assert_eq!((plan.kind, plan.note_count()), (kind, 1));
    }
}

/// A sweep sends the balance minus the fee for every spendable note.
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
    .expect("the notes cover their own fee");

    let fee = compute_shielded_unshield_fee(3, platform_version).expect("fee");
    assert_eq!(plan.amount, balance - fee);
    assert_eq!(plan.fee, fee);
    assert_eq!(plan.total_debited(), balance);
    assert_eq!(plan.note_count(), 3);
}

/// Notes worth no more than their fee cannot be swept.
#[test]
fn should_refuse_a_sweep_the_fee_eats() {
    let platform_version = PlatformVersion::latest();
    let fee = compute_minimum_shielded_fee(2, platform_version).expect("fee");
    let notes = vec![test_note(fee, 0)];
    assert!(matches!(
        plan_spend(
            &notes,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Sweep,
            platform_version,
        ),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    ));
    assert!(matches!(
        plan_spend(
            &[],
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Sweep,
            platform_version,
        ),
        Err(PlatformWalletError::ShieldedNoUnspentNotes)
    ));
}

/// A zero amount is refused as the spend refuses it.
#[test]
fn should_refuse_to_plan_a_zero_amount() {
    let notes = vec![test_note(NOTE, 0)];
    assert!(matches!(
        plan_spend(
            &notes,
            ShieldedSpendKind::Transfer,
            ShieldedSpendAmount::Exact(0),
            PlatformVersion::latest(),
        ),
        Err(PlatformWalletError::ShieldedBuildError(_))
    ));
}

/// The digest changes with the selection, and the plan check refuses a selection that
/// moved while accepting the one planned.
#[test]
fn should_hold_a_plan_only_for_its_own_selection() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedSpendKind::Transfer;
    let notes: Vec<ShieldedNote> = (0..3).map(|i| test_note(NOTE, i)).collect();
    let amount = ShieldedSpendAmount::Exact(2 * NOTE);
    let plan = plan_spend(&notes, kind, amount, platform_version).expect("plans");
    // The plan is checked against the borrowed selection, before any note is cloned.
    fn selected<'a>(
        notes: &'a [ShieldedNote],
        kind: ShieldedSpendKind,
        platform_version: &PlatformVersion,
    ) -> (Vec<&'a ShieldedNote>, u64, u64) {
        select_notes_with_fee(notes, 2 * NOTE, 2, kind.fee_kind(), platform_version)
            .expect("selects")
    }

    let (same, _, fee) = selected(&notes, kind, platform_version);
    ensure_plan_holds(&plan.digest, kind, 2 * NOTE, fee, &same, platform_version)
        .expect("an unchanged selection holds");

    // A larger note arrives: one note now covers it, at a different fee.
    let mut grown = notes.clone();
    grown.push(test_note(10 * NOTE, 7));
    let (moved, _, fee) = selected(&grown, kind, platform_version);
    let err = ensure_plan_holds(&plan.digest, kind, 2 * NOTE, fee, &moved, platform_version)
        .expect_err("a moved selection must not hold");
    assert!(
        matches!(
            err,
            PlatformWalletError::ShieldedPlanChanged {
                fresh_selection: Some(ShieldedFreshSelection { note_count: 1, .. }),
            }
        ),
        "got {err:?}"
    );
    assert_ne!(
        plan_spend(&grown, kind, amount, platform_version)
            .expect("plans")
            .digest,
        plan.digest
    );
    // The same notes for another kind or amount are another plan.
    let err = ensure_plan_holds(
        &plan.digest,
        kind,
        2 * NOTE - 1,
        plan.fee,
        &same,
        platform_version,
    )
    .expect_err("another amount");
    assert!(matches!(
        err,
        PlatformWalletError::ShieldedPlanChanged { .. }
    ));
}

/// Dust that costs more than it adds stays out of a sweep: the large note alone pays its
/// two-action fee, although the fee for every note is more than the balance.
#[test]
fn should_sweep_the_large_note_when_dust_costs_more_than_it_adds() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![
        test_note(150_000_000, 0),
        test_note(1, 1),
        test_note(1, 2),
        test_note(1, 3),
    ];
    let two_action_fee = compute_minimum_shielded_fee(2, platform_version).expect("fee");
    assert!(
        compute_minimum_shielded_fee(4, platform_version).expect("fee") > 150_000_003,
        "the fee for every note eats the balance"
    );

    let plan = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .expect("the large note pays its own fee");

    // A second note is free: one note is already charged for two actions.
    assert_eq!(plan.note_count(), 2);
    assert!(
        plan.nullifiers.contains(&[0; 32]),
        "the large note is swept"
    );
    assert_eq!(plan.fee, two_action_fee);
    assert_eq!(plan.amount, 150_000_001 - two_action_fee);
    assert_eq!(
        plan.total_debited(),
        plan.total_input,
        "a sweep leaves no change"
    );
}

/// A note worth less than the fee for its action is left out of a sweep, and the amount is
/// what the notes the spend selects send, with no change.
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
    let fee = |actions| compute_minimum_shielded_fee(actions, platform_version).expect("fee");
    assert!(fee(4) - fee(3) > dust, "the dust costs more than it adds");

    let plan = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .expect("plans");

    assert_eq!(plan.note_count(), 3);
    assert_eq!(plan.fee, fee(3));
    assert_eq!(plan.amount, 3 * NOTE - fee(3));
    assert_eq!(
        plan.total_debited(),
        plan.total_input,
        "a sweep leaves no change"
    );
    // The spend run with the plan's amount selects exactly the planned notes.
    let (selected, total, selected_fee) = select_notes_with_fee(
        &notes,
        plan.amount,
        SPEND_MIN_ACTIONS,
        ShieldedFeeKind::Base,
        platform_version,
    )
    .expect("selects");
    let mut nullifiers: Vec<[u8; 32]> = selected.iter().map(|n| n.nullifier).collect();
    nullifiers.sort_unstable();
    assert_eq!(
        (nullifiers, total, selected_fee),
        (plan.nullifiers, plan.total_input, plan.fee)
    );
}

/// One transition spends at most `max_shielded_actions_per_transition` notes: a sweep of
/// one note more sweeps that many.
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
        let plan =
            plan_spend(&notes, kind, ShieldedSpendAmount::Sweep, platform_version).expect("plans");
        let fee = kind.fee_kind().compute(max, platform_version).expect("fee");
        assert_eq!(plan.note_count(), max, "{kind:?}");
        assert_eq!(plan.fee, fee, "{kind:?}");
        assert_eq!(plan.amount, max as u64 * NOTE - fee, "{kind:?}");
    }
}

/// An exact amount the notes cover only with more notes than one transition spends is
/// refused, by the selection every spend runs and by planning alike; one that fits is not.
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
        assert!(
            matches!(
                planned,
                Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed, max: limit })
                    if needed == max + 1 && limit == max
            ),
            "{kind:?}: got {planned:?}"
        );
        let selected = select_notes_with_fee(
            &notes,
            too_many,
            SPEND_MIN_ACTIONS,
            kind.fee_kind(),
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
        .expect("fits one transition");
        assert_eq!(fits.note_count(), max, "{kind:?}");
    }
}

/// The size limit admits the action count the fee is priced at, not only the selected notes:
/// one note covering everything with an action floor past the limit is refused, not quoted.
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
        platform_version,
    );
    assert!(
        matches!(
            selected,
            Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed, max: limit })
                if needed == max + 1 && limit == max
        ),
        "got {:?}",
        selected.map(|(notes, ..)| notes.len())
    );
    // At the limit the same note is still quoted.
    assert!(
        select_notes_with_fee(&notes, NOTE, max, ShieldedFeeKind::Base, platform_version).is_ok()
    );
}

/// At protocol version 15 the 20 KiB transition-size limit, not the action cap, bounds a
/// spend: an amount that needs 7 notes is refused with a maximum of 6.
#[test]
fn should_refuse_an_amount_that_needs_more_notes_than_fit_the_transition_size() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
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
        assert!(
            matches!(
                planned,
                Err(PlatformWalletError::ShieldedSpendTooManyNotes { needed: 7, max: 6 })
            ),
            "{kind:?}: got {planned:?}"
        );
        let selected = select_notes_with_fee(
            &notes,
            6 * NOTE,
            SPEND_MIN_ACTIONS,
            kind.fee_kind(),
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

/// At protocol version 15 a sweep of 10 equal notes plans the 6 that fit one transition.
#[test]
fn should_sweep_no_more_notes_than_fit_the_transition_size() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let notes: Vec<ShieldedNote> = (0..10).map(|i| test_note(NOTE, i)).collect();

    for kind in [
        ShieldedSpendKind::Transfer,
        ShieldedSpendKind::Unshield,
        withdrawal(1),
        ShieldedSpendKind::IdentityTopUp,
    ] {
        let plan =
            plan_spend(&notes, kind, ShieldedSpendAmount::Sweep, platform_version).expect("plans");
        assert_eq!(plan.note_count(), 6, "{kind:?}");
    }
}

/// From protocol version 16 a transition is up to 65,535 bytes and the action cap bounds a
/// spend: of 20 equal notes a sweep plans 16, and an amount that needs 17 is refused with a
/// maximum of 16.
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
        let plan =
            plan_spend(&notes, kind, ShieldedSpendAmount::Sweep, platform_version).expect("plans");
        assert_eq!(plan.note_count(), 16, "{kind:?}");

        let planned = plan_spend(
            &notes,
            kind,
            ShieldedSpendAmount::Exact(16 * NOTE),
            platform_version,
        );
        assert!(
            matches!(
                planned,
                Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                    needed: 17,
                    max: 16
                })
            ),
            "{kind:?}: got {planned:?}"
        );
    }
}

fn withdrawal(core_fee_per_byte: u32) -> ShieldedSpendKind {
    ShieldedSpendKind::Withdrawal { core_fee_per_byte }
}

/// A withdrawal's amount is the Core reserve; the recipient gets it minus the Core fee, and
/// every other kind sends the amount itself.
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
    .expect("plans");
    let core_fee = dpp::withdrawal::core_fee_in_credits(5).expect("core fee");
    assert_eq!(plan.amount, NOTE / 2);
    assert_eq!(plan.recipient_amount, NOTE / 2 - core_fee);

    let transfer = plan_spend(
        &notes,
        ShieldedSpendKind::Transfer,
        ShieldedSpendAmount::Exact(NOTE / 2),
        platform_version,
    )
    .expect("plans");
    assert_eq!(transfer.recipient_amount, transfer.amount);
}

/// Below protocol 14 the Core fee is drawn from the pool, not the reserve.
#[test]
fn should_send_a_withdrawal_reserve_whole_below_the_core_fee_carve_out() {
    let v13 = PlatformVersion::get(13).expect("protocol version 13");
    let notes = vec![test_note(NOTE, 0)];
    let plan = plan_spend(
        &notes,
        withdrawal(5),
        ShieldedSpendAmount::Exact(NOTE / 2),
        v13,
    )
    .expect("plans");
    assert_eq!(plan.recipient_amount, plan.amount);
}

/// The Core fee rate is part of the plan: another rate is another plan.
#[test]
fn should_commit_a_withdrawal_plan_to_its_core_fee_rate() {
    let platform_version = PlatformVersion::latest();
    let notes = vec![test_note(NOTE, 0)];
    let amount = ShieldedSpendAmount::Exact(NOTE / 2);
    let at_1 = plan_spend(&notes, withdrawal(1), amount, platform_version).expect("plans");
    let at_5 = plan_spend(&notes, withdrawal(5), amount, platform_version).expect("plans");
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
    .expect("the planned rate holds");
    let err = ensure_plan_holds(
        &at_1.digest,
        withdrawal(5),
        at_1.amount,
        at_1.fee,
        &selected,
        platform_version,
    )
    .expect_err("another rate must not hold");
    assert!(matches!(
        err,
        PlatformWalletError::ShieldedPlanChanged { .. }
    ));
}

/// An exact amount outside what the protocol accepts is refused before a plan is returned.
#[test]
fn should_refuse_a_withdrawal_amount_outside_the_protocol_bounds() {
    let platform_version = PlatformVersion::latest();
    let rate = 5;
    let min = dpp::withdrawal::min_withdrawal_amount_with_core_fee(rate, platform_version);
    let max = max_withdrawal_amount_with_core_fee(rate, platform_version).expect("maximum");
    let notes = vec![test_note(2 * max, 0)];
    for amount in [1, min - 1, max + 1] {
        let planned = plan_spend(
            &notes,
            withdrawal(rate),
            ShieldedSpendAmount::Exact(amount),
            platform_version,
        );
        assert!(
            matches!(
                planned,
                Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange {
                    amount: a, min: lo, max: hi
                }) if (a, lo, hi) == (amount, min, max)
            ),
            "{amount}: got {planned:?}"
        );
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

/// A sweep above the largest withdrawal is capped at it so the plan stays executable; a
/// sweep below the smallest is refused.
#[test]
fn should_cap_a_withdrawal_sweep_at_the_protocol_maximum_and_refuse_one_below_the_minimum() {
    let platform_version = PlatformVersion::latest();
    let max = max_withdrawal_amount_with_core_fee(5, platform_version).expect("maximum");
    let plan = plan_spend(
        &[test_note(2 * max, 0)],
        withdrawal(5),
        ShieldedSpendAmount::Sweep,
        platform_version,
    )
    .expect("plans");
    assert_eq!(plan.amount, max);
    assert_eq!(plan.note_count(), 1);

    let fee = compute_shielded_withdrawal_fee(2, platform_version).expect("fee");
    let planned = plan_spend(
        &[test_note(fee + 1, 0)],
        withdrawal(5),
        ShieldedSpendAmount::Sweep,
        platform_version,
    );
    assert!(
        matches!(
            planned,
            Err(PlatformWalletError::ShieldedWithdrawalAmountOutOfRange { amount: 1, .. })
        ),
        "got {planned:?}"
    );
}

/// A Core fee rate above the protocol cap is refused, as consensus refuses it.
#[test]
fn should_refuse_a_withdrawal_core_fee_rate_above_the_protocol_cap() {
    let platform_version = PlatformVersion::latest();
    let cap = platform_version
        .system_limits
        .max_core_fee_per_byte
        .expect("a cap from protocol 14");
    let notes = vec![test_note(NOTE, 0)];
    let planned = plan_spend(
        &notes,
        withdrawal(cap + 1),
        ShieldedSpendAmount::Exact(NOTE / 2),
        platform_version,
    );
    assert!(
        matches!(planned, Err(PlatformWalletError::ShieldedBuildError(_))),
        "got {planned:?}"
    );
}

/// The recipient gets what DPP's conversion pays: the reserve truncated to whole duffs, then
/// the Core fee. The plan keeps the gross reserve as `amount` and debits it.
#[test]
fn should_report_the_rounded_output_dpp_pays_for_a_non_duff_aligned_exact_amount() {
    let v14 = PlatformVersion::get(14).expect("protocol version 14");
    let notes = vec![test_note(NOTE, 0)];
    let plan = plan_spend(
        &notes,
        withdrawal(1),
        ShieldedSpendAmount::Exact(1_000_000_001),
        v14,
    )
    .expect("plans");
    assert_eq!(plan.amount, 1_000_000_001);
    assert_eq!(plan.recipient_amount, 999_810_000);
    assert_eq!(plan.total_debited(), 1_000_000_001 + plan.fee);
}

/// A sweep's reserve is whatever the notes leave after the fee, rarely duff aligned.
#[test]
fn should_report_the_rounded_output_for_a_non_duff_aligned_sweep() {
    let v14 = PlatformVersion::get(14).expect("protocol version 14");
    let fee = compute_shielded_withdrawal_fee(2, v14).expect("fee");
    let plan = plan_spend(
        &[test_note(fee + 2_000_000_999, 0)],
        withdrawal(1),
        ShieldedSpendAmount::Sweep,
        v14,
    )
    .expect("plans");
    assert_eq!(plan.amount, 2_000_000_999);
    assert_eq!(plan.recipient_amount, (2_000_000 - 190) * 1_000);
}

/// Before the carve-out the output is still the reserve's whole duffs.
#[test]
fn should_round_a_withdrawal_reserve_to_whole_duffs_below_the_core_fee_carve_out() {
    let v13 = PlatformVersion::get(13).expect("protocol version 13");
    let plan = plan_spend(
        &[test_note(NOTE, 0)],
        withdrawal(5),
        ShieldedSpendAmount::Exact(1_000_000_999),
        v13,
    )
    .expect("plans");
    assert_eq!(plan.amount, 1_000_000_999);
    assert_eq!(plan.recipient_amount, 1_000_000_000);
}

/// A zero or non-Fibonacci rate cannot execute at any protocol version, so it plans at none,
/// exact or sweep.
#[test]
fn should_refuse_a_zero_or_non_fibonacci_withdrawal_rate_before_and_after_the_cap() {
    for version in [13, 14] {
        let platform_version = PlatformVersion::get(version).expect("protocol version");
        let notes = vec![test_note(NOTE, 0)];
        for rate in [0, 4] {
            for amount in [
                ShieldedSpendAmount::Exact(NOTE / 2),
                ShieldedSpendAmount::Sweep,
            ] {
                let planned = plan_spend(&notes, withdrawal(rate), amount, platform_version);
                assert!(
                    matches!(planned, Err(PlatformWalletError::ShieldedBuildError(_))),
                    "v{version} rate {rate} {amount:?}: got {planned:?}"
                );
            }
        }
    }
}

/// The cap refuses only from the version that has one.
#[test]
fn should_refuse_a_withdrawal_rate_above_the_cap_only_from_the_version_that_caps_it() {
    let v13 = PlatformVersion::get(13).expect("protocol version 13");
    plan_spend(
        &[test_note(NOTE, 0)],
        withdrawal(10_946),
        ShieldedSpendAmount::Exact(NOTE / 2),
        v13,
    )
    .expect("protocol 13 has no cap");
}

/// `IdentityTopUpFromShieldedPool` activates at protocol version 14: a plan made at 13 could
/// not execute on the version it quotes, so it is refused there and accepted from 14.
#[test]
fn should_refuse_an_identity_top_up_plan_before_the_version_that_activates_it() {
    let notes = [test_note(NOTE, 0)];
    let plan_at = |version| {
        plan_spend(
            &notes,
            ShieldedSpendKind::IdentityTopUp,
            ShieldedSpendAmount::Exact(NOTE / 2),
            PlatformVersion::get(version).expect("protocol version"),
        )
    };

    assert!(
        matches!(plan_at(13), Err(PlatformWalletError::ShieldedBuildError(_))),
        "an identity top-up is not active at protocol 13"
    );
    plan_at(14).expect("an identity top-up is active at protocol 14");
}

/// The other shielded kinds activate with the shielded pool, at protocol version 12.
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
                PlatformVersion::get(version).expect("protocol version"),
            )
        };
        assert!(
            matches!(plan_at(11), Err(PlatformWalletError::ShieldedBuildError(_))),
            "{kind:?} is not active at protocol 11"
        );
        plan_at(12).unwrap_or_else(|e| panic!("{kind:?} is active at protocol 12: {e}"));
    }
}
