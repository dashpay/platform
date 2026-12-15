use std::collections::BTreeMap;
use std::sync::Arc;

use key_wallet::test_utils::TestWalletContext;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

use crate::changeset::{
    ClientStartState, ClientWalletStartState, IdentityManagerStartState, PersistenceError,
    PlatformWalletChangeSet, PlatformWalletPersistence, ShieldedSyncStartState,
};
use crate::events::PlatformEventHandler;
use crate::test_support::NoopTestEventHandler;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::shielded::store::{PendingRedrive, PrivatePaymentEntry};
use crate::wallet::shielded::{
    FileBackedShieldedStore, PrivateContactPayment, ShieldedStore, SubwalletId,
};
use crate::PlatformWalletManager;
use dpp::identity::v0::IdentityV0;
use dpp::prelude::Identifier;

/// The identity the bound wallet manages, which paid for a private
/// contact request to [`RECIPIENT`] in an earlier process.
const SENDER: [u8; 32] = [0xB1; 32];
/// The identity that private request is to.
const RECIPIENT: [u8; 32] = [0xA1; 32];

/// Two wallets, of which only `bound` has a persisted shielded viewing
/// key: it bound a shielded account in an earlier process, and manages
/// [`SENDER`].
struct ShieldedTracePersister {
    wallets: Vec<(Wallet, ManagedWalletInfo)>,
    bound: WalletId,
}

impl PlatformWalletPersistence for ShieldedTracePersister {
    fn store(
        &self,
        _wallet_id: WalletId,
        _changeset: PlatformWalletChangeSet,
    ) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        let wallets = self
            .wallets
            .iter()
            .map(|(wallet, managed)| {
                let wallet_id = wallet.compute_wallet_id();
                let mut identity_manager = IdentityManagerStartState::default();
                if wallet_id == self.bound {
                    let sender = ManagedIdentity::new(
                        dpp::identity::Identity::V0(IdentityV0 {
                            id: Identifier::from(SENDER),
                            public_keys: BTreeMap::new(),
                            balance: 0,
                            revision: 1,
                        }),
                        0,
                    );
                    identity_manager
                        .wallet_identities
                        .insert(wallet_id, BTreeMap::from([(0, sender)]));
                }
                (
                    wallet_id,
                    ClientWalletStartState {
                        wallet: wallet.clone(),
                        wallet_info: managed.clone(),
                        identity_manager,
                        unused_asset_locks: BTreeMap::new(),
                        unconfirmed_outgoing_txs: Vec::new(),
                        dashpay_backfill: Default::default(),
                        funding_issuance_floors: Default::default(),
                    },
                )
            })
            .collect();
        let mut shielded = ShieldedSyncStartState::default();
        shielded
            .viewing_keys
            .insert(SubwalletId::new(self.bound, 0), vec![0; 96]);
        Ok(ClientStartState {
            wallets,
            shielded,
            ..Default::default()
        })
    }
}

/// A manager over two wallets, only the first of which bound a shielded
/// account before; with their ids.
fn manager() -> (
    Arc<PlatformWalletManager<ShieldedTracePersister>>,
    WalletId,
    WalletId,
) {
    let bound = TestWalletContext::new_random();
    let unbound = TestWalletContext::new_random();
    let bound_id = bound.wallet.compute_wallet_id();
    let unbound_id = unbound.wallet.compute_wallet_id();
    let persister = ShieldedTracePersister {
        wallets: vec![
            (bound.wallet, bound.managed_wallet),
            (unbound.wallet, unbound.managed_wallet),
        ],
        bound: bound_id,
    };
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let event_handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopTestEventHandler);
    let manager = Arc::new(PlatformWalletManager::new(
        sdk,
        Arc::new(persister),
        event_handler,
    ));
    (manager, bound_id, unbound_id)
}

/// Whether `wallet_id`'s public contact requests wait for its private
/// payments to be restored.
async fn held(
    manager: &PlatformWalletManager<ShieldedTracePersister>,
    wallet_id: WalletId,
) -> bool {
    manager
        .get_wallet(&wallet_id)
        .await
        .expect("loaded")
        .persister()
        .private_payments_unrestored()
}

