//! A wallet on a mock SDK, built the same way by every test that needs one.

use std::sync::Arc;

use dashcore::Network;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;

use super::fixtures::FixtureWallets;
use super::NoopTestEventHandler;
use crate::changeset::PlatformWalletPersistence;
use crate::outbox::store::{InMemoryOutboxStore, OutboxStore};
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::PlatformWalletManager;

/// What a test says about the wallet it needs. What it leaves out takes the default: no
/// persistence, the default accounts, pending operations kept in memory, no identity.
pub(crate) struct WalletScenario<P = NoPlatformPersistence> {
    sdk: dash_sdk::Sdk,
    persistence: Arc<P>,
    seed: [u8; 64],
    accounts: WalletAccountCreationOptions,
    pending_operations: Arc<dyn OutboxStore>,
    identities: Vec<Identity>,
}

impl WalletScenario {
    /// A wallet on `sdk`. A test that primes the mock later passes a clone and keeps its own:
    /// the clones share one mock.
    pub(crate) fn on(sdk: dash_sdk::Sdk) -> Self {
        Self {
            sdk,
            persistence: Arc::new(NoPlatformPersistence),
            seed: [7; 64],
            accounts: WalletAccountCreationOptions::Default,
            pending_operations: Arc::new(InMemoryOutboxStore::new()),
            identities: Vec::new(),
        }
    }
}

impl<P: PlatformWalletPersistence + 'static> WalletScenario<P> {
    /// The backend the wallet stores its changesets in.
    pub(crate) fn persisting_to<Q: PlatformWalletPersistence + 'static>(
        self,
        persistence: Arc<Q>,
    ) -> WalletScenario<Q> {
        WalletScenario {
            sdk: self.sdk,
            persistence,
            seed: self.seed,
            accounts: self.accounts,
            pending_operations: self.pending_operations,
            identities: self.identities,
        }
    }

    pub(crate) fn seed(mut self, seed: [u8; 64]) -> Self {
        self.seed = seed;
        self
    }

    pub(crate) fn accounts(mut self, accounts: WalletAccountCreationOptions) -> Self {
        self.accounts = accounts;
        self
    }

    /// The store the manager keeps its pending operations in.
    pub(crate) fn pending_operations(mut self, store: Arc<dyn OutboxStore>) -> Self {
        self.pending_operations = store;
        self
    }

    /// An identity the wallet manages from the start, as if it had been loaded.
    pub(crate) fn managing(mut self, identity: Identity) -> Self {
        self.identities.push(identity);
        self
    }

    /// The manager and its one testnet wallet.
    pub(crate) async fn build(self) -> (Arc<PlatformWalletManager<P>>, Arc<PlatformWallet>) {
        let manager = Arc::new(PlatformWalletManager::with_pending_operation_store(
            Arc::new(self.sdk),
            self.persistence,
            Arc::new(NoopTestEventHandler),
            self.pending_operations,
        ));
        let wallet = manager
            .create_wallet_from_seed_bytes(Network::Testnet, &self.seed, self.accounts, Some(0))
            .await
            .unwrap();
        {
            let mut wallets = wallet.wallet_manager().write().await;
            let info = wallets.info_mut(&wallet.wallet_id());
            for identity in self.identities {
                info.identity_manager
                    .add_identity(identity, 0, wallet.wallet_id(), wallet.persister())
                    .unwrap();
            }
        }
        (manager, wallet)
    }

    /// [`Self::build`], for a test that does not use the manager. The first pass of its resume loop
    /// is over, and no other runs beside the test.
    pub(crate) async fn wallet(self) -> Arc<PlatformWallet> {
        let (manager, wallet) = self.build().await;
        manager
            .pending_operations_resume()
            .stop_loop_for_test()
            .await;
        wallet
    }
}

impl PlatformWallet {
    /// The balance the wallet holds for the identity `id` it manages.
    pub(crate) async fn managed_balance(&self, id: &Identifier) -> u64 {
        let wallets = self.wallet_manager().read().await;
        wallets
            .info(&self.wallet_id())
            .managed(id)
            .identity
            .balance()
    }

    /// The identities the wallet manages.
    pub(crate) async fn managed_identity_ids(&self) -> Vec<Identifier> {
        let wallets = self.wallet_manager().read().await;
        wallets
            .info(&self.wallet_id())
            .identity_manager
            .identity_ids()
    }
}
