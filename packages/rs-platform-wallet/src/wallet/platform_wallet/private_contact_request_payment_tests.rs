use super::*;
#[cfg(feature = "shielded")]
use crate::test_support::fixtures;
use crate::wallet::shielded::{
    viewing_key_bind_tests::CapturingPersistence, ShieldedNote, ShieldedStore, SubwalletId,
};
use crate::{
    events::EventHandler,
    test_support::{prelude::*, WipeCountingPersistence},
};
use crate::{ContactInfoOpened, ContactInfoSealed};
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use grovedb_commitment_tree::ProvingKey;
use key_wallet::bip32::{DerivationPath, ExtendedPubKey};

const SEED: [u8; 64] = [0x42; 64];

const REACHED: Duration = Duration::from_secs(5);

struct NoopEventHandler;
impl EventHandler for NoopEventHandler {}
impl PlatformEventHandler for NoopEventHandler {}

/// A prover the refused or unfunded payments here never reach.
struct UnreachableProver;
impl OrchardProver for UnreachableProver {
    fn proving_key(&self) -> &ProvingKey {
        panic!("nothing is proved")
    }
}

fn coordinator_on(dir: &std::path::Path, network: Network) -> Arc<NetworkShieldedCoordinator> {
    let db_path = dir.join("tree.sqlite");
    let store = fixtures::open_store(&db_path);
    Arc::new(NetworkShieldedCoordinator::new(
        fixtures::mock_sdk(),
        network,
        db_path,
        store,
    ))
}

async fn manager_with_wallet() -> (
    Arc<PlatformWalletManager<NoPlatformPersistence>>,
    Arc<PlatformWallet>,
) {
    let manager = Arc::new(PlatformWalletManager::new(
        fixtures::mock_sdk(),
        Arc::new(NoPlatformPersistence),
        Arc::new(NoopEventHandler),
    ));
    let wallet = add_wallet(&manager).await;
    (manager, wallet)
}

async fn add_wallet(manager: &PlatformWalletManager<NoPlatformPersistence>) -> Arc<PlatformWallet> {
    manager.seeded_wallet(Network::Testnet, &SEED).await
}

/// Configure `manager`'s shielded store under `dir` and return its
/// coordinator.
async fn configure(
    manager: &PlatformWalletManager<NoPlatformPersistence>,
    dir: &std::path::Path,
) -> Arc<NetworkShieldedCoordinator> {
    manager
        .configure_shielded(dir.join("tree.sqlite"))
        .await
        .expect("the shielded store");
    manager.shielded_coordinator().await.expect("configured")
}

async fn manager_with_bound_wallet(
    dir: &std::path::Path,
) -> (
    Arc<PlatformWalletManager<CapturingPersistence>>,
    Arc<PlatformWallet>,
    Arc<NetworkShieldedCoordinator>,
) {
    let sdk = mock_testnet();
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(CapturingPersistence::default()),
        Arc::new(NoopEventHandler),
    ));
    manager
        .configure_shielded(dir.join("tree.sqlite"))
        .await
        .unwrap();
    let coordinator = manager.shielded_coordinator().await.unwrap();
    let wallet = manager.seeded_wallet(Network::Testnet, &SEED).await;
    wallet.bind_shielded(&SEED, &[0]).await.unwrap();
    (manager, wallet, coordinator)
}

/// The payments from the shielded pool this module holds: the two the
/// wallet makes without a DashPay send around them.
#[derive(Clone, Copy, Debug)]
enum PoolPayment {
    PrivateContactRequest,
    TokenPurchase,
}

async fn pay_from_pool(payment: PoolPayment, wallet: &PlatformWallet) -> WalletResult<()> {
    match payment {
        PoolPayment::PrivateContactRequest => pay(wallet).await.map(|_| ()),
        PoolPayment::TokenPurchase => buy_token(wallet).await.map(|_| ()),
    }
}

