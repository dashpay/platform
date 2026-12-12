use super::*;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{FileBackedShieldedStore, ShieldedNote, ShieldedStore, SubwalletId};
use crate::PlatformWalletManager;
use grovedb_commitment_tree::ProvingKey;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use std::time::Duration;

const SEED: [u8; 64] = [0x42; 64];

/// How long a spawned payment gets to reach the point a test holds it at.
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

fn coordinator_at(dir: &std::path::Path) -> Arc<NetworkShieldedCoordinator> {
    coordinator_on(dir, dashcore::Network::Testnet)
}

fn coordinator_on(
    dir: &std::path::Path,
    network: dashcore::Network,
) -> Arc<NetworkShieldedCoordinator> {
    let db_path = dir.join("tree.sqlite");
    let store = FileBackedShieldedStore::open_path(&db_path, 100).unwrap();
    Arc::new(NetworkShieldedCoordinator::new(
        Arc::new(dash_sdk::Sdk::new_mock()),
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
        Arc::new(dash_sdk::Sdk::new_mock()),
        Arc::new(NoPlatformPersistence),
        Arc::new(NoopEventHandler),
    ));
    let wallet = add_wallet(&manager).await;
    (manager, wallet)
}

async fn add_wallet(manager: &PlatformWalletManager<NoPlatformPersistence>) -> Arc<PlatformWallet> {
    manager
        .create_wallet_from_seed_bytes(
            dashcore::Network::Testnet,
            &SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap()
}

/// A manager whose persister a bind accepts, with its shielded store
/// configured under `dir`, one of its wallets with shielded account 0 bound
/// on the manager's coordinator, and that coordinator: a payment from the
/// pool is admitted only for a bound wallet, and a removal of the wallet
/// unregisters it from the coordinator the payment runs on.
async fn manager_with_bound_wallet(
    dir: &std::path::Path,
) -> (
    Arc<PlatformWalletManager<CapturingPersistence>>,
    Arc<PlatformWallet>,
    Arc<NetworkShieldedCoordinator>,
) {
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(dashcore::Network::Testnet)
        .build()
        .unwrap();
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
    let wallet = manager
        .create_wallet_from_seed_bytes(
            dashcore::Network::Testnet,
            &SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .unwrap();
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    (manager, wallet, coordinator)
}

/// The payments from the shielded pool this module holds: the two the
/// wallet makes without a DashPay send around them.
#[derive(Clone, Copy, Debug)]
enum PoolPayment {
    PrivateContactRequest,
    TokenPurchase,
}

async fn pay_from_pool(
    payment: PoolPayment,
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> Result<(), PlatformWalletError> {
    match payment {
        PoolPayment::PrivateContactRequest => pay(wallet, coordinator).await.map(|_| ()),
        PoolPayment::TokenPurchase => buy_token(wallet, coordinator).await.map(|_| ()),
    }
}

/// Wait until an operation holds `coordinator`'s admission: the spawned
/// payment has passed its liveness check and been admitted.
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

/// `true` while a removal of `wallet` would wait: its generation's
/// teardown side cannot be taken.
async fn removal_waits(wallet: &PlatformWallet) -> bool {
    tokio::time::timeout(
        Duration::from_millis(100),
        wallet.generation().teardown_guard(),
    )
    .await
    .is_err()
}

/// Pay for a private contact request from `wallet`'s account 0.
async fn pay(
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> Result<ResponseMetadata, PlatformWalletError> {
    let keyset = OrchardKeySet::from_seed(&SEED, dashcore::Network::Testnet, 0).unwrap();
    wallet
        .pay_private_contact_request(
            coordinator,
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
    let coordinator = coordinator_at(dir.path());
    let (manager, removed) = manager_with_wallet().await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let refused = pay(&removed, &coordinator).await;
    std::assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id));

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    let refused = pay(&removed, &coordinator).await;
    std::assert_matches!(
        refused,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    // The re-created wallet is current, and not bound yet.
    let current = pay(&recreated, &coordinator).await;
    std::assert_matches!(
        current,
        Err(PlatformWalletError::ShieldedNotBound),
        "the current wallet's payment passes the liveness check: {current:?}"
    );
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
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { pay(&wallet, &coordinator).await })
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
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.core().sdk.network);

    let store = coordinator.store().write().await;
    let restore = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { wallet.restore_private_contact_payments(&coordinator).await })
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
            .shielded()
            .restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queued
    };

    let store = coordinator.store().write().await;
    let task = wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .unwrap();
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .is_none());
    task.abort();
    assert!(task.await.is_err_and(|error| error.is_cancelled()));
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator)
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
    wallet.persister().private_payments_restored();

    // As a held request's repeat broadcast, mid-dispatch.
    let dispatching = wallet.persister().held_request_dispatch().await;
    let store = coordinator.store().write().await;
    let mut busy = Box::pin(wallet.restore_private_payments_or_defer(&coordinator));
    assert!(tokio::time::timeout(Duration::from_millis(100), &mut busy)
        .await
        .is_err());
    drop(store);

    wallet
        .restore_private_contact_payments(&coordinator)
        .await
        .unwrap();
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
            .shielded()
            .restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queued
    };

    let store = coordinator.store().write().await;
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .is_some());
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator)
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
        .restore_private_payments_or_defer(&coordinator)
        .await
        .is_none());
    assert!(!wallet.private_payments_held().await);
    assert_eq!(queued(), 1);
    drop(store);
}

