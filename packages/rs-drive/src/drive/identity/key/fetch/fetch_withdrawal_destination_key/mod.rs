mod v0;
mod v1;
mod withdrawal_destination_key;

use crate::drive::Drive;
use crate::error::{drive::DriveError, Error};
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;
pub use withdrawal_destination_key::WithdrawalDestinationKey;

impl Drive {
    /// Finds the TRANSFER key a withdrawal without an output script pays.
    ///
    /// # Parameters
    /// * `identity_id` - the withdrawing identity.
    /// * `epoch` - the block's epoch, which prices the read.
    /// * `transaction` - the block transaction.
    /// * `platform_version` - selects the generation.
    ///
    /// # Returns
    /// The outcome and the fee of the read: zero for generation 0, which reads unmetered.
    pub fn fetch_withdrawal_destination_key(
        &self,
        identity_id: [u8; 32],
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(WithdrawalDestinationKey, FeeResult), Error> {
        match platform_version
            .drive
            .methods
            .identity
            .keys
            .fetch
            .fetch_withdrawal_destination_key
        {
            0 => Ok((
                self.fetch_withdrawal_destination_key_v0(
                    identity_id,
                    transaction,
                    platform_version,
                )?,
                FeeResult::default(),
            )),
            1 => self.fetch_withdrawal_destination_key_v1(
                identity_id,
                epoch,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "fetch_withdrawal_destination_key".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests;
