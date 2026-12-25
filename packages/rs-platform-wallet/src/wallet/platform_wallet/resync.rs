use super::*;
#[cfg(feature = "shielded")]
use crate::changeset::ShieldedChangeSet;
use crate::changeset::{CoreChangeSet, DurableCursor, PlatformWalletChangeSet};
use crate::spv::is_saved_as_scanned_below_stored_filters;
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
        self.store_core_scan_rewind(info.core_wallet.synced_height())?;
        durable_cursors.insert(
            self.wallet_id(),
            DurableCursor::at(info.core_wallet.synced_height()),
        );
        Ok(())
    }

    /// Rewind this wallet's Core filter scan to its birth height when the wallet is saved as
    /// scanned over blocks that no scan of the SPV storage reached: the storage's filters began
    /// at `filters_start`, above the height this wallet's scan has to begin at, and the saved
    /// height lies within them. `sync_floor` is the height no scan goes below whatever the birth
    /// height. Returns whether the scan was rewound.
    ///
    /// Unlike [`restart_core_scan`](Self::restart_core_scan), which the user asked for, the
    /// rewind is stored first and a store that refuses leaves the scan where it was. The caller
    /// records the wallet as checked on `Ok`, so a scan that ran from the birth height in memory
    /// only would be lost with the process and never run again.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::WalletNotFound`] for a wallet that is being removed or was replaced,
    /// and the store's refusal when the rewound height could not be stored.
    pub(crate) async fn rewind_core_scan_saved_below_stored_filters(
        &self,
        filters_start: Option<u32>,
        sync_floor: u32,
    ) -> WalletResult<bool> {
        let core = self.core();
        // A removal waits, so nothing is stored for a wallet the host is deleting.
        let _lifecycle = core.generation_payment_guard().await;
        let mut durable_cursors = self.identity().operations.durable_cursors.lock().await;
        let mut info = core.ledger().write().await?;
        let before = info.core_wallet.synced_height();
        if !is_saved_as_scanned_below_stored_filters(
            info.core_wallet.birth_height().max(sync_floor),
            before,
            filters_start,
        ) {
            return Ok(false);
        }
        let from = info.core_wallet.birth_height().saturating_sub(1);
        self.store_core_scan_rewind(from)?;
        info.core_wallet.update_synced_height(from);
        info.note_in_memory_rewind(before);
        durable_cursors.insert(self.wallet_id(), DurableCursor::at(from));
        Ok(true)
    }

    fn store_core_scan_rewind(&self, synced_height: u32) -> WalletResult<()> {
        self.persister()
            .store_durably(PlatformWalletChangeSet {
                core: Some(CoreChangeSet {
                    synced_height: Some(synced_height),
                    synced_height_is_rewind: true,
                    ..CoreChangeSet::default()
                }),
                ..PlatformWalletChangeSet::default()
            })
            .map_err(|not_durable| self.persister().classify_not_durable(not_durable))
    }

    /// Store the first scan position for every shielded account the host holds a position of, also
    /// for one that is not bound now: a later bind takes its position from the host.
    #[cfg(feature = "shielded")]
    pub(crate) fn store_first_shielded_positions(&self) -> WalletResult<()> {
        let start = self
            .persister()
            .load()
            .map_err(PlatformWalletError::from_load_failure)?;
        let mut shielded = ShieldedChangeSet::default();
        for (id, account) in start.shielded.per_subwallet {
            if id.wallet_id == self.wallet_id() && account.has_sync_state {
                shielded.record_synced_index(id, 0);
            }
        }
        if shielded.is_empty() {
            return Ok(());
        }
        self.persister()
            .store_durably(PlatformWalletChangeSet {
                shielded: Some(shielded),
                ..PlatformWalletChangeSet::default()
            })
            .map_err(|not_durable| self.persister().classify_not_durable(not_durable))
    }
}
