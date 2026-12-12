use std::sync::Arc;

use super::GuardedDispatch;
use dashcore::{Address as DashAddress, Network, Transaction};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::Signer;
use key_wallet::wallet::managed_wallet_info::coin_selection::SelectionStrategy;
use key_wallet::wallet::managed_wallet_info::transaction_builder::TransactionBuilder;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::broadcaster::TransactionBroadcaster;
use crate::test_support::{
    funded_wallet_manager, AlwaysMaybeSentBroadcaster, AlwaysOkBroadcaster, RejectFirstBroadcaster,
    WalletSigner,
};
use crate::wallet::core::{CoreWallet, SpendObservationHandler};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS;
use crate::{PlatformWalletError, SignedCoreTransaction};

async fn funded_core_wallet<B: TransactionBroadcaster>(
    account_type: StandardAccountType,
    broadcaster: Arc<B>,
) -> (CoreWallet<B>, WalletSigner, Vec<(DashAddress, u64)>) {
    let (wallet_manager, wallet_id, balance, signer) = funded_wallet_manager(account_type).await;

    let sdk = Arc::new(dash_sdk::Sdk::new_mock());
    let core = CoreWallet::new(sdk, wallet_manager, wallet_id, broadcaster, balance);

    let recipient = DashAddress::dummy(Network::Testnet, 42);
    let outputs = vec![(recipient, 1_000_000u64)];

    (core, signer, outputs)
}

async fn build_signed_tx<B: TransactionBroadcaster, S: Signer>(
    core: &CoreWallet<B>,
    account_type: StandardAccountType,
    account_index: u32,
    outputs: &[(DashAddress, u64)],
    signer: &S,
) -> Result<Transaction, PlatformWalletError> {
    let mut wm = core.wallet_manager.write().await;
    let (wallet, info) = wm.get_wallet_and_info_mut(&core.wallet_id()).unwrap();

    let current_height = info.core_wallet.synced_height();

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

    let mut builder = TransactionBuilder::new()
        .set_current_height(current_height)
        .set_selection_strategy(SelectionStrategy::LargestFirst)
        .add_funding(managed_account, account);
    for (addr, amount) in outputs {
        builder = builder.add_output(addr, *amount);
    }

    let (tx, _fee) = builder
        .build_signed(signer, |addr| {
            managed_account.address_derivation_path(&addr)
        })
        .await
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?;
    Ok(tx)
}

async fn finalize_tx<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    account_type: AccountTypePreference,
    outputs: &[(DashAddress, u64)],
    signer: &WalletSigner,
) -> SignedCoreTransaction {
    try_finalize_tx(core, account_type, outputs, signer)
        .await
        .unwrap()
}

async fn try_finalize_tx<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    account_type: AccountTypePreference,
    outputs: &[(DashAddress, u64)],
    signer: &WalletSigner,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let mut builder = TransactionBuilder::new();
    for (addr, amount) in outputs {
        builder = builder.add_output(addr, *amount);
    }
    core.finalize_transaction(builder, &[account_type], 0, signer)
        .await
}

async fn advance_processed_height<B: TransactionBroadcaster>(core: &CoreWallet<B>, height: u32) {
    let mut wm = core.wallet_manager.write().await;
    let (_, info) = wm.get_wallet_and_info_mut(&core.wallet_id()).unwrap();
    info.core_wallet.update_last_processed_height(height);
}

#[tokio::test]
async fn fresh_finalized_handle_broadcasts() {
    for account_type in [AccountTypePreference::BIP44, AccountTypePreference::BIP32] {
        let (core, signer, outputs) = funded_core_wallet(
            account_type_standard(account_type),
            Arc::new(AlwaysOkBroadcaster),
        )
        .await;
        let finalized = finalize_tx(&core, account_type, &outputs, &signer).await;
        let sent = core.broadcast_finalized_transaction(&finalized).await;
        assert!(
            sent.is_ok(),
            "a fresh handle must broadcast for {account_type:?}, got {sent:?}"
        );
    }
}