/// Buy a token from `wallet`'s account 0 shielded notes.
async fn buy_token(
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> Result<ShieldedTokenPurchaseOutcome, PlatformWalletError> {
    wallet
        .shielded_token_purchase_from_pool(
            coordinator,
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
    let coordinator = coordinator_at(dir.path());
    let (manager, removed) = manager_with_wallet().await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.unwrap();
    let refused = buy_token(&removed, &coordinator).await;
    std::assert_matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id));

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    let refused = buy_token(&removed, &coordinator).await;
    std::assert_matches!(
        refused,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    );
    // The re-created wallet is current, and not bound yet.
    let current = buy_token(&recreated, &coordinator).await;
    std::assert_matches!(
        current,
        Err(PlatformWalletError::ShieldedNotBound),
        "the current wallet's purchase passes the liveness check: {current:?}"
    );
    assert!(!coordinator.has_admitted_operation());
}

#[tokio::test]
async fn should_hold_a_wallets_removal_until_its_shielded_token_purchase_returns() {
    let dir = tempfile::tempdir().unwrap();
    let (manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    let keys = wallet.shielded().keys.write().await;
    let purchase = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { buy_token(&wallet, &coordinator).await })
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

/// A payment from the pool that was admitted holds the wallet
/// generation's lifecycle gate and the coordinator's operation admission
/// until it returns, as a credit pool spend does: a removal of the wallet
/// waits for it, and a Clear issued meanwhile is refused at once and
/// changes nothing. Each payment is held here at the first lock it takes
/// after its admission: the shielded store, whose journal a private
/// contact request payment reads, and the key slot a token purchase
/// derives its spend key from.
async fn holds_removal_and_refuses_a_clear_until_it_returns(payment: PoolPayment) {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    let (store, keys) = match payment {
        PoolPayment::PrivateContactRequest => (Some(coordinator.store().write().await), None),
        PoolPayment::TokenPurchase => (None, Some(wallet.shielded().keys.write().await)),
    };
    let running = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { pay_from_pool(payment, &wallet, &coordinator).await })
    };
    admitted(&coordinator, payment).await;
    assert!(
        removal_waits(&wallet).await,
        "{payment:?}: a removal waits for the payment in flight"
    );
    // The Clear's own refusal, not only the condition it reads: it
    // returns at once, with the store this test holds untouched.
    let refused = tokio::time::timeout(REACHED, coordinator.clear())
        .await
        .expect("a Clear does not wait for the payment");
    std::assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedOperationInProgress),
        "{payment:?}: {refused:?}"
    );
    assert!(!running.is_finished(), "{payment:?}: held after admission");
    // The configuration lock is not taken: a bind of this wallet does
    // not wait for the proof and the result of the payment.
    assert!(
        wallet.shielded().config.try_lock().is_ok(),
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
        .clear()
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
    let note = ShieldedNote {
        position: 0,
        cmx: [1; 32],
        nullifier: [0x5E; 32],
        block_height: 1,
        is_spent: false,
        value: 1_000_000_000_000,
        note_data: vec![],
    };
    coordinator
        .store()
        .write()
        .await
        .save_note(id, &note)
        .unwrap();

    let mut held = coordinator.store().write().await;
    let mut payment = Box::pin(pay(&wallet, &coordinator));
    assert!(futures::poll!(&mut payment).is_pending());
    let mut steps = 0;
    while !held.get_unspent_notes(id).unwrap().is_empty() {
        steps += 1;
        assert!(steps <= 16);
        // Queued behind the payment, so the store comes back to this
        // task right after the payment's next step.
        let mut next = Box::pin(coordinator.store().write());
        assert!(futures::poll!(&mut next).is_pending());
        drop(held);
        if let std::task::Poll::Ready(paid) = futures::poll!(&mut payment) {
            panic!("the payment returned before its note was seen reserved: {paid:?}");
        }
        held = tokio::time::timeout(REACHED, next)
            .await
            .expect("the store passes on after the payment's step");
    }

    assert!(coordinator.has_admitted_operation());
    let refused = tokio::time::timeout(REACHED, coordinator.clear())
        .await
        .expect("a Clear does not wait for the payment");
    std::assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedOperationInProgress)
    );
    assert!(removal_waits(&wallet).await);
    assert!(held.get_unspent_notes(id).expect("notes").is_empty());

    drop(held);
    let paid = tokio::time::timeout(REACHED, payment).await.unwrap();
    assert!(paid.is_err(), "the mock serves no network read: {paid:?}");
    assert_eq!(
        coordinator
            .store()
            .read()
            .await
            .get_unspent_notes(id)
            .expect("notes")
            .iter()
            .map(|note| note.nullifier)
            .collect::<Vec<_>>(),
        vec![note.nullifier]
    );
    assert!(!coordinator.has_admitted_operation());
    coordinator
        .clear()
        .await
        .expect("a Clear goes through once the payment has returned");
}