async fn admitted(coordinator: &NetworkShieldedCoordinator, what: impl std::fmt::Debug) {
    let deadline = tokio::time::Instant::now() + REACHED;
    while !coordinator.has_admitted_operation() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what:?}: never admitted"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn removal_waits(wallet: &PlatformWallet) -> bool {
    tokio::time::timeout(
        Duration::from_millis(100),
        wallet.generation().teardown_guard(),
    )
    .await
    .is_err()
}

async fn pay(wallet: &PlatformWallet) -> WalletResult<ResponseMetadata> {
    let keyset = fixtures::orchard_keys(&SEED, 0);
    wallet
        .pay_private_contact_request(
            keyset,
            0,
            &Identifier::from([0xA1; 32]),
            &Identifier::from([0xB1; 32]),
            BinaryData::new(vec![1; 589]),
            PaymentStarted::default(),
            UnreachableProver,
        )
        .await
}

#[tokio::test]
async fn should_refuse_a_private_payment_from_a_wallet_no_longer_current() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, removed) = manager_with_wallet().await;
    let coordinator = configure(&manager, dir.path()).await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let refused = pay(&removed).await;
    assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id));

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    let refused = pay(&removed).await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    let current = pay(&recreated).await;
    assert_matches!(current, Err(PlatformWalletError::ShieldedNotBound));
    assert!(!coordinator.has_admitted_operation());
}

#[tokio::test]
async fn should_hold_a_wallets_removal_until_its_private_payment_returns() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    let store = coordinator.store().write().await;
    let payment = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { pay(&wallet).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let removal = {
        let manager = Arc::clone(&manager);
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await.map(|_| ()) })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!payment.is_finished());
    assert!(!removal.is_finished());
    assert!(wallet.core().is_current_generation().await);

    drop(store);
    let paid = payment.await.unwrap();
    assert!(
        !matches!(
            paid,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "the wallet was current and bound when it was checked: {paid:?}"
    );
    removal.await.unwrap().unwrap();
    assert!(!wallet.core().is_current_generation().await);
}

#[tokio::test]
async fn should_not_hold_a_removal_behind_a_restoration_s_store_wait() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, wallet) = manager_with_wallet().await;
    let coordinator = configure(&manager, dir.path()).await;

    let store = coordinator.store().write().await;
    let restore = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.restore_private_contact_payments().await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!restore.is_finished());
    let teardown = tokio::time::timeout(
        Duration::from_millis(200),
        wallet.generation().teardown_guard(),
    )
    .await;
    assert!(teardown.is_ok());
    drop(teardown);
    drop(store);
    restore.await.unwrap().unwrap();
}

#[tokio::test]
async fn should_free_the_deferred_restore_queue_when_its_task_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.core().sdk.network);
    let queued = || {
        wallet
            .private_payment_restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queued
    };

    let store = coordinator.store().write().await;
    let task = wallet
        .restore_private_payments_or_defer(&coordinator, None)
        .await
        .unwrap();
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator, None)
        .await
        .is_none());
    task.abort();
    assert!(task.await.is_err_and(|error| error.is_cancelled()));
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator, None)
        .await
        .is_some());
    assert_eq!(queued(), 2);
    drop(store);
}

#[tokio::test]
async fn should_not_raise_the_hold_over_a_restoration_that_succeeded_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.core().sdk.network);
    wallet
        .attach_shielded_coordinator_for_test(&coordinator)
        .await;
    wallet.persister().private_payments_restored();

    let dispatching = wallet.persister().held_request_dispatch().await;
    let store = coordinator.store().write().await;
    let mut busy = Box::pin(wallet.restore_private_payments_or_defer(&coordinator, None));
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut busy)
        .await
        .is_err());
    drop(store);

    wallet.restore_private_contact_payments().await.unwrap();
    drop(dispatching);
    assert!(busy.await.is_none());

    assert!(!wallet.persister().private_payments_unrestored());
    assert!(!wallet.private_payments_held().await);
}

