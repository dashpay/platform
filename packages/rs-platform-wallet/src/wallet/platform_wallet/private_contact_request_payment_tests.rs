use super::*;
use crate::events::{EventHandler, PlatformEventHandler};
use crate::wallet::persister::NoPlatformPersistence;
use crate::wallet::shielded::viewing_key_bind_tests::CapturingPersistence;
use crate::wallet::shielded::{FileBackedShieldedStore, ShieldedNote, ShieldedStore, SubwalletId};
use crate::PlatformWalletManager;
use crate::{ContactInfoOpened, ContactInfoSealed};
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use grovedb_commitment_tree::ProvingKey;
use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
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
    let store = FileBackedShieldedStore::open_path(&db_path, 100).expect("open file store");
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
        .expect("wallet")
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
        .expect("mock sdk");
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(CapturingPersistence::default()),
        Arc::new(NoopEventHandler),
    ));
    manager
        .configure_shielded(dir.join("tree.sqlite"))
        .await
        .expect("configured");
    let coordinator = manager.shielded_coordinator().await.expect("coordinator");
    let wallet = manager
        .create_wallet_from_seed_bytes(
            dashcore::Network::Testnet,
            &SEED,
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("wallet");
    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .expect("bound");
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
        wallet.generation.teardown_guard(),
    )
    .await
    .is_err()
}

/// Pay for a private contact request from `wallet`'s account 0.
async fn pay(
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> Result<ResponseMetadata, PlatformWalletError> {
    let keyset = OrchardKeySet::from_seed(&SEED, dashcore::Network::Testnet, 0).expect("keyset");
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

/// A handle to a wallet removed, or re-created under the same id, since
/// it was taken pays nothing for a private contact request: it is
/// refused at the liveness check, before the spend.
#[tokio::test]
async fn should_refuse_a_private_payment_from_a_wallet_no_longer_current() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let coordinator = coordinator_at(dir.path());
    let (manager, removed) = manager_with_wallet().await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.expect("removed");
    let refused = pay(&removed, &coordinator).await;
    assert!(
        matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id)),
        "{refused:?}"
    );

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    let refused = pay(&removed, &coordinator).await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "{refused:?}"
    );
    // The re-created wallet is current, and not bound yet.
    let current = pay(&recreated, &coordinator).await;
    assert!(
        matches!(current, Err(PlatformWalletError::ShieldedNotBound)),
        "the current wallet's payment passes the liveness check: {current:?}"
    );
    assert!(
        !coordinator.has_admitted_operation(),
        "a refused payment holds no admission"
    );
}

/// A removal waits for a private payment that entered its fenced section,
/// here held at the shielded store, and completes once it returns.
#[tokio::test]
async fn should_hold_a_wallets_removal_until_its_private_payment_returns() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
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
    assert!(!payment.is_finished(), "the payment waits at the store");
    assert!(
        !removal.is_finished(),
        "the removal waits for the payment in flight"
    );
    assert!(wallet.core().is_current_generation().await);

    drop(store);
    let paid = payment.await.expect("payment task");
    assert!(
        !matches!(
            paid,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "the wallet was current and bound when it was checked: {paid:?}"
    );
    removal
        .await
        .expect("removal task")
        .expect("the removal completes");
    assert!(!wallet.core().is_current_generation().await);
}

/// A restoration waiting for a busy shielded store holds no lifecycle
/// gate: a removal is not held behind its store wait. The step that
/// reserves its pairs fences it to the wallet's generation instead.
#[tokio::test]
async fn should_not_hold_a_removal_behind_a_restoration_s_store_wait() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.sdk.network);

    let store = coordinator.store().write().await;
    let restore = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { wallet.restore_private_contact_payments(&coordinator).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!restore.is_finished(), "the restoration waits at the store");
    let teardown = tokio::time::timeout(
        Duration::from_millis(200),
        wallet.generation.teardown_guard(),
    )
    .await;
    assert!(
        teardown.is_ok(),
        "a removal takes the lifecycle gate while the restoration waits"
    );
    drop(teardown);
    drop(store);
    restore
        .await
        .expect("restore task")
        .expect("the restoration completes");
}

