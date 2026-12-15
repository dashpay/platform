use super::*;

/// A refusal after the run dispatched (a committed batch, or this batch's
/// own lock) is not `NotSent`, a held batch lock is not offered for the
/// generic resume, and a refusal before any dispatch keeps its own class.
#[test]
fn should_class_a_seed_failure_for_the_whole_run() {
    use crate::PaymentDelivery;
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

    // A refusal before any batch builds a lock (mainnet gate, wallet id,
    // starting count, recipient, batch-0 fee) never sent anything.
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

    // A lock the funded-lock seam named as held, or a bare held lock.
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

/// A batch whose own lock timed out is retried by resuming that lock, so
/// a refusal of the retry follows a broadcast: even in the run's first
/// batch it is not `NotSent`. A first attempt refused before anything was
/// broadcast keeps its own class.
#[tokio::test(start_paused = true)]
async fn should_class_a_refused_retry_of_the_first_batch_as_dispatched() {
    use crate::PaymentDelivery;
    let out_point = dashcore::OutPoint::new(dashcore::Txid::from_byte_array([7; 32]), 0);
    let refusal = || PlatformWalletError::AssetLockNotTracked(out_point);
    let first_funding = || AssetLockFunding::FromWalletBalance {
        amount_duffs: 1,
        account_index: 0,
        max_fee_duffs: None,
    };

    let mut calls = Vec::new();
    let error = fund_seed_batch(0, first_funding(), |funding| {
        calls.push(funding);
        let result = if calls.len() == 1 {
            Err(PlatformWalletError::FinalityTimeout(out_point))
        } else {
            Err(refusal())
        };
        async move { result }
    })
    .await
    .expect_err("the resume is refused");
    assert_eq!(error.payment_delivery(), PaymentDelivery::MaybeSent);
    assert!(!error.is_retryable());
    assert!(matches!(
        calls.as_slice(),
        [
            AssetLockFunding::FromWalletBalance { .. },
            AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }
        ] if *resumed == out_point
    ));

    let first = fund_seed_batch(0, first_funding(), |_| async { Err(refusal()) })
        .await
        .expect_err("the first attempt is refused");
    assert_eq!(first.payment_delivery(), PaymentDelivery::NotSent);
}

/// Run one batch whose first funding fails with `first` and whose next
/// one succeeds; the batch's result and the fundings it was called with.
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

/// A timeout that names its lock as held, the proof that no Platform
/// submission of the batch happened, resumes that lock.
#[tokio::test(start_paused = true)]
async fn should_resume_a_batch_whose_timeout_holds_its_lock() {
    let (result, calls) = seed_batch_calls(timed_out(Some(seed_out_point()))).await;
    result.expect("the resumed batch is submitted");
    assert!(matches!(
        calls.as_slice(),
        [
            AssetLockFunding::FromWalletBalance { .. },
            AssetLockFunding::FromExistingAssetLock { out_point: resumed, .. }
        ] if *resumed == seed_out_point()
    ));
}

/// A timeout that names no held lock may follow a submission of the
/// batch, so the run ends with it instead of signing the batch again: the
/// batch fails as possibly sent, keeps the timeout's diagnostic and names
/// no lock to resume.
#[tokio::test(start_paused = true)]
async fn should_not_retry_a_batch_whose_timeout_names_no_held_lock() {
    let (result, calls) = seed_batch_calls(timed_out(None)).await;
    let error = result.expect_err("the unresolved batch is not counted as submitted");
    assert_eq!(error.payment_delivery(), crate::PaymentDelivery::MaybeSent);
    assert_eq!(error.instant_lock_timeout(), Some(seed_out_point()));
    assert_eq!(error.held_asset_lock(), None);
    assert!(matches!(
        calls.as_slice(),
        [AssetLockFunding::FromWalletBalance { .. }]
    ));
}

#[test]
fn estimate_batches_rounds_up_and_floors_at_zero() {
    // 16 notes/batch: 250 from empty -> ceil(250/16) = 16 batches.
    assert_eq!(estimate_batches(0, 250, 16), 16);
    // Exactly divisible.
    assert_eq!(estimate_batches(0, 32, 16), 2);
    // One past a boundary needs an extra batch.
    assert_eq!(estimate_batches(0, 33, 16), 3);
    // Partway there.
    assert_eq!(estimate_batches(100, 250, 16), 10); // ceil(150/16)
                                                    // Already satisfied.
    assert_eq!(estimate_batches(250, 250, 16), 0);
    assert_eq!(estimate_batches(300, 250, 16), 0);
    // Degenerate per_batch is clamped to 1 (no div-by-zero).
    assert_eq!(estimate_batches(0, 5, 0), 5);
}

#[test]
fn batch_size_math_matches_action_count() {
    // The loop computes notes_this_batch =
    // min(remaining, max_actions_per_batch).max(1), dummy_outputs =
    // notes_this_batch - 1, and the on-wire action count must equal
    // max(1 + dummy_outputs, 2). Verify the coupling across the
    // boundary cases the loop hits: a full batch is 16 notes from
    // protocol version 16 and 6 at protocol version 15.
    let latest = PlatformVersion::latest();
    let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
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
