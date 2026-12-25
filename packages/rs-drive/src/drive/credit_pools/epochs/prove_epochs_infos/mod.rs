mod v0;
mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;

use grovedb::TransactionArg;

use dpp::version::PlatformVersion;

impl Drive {
    /// Proves a sequence of epoch infos.
    ///
    /// # Parameters
    ///
    /// `start_epoch_index` is inclusive. `count` limits epochs in the direction set by
    /// `ascending`. The proof uses `transaction` and the active `platform_version`.
    ///
    /// # Returns
    ///
    /// The encoded proof, or an error for invalid bounds or a failed query.
    pub fn prove_epochs_infos(
        &self,
        start_epoch_index: u16,
        count: u16,
        ascending: bool,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .credit_pools
            .epochs
            .prove_epochs_infos
        {
            0 => self.prove_epochs_infos_v0(
                start_epoch_index,
                count,
                ascending,
                transaction,
                platform_version,
            ),
            1 => self.prove_epochs_infos_v1(
                start_epoch_index,
                count,
                ascending,
                transaction,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_epochs_infos".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }
}
