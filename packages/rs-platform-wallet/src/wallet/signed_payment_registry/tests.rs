use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::wallet::core::core_transaction_builder;
use async_trait::async_trait;
use dashcore::{Address as DashAddress, Network, Transaction, Txid};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::Signer;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use super::{RegisterWrongGeneration, ReservationToken, SignedPaymentError, SignedPaymentRegistry};
use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::test_support::{
    funded_wallet_manager, AlwaysMaybeSentBroadcaster, AlwaysRejectedBroadcaster, WalletSigner,
};
use crate::wallet::core::{CoreWallet, SignedCoreTransaction};
use crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS;
use crate::PlatformWalletError;

#[test]
fn should_class_each_token_refusal_by_what_it_proves_was_sent() {
    use crate::PaymentDelivery::{MaybeSent, NotSent};

    let token = ReservationToken(7);
    for (error, delivery) in [
        (SignedPaymentError::StaleToken(token), MaybeSent),
        (SignedPaymentError::WalletMismatch(token), NotSent),
        (SignedPaymentError::WalletRemoved(token), NotSent),
        (SignedPaymentError::StaleReservationToken(token), NotSent),
    ] {
        assert_eq!(error.payment_delivery(), delivery, "{error:?}");
        assert!(!error.is_retryable(), "{error:?}");
    }

    let unconfirmed = SignedPaymentError::Broadcast(
        PlatformWalletError::TransactionBroadcastUnconfirmed("timeout".into()),
    );
    assert_eq!(unconfirmed.payment_delivery(), MaybeSent);
    assert!(!unconfirmed.is_retryable());
}

fn preference(account_type: StandardAccountType) -> AccountTypePreference {
    match account_type {
        StandardAccountType::BIP44Account => AccountTypePreference::BIP44,
        StandardAccountType::BIP32Account => AccountTypePreference::BIP32,
    }
}

/// Broadcaster that records the exact bytes handed to it and succeeds,
/// so a test can assert the broadcast tx is byte-identical to the one the
/// caller registered.
struct RecordingBroadcaster {
    sent: Mutex<Vec<Vec<u8>>>,
}

impl RecordingBroadcaster {
    fn new() -> Self {
        Self {
            sent: Mutex::new(Vec::new()),
        }
    }

    fn last_sent(&self) -> Option<Vec<u8>> {
        self.sent.lock().unwrap().last().cloned()
    }
}

#[async_trait]
impl TransactionBroadcaster for RecordingBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.sent
            .lock()
            .unwrap()
            .push(dashcore::consensus::serialize(transaction));
        Ok(transaction.txid())
    }
}

/// Broadcaster that counts how many times it was asked to send.
struct CountingBroadcaster {
    count: AtomicUsize,
}

impl CountingBroadcaster {
    fn new() -> Self {
        Self {
            count: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl TransactionBroadcaster for CountingBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(transaction.txid())
    }
}

async fn funded_core_wallet<B: TransactionBroadcaster>(
    account_type: StandardAccountType,
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner, Vec<(DashAddress, u64)>) {
    let (wallet_manager, wallet_id, balance, signer) = funded_wallet_manager(account_type).await;
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, balance);
    let recipient = DashAddress::dummy(Network::Testnet, 42);
    (core, signer, vec![(recipient, 1_000_000u64)])
}

async fn funded_coinjoin_core_wallet<B: TransactionBroadcaster>(
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner, Vec<(DashAddress, u64)>) {
    let (wallet_manager, wallet_id, balance, signer) =
        crate::test_support::funded_coinjoin_wallet_manager().await;
    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, balance);
    let recipient = DashAddress::dummy(Network::Testnet, 42);
    (core, signer, vec![(recipient, 1_000_000u64)])
}