#[tokio::test]
async fn should_coalesce_deferred_restorations_and_keep_a_restored_wallet_available() {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.core().sdk.network);
    let queued = || {
        wallet
            .private_payment_restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queued
    };

    let store = coordinator.store().write().await;
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator, None)
        .await
        .is_some());
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator, None)
        .await
        .is_none());
    assert_eq!(queued(), 1);
    assert!(wallet.private_payments_held().await);
    drop(store);
    for _ in 0..100 {
        if !wallet.private_payments_held().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!wallet.private_payments_held().await);

    let store = coordinator.store().write().await;
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator, None)
        .await
        .is_none());
    assert!(!wallet.private_payments_held().await);
    assert_eq!(queued(), 1);
    drop(store);
}

async fn buy_token(wallet: &PlatformWallet) -> WalletResult<ShieldedTokenPurchaseOutcome> {
    wallet
        .shielded_token_purchase_from_pool(
            &SEED,
            0,
            &Identifier::from([0x44; 32]),
            0,
            10,
            1_000,
            UnreachableProver,
        )
        .await
}

#[tokio::test]
async fn should_refuse_a_shielded_token_purchase_from_a_wallet_no_longer_current() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, removed) = manager_with_wallet().await;
    let coordinator = configure(&manager, dir.path()).await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let refused = buy_token(&removed).await;
    assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id));

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    let refused = buy_token(&removed).await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    let current = buy_token(&recreated).await;
    assert_matches!(current, Err(PlatformWalletError::ShieldedNotBound));
    assert!(!coordinator.has_admitted_operation());
}

#[tokio::test]
async fn should_hold_a_wallets_removal_until_its_shielded_token_purchase_returns() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, wallet, _coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    let keys = wallet.shielded_keys.write().await;
    let purchase = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { buy_token(&wallet).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let removal = {
        let manager = Arc::clone(&manager);
        tokio::spawn(async move { manager.remove_wallet(&wallet_id).await.map(|_| ()) })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!purchase.is_finished());
    assert!(!removal.is_finished());
    assert!(wallet.core().is_current_generation().await);

    drop(keys);
    let bought = purchase.await.unwrap();
    assert!(
        !matches!(
            bought,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "the wallet was current and bound when it was checked: {bought:?}"
    );
    removal.await.unwrap().unwrap();
    assert!(!wallet.core().is_current_generation().await);
}

async fn holds_removal_and_refuses_a_clear_until_it_returns(payment: PoolPayment) {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    let (store, keys) = match payment {
        PoolPayment::PrivateContactRequest => (Some(coordinator.store().write().await), None),
        PoolPayment::TokenPurchase => (None, Some(wallet.shielded_keys.write().await)),
    };
    let running = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { pay_from_pool(payment, &wallet).await })
    };
    admitted(&coordinator, payment).await;
    assert!(
        removal_waits(&wallet).await,
        "{payment:?}: a removal waits for the payment in flight"
    );
    let refused = tokio::time::timeout(
        REACHED,
        coordinator.clear(&WipeCountingPersistence::default()),
    )
    .await
    .expect("a Clear does not wait for the payment");
    assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedOperationInProgress),
        "{payment:?}: {refused:?}"
    );
    assert!(!running.is_finished(), "{payment:?}: held after admission");
    assert!(
        wallet.shielded_config_lock.try_lock().is_ok(),
        "{payment:?}: the configuration lock is free while the payment runs"
    );

    drop((store, keys));
    let returned = tokio::time::timeout(REACHED, running)
        .await
        .expect("the refused Clear does not hold the payment up")
        .unwrap();
    assert!(
        !matches!(
            returned,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "{payment:?}: the wallet was current and bound when it was checked, and the \
         refused Clear changed nothing: {returned:?}"
    );
    assert!(
        !coordinator.has_admitted_operation(),
        "{payment:?}: the admission is released with the payment"
    );
    assert!(
        !removal_waits(&wallet).await,
        "{payment:?}: the removal goes on once the payment returned"
    );
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("a Clear goes through once the payment has returned");
}

