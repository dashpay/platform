//! The numbers the protocol version sets for the engine and for admission.

use crate::error::Error;
use dashvm::validation::Profile;
use dashvm::{Budget, RuntimeLimits};
use dpp::version::system_limits::smart_contracts::SmartContractLimits;
use dpp::version::PlatformVersion;

/// The limits of smart contracts, which exist from protocol version 17.
pub fn limits(platform_version: &PlatformVersion) -> Result<&SmartContractLimits, Error> {
    platform_version
        .system_limits
        .smart_contracts
        .as_ref()
        .ok_or(Error::NotActive(platform_version.protocol_version))
}

/// What admission checks modules and versions against, and what their instructions cost.
pub(crate) fn admission_profile(platform_version: &PlatformVersion) -> Result<Profile, Error> {
    Profile::of(platform_version).ok_or(Error::NotActive(platform_version.protocol_version))
}

pub(crate) fn runtime_limits(platform_version: &PlatformVersion) -> Result<RuntimeLimits, Error> {
    RuntimeLimits::of(platform_version).ok_or(Error::NotActive(platform_version.protocol_version))
}

/// What a call starts with that may use `units` computation units.
pub(crate) fn budget(platform_version: &PlatformVersion, units: u64) -> Result<Budget, Error> {
    Budget::of(platform_version, units).ok_or(Error::NotActive(platform_version.protocol_version))
}
