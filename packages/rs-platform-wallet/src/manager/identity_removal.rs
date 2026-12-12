//! Removing one identity from the device's live wallets
//! ([`PlatformWalletManager::remove_identity_from_device`]).

use std::sync::Arc;

use dpp::prelude::Identifier;

use crate::changeset::PlatformWalletPersistence;
use crate::error::PlatformWalletError;

use super::PlatformWalletManager;

impl<P: PlatformWalletPersistence + 'static> PlatformWalletManager<P> {
    /// Remove `identity_id` from every loaded wallet that manages it and drop
    /// its token-sync watch.
    ///
    /// Checks `check_removable` (and matching published generation) across every
    /// holding wallet under one `wallet_manager` write lock before mutating any
    /// wallet, so a refusal leaves all wallets untouched. Returns `Ok(true)` if
    /// at least one live wallet held the identity, `Ok(false)` otherwise.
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
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use dpp::prelude::Identifier;

    use crate::error::PlatformWalletError;
    use crate::test_support::{test_platform_wallet_manager, NoopTestPersister};
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWalletManager;

    fn identity(byte: u8) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([byte; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    async fn setup_with_identity(
        byte: u8,
    ) -> (
        Arc<PlatformWalletManager<NoopTestPersister>>,
        WalletId,
        Identifier,
    ) {
        let (manager, wallet_id) = test_platform_wallet_manager().await;
        let persister = WalletPersister::new(wallet_id, Arc::new(NoPlatformPersistence));
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .add_identity(identity(byte), 0, wallet_id, &persister)
                .expect("add identity");
        }
        (manager, wallet_id, Identifier::from([byte; 32]))
    }

    #[tokio::test]
    async fn should_remove_a_managed_identity_and_report_an_unmanaged_one() {
        let (manager, wallet_id, id) = setup_with_identity(1).await;

        assert!(manager.remove_identity_from_device(&id).await.unwrap());
        {
            let wm = manager.wallet_manager.read().await;
            assert!(wm
                .get_wallet_info(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .identity(&id)
                .is_none());
        }
        assert!(!manager.remove_identity_from_device(&id).await.unwrap());
        assert!(!manager
            .remove_identity_from_device(&Identifier::from([9u8; 32]))
            .await
            .unwrap());
    }

    #[tokio::test]
    async fn should_drop_the_token_watch_of_an_identity_no_wallet_holds() {
        let (manager, _wallet_id) = test_platform_wallet_manager().await;
        let id = Identifier::from([7u8; 32]);
        manager
            .identity_sync_manager
            .register_identity(id, [Identifier::from([10u8; 32])])
            .await;

        assert!(!manager.remove_identity_from_device(&id).await.unwrap());
        assert!(
            !manager
                .identity_sync_manager
                .is_identity_registered(&id)
                .await
        );
    }

    #[tokio::test]
    async fn should_refuse_and_keep_an_identity_whose_private_payments_are_held() {
        let (manager, wallet_id, id) = setup_with_identity(1).await;
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .identity_manager
                .managed_identity_mut(&id)
                .expect("managed identity")
                .hold_for_retained_private_payment_marker();
        }

        assert!(matches!(
            manager.remove_identity_from_device(&id).await,
            Err(PlatformWalletError::PrivateContactPaymentsNotRestored)
        ));
        let wm = manager.wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .identity_manager
            .identity(&id)
            .is_some());
    }

    #[tokio::test]
    async fn should_refuse_and_keep_an_identity_whose_wallet_has_no_published_handle() {
        let (manager, wallet_id, id) = setup_with_identity(1).await;
        let published = manager.wallets.load_full();
        manager.wallets.store(Arc::new(BTreeMap::new()));

        let refusal = manager.remove_identity_from_device(&id).await;
        manager.wallets.store(published);

        assert!(matches!(
            refusal,
            Err(PlatformWalletError::WalletNotFound(_))
        ));
        let wm = manager.wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .identity_manager
            .identity(&id)
            .is_some());
    }

    #[tokio::test]
    async fn should_refuse_and_keep_an_identity_whose_published_handle_is_another_generation() {
        let (manager, wallet_id, id) = setup_with_identity(1).await;
        {
            let mut wm = manager.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .expect("wallet info")
                .generation = Arc::new(WalletGeneration::new());
        }

        assert!(matches!(
            manager.remove_identity_from_device(&id).await,
            Err(PlatformWalletError::WalletNotFound(_))
        ));
        let wm = manager.wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .expect("wallet info")
            .identity_manager
            .identity(&id)
            .is_some());
    }
}
