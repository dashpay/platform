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

/// Each token refusal carries the wallet's class: a token the registry no
/// longer holds may have been broadcast already (`MaybeSent`); the other
/// refusals sent nothing. None is retryable, and a broadcast failure keeps
/// its wallet error's class.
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

/// The [`AccountTypePreference`] a `build_signed_tx` funding account maps to
/// — the registry now retains the full account handle (CoinJoin included),
/// so the tests register with the preference rather than the narrower
/// `StandardAccountType`.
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

/// A testnet `CoreWallet` over the shared funded fixture plus a
/// 1_000_000-duff payment to a dummy recipient.
async fn funded_core_wallet<B: TransactionBroadcaster>(
    account_type: StandardAccountType,
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner, Vec<(DashAddress, u64)>) {
    let (wallet_manager, wallet_id, balance, signer) = funded_wallet_manager(account_type).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, balance);
    let recipient = DashAddress::dummy(Network::Testnet, 42);
    (core, signer, vec![(recipient, 1_000_000u64)])
}

/// A testnet `CoreWallet` whose CoinJoin account 0 holds the funded UTXO —
/// the fixture for the CoinJoin-funded deferred-payment reservation tests.
async fn funded_coinjoin_core_wallet<B: TransactionBroadcaster>(
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner, Vec<(DashAddress, u64)>) {
    let (wallet_manager, wallet_id, balance, signer) =
        crate::test_support::funded_coinjoin_wallet_manager().await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, balance);
    let recipient = DashAddress::dummy(Network::Testnet, 42);
    (core, signer, vec![(recipient, 1_000_000u64)])
}

/// Build + sign a payment exactly as the deferred send path does:
/// `build_signed_reserved` reserves the inputs and leaves the reservation
/// held for the later broadcast/release. Returns a finalized
/// [`SignedCoreTransaction`] — the same non-`Clone` ownership object the
/// production `finalize_transaction` path yields — so the test hands it to
/// [`SignedPaymentRegistry::register`] exactly once (it captures the funding
/// account, the reservation height, and the key-wallet owner-guard token).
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
    let (wallet, info) = wm
        .get_wallet_and_info_mut(&core.wallet_id())
        .expect("wallet present in manager");
    // Stamp the reservation with `last_processed_height` exactly as the
    // production `build_signed` / `finalize_transaction` paths do, so the
    // registry's age guard (which now reads the same clock) is exercised
    // against a faithfully-stamped reservation.
    let current_height = info.core_wallet.last_processed_height();
    let (managed_account, account) = match account_type {
        StandardAccountType::BIP44Account => (
            info.core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&account_index)
                .expect("bip44 managed account"),
            wallet
                .accounts
                .standard_bip44_accounts
                .get(&account_index)
                .expect("bip44 account"),
        ),
        StandardAccountType::BIP32Account => (
            info.core_wallet
                .accounts
                .standard_bip32_accounts
                .get_mut(&account_index)
                .expect("bip32 managed account"),
            wallet
                .accounts
                .standard_bip32_accounts
                .get(&account_index)
                .expect("bip32 account"),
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
        // Stamp the finalizing generation so registering through this same
        // `core` passes the registry's generation binding, exactly as the
        // production finalize path does.
        core.generation().clone(),
    ))
}

/// Happy path: a registered token broadcasts the exact bytes it was built
/// with, and the token is consumed afterwards.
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
    .expect("build should succeed");
    let expected_bytes = dashcore::consensus::serialize(signed.transaction());
    let expected_txid = signed.transaction().txid();

    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");
    assert_eq!(registry.outstanding(), 1);

    // Broadcast through a *clone* of the same wallet instance — the
    // wallet-identity guard must accept it (same `Arc`).
    let txid = registry
        .broadcast(token, &core.clone())
        .await
        .expect("broadcast should succeed");

    assert_eq!(txid, expected_txid, "returned txid must match the built tx");
    assert_eq!(
        broadcaster.last_sent().expect("a tx was sent"),
        expected_bytes,
        "broadcast bytes must be byte-identical to the registered tx"
    );
    assert_eq!(registry.outstanding(), 0, "token consumed after broadcast");
}