/// A deferred restoration whose task ends early, here aborted while it
/// waits for the store, still frees the queue: the next bind queues one.
#[tokio::test]
async fn should_free_the_deferred_restore_queue_when_its_task_is_dropped() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.sdk.network);
    let queued = || {
        wallet
            .private_payment_restores
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .queued
    };

    let store = coordinator.store().write().await;
    let task = wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .expect("queued");
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .is_none());
    task.abort();
    assert!(task.await.is_err_and(|error| error.is_cancelled()));
    assert!(
        wallet
            .restore_private_payments_or_defer(&coordinator)
            .await
            .is_some(),
        "the aborted task freed the queue"
    );
    assert_eq!(queued(), 2);
    drop(store);
}

/// A restoration that found the store busy, and waits its turn to raise
/// the wallet's hold behind a held request's repeat broadcast, does not
/// raise it once another restoration from the store has succeeded
/// meanwhile: the newer answer stands, and the wallet is not left held.
#[tokio::test]
async fn should_not_raise_the_hold_over_a_restoration_that_succeeded_meanwhile() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.sdk.network);
    wallet.persister.private_payments_restored();

    // As a held request's repeat broadcast, mid-dispatch.
    let dispatching = wallet.persister.held_request_dispatch().await;
    let store = coordinator.store().write().await;
    let mut busy = Box::pin(wallet.restore_private_payments_or_defer(&coordinator));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut busy)
            .await
            .is_err(),
        "the raise waits for the dispatch in flight"
    );
    drop(store);

    wallet
        .restore_private_contact_payments(&coordinator)
        .await
        .expect("restored meanwhile");
    drop(dispatching);
    assert!(
        busy.await.is_none(),
        "restored from this store, so nothing is queued"
    );

    assert!(
        !wallet.persister.private_payments_unrestored(),
        "the restoration that succeeded meanwhile stands"
    );
    assert!(!wallet.private_payments_held().await);
}

/// A bind while the shielded store is busy defers the restoration of
/// the wallet's private payments to one task per store: a second bind
/// while it waits queues none. Once a restoration from that store
/// succeeded, a busy store neither holds the wallet's contact requests
/// again nor queues another.
#[tokio::test]
async fn should_coalesce_deferred_restorations_and_keep_a_restored_wallet_available() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet) = manager_with_wallet().await;
    let coordinator = coordinator_on(dir.path(), wallet.sdk.network);
    let queued = || {
        wallet
            .private_payment_restores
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
    assert_eq!(queued(), 1, "one deferred restoration per store");
    assert!(wallet.private_payments_held().await, "held until it runs");
    drop(store);
    for _ in 0..100 {
        if !wallet.private_payments_held().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!wallet.private_payments_held().await, "restored");

    let store = coordinator.store().write().await;
    assert!(wallet
        .restore_private_payments_or_defer(&coordinator)
        .await
        .is_none());
    assert!(
        !wallet.private_payments_held().await,
        "a busy store holds a restored wallet no more"
    );
    assert_eq!(queued(), 1, "and queues nothing");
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

/// A handle to a wallet removed, or re-created under the same id, since
/// it was taken buys nothing from the shielded pool: it is refused at the
/// liveness check, before anything is checked, reserved or sent.
#[tokio::test]
async fn should_refuse_a_shielded_token_purchase_from_a_wallet_no_longer_current() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let coordinator = coordinator_at(dir.path());
    let (manager, removed) = manager_with_wallet().await;
    let wallet_id = removed.wallet_id();
    manager.remove_wallet(&wallet_id).await.expect("removed");
    let refused = buy_token(&removed, &coordinator).await;
    assert!(
        matches!(&refused, Err(PlatformWalletError::WalletRemovedBeforeSend(id))
            if *id == hex::encode(wallet_id)),
        "{refused:?}"
    );

    let recreated = add_wallet(&manager).await;
    assert_eq!(recreated.wallet_id(), wallet_id);
    let refused = buy_token(&removed, &coordinator).await;
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_))
        ),
        "{refused:?}"
    );
    // The re-created wallet is current, and not bound yet.
    let current = buy_token(&recreated, &coordinator).await;
    assert!(
        matches!(current, Err(PlatformWalletError::ShieldedNotBound)),
        "the current wallet's purchase passes the liveness check: {current:?}"
    );
    assert!(
        !coordinator.has_admitted_operation(),
        "a refused purchase holds no admission"
    );
}

