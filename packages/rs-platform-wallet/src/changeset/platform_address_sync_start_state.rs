//! Platform-address provider state restored from storage.

use crate::wallet::platform_addresses::PerWalletPlatformAddressState;

/// Platform-address provider state restored from storage.
#[derive(Debug, Default)]
pub struct PlatformAddressSyncStartState {
    /// Per-account committed state to restore for one wallet.
    pub per_account: PerWalletPlatformAddressState,
    /// Highest block height covered by the last successful sync.
    pub sync_height: u64,
    /// Latest block timestamp (Unix seconds) covered by the last sync.
    pub sync_timestamp: u64,
    /// Last block height with recent address changes (compaction marker).
    pub last_known_recent_block: u64,
}
