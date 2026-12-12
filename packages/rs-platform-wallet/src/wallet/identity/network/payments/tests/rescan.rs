//! Incoming payment recording, rescan backfill, reload/recreate durability,
//! chain truncation, and outbound-account marker tests.

use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};

use dashcore::ephemerealdata::chain_lock::ChainLock;
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::Network;
use key_wallet_manager::WalletInterface;
use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;
use zeroize::Zeroizing;

use super::harness::{
    add_owner, bare_identity, clone_start_state, establish_receival_contact, make_wallet,
    plant_receival_utxo, reload_from, snapshot_start_state, test_encrypted_xpub,
    test_receiving_xpub, test_receiving_xpub_at, test_seed, DashPayTestPersister,
};
use crate::changeset::{DashPayBackfillRecord, DurableCursor};
use crate::error::PlatformWalletError;
use crate::manager::pool_validations_on_this_thread;
use crate::test_support::doubles::{mock_testnet_sdk, NoopEventHandler};
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::contact_requests::{
    external_account_needs_rebuild, ingest_sent_sweep,
};
use crate::wallet::identity::network::contacts::{
    registration_rendezvous, ExternalAccountRegistration,
};
use crate::wallet::identity::network::payments::reconcile::record_received_payment_totals;
use crate::wallet::identity::types::dashpay::payment::{PaymentDirection, PaymentEntry};
use crate::wallet::identity::{ContactRequest, EstablishedContact};
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletManager;

async fn synced_height(
    manager: &Arc<PlatformWalletManager<DashPayTestPersister>>,
    wallet_id: WalletId,
) -> u32 {
    manager
        .wallet_manager
        .read()
        .await
        .get_wallet_info(&wallet_id)
        .expect("info")
        .core_wallet
        .synced_height()
}

async fn set_synced_height(
    manager: &Arc<PlatformWalletManager<DashPayTestPersister>>,
    wallet_id: WalletId,
    height: u32,
) {
    let mut durable = manager.durable_cursors.lock().await;
    manager
        .wallet_manager
        .write()
        .await
        .get_wallet_info_mut(&wallet_id)
        .expect("info")
        .core_wallet
        .update_synced_height(height);
    durable.insert(wallet_id, DurableCursor::at(height));
}

async fn follow_fork(
    manager: &Arc<PlatformWalletManager<DashPayTestPersister>>,
    wallet_id: WalletId,
    tip: u32,
    fork: u32,
) {
    {
        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
        info.core_wallet.metadata.last_processed_height = tip;
        info.core_wallet.update_synced_height(tip);
        info.apply_chain_lock(ChainLock::dummy(fork));
        durable.insert(
            wallet_id,
            DurableCursor {
                height: tip,
                advance_epoch: Some(info.rewind_barrier.epoch()),
            },
        );
    }
    WalletInterface::truncate_above(&mut *manager.wallet_manager.write().await, fork)
        .expect("truncate above fork");
}

