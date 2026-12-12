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
    let err = select_notes_for_denomination(&notes, 12_345, 2, 1, platform_version)
        .expect_err("a non-member denomination must be rejected");
    std::assert_matches!(err, PlatformWalletError::ShieldedBuildError(ref m) if m.contains("not a member"),
        "expected a not-a-member ShieldedBuildError, got: {err:?}");
}

#[test]
fn test_select_for_denomination_accepts_member() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64; // 0.1 DASH — a member of both the v12 and v13 sets.
    let notes = vec![test_note(denomination + 1, 0)];
    let (selected, total, _fee) =
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version)
            .expect("a member denomination with enough value must select");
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
    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, 0, 2, kind, platform_version).unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, fee, fee));
    std::assert_matches!(
        select_notes_with_fee(&notes[1..], 0, 2, kind, platform_version),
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
                .unwrap(),
            "{fee_actions} fee actions"
        );
    }
    let fee = compute_token_purchase_from_pool_fee(2, platform_version).unwrap();
    let price = 5_000_000u64;

    let notes = vec![test_note(price + fee, 0), test_note(price + fee - 1, 1)];
    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, price, 2, kind, platform_version).unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, price + fee, fee));
    std::assert_matches!(
        select_notes_with_fee(&notes[1..], price, 2, kind, platform_version),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
}

#[test]
fn should_bound_a_token_purchase_to_the_notes_that_fit_the_size_limit() {
    for protocol_version in [14, PlatformVersion::latest().protocol_version] {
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
        std::assert_matches!(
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
    std::assert_matches!(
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
fn test_select_notes_with_fee_floors_to_min_actions() {
    let platform_version = PlatformVersion::latest();
    let min_fee_2 = compute_minimum_shielded_fee(2, platform_version)
        .expect("fee computation should not overflow");
    let amount = 1_000_000u64;
    let notes = vec![test_note(amount + min_fee_2 + 5, 0)];

    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, amount, 2, ShieldedFeeKind::Base, platform_version).unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(total, amount + min_fee_2 + 5);
    assert_eq!(exact_fee, min_fee_2);
}

#[test]
fn test_select_notes_with_fee_uses_actual_action_count() {
    let platform_version = PlatformVersion::latest();
    let amount = 1_000_000u64;
    let note_val = 60_000_000u64;
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(note_val, i)).collect();

    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, amount, 2, ShieldedFeeKind::Base, platform_version).unwrap();

    let expected_fee =
        compute_minimum_shielded_fee(selected.len().max(2), platform_version).unwrap();
    assert_eq!(exact_fee, expected_fee);
    assert!(total >= amount.saturating_add(exact_fee));
    assert!(selected.len() >= 2);
}

#[test]
fn test_select_notes_with_fee_withdrawal_reserves_document_cost() {
    let platform_version = PlatformVersion::latest();
    let base_fee_2 = compute_minimum_shielded_fee(2, platform_version)
        .expect("fee computation should not overflow");
    let withdrawal_fee_2 = compute_shielded_withdrawal_fee(2, platform_version)
        .expect("fee computation should not overflow");
    assert!(withdrawal_fee_2 > base_fee_2);

    let amount = 1_000_000u64;
    let notes = vec![test_note(amount + withdrawal_fee_2, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Withdrawal,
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
    let base_fee_2 = compute_minimum_shielded_fee(2, platform_version)
        .expect("fee computation should not overflow");
    let unshield_fee_2 = compute_shielded_unshield_fee(2, platform_version)
        .expect("fee computation should not overflow");
    assert!(unshield_fee_2 > base_fee_2);

    let amount = 1_000_000u64;
    let notes = vec![test_note(amount + unshield_fee_2, 0)];

    let (selected, total, exact_fee) = select_notes_with_fee(
        &notes,
        amount,
        2,
        ShieldedFeeKind::Unshield,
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
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version).unwrap();

    assert_eq!(selected.len(), 1);
    assert_eq!(total, denomination);
    // The predicted fee is informational and must be strictly below the denomination (otherwise
    // the gate rejects). It equals the consensus identity-create fee for this action/key count.
    let expected_fee = compute_shielded_identity_create_fee(2, 1, platform_version)
        .expect("fee computation should not overflow");
    assert_eq!(predicted_fee, expected_fee);
    assert!(predicted_fee < denomination);
}

#[test]
fn test_select_notes_for_denomination_fee_scales_with_keys() {
    let platform_version = PlatformVersion::latest();
    let denomination = 100_000_000_000u64; // 1 DASH in credits
    let notes = vec![test_note(denomination, 0)];

    let (_, _, fee_1_key) =
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version).unwrap();
    let (_, _, fee_5_keys) =
        select_notes_for_denomination(&notes, denomination, 2, 5, platform_version).unwrap();

    assert!(
        fee_5_keys > fee_1_key,
        "more identity keys must predict a higher fee ({fee_5_keys} > {fee_1_key})"
    );
}

#[test]
fn test_select_notes_for_denomination_rejects_denomination_below_fee() {
    let platform_version = PlatformVersion::latest();
    let predicted_fee = compute_shielded_identity_create_fee(2, 1, platform_version)
        .expect("fee computation should not overflow");
    let denomination = predicted_fee;
    let notes = vec![test_note(denomination, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 2, 1, platform_version);
    std::assert_matches!(result, Err(PlatformWalletError::ShieldedBuildError(_)));
}

#[test]
fn test_select_notes_for_denomination_insufficient_balance() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64;
    let notes = vec![test_note(denomination - 1, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 2, 1, platform_version);
    std::assert_matches!(
        result,
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
}
