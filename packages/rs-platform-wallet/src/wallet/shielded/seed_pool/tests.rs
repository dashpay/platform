use super::*;
use crate::PaymentDelivery;
use std::assert_matches;

#[test]
fn should_class_a_seed_failure_for_the_whole_run() {
    let refusal = || PlatformWalletError::AssetLockInsufficientFunds {
        available: 1,
        required: 2,
    };
    let held = || {
        PlatformWalletError::FinalityTimeout(dashcore::OutPoint::new(
            dashcore::Txid::from_byte_array([7; 32]),
            0,
        ))
    };

    let gate = || PlatformWalletError::ShieldedBuildError("mainnet".to_string());
    let before_any = seed_refusal(gate(), false);
    assert_eq!(before_any.payment_delivery(), PaymentDelivery::NotSent);
    assert_eq!(before_any.to_string(), gate().to_string());
    let after_a_batch = seed_refusal(gate(), true);
    assert_eq!(after_a_batch.payment_delivery(), PaymentDelivery::MaybeSent);

    let first = seed_batch_failure(refusal(), false);
    assert_eq!(first.payment_delivery(), PaymentDelivery::NotSent);

    let after_dispatch = seed_batch_failure(refusal(), true);
    assert_eq!(
        after_dispatch.payment_delivery(),
        PaymentDelivery::MaybeSent
    );
    assert!(!after_dispatch.is_retryable());
    assert_eq!(after_dispatch.to_string(), refusal().to_string());

    let named = || PlatformWalletError::PaymentAlreadyDispatched {
        held_lock: Some(dashcore::OutPoint::new(
            dashcore::Txid::from_byte_array([8; 32]),
            1,
        )),
        source: Box::new(refusal()),
    };
    for dispatched in [false, true] {
        for error in [
            seed_batch_failure(held(), dispatched),
            seed_batch_failure(named(), dispatched),
        ] {
            assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
            assert_eq!(error.held_asset_lock(), None);
        }
        assert_eq!(
            seed_batch_failure(named(), dispatched).to_string(),
            refusal().to_string()
        );
    }
}

#[tokio::test(start_paused = true)]
async fn should_class_a_refused_retry_of_the_first_batch_as_dispatched() {
    let out_point = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0);
    let refusal = || PlatformWalletError::AssetLockNotTracked(out_point);
    let first_funding = || AssetLockFunding::FromWalletBalance {
        amount_duffs: 1,
        account_index: 0,
        max_fee_duffs: None,
    };

    let mut calls = Vec::new();
    let error = fund_seed_batch::<(), _, _>(0, first_funding(), |funding| {
        calls.push(funding);
        let result = if calls.len() == 1 {
            Err(PlatformWalletError::FinalityTimeout(out_point))
        } else {
            Err(refusal())
        };
        async move { result }
    })
    .await
    .unwrap_err();
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());
    assert_matches!(
        calls.as_slice(),
        [
            AssetLockFunding::FromWalletBalance { .. },
            AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }
        ] if *resumed == out_point);

    let first = fund_seed_batch::<(), _, _>(0, first_funding(), |_| async { Err(refusal()) })
        .await
        .unwrap_err();
    assert_eq!(first.payment_delivery(), PaymentDelivery::NotSent);
}

async fn seed_batch_calls(
    first: PlatformWalletError,
) -> (Result<(), PlatformWalletError>, Vec<AssetLockFunding>) {
    let mut first = Some(first);
    let mut calls = Vec::new();
    let result = fund_seed_batch(
        0,
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        },
        |funding| {
            calls.push(funding);
            let result = first.take().map_or(Ok(()), Err);
            async move { result }
        },
    )
    .await;
    (result, calls)
}

fn timed_out(held_lock: Option<dashcore::OutPoint>) -> PlatformWalletError {
    PlatformWalletError::PaymentAlreadyDispatched {
        held_lock,
        source: Box::new(PlatformWalletError::FinalityTimeout(seed_out_point())),
    }
}

fn seed_out_point() -> dashcore::OutPoint {
    dashcore::OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0)
}

#[tokio::test(start_paused = true)]
async fn should_resume_a_batch_whose_timeout_holds_its_lock() {
    let (result, calls) = seed_batch_calls(timed_out(Some(seed_out_point()))).await;
    result.unwrap();
    assert_matches!(
        calls.as_slice(),
        [
            AssetLockFunding::FromWalletBalance { .. },
            AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }
        ] if *resumed == seed_out_point());
}

