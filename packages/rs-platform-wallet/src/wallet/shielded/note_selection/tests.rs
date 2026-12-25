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
use crate::wallet::shielded::operations::PrivateDocumentAppend;
use dpp::platform_value::BinaryData;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::v1::PrivateDocumentEntriesTarget;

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
    let err = select_notes_for_denomination(&notes, 12_345, 2, 1, platform_version).unwrap_err();
    assert_matches!(err, PlatformWalletError::ShieldedBuildError(ref m) if m.contains("not a member"));
}

#[test]
fn test_select_for_denomination_accepts_member() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64; // 0.1 DASH — a member of both the v12 and v13 sets.
    let notes = vec![test_note(denomination + 1, 0)];
    let (selected, total, _fee) =
        select_notes_for_denomination(&notes, denomination, 2, 1, platform_version).unwrap();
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

    let entries = [BinaryData::from(vec![0; 589])];
    let spend = PoolSpend::Document {
        name: "note",
        bucket: None,
        entries: &entries,
    };
    let fee = private_document_create_fee(2, "note", 1, 589, platform_version).unwrap();
    let kind = SelectionFee(kind, Some(spend));
    let notes = vec![test_note(fee, 0), test_note(fee - 1, 1)];
    let (selected, total, exact_fee) =
        select_priced_notes(&notes, 0, 2, kind, platform_version).unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, fee, fee));
    assert_matches!(
        select_priced_notes(&notes[1..], 0, 2, kind, platform_version),
        Err(PlatformWalletError::ShieldedInsufficientBalance { .. })
    );
}

/// A private document create sends nothing but its fee, whichever form names its stores: the
/// amount a caller passes along changes neither the transition nor its price.
#[test]
fn should_price_a_private_document_create_naming_its_targets_without_an_amount() {
    let platform_version = PlatformVersion::latest();
    let kind = ShieldedFeeKind::PrivateDocumentCreate {
        entry_count: 1,
        entry_size: 1_371,
    };
    let targets = [PrivateDocumentEntriesTarget {
        data_contract_id: Identifier::new([4; 32]),
        document_type_name: "keyExchange".to_string(),
        bucket: 0x6C,
        entries: vec![BinaryData::from(vec![1; 1_371])],
    }];
    for spend in [
        PoolSpend::DocumentTargets(&targets),
        PoolSpend::Document {
            name: &targets[0].document_type_name,
            bucket: Some(targets[0].bucket),
            entries: &targets[0].entries,
        },
    ] {
        let fee_for = |amount| {
            SelectionFee(kind, Some(spend))
                .fee(2, amount, platform_version)
                .unwrap()
        };
        let fee = fee_for(SpendAmount::Net(0));
        assert_eq!(fee_for(SpendAmount::Net(u64::MAX / 4)), fee);
        assert_eq!(fee_for(SpendAmount::Gross(u64::MAX / 4)), fee);
    }
}