/// A removal waits for a shielded token purchase that entered its fenced
/// section, here held at the wallet's shielded keys, and completes once
/// it returns.
#[tokio::test]
async fn should_hold_a_wallets_removal_until_its_shielded_token_purchase_returns() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    let keys = wallet.shielded_keys.write().await;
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
    assert!(!purchase.is_finished(), "the purchase waits at the keys");
    assert!(
        !removal.is_finished(),
        "the removal waits for the purchase in flight"
    );
    assert!(wallet.core().is_current_generation().await);

    drop(keys);
    let bought = purchase.await.expect("purchase task");
    assert!(
        !matches!(
            bought,
            Err(PlatformWalletError::WalletRemovedBeforeSend(_)
                | PlatformWalletError::ShieldedNotBound)
        ),
        "the wallet was current and bound when it was checked: {bought:?}"
    );
    removal
        .await
        .expect("removal task")
        .expect("the removal completes");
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
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    let (store, keys) = match payment {
        PoolPayment::PrivateContactRequest => (Some(coordinator.store().write().await), None),
        PoolPayment::TokenPurchase => (None, Some(wallet.shielded_keys.write().await)),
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
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        ),
        "{payment:?}: {refused:?}"
    );
    assert!(!running.is_finished(), "{payment:?}: held after admission");
    // The configuration lock is not taken: a bind of this wallet does
    // not wait for the proof and the result of the payment.
    assert!(
        wallet.shielded_config_lock.try_lock().is_ok(),
        "{payment:?}: the configuration lock is free while the payment runs"
    );

    drop((store, keys));
    let returned = tokio::time::timeout(REACHED, running)
        .await
        .expect("the refused Clear does not hold the payment up")
        .expect("payment task");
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