/// A Clear drops the wallet's registration but not the keys its handle
/// holds. A payment from the pool admitted after a Clear is refused
/// before it reads the journal, a key or a note, until the wallet is
/// bound again: the store it would pay from and record in was reset.
async fn is_refused_after_a_clear_until_the_wallet_is_bound_again(payment: PoolPayment) {
    let dir = tempfile::tempdir().unwrap();
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    coordinator.clear().await.unwrap();
    assert!(wallet.is_shielded_bound().await);
    let refused = pay_from_pool(payment, &wallet, &coordinator).await;
    std::assert_matches!(
        refused,
        Err(PlatformWalletError::ShieldedNotBound),
        "{payment:?}: {refused:?}"
    );
    assert!(
        !coordinator.has_admitted_operation(),
        "{payment:?}: a refused payment holds no admission"
    );

    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .unwrap();
    let admitted = pay_from_pool(payment, &wallet, &coordinator).await;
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
/// that arrives then waits for the guard with the gate, the admission and
/// the configuration lock in hand. A payment from notes the wallet
/// already has returns all the same, with the guard still held: it takes
/// neither the configuration lock nor the guard.
///
/// A removal polled then queues on the gate behind the waiting bind, and
/// both return once the funding's guard is released: the payment took the
/// gate once and gave it back.
async fn does_not_wait_for_a_bind_queued_behind_a_funding(payment: PoolPayment) {
    let dir = tempfile::tempdir().unwrap();
    let (manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    // As an asset-lock funding waiting for its ChainLock.
    let funding = wallet.shielded().funding.lock().await;
    let bind = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { wallet.bind_shielded(&SEED, &[0], &coordinator).await })
    };
    // The bind has the configuration lock, and waits for the guard.
    let deadline = tokio::time::Instant::now() + REACHED;
    while wallet.shielded().config.try_lock().is_ok() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{payment:?}: the bind never took the configuration lock"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let returned = tokio::time::timeout(REACHED, pay_from_pool(payment, &wallet, &coordinator))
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
    assert!(
        wallet.shielded().config.try_lock().is_err(),
        "{payment:?}: and still holds the configuration lock"
    );

    // Polled to its wait: on the gate, which the bind holds.
    let mut removal = Box::pin(manager.remove_wallet(&wallet_id));
    assert!(
        futures::poll!(&mut removal).is_pending(),
        "{payment:?}: the removal waits for the bind"
    );
    drop(funding);
    tokio::time::timeout(REACHED, bind)
        .await
        .unwrap()
        .unwrap()
        .expect("the wallet was current when the bind was admitted");
    tokio::time::timeout(REACHED, removal)
        .await
        .unwrap()
        .unwrap();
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