/// build → release makes the reserved UTXO spendable again: a subsequent
/// build can reselect the released input.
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
            .expect("build should succeed");
        let token = registry
            .register(core.clone(), signed)
            .expect("test registers with the finalizing generation");

        // With the reservation held, an immediate rebuild finds no
        // spendable UTXO and fails.
        let blocked = build_signed_tx(&core, account_type, 0, &outputs, &signer).await;
        assert!(
            matches!(blocked, Err(PlatformWalletError::TransactionBuild(_))),
            "rebuild must fail while the reservation is held for {account_type:?}, got {blocked:?}"
        );

        registry.release(token).await;
        assert_eq!(registry.outstanding(), 0, "token consumed after release");

        // The released input is spendable again — the rebuild succeeds.
        let rebuilt = build_signed_tx(&core, account_type, 0, &outputs, &signer).await;
        assert!(
            rebuilt.is_ok(),
            "rebuild after release should succeed for {account_type:?}, got {rebuilt:?}"
        );
    }
}

/// Regression for the deferred CoinJoin reservation leak: a CoinJoin-funded
/// deferred payment reserves its inputs (finalize reserves for EVERY account
/// variant), so releasing/abandoning it must free that reservation
/// immediately — not strand it until key-wallet's 24-block TTL. Before the
/// fix the registry entry carried only a `StandardAccountType`, so a CoinJoin
/// funding (which has none) reconciled nothing on release.
///
/// Uses the production `finalize_transaction` path (the atomic
/// select+reserve+sign the FFI runs), which is the only builder that funds a
/// CoinJoin account, then registers/releases through the registry exactly as
/// `core_wallet_signed_payment_finalize` / `_release` do. The CoinJoin
/// funding path is a sweep (`SelectionStrategy::All`): the single output
/// drains the input minus fee, so no change address is derived — the only
/// shape a non-standard CoinJoin account can fund.
#[tokio::test]
async fn coinjoin_funded_release_frees_the_reservation_immediately() {
    // A CoinJoin sweep of the funded account to a single recipient.
    fn sweep_builder(recipient: &DashAddress) -> TransactionBuilder {
        core_transaction_builder()
            .set_selection_strategy(SelectionStrategy::All)
            .add_output(recipient, 1_000_000)
    }

    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) = funded_coinjoin_core_wallet(broadcaster).await;
    let recipient = outputs[0].0.clone();
    let registry = SignedPaymentRegistry::new();

    // finalize: atomic select + reserve + sign against the CoinJoin account.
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

    // Reservation held: a second CoinJoin finalize finds no unreserved input.
    let blocked = core
        .finalize_transaction(
            sweep_builder(&recipient),
            &[AccountTypePreference::CoinJoin],
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            blocked,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ),
        "rebuild must fail while the CoinJoin reservation is held, got {blocked:?}"
    );

    // Abandon/nack: the release MUST free the CoinJoin reservation now, not
    // strand it until the TTL backstop.
    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0, "token consumed after release");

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

/// A second broadcast of the same token is a typed `StaleToken` error, never
/// a second send.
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
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    registry
        .broadcast(token, &core)
        .await
        .expect("first broadcast should succeed");
    let second = registry.broadcast(token, &core).await;
    assert!(
        matches!(second, Err(SignedPaymentError::StaleToken(t)) if t == token),
        "second broadcast must be StaleToken, got {second:?}"
    );
    assert_eq!(
        broadcaster.count.load(Ordering::SeqCst),
        1,
        "the network must have been hit exactly once"
    );
}

/// Releasing twice — or releasing after a broadcast — is a harmless no-op.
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
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    registry.release(token).await;
    // Second release: no panic, no error, still consumed.
    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0);
}

/// Broadcasting after a release is a `StaleToken` error (the released token
/// can never reach the network).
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
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    registry.release(token).await;
    let sent = registry.broadcast(token, &core).await;
    assert!(
        matches!(sent, Err(SignedPaymentError::StaleToken(_))),
        "broadcast of a released token must be StaleToken, got {sent:?}"
    );
    assert_eq!(
        broadcaster.count.load(Ordering::SeqCst),
        0,
        "nothing was sent"
    );
}

/// An unknown token is a `StaleToken` error.
#[tokio::test]
async fn unknown_token_is_stale() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, _signer, _outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry: SignedPaymentRegistry<CountingBroadcaster> = SignedPaymentRegistry::new();

    let unknown = ReservationToken::from(9999);
    let sent = registry.broadcast(unknown, &core).await;
    assert!(matches!(sent, Err(SignedPaymentError::StaleToken(t)) if t == unknown));
    // Releasing an unknown token is a no-op, not a panic.
    registry.release(unknown).await;
}

