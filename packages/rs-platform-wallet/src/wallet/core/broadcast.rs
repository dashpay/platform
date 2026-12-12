//! Guarded Core transaction broadcast and reservation reconciliation.

use dashcore::{Transaction, Txid};
use key_wallet::account::AccountType;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::ReservationToken;

use super::SignedCoreTransaction;
use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::wallet::reservations::reservation_expired;
use crate::{CoreWallet, PlatformWalletError};

/// Outcome of [`CoreWallet::dispatch_unexpired`]. `Stale` means the broadcaster was never touched.
pub(crate) enum GuardedDispatch {
    Stale,
    Sent(Result<Txid, BroadcastError>),
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// Atomically age-check and pin under `wallet_manager.read()`, release the
    /// guard before awaiting the broadcaster (holding it across the await
    /// starves SPV's mempool write path), then settle the pin:
    /// - `BroadcastError::Rejected` → `settle_released()` (provably unsent)
    /// - any other outcome (or future cancellation/unwind) → pending-spend fence
    ///   retired only on observed spend.
    pub(crate) async fn dispatch_unexpired(
        &self,
        reservation_height: u32,
        transaction: &Transaction,
    ) -> GuardedDispatch {
        let in_broadcast_pin = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id);
            let height = info.map(|info| info.core_wallet.last_processed_height());
            if reservation_expired(reservation_height, height) {
                return GuardedDispatch::Stale;
            }
            info.map(|info| info.generation.pin_in_broadcast(transaction))
        };
        let outcome = self.broadcaster.broadcast(transaction).await;
        if let Some(pin) = in_broadcast_pin {
            if matches!(outcome, Err(BroadcastError::Rejected { .. })) {
                pin.settle_released();
            } else {
                pin.settle_pending_spend();
            }
        }
        GuardedDispatch::Sent(outcome)
    }

    async fn dispatch_and_reconcile(
        &self,
        accounts: &[AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
        reservation_height: u32,
        abandon_on_stale: bool,
    ) -> Result<Txid, PlatformWalletError> {
        match self
            .dispatch_unexpired(reservation_height, transaction)
            .await
        {
            GuardedDispatch::Stale => {
                if abandon_on_stale {
                    self.release_if_unexpired(accounts, transaction, token, reservation_height)
                        .await;
                }
                Err(PlatformWalletError::StaleReservation)
            }
            GuardedDispatch::Sent(Ok(txid)) => Ok(txid),
            GuardedDispatch::Sent(Err(error)) => {
                if matches!(error, BroadcastError::Rejected { .. }) {
                    self.release_transaction_reservation(accounts, transaction, token)
                        .await;
                }
                Err(error.into())
            }
        }
    }

    /// Broadcast an atomically finalized transaction with reservation age check
    /// and reconciliation: stale reservations are refused and abandoned
    /// owner-guarded, definitive rejections release, and ambiguous `MaybeSent`
    /// outcomes retain the reservation and fence.
    pub async fn broadcast_finalized_transaction(
        &self,
        transaction: &SignedCoreTransaction,
    ) -> Result<Txid, PlatformWalletError> {
        self.dispatch_and_reconcile(
            transaction.funding_accounts(),
            transaction.transaction(),
            transaction.reservation_token(),
            transaction.reservation_height(),
            true,
        )
        .await
    }

    /// Broadcast a raw signed transaction without reservation reconciliation.
    ///
    /// Callers needing wallet-liveness checks must hold
    /// [`generation_payment_guard`](Self::generation_payment_guard) across
    /// [`is_current_generation`](Self::is_current_generation) and this call.
    pub async fn broadcast_transaction(
        &self,
        transaction: &Transaction,
    ) -> Result<Txid, PlatformWalletError> {
        self.broadcaster
            .broadcast(transaction)
            .await
            .map_err(Into::into)
    }

    /// Guarded broadcast for [`SignedPaymentRegistry`](crate::SignedPaymentRegistry).
    /// On `StaleReservation`, leaves reconciliation to the caller.
    pub(crate) async fn broadcast_payment_releasing_reservation(
        &self,
        accounts: &[AccountType],
        transaction: &Transaction,
        token: Option<ReservationToken>,
        reservation_height: u32,
    ) -> Result<Txid, PlatformWalletError> {
        self.dispatch_and_reconcile(accounts, transaction, token, reservation_height, false)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::{mpsc, Arc};

    use arc_swap::ArcSwap;
    use dash_spv::EventHandler;
    use dashcore::OutPoint;
    use key_wallet::account::account_type::StandardAccountType;
    use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
    use key_wallet_manager::WalletEvent;
    use tokio::sync::Notify;

    use super::GuardedDispatch;
    use crate::broadcaster::{SpvBroadcaster, TransactionBroadcaster};
    use crate::changeset::{DurableCursors, PlatformWalletPersistence};
    use crate::events::PlatformEventManager;
    use crate::spv::SpvRuntime;
    use crate::test_support::doubles::ScriptedBroadcaster;
    use crate::test_support::persisters::RecordingPersister;
    use crate::test_support::{observed_spend_event, RejectFirstBroadcaster, WalletSigner};
    use crate::wallet::core::spend_observer::observed_spends;
    use crate::wallet::core::test_helpers::{
        accepting_core, advance_processed_height, finalize, funded_core, preference_standard,
        try_finalize,
    };
    use crate::wallet::core::{CoreWallet, SpendObservationHandler};
    use crate::wallet::platform_wallet::WalletId;
    use crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS;
    use crate::wallet::PlatformWallet;
    use crate::{PlatformWalletError, SignedCoreTransaction};

    fn wallets_map<B: TransactionBroadcaster>(
        cores: &[&CoreWallet<B>],
    ) -> Arc<ArcSwap<BTreeMap<WalletId, Arc<PlatformWallet>>>> {
        Arc::new(ArcSwap::from_pointee(
            cores
                .iter()
                .map(|core| {
                    let spv = Arc::new(SpvRuntime::new(
                        Arc::clone(&core.wallet_manager),
                        Arc::new(PlatformEventManager::new(Vec::new())),
                    ));
                    let pw = Arc::new(PlatformWallet::new(
                        Arc::clone(&core.sdk),
                        core.wallet_id(),
                        Arc::clone(&core.wallet_manager),
                        Arc::clone(core.generation()),
                        Arc::new(Notify::new()),
                        Arc::new(RecordingPersister::new()) as Arc<dyn PlatformWalletPersistence>,
                        Arc::new(SpvBroadcaster::new(spv)),
                        Arc::new(AtomicBool::new(false)),
                        DurableCursors::default(),
                    ));
                    (core.wallet_id(), pw)
                })
                .collect(),
        ))
    }

    fn observe_via_event_handler<B: TransactionBroadcaster>(
        core: &CoreWallet<B>,
        event: WalletEvent,
    ) {
        assert!(!observed_spends(&event).is_empty());
        let map = wallets_map(&[core]);
        let handler = SpendObservationHandler::new(&map);
        handler.on_wallet_event(&event);
    }

    fn expect_mid_broadcast(
        result: Result<SignedCoreTransaction, PlatformWalletError>,
        context: &str,
    ) -> OutPoint {
        match result {
            Err(PlatformWalletError::InputMidBroadcast { outpoint }) => outpoint,
            other => panic!("{context}, got {other:?}"),
        }
    }

    async fn gated_core() -> (
        CoreWallet<ScriptedBroadcaster>,
        WalletSigner,
        Arc<Notify>,
        Arc<Notify>,
    ) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let broadcaster = Arc::new(
            ScriptedBroadcaster::accepting().with_gate(Arc::clone(&entered), Arc::clone(&release)),
        );
        let (core, signer) = funded_core(StandardAccountType::BIP44Account, broadcaster).await;
        (core, signer, entered, release)
    }

    #[tokio::test]
    async fn should_enforce_exact_age_guard_and_reconcile_on_stale_or_abandon() {
        for pref in [AccountTypePreference::BIP44, AccountTypePreference::BIP32] {
            let std_type = preference_standard(pref);

            // Fresh handle broadcasts.
            let (core, signer) = accepting_core(std_type).await;
            let tx = finalize(&core, pref, &signer).await;
            assert!(core.broadcast_finalized_transaction(&tx).await.is_ok());

            // Exact boundary: MAX_AGE - 1 broadcasts; MAX_AGE refuses.
            let (below_core, below_signer) = accepting_core(std_type).await;
            let below_h = below_core.last_processed_height().await.unwrap();
            let below = finalize(&below_core, pref, &below_signer).await;
            advance_processed_height(&below_core, below_h + RESERVATION_MAX_AGE_BLOCKS - 1).await;
            assert!(below_core
                .broadcast_finalized_transaction(&below)
                .await
                .is_ok());

            // Below-bound abandon frees input for immediate rebuild.
            let (ab_core, ab_signer) = accepting_core(std_type).await;
            let ab_h = ab_core.last_processed_height().await.unwrap();
            let ab = finalize(&ab_core, pref, &ab_signer).await;
            advance_processed_height(&ab_core, ab_h + RESERVATION_MAX_AGE_BLOCKS - 1).await;
            ab_core.abandon_transaction(&ab).await;
            let rebuilt = try_finalize(&ab_core, pref, &ab_signer)
                .await
                .expect("below-bound abandon releases");
            ab_core.abandon_transaction(&rebuilt).await;

            // At/past bound: refuses with StaleReservation, releases owner-guarded for rebuild,
            // and a late abandon of the stale handle cannot clobber the rebuild's reservation.
            let (at_core, at_signer) = accepting_core(std_type).await;
            let at_h = at_core.last_processed_height().await.unwrap();
            let aged = finalize(&at_core, pref, &at_signer).await;
            advance_processed_height(&at_core, at_h + RESERVATION_MAX_AGE_BLOCKS).await;
            assert!(matches!(
                at_core.broadcast_finalized_transaction(&aged).await,
                Err(PlatformWalletError::StaleReservation)
            ));
            let rebuilt = try_finalize(&at_core, pref, &at_signer)
                .await
                .expect("stale refusal releases owner-guarded");
            at_core.abandon_transaction(&aged).await;
            assert!(try_finalize(&at_core, pref, &at_signer).await.is_err());
            at_core.abandon_transaction(&rebuilt).await;
        }
    }

    #[tokio::test]
    async fn guarded_dispatch_rechecks_age_at_dispatch() {
        let (core, signer) = accepting_core(StandardAccountType::BIP44Account).await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;

        assert!(matches!(
            core.dispatch_unexpired(finalized.reservation_height(), finalized.transaction())
                .await,
            GuardedDispatch::Sent(Ok(_))
        ));

        advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS + 2).await;
        assert!(matches!(
            core.dispatch_unexpired(finalized.reservation_height(), finalized.transaction())
                .await,
            GuardedDispatch::Stale
        ));
        core.abandon_transaction(&finalized).await;
    }

    #[tokio::test]
    async fn in_broadcast_pin_blocks_reselection_and_hands_off_to_pending_fence() {
        let (core, signer, entered, release) = gated_core().await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let fenced = finalized.transaction().input[0].previous_output;

        advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS - 1).await;
        let dispatcher = tokio::spawn({
            let core = core.clone();
            async move { core.broadcast_finalized_transaction(&finalized).await }
        });
        entered.notified().await;

        advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS + 48).await;
        assert_eq!(
            expect_mid_broadcast(
                try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
                "mid-dispatch reservation sweep must be refused",
            ),
            fenced
        );

        release.notify_one();
        assert!(dispatcher.await.expect("dispatcher").is_ok());

        // Pin lifted, pending-spend fence holds until observed spent.
        expect_mid_broadcast(
            try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
            "input stays fenced after broadcast returns",
        );
    }

    #[tokio::test]
    async fn fence_survives_catch_up_and_elapsed_time_and_releases_on_observed_spend() {
        let (core, signer) = accepting_core(StandardAccountType::BIP44Account).await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let sent_tx = finalized.transaction().clone();
        let fenced = sent_tx.input[0].previous_output;

        assert!(core
            .broadcast_finalized_transaction(&finalized)
            .await
            .is_ok());

        // Catch-up far past TTL and elapsed-time hook must not retire the fence.
        advance_processed_height(&core, stamped + 17_000).await;
        assert_eq!(
            expect_mid_broadcast(
                try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
                "historical catch-up must not retire fence",
            ),
            fenced
        );
        advance_processed_height(&core, stamped + 517_000).await;
        assert!(core.generation().test_elapse_time_based_release(&fenced));
        assert_eq!(
            expect_mid_broadcast(
                try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
                "elapsed deadline must not retire fence",
            ),
            fenced
        );

        // Observing own spend via SpendObservationHandler releases the fence.
        observe_via_event_handler(&core, observed_spend_event(core.wallet_id(), &sent_tx));
        let rebuilt = try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .expect("own observed spend releases fence");
        core.abandon_transaction(&rebuilt).await;
    }

    #[tokio::test]
    async fn observing_a_competing_spend_releases_the_fence() {
        let (core, signer) = accepting_core(StandardAccountType::BIP44Account).await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let fenced = finalized.transaction().input[0].previous_output;

        assert!(core
            .broadcast_finalized_transaction(&finalized)
            .await
            .is_ok());
        advance_processed_height(&core, stamped + 17_000).await;
        expect_mid_broadcast(
            try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
            "fenced before competing spend",
        );

        let mut competing = finalized.transaction().clone();
        competing.lock_time += 1;
        assert_ne!(competing.txid(), finalized.transaction().txid());
        observe_via_event_handler(&core, observed_spend_event(core.wallet_id(), &competing));

        let rebuilt = try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .expect("competing spend releases fence");
        assert_eq!(rebuilt.transaction().input[0].previous_output, fenced);
        core.abandon_transaction(&rebuilt).await;
    }

    #[tokio::test]
    async fn wallets_map_write_in_flight_does_not_cost_spend_observation() {
        let (core, signer) = accepting_core(StandardAccountType::BIP44Account).await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let sent_tx = finalized.transaction().clone();

        assert!(core
            .broadcast_finalized_transaction(&finalized)
            .await
            .is_ok());
        advance_processed_height(&core, stamped + 17_000).await;
        expect_mid_broadcast(
            try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
            "fenced before observation",
        );

        let map = wallets_map(&[&core]);
        let handler = SpendObservationHandler::new(&map);
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let map_for_writer = Arc::clone(&map);
        let writer = std::thread::spawn(move || {
            let mut parked = false;
            map_for_writer.rcu(|current| {
                if !parked {
                    parked = true;
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                }
                Arc::clone(current)
            });
        });
        entered_rx.recv().expect("writer parked in rcu");

        handler.on_wallet_event(&observed_spend_event(core.wallet_id(), &sent_tx));
        let rebuilt = try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .expect("ArcSwap read applies observation while writer is parked");

        release_tx.send(()).expect("unpark writer");
        writer.join().expect("writer exits");
        core.abandon_transaction(&rebuilt).await;
    }

    #[tokio::test]
    async fn spend_observation_releases_only_matching_registered_generation() {
        let (core_a, signer_a) = accepting_core(StandardAccountType::BIP44Account).await;
        let (core_b, signer_b) = accepting_core(StandardAccountType::BIP44Account).await;
        assert_ne!(core_a.wallet_id(), core_b.wallet_id());

        let mut sent = Vec::new();
        for (core, signer) in [(&core_a, &signer_a), (&core_b, &signer_b)] {
            let stamped = core.last_processed_height().await.unwrap();
            let fin = finalize(core, AccountTypePreference::BIP44, signer).await;
            sent.push(fin.transaction().clone());
            assert!(core.broadcast_finalized_transaction(&fin).await.is_ok());
            advance_processed_height(core, stamped + 17_000).await;
            expect_mid_broadcast(
                try_finalize(core, AccountTypePreference::BIP44, signer).await,
                "fenced",
            );
        }

        let map = wallets_map(&[&core_a, &core_b]);
        let handler = SpendObservationHandler::new(&map);

        // Unregistered wallet id releases nothing.
        handler.on_wallet_event(&observed_spend_event([0xEE; 32], &sent[0]));
        for (core, signer) in [(&core_a, &signer_a), (&core_b, &signer_b)] {
            expect_mid_broadcast(
                try_finalize(core, AccountTypePreference::BIP44, signer).await,
                "unregistered wallet id releases no fence",
            );
        }

        // Wallet A's event releases A while B stays fenced.
        handler.on_wallet_event(&observed_spend_event(core_a.wallet_id(), &sent[0]));
        let rebuilt = try_finalize(&core_a, AccountTypePreference::BIP44, &signer_a)
            .await
            .expect("matching wallet fence released");
        core_a.abandon_transaction(&rebuilt).await;
        expect_mid_broadcast(
            try_finalize(&core_b, AccountTypePreference::BIP44, &signer_b).await,
            "other wallet's fence must stand",
        );
    }

    #[tokio::test]
    async fn cancelled_dispatch_keeps_fence_across_catch_up_until_observed_spend() {
        let (core, signer, entered, _release) = gated_core().await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;
        let fenced = finalized.transaction().input[0].previous_output;

        let dispatcher = tokio::spawn({
            let core = core.clone();
            async move { core.broadcast_finalized_transaction(&finalized).await }
        });
        entered.notified().await;
        advance_processed_height(&core, stamped + 17_000).await;

        dispatcher.abort();
        assert!(dispatcher.await.is_err_and(|e| e.is_cancelled()));

        assert_eq!(
            expect_mid_broadcast(
                try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
                "cancelled dispatch stays fenced",
            ),
            fenced
        );
        assert!(core.generation().test_elapse_time_based_release(&fenced));
        expect_mid_broadcast(
            try_finalize(&core, AccountTypePreference::BIP44, &signer).await,
            "elapsed time does not clear cancelled dispatch fence",
        );

        core.generation().observe_spent([fenced]);
        let rebuilt = try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .expect("observed spend releases cancelled dispatch fence");
        core.abandon_transaction(&rebuilt).await;
    }

    #[tokio::test]
    async fn definitively_rejected_dispatch_installs_no_fence() {
        let (core, signer) = funded_core(
            StandardAccountType::BIP44Account,
            Arc::new(RejectFirstBroadcaster::new()),
        )
        .await;
        let finalized = finalize(&core, AccountTypePreference::BIP44, &signer).await;

        assert!(matches!(
            core.broadcast_finalized_transaction(&finalized).await,
            Err(PlatformWalletError::TransactionBroadcast(_))
        ));
        let rebuilt = try_finalize(&core, AccountTypePreference::BIP44, &signer)
            .await
            .expect("rejected send releases reservation and installs no fence");
        core.abandon_transaction(&rebuilt).await;
    }
}