#[tokio::test]
async fn aged_finalized_handle_refusal_releases_for_rebuild() {
    for account_type in [AccountTypePreference::BIP44, AccountTypePreference::BIP32] {
        let (core, signer, outputs) = funded_core_wallet(
            account_type_standard(account_type),
            Arc::new(AlwaysOkBroadcaster),
        )
        .await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize_tx(&core, account_type, &outputs, &signer).await;

        advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS + 2).await;

        let sent = core.broadcast_finalized_transaction(&finalized).await;
        std::assert_matches!(
            sent,
            Err(PlatformWalletError::StaleReservation),
            "an aged handle must refuse with StaleReservation for \
             {account_type:?}, got {sent:?}"
        );

        let rebuilt = try_finalize_tx(&core, account_type, &outputs, &signer).await;
        let rebuilt = rebuilt.unwrap_or_else(|error| {
            panic!(
                "the stale refusal must release the still-owned reservation \
                 so a rebuild succeeds for {account_type:?}, got {error:?}"
            )
        });

        core.abandon_transaction(&finalized).await;
        let competing = try_finalize_tx(&core, account_type, &outputs, &signer).await;
        assert!(
            competing.is_err(),
            "abandoning the consumed stale handle must not free the \
             rebuild's reservation for {account_type:?}, got a successful \
             competing finalize"
        );
        core.abandon_transaction(&rebuilt).await;
    }
}

#[tokio::test]
async fn guarded_dispatch_rechecks_age_at_dispatch() {
    let (core, signer, outputs) = funded_core_wallet(
        account_type_standard(AccountTypePreference::BIP44),
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;

    let fresh = core
        .dispatch_unexpired(finalized.reservation_height(), finalized.transaction())
        .await;
    assert!(matches!(fresh, GuardedDispatch::Sent(Ok(_))));

    advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS + 2).await;
    let stale = core
        .dispatch_unexpired(finalized.reservation_height(), finalized.transaction())
        .await;
    assert!(matches!(stale, GuardedDispatch::Stale));

    core.abandon_transaction(&finalized).await;
}

#[tokio::test]
async fn below_bound_finalized_handle_abandon_releases() {
    for account_type in [AccountTypePreference::BIP44, AccountTypePreference::BIP32] {
        let (core, signer, outputs) = funded_core_wallet(
            account_type_standard(account_type),
            Arc::new(AlwaysOkBroadcaster),
        )
        .await;
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize_tx(&core, account_type, &outputs, &signer).await;

        advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS - 1).await;

        core.abandon_transaction(&finalized).await;

        let rebuilt = try_finalize_tx(&core, account_type, &outputs, &signer).await;
        assert!(
            rebuilt.is_ok(),
            "below-bound abandon must release the input so a rebuild reselects \
             it for {account_type:?}, got {rebuilt:?}"
        );
        core.abandon_transaction(&rebuilt.unwrap()).await;
    }
}

#[tokio::test]
async fn finalized_handle_age_guard_boundary_is_exact() {
    for account_type in [AccountTypePreference::BIP44, AccountTypePreference::BIP32] {
        let (below_core, below_signer, below_outputs) = funded_core_wallet(
            account_type_standard(account_type),
            Arc::new(AlwaysOkBroadcaster),
        )
        .await;
        let below_stamped = below_core.last_processed_height().await.unwrap();
        let below = finalize_tx(&below_core, account_type, &below_outputs, &below_signer).await;
        advance_processed_height(&below_core, below_stamped + RESERVATION_MAX_AGE_BLOCKS - 1).await;
        assert!(
            below_core
                .broadcast_finalized_transaction(&below)
                .await
                .is_ok(),
            "one block below the bound must still broadcast ({account_type:?})"
        );

        let (at_core, at_signer, at_outputs) = funded_core_wallet(
            account_type_standard(account_type),
            Arc::new(AlwaysOkBroadcaster),
        )
        .await;
        let at_stamped = at_core.last_processed_height().await.unwrap();
        let at = finalize_tx(&at_core, account_type, &at_outputs, &at_signer).await;
        advance_processed_height(&at_core, at_stamped + RESERVATION_MAX_AGE_BLOCKS).await;
        std::assert_matches!(
            at_core.broadcast_finalized_transaction(&at).await,
            Err(PlatformWalletError::StaleReservation),
            "exactly at the bound must refuse with StaleReservation ({account_type:?})"
        );
    }
}