async fn build_signed_tx<B: TransactionBroadcaster, S: Signer>(
    core: &CoreWallet<B>,
    account_type: StandardAccountType,
    account_index: u32,
    outputs: &[(DashAddress, u64)],
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let account_index =
        ChildIndex::new(account_index).expect("test account index is a valid child index");
    let mut wm = core.wallet_manager.write().await;
    let (wallet, info) = wm.get_wallet_and_info_mut(&core.wallet_id()).unwrap();
    let current_height = info.core_wallet.last_processed_height();
    let (managed_account, account) = match account_type {
        StandardAccountType::BIP44Account => (
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&account_index)
                .unwrap(),
            wallet
                .accounts
                .standard_bip44_accounts
                .get(&account_index)
                .unwrap(),
        ),
        StandardAccountType::BIP32Account => (
            info.core_wallet
                .accounts
                .standard_bip32_accounts
                .get_mut(&account_index)
                .unwrap(),
            wallet
                .accounts
                .standard_bip32_accounts
                .get(&account_index)
                .unwrap(),
        ),
    };
    let mut builder = core_transaction_builder()
        .set_current_height(current_height)
        .set_selection_strategy(SelectionStrategy::LargestFirst)
        .add_funding(managed_account, account);
    for (addr, amount) in outputs {
        builder = builder.add_output(addr, *amount);
    }
    let (tx, fee, reservation_token) = builder
        .build_signed_reserved(signer, |addr| {
            managed_account.address_derivation_path(&addr)
        })
        .await
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
    Ok(SignedCoreTransaction::new_for_test(
        tx,
        fee,
        vec![preference(account_type)
            .account_type(account_index)
            .expect("standard preference resolves to one account")],
        current_height,
        reservation_token,
        core.generation().clone(),
    ))
}

#[tokio::test]
async fn build_then_broadcast_sends_registered_bytes() {
    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let expected_bytes = dashcore::consensus::serialize(signed.transaction());
    let expected_txid = signed.transaction().txid();

    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");
    assert_eq!(registry.outstanding(), 1);

    let txid = registry.broadcast(token, &core.clone()).await.unwrap();

    assert_eq!(txid, expected_txid);
    assert_eq!(broadcaster.last_sent().unwrap(), expected_bytes);
    assert_eq!(registry.outstanding(), 0);
}

#[tokio::test]
async fn build_then_release_frees_the_reservation() {
    for account_type in [
        StandardAccountType::BIP44Account,
        StandardAccountType::BIP32Account,
    ] {
        let broadcaster = Arc::new(RecordingBroadcaster::new());
        let (core, signer, outputs) = funded_core_wallet(account_type, broadcaster).await;
        let registry = SignedPaymentRegistry::new();

        let signed = build_signed_tx(&core, account_type, 0, &outputs, &signer)
            .await
            .unwrap();
        let token = registry
            .register(core.clone(), signed)
            .expect("test registers with the finalizing generation");

        let blocked = build_signed_tx(&core, account_type, 0, &outputs, &signer).await;
        std::assert_matches!(
            blocked,
            Err(PlatformWalletError::TransactionBuild(_)),
            "rebuild must fail while the reservation is held for {account_type:?}, got {blocked:?}"
        );

        registry.release(token).await;
        assert_eq!(registry.outstanding(), 0);

        let rebuilt = build_signed_tx(&core, account_type, 0, &outputs, &signer).await;
        assert!(
            rebuilt.is_ok(),
            "rebuild after release should succeed for {account_type:?}, got {rebuilt:?}"
        );
    }
}

#[tokio::test]
async fn coinjoin_funded_release_frees_the_reservation_immediately() {
    fn sweep_builder(recipient: &DashAddress) -> TransactionBuilder {
        core_transaction_builder()
            .set_selection_strategy(SelectionStrategy::All)
            .add_output(recipient, 1_000_000)
    }

    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) = funded_coinjoin_core_wallet(broadcaster).await;
    let recipient = outputs[0].0.clone();
    let registry = SignedPaymentRegistry::new();

    let finalized = core
        .finalize_transaction(
            sweep_builder(&recipient),
            &[AccountTypePreference::CoinJoin],
            0,
            &signer,
        )
        .await
        .expect("coinjoin finalize should succeed");

    let token = registry
        .register(core.clone(), finalized)
        .expect("test registers with the finalizing generation");

    let blocked = core
        .finalize_transaction(
            sweep_builder(&recipient),
            &[AccountTypePreference::CoinJoin],
            0,
            &signer,
        )
        .await;
    std::assert_matches!(
        blocked,
        Err(PlatformWalletError::CoreInsufficientFunds { .. }),
        "rebuild must fail while the CoinJoin reservation is held, got {blocked:?}"
    );

    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0);

    let rebuilt = core
        .finalize_transaction(
            sweep_builder(&recipient),
            &[AccountTypePreference::CoinJoin],
            0,
            &signer,
        )
        .await;
    assert!(
        rebuilt.is_ok(),
        "releasing a CoinJoin-funded token must free its reservation immediately, \
         got {rebuilt:?}"
    );
}

#[tokio::test]
async fn double_broadcast_is_a_stale_token_error() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    registry.broadcast(token, &core).await.unwrap();
    let second = registry.broadcast(token, &core).await;
    std::assert_matches!(second, Err(SignedPaymentError::StaleToken(t)) if t == token,
        "second broadcast must be StaleToken, got {second:?}");
    assert_eq!(broadcaster.count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn double_release_is_idempotent() {
    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    registry.release(token).await;
    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0);
}