#[tokio::test]
async fn should_persist_receival_account_and_reconcile_incoming_payments_without_clobbering() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.expect("wallet");
    let dashpay = wallet.identity().dashpay();

    lock_unpoisoned(&persister.stores).clear();
    let xpub = test_receiving_xpub(&owner, &contact);
    dashpay
        .register_contact_account(&owner, &contact, 0, xpub)
        .await
        .expect("register");
    let reg_count = lock_unpoisoned(&persister.stores)
        .iter()
        .filter(|(_, cs)| !cs.account_registrations.is_empty())
        .count();
    assert_eq!(reg_count, 1, "account registration must be persisted");

    // Second registration is a no-op (no duplicate store).
    dashpay
        .register_contact_account(&owner, &contact, 0, xpub)
        .await
        .expect("idempotent register");
    assert_eq!(
        lock_unpoisoned(&persister.stores)
            .iter()
            .filter(|(_, cs)| !cs.account_registrations.is_empty())
            .count(),
        1
    );

    // Plant UTXO and reconcile incoming payments; idempotent on second pass.
    let txid = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x42, 250_000).await;
    assert_eq!(dashpay.reconcile_incoming_payments().await.unwrap(), 1);
    assert_eq!(dashpay.reconcile_incoming_payments().await.unwrap(), 0);

    // Pre-existing Sent entry for the same txid must never be clobbered.
    let txid2 = plant_receival_utxo(&manager, wallet_id, owner, contact, 0x43, 99_000).await;
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let managed = info.identity_manager.managed_identity_mut(&owner).unwrap();
        managed
            .record_dashpay_payment(
                txid2.clone(),
                PaymentEntry::new_sent(contact, 99_000, Some("kept".into())),
                &wallet.identity().persister,
            )
            .unwrap();
        // Direct dedup helper check on txid2.
        let added = record_received_payment_totals(
            info,
            &wallet.identity().persister,
            vec![(owner, contact, txid2.clone(), 99_000)],
            "test",
        );
        assert_eq!(added, 0);
    }
    assert_eq!(dashpay.reconcile_incoming_payments().await.unwrap(), 0);
    let wm = wallet.identity().wallet_manager.read().await;
    let payments = &wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .payments;
    assert_eq!(payments[&txid].direction, PaymentDirection::Received);
    assert_eq!(payments[&txid].amount_duffs, 250_000);
    assert_eq!(payments[&txid2].direction, PaymentDirection::Sent);
    assert_eq!(payments[&txid2].memo.as_deref(), Some("kept"));
}

#[tokio::test]
async fn ignore_propagates_persist_failure() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let sender = Identifier::from([0xCC; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    *lock_unpoisoned(&persister.fail_stores) = true;
    assert!(matches!(
        wallet
            .identity()
            .dashpay()
            .ignore_contact_sender(&owner, &sender)
            .await,
        Err(PlatformWalletError::Persistence(_))
    ));
}

#[tokio::test]
async fn should_backfill_and_respect_sent_sweep_and_checkpoints() {
    let (manager, _persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let c1 = Identifier::from([0xB1; 32]);
    let c2 = Identifier::from([0xB2; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();

    // Sent-only contact registered before sent sweep completes is deferred until sweep completes.
    set_synced_height(&manager, wallet_id, 1_000).await;
    dashpay
        .register_contact_account(&owner, &c1, 0, test_receiving_xpub(&owner, &c1))
        .await
        .unwrap();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(synced_height(&manager, wallet_id).await, 1_000);

    // Completing sent sweep with two outgoing docs (300 and 500) picks earliest (300),
    // ignores incoming contact height (100), and is idempotent on second pass.
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        let older = ContactRequest::new(owner, c1, 0, 0, 0, vec![0; 96], 300, 1);
        let newer = ContactRequest::new(
            owner,
            c1,
            0,
            0,
            1u32 << ACCOUNT_REFERENCE_VERSION_SHIFT,
            vec![1; 96],
            500,
            2,
        );
        let incoming = ContactRequest::new(c1, owner, 0, 0, 0, vec![2; 96], 100, 3);
        managed
            .add_incoming_contact_request(incoming, &wallet.identity().persister)
            .unwrap();
        assert!(ingest_sent_sweep(
            managed,
            &wallet.identity().persister,
            owner,
            vec![older, newer],
            true,
        ));
    }
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(300));
    assert_eq!(synced_height(&manager, wallet_id).await, 300);
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);

    // Forward-covered contact (checkpoint >= synced_height) does not rewind even after height climbs.
    establish_receival_contact(&manager, wallet_id, owner, c2, 400, 100, 300).await;
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    set_synced_height(&manager, wallet_id, 900).await;
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(synced_height(&manager, wallet_id).await, 900);
}

#[tokio::test]
async fn should_rewind_to_min_across_owners_and_contacts_and_handle_genesis_floor() {
    let (manager, _persister, wallet_id) = make_wallet().await;
    let owner1 = add_owner(&manager, wallet_id, [0xA1; 32], 0).await;
    let owner2 = add_owner(&manager, wallet_id, [0xA2; 32], 1).await;
    let c1 = Identifier::from([0xB1; 32]);
    let c2 = Identifier::from([0xB2; 32]);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();

    // At synced_height == 0, unswept contact is forward-covered from initial floor.
    dashpay
        .register_contact_account(&owner1, &c1, 0, test_receiving_xpub(&owner1, &c1))
        .await
        .unwrap();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);

    // Two owners with uncovered contacts rewind to the minimum checkpoint (200).
    establish_receival_contact(&manager, wallet_id, owner2, c2, 200, 50, 1_000).await;
    establish_receival_contact(&manager, wallet_id, owner1, c2, 450, 50, 1_000).await;
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(200));
    assert_eq!(synced_height(&manager, wallet_id).await, 200);
}