fn account_type_standard(account_type: AccountTypePreference) -> StandardAccountType {
    match account_type {
        AccountTypePreference::BIP44 => StandardAccountType::BIP44Account,
        AccountTypePreference::BIP32 => StandardAccountType::BIP32Account,
        other => {
            unreachable!("only standard-account funding is exercised by these tests: {other:?}")
        }
    }
}

/// A broadcaster that models the pre-submission suspension window of the
/// production broadcasters: `broadcast` parks between two barriers, so the
/// test can interleave catch-up and a competing build while the dispatch
/// is provably mid-await (freshness already checked, guard already
/// dropped, pin held).
struct GatedBroadcaster {
    entered: Arc<tokio::sync::Barrier>,
    release: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for GatedBroadcaster {
    async fn broadcast(
        &self,
        transaction: &Transaction,
    ) -> Result<dashcore::Txid, crate::broadcaster::BroadcastError> {
        self.entered.wait().await;
        self.release.wait().await;
        Ok(transaction.txid())
    }
}

fn spend_event<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    tx: &Transaction,
) -> key_wallet_manager::WalletEvent {
    crate::test_support::observed_spend_event(core.wallet_id(), tx)
}

fn platform_wallet_sharing<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
) -> Arc<crate::wallet::PlatformWallet> {
    let spv = Arc::new(crate::spv::SpvRuntime::new(
        Arc::clone(&core.wallet_manager),
        Arc::new(crate::events::PlatformEventManager::new(Vec::new())),
    ));
    Arc::new(crate::wallet::PlatformWallet::new(
        Arc::clone(&core.sdk),
        core.wallet_id(),
        Arc::clone(&core.wallet_manager),
        Arc::clone(core.generation()),
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(crate::test_support::NoopTestPersister)
            as Arc<dyn crate::changeset::PlatformWalletPersistence>,
        Arc::new(crate::broadcaster::SpvBroadcaster::new(spv)),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        crate::changeset::DurableCursors::default(),
    ))
}

fn wallets_map<B: TransactionBroadcaster>(
    cores: &[&CoreWallet<B>],
) -> Arc<arc_swap::ArcSwap<std::collections::BTreeMap<WalletId, Arc<crate::wallet::PlatformWallet>>>>
{
    Arc::new(arc_swap::ArcSwap::from_pointee(
        cores
            .iter()
            .map(|core| (core.wallet_id(), platform_wallet_sharing(core)))
            .collect(),
    ))
}

fn observe_via_event_handler<B: TransactionBroadcaster>(
    core: &CoreWallet<B>,
    event: key_wallet_manager::WalletEvent,
) {
    assert!(!crate::wallet::core::spend_observer::observed_spends(&event).is_empty());
    let handler = SpendObservationHandler::new(wallets_map(&[core]));
    dash_spv::EventHandler::on_wallet_event(&handler, &event);
}

fn expect_mid_broadcast(
    result: Result<SignedCoreTransaction, PlatformWalletError>,
    context: &str,
) -> dashcore::OutPoint {
    match result {
        Err(PlatformWalletError::InputMidBroadcast { outpoint }) => outpoint,
        other => panic!("{context}, got {other:?}"),
    }
}

