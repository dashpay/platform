//! Sent-payment confirmation and tx-history reconstruction tests.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use dashcore::{BlockHash, Txid};
use dpp::prelude::Identifier;
use key_wallet::account::account_collection::DashpayAccountKey;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::address_pool::KeySource;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::managed_account::transaction_record::OutputRole;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet::WalletCoreBalance;
use key_wallet_manager::WalletEvent;

use super::harness::{
    add_owner, install_external_account, make_wallet_with, tx_record_with_outputs,
    DashPayTestPersister,
};
use crate::changeset::PersistenceErrorKind;
use crate::error::PlatformWalletError;
use crate::util::lock_unpoisoned;
use crate::wallet::identity::network::payment_handler::run_dashpay_payment_hooks;
use crate::wallet::identity::network::payments::reconcile::confirm_sent_payment_by_txid;
use crate::wallet::identity::types::dashpay::payment::{
    PaymentDirection, PaymentEntry, PaymentStatus,
};

fn confirmed_ctx(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::all_zeros(),
        1_700_000_000,
    ))
}

#[tokio::test]
async fn should_confirm_pending_sent_payments_from_block_instantsend_and_persisted_records() {
    let persister = Arc::new(DashPayTestPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let addrs = install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();

    let rec_block = tx_record_with_outputs(
        0x11,
        confirmed_ctx(500),
        vec![(addrs[0].clone(), 40_000, OutputRole::Sent)],
        true,
    );
    let rec_is = tx_record_with_outputs(
        0x12,
        TransactionContext::InstantSend(Default::default()),
        vec![(addrs[1].clone(), 50_000, OutputRole::Sent)],
        true,
    );
    let rec_mempool = tx_record_with_outputs(
        0x13,
        TransactionContext::Mempool,
        vec![(addrs[2].clone(), 60_000, OutputRole::Sent)],
        true,
    );

    // Record three Pending sent payments.
    {
        let mut wm = iw.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap();
        for (rec, amt, memo) in [
            (&rec_block, 40_000, Some("block".to_string())),
            (&rec_is, 50_000, Some("is".to_string())),
            (&rec_mempool, 60_000, None),
        ] {
            managed
                .record_dashpay_payment(
                    rec.txid.to_string(),
                    PaymentEntry::new_sent(contact, amt, memo),
                    &iw.persister,
                )
                .unwrap();
        }
    }

    // Direct helper flips rec_block Pending -> Confirmed preserving memo, idempotent on repeat.
    confirm_sent_payment_by_txid(
        &iw.wallet_manager,
        &wallet_id,
        &iw.persister,
        &rec_block.txid.to_string(),
    )
    .await;
    confirm_sent_payment_by_txid(
        &iw.wallet_manager,
        &wallet_id,
        &iw.persister,
        &rec_block.txid.to_string(),
    )
    .await;

    // Live payment hook does not overwrite Sent entries.
    let block_event = WalletEvent::BlockProcessed {
        wallet_id,
        height: 500,
        chain_lock: None,
        inserted: vec![rec_block.clone()],
        updated: Vec::new(),
        matured: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };
    run_dashpay_payment_hooks(&iw.wallet_manager, &wallet_id, &iw.persister, &block_event).await;

    // Persist rec_is (InstantSend -> final) and rec_mempool (still Pending); reconcile confirms rec_is only.
    {
        let mut records = lock_unpoisoned(&persister.records);
        records.insert(rec_is.txid, rec_is.clone());
        records.insert(rec_mempool.txid, rec_mempool.clone());
    }
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 1);
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 0);

    let wm = iw.wallet_manager.read().await;
    let payments = &wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .payments;
    assert_eq!(
        payments[&rec_block.txid.to_string()].status,
        PaymentStatus::Confirmed
    );
    assert_eq!(
        payments[&rec_block.txid.to_string()].memo.as_deref(),
        Some("block")
    );
    assert_eq!(
        payments[&rec_is.txid.to_string()].status,
        PaymentStatus::Confirmed
    );
    assert_eq!(
        payments[&rec_mempool.txid.to_string()].status,
        PaymentStatus::Pending
    );
}