/// A token minted against one wallet instance cannot be broadcast through a
/// different (re-created) instance — its reservation lives elsewhere.
#[tokio::test]
async fn broadcast_rejects_a_different_wallet_instance() {
    let broadcaster_a = Arc::new(CountingBroadcaster::new());
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::clone(&broadcaster_a),
    )
    .await;
    // A separate wallet-manager instance stands in for a re-created wallet.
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
    .expect("build should succeed");
    let token = registry
        .register(core_a.clone(), signed)
        .expect("test registers with the finalizing generation");

    let sent = registry.broadcast(token, &core_b).await;
    assert!(
        matches!(sent, Err(SignedPaymentError::WalletMismatch(t)) if t == token),
        "broadcast through a different wallet instance must be WalletMismatch, got {sent:?}"
    );
    assert_eq!(
        broadcaster_a.count.load(Ordering::SeqCst),
        0,
        "nothing was sent on the original wallet"
    );
    assert_eq!(
        registry.outstanding(),
        1,
        "a mismatched broadcast must NOT consume the rightful owner's token"
    );
}

/// Invariant: registration must bind the
/// token to the SAME wallet generation the payment was finalized against, not
/// to a separately-supplied wallet. Registering a payment finalized through
/// wallet A through an unrelated wallet B is refused up front with
/// [`RegisterWrongGeneration`], no token is minted (so B can never broadcast
/// A's transaction through B's broadcaster or run cleanup against B), and the
/// rejected `SignedCoreTransaction` is handed back so A's reservation is not
/// stranded — releasing it through A frees the input for an immediate rebuild.
#[tokio::test]
async fn register_rejects_a_different_wallet_generation() {
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(CountingBroadcaster::new()),
    )
    .await;
    // A separate wallet-manager instance stands in for an unrelated / re-created
    // generation: same account shape, different generation-identity `Arc`.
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
    .expect("build should succeed");

    // Registering A's finalized payment through wallet B is refused, and no
    // token is minted.
    let baseline = registry.outstanding();
    let rejected = registry.register(core_b.clone(), signed);
    let RegisterWrongGeneration { signed } = match rejected {
        Err(err) => err,
        Ok(_) => panic!("registering through a different generation must be refused"),
    };
    assert_eq!(
        registry.outstanding(),
        baseline,
        "a rejected registration must not mint a token"
    );

    // Registering through the correct generation (an alias of A) is accepted:
    // the guard binds to generation identity, not wallet-manager pointer.
    let token = registry
        .register(core_a.clone(), signed)
        .expect("registering through the finalizing generation must be accepted");
    assert_eq!(registry.outstanding(), baseline + 1);

    // The reservation is A's and is reachable: releasing the token frees the
    // input, so an immediate rebuild on A succeeds — nothing was stranded.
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

/// An ambiguous ("may already be on the network") broadcast failure keeps
/// the reservation and surfaces the typed unconfirmed error; the token is
/// still consumed so it cannot be retried into a double-spend.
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
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    let sent = registry.broadcast(token, &core).await;
    assert!(
        matches!(
            sent,
            Err(SignedPaymentError::Broadcast(
                PlatformWalletError::TransactionBroadcastUnconfirmed(_)
            ))
        ),
        "ambiguous failure must surface the typed unconfirmed error, got {sent:?}"
    );
    assert_eq!(registry.outstanding(), 0, "token consumed even on failure");

    // Reservation kept: an immediate rebuild fails at input selection.
    let rebuilt = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    assert!(
        matches!(rebuilt, Err(PlatformWalletError::TransactionBuild(_))),
        "rebuild must fail with the reservation kept, got {rebuilt:?}"
    );
}

/// Concurrent broadcasts of the same token serialise on the registry mutex:
/// exactly one wins, every other gets `StaleToken`, and the network is hit
/// once.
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
    .expect("build should succeed");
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
        match handle.await.expect("task panicked") {
            Ok(_) => successes += 1,
            Err(SignedPaymentError::StaleToken(_)) => stale += 1,
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    assert_eq!(successes, 1, "exactly one broadcast must win");
    assert_eq!(stale, 7, "every other broadcast must be StaleToken");
    assert_eq!(
        broadcaster.count.load(Ordering::SeqCst),
        1,
        "the network must have been hit exactly once"
    );
}