#[tokio::test]
async fn in_broadcast_pin_blocks_reselection_until_dispatch_returns() {
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(GatedBroadcaster {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let fenced = finalized.transaction().input[0].previous_output;

    advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS - 1).await;
    let dispatcher = tokio::spawn({
        let core = core.clone();
        async move { core.broadcast_finalized_transaction(&finalized).await }
    });
    entered.wait().await;

    advance_processed_height(&core, stamped + RESERVATION_MAX_AGE_BLOCKS + 48).await;
    let racing = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    assert_eq!(
        expect_mid_broadcast(
            racing,
            "a build that swept a mid-dispatch reservation must be refused"
        ),
        fenced
    );

    release.wait().await;
    let sent = dispatcher.await.unwrap();
    assert!(
        sent.is_ok(),
        "the pinned dispatch itself must complete, got {sent:?}"
    );

    let still_fenced =
        try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    expect_mid_broadcast(
        still_fenced,
        "the broadcaster returning is not the spend being observed, so the \
         input must stay fenced",
    );
}

#[tokio::test]
async fn fence_survives_a_full_historical_catch_up_advance() {
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let fenced = finalized.transaction().input[0].previous_output;

    assert!(core
        .broadcast_finalized_transaction(&finalized)
        .await
        .is_ok());

    let caught_up = stamped + 17_000;
    advance_processed_height(&core, caught_up).await;

    let racing = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    assert_eq!(
        expect_mid_broadcast(
            racing,
            "historical catch-up must not retire a fence: those blocks predate \
             the transaction and are not evidence it was seen or dropped"
        ),
        fenced,
    );

    advance_processed_height(&core, caught_up + 500_000).await;
    expect_mid_broadcast(
        try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
        "no quantity of elapsed height may retire the fence",
    );

    core.generation().observe_spent([fenced]);
    let after = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let after = after
        .unwrap_or_else(|error| panic!("an observed spend must release the fence, got {error:?}"));
    core.abandon_transaction(&after).await;
}

#[tokio::test]
async fn observing_the_dispatched_transaction_releases_the_fence() {
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let sent_tx = finalized.transaction().clone();
    let fenced = sent_tx.input[0].previous_output;

    assert!(core
        .broadcast_finalized_transaction(&finalized)
        .await
        .is_ok());

    // Catch-up past key-wallet's 24-block reservation TTL, so the funding
    // reservation is swept and the input is back in the selectable pool.
    // That is the window the fence exists for — without it the reservation,
    // not the fence, is what refuses the competing build, and this test
    // would pass without exercising the fence at all.
    advance_processed_height(&core, stamped + 17_000).await;
    assert_eq!(
        expect_mid_broadcast(
            try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
            "the dispatched input must be fenced before the spend is observed",
        ),
        fenced,
    );

    observe_via_event_handler(&core, spend_event(&core, &sent_tx));

    let after = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let after = after.unwrap_or_else(|error| {
        panic!("observing the dispatch's own spend must release the fence, got {error:?}")
    });
    core.abandon_transaction(&after).await;
}

#[tokio::test]
async fn observing_a_competing_spend_releases_the_fence() {
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let fenced = finalized.transaction().input[0].previous_output;

    assert!(core
        .broadcast_finalized_transaction(&finalized)
        .await
        .is_ok());

    advance_processed_height(&core, stamped + 17_000).await;
    expect_mid_broadcast(
        try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
        "the dispatched input must be fenced before any spend is observed",
    );

    let mut competing = finalized.transaction().clone();
    competing.lock_time = finalized.transaction().lock_time + 1;
    assert_ne!(competing.txid(), finalized.transaction().txid());

    observe_via_event_handler(&core, spend_event(&core, &competing));

    let after = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let after = after.unwrap_or_else(|error| {
        panic!("a competing spend must also release the fence, got {error:?}")
    });
    assert_eq!(after.transaction().input[0].previous_output, fenced);
    core.abandon_transaction(&after).await;
}

#[tokio::test]
async fn a_wallets_map_write_in_flight_does_not_cost_a_spend_observation() {
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let sent_tx = finalized.transaction().clone();

    assert!(core
        .broadcast_finalized_transaction(&finalized)
        .await
        .is_ok());

    advance_processed_height(&core, stamped + 17_000).await;
    expect_mid_broadcast(
        try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
        "the dispatched input must be fenced before any spend is observed",
    );

    let map = wallets_map(&[&core]);
    let handler = SpendObservationHandler::new(Arc::clone(&map));

    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let map_for_writer = Arc::clone(&map);
    let writer = std::thread::spawn(move || {
        // `rcu` re-runs its closure if the compare-and-swap loses, so the
        // release must be waited on ONCE: a second `recv()` would block
        // forever on a channel the test only sends to once, and
        // `writer.join()` below would hang the suite instead of failing
        // it. Nothing else writes this map today, so the retry is latent
        // — which is exactly why it must not be able to wedge the test.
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
    entered_rx
        .recv()
        .expect("the writer must reach its rcu closure");

    dash_spv::EventHandler::on_wallet_event(&handler, &spend_event(&core, &sent_tx));

    let after = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let after = after.unwrap_or_else(|error| {
        panic!(
            "an observation delivered while a wallets-map write was in \
             flight must still release the fence: {error:?}"
        )
    });

    release_tx.send(()).unwrap();
    writer.join().unwrap();

    core.abandon_transaction(&after).await;
}

#[tokio::test]
async fn spend_observation_releases_only_the_matching_registered_generation() {
    let (core_a, signer_a, outputs_a) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let (core_b, signer_b, outputs_b) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    assert_ne!(core_a.wallet_id(), core_b.wallet_id());

    let mut sent = Vec::new();
    for (core, signer, outputs) in [
        (&core_a, &signer_a, &outputs_a),
        (&core_b, &signer_b, &outputs_b),
    ] {
        let stamped = core.last_processed_height().await.unwrap();
        let finalized = finalize_tx(core, AccountTypePreference::BIP44, outputs, signer).await;
        sent.push(finalized.transaction().clone());
        assert!(core
            .broadcast_finalized_transaction(&finalized)
            .await
            .is_ok());
        advance_processed_height(core, stamped + 17_000).await;
        expect_mid_broadcast(
            try_finalize_tx(core, AccountTypePreference::BIP44, outputs, signer).await,
            "the dispatched input must be fenced before any spend is observed",
        );
    }

    let handler = SpendObservationHandler::new(wallets_map(&[&core_a, &core_b]));

    let mut foreign = spend_event(&core_a, &sent[0]);
    match &mut foreign {
        key_wallet_manager::WalletEvent::TransactionDetected { wallet_id, .. } => {
            *wallet_id = [0xEE; 32];
        }
        other => unreachable!("the fixture builds TransactionDetected, got {other:?}"),
    }
    dash_spv::EventHandler::on_wallet_event(&handler, &foreign);
    for (core, signer, outputs) in [
        (&core_a, &signer_a, &outputs_a),
        (&core_b, &signer_b, &outputs_b),
    ] {
        expect_mid_broadcast(
            try_finalize_tx(core, AccountTypePreference::BIP44, outputs, signer).await,
            "an event for an unregistered wallet must release no fence",
        );
    }

    dash_spv::EventHandler::on_wallet_event(&handler, &spend_event(&core_a, &sent[0]));
    let rebuilt = try_finalize_tx(&core_a, AccountTypePreference::BIP44, &outputs_a, &signer_a)
        .await
        .unwrap_or_else(|error| panic!("the matching wallet's fence must release, got {error:?}"));
    core_a.abandon_transaction(&rebuilt).await;
    expect_mid_broadcast(
        try_finalize_tx(&core_b, AccountTypePreference::BIP44, &outputs_b, &signer_b).await,
        "the other registered wallet's fence must stand",
    );
}

#[tokio::test]
async fn an_elapsed_deadline_cannot_retire_the_fence_a_spend_still_needs() {
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(AlwaysOkBroadcaster),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let fenced = finalized.transaction().input[0].previous_output;

    assert!(core
        .broadcast_finalized_transaction(&finalized)
        .await
        .is_ok());

    advance_processed_height(&core, stamped + 17_000).await;
    expect_mid_broadcast(
        try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
        "chain progress must not retire the fence",
    );

    assert!(core.generation().test_elapse_time_based_release(&fenced));

    assert_eq!(
        expect_mid_broadcast(
            try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
            "an elapsed deadline must not hand back an input whose transaction \
             may still be on the wire — the old backstop let this build sign a \
             conflicting spend of it",
        ),
        fenced,
    );

    core.generation().observe_spent([fenced]);
    let after = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let after = after
        .unwrap_or_else(|error| panic!("an observed spend must release the fence, got {error:?}"));
    core.abandon_transaction(&after).await;
}

#[tokio::test]
async fn cancelled_dispatch_keeps_its_fence_across_catch_up() {
    let entered = Arc::new(tokio::sync::Barrier::new(2));
    let release = Arc::new(tokio::sync::Barrier::new(2));
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(GatedBroadcaster {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        }),
    )
    .await;
    let stamped = core.last_processed_height().await.unwrap();
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let fenced = finalized.transaction().input[0].previous_output;

    let dispatcher = tokio::spawn({
        let core = core.clone();
        async move { core.broadcast_finalized_transaction(&finalized).await }
    });
    entered.wait().await;

    advance_processed_height(&core, stamped + 17_000).await;

    dispatcher.abort();
    let cancelled = dispatcher.await;
    assert!(cancelled.is_err_and(|error| error.is_cancelled()));

    assert_eq!(
        expect_mid_broadcast(
            try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
            "a cancelled dispatch may have reached the network, so its fence \
             must survive — including across catch-up"
        ),
        fenced,
    );

    assert!(core.generation().test_elapse_time_based_release(&fenced));
    expect_mid_broadcast(
        try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await,
        "cancellation says nothing about what reached the network, so no \
         elapsed deadline may hand the input back",
    );

    core.generation().observe_spent([fenced]);
    let after = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let after = after.unwrap_or_else(|error| {
        panic!("an observed spend must release a cancelled dispatch's fence, got {error:?}")
    });
    core.abandon_transaction(&after).await;
}

#[tokio::test]
async fn definitively_rejected_dispatch_installs_no_fence() {
    let (core, signer, outputs) = funded_core_wallet(
        StandardAccountType::BIP44Account,
        Arc::new(RejectFirstBroadcaster::new()),
    )
    .await;
    let finalized = finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;

    let sent = core.broadcast_finalized_transaction(&finalized).await;
    std::assert_matches!(
        sent,
        Err(PlatformWalletError::TransactionBroadcast(_)),
        "the fixture must reject the first send, got {sent:?}"
    );

    let rebuilt = try_finalize_tx(&core, AccountTypePreference::BIP44, &outputs, &signer).await;
    let rebuilt = rebuilt.unwrap_or_else(|error| {
        panic!("a definitively rejected send must leave its inputs free, got {error:?}")
    });
    core.abandon_transaction(&rebuilt).await;
}

#[tokio::test]
async fn broadcast_releases_reservation_on_rejection() {
    for account_type in [
        StandardAccountType::BIP44Account,
        StandardAccountType::BIP32Account,
    ] {
        let broadcaster = Arc::new(RejectFirstBroadcaster::new());
        let (core, signer, outputs) = funded_core_wallet(account_type, broadcaster).await;

        let tx = build_signed_tx(&core, account_type, 0, &outputs, &signer)
            .await
            .unwrap();
        let first = core
            .broadcast_transaction_releasing_reservation(account_type, 0, &tx)
            .await;
        std::assert_matches!(
            first,
            Err(PlatformWalletError::TransactionBroadcast(_)),
            "first broadcast should surface the rejection for {account_type:?}, got {first:?}"
        );

        let retry_tx = build_signed_tx(&core, account_type, 0, &outputs, &signer).await;
        assert!(
            retry_tx.is_ok(),
            "retry build after a released reservation should succeed for \
             {account_type:?}, got {retry_tx:?}"
        );
        let second = core
            .broadcast_transaction_releasing_reservation(account_type, 0, &retry_tx.unwrap())
            .await;
        assert!(
            second.is_ok(),
            "retry broadcast should succeed for {account_type:?}, got {second:?}"
        );
    }
}

#[tokio::test]
async fn broadcast_keeps_reservation_on_ambiguous_failure() {
    for account_type in [
        StandardAccountType::BIP44Account,
        StandardAccountType::BIP32Account,
    ] {
        let broadcaster = Arc::new(AlwaysMaybeSentBroadcaster);
        let (core, signer, outputs) = funded_core_wallet(account_type, broadcaster).await;

        let tx = build_signed_tx(&core, account_type, 0, &outputs, &signer)
            .await
            .unwrap();
        let first = core
            .broadcast_transaction_releasing_reservation(account_type, 0, &tx)
            .await;
        std::assert_matches!(
            first,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_)),
            "first broadcast should surface the ambiguous failure for \
             {account_type:?}, got {first:?}"
        );

        let second = build_signed_tx(&core, account_type, 0, &outputs, &signer).await;
        std::assert_matches!(
            second,
            Err(PlatformWalletError::TransactionBuild(_)),
            "retry build must fail with the reservation kept for \
             {account_type:?}, got {second:?}"
        );
    }
}