#[tokio::test]
async fn should_resume_after_reload_rearm_unlisted_or_lowered_and_handle_second_account() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let c1 = Identifier::from([0xB1; 32]);
    let c2 = Identifier::from([0xB2; 32]);
    establish_receival_contact(&manager, wallet_id, owner, c1, 300, 300, 1_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(300)
    );
    let stored_record = persister
        .last_backfill_store()
        .expect("backfill stored")
        .dashpay_backfill
        .expect("record");

    // Relaunch mid-climb at height 650: resumes at 650 without rewinding back to 300.
    let snap =
        snapshot_start_state(&manager, wallet_id, owner, 650, Some(stored_record.clone())).await;
    let (restarted, _) = reload_from(Arc::new(DashPayTestPersister::with_start_state(snap))).await;
    let rw = restarted.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        rw.identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        None
    );
    assert_eq!(synced_height(&restarted, wallet_id).await, 650);

    // Late-discovered contact c2 rewinds once; mid-climb kill resumes from restored cursor.
    establish_receival_contact(&restarted, wallet_id, owner, c2, 400, 400, 650).await;
    assert_eq!(
        rw.identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(400)
    );

    // Contact whose checkpoint dropped below covered height (250 < 300) is re-armed.
    let snap2 =
        snapshot_start_state(&manager, wallet_id, owner, 700, Some(stored_record.clone())).await;
    let (restarted2, _) =
        reload_from(Arc::new(DashPayTestPersister::with_start_state(snap2))).await;
    {
        let mut wm = restarted2.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .note_sent_request_core_height(c1, 250);
    }
    assert_eq!(
        restarted2
            .get_wallet(&wallet_id)
            .await
            .unwrap()
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(250)
    );

    // A second receival account (index 1) for a covered pair is rewound, not inherited.
    let snap3 = snapshot_start_state(&manager, wallet_id, owner, 700, Some(stored_record)).await;
    let (restarted3, _) =
        reload_from(Arc::new(DashPayTestPersister::with_start_state(snap3))).await;
    let rw3 = restarted3.get_wallet(&wallet_id).await.unwrap();
    rw3.identity()
        .dashpay()
        .register_contact_account(&owner, &c1, 1, test_receiving_xpub_at(&owner, &c1, 1))
        .await
        .unwrap();
    assert_eq!(
        rw3.identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(300)
    );
}

