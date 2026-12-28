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
    ///
    /// It does not reach a wallet that is still being loaded or registered without it in
    /// memory yet: call it, and delete what the host keeps for the identity, only once the
    /// load or registration has returned.
    ///
    /// The call stores a tombstone in the wallets holding the identity. A host that deletes
    /// records of the identity itself turns incoming credit recording off first, calls this,
    /// deletes, and turns recording on again if it was on
    /// ([the backend contract](crate::changeset::IncomingCreditChangeSet)).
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
                    info.forget_dpns_names_of(identity_id);
                }
            }
            // Counted in the other wallets too: the host deletes what it keeps for the
            // identity, so none of them may resume it from a height read before.
            let others: Vec<_> = wm
                .get_all_wallet_infos()
                .keys()
                .filter(|wallet_id| !holders.iter().any(|(holder, _)| holder == *wallet_id))
                .copied()
                .collect();
            for wallet_id in others {
                if let Some(info) = wm.get_wallet_info_mut(&wallet_id) {
                    info.identity_manager.remove_for_apply(identity_id);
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
