//! In-memory registry for deferred Core payments (BIP70 / BIP270 "sign now,
//! broadcast on merchant ack, or release on nack").
//!
//! Owns each finalized transaction and its held funding reservation under an
//! opaque [`ReservationToken`] bound to the exact wallet generation
//! (`CoreWallet::is_same_generation`). Process-death drops both the registry
//! and key-wallet's in-memory `ReservationSet` together.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use dashcore::{Transaction, Txid};
use key_wallet::account::AccountType;
use key_wallet::ReservationToken as FundingReservationToken;

use crate::broadcaster::TransactionBroadcaster;
use crate::util::lock_unpoisoned;
use crate::wallet::core::{CoreWallet, SignedCoreTransaction};
use crate::{PaymentDelivery, PlatformWalletError};

/// Opaque, never-reused handle to a registered, signed-but-unsent payment.
/// Crosses the C ABI as `u64` (1-based; 0 is never minted).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReservationToken(u64);

impl ReservationToken {
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl From<u64> for ReservationToken {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl From<ReservationToken> for u64 {
    fn from(token: ReservationToken) -> Self {
        token.0
    }
}

impl std::fmt::Display for ReservationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Failure of a deferred broadcast/release token operation.
#[derive(Debug, thiserror::Error)]
pub enum SignedPaymentError {
    /// Unknown, already broadcast, or already released.
    #[error("reservation token {0} is unknown, already broadcast, or already released")]
    StaleToken(ReservationToken),

    /// Minted against a different wallet generation than the caller's.
    #[error("reservation token {0} was minted against a different wallet instance")]
    WalletMismatch(ReservationToken),

    /// The token's wallet generation is no longer registered in the manager.
    #[error("reservation token {0} belongs to a wallet that is no longer in the manager")]
    WalletRemoved(ReservationToken),

    /// Reservation aged past `RESERVATION_MAX_AGE_BLOCKS`; broadcast refused
    /// and reservation reconciled owner-guarded.
    #[error("reservation token {0} has outlived its reservation lifetime; rebuild the payment")]
    StaleReservationToken(ReservationToken),

    /// Underlying broadcast failure.
    #[error(transparent)]
    Broadcast(#[from] PlatformWalletError),
}

impl SignedPaymentError {
    pub fn payment_delivery(&self) -> PaymentDelivery {
        match self {
            Self::StaleToken(_) => PaymentDelivery::MaybeSent,
            Self::WalletMismatch(_) => PaymentDelivery::NotSent,
            Self::WalletRemoved(token) => {
                PlatformWalletError::WalletRemovedBeforeSend(token.to_string()).payment_delivery()
            }
            Self::StaleReservationToken(_) => {
                PlatformWalletError::StaleReservation.payment_delivery()
            }
            Self::Broadcast(error) => error.payment_delivery(),
        }
    }

    pub fn is_retryable(&self) -> bool {
        match self {
            Self::StaleToken(_) | Self::WalletMismatch(_) => false,
            Self::WalletRemoved(token) => {
                PlatformWalletError::WalletRemovedBeforeSend(token.to_string()).is_retryable()
            }
            Self::StaleReservationToken(_) => PlatformWalletError::StaleReservation.is_retryable(),
            Self::Broadcast(error) => error.is_retryable(),
        }
    }
}

/// Returned by [`SignedPaymentRegistry::register`] when `core` is not the
/// generation that finalized `signed`, handing `signed` back so its reservation
/// is never stranded.
#[derive(Debug)]
pub struct RegisterWrongGeneration {
    pub signed: SignedCoreTransaction,
}

impl std::fmt::Display for RegisterWrongGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("registration wallet is not the generation the payment was finalized against")
    }
}

impl std::error::Error for RegisterWrongGeneration {}

struct RegisteredPayment<B: TransactionBroadcaster + ?Sized> {
    core: CoreWallet<B>,
    tx: Transaction,
    funding_accounts: Vec<AccountType>,
    registered_height: u32,
    funding_reservation_token: Option<FundingReservationToken>,
}

/// Registry of signed-but-unsent payments keyed by [`ReservationToken`].
pub struct SignedPaymentRegistry<B: TransactionBroadcaster + ?Sized> {
    next_token: AtomicU64,
    entries: Mutex<HashMap<ReservationToken, RegisteredPayment<B>>>,
}

impl<B: TransactionBroadcaster + ?Sized> Default for SignedPaymentRegistry<B> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: TransactionBroadcaster + ?Sized> SignedPaymentRegistry<B> {
    pub fn new() -> Self {
        Self {
            next_token: AtomicU64::new(1),
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ReservationToken, RegisteredPayment<B>>> {
        lock_unpoisoned(&self.entries)
    }

    /// Take unique ownership of `signed` and mint a [`ReservationToken`].
    ///
    /// Synchronous so no unpolled future can drop `signed` and leak its
    /// reservation. Callers must hold `core.generation_payment_guard()` across
    /// `core.is_current_generation()` and this call.
    pub fn register(
        &self,
        core: CoreWallet<B>,
        signed: SignedCoreTransaction,
    ) -> Result<ReservationToken, RegisterWrongGeneration> {
        if !Arc::ptr_eq(core.generation(), signed.origin_generation()) {
            return Err(RegisterWrongGeneration { signed });
        }
        let parts = signed.into_registered_parts();
        let token = ReservationToken(self.next_token.fetch_add(1, Ordering::SeqCst));
        self.lock().insert(
            token,
            RegisteredPayment {
                core,
                tx: parts.transaction,
                funding_accounts: parts.funding_accounts,
                registered_height: parts.reservation_height,
                funding_reservation_token: parts.reservation_token,
            },
        );
        Ok(token)
    }

    /// Validate wallet generation binding under the lock, consume a matching
    /// entry, verify liveness under the generation lifecycle gate, and broadcast
    /// with reservation reconciliation. A wrong-wallet caller leaves the entry
    /// intact for its owner.
    pub async fn broadcast(
        &self,
        token: ReservationToken,
        current: &CoreWallet<B>,
    ) -> Result<Txid, SignedPaymentError> {
        let _lifecycle = current.generation_payment_guard().await;

        let entry = {
            let mut entries = self.lock();
            match entries.entry(token) {
                Entry::Vacant(_) => return Err(SignedPaymentError::StaleToken(token)),
                Entry::Occupied(occupied) => {
                    if !occupied.get().core.is_same_generation(current) {
                        return Err(SignedPaymentError::WalletMismatch(token));
                    }
                    occupied.remove()
                }
            }
        };

        if !current.is_current_generation().await {
            return Err(SignedPaymentError::WalletRemoved(token));
        }

        match entry
            .core
            .broadcast_payment_releasing_reservation(
                &entry.funding_accounts,
                &entry.tx,
                entry.funding_reservation_token,
                entry.registered_height,
            )
            .await
        {
            Ok(txid) => Ok(txid),
            Err(PlatformWalletError::StaleReservation) => {
                Self::reconcile_removed_entry(entry).await;
                Err(SignedPaymentError::StaleReservationToken(token))
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn reconcile_removed_entry(entry: RegisteredPayment<B>) {
        entry
            .core
            .release_if_unexpired(
                &entry.funding_accounts,
                &entry.tx,
                entry.funding_reservation_token,
                entry.registered_height,
            )
            .await;
    }

    /// Idempotently release the funding reservation behind `token` and drop it.
    pub async fn release(&self, token: ReservationToken) {
        let generation = {
            let entries = self.lock();
            match entries.get(&token) {
                None => return,
                Some(entry) => Arc::clone(entry.core.generation()),
            }
        };
        let _lifecycle = generation.payment_guard().await;

        let entry = self.lock().remove(&token);
        if let Some(entry) = entry {
            Self::reconcile_removed_entry(entry).await;
        }
    }

    /// Drop every outstanding token bound to `wallet`'s generation without
    /// releasing. Caller must hold that generation's `teardown_guard` across
    /// manager removal and this sweep.
    pub fn remove_entries_for_wallet(&self, wallet: &CoreWallet<B>) -> usize {
        let mut entries = self.lock();
        let before = entries.len();
        entries.retain(|_, entry| !entry.core.is_same_generation(wallet));
        before - entries.len()
    }

    #[cfg(any(test, feature = "test-utils"))]
    pub fn outstanding(&self) -> usize {
        self.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dashcore::consensus::serialize;
    use dashcore::{Address as DashAddress, Network, Transaction};
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;

    use super::{
        RegisterWrongGeneration, ReservationToken, SignedPaymentError, SignedPaymentRegistry,
    };
    use crate::broadcaster::TransactionBroadcaster;
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::wallet::core::test_helpers::{
        accepting_core, advance_processed_height, finalize, funded_coinjoin_core, funded_core,
        payment_builder, standard_preference, try_finalize, DEFAULT_PAYMENT_AMOUNT,
    };
    use crate::wallet::core::{core_transaction_builder, CoreWallet, WalletGeneration};
    use crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS;
    use crate::PaymentDelivery::{MaybeSent, NotSent};
    use crate::PlatformWalletError;

    async fn simulate_same_id_recreation<B: TransactionBroadcaster>(core: &CoreWallet<B>) {
        let mut wm = core.wallet_manager.write().await;
        wm.get_wallet_and_info_mut(&core.wallet_id())
            .expect("wallet present")
            .1
            .generation = Arc::new(WalletGeneration::new());
    }

    async fn force_release_reservation<B: TransactionBroadcaster>(
        core: &CoreWallet<B>,
        tx: &Transaction,
    ) {
        let wm = core.wallet_manager.read().await;
        wm.get_wallet_info(&core.wallet_id())
            .expect("wallet present")
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get(&ChildIndex::ZERO)
            .expect("bip44 account")
            .release_reservation(tx);
    }

    #[test]
    fn should_class_each_token_refusal_by_what_it_proves_was_sent() {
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

    #[tokio::test]
    async fn build_broadcast_release_and_stale_token_lifecycle() {
        let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
        let (core, signer) =
            funded_core(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
        let registry = SignedPaymentRegistry::new();

        // Broadcast sends exact registered bytes and consumes token (accepts alias clone).
        let signed = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let expected_bytes = serialize(signed.transaction());
        let expected_txid = signed.transaction().txid();
        let token = registry.register(core.clone(), signed).unwrap();
        assert_eq!(registry.outstanding(), 1);

        let txid = registry.broadcast(token, &core.clone()).await.unwrap();
        assert_eq!(txid, expected_txid);
        assert_eq!(
            serialize(broadcaster.transactions().last().unwrap()),
            expected_bytes
        );
        assert_eq!(registry.outstanding(), 0);

        // Double broadcast is StaleToken and hits network once.
        assert!(matches!(
            registry.broadcast(token, &core).await,
            Err(SignedPaymentError::StaleToken(t)) if t == token
        ));
        assert_eq!(broadcaster.call_count(), 1);

        // Unknown token is StaleToken and releasing it is a no-op.
        let unknown = ReservationToken::from(9999);
        assert!(matches!(
            registry.broadcast(unknown, &core).await,
            Err(SignedPaymentError::StaleToken(t)) if t == unknown
        ));
        registry.release(unknown).await;
    }

    #[tokio::test]
    async fn release_frees_standard_and_coinjoin_reservations_and_is_idempotent() {
        for acct in [
            StandardAccountType::BIP44Account,
            StandardAccountType::BIP32Account,
        ] {
            let pref = standard_preference(acct);
            let (core, signer) = accepting_core(acct).await;
            let registry = SignedPaymentRegistry::new();

            let signed = finalize(&core, pref, &signer).await;
            let token = registry.register(core.clone(), signed).unwrap();
            assert!(matches!(
                try_finalize(&core, pref, &signer).await,
                Err(PlatformWalletError::CoreInsufficientFunds { .. })
            ));

            registry.release(token).await;
            registry.release(token).await; // idempotent
            assert_eq!(registry.outstanding(), 0);
            assert!(matches!(
                registry.broadcast(token, &core).await,
                Err(SignedPaymentError::StaleToken(_))
            ));
            assert!(try_finalize(&core, pref, &signer).await.is_ok());
        }

        // CoinJoin-funded deferred payment releases immediately on abandon/release.
        let (cj_core, cj_signer) = funded_coinjoin_core().await;
        let recipient = DashAddress::dummy(Network::Testnet, 42);
        let sweep = || {
            core_transaction_builder()
                .set_selection_strategy(SelectionStrategy::All)
                .add_output(&recipient, DEFAULT_PAYMENT_AMOUNT)
        };
        let registry = SignedPaymentRegistry::new();
        let fin = cj_core
            .finalize_transaction(sweep(), &[AccountTypePreference::CoinJoin], 0, &cj_signer)
            .await
            .unwrap();
        let token = registry.register(cj_core.clone(), fin).unwrap();
        assert!(matches!(
            cj_core
                .finalize_transaction(sweep(), &[AccountTypePreference::CoinJoin], 0, &cj_signer)
                .await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
        registry.release(token).await;
        assert_eq!(registry.outstanding(), 0);
        assert!(cj_core
            .finalize_transaction(sweep(), &[AccountTypePreference::CoinJoin], 0, &cj_signer)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn generation_binding_protects_register_broadcast_and_teardown() {
        let broadcaster_a = Arc::new(ScriptedBroadcaster::accepting());
        let (core_a, signer_a) = funded_core(
            StandardAccountType::BIP44Account,
            Arc::clone(&broadcaster_a),
        )
        .await;
        let (core_b, signer_b) = accepting_core(StandardAccountType::BIP44Account).await;
        let registry = SignedPaymentRegistry::new();

        // Registering A's tx on B is refused and hands `signed` back intact.
        let signed_a = finalize(&core_a, AccountTypePreference::BIP44, &signer_a).await;
        let RegisterWrongGeneration { signed: signed_a } = registry
            .register(core_b.clone(), signed_a)
            .expect_err("wrong generation refused");
        assert_eq!(registry.outstanding(), 0);
        let token_a = registry.register(core_a.clone(), signed_a).unwrap();

        // Wrong-wallet broadcast (different manager AND same manager / different wallet_id)
        // refuses with WalletMismatch without consuming the owner's token.
        let mut sibling = core_a.clone();
        sibling.wallet_id[0] ^= 0xFF;
        assert!(Arc::ptr_eq(&core_a.wallet_manager, &sibling.wallet_manager));
        for wrong in [&core_b, &sibling] {
            assert!(matches!(
                registry.broadcast(token_a, wrong).await,
                Err(SignedPaymentError::WalletMismatch(t)) if t == token_a
            ));
            assert_eq!(registry.outstanding(), 1);
            assert_eq!(broadcaster_a.call_count(), 0);
        }

        // Rightful owner still broadcasts.
        assert!(registry.broadcast(token_a, &core_a).await.is_ok());
        assert_eq!(broadcaster_a.call_count(), 1);
        assert_eq!(registry.outstanding(), 0);

        // `remove_entries_for_wallet` sweeps only target wallet without releasing.
        let (core_c, signer_c) = accepting_core(StandardAccountType::BIP44Account).await;
        let signed_c = finalize(&core_c, AccountTypePreference::BIP44, &signer_c).await;
        let token_c = registry.register(core_c.clone(), signed_c).unwrap();
        let signed_b = finalize(&core_b, AccountTypePreference::BIP44, &signer_b).await;
        let _token_b = registry.register(core_b.clone(), signed_b).unwrap();
        assert_eq!(registry.remove_entries_for_wallet(&core_c), 1);
        assert_eq!(registry.outstanding(), 1);
        assert!(matches!(
            registry.broadcast(token_c, &core_c).await,
            Err(SignedPaymentError::StaleToken(t)) if t == token_c
        ));
        assert!(matches!(
            try_finalize(&core_c, AccountTypePreference::BIP44, &signer_c).await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
    }

    #[tokio::test]
    async fn ambiguous_broadcast_keeps_reservation_and_consumes_token() {
        let (core, signer) = funded_core(
            StandardAccountType::BIP44Account,
            Arc::new(ScriptedBroadcaster::maybe_sent("timeout")),
        )
        .await;
        let registry = SignedPaymentRegistry::new();
        let signed = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let token = registry.register(core.clone(), signed).unwrap();

        assert!(matches!(
            registry.broadcast(token, &core).await,
            Err(SignedPaymentError::Broadcast(
                PlatformWalletError::TransactionBroadcastUnconfirmed(_)
            ))
        ));
        assert_eq!(registry.outstanding(), 0);
        assert!(matches!(
            try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_broadcasts_serialize_to_one_send() {
        let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
        let (core, signer) =
            funded_core(StandardAccountType::BIP44Account, Arc::clone(&broadcaster)).await;
        let registry = Arc::new(SignedPaymentRegistry::new());
        let signed = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let token = registry.register(core.clone(), signed).unwrap();

        let mut handles = Vec::new();
        for _ in 0..8 {
            let (registry, core) = (Arc::clone(&registry), core.clone());
            handles.push(tokio::spawn(async move {
                registry.broadcast(token, &core).await
            }));
        }
        let (mut ok, mut stale) = (0, 0);
        for handle in handles {
            match handle.await.expect("task") {
                Ok(_) => ok += 1,
                Err(SignedPaymentError::StaleToken(_)) => stale += 1,
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }
        assert_eq!((ok, stale, broadcaster.call_count()), (1, 7, 1));
    }

    #[tokio::test]
    async fn expiry_baselines_on_reservation_height_and_releases_owner_guarded() {
        // Expired broadcast refuses, never hits wire, releases owner-guarded for rebuild.
        let bc = Arc::new(ScriptedBroadcaster::accepting());
        let (core, signer) = funded_core(StandardAccountType::BIP44Account, Arc::clone(&bc)).await;
        let registry = SignedPaymentRegistry::new();
        let h = core.last_processed_height().await.unwrap();
        let signed = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        assert_eq!(signed.reservation_height(), h);
        // Slow signer advances height before register; baseline stays `h`.
        advance_processed_height(&core, h + RESERVATION_MAX_AGE_BLOCKS - 1).await;
        let token = registry.register(core.clone(), signed).unwrap();
        advance_processed_height(&core, h + RESERVATION_MAX_AGE_BLOCKS).await;

        assert!(matches!(
            registry.broadcast(token, &core).await,
            Err(SignedPaymentError::StaleReservationToken(t)) if t == token
        ));
        assert_eq!(bc.call_count(), 0);
        assert_eq!(registry.outstanding(), 0);
        let rebuilt = try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .expect("stale broadcast released owner-guarded");

        // Expired release also frees still-owned reservation.
        let h2 = core.last_processed_height().await.unwrap();
        let token2 = registry.register(core.clone(), rebuilt).unwrap();
        advance_processed_height(&core, h2 + RESERVATION_MAX_AGE_BLOCKS + 2).await;
        registry.release(token2).await;
        assert_eq!(registry.outstanding(), 0);
        assert!(try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn recreation_and_sweep_retake_cannot_be_clobbered_by_stale_cleanup() {
        // Same-id recreation between registration and release protects new generation.
        let (core, signer) = accepting_core(StandardAccountType::BIP44Account).await;
        let registry = SignedPaymentRegistry::new();
        let signed = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let token = registry.register(core.clone(), signed).unwrap();
        simulate_same_id_recreation(&core).await;
        registry.release(token).await;
        assert_eq!(registry.outstanding(), 0);
        // Verify the recreated generation's reservation survived stale cleanup.
        let fresh_gen = Arc::clone(
            &core
                .wallet_manager
                .read()
                .await
                .get_wallet_info(&core.wallet_id())
                .unwrap()
                .generation,
        );
        let fresh_core = CoreWallet::new(
            Arc::clone(&core.sdk),
            Arc::clone(&core.wallet_manager),
            core.wallet_id(),
            Arc::clone(&core.broadcaster),
            fresh_gen,
        );
        assert!(matches!(
            try_finalize(&fresh_core, AccountTypePreference::BIP44, &signer).await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));

        // Owner-guarded rejection release must not free a reservation re-taken after sweep.
        let (rej_core, rej_signer) = funded_core(
            StandardAccountType::BIP44Account,
            Arc::new(ScriptedBroadcaster::rejecting("rejected")),
        )
        .await;
        let rej_reg = SignedPaymentRegistry::new();
        let fin1 = rej_core
            .finalize_transaction(
                payment_builder(42, DEFAULT_PAYMENT_AMOUNT)
                    .set_selection_strategy(SelectionStrategy::LargestFirst),
                &[AccountTypePreference::BIP44],
                0,
                &rej_signer,
            )
            .await
            .unwrap();
        let fin1_tx = fin1.transaction().clone();
        let token1 = rej_reg.register(rej_core.clone(), fin1).unwrap();

        force_release_reservation(&rej_core, &fin1_tx).await;
        let retaken = rej_core
            .finalize_transaction(
                payment_builder(42, DEFAULT_PAYMENT_AMOUNT)
                    .set_selection_strategy(SelectionStrategy::LargestFirst),
                &[AccountTypePreference::BIP44],
                0,
                &rej_signer,
            )
            .await
            .unwrap();

        assert!(matches!(
            rej_reg.broadcast(token1, &rej_core).await,
            Err(SignedPaymentError::Broadcast(
                PlatformWalletError::TransactionBroadcast(_)
            ))
        ));
        assert!(matches!(
            rej_core
                .finalize_transaction(
                    payment_builder(42, DEFAULT_PAYMENT_AMOUNT)
                        .set_selection_strategy(SelectionStrategy::LargestFirst),
                    &[AccountTypePreference::BIP44],
                    0,
                    &rej_signer,
                )
                .await,
            Err(PlatformWalletError::CoreInsufficientFunds { .. })
        ));
        drop(retaken);
    }
}
