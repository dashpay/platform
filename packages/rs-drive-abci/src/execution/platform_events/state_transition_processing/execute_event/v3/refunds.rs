use crate::error::Error;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::mem;

/// Meter one balance read per distinct recipient. Only the retained refunds
/// reduce the storage pools at block end.
pub(super) fn filter_storage_refunds(
    fee: &mut FeeResult,
    mut has_balance: impl FnMut([u8; 32]) -> Result<bool, Error>,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    let read_cost = platform_version
        .fee_version
        .processing
        .fetch_identity_balance_processing_cost;
    for (id, epochs) in mem::take(&mut fee.fee_refunds.0) {
        if has_balance(id)? {
            fee.fee_refunds.0.insert(id, epochs);
        }
        fee.processing_fee = fee
            .processing_fee
            .checked_add(read_cost)
            .ok_or(ProtocolError::Overflow("storage refund recipient read"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_charge_once_per_recipient_and_keep_every_epoch_of_a_registered_refund() {
        let version = PlatformVersion::latest();
        let mut fee = FeeResult::new_from_processing_fee(7);
        let registered = [1; 32];
        let missing = [2; 32];
        let epochs = [(1, 500), (2, 1000)];
        fee.fee_refunds
            .0
            .insert(registered, epochs.into_iter().collect());
        fee.fee_refunds
            .0
            .insert(missing, epochs.into_iter().collect());
        let mut reads = vec![];
        filter_storage_refunds(
            &mut fee,
            |id| {
                reads.push(id);
                Ok(id == registered)
            },
            version,
        )
        .unwrap();
        assert_eq!(reads, [registered, missing]);
        assert_eq!(
            fee.processing_fee,
            7 + 2 * version
                .fee_version
                .processing
                .fetch_identity_balance_processing_cost
        );
        assert_eq!(fee.fee_refunds.0.len(), 1);
        assert_eq!(
            fee.fee_refunds.get(&registered),
            Some(&epochs.into_iter().collect())
        );
    }
}