// NOTE: the former `concurrent_registers_yield_distinct_tokens` test
// registered sixteen clones of ONE reserved transaction to probe the token
// allocator. That is exactly the duplicate-capability pattern unique
// ownership forbids: `register` consumes a non-`Clone`
// `SignedCoreTransaction`, so a single reservation can be registered at most
// once. Token distinctness is guaranteed by
// construction (the `AtomicU64` allocator), and concurrent consumption is
// covered by `concurrent_broadcasts_serialize_to_one_send`.

/// Force the wallet's `last_processed_height` forward, simulating chain
/// progress between build/register and a later broadcast/release — the window
/// in which key-wallet's `ReservationSet` TTL can sweep the funding
/// reservation. This is the same clock the registry's age guard reads.
async fn advance_processed_height<B: TransactionBroadcaster>(core: &CoreWallet<B>, height: u32) {
    let mut wm = core.wallet_manager.write().await;
    let (_, info) = wm
        .get_wallet_and_info_mut(&core.wallet_id())
        .expect("wallet present in manager");
    info.core_wallet.update_last_processed_height(height);
}

/// Once the wallet has synced past `RESERVATION_MAX_AGE_BLOCKS` beyond the
/// registration height, a broadcast must be refused with
/// `StaleReservationToken` (never a send) — but the entry's reservation is
/// reconciled OWNER-GUARDED on the way out: below key-wallet's TTL the
/// reservation is still this build's, `release_reservation_if_owner` frees
/// it, and the immediate rebuild the error demands can actually reselect
/// the inputs. (Had a sweep already transferred ownership, the same call
/// would no-op — safe either way.)
#[tokio::test]
async fn expired_token_broadcast_is_stale_and_releases_owner_guarded() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let registered_height = core
        .last_processed_height()
        .await
        .expect("last processed height");
    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    // Advance past the age bound but stay below key-wallet's 24-block TTL, so
    // the reservation is provably still held (only our guard has tripped).
    advance_processed_height(&core, registered_height + RESERVATION_MAX_AGE_BLOCKS + 2).await;

    let sent = registry.broadcast(token, &core).await;
    assert!(
        matches!(sent, Err(SignedPaymentError::StaleReservationToken(t)) if t == token),
        "an expired token must broadcast as StaleReservationToken, got {sent:?}"
    );
    assert_eq!(
        broadcaster.count.load(Ordering::SeqCst),
        0,
        "an expired token must never hit the network"
    );
    assert_eq!(registry.outstanding(), 0, "the expired token is dropped");

    // The reservation WAS released (owner-guarded — still ours below the
    // TTL): the immediate rebuild the error demands reselects the inputs.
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

/// Releasing an expired token reconciles owner-guarded too: below the TTL
/// the reservation is still this build's, so `releaseReservation` reported
/// success must actually free the inputs for an immediate rebuild (the old
/// drop-without-release left them stranded until the TTL backstop).
#[tokio::test]
async fn expired_token_release_frees_reservation_owner_guarded() {
    let broadcaster = Arc::new(RecordingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    let registered_height = core
        .last_processed_height()
        .await
        .expect("last processed height");
    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    advance_processed_height(&core, registered_height + RESERVATION_MAX_AGE_BLOCKS + 2).await;

    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0, "the expired token is dropped");

    // Owner-guarded release freed the inputs: an immediate rebuild
    // reselects them.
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

/// Two wallets sharing one multi-wallet `PlatformWalletManager` have the same
/// `wallet_manager` `Arc` (so `Arc::ptr_eq` alone can't tell them apart); the
/// `wallet_id` comparison must reject a token broadcast through the sibling.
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
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    // A sibling handle over the SAME manager Arc but a different wallet_id —
    // `Arc::ptr_eq` on `wallet_manager` is true, so only the wallet_id check
    // distinguishes it.
    let mut sibling = core.clone();
    sibling.wallet_id[0] ^= 0xFF;
    assert!(Arc::ptr_eq(&core.wallet_manager, &sibling.wallet_manager));

    let sent = registry.broadcast(token, &sibling).await;
    assert!(
        matches!(sent, Err(SignedPaymentError::WalletMismatch(t)) if t == token),
        "a sibling wallet in the same manager must be WalletMismatch, got {sent:?}"
    );
    assert_eq!(
        broadcaster.count.load(Ordering::SeqCst),
        0,
        "nothing was sent for the mismatched wallet"
    );
    assert_eq!(
        registry.outstanding(),
        1,
        "a mismatched broadcast must NOT consume the rightful owner's token"
    );
}