#[tokio::test]
async fn should_hold_removal_and_refuse_a_clear_until_a_private_contact_request_payment_returns() {
    holds_removal_and_refuses_a_clear_until_it_returns(PoolPayment::PrivateContactRequest).await;
}

#[tokio::test]
async fn should_hold_removal_and_refuse_a_clear_until_a_token_purchase_from_the_pool_returns() {
    holds_removal_and_refuses_a_clear_until_it_returns(PoolPayment::TokenPurchase).await;
}

#[tokio::test]
async fn should_refuse_a_clear_while_a_private_contact_request_payment_holds_a_reserved_note() {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let id = SubwalletId::new(wallet.wallet_id(), 0);
    let note = fixtures::note([1; 32], [0x5E; 32], 1_000_000_000_000, vec![]);
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();

    let mut held = coordinator.store().write().await;
    let mut payment = Box::pin(pay(&wallet));
    assert!(futures::poll!(&mut payment).is_pending());
    let mut steps = 0;
    while !held.get_unspent_notes(id).unwrap().is_empty() {
        steps += 1;
        assert!(steps <= 16);
        let mut next = Box::pin(coordinator.store().write());
        assert!(futures::poll!(&mut next).is_pending());
        drop(held);
        if let std::task::Poll::Ready(paid) = futures::poll!(&mut payment) {
            panic!("the payment returned before its note was seen reserved: {paid:?}");
        }
        held = tokio::time::timeout(REACHED, next).await.unwrap();
    }

    assert!(coordinator.has_admitted_operation());
    let refused = tokio::time::timeout(
        REACHED,
        coordinator.clear(&WipeCountingPersistence::default()),
    )
    .await
    .unwrap();
    assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedOperationInProgress)
    );
    assert!(removal_waits(&wallet).await);
    assert!(held.get_unspent_notes(id).unwrap().is_empty());

    drop(held);
    let paid = tokio::time::timeout(REACHED, payment).await.unwrap();
    assert!(paid.is_err(), "the mock serves no network read: {paid:?}");
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .get_unspent_notes(id)
            .unwrap()
            .iter()
            .map(|note| note.nullifier)
            .collect::<Vec<_>>(),
        vec![note.nullifier]
    );
    assert!(!coordinator.has_admitted_operation());
    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
}