#[tokio::test]
async fn should_reconstruct_sent_payments_across_all_history_edge_cases() {
    let persister = Arc::new(DashPayTestPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let addrs = install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();

    // 1. Backend without enumeration skips cleanly.
    *lock_unpoisoned(&persister.enumeration_unsupported) = true;
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        0
    );
    *lock_unpoisoned(&persister.enumeration_unsupported) = false;

    // 2. Empty enumeration does not stamp swept digest (retries when rows arrive).
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        0
    );

    // 3. Reconstructs confirmed & mempool records without output_details, skips unfunded & existing.
    let confirmed_rec = tx_record_with_outputs(
        0x21,
        confirmed_ctx(700),
        vec![(addrs[0].clone(), 75_000, OutputRole::Sent)],
        false,
    );
    let mempool_rec = tx_record_with_outputs(
        0x22,
        TransactionContext::Mempool,
        vec![(addrs[1].clone(), 25_000, OutputRole::Sent)],
        false,
    );
    let unfunded_rec = tx_record_with_outputs(
        0x23,
        confirmed_ctx(701),
        vec![(addrs[2].clone(), 88_000, OutputRole::Sent)],
        false,
    );
    let existing_rec = tx_record_with_outputs(
        0x24,
        confirmed_ctx(702),
        vec![(addrs[3].clone(), 33_000, OutputRole::Sent)],
        false,
    );
    {
        let mut wm = wallet.identity().wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .record_dashpay_payment(
                existing_rec.txid.to_string(),
                PaymentEntry::new_sent(contact, 33_000, Some("keep".into())),
                &wallet.identity().persister,
            )
            .unwrap();
    }
    {
        let mut recs = lock_unpoisoned(&persister.records);
        recs.insert(confirmed_rec.txid, confirmed_rec.clone());
        recs.insert(mempool_rec.txid, mempool_rec.clone());
        recs.insert(unfunded_rec.txid, unfunded_rec.clone());
        recs.insert(existing_rec.txid, existing_rec.clone());
        lock_unpoisoned(&persister.not_wallet_funded).insert(unfunded_rec.txid);
    }

    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        2
    );

    // Steady-state repeat skips record reads once digest is stamped.
    let reads_before = persister.get_core_tx_record_calls.load(Ordering::SeqCst);
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        persister.get_core_tx_record_calls.load(Ordering::SeqCst),
        reads_before
    );

    // Table digest changes when a new row arrives -> re-sweeps and reconstructs it.
    let later_rec = tx_record_with_outputs(
        0x25,
        confirmed_ctx(705),
        vec![(addrs[0].clone(), 12_000, OutputRole::Sent)],
        false,
    );
    lock_unpoisoned(&persister.records).insert(later_rec.txid, later_rec.clone());
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        1
    );

    let wm = wallet.identity().wallet_manager.read().await;
    let payments = &wm
        .get_wallet_info(&wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner)
        .unwrap()
        .dashpay()
        .payments;
    assert_eq!(
        payments[&confirmed_rec.txid.to_string()].status,
        PaymentStatus::Confirmed
    );
    assert_eq!(
        payments[&mempool_rec.txid.to_string()].status,
        PaymentStatus::Pending
    );
    assert!(!payments.contains_key(&unfunded_rec.txid.to_string()));
    assert_eq!(
        payments[&existing_rec.txid.to_string()].memo.as_deref(),
        Some("keep")
    );
    assert_eq!(
        payments[&later_rec.txid.to_string()].direction,
        PaymentDirection::Sent
    );
}

