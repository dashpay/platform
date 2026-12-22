use super::*;
use crate::changeset::{CoreChangeSet, DurableCursor, PlatformWalletChangeSet};
use crate::WalletResult;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

impl PlatformWallet {
    /// Rewind this wallet's Core filter scan to its birth height, in memory and in its store.
    ///
    /// Transactions and coins stay: the scan matches the same blocks again. A running SPV client
    /// picks the rewind up on its next filter tick, and a stopped one when it starts.
    pub(crate) async fn restart_core_scan(&self) -> WalletResult<()> {
        let core = self.core();
        let mut durable_cursors = self.identity().operations.durable_cursors.lock().await;
        let mut info = core.ledger().write().await?;
        let from = info.core_wallet.birth_height().saturating_sub(1);
        let before = info.core_wallet.synced_height();
        if from < before {
            info.core_wallet.update_synced_height(from);
        }
        info.note_in_memory_rewind(before);
        self.persister()
            .store(PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    synced_height: Some(info.core_wallet.synced_height()),
                    synced_height_is_rewind: true,
                    ..CoreChangeSet::default()
                }),
                ..PlatformWalletChangeSet::default()
            })
            .map_err(PlatformWalletError::from_unstaged_store_failure)?;
        durable_cursors.insert(
            self.wallet_id(),
            DurableCursor::at(info.core_wallet.synced_height()),
        );
        Ok(())
    }
}