async fn is_refused_after_a_clear_until_the_wallet_is_bound_again(payment: PoolPayment) {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .unwrap();
    assert!(wallet.is_shielded_bound().await);
    let refused = pay_from_pool(payment, &wallet).await;
    assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedNotBound),
        "{payment:?}: {refused:?}"
    );
    assert!(
        !coordinator.has_admitted_operation(),
        "{payment:?}: a refused payment holds no admission"
    );

    wallet.bind_shielded(&SEED, &[0]).await.unwrap();
    let admitted = pay_from_pool(payment, &wallet).await;
    assert!(
        !matches!(
            admitted,
            Err(PlatformWalletError::ShieldedNotBound
                | PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "{payment:?}: a wallet bound again is admitted: {admitted:?}"
    );
}

#[tokio::test]
async fn should_refuse_a_private_contact_request_payment_after_a_clear_until_bound_again() {
    is_refused_after_a_clear_until_the_wallet_is_bound_again(PoolPayment::PrivateContactRequest)
        .await;
}

#[tokio::test]
async fn should_refuse_a_token_purchase_from_the_pool_after_a_clear_until_bound_again() {
    is_refused_after_a_clear_until_the_wallet_is_bound_again(PoolPayment::TokenPurchase).await;
}

/// A payment from the pool does not wait for a bind of its wallet, nor
/// for what that bind waits for. An asset-lock funding holds
/// `shield_guard` across a ChainLock wait with no deadline, and a bind
/// that arrives then waits for the guard with only the gate in hand: it
/// takes the guard before its admission and the configuration lock. A
/// payment from notes the wallet already has returns all the same, with
/// the guard still held: it takes neither the configuration lock nor the
/// guard.
///
/// A removal polled then queues on the gate behind the waiting bind, and
/// both return once the funding's guard is released: the payment took the
/// gate once and gave it back.
async fn does_not_wait_for_a_bind_queued_behind_a_funding(payment: PoolPayment) {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    // As an asset-lock funding waiting for its ChainLock.
    let funding = wallet.shield_guard.lock().await;
    let bind = {
        let wallet = Arc::clone(&wallet);
        tokio::spawn(async move { wallet.bind_shielded(&SEED, &[0]).await })
    };
    // The bind has the gate, and waits for the guard.
    let deadline = tokio::time::Instant::now() + REACHED;
    while !removal_waits(&wallet).await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{payment:?}: the bind never took the lifecycle gate"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        !coordinator.has_admitted_operation(),
        "{payment:?}: a bind queued behind a funding holds no admission, so it refuses \
         no Clear"
    );

    let returned = tokio::time::timeout(REACHED, pay_from_pool(payment, &wallet))
        .await
        .expect("the payment does not wait for the bind, nor for the funding it waits for");
    assert!(
        !matches!(
            returned,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "{payment:?}: the wallet was current and bound: {returned:?}"
    );
    assert!(!bind.is_finished(), "{payment:?}: the bind still waits");

    // Polled to its wait: on the gate, which the bind holds.
    let mut removal = Box::pin(manager.remove_wallet(&wallet_id));
    assert!(
        futures::poll!(&mut removal).is_pending(),
        "{payment:?}: the removal waits for the bind"
    );
    drop(funding);
    tokio::time::timeout(REACHED, bind)
        .await
        .expect("the bind returns")
        .expect("bind task")
        .expect("the wallet was current when the bind was admitted");
    tokio::time::timeout(REACHED, removal)
        .await
        .expect("the removal returns")
        .expect("the removal completes");
    assert!(
        !coordinator.registered_wallets().await.contains(&wallet_id),
        "{payment:?}: the removal unregistered the wallet"
    );
    assert!(!coordinator.has_admitted_operation());
}

#[tokio::test]
async fn should_not_hold_a_private_contact_request_payment_behind_a_bind_queued_on_a_funding() {
    does_not_wait_for_a_bind_queued_behind_a_funding(PoolPayment::PrivateContactRequest).await;
}

#[tokio::test]
async fn should_not_hold_a_token_purchase_from_the_pool_behind_a_bind_queued_on_a_funding() {
    does_not_wait_for_a_bind_queued_behind_a_funding(PoolPayment::TokenPurchase).await;
}

/// The key exchange send never reaches its crypto: each refusal comes
/// before anything is sealed or signed.
struct UnreachableKeyExchangeCrypto;

#[async_trait::async_trait]
impl crate::KeyExchangeCryptoProvider for UnreachableKeyExchangeCrypto {
    async fn key_exchange_row(
        &self,
        _identity_index: u32,
        _identity_id: &Identifier,
    ) -> Result<u8, PlatformWalletError> {
        panic!("nothing is routed")
    }

    async fn open_key_exchange_recovery(
        &self,
        _identity_index: u32,
        _entry: &[u8],
    ) -> Result<Option<zeroize::Zeroizing<[u8; 32]>>, PlatformWalletError> {
        panic!("nothing is opened")
    }

    async fn key_exchange_decapsulate(
        &self,
        _identity_index: u32,
        _key: &IdentityPublicKey,
        _kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<crate::KeyExchangeDecapsulation, PlatformWalletError> {
        panic!("nothing is decapsulated")
    }

    async fn key_exchange_wrapping_key(
        &self,
    ) -> Result<crate::KeyExchangeWrappingKey, PlatformWalletError> {
        panic!("nothing is wrapped")
    }

    async fn store_key_exchange_wrapping_key(
        &self,
        _key: &[u8; 32],
    ) -> Result<(), PlatformWalletError> {
        panic!("nothing is wrapped")
    }
}

/// The seed binding check's half, which none of these sends reaches either.
#[async_trait::async_trait]
impl ContactCryptoProvider for UnreachableKeyExchangeCrypto {
    async fn receiving_xpub(
        &self,
        _path: &DerivationPath,
    ) -> Result<ExtendedPubKey, PlatformWalletError> {
        panic!("no key is derived")
    }

    async fn ecdh_shared_secret(
        &self,
        _path: &DerivationPath,
        _peer: &secp256k1::PublicKey,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        panic!("no key is derived")
    }

    async fn export_auto_accept_private_key(
        &self,
        _path: &DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        panic!("no key is derived")
    }

    async fn account_reference(
        &self,
        _path: &DerivationPath,
        _compact_xpub: &[u8],
        _account_index: u32,
        _version: u32,
    ) -> Result<u32, PlatformWalletError> {
        panic!("no key is derived")
    }

    async fn unmask_account_reference(
        &self,
        _path: &DerivationPath,
        _compact_xpub: &[u8],
        _account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        panic!("no key is derived")
    }

    async fn contact_info_seal(
        &self,
        _root_path: &DerivationPath,
        _derivation_index: u32,
        _contact_id: &[u8; 32],
        _private_data_plaintext: &[u8],
        _private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        panic!("no key is derived")
    }

    async fn contact_info_open(
        &self,
        _root_path: &DerivationPath,
        _derivation_index: u32,
        _enc_to_user_id: &[u8; 32],
        _private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        panic!("no key is derived")
    }
}

#[async_trait::async_trait]
impl crate::KeyExchangeWriterCryptoProvider for UnreachableKeyExchangeCrypto {
    async fn seal_key_exchange_recovery(
        &self,
        _identity_index: u32,
        _kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
        _shared_secret: &[u8; platform_encryption::KEY_EXCHANGE_SHARED_SECRET_LEN],
    ) -> Result<[u8; platform_encryption::KEY_EXCHANGE_RECOVERY_LEN], PlatformWalletError> {
        panic!("nothing is sealed")
    }

    async fn sign_key_exchange(
        &self,
        _identity_index: u32,
        _key: &IdentityPublicKey,
        _message: &[u8; 32],
    ) -> Result<crate::KeyExchangeSignature, PlatformWalletError> {
        panic!("nothing is signed")
    }
}

/// Write a key exchange from `wallet`'s `account`, from `initiator`.
async fn send_key_exchange_as(
    wallet: &PlatformWallet,
    account: u32,
    initiator: [u8; 32],
) -> Result<crate::KeyExchangeSendOutcome, PlatformWalletError> {
    wallet
        .send_key_exchange(
            &SEED,
            account,
            &Identifier::from(initiator),
            &Identifier::from([0xB2; 32]),
            &UnreachableKeyExchangeCrypto,
            UnreachableProver,
        )
        .await
}

/// Write a key exchange from `wallet`'s `account`, from an identity the
/// wallet does not hold.
async fn send_key_exchange_from(
    wallet: &PlatformWallet,
    account: u32,
) -> Result<crate::KeyExchangeSendOutcome, PlatformWalletError> {
    send_key_exchange_as(wallet, account, [0xA2; 32]).await
}

/// Write a key exchange from `wallet`'s account 0, from an identity the
/// wallet does not hold.
async fn send_key_exchange(
    wallet: &PlatformWallet,
) -> Result<crate::KeyExchangeSendOutcome, PlatformWalletError> {
    send_key_exchange_from(wallet, 0).await
}

/// A balance that is not known is never taken for zero. An account the wallet has no viewing
/// keys for is refused as not found. An account with no notes that no scan has read is not
/// refused as one without funds: this send stops before that, at a writer the wallet does not
/// hold (`key_exchange_send_tests` covers what such an account is told). Nothing was sent.
#[tokio::test]
async fn should_not_take_an_unknown_balance_for_an_unfunded_account() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    let refused = send_key_exchange_from(&wallet, 7)
        .await
        .expect_err("no viewing keys for account 7");
    assert!(
        matches!(refused, PlatformWalletError::AccountNotFound(_)),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);

    let refused = send_key_exchange(&wallet)
        .await
        .expect_err("the wallet does not hold the writer");
    assert!(
        matches!(refused, PlatformWalletError::IdentityNotFound(_)),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!coordinator.has_admitted_operation());
}

/// A funded note in account 0 of `wallet`.
async fn fund_account_0(wallet: &PlatformWallet, coordinator: &Arc<NetworkShieldedCoordinator>) {
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5F; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000,
        note_data: vec![],
    };
    coordinator
        .store()
        .write()
        .await
        .save_note(SubwalletId::new(wallet.wallet_id(), 0), &note)
        .expect("a funded note");
}