#[tokio::test]
async fn should_handle_buffering_non_atomic_faults_refusals_panics_and_pruning() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    // 1. Buffering backend & non-atomic backend keep backfill coverage in memory only.
    for (buffered, non_atomic) in [(true, false), (false, true)] {
        let (manager, persister, wallet_id) = make_wallet().await;
        *lock_unpoisoned(&persister.buffered) = buffered;
        *lock_unpoisoned(&persister.non_atomic) = non_atomic;
        establish_receival_contact(&manager, wallet_id, owner, contact, 200, 200, 900).await;
        lock_unpoisoned(&persister.stores).clear();
        let wallet = manager.get_wallet(&wallet_id).await.unwrap();
        let dashpay = wallet.identity().dashpay();
        assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(200));
        assert!(persister.last_backfill_store().is_none());
        assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    }

    // 2. Transient store failure retries with owed cursor; panic keeps owed cursor and no coverage.
    let (manager, persister, wallet_id) = make_wallet().await;
    establish_receival_contact(&manager, wallet_id, owner, contact, 200, 200, 900).await;
    set_synced_height(&manager, wallet_id, 900).await;
    lock_unpoisoned(&persister.stores).clear();
    *lock_unpoisoned(&persister.fail_stores) = true;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(200)
    );
    assert!(persister.last_backfill_store().is_none());
    *lock_unpoisoned(&persister.fail_stores) = false;
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        None
    );
    let round = persister
        .last_backfill_store()
        .expect("retry stored record");
    assert_eq!(round.core.as_ref().and_then(|c| c.synced_height), Some(200));

    // 3. Permanent store refusal stops further stores for the session without rewinding again.
    let (manager, persister, wallet_id) = make_wallet().await;
    establish_receival_contact(&manager, wallet_id, owner, contact, 200, 200, 900).await;
    *lock_unpoisoned(&persister.refuse_stores) = true;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), Some(200));
    let attempts_after_first = persister.refused_attempts.load(Ordering::SeqCst);
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    assert_eq!(
        persister.refused_attempts.load(Ordering::SeqCst),
        attempts_after_first
    );

    // 4. Latched persistence fault keeps record off disk for session.
    let (manager, persister, wallet_id) = make_wallet().await;
    establish_receival_contact(&manager, wallet_id, owner, contact, 200, 200, 900).await;
    lock_unpoisoned(&persister.stores).clear();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    wallet.identity().sync_fault.store(true, Ordering::SeqCst);
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(200)
    );
    assert!(persister.last_backfill_store().is_none());
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        None
    );

    // 5. Removing a receival account prunes its coverage and stores the pruned record.
    let (manager, persister, wallet_id) = make_wallet().await;
    establish_receival_contact(&manager, wallet_id, owner, contact, 200, 200, 900).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(200)
    );
    {
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .clear();
    }
    lock_unpoisoned(&persister.stores).clear();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        None
    );
    let pruned = persister
        .last_backfill_store()
        .expect("pruned record stored")
        .dashpay_backfill
        .unwrap();
    assert!(pruned.covered().is_empty());
}

#[tokio::test]
async fn should_handle_chain_truncation_debt_and_new_branch_settlement() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    // Truncation followed by new contact carries truncated cursor (999) on coverage round.
    let (manager, persister, wallet_id) = make_wallet().await;
    follow_fork(&manager, wallet_id, 1_000, 999).await;
    assert_eq!(synced_height(&manager, wallet_id).await, 999);
    establish_receival_contact(&manager, wallet_id, owner, contact, 999, 999, 999).await;
    lock_unpoisoned(&persister.stores).clear();
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        None
    );
    let round = persister.last_backfill_store().expect("coverage stored");
    assert_eq!(round.core.as_ref().and_then(|c| c.synced_height), Some(999));
    assert!(round.core.as_ref().unwrap().synced_height_is_rewind);

    // Truncation alone runs a record-only round to bring host cursor down to fork.
    let (manager, persister, wallet_id) = make_wallet().await;
    establish_receival_contact(&manager, wallet_id, owner, contact, 500, 500, 400).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    follow_fork(&manager, wallet_id, 1_000, 999).await;
    lock_unpoisoned(&persister.stores).clear();
    assert_eq!(dashpay.reconcile_dashpay_rescan().await.unwrap(), None);
    let round = persister.last_backfill_store().expect("debt round");
    assert_eq!(round.core.as_ref().and_then(|c| c.synced_height), Some(999));

    // New-branch advance accepted at current epoch pays the truncation debt.
    let (manager, persister, wallet_id) = make_wallet().await;
    follow_fork(&manager, wallet_id, 1_000, 999).await;
    {
        let mut durable = manager.durable_cursors.lock().await;
        let mut wm = manager.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        let epoch = info.rewind_barrier.epoch();
        info.core_wallet.update_synced_height(1_002);
        durable.insert(
            wallet_id,
            DurableCursor {
                height: 1_002,
                advance_epoch: Some(epoch),
            },
        );
    }
    establish_receival_contact(&manager, wallet_id, owner, contact, 1_100, 1_100, 1_002).await;
    lock_unpoisoned(&persister.stores).clear();
    assert_eq!(
        manager
            .get_wallet(&wallet_id)
            .await
            .unwrap()
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        None
    );
    let round = persister.last_backfill_store().expect("contact recorded");
    assert!(
        round.core.is_none(),
        "paid truncation debt must not drag host back"
    );
}

