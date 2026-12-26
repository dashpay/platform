//! Outcome report of the SQLite persister's `delete_wallet`.

use std::path::PathBuf;

use platform_wallet::wallet::platform_wallet::WalletId;

/// Outcome of a [`SqlitePersister::delete_wallet`](crate::SqlitePersister::delete_wallet) call.
///
/// The wallet's rows are removed by the native FK cascade plus the
/// `meta_*` soft-cascade triggers; the report carries only the deleted
/// id and the pre-delete backup path.
#[derive(Debug, Clone)]
pub struct DeleteWalletReport {
    /// The wallet that was deleted.
    pub wallet_id: WalletId,
    /// Absolute path of the pre-delete auto-backup taken before the
    /// cascade. `None` when the backup was skipped intentionally (e.g.
    /// the CLI's `--no-auto-backup`).
    pub backup_path: Option<PathBuf>,
}