/// Save, in the shielded store at `path`, the bound wallet's payment for a
/// private contact request from [`SENDER`] to [`RECIPIENT`] that may
/// still execute, as an earlier process left it: its redrive record and
/// its journal record.
fn save_payment(path: &std::path::Path, bound: WalletId) {
    let mut store = FileBackedShieldedStore::open_path(path, 100).expect("the store");
    store
        .arm_private_contact_payment(
            SubwalletId::new(bound, 0),
            PendingRedrive {
                activity_id: [0x21; 32],
                anchor: [0x22; 32],
                nullifiers: vec![[0x23; 32]],
                st_bytes: vec![0xAB; 96],
                attempts: 0,
                identity_nonce_finalized: false,
                identity_user_abandoned: false,
                spend_context: None,
                anchor_height: None,
            },
            PrivateContactPayment {
                sender: SENDER,
                recipient: RECIPIENT,
                account_reference: 0,
            },
            &[PrivatePaymentEntry::for_commitment([0xC1; 32])],
            0,
            None,
        )
        .expect("the payment saved");
}

/// Whether `wallet_id`'s [`SENDER`] holds its pair with [`RECIPIENT`],
/// which refuses every request to it, public or private.
async fn pair_held(
    manager: &PlatformWalletManager<ShieldedTracePersister>,
    wallet_id: WalletId,
) -> bool {
    let wallet = manager.get_wallet(&wallet_id).await.expect("loaded");
    let wm = wallet.wallet_manager().read().await;
    wm.get_wallet_info(&wallet_id)
        .and_then(|info| {
            info.identity_manager
                .managed_identity(&Identifier::from(SENDER))
        })
        .is_some_and(|sender| {
            sender
                .dashpay()
                .private_reply_pending(&Identifier::from(RECIPIENT))
        })
}

/// A loaded wallet that bound a shielded account before holds its public
/// contact requests until the shielded store is configured, which
/// restores its private payment's pair with no keys and releases the
/// wallet; one that never bound a shielded account is never held.
#[tokio::test]
async fn should_hold_a_loaded_wallet_that_bound_a_shielded_account_until_the_store_opens() {
    let (manager, bound, unbound) = manager();
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    save_payment(&path, bound);
    manager.load_from_persistor().await.expect("loaded");
    assert!(
        held(&manager, bound).await,
        "may have an unrestored payment"
    );
    assert!(!pair_held(&manager, bound).await, "not restored yet");
    assert!(
        !held(&manager, unbound).await,
        "never bound a shielded account"
    );

    manager.configure_shielded(&path).await.expect("configured");
    assert!(!held(&manager, bound).await, "restored from the store");
    assert!(pair_held(&manager, bound).await, "the pair is held");
}

/// A wallet loaded once the shielded store is configured is restored by
/// the load itself, its private payment's pair held.
#[tokio::test]
async fn should_restore_a_wallet_loaded_once_the_store_is_configured() {
    let (manager, bound, _) = manager();
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    save_payment(&path, bound);
    manager.configure_shielded(&path).await.expect("configured");
    manager.load_from_persistor().await.expect("loaded");
    assert!(!held(&manager, bound).await, "restored by the load");
    assert!(pair_held(&manager, bound).await, "the pair is held");
}

/// A second manager configuring the store a live manager holds is refused
/// with the store's own error, naming the file, and the live manager keeps
/// its store.
#[tokio::test]
async fn should_refuse_a_second_manager_configuring_a_live_store() {
    let (first, _, _) = manager();
    let (second, _, _) = manager();
    let dir = tempfile::tempdir().expect("a directory");
    let path = dir.path().join("tree.sqlite");
    first.configure_shielded(&path).await.expect("configured");
    match second.configure_shielded(&path).await {
        Err(crate::error::PlatformWalletError::ShieldedStoreError(message)) => assert!(
            message.contains("already open") && message.contains(&path.display().to_string()),
            "{message}"
        ),
        other => panic!("expected the store to be refused: {other:?}"),
    }
    assert!(second.shielded_coordinator().await.is_none());
    assert!(first.shielded_coordinator().await.is_some());
}