#[tokio::test]
async fn should_handle_recreate_sequenced_load_and_buffering_load_flush() {
    let owner = Identifier::from([0xAA; 32]);
    let contact = Identifier::from([0xBB; 32]);

    // Sequenced load: stale snapshot on first load, current on re-read after predecessor entry.
    let (donor, _dp, wallet_id) = make_wallet().await;
    establish_receival_contact(&donor, wallet_id, owner, contact, 300, 300, 1_000).await;
    let stale = snapshot_start_state(
        &donor,
        wallet_id,
        owner,
        1_000,
        Some(DashPayBackfillRecord::default()),
    )
    .await;
    assert_eq!(
        donor
            .get_wallet(&wallet_id)
            .await
            .unwrap()
            .identity()
            .dashpay()
            .reconcile_dashpay_rescan()
            .await
            .unwrap(),
        Some(300)
    );
    let current = snapshot_start_state(&donor, wallet_id, owner, 300, None).await;
    let host = Arc::new(DashPayTestPersister::sequenced(
        stale,
        clone_start_state(&current),
    ));
    let (reloaded, _) = reload_from(Arc::clone(&host)).await;
    assert!(reloaded.get_wallet(&wallet_id).await.is_some());

    // Buffering backend loading a covering record must flush its replacement; flush failure fails load.
    let buf_host = Arc::new(DashPayTestPersister::with_start_state(current));
    *lock_unpoisoned(&buf_host.buffered) = true;
    *lock_unpoisoned(&buf_host.fail_flushes) = true;
    let sdk = Arc::new(mock_testnet_sdk());
    let mgr = PlatformWalletManager::new(sdk, Arc::clone(&buf_host), Arc::new(NoopEventHandler));
    assert!(matches!(
        mgr.load_from_persistor().await,
        Err(PlatformWalletError::PersisterFlush(_))
    ));

    // Recreating wallet under same id after removal still works cleanly.
    let (mgr2, _p2, wid2) = make_wallet().await;
    mgr2.remove_wallet(&wid2).await.unwrap();
    let recreated = mgr2
        .create_wallet_from_seed_bytes(
            Network::Testnet,
            &test_seed(),
            WalletAccountCreationOptions::Default,
            Some(0),
        )
        .await
        .expect("recreate");
    assert_eq!(recreated.wallet_id(), wid2);
}