#[tokio::test]
async fn broadcast_after_release_is_stale() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    registry.release(token).await;
    let sent = registry.broadcast(token, &core).await;
    std::assert_matches!(
        sent,
        Err(SignedPaymentError::StaleToken(_)),
        "broadcast of a released token must be StaleToken, got {sent:?}"
    );
    assert_eq!(broadcaster.count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn unknown_token_is_stale() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, _signer, _outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry: SignedPaymentRegistry<CountingBroadcaster> = SignedPaymentRegistry::new();

    let unknown = ReservationToken::from(9999);
    let sent = registry.broadcast(unknown, &core).await;
    std::assert_matches!(sent, Err(SignedPaymentError::StaleToken(t)) if t == unknown);
    registry.release(unknown).await;
}

#[tokio::test]
async fn broadcast_rejects_a_different_wallet_instance() {
    let broadcaster_a = Arc::new(CountingBroadcaster::new());
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::clone(&broadcaster_a),
    )
    .await;
    let broadcaster_b = Arc::new(CountingBroadcaster::new());
    let (core_b, _signer_b, _outputs_b) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster_b).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await
    .unwrap();
    let token = registry
        .register(core_a.clone(), signed)
        .expect("test registers with the finalizing generation");

    let sent = registry.broadcast(token, &core_b).await;
    std::assert_matches!(sent, Err(SignedPaymentError::WalletMismatch(t)) if t == token,
        "broadcast through a different wallet instance must be WalletMismatch, got {sent:?}");
    assert_eq!(broadcaster_a.count.load(Ordering::SeqCst), 0);
    assert_eq!(registry.outstanding(), 1);
}

#[tokio::test]
async fn register_rejects_a_different_wallet_generation() {
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(CountingBroadcaster::new()),
    )
    .await;
    let (core_b, _signer_b, _outputs_b) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(CountingBroadcaster::new()),
    )
    .await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await
    .unwrap();

    let baseline = registry.outstanding();
    let rejected = registry.register(core_b.clone(), signed);
    let RegisterWrongGeneration { signed } = match rejected {
        Err(err) => err,
        Ok(_) => panic!("registering through a different generation must be refused"),
    };
    assert_eq!(registry.outstanding(), baseline);

    let token = registry
        .register(core_a.clone(), signed)
        .expect("registering through the finalizing generation must be accepted");
    assert_eq!(registry.outstanding(), baseline + 1);

    registry.release(token).await;
    assert_eq!(registry.outstanding(), baseline);
    let rebuilt = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await;
    assert!(
        rebuilt.is_ok(),
        "the reservation must be reachable after a rejected mis-binding, got {rebuilt:?}"
    );
}