/// The admission outlives the payment's first locks, through the interval
/// a Clear would damage: a private contact request payment that has
/// reserved a funded note still refuses a Clear and holds a removal, and
/// the note it reserved is still there for its rollback to release.
///
/// The payment is handed the shielded store one acquisition at a time,
/// this task taking it back in between, until the note is seen reserved.
/// The mock then refuses the payment's network read, so it waits for the
/// store again to roll its reservation back.
#[tokio::test]
async fn should_refuse_a_clear_while_a_private_contact_request_payment_holds_a_reserved_note() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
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
        .expect("a funded note");

    let mut held = coordinator.store().write().await;
    let mut payment = Box::pin(pay(&wallet, &coordinator));
    assert!(
        futures::poll!(&mut payment).is_pending(),
        "admitted, and waiting for the store"
    );
    let mut steps = 0;
    while !held.get_unspent_notes(id).expect("notes").is_empty() {
        steps += 1;
        assert!(steps <= 16, "the payment never reserved its note");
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

    assert!(
        coordinator.has_admitted_operation(),
        "still admitted with its note reserved"
    );
    let refused = tokio::time::timeout(REACHED, coordinator.clear())
        .await
        .expect("a Clear does not wait for the payment");
    assert!(
        matches!(
            refused,
            Err(PlatformWalletError::ShieldedOperationInProgress)
        ),
        "{refused:?}"
    );
    assert!(
        removal_waits(&wallet).await,
        "a removal waits for the payment in flight"
    );
    assert!(
        held.get_unspent_notes(id).expect("notes").is_empty(),
        "the refused Clear left the reservation alone"
    );

    drop(held);
    let paid = tokio::time::timeout(REACHED, payment)
        .await
        .expect("the payment returns");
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
        vec![note.nullifier],
        "the payment released the note it reserved, in the store it reserved it in"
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
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    coordinator.clear().await.expect("cleared");
    assert!(
        wallet.is_shielded_bound().await,
        "the handle keeps its keys across a Clear"
    );
    let refused = pay_from_pool(payment, &wallet, &coordinator).await;
    assert!(
        matches!(refused, Err(PlatformWalletError::ShieldedNotBound)),
        "{payment:?}: {refused:?}"
    );
    assert!(
        !coordinator.has_admitted_operation(),
        "{payment:?}: a refused payment holds no admission"
    );

    wallet
        .bind_shielded(&SEED, &[0], &coordinator)
        .await
        .expect("bound again");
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
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;
    let wallet_id = wallet.wallet_id();

    // As an asset-lock funding waiting for its ChainLock.
    let funding = wallet.shield_guard.lock().await;
    let bind = {
        let wallet = Arc::clone(&wallet);
        let coordinator = Arc::clone(&coordinator);
        tokio::spawn(async move { wallet.bind_shielded(&SEED, &[0], &coordinator).await })
    };
    // The bind has the configuration lock, and waits for the guard.
    let deadline = tokio::time::Instant::now() + REACHED;
    while wallet.shielded_config_lock.try_lock().is_ok() {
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
        wallet.shielded_config_lock.try_lock().is_err(),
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
    coordinator: &Arc<NetworkShieldedCoordinator>,
    account: u32,
    initiator: [u8; 32],
) -> Result<crate::KeyExchangeSendOutcome, PlatformWalletError> {
    wallet
        .send_key_exchange(
            coordinator,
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
    coordinator: &Arc<NetworkShieldedCoordinator>,
    account: u32,
) -> Result<crate::KeyExchangeSendOutcome, PlatformWalletError> {
    send_key_exchange_as(wallet, coordinator, account, [0xA2; 32]).await
}

/// Write a key exchange from `wallet`'s account 0, from an identity the
/// wallet does not hold.
async fn send_key_exchange(
    wallet: &PlatformWallet,
    coordinator: &Arc<NetworkShieldedCoordinator>,
) -> Result<crate::KeyExchangeSendOutcome, PlatformWalletError> {
    send_key_exchange_from(wallet, coordinator, 0).await
}

/// An account with no notes is refused with its own error, before
/// anything is signed, and nothing was sent.
#[tokio::test]
async fn should_refuse_a_key_exchange_from_an_account_without_notes_before_signing() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(dir.path()).await;

    let refused = send_key_exchange(&wallet, &coordinator)
        .await
        .expect_err("no notes pay for it");
    assert!(
        matches!(
            refused,
            PlatformWalletError::KeyExchangeNoShieldedFunds { account: 0 }
        ),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
    assert!(!refused.is_retryable());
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

    let refused = send_key_exchange(&wallet, &coordinator)
        .await
        .expect_err("the wallet does not hold the writer");
    assert!(
        matches!(refused, PlatformWalletError::IdentityNotFound(id) if id == Identifier::from([0xA2; 32])),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);

    let refused = send_key_exchange_as(&wallet, &coordinator, 0, [0xB2; 32])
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

/// A balance that is not known is never taken for zero: a wallet not bound to the coordinator
/// is refused as not bound, and an account it has no viewing keys for as not found, neither as
/// an account without funds.
#[tokio::test]
async fn should_not_take_an_unknown_balance_for_an_unfunded_account() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let coordinator = coordinator_at(dir.path());
    let (_manager, unbound) = manager_with_wallet().await;
    let refused = send_key_exchange(&unbound, &coordinator)
        .await
        .expect_err("not bound");
    assert!(
        matches!(refused, PlatformWalletError::ShieldedNotBound),
        "{refused:?}"
    );

    let other_dir = tempfile::tempdir().expect("temporary shielded store");
    let (_manager, wallet, coordinator) = manager_with_bound_wallet(other_dir.path()).await;
    let refused = send_key_exchange_from(&wallet, &coordinator, 7)
        .await
        .expect_err("no viewing keys for account 7");
    assert!(
        matches!(refused, PlatformWalletError::AccountNotFound(_)),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
}

/// A handle to a removed wallet writes no key exchange.
#[tokio::test]
async fn should_refuse_a_key_exchange_from_a_wallet_no_longer_current() {
    let dir = tempfile::tempdir().expect("temporary shielded store");
    let coordinator = coordinator_at(dir.path());
    let (manager, removed) = manager_with_wallet().await;
    manager
        .remove_wallet(&removed.wallet_id())
        .await
        .expect("removed");

    let refused = send_key_exchange(&removed, &coordinator)
        .await
        .expect_err("the wallet is gone");
    assert!(
        matches!(refused, PlatformWalletError::WalletRemovedBeforeSend(_)),
        "{refused:?}"
    );
    assert_eq!(refused.payment_delivery(), crate::PaymentDelivery::NotSent);
}