/// With notes to pay, a send from an identity the wallet does not hold, or
/// from an identity to itself, is refused before the signer is asked for
/// anything (it panics if it is) and before anything is read from the network.
/// Nothing was sent.
#[tokio::test]
async fn should_refuse_a_funded_key_exchange_the_wallet_cannot_write_before_any_key_is_read() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    fund_account_0(&wallet, &coordinator).await;

    let refused = send_key_exchange(&wallet)
        .await
        .expect_err("the wallet does not hold the writer");
    assert!(
        matches!(refused, PlatformWalletError::IdentityNotFound(id) if id == Identifier::from([0xA2; 32])),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);

    let refused = send_key_exchange_as(&wallet, 0, [0xB2; 32])
        .await
        .expect_err("an exchange is between two identities");
    assert!(
        matches!(refused, PlatformWalletError::KeyExchangeSameIdentity),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());
    assert!(!coordinator.has_admitted_operation());
}

/// A wallet not bound to its manager's coordinator is refused as not bound.
#[tokio::test]
async fn should_refuse_a_key_exchange_from_a_wallet_not_bound() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (manager, unbound) = manager_with_wallet().await;
    configure(&manager, dir.path()).await;
    let refused = send_key_exchange(&unbound).await.expect_err("not bound");
    assert!(
        matches!(refused, PlatformWalletError::ShieldedNotBound),
        "{refused:?}"
    );
}