#[tokio::test]
async fn ambiguous_broadcast_keeps_reservation_and_consumes_token() {
    let broadcaster = Arc::new(AlwaysMaybeSentBroadcaster);
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    let sent = registry.broadcast(token, &core).await;
    std::assert_matches!(
        sent,
        Err(SignedPaymentError::Broadcast(
            PlatformWalletError::TransactionBroadcastUnconfirmed(_)
        )),
        "ambiguous failure must surface the typed unconfirmed error, got {sent:?}"
    );
    assert_eq!(registry.outstanding(), 0);

    let rebuilt = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    std::assert_matches!(
        rebuilt,
        Err(PlatformWalletError::TransactionBuild(_)),
        "rebuild must fail with the reservation kept, got {rebuilt:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_broadcasts_serialize_to_one_send() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = Arc::new(SignedPaymentRegistry::new());

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    let mut handles = Vec::new();
    for _ in 0..8 {
        let registry = Arc::clone(&registry);
        let core = core.clone();
        handles.push(tokio::spawn(async move {
            registry.broadcast(token, &core).await
        }));
    }
    let mut successes = 0;
    let mut stale = 0;
    for handle in handles {
        match handle.await.unwrap() {
            Ok(_) => successes += 1,
            Err(SignedPaymentError::StaleToken(_)) => stale += 1,
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    assert_eq!(successes, 1);
    assert_eq!(stale, 7);
    assert_eq!(broadcaster.count.load(Ordering::SeqCst), 1);
}

async fn advance_processed_height<B: TransactionBroadcaster>(core: &CoreWallet<B>, height: u32) {
    let mut wm = core.wallet_manager.write().await;
    let (_, info) = wm.get_wallet_and_info_mut(&core.wallet_id()).unwrap();
    info.core_wallet.update_last_processed_height(height);
}

#[tokio::test]
async fn expired_token_broadcast_is_stale_and_releases_owner_guarded() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let registered_height = core.last_processed_height().await.unwrap();
    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    advance_processed_height(&core, registered_height + RESERVATION_MAX_AGE_BLOCKS + 2).await;

    let sent = registry.broadcast(token, &core).await;
    std::assert_matches!(sent, Err(SignedPaymentError::StaleReservationToken(t)) if t == token,
        "an expired token must broadcast as StaleReservationToken, got {sent:?}");
    assert_eq!(broadcaster.count.load(Ordering::SeqCst), 0);
    assert_eq!(registry.outstanding(), 0);

    let rebuilt = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    assert!(
        rebuilt.is_ok(),
        "stale broadcast must release owner-guarded so a rebuild succeeds, got {rebuilt:?}"
    );
}

#[tokio::test]
async fn expired_token_release_frees_reservation_owner_guarded() {
    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    let registered_height = core.last_processed_height().await.unwrap();
    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    advance_processed_height(&core, registered_height + RESERVATION_MAX_AGE_BLOCKS + 2).await;

    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0);

    let rebuilt = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    assert!(
        rebuilt.is_ok(),
        "stale release must free the still-owned reservation, got {rebuilt:?}"
    );
}

#[tokio::test]
async fn broadcast_rejects_same_manager_different_wallet_id() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    let mut sibling = core.clone();
    sibling.wallet_id[0] ^= 0xFF;
    assert!(Arc::ptr_eq(&core.wallet_manager, &sibling.wallet_manager));

    let sent = registry.broadcast(token, &sibling).await;
    std::assert_matches!(sent, Err(SignedPaymentError::WalletMismatch(t)) if t == token,
        "a sibling wallet in the same manager must be WalletMismatch, got {sent:?}");
    assert_eq!(broadcaster.count.load(Ordering::SeqCst), 0);
    assert_eq!(registry.outstanding(), 1);
}

#[tokio::test]
async fn remove_entries_for_wallet_drops_only_that_wallets_tokens() {
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(CountingBroadcaster::new()),
    )
    .await;
    let (core_b, signer_b, outputs_b) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(CountingBroadcaster::new()),
    )
    .await;
    let registry = SignedPaymentRegistry::new();

    let signed_a = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await
    .unwrap();
    let token_a = registry
        .register(core_a.clone(), signed_a)
        .expect("test registers with the finalizing generation");
    let signed_b = build_signed_tx(
        &core_b,
        StandardAccountType::BIP44Account,
        0,
        &outputs_b,
        &signer_b,
    )
    .await
    .unwrap();
    let _token_b = registry
        .register(core_b.clone(), signed_b)
        .expect("test registers with the finalizing generation");
    assert_eq!(registry.outstanding(), 2);

    let removed = registry.remove_entries_for_wallet(&core_a);
    assert_eq!(removed, 1);
    assert_eq!(registry.outstanding(), 1);

    let sent = registry.broadcast(token_a, &core_a).await;
    std::assert_matches!(sent, Err(SignedPaymentError::StaleToken(t)) if t == token_a,
        "a swept token must be StaleToken, got {sent:?}");

    let blocked = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await;
    std::assert_matches!(
        blocked,
        Err(PlatformWalletError::TransactionBuild(_)),
        "remove_entries_for_wallet must NOT release by outpoint, got {blocked:?}"
    );
}

// NOTE: destroying wrapper aliases must not release deferred-payment
// tokens: a wrapper handle does not own the payment, so its destruction
// must leave the token live and broadcastable. Token
// reservations are reconciled by the payment owner (explicit
// broadcast/release) or dropped at actual generation teardown
// (`remove_entries_for_wallet`).

#[tokio::test]
async fn wrong_wallet_broadcast_preserves_the_owners_token() {
    let broadcaster_a = Arc::new(CountingBroadcaster::new());
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::clone(&broadcaster_a),
    )
    .await;
    let broadcaster_b = Arc::new(CountingBroadcaster::new());
    let (core_b, _signer_b, _outputs_b) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster_b).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await
    .unwrap();
    let token = registry
        .register(core_a.clone(), signed)
        .expect("test registers with the finalizing generation");

    let mismatched = registry.broadcast(token, &core_b).await;
    std::assert_matches!(mismatched, Err(SignedPaymentError::WalletMismatch(t)) if t == token,
        "a wrong-wallet broadcast must be WalletMismatch, got {mismatched:?}");
    assert_eq!(registry.outstanding(), 1);
    assert_eq!(broadcaster_a.count.load(Ordering::SeqCst), 0);

    registry
        .broadcast(token, &core_a)
        .await
        .expect("the owner's broadcast should still succeed");
    assert_eq!(broadcaster_a.count.load(Ordering::SeqCst), 1);
    assert_eq!(registry.outstanding(), 0);
}