/// A key exchange and the first contact request under it, in one payment: the notes reserved
/// cover what consensus charges for the two stores, which is less than two payments cost.
#[test]
fn should_reserve_one_payments_fee_for_an_exchange_and_the_request_under_it() {
    let platform_version = PlatformVersion::latest();
    let target = |name: &str, size: usize| PrivateDocumentEntriesTarget {
        data_contract_id: Identifier::new([4; 32]),
        document_type_name: name.to_string(),
        bucket: 0x6C,
        entries: vec![BinaryData::from(vec![1; size])],
    };
    let targets = [
        target("keyExchange", 1_371),
        target("privateContactRequestV2", 784),
    ];
    let fee_of = |targets: &[PrivateDocumentEntriesTarget]| {
        let append = PrivateDocumentAppend::ToTargets(targets.to_vec());
        SelectionFee(append.fee_kind().unwrap(), Some(append.spend()))
            .fee(2, SpendAmount::Net(0), platform_version)
            .unwrap()
    };
    let flat =
        compute_private_document_create_targets_fee(2, &[(1, 1_371), (1, 784)], platform_version)
            .unwrap();
    let together = PoolSpend::DocumentTargets(&targets)
        .quote(
            2,
            flat,
            SpendAmount::Net(0),
            StateTransitionForm::Legacy,
            platform_version,
        )
        .unwrap()
        .fee;
    assert_eq!(fee_of(&targets), together);
    assert!(together < fee_of(&targets[..1]) + fee_of(&targets[1..]));

    let append = PrivateDocumentAppend::ToTargets(targets.to_vec());
    let kind = SelectionFee(append.fee_kind().unwrap(), Some(append.spend()));
    let notes = vec![test_note(together, 0), test_note(together - 1, 1)];
    let (selected, total, exact_fee) =
        select_priced_notes(&notes, 0, 2, kind, platform_version).unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, together, together));
    let five = PrivateDocumentAppend::ToTargets(vec![targets[0].clone(); 5]);
    assert!(five.fee_kind().is_err());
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
    let price = 5_000_000u64;
    let fee = SelectionFee::from(kind)
        .fee(2, SpendAmount::Net(price), platform_version)
        .unwrap();

    let notes = vec![test_note(price + fee, 0), test_note(price + fee - 1, 1)];
    let (selected, total, exact_fee) =
        select_notes_with_fee(&notes, price, 2, kind, platform_version).unwrap();
    assert_eq!((selected.len(), total, exact_fee), (1, price + fee, fee));
    assert_matches!(
        select_notes_with_fee(&notes[1..], price, 2, kind, platform_version),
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
    let notes: Vec<ShieldedNote> = (0..20).map(|i| test_note(100_000_000, i)).collect();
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
        SelectionFee::from(ShieldedFeeKind::TokenPurchase)
            .fee(selected.len(), SpendAmount::Net(price), platform_version)
            .unwrap()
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
fn test_select_notes_with_fee_floors_to_min_actions() {
    let platform_version = PlatformVersion::latest();
    let min_fee_2 = ShieldedFeeKind::Base.estimate(2, platform_version).unwrap();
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

    let expected_fee = ShieldedFeeKind::Base
        .estimate(selected.len().max(2), platform_version)
        .unwrap();
    assert_eq!(exact_fee, expected_fee);
    assert!(total >= amount.saturating_add(exact_fee));
    assert!(selected.len() >= 2);
}

#[test]
fn test_select_notes_with_fee_withdrawal_reserves_document_cost() {
    let platform_version = PlatformVersion::latest();
    let base_fee_2 = ShieldedFeeKind::Base.estimate(2, platform_version).unwrap();
    let withdrawal_fee_2 = SelectionFee::from(ShieldedFeeKind::Withdrawal)
        .fee(2, SpendAmount::Net(1_000_000), platform_version)
        .unwrap();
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
    let base_fee_2 = ShieldedFeeKind::Base.estimate(2, platform_version).unwrap();
    let unshield_fee_2 = SelectionFee::from(ShieldedFeeKind::Unshield)
        .fee(2, SpendAmount::Net(1_000_000), platform_version)
        .unwrap();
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
    let predicted_fee = compute_shielded_identity_create_fee(2, 1, platform_version).unwrap();
    let denomination = predicted_fee;
    let notes = vec![test_note(denomination, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 2, 1, platform_version);
    assert_matches!(result, Err(PlatformWalletError::ShieldedBuildError(_)));
}

#[test]
fn test_select_notes_for_denomination_insufficient_balance() {
    let platform_version = PlatformVersion::latest();
    let denomination = 10_000_000_000u64;
    let notes = vec![test_note(denomination - 1, 0)];

    let result = select_notes_for_denomination(&notes, denomination, 2, 1, platform_version);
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

    let five_action_fee = ShieldedFeeKind::Base.estimate(5, platform_version).unwrap();
    assert_eq!(plan.fee, five_action_fee);
    assert!(plan.fee > ShieldedFeeKind::Base.estimate(2, platform_version).unwrap());
    assert_eq!(plan.note_count(), 5);
    assert_eq!(plan.amount, amount);
    assert_eq!(plan.total_input, 5 * NOTE);
    assert_eq!(plan.total_debited(), amount + five_action_fee);
    let (selected, total, fee) = select_notes_with_fee(
        &notes,
        amount,
        SPEND_MIN_ACTIONS,
        ShieldedFeeKind::Base,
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
        assert!(plan.fee > fee.unwrap(), "{kind:?}");
        let quoted = SelectionFee::from(kind.fee_kind())
            .fee(2, SpendAmount::Net(NOTE / 2), platform_version)
            .unwrap();
        assert_eq!(plan.fee, quoted, "{kind:?}");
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

    let fee = SelectionFee::from(ShieldedFeeKind::Unshield)
        .fee(3, SpendAmount::Gross(balance), platform_version)
        .unwrap();
    assert_eq!(plan.amount, balance - fee);
    assert_eq!(plan.fee, fee);
    assert_eq!(plan.total_debited(), balance);
    assert_eq!(plan.note_count(), 3);
}

#[test]
fn should_refuse_a_sweep_the_fee_eats() {
    let platform_version = PlatformVersion::latest();
    let fee = ShieldedFeeKind::Base.estimate(2, platform_version).unwrap();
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
        select_notes_with_fee(notes, 2 * NOTE, 2, kind.fee_kind(), platform_version).unwrap()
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
        test_note(200_000_000, 0),
        test_note(1, 1),
        test_note(1, 2),
        test_note(1, 3),
    ];
    let two_action_fee = ShieldedFeeKind::Base.estimate(2, platform_version).unwrap();
    assert!(ShieldedFeeKind::Base.estimate(4, platform_version).unwrap() > 200_000_003);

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
    assert_eq!(plan.amount, 200_000_001 - two_action_fee);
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
    let fee = |actions| {
        ShieldedFeeKind::Base
            .estimate(actions, platform_version)
            .unwrap()
    };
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
        let fee = SelectionFee::from(kind.fee_kind())
            .fee(max, SpendAmount::Gross(max as u64 * NOTE), platform_version)
            .unwrap();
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
    assert!(
        select_notes_with_fee(&notes, NOTE, max, ShieldedFeeKind::Base, platform_version).is_ok()
    );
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

    let fee = SelectionFee::from(ShieldedFeeKind::Withdrawal)
        .fee(2, SpendAmount::Net(1), platform_version)
        .unwrap();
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

#[test]
fn should_price_whole_notes_and_bound_the_archive_estimate() {
    let pv = PlatformVersion::latest();
    let total = (1u64 << 32) + 1;
    let inputs = [test_note(total, 0)];
    for kind in [
        ShieldedFeeKind::Base,
        ShieldedFeeKind::Unshield,
        ShieldedFeeKind::Withdrawal,
        ShieldedFeeKind::IdentityTopUp,
        ShieldedFeeKind::TokenPurchase,
    ] {
        let estimate = kind.estimate(2, pv).unwrap();
        assert!(estimate > kind.compute(2, pv).unwrap());
        let previous = PlatformVersion::get(15).unwrap();
        assert_eq!(
            kind.estimate(2, previous).unwrap(),
            kind.compute(2, previous).unwrap()
        );
        if !matches!(kind, ShieldedFeeKind::TokenPurchase) {
            let amount = sweep_amount(&inputs, kind.into(), pv).unwrap();
            let (_, selected, fee) =
                select_priced_notes(&inputs, amount, 2, kind.into(), pv).unwrap();
            assert_eq!(amount + fee, selected);
            assert!(fee <= estimate);
            assert!(amount < 1 << 32);
        }
    }
}

#[test]
fn should_refuse_archive_spends_beyond_the_action_limit() {
    let pv = PlatformVersion::latest();
    let notes: Vec<_> = (0..17).map(|i| test_note(NOTE, i)).collect();
    for kind in [ShieldedSpendKind::Unshield, withdrawal(1)] {
        let amount = 16 * NOTE;
        assert_matches!(
            kind.fee_kind().estimate(17, pv),
            Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                needed: 17,
                max: 16
            })
        );
        assert_matches!(
            plan_spend(&notes, kind, ShieldedSpendAmount::Exact(amount), pv),
            Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                needed: 17,
                max: 16
            })
        );
        assert_matches!(
            select_notes_with_fee(&notes, amount, 2, kind.fee_kind(), pv),
            Err(PlatformWalletError::ShieldedSpendTooManyNotes {
                needed: 17,
                max: 16
            })
        );
    }
}
