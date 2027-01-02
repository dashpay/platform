//! Drive Initialization

pub(crate) mod genesis_core_height;
mod v0;
mod v1;
mod v2;
mod v3;
mod v4;
mod v5;
mod v6;
mod v7;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;

use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Creates the initial state structure.
    pub fn create_initial_state_structure(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        match platform_version
            .drive
            .methods
            .initialization
            .create_initial_state_structure
        {
            0 => self.create_initial_state_structure_v0(transaction, platform_version),
            1 => self.create_initial_state_structure_v1(transaction, platform_version),
            2 => self.create_initial_state_structure_v2(transaction, platform_version),
            3 => self.create_initial_state_structure_v3(transaction, platform_version),
            4 => self.create_initial_state_structure_v4(transaction, platform_version),
            5 => self.create_initial_state_structure_v5(transaction, platform_version),
            6 => self.create_initial_state_structure_v6(transaction, platform_version),
            7 => self.create_initial_state_structure_v7(transaction, platform_version),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "create_initial_state_structure".to_string(),
                known_versions: vec![0, 1, 2, 3, 4, 5, 6, 7],
                received: version,
            })),
        }
    }
}