/// The shield of a batch may still execute when its lock is resumed: a new batch beside it would
/// pay twice for the same notes, so the seeding ends, as one that sent something.
#[tokio::test(start_paused = true)]
async fn should_end_the_seeding_when_the_shield_of_a_resumed_batch_is_still_open() {
    let still_open = || PlatformWalletError::PaymentAlreadyDispatched {
        held_lock: Some(seed_out_point()),
        source: Box::new(PlatformWalletError::PendingOperationInProgress {
            operation: "0123".to_string(),
        }),
    };
    let mut answers = vec![Err(still_open()), Err(timed_out(Some(seed_out_point())))];

    let error = fund_seed_batch::<(), _, _>(
        0,
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        },
        |_| {
            let answer = answers.pop().expect("two attempts");
            async move { answer }
        },
    )
    .await
    .unwrap_err();

    assert!(answers.is_empty());
    assert_matches!(
        error.dispatched_source(),
        PlatformWalletError::PendingOperationInProgress { .. }
    );
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
}

/// A batch hands back the success of the attempt that succeeded, unchanged: a batch that
/// resumed its lock after a finality timeout returns what the resume returned, so the seed
/// pool lists that attempt's step for it.
#[tokio::test(start_paused = true)]
async fn should_hand_back_what_the_attempt_that_succeeded_returned() {
    let mut answers = vec![Ok("the resume"), Err(timed_out(Some(seed_out_point())))];
    let funded = fund_seed_batch(
        0,
        AssetLockFunding::FromWalletBalance {
            amount_duffs: 1,
            account_index: 0,
            max_fee_duffs: None,
        },
        |_| {
            let answer = answers.pop().expect("two attempts");
            async move { answer }
        },
    )
    .await
    .unwrap();

    assert_eq!(funded, "the resume");
    assert!(answers.is_empty());
}

#[tokio::test(start_paused = true)]
async fn should_not_retry_a_batch_whose_timeout_names_no_held_lock() {
    let (result, calls) = seed_batch_calls(timed_out(None)).await;
    let error = result.unwrap_err();
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(error.instant_lock_timeout(), Some(seed_out_point()));
    assert_eq!(error.held_asset_lock(), None);
    assert_matches!(
        calls.as_slice(),
        [AssetLockFunding::FromWalletBalance { .. }]
    );
}

#[test]
fn estimate_batches_rounds_up_and_floors_at_zero() {
    assert_eq!(estimate_batches(0, 250, 16), 16);
    assert_eq!(estimate_batches(0, 32, 16), 2);
    assert_eq!(estimate_batches(0, 33, 16), 3);
    assert_eq!(estimate_batches(100, 250, 16), 10); // ceil(150/16)
                                                    // Already satisfied.
    assert_eq!(estimate_batches(250, 250, 16), 0);
    assert_eq!(estimate_batches(300, 250, 16), 0);
    assert_eq!(estimate_batches(0, 5, 0), 5);
}

#[test]
fn batch_size_math_matches_action_count() {
    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).unwrap();
    for (platform_version, remaining, expected_notes, expected_actions) in [
        (latest, 250u64, 16usize, 16usize), // full batch
        (latest, 16, 16, 16),               // exactly a full batch
        (latest, 4, 4, 4),                  // partial batch, > 2 actions
        (latest, 2, 2, 2),                  // 1 real + 1 filler -> 2 actions
        (latest, 1, 1, 2),                  // 1 real, 0 fillers -> Orchard MIN_ACTIONS=2
        (version_15, 250, 6, 6),            // full batch under the 20 KiB limit
        (version_15, 6, 6, 6),              // exactly a full batch there
    ] {
        let notes_this_batch =
            std::cmp::min(remaining, max_actions_per_batch(platform_version)).max(1) as usize;
        assert_eq!(notes_this_batch, expected_notes, "remaining={remaining}");
        let dummy_outputs = notes_this_batch - 1;
        assert_eq!(
            shield_from_asset_lock_num_actions(dummy_outputs),
            expected_actions,
            "remaining={remaining}"
        );
    }
}
