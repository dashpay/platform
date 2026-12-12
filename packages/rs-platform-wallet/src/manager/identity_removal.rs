//! Removing one identity from the device's live wallets
//! ([`PlatformWalletManager::remove_identity_from_device`]).

use std::sync::Arc;

use dpp::prelude::Identifier;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;

use super::PlatformWalletManager;

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Remove `identity_id` from every loaded wallet that manages it, so the
    /// running wallets stop syncing it and no later round stores it again.
    /// The host then deletes its own copy of the identity (rows and stored
    /// keys); nothing is broadcast and the identity stays on Platform.
    ///
    /// Every wallet holding the identity is checked with
    /// [`IdentityManager::check_removable`](crate::IdentityManager::check_removable)
    /// before any is changed, all under one `wallet_manager` write lock, so a
    /// refusal (a contact request in flight or unconfirmed, a journaled private
    /// sender, private payments not restored yet) removes nothing anywhere. A
    /// holder registered in `wallet_manager` whose published handle is missing
    /// or of another generation (still being loaded, or being replaced under
    /// the same id) refuses the whole removal the same way, as `WalletNotFound`.
    /// Accepted, each holding wallet removes it through its own persister,
    /// which emits the removal to the host, and the identity's token-sync row
    /// is dropped, also when no wallet held it.
    ///
    /// Returns `Ok(true)` when at least one wallet managed the identity and
    /// `Ok(false)` when none did (an identity the host loaded on its own),
    /// so the host learns from Rust, not from its own rows, whether the live
    /// wallet was involved.
    pub async fn remove_identity_from_device(
        &self,
        identity_id: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        let removed = {
            let mut wm = self.wallet_manager.write().await;
            let published = self.wallets.load_full();
            let mut holders = Vec::new();
            for (wallet_id, info) in wm.get_all_wallet_infos() {
                if info.identity_manager.identity(identity_id).is_none() {
                    continue;
                }
                let wallet = published
                    .get(wallet_id)
                    .filter(|wallet| Arc::ptr_eq(wallet.generation(), &info.generation))
                    .ok_or_else(|| {
                        PlatformWalletError::WalletNotFound(format!(
                            "{} is still being loaded or replaced; retry the identity removal",
                            hex::encode(wallet_id)
                        ))
                    })?;
                info.identity_manager
                    .check_removable(identity_id, wallet.persister())?;
                holders.push((*wallet_id, Arc::clone(wallet)));
            }
            for (wallet_id, wallet) in &holders {
                if let Some(info) = wm.get_wallet_info_mut(wallet_id) {
                    info.identity_manager
                        .remove_identity(identity_id, wallet.persister())?;
                }
            }
            !holders.is_empty()
        };
        self.identity_sync_manager
            .unregister_identity(identity_id)
            .await;
        Ok(removed)
    }
}

#[cfg(test)]
mod tests;