/// Destroying a wallet sweeps only its own tokens from the registry, so its
/// captured `CoreWallet` clone stops pinning the `WalletManager` alive —
/// other wallets' tokens are untouched.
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
    .expect("build A should succeed");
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
    .expect("build B should succeed");
    let _token_b = registry
        .register(core_b.clone(), signed_b)
        .expect("test registers with the finalizing generation");
    assert_eq!(registry.outstanding(), 2);

    let removed = registry.remove_entries_for_wallet(&core_a);
    assert_eq!(removed, 1, "exactly wallet A's one token is swept");
    assert_eq!(registry.outstanding(), 1, "wallet B's token survives");

    // Wallet A's token is gone: broadcasting it is a plain StaleToken.
    let sent = registry.broadcast(token_a, &core_a).await;
    assert!(
        matches!(sent, Err(SignedPaymentError::StaleToken(t)) if t == token_a),
        "a swept token must be StaleToken, got {sent:?}"
    );

    // Generation teardown drops WITHOUT releasing: A's input stays reserved
    // (the account's ReservationSet is conceptually gone with the wallet, so
    // there is nothing to reconcile). An immediate rebuild on A still fails.
    let blocked = build_signed_tx(
        &core_a,
        StandardAccountType::BIP44Account,
        0,
        &outputs_a,
        &signer_a,
    )
    .await;
    assert!(
        matches!(blocked, Err(PlatformWalletError::TransactionBuild(_))),
        "remove_entries_for_wallet must NOT release by outpoint, got {blocked:?}"
    );
}

// NOTE: destroying wrapper aliases must not release deferred-payment
// tokens: a wrapper handle does not own the payment, so its destruction
// must leave the token live and broadcastable. Token
// reservations are reconciled by the payment owner (explicit
// broadcast/release) or dropped at actual generation teardown
// (`remove_entries_for_wallet`).

/// Regression for the wrong-wallet-broadcast token theft: a mismatched
/// caller must return `WalletMismatch` WITHOUT consuming the entry, so the
/// rightful owner's token — and its reservation — survive and it can still
/// be broadcast. Previously `broadcast` removed the entry and *then*
/// validated, so a wrong-wallet caller destroyed the owner's token and
/// stranded its reservation until the TTL backstop.
#[tokio::test]
async fn wrong_wallet_broadcast_preserves_the_owners_token() {
    let broadcaster_a = Arc::new(CountingBroadcaster::new());
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::clone(&broadcaster_a),
    )
    .await;
    // A separate wallet-manager instance is a different generation.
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
    .expect("build should succeed");
    let token = registry
        .register(core_a.clone(), signed)
        .expect("test registers with the finalizing generation");

    // Wrong wallet: mismatch, and the token MUST survive for its owner.
    let mismatched = registry.broadcast(token, &core_b).await;
    assert!(
        matches!(mismatched, Err(SignedPaymentError::WalletMismatch(t)) if t == token),
        "a wrong-wallet broadcast must be WalletMismatch, got {mismatched:?}"
    );
    assert_eq!(
        registry.outstanding(),
        1,
        "the owner's token must survive a wrong-wallet broadcast"
    );
    assert_eq!(
        broadcaster_a.count.load(Ordering::SeqCst),
        0,
        "nothing was sent for the mismatched caller"
    );

    // The rightful owner can still broadcast its own token.
    registry
        .broadcast(token, &core_a)
        .await
        .expect("the owner's broadcast should still succeed");
    assert_eq!(
        broadcaster_a.count.load(Ordering::SeqCst),
        1,
        "the owner's broadcast must reach the network exactly once"
    );
    assert_eq!(
        registry.outstanding(),
        0,
        "the token is consumed by its owner"
    );
}

