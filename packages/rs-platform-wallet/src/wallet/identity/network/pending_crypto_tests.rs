use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dash_sdk::SdkBuilder;
use dpp::identity::{v0::IdentityV0, Identity};
use dpp::prelude::Identifier;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::Network;

use super::IdentityWallet;
use crate::broadcaster::SpvBroadcaster;
use crate::changeset::{
    ClientStartState, PersistenceError, PlatformWalletChangeSet, PlatformWalletPersistence,
};
use crate::test_support::doubles::NoopEventHandler;
use crate::util::lock_unpoisoned;
use crate::wallet::persister::WalletPersister;
use crate::PlatformWalletManager;

#[derive(Default)]
pub(super) struct CheckedPersistence {
    check: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    pub writes: AtomicUsize,
}

impl PlatformWalletPersistence for CheckedPersistence {
    fn store(
        &self,
        _: [u8; 32],
        changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        if !changeset.pending_contact_crypto_added.is_empty() {
            lock_unpoisoned(&self.check)
                .as_ref()
                .expect("installed check")();
            self.writes.fetch_add(
                changeset.pending_contact_crypto_added.len(),
                Ordering::SeqCst,
            );
        }
        Ok(())
    }

    fn flush(&self, _: [u8; 32]) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }
}

pub(super) async fn fixture() -> (
    IdentityWallet<SpvBroadcaster>,
    Identifier,
    Arc<CheckedPersistence>,
) {
    let backend = Arc::new(CheckedPersistence::default());
    let manager = PlatformWalletManager::new(
        Arc::new(SdkBuilder::new_mock().build().unwrap()),
        backend.clone(),
        Arc::new(NoopEventHandler),
    );
    let wallet = manager
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &[42; 64],
            WalletAccountCreationOptions::None,
            Some(0),
        )
        .await
        .unwrap();
    let iw = wallet.identity().clone();
    let owner = Identifier::from([0xAA; 32]);
    {
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&iw.wallet_id)
            .unwrap()
            .identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id: owner,
                    public_keys: Default::default(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                iw.wallet_id,
                &WalletPersister::new(iw.wallet_id, backend.clone()),
            )
            .unwrap();
    }
    let wm = Arc::downgrade(&iw.wallet_manager);
    *lock_unpoisoned(&backend.check) = Some(Box::new(move || {
        assert!(
            wm.upgrade().unwrap().try_write().is_err(),
            "identity removal must not overtake pending-crypto persistence"
        );
    }));
    (iw, owner, backend)
}

pub(super) async fn remove_owner(iw: &IdentityWallet<SpvBroadcaster>, owner: &Identifier) {
    let mut wm = iw.wallet_manager.write().await;
    wm.get_wallet_info_mut(&iw.wallet_id)
        .unwrap()
        .identity_manager
        .remove_identity(owner, &iw.persister)
        .unwrap();
}