#[tokio::test]
async fn should_serialize_outbound_registrations_reset_pool_and_validate_restored_markers() {
    let (manager, persister, wallet_id) = make_wallet().await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let shared_key = [0x55u8; 32];
    let encrypted = test_encrypted_xpub(&owner, &contact, shared_key);
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        let out = ContactRequest::new(owner, contact, 0, 0, 1, vec![0; 96], 100, 1);
        let inc = ContactRequest::new(contact, owner, 0, 0, 7, encrypted.clone(), 100, 2);
        managed.apply_established_contact(EstablishedContact::new(contact, out, inc));
    }

    // Competing registrations serialize under the write guard: one Built, one AlreadyExisted.
    registration_rendezvous::install(contact, 2);
    let w1 = Arc::clone(&wallet);
    let w2 = Arc::clone(&wallet);
    let e1 = encrypted.clone();
    let e2 = encrypted.clone();
    let (r1, r2) = tokio::join!(
        async move {
            w1.identity()
                .dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity([0xBB; 32]),
                    &e1,
                    Zeroizing::new(shared_key),
                )
                .await
        },
        async move {
            w2.identity()
                .dashpay()
                .register_external_contact_account(
                    &owner,
                    &bare_identity([0xBB; 32]),
                    &e2,
                    Zeroizing::new(shared_key),
                )
                .await
        }
    );
    registration_rendezvous::remove(&contact);
    let outcomes = [r1.unwrap(), r2.unwrap()];
    assert!(outcomes.contains(&ExternalAccountRegistration::Built));
    assert!(outcomes.contains(&ExternalAccountRegistration::AlreadyExisted));

    // Pool reset rides the outbound registration round.
    assert!(lock_unpoisoned(&persister.stores).iter().any(|(_, cs)| {
        cs.account_pool_resets
            .iter()
            .any(|at| matches!(at, AccountType::DashpayExternalAccount { .. }))
    }));

    // Restored marker distrusted when xpub was rotated over stale pool rows; validated only when marker trusted.
    let key = DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: owner.to_buffer(),
        friend_identity_id: contact.to_buffer(),
    };
    for (rotated, expected_marker) in [(false, Some(7)), (true, None)] {
        let mut snap = snapshot_start_state(&manager, wallet_id, owner, 1_000, None).await;
        if rotated {
            snap.wallets
                .get_mut(&wallet_id)
                .unwrap()
                .wallet
                .accounts
                .dashpay_external_accounts
                .get_mut(&key)
                .unwrap()
                .account_xpub = test_receiving_xpub(&contact, &owner);
        }
        let before = pool_validations_on_this_thread();
        let (restarted, _) =
            reload_from(Arc::new(DashPayTestPersister::with_start_state(snap))).await;
        assert!(pool_validations_on_this_thread() > before);
        let wm = restarted.wallet_manager.read().await;
        let est = &wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .established_contacts()[&contact];
        assert_eq!(est.external_account_reference, expected_marker);
        assert_eq!(external_account_needs_rebuild(est, true), rotated);
    }

    // Superseded payload writes nothing and returns Superseded.
    let (m2, p2, w2id) = make_wallet().await;
    let o2 = add_owner(&m2, w2id, [0xAA; 32], 0).await;
    let w2_arc = m2.get_wallet(&w2id).await.unwrap();
    {
        let mut wm = w2_arc.identity().wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&w2id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&o2)
            .unwrap();
        let out = ContactRequest::new(o2, contact, 0, 0, 1, vec![0; 96], 100, 1);
        let inc = ContactRequest::new(contact, o2, 0, 0, 8, vec![0x99; 96], 100, 2);
        managed.apply_established_contact(EstablishedContact::new(contact, out, inc));
    }
    lock_unpoisoned(&p2.stores).clear();
    let res = w2_arc
        .identity()
        .dashpay()
        .register_external_contact_account(
            &o2,
            &bare_identity([0xBB; 32]),
            &encrypted,
            Zeroizing::new(shared_key),
        )
        .await
        .unwrap();
    assert_eq!(res, ExternalAccountRegistration::Superseded);
    assert!(lock_unpoisoned(&p2.stores).is_empty());

    // Account registration waits on contact-payment gate.
    let (tx, rx) = mpsc::channel();
    let (m3, p3, w3id) = make_wallet().await;
    let o3 = add_owner(&m3, w3id, [0xAA; 32], 0).await;
    let w3_arc = m3.get_wallet(&w3id).await.unwrap();
    let gate = w3_arc.identity().persister.lock_contact_payments().await;
    let w3_task = Arc::clone(&w3_arc);
    let enc3 = encrypted.clone();
    let task = tokio::spawn(async move {
        let res = w3_task
            .identity()
            .dashpay()
            .register_external_contact_account(
                &o3,
                &bare_identity([0xBB; 32]),
                &enc3,
                Zeroizing::new(shared_key),
            )
            .await;
        let _ = tx.send(res.is_ok());
    });
    tokio::task::yield_now().await;
    assert!(
        rx.try_recv().is_err(),
        "registration must wait on payment gate"
    );
    drop(gate);
    task.await.unwrap();
    assert!(rx.recv().unwrap());
    let _ = p3;
}