#[tokio::test]
async fn register_baselines_on_reservation_height_not_a_post_signing_sample() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let reservation_height = core.last_processed_height().await.unwrap();
    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    assert_eq!(signed.reservation_height(), reservation_height);

    advance_processed_height(&core, reservation_height + RESERVATION_MAX_AGE_BLOCKS - 1).await;

    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    advance_processed_height(&core, reservation_height + RESERVATION_MAX_AGE_BLOCKS).await;

    let sent = registry.broadcast(token, &core).await;
    std::assert_matches!(sent, Err(SignedPaymentError::StaleReservationToken(t)) if t == token,
        "a token past MAX_AGE from its reservation height must be StaleReservationToken, \
         got {sent:?}");
    assert_eq!(broadcaster.count.load(Ordering::SeqCst), 0);
}

async fn simulate_same_id_recreation<B: TransactionBroadcaster>(core: &CoreWallet<B>) {
    let mut wm = core.wallet_manager.write().await;
    let (_, info) = wm.get_wallet_and_info_mut(&core.wallet_id()).unwrap();
    info.generation = Arc::new(crate::wallet::core::WalletGeneration::new());
}

#[tokio::test]
async fn recreation_between_validation_and_cleanup_cannot_release_new_generation() {
    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .unwrap();
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    let blocked = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    std::assert_matches!(
        blocked,
        Err(PlatformWalletError::TransactionBuild(_)),
        "rebuild must fail while the reservation is held, got {blocked:?}"
    );

    simulate_same_id_recreation(&core).await;

    // Old cleanup runs. The token is dropped, but its release must NOT touch
    // the re-created generation's reservation.
    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0);

    let rebuilt = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    std::assert_matches!(
        rebuilt,
        Err(PlatformWalletError::TransactionBuild(_)),
        "a stale token's cleanup must NOT release a re-created generation's \
         reservation, got {rebuilt:?}"
    );
}

fn payment_builder(outputs: &[(DashAddress, u64)]) -> TransactionBuilder {
    let mut builder =
        core_transaction_builder().set_selection_strategy(SelectionStrategy::LargestFirst);
    for (addr, amount) in outputs {
        builder = builder.add_output(addr, *amount);
    }
    builder
}

async fn force_release_reservation<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    tx: &Transaction,
) {
    let wm = core.wallet_manager.read().await;
    let (_, info) = wm.get_wallet_and_info(&core.wallet_id()).unwrap();
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .unwrap()
        .release_reservation(tx);
}

#[tokio::test]
async fn rejected_broadcast_releases_only_its_own_reservation_not_one_retaken_after_a_sweep() {
    let broadcaster = Arc::new(AlwaysRejectedBroadcaster);
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    let finalized = core
        .finalize_transaction(
            payment_builder(&outputs),
            &[AccountTypePreference::BIP44],
            0,
            &signer,
        )
        .await
        .unwrap();
    let finalized_tx = finalized.transaction().clone();
    let token = registry
        .register(core.clone(), finalized)
        .expect("test registers with the finalizing generation");

    force_release_reservation(&core, &finalized_tx).await;

    let retaken = core
        .finalize_transaction(
            payment_builder(&outputs),
            &[AccountTypePreference::BIP44],
            0,
            &signer,
        )
        .await
        .expect("re-reserving finalize should succeed after the sweep");

    // Build 1's deferred broadcast is definitively rejected. Its release is
    // owner-guarded by T1, so it must NOT free T2's reservation.
    let sent = registry.broadcast(token, &core).await;
    std::assert_matches!(
        sent,
        Err(SignedPaymentError::Broadcast(
            PlatformWalletError::TransactionBroadcast(_)
        )),
        "a rejected deferred broadcast must surface the rejection, got {sent:?}"
    );

    let third = core
        .finalize_transaction(
            payment_builder(&outputs),
            &[AccountTypePreference::BIP44],
            0,
            &signer,
        )
        .await;
    std::assert_matches!(
        third,
        Err(PlatformWalletError::CoreInsufficientFunds { .. }),
        "the re-taken reservation must survive build 1's rejected broadcast, got {third:?}"
    );

    drop(retaken);
}
