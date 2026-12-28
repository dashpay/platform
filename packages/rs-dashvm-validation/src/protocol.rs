//! The profile each protocol version admits code with.

use crate::profile::Profile;
use dashvm_abi::manifest::Capability;
use platform_version::version::PlatformVersion;

/// The capabilities the network provides. Randomness is not one of them yet: no value exists that
/// no participant can predict or choose, and nothing else may stand in for one.
pub const AVAILABLE_CAPABILITIES: [Capability; 10] = [
    Capability::ReadDocuments,
    Capability::WriteDocuments,
    Capability::Credits,
    Capability::Tokens,
    Capability::IssueTokens,
    Capability::CallContracts,
    Capability::Jobs,
    Capability::ReadPermissions,
    Capability::Freeze,
    Capability::PublishMessages,
];

impl Profile {
    /// What a protocol version checks modules and versions against, and what their instructions
    /// cost. `None` before smart contracts exist.
    pub fn of(platform_version: &PlatformVersion) -> Option<Self> {
        let limits = platform_version.system_limits.smart_contracts.as_ref()?;
        Some(Self {
            module: limits.module,
            bundle: limits.version,
            weights: platform_version.fee_version.smart_contract.units,
        })
    }
}