/// A Clear whose host wipe failed refuses a key exchange as incomplete, not
/// as a wallet to bind again; once the Clear is retried, the wallet must be
/// bound again, and then the send goes on to its own checks.
#[tokio::test]
async fn should_refuse_a_key_exchange_as_an_incomplete_clear_until_the_wipe_is_retried() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let failing_host = crate::test_support::RecordingPersister::new()
        .attesting(PersistenceCapabilities::SHIELDED_STATE_WIPE);
    failing_host.refuse_wipes(Some(PersistenceErrorKind::Fatal));
    coordinator
        .clear(&failing_host)
        .await
        .expect_err("the host wipe fails");

    let refused = send_key_exchange(&wallet)
        .await
        .expect_err("the Clear is incomplete");
    assert!(
        matches!(refused, PlatformWalletError::ShieldedClearIncomplete),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);

    coordinator
        .clear(&WipeCountingPersistence::default())
        .await
        .expect("the retried Clear completes");
    let refused = send_key_exchange(&wallet).await.expect_err("not bound");
    assert!(
        matches!(refused, PlatformWalletError::ShieldedNotBound),
        "{refused:?}"
    );

    wallet
        .bind_shielded(&SEED, &[0])
        .await
        .expect("bound again");
    let refused = send_key_exchange(&wallet)
        .await
        .expect_err("the wallet does not hold the writer");
    assert!(
        matches!(refused, PlatformWalletError::IdentityNotFound(_)),
        "{refused:?}"
    );
    assert!(!coordinator.has_admitted_operation());
}

/// A handle to a removed wallet writes no key exchange.
#[tokio::test]
async fn should_refuse_a_key_exchange_from_a_wallet_no_longer_current() {
    let (manager, removed) = manager_with_wallet().await;
    manager
        .remove_wallet(&removed.wallet_id())
        .await
        .expect("removed");

    let refused = send_key_exchange(&removed)
        .await
        .expect_err("the wallet is gone");
    assert!(
        matches!(refused, PlatformWalletError::WalletRemovedBeforeSend(_)),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
}