/// Regression for the "reservation height captured before signing, token
/// height sampled after" gap: `register` takes the reservation's OWN stamp
/// height, so a slow external signer that let `last_processed_height`
/// advance between stamping and registration cannot make the token look
/// younger than the reservation it covers.
///
/// The wallet is advanced to `H + (MAX_AGE - 1)` *before* the token is
/// registered — modelling a signer slow enough that a fresh
/// post-signing sample would read that higher height. The token is
/// registered with the reservation's real stamp height `H`. One more block
/// (`H + MAX_AGE`) then trips the guard: exactly `MAX_AGE` past the
/// reservation. Under the old behaviour (sampling `last_processed_height`
/// at register time) the baseline would have been `H + MAX_AGE - 1`, so the
/// same final height would read an age of 1 and the token would broadcast —
/// this test would fail. Baselining on the passed-in reservation height is
/// what keeps the guard tripping before key-wallet's TTL sweep.
#[tokio::test]
async fn register_baselines_on_reservation_height_not_a_post_signing_sample() {
    let broadcaster = Arc::new(CountingBroadcaster::new());
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
    let registry = SignedPaymentRegistry::new();

    let reservation_height = core
        .last_processed_height()
        .await
        .expect("last processed height");
    let signed = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await
    .expect("build should succeed");
    // The finalized object carries the reservation's OWN stamp height,
    // captured at build time — not a value the caller samples at register.
    assert_eq!(signed.reservation_height(), reservation_height);

    // Slow signer: the wallet advanced to just under the age bound while
    // signing. A fresh sample here would read `reservation_height +
    // MAX_AGE - 1`.
    advance_processed_height(&core, reservation_height + RESERVATION_MAX_AGE_BLOCKS - 1).await;

    // Register: the age baseline is the reservation height the consumed
    // object carries, not the advanced `last_processed_height` sampled now.
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    // One block past the reservation height (still below the 24-block TTL)
    // trips the guard because the baseline is `reservation_height`.
    advance_processed_height(&core, reservation_height + RESERVATION_MAX_AGE_BLOCKS).await;

    let sent = registry.broadcast(token, &core).await;
    assert!(
        matches!(sent, Err(SignedPaymentError::StaleReservationToken(t)) if t == token),
        "a token past MAX_AGE from its reservation height must be StaleReservationToken, \
             got {sent:?}"
    );
    assert_eq!(
        broadcaster.count.load(Ordering::SeqCst),
        0,
        "the network must not have been hit"
    );
}

/// Replace the wallet's per-generation balance `Arc` under the manager write
/// lock, modelling a same-id remove-then-recreate: `wallet_id`, the manager
/// `Arc`, and the account `ReservationSet` (with the token's input still
/// reserved) are all preserved, only the generation marker is fresh. The
/// still-reserved input now conceptually belongs to the NEW generation.
async fn simulate_same_id_recreation<B: TransactionBroadcaster>(core: &CoreWallet<B>) {
    let mut wm = core.wallet_manager.write().await;
    let (_, info) = wm
        .get_wallet_and_info_mut(&core.wallet_id())
        .expect("wallet present in manager");
    info.generation = Arc::new(crate::wallet::core::WalletGeneration::new());
}

/// Regression for the non-atomic generation-validation + cleanup: a token's
/// generation is validated at the registry lock, but its reservation cleanup
/// runs later off that lock. If the wallet is removed and re-created under
/// the SAME id in that window, an unguarded release-by-outpoint would free
/// the NEW generation's reservation on the same input.
///
/// This test recreates the generation (same id, fresh balance `Arc`) between
/// registration and the release, then releases the now-stale token and
/// asserts the reservation SURVIVES — the release, bound to the token's own
/// generation under the manager lock, refuses to touch the re-created
/// generation. An unconditional release-by-outpoint would instead free the
/// new generation's reservation, and the rebuild below would succeed; the
/// generation guard makes it still fail.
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
    .expect("build should succeed");
    let token = registry
        .register(core.clone(), signed)
        .expect("test registers with the finalizing generation");

    // Reservation held: a rebuild fails at input selection.
    let blocked = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    assert!(
        matches!(blocked, Err(PlatformWalletError::TransactionBuild(_))),
        "rebuild must fail while the reservation is held, got {blocked:?}"
    );

    // Same-id wallet recreation between the token's validation and its
    // cleanup: the wallet under this id is now a DIFFERENT generation.
    simulate_same_id_recreation(&core).await;

    // Old cleanup runs. The token is dropped, but its release must NOT touch
    // the re-created generation's reservation.
    registry.release(token).await;
    assert_eq!(registry.outstanding(), 0, "the stale token is dropped");

    // The (new generation's) reservation on the input SURVIVES: a rebuild
    // still cannot reselect it. Pre-fix, the unconditional release-by-outpoint
    // would have freed it and this rebuild would succeed.
    let rebuilt = build_signed_tx(
        &core,
        StandardAccountType::BIP44Account,
        0,
        &outputs,
        &signer,
    )
    .await;
    assert!(
        matches!(rebuilt, Err(PlatformWalletError::TransactionBuild(_))),
        "a stale token's cleanup must NOT release a re-created generation's \
             reservation, got {rebuilt:?}"
    );
}

