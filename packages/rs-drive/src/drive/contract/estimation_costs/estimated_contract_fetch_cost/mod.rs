mod v0;
mod v1;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;

impl Drive {
    /// Prices, by estimation and without reading state, fetching a stored contract of the most a
    /// stored contract takes, as a block bills a contract fetch: check tx reserves it for each
    /// other contract a document permission role leaf or a reference reads, so a signer whose state
    /// it does not validate is held to the fetch a block may bill whatever contract they name.
    ///
    /// # Parameters
    /// * `epoch`: The epoch whose fee schedule prices the fetch.
    /// * `platform_version`: Selects the method, the size a stored contract takes at most and
    ///   the fee schedule.
    ///
    /// # Returns
    /// * `Ok(FeeResult)`: the estimated fee of the fetch.
    /// * `Err(Error)` when the method version is unknown or not active, which it is from
    ///   protocol version 16 only.
    pub fn estimated_contract_fetch_cost(
        &self,
        epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        match platform_version
            .drive
            .methods
            .contract
            .costs
            .estimated_contract_fetch_cost
        {
            Some(0) => self.estimated_contract_fetch_cost_v0(epoch, platform_version),
            Some(1) => self.estimated_contract_fetch_cost_v1(epoch, platform_version),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "estimated_contract_fetch_cost".to_string(),
                known_versions: vec![0, 1],
            })),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "estimated_contract_fetch_cost".to_string(),
                known_versions: vec![0, 1],
                received: version,
            })),
        }
    }

    /// Estimates the contract read check tx must reserve. Before the versioned estimator
    /// was enabled for permission roles, reference reservations can still use the same
    /// read-cost model with the active epoch, storage limits, and fee schedule.
    pub fn estimated_contract_fetch_cost_for_check_tx(
        &self,
        epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        if platform_version
            .drive
            .methods
            .contract
            .costs
            .estimated_contract_fetch_cost
            .is_none()
        {
            self.estimated_contract_fetch_cost_v0(epoch, platform_version)
        } else {
            self.estimated_contract_fetch_cost(epoch, platform_version)
        }
    }
}

#[cfg(test)]
mod tests;
