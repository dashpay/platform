use crate::version::PlatformVersion;

// Keep the marketplace and authorization fixtures independent of batch activation.
// In particular, the legacy block loop in mocks 7 and 9 cannot run atomic batches.
pub(super) const fn single_item(mut version: PlatformVersion) -> PlatformVersion {
    version.system_limits.max_transitions_in_documents_batch = 1;
    version
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch = None;
    version
}