#[tokio::test]
async fn should_surface_permanent_read_failures_and_retry_unavailable_or_failed_writes() {
    let persister = Arc::new(DashPayTestPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let addrs = install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let dashpay = wallet.identity().dashpay();

    let good_rec = tx_record_with_outputs(
        0x31,
        confirmed_ctx(800),
        vec![(addrs[0].clone(), 50_000, OutputRole::Sent)],
        false,
    );
    let bad_txid = Txid::from([0x32; 32]);
    let unavail_txid = Txid::from([0x33; 32]);
    {
        lock_unpoisoned(&persister.records).insert(good_rec.txid, good_rec.clone());
        lock_unpoisoned(&persister.records).insert(
            bad_txid,
            tx_record_with_outputs(0x32, confirmed_ctx(801), vec![], false),
        );
        lock_unpoisoned(&persister.permanently_unreadable).insert(bad_txid);
    }

    // Reconstructs good_rec around bad_txid, then surfaces permanent PersisterLoad error.
    let err = dashpay
        .reconcile_sent_payments_from_tx_history()
        .await
        .expect_err("permanent read error must surface");
    assert!(matches!(err, PlatformWalletError::PersisterLoad(_)));
    {
        let wm = wallet.identity().wallet_manager.read().await;
        assert!(wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap()
            .dashpay()
            .payments
            .contains_key(&good_rec.txid.to_string()));
    }

    // Unavailable row leaves guard unstamped so next sweep retries when row appears.
    lock_unpoisoned(&persister.permanently_unreadable).clear();
    lock_unpoisoned(&persister.records).remove(&bad_txid);
    lock_unpoisoned(&persister.listed_but_unavailable).insert(unavail_txid);
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        0
    );
    lock_unpoisoned(&persister.listed_but_unavailable).clear();
    let recovered = tx_record_with_outputs(
        0x33,
        confirmed_ctx(802),
        vec![(addrs[1].clone(), 15_000, OutputRole::Sent)],
        false,
    );
    lock_unpoisoned(&persister.records).insert(recovered.txid, recovered.clone());

    // Write failure on one sibling leaves guard unstamped for retry.
    *lock_unpoisoned(&persister.allow_stores_then_fail) = Some(0);
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        0
    );
    *lock_unpoisoned(&persister.allow_stores_then_fail) = None;
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        1
    );

    // Transient read error defers cleanly without returning Err.
    *lock_unpoisoned(&persister.read_error_kind) = Some(PersistenceErrorKind::Transient);
    let extra = tx_record_with_outputs(
        0x34,
        confirmed_ctx(803),
        vec![(addrs[2].clone(), 10_000, OutputRole::Sent)],
        false,
    );
    lock_unpoisoned(&persister.records).insert(extra.txid, extra);
    assert_eq!(
        dashpay
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn should_cross_unused_gap_and_walk_past_initial_gap_window() {
    let persister = Arc::new(DashPayTestPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    install_external_account(&manager, wallet_id, owner, contact).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();

    // Derive one address at the far edge of the 5x historical seed window
    // (crossing a full unused gap with nothing paid before it) and a second
    // address a full gap limit beyond that seed window (reachable only via the
    // match-driven range walk).
    let (addr_seed_edge, addr_beyond_seed) = {
        let wm = wallet.identity().wallet_manager.read().await;
        let xpub = wm
            .get_wallet(&wallet_id)
            .unwrap()
            .accounts
            .dashpay_external_accounts
            .get(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            })
            .unwrap()
            .account_xpub;
        let mut pool = wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .values()
            .next()
            .unwrap()
            .managed_account_type()
            .address_pools()[0]
            .clone();
        let gap = pool.gap_limit();
        let materialized_max = pool.highest_generated().unwrap_or(0);
        let seed_edge = gap * 5 - 1;
        assert!(seed_edge > materialized_max + gap);
        let beyond_seed = seed_edge + gap;
        let have = pool.highest_generated().map_or(0, |i| i + 1);
        pool.generate_addresses(
            (beyond_seed + 1).saturating_sub(have),
            &KeySource::Public(xpub),
        )
        .unwrap();
        let a_seed_edge = pool
            .addresses()
            .values()
            .find(|i| i.index == seed_edge)
            .unwrap()
            .address
            .clone();
        let a_beyond_seed = pool
            .addresses()
            .values()
            .find(|i| i.index == beyond_seed)
            .unwrap()
            .address
            .clone();
        (a_seed_edge, a_beyond_seed)
    };

    let rec1 = tx_record_with_outputs(
        0x41,
        confirmed_ctx(900),
        vec![(addr_seed_edge, 11_000, OutputRole::Sent)],
        false,
    );
    let rec2 = tx_record_with_outputs(
        0x42,
        confirmed_ctx(901),
        vec![(addr_beyond_seed, 22_000, OutputRole::Sent)],
        false,
    );
    {
        let mut recs = lock_unpoisoned(&persister.records);
        recs.insert(rec1.txid, rec1);
        recs.insert(rec2.txid, rec2);
    }
    assert_eq!(
        wallet
            .identity()
            .dashpay()
            .reconcile_sent_payments_from_tx_history()
            .await
            .unwrap(),
        2
    );
}