/// A funding builder over the fixture's outputs, selecting largest-first
/// like the production send path.
fn payment_builder(outputs: &[(DashAddress, u64)]) -> TransactionBuilder {
    let mut builder =
        core_transaction_builder().set_selection_strategy(SelectionStrategy::LargestFirst);
    for (addr, amount) in outputs {
        builder = builder.add_output(addr, *amount);
    }
    builder
}

/// Unconditionally release `tx`'s input reservation on the BIP44 account,
/// modelling key-wallet's TTL sweep returning the outpoint to the selectable
/// pool — WITHOUT touching the registry entry, which still holds the token.
async fn force_release_reservation<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    tx: &Transaction,
) {
    let wm = core.wallet_manager.read().await;
    let (_, info) = wm
        .get_wallet_and_info(&core.wallet_id())
        .expect("wallet present in manager");
    info.core_wallet
        .accounts
        .standard_bip44_accounts
        .get(&ChildIndex::ZERO)
        .expect("bip44 managed account")
        .release_reservation(tx);
}

/// Owner-guarded release: a rejected
/// deferred broadcast must free ONLY the inputs its own build still owns. If
/// key-wallet's TTL swept this build's reservation and a concurrent build
/// re-reserved the same outpoint under a new token, the rejection's release
/// must leave that other build's reservation intact — freeing it would let
/// coin selection hand the outpoint to a third build and double-spend it.
/// The registry threads the build's key-wallet `ReservationToken` to the
/// reject path, so the release is owner-guarded rather than by-outpoint.
#[tokio::test]
async fn rejected_broadcast_releases_only_its_own_reservation_not_one_retaken_after_a_sweep() {
    let broadcaster = Arc::new(AlwaysRejectedBroadcaster);
    let (core, signer, outputs) =
        funded_core_wallet(StandardAccountType::BIP44Account, broadcaster).await;
    let registry = SignedPaymentRegistry::new();

    // Build 1 reserves the sole funding UTXO under token T1 and registers it
    // for deferred submission.
    let finalized = core
        .finalize_transaction(
            payment_builder(&outputs),
            &[AccountTypePreference::BIP44],
            0,
            &signer,
        )
        .await
        .expect("first finalize should succeed");
    // Capture the built tx before `register` consumes the ownership object;
    // the sweep below needs it to release the outpoint by hand.
    let finalized_tx = finalized.transaction().clone();
    let token = registry
        .register(core.clone(), finalized)
        .expect("test registers with the finalizing generation");

    // Model key-wallet's TTL sweep: the outpoint returns to the selectable
    // pool, but the registry still holds T1.
    force_release_reservation(&core, &finalized_tx).await;

    // A concurrent build re-selects and re-reserves that same outpoint under
    // a NEW token T2. Held alive so its reservation persists to the end.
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
    assert!(
        matches!(
            sent,
            Err(SignedPaymentError::Broadcast(
                PlatformWalletError::TransactionBroadcast(_)
            ))
        ),
        "a rejected deferred broadcast must surface the rejection, got {sent:?}"
    );

    // T2 still owns the outpoint: a third build finds no free UTXO. Under the
    // pre-fix unconditional release, build 1's rejection would have freed it
    // and this build would succeed — double-spending T2's outpoint.
    let third = core
        .finalize_transaction(
            payment_builder(&outputs),
            &[AccountTypePreference::BIP44],
            0,
            &signer,
        )
        .await;
    assert!(
        matches!(
            third,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ),
        "the re-taken reservation must survive build 1's rejected broadcast, got {third:?}"
    );

    // Keep T2's build (and thus its reservation) alive until the assertions run.
    drop(retaken);
}
