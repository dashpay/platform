use crate::platform_types::epoch_info::v0::EpochInfoV0Methods;
use crate::platform_types::epoch_info::EpochInfo;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use dpp::version::ProtocolVersion;

impl<C> Platform<C> {
    /// The first block of an epoch switches to the version that the epoch before it settled.
    pub(super) fn block_protocol_version_v0(
        &self,
        epoch_info: &EpochInfo,
        platform_state: &PlatformState,
    ) -> ProtocolVersion {
        match epoch_info.is_epoch_change_but_not_genesis() {
            true => platform_state.next_epoch_protocol_version(),
            false => platform_state.current_protocol_version_in_consensus(),
        }
    }
}
