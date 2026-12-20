use super::*;
use crate::execution::validation::state_transition::tests::setup_identity_with_system_credits;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::refunds::FeeRefunds;
use dpp::fee::fee_result::{BalanceChange, FeeResult};
use dpp::identity::accessors::IdentityGettersV0;
use drive::drive::identity::update::apply_balance_change_outcome::ApplyBalanceChangeOutcomeV0Methods;
use drive::error::identity::IdentityError;

const STORAGE: Credits = 1_000_000;
const ARCHIVE: Credits = 2_025_000;
const PROCESSING: Credits = 500_000;
const MANDATORY: Credits = STORAGE + ARCHIVE;

#[test]
fn should_conserve_pv16_refunds_and_processing_debt_through_epoch_payouts() {
    for refund in [MANDATORY - 1, MANDATORY, MANDATORY + 1] {
        let required = MANDATORY.saturating_sub(refund);
        let desired = MANDATORY + PROCESSING - refund;
        for balance in [required, desired] {
            check_payment(refund, balance);
        }
    }
}

fn check_payment(refund: Credits, balance: Credits) {
    let pv = PlatformVersion::get(16).unwrap();
    let mut chain = Chain::at_version(20, pv);
    // Fund the storage pool from which this epoch's refund will be taken.
    let initial = chain.block(0, fees(0)).fees_in_pools;
    let (payer, _, _) = setup_identity_with_system_credits(&mut chain.platform, 379, balance);
    let id = payer.id().to_buffer();
    let refunds = CreditsPerEpoch::from_iter([(0, refund)]);
    let change = FeeResult {
        storage_fee: STORAGE,
        archive_fee: ARCHIVE,
        processing_fee: PROCESSING,
        fee_refunds: FeeRefunds(BTreeMap::from([(id, refunds.clone())])),
        ..Default::default()
    }
    .into_balance_change(payer.id())
    .unwrap();
    let required = MANDATORY.saturating_sub(refund);
    let desired = MANDATORY + PROCESSING - refund;
    assert_eq!(
        change.change(),
        &BalanceChange::RemoveFromBalance {
            required_removed_balance: required,
            desired_removed_balance: desired,
        }
    );
    let debt = desired - balance;
    if required > 0 && balance == required {
        let drive = &chain.platform.drive;
        let tx = drive.grove.start_transaction();
        drive
            .remove_from_identity_balance(id, 1, &BlockInfo::default(), true, Some(&tx), pv)
            .unwrap();
        assert!(matches!(
            drive.apply_balance_change_from_fee_to_identity(
                change.clone(),
                &BlockInfo::default(),
                Some(&tx),
                pv
            ),
            Err(DriveError::Identity(
                IdentityError::IdentityInsufficientBalance(_)
            ))
        ));
        assert_eq!(
            drive
                .fetch_identity_balance_include_debt(id, Some(&tx), pv)
                .unwrap(),
            Some(0)
        );
    }
    let pools = chain
        .block_with_payment(0, |drive, tx, version| {
            let paid = drive
                .apply_balance_change_from_fee_to_identity(
                    change,
                    &BlockInfo::default(),
                    Some(tx),
                    version,
                )
                .unwrap()
                .actual_fee_paid_owned();
            assert_eq!(paid.storage_fee, STORAGE);
            assert_eq!(paid.archive_fee, ARCHIVE);
            assert_eq!(paid.processing_fee, PROCESSING - debt);
            assert_eq!(balance + refund, paid.total_base_fee());
            paid.into()
        })
        .fees_in_pools;
    let drive = &chain.platform.drive;
    assert_eq!(
        drive
            .fetch_identity_balance_include_debt(id, None, pv)
            .unwrap(),
        Some(-(debt as i64))
    );
    assert_eq!(
        drive.fetch_pending_epoch_refunds(None, &pv.drive).unwrap(),
        refunds
    );
    assert_eq!(
        pools.processing_fees,
        initial.processing_fees + PROCESSING - debt
    );
    assert_eq!(pools.storage_fees, initial.storage_fees + STORAGE);
    assert_eq!(pools.archive_fees, ARCHIVE);

    // The first payout collects processing. The next one includes the first
    // storage and archive shares after the pending refund has been consumed.
    for epoch in 0..=1 {
        let before = chain.balance();
        let credits = chain
            .platform
            .drive
            .get_epoch_total_credits_for_distribution(&Epoch::new(epoch).unwrap(), None, pv)
            .unwrap();
        if epoch == 0 {
            assert_eq!(credits.total_credits, pools.processing_fees);
        } else {
            assert!(credits.archive_pool_credits > 0);
            assert_eq!(
                chain.items().values().sum::<u64>() + chain.aggregate(),
                ARCHIVE
            );
        }
        let outcome = chain.block(epoch + 1, BlockFeesV0::default());
        assert_eq!(outcome.payouts.unwrap().paid_epoch_index, epoch);
        assert_eq!(
            chain.balance() - before,
            credits.total_credits + outcome.credit_mints
        );
        let finalized = chain.finalized(epoch);
        assert_eq!(
            finalized.total_distributed_archive_fees,
            credits.archive_pool_credits
        );
        assert_eq!(
            finalized.total_processing_fees,
            credits.processing_pool_credits
        );
        assert_eq!(
            chain.items().values().sum::<u64>() + chain.aggregate() + credits.archive_pool_credits,
            ARCHIVE
        );
        assert!(chain
            .platform
            .drive
            .fetch_pending_epoch_refunds(None, &pv.drive)
            .unwrap()
            .is_empty());
    }
}
