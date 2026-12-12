//! Direct `send_payment`, `reserve_payment_address`, and two-step
//! `PreparedDashPayPayment` tests using `ScriptedBroadcaster` and
//! `DashPayTestPersister`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use std::time::Duration;

use dashcore::{Address, BlockHash, OutPoint, Txid};
use dpp::prelude::Identifier;
use key_wallet::account::AccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::Network;
use tokio::sync::Notify;

use super::harness::{
    add_owner, core_with, core_with_shared, external_available_indices, external_used_indices,
    fund_bip44_account_0, install_external_account, make_wallet_with,
    observe_foreign_payment_then_evict, payment_script, plant_external_paid_record,
    plant_receival_utxo, register_sender_and_external_account, test_receiving_xpub,
    test_signer_and_provider, with_identity_broadcaster, with_shared_broadcaster,
    DashPayTestPersister,
};
use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};
use crate::error::PlatformWalletError;
use crate::test_support::doubles::ScriptedBroadcaster;
use crate::test_support::{masternode_registration, MASTERNODE_COLLATERAL_DUFFS};
use crate::util::lock_unpoisoned;
use crate::wallet::reservations::RESERVATION_MAX_AGE_BLOCKS;

#[tokio::test]
async fn reserve_payment_address_rotates_enforces_durability_and_handles_overtaken_flush() {
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let (_signer, provider) = test_signer_and_provider();

    // 1. Needs no Core funds and rotates across sequential calls.
    let addr0 = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .expect("reserve 0");
    let addr1 = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .expect("reserve 1");
    assert_ne!(addr0, addr1);
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0, 1]
    );
    // Reversed scope fails.
    assert!(iw
        .dashpay()
        .reserve_payment_address(&contact, &owner, &provider)
        .await
        .is_err());

    // 2. Store failure and flush failure do not expose address; failed store consumes conservatively.
    *lock_unpoisoned(&persister.allow_stores_then_fail) = Some(0);
    assert!(matches!(
        iw.dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await,
        Err(PlatformWalletError::PersisterStore(_))
    ));
    *lock_unpoisoned(&persister.allow_stores_then_fail) = None;

    *lock_unpoisoned(&persister.buffered) = true;
    *lock_unpoisoned(&persister.fail_flushes) = true;
    assert!(matches!(
        iw.dashpay()
            .reserve_payment_address(&owner, &contact, &provider)
            .await,
        Err(PlatformWalletError::Persistence(_))
    ));
    *lock_unpoisoned(&persister.fail_flushes) = false;

    // 3. Overtaken flush that dropped the reservation refuses with Persistence error.
    *lock_unpoisoned(&persister.overtaken_by) = Some(wallet.persister().clone());
    let refused = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await;
    assert!(
        matches!(&refused, Err(PlatformWalletError::Persistence(msg))
            if msg.contains("failed to flush payment-address reservation")),
        "{refused:?}"
    );
    *lock_unpoisoned(&persister.buffered) = false;

    // 4. Subsequent durable reservation succeeds on a fresh index.
    let next = iw
        .dashpay()
        .reserve_payment_address(&owner, &contact, &provider)
        .await
        .expect("durable reserve");
    assert_ne!(next, addr0);
    assert_ne!(next, addr1);
}

#[tokio::test]
async fn send_payment_drains_crypto_funds_from_receiving_handles_failures_and_reports_exact_fee() {
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let (signer, provider) = test_signer_and_provider();

    // Pending contact-crypto drain runs inside send_payment.
    let other_contact = Identifier::from([0xCC; 32]);
    {
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&owner)
            .unwrap()
            .dashpay_pending_contact_crypto_mut()
            .push(PendingContactCrypto {
                owner_identity_id: owner,
                contact_id: other_contact,
                op: PendingContactCryptoOp::RegisterReceiving,
                enqueued_at_ms: 1,
            });
    }

    // Failed build (no funds) releases the reserved address back to the pool.
    let iw_ok = with_identity_broadcaster(iw, ScriptedBroadcaster::accepting());
    assert!(iw_ok
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .is_err());
    assert_eq!(iw.dashpay().pending_contact_crypto_count().await, 0);
    assert!(external_used_indices(&manager, wallet_id, owner, contact)
        .await
        .is_empty());
    assert!(
        external_available_indices(&manager, wallet_id, owner, contact)
            .await
            .contains(&0)
    );

    // Pooled funding from a DashPay receiving account succeeds.
    iw.dashpay()
        .register_contact_account(&owner, &contact, 0, test_receiving_xpub(&owner, &contact))
        .await
        .unwrap();
    plant_receival_utxo(&manager, wallet_id, owner, contact, 0x51, 200_000).await;

    // Rejected broadcast releases BOTH pooled funding UTXOs AND contact address.
    let iw_rej = with_identity_broadcaster(iw, ScriptedBroadcaster::rejecting("mempool rejected"));
    assert!(iw_rej
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .is_err());
    assert!(
        external_available_indices(&manager, wallet_id, owner, contact)
            .await
            .contains(&0)
    );

    // Lock-release check: external-pool store runs AFTER wallet_manager write guard drops.
    let wm_weak = Arc::downgrade(&iw.wallet_manager);
    let unlocked_obs = Arc::new(Mutex::new(None::<bool>));
    let obs_clone = Arc::clone(&unlocked_obs);
    *lock_unpoisoned(&persister.on_store) = Some(Box::new(move |_, cs| {
        if cs
            .account_address_pools
            .iter()
            .any(|p| matches!(p.account_type, AccountType::DashpayExternalAccount { .. }))
        {
            let unlocked = wm_weak
                .upgrade()
                .map(|m| m.try_read().is_ok())
                .unwrap_or(false);
            let mut slot = lock_unpoisoned(&obs_clone);
            *slot = Some(slot.unwrap_or(true) && unlocked);
        }
    }));

    // Accepted send succeeds, reports exact fee, and records payment even if record store fails.
    let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
    let iw_rec = with_shared_broadcaster(iw, Arc::clone(&broadcaster));
    let (txid, entry, fee) = iw_rec
        .dashpay()
        .send_payment(
            &owner,
            &contact,
            50_000,
            Some("coffee".into()),
            &signer,
            &provider,
        )
        .await
        .expect("funded send succeeds");
    assert_eq!(entry.amount_duffs, 50_000);
    assert_eq!(entry.memo.as_deref(), Some("coffee"));
    assert_eq!(
        fee, 22_600,
        "size-based fee when change emitted (226 bytes * 100 duffs/byte): {fee}"
    );
    assert_eq!(broadcaster.txids(), vec![txid]);
    assert_eq!(*lock_unpoisoned(&unlocked_obs), Some(true));
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0]
    );

    // Post-broadcast record failure still returns Ok(txid) so user doesn't double-pay,
    // and dust change (300 duffs < 546 threshold) is folded into the exact fee (V - A).
    *lock_unpoisoned(&persister.on_store) = None;
    fund_bip44_account_0(&manager, wallet_id, 0x52, 50_000 + 22_900).await;
    *lock_unpoisoned(&persister.fail_payment_records) = true;
    let (_txid2, _entry2, dust_fee) = iw_rec
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .expect("record failure must not fail broadcast send");
    assert_eq!(
        dust_fee, 22_900,
        "dropped dust change folded into exact fee (V - A): {dust_fee}"
    );
}

#[tokio::test]
async fn send_payment_fences_in_broadcast_inputs_and_handles_waiting_funds_and_collateral() {
    let (manager, _persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    let (signer, provider) = test_signer_and_provider();

    // 1. Unconfirmed/non-IS funds report CoreFundsAwaitingFinality; IS-locked succeeds.
    fund_bip44_account_0(&manager, wallet_id, 0xF1, 500_000).await;
    {
        let mut wm = iw.wallet_manager.write().await;
        let acc = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        for u in acc.utxos.values_mut() {
            u.is_confirmed = false;
            u.is_instantlocked = false;
        }
    }
    let iw_ok = with_identity_broadcaster(iw, ScriptedBroadcaster::accepting());
    let err = iw_ok
        .dashpay()
        .send_payment(&owner, &contact, 100_000, None, &signer, &provider)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::CoreFundsAwaitingFinality { waiting: 500_000 }
    ));
    {
        let mut wm = iw.wallet_manager.write().await;
        let acc = wm
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap();
        for u in acc.utxos.values_mut() {
            u.is_confirmed = true;
        }
    }

    // 2. Suspended mid-broadcast payment fences its input against a competing build past TTL.
    let funded = OutPoint {
        txid: Txid::from_slice(&[0xF1; 32]).unwrap(),
        vout: 0,
    };
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let gated = with_identity_broadcaster(
        iw,
        ScriptedBroadcaster::accepting().with_gate(Arc::clone(&entered), Arc::clone(&release)),
    );
    let dashpay = gated.dashpay();
    let parked = dashpay.send_payment(&owner, &contact, 100_000, None, &signer, &provider);
    let competitor = async {
        entered.notified().await;
        {
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&wallet_id)
                .unwrap()
                .core_wallet
                .update_synced_height(20_000);
        }
        let res = iw_ok
            .dashpay()
            .send_payment(&owner, &contact, 100_000, None, &signer, &provider)
            .await;
        release.notify_one();
        res
    };
    let (sent, racing) = tokio::join!(parked, competitor);
    assert!(sent.is_ok());
    assert!(matches!(
        racing,
        Err(PlatformWalletError::InputMidBroadcast { outpoint }) if outpoint == funded
    ));

    // 3. Masternode collateral is never spent; spare coin is spent instead.
    const DASH: u64 = 100_000_000;
    let (m2, _p2, w2id, o2, c2) = register_sender_and_external_account().await;
    fund_bip44_account_0(&m2, w2id, 0xC0, MASTERNODE_COLLATERAL_DUFFS).await;
    fund_bip44_account_0(&m2, w2id, 0xC1, 5 * DASH).await;
    let collateral = OutPoint {
        txid: Txid::from_byte_array([0xC0; 32]),
        vout: 0,
    };
    let spare = OutPoint {
        txid: Txid::from_byte_array([0xC1; 32]),
        vout: 0,
    };
    let w2 = m2.get_wallet(&w2id).await.unwrap();
    {
        let mut wm = w2.identity().wallet_manager.write().await;
        wm.check_transaction_in_all_wallets(
            &masternode_registration(collateral),
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                101,
                BlockHash::all_zeros(),
                1_700_000_000,
            )),
            true,
            true,
        )
        .await;
    }
    let rec = Arc::new(ScriptedBroadcaster::accepting());
    let iw2 = with_shared_broadcaster(w2.identity(), Arc::clone(&rec));
    assert!(iw2
        .dashpay()
        .send_payment(&o2, &c2, 6 * DASH, None, &signer, &provider)
        .await
        .is_err());
    iw2.dashpay()
        .send_payment(&o2, &c2, DASH, None, &signer, &provider)
        .await
        .expect("spare coin funds 1 DASH");
    let txs = rec.transactions();
    assert_eq!(txs.len(), 1);
    assert_eq!(txs[0].input[0].previous_output, spare);
}

#[tokio::test]
async fn prepared_payment_lifecycle_abandon_conflict_stale_and_broadcast_outcomes() {
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xD1, 400_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core_ok = core_with(wallet.core(), ScriptedBroadcaster::accepting());

    // 1. Prepare reports exact fee without modifying pool; abandon frees inputs & persists nothing.
    lock_unpoisoned(&persister.stores).clear();
    let p_abandon = iw
        .dashpay()
        .prepare_payment(&core_ok, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .expect("prepare");
    assert_eq!(p_abandon.amount_duffs(), 50_000);
    assert!(p_abandon.fee_duffs() > 0);
    assert_eq!(p_abandon.total_duffs(), 50_000 + p_abandon.fee_duffs());
    assert!(lock_unpoisoned(&persister.stores).is_empty());
    iw.dashpay().abandon_prepared_payment(p_abandon).await;
    assert!(lock_unpoisoned(&persister.stores).is_empty());

    // 2. Two prepared payments to same contact share address; first succeeds, second refused.
    fund_bip44_account_0(&manager, wallet_id, 0xD2, 400_000).await;
    let p1 = iw
        .dashpay()
        .prepare_payment(
            &core_ok,
            &owner,
            &contact,
            50_000,
            Some("m1".into()),
            &signer,
            &provider,
        )
        .await
        .expect("p1");
    let p2 = iw
        .dashpay()
        .prepare_payment(&core_ok, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .expect("p2");
    let expected_fee = p1.fee_duffs();
    let expected_txid = p1.txid();
    let (txid, entry, fee) = iw
        .dashpay()
        .send_prepared_payment(p1)
        .await
        .expect("send p1");
    assert_eq!(txid, expected_txid);
    assert_eq!(fee, expected_fee);
    assert_eq!(entry.memo.as_deref(), Some("m1"));
    let err = iw.dashpay().send_prepared_payment(p2).await.unwrap_err();
    assert!(matches!(
        err,
        PlatformWalletError::PreparedPaymentAddressTaken(_)
    ));

    // 3. Rejected broadcast releases inputs and returns address; MaybeSent keeps address used.
    let core_rej = core_with(wallet.core(), ScriptedBroadcaster::rejecting("nope"));
    let p_rej = iw
        .dashpay()
        .prepare_payment(
            &core_rej, &owner, &contact, 50_000, None, &signer, &provider,
        )
        .await
        .expect("prepare rej");
    assert!(iw.dashpay().send_prepared_payment(p_rej).await.is_err());
    assert!(
        external_available_indices(&manager, wallet_id, owner, contact)
            .await
            .contains(&1)
    );

    let core_maybe = core_with(wallet.core(), ScriptedBroadcaster::maybe_sent("timeout"));
    let p_maybe = iw
        .dashpay()
        .prepare_payment(
            &core_maybe,
            &owner,
            &contact,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .expect("prepare maybe");
    assert!(iw.dashpay().send_prepared_payment(p_maybe).await.is_err());
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0, 1]
    );

    // 4. Stale reservation refused before marking address.
    fund_bip44_account_0(&manager, wallet_id, 0xD3, 400_000).await;
    let p_stale = iw
        .dashpay()
        .prepare_payment(&core_ok, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .expect("prepare stale");
    {
        let mut wm = iw.wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.core_wallet.metadata.last_processed_height += RESERVATION_MAX_AGE_BLOCKS + 5;
    }
    let err = iw
        .dashpay()
        .send_prepared_payment(p_stale)
        .await
        .unwrap_err();
    assert!(matches!(err, PlatformWalletError::StaleReservation));
    assert!(
        external_available_indices(&manager, wallet_id, owner, contact)
            .await
            .contains(&2)
    );
}

#[tokio::test]
async fn prepared_and_direct_payments_handle_paid_on_chain_durability_and_teardown() {
    let (manager, persister, wallet_id, owner, contact) =
        register_sender_and_external_account().await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let iw = wallet.identity();
    fund_bip44_account_0(&manager, wallet_id, 0xE1, 400_000).await;
    let (signer, provider) = test_signer_and_provider();
    let core_ok = core_with(wallet.core(), ScriptedBroadcaster::accepting());

    // 1. Foreign payment observed + evicted keeps address used; send is refused & moves on.
    let p = iw
        .dashpay()
        .prepare_payment(&core_ok, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    let paid_addr =
        Address::from_script(&payment_script(p.transaction(), 50_000), Network::Testnet).unwrap();
    observe_foreign_payment_then_evict(&manager, wallet_id, owner, contact, &paid_addr, 0xE2).await;
    assert!(matches!(
        iw.dashpay().send_prepared_payment(p).await,
        Err(PlatformWalletError::PreparedPaymentAddressTaken(_))
    ));
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0]
    );

    // 2. Resident record paying available address marks it used during prepare & send_payment.
    let p2 = iw
        .dashpay()
        .prepare_payment(&core_ok, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    let script1 = payment_script(p2.transaction(), 50_000);
    plant_external_paid_record(&manager, wallet_id, owner, contact, 0xE3, script1.clone()).await;
    assert!(matches!(
        iw.dashpay().send_prepared_payment(p2).await,
        Err(PlatformWalletError::PreparedPaymentAddressTaken(_))
    ));
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0, 1]
    );

    // Consecutive paid addresses skipped in prepare_payment, while non-consecutive beyond is untouched.
    let next_addrs = {
        let wm = iw.wallet_manager.read().await;
        let pool = &wm
            .get_wallet_info(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .values()
            .next()
            .unwrap()
            .managed_account_type()
            .address_pools()[0];
        let mut by_idx: Vec<_> = pool.addresses().values().collect();
        by_idx.sort_by_key(|a| a.index);
        (
            by_idx[2].address.script_pubkey(),
            by_idx[3].address.script_pubkey(),
            by_idx[5].address.script_pubkey(),
        )
    };
    plant_external_paid_record(&manager, wallet_id, owner, contact, 0xE4, next_addrs.0).await;
    plant_external_paid_record(&manager, wallet_id, owner, contact, 0xE5, next_addrs.1).await;
    plant_external_paid_record(&manager, wallet_id, owner, contact, 0xE6, next_addrs.2).await;
    let p3 = iw
        .dashpay()
        .prepare_payment(&core_ok, &owner, &contact, 50_000, None, &signer, &provider)
        .await
        .unwrap();
    assert_eq!(
        external_used_indices(&manager, wallet_id, owner, contact).await,
        vec![0, 1, 2, 3]
    );
    iw.dashpay().abandon_prepared_payment(p3).await;

    // 3. Durability probe: reservation must be stored BEFORE broadcast runs; store/flush failure aborts pre-send.
    let stored_before_broadcast = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stored_before_broadcast);
    let persister_ref = Arc::clone(&persister);
    let probe_b = Arc::new(ScriptedBroadcaster::accepting().with_probe(move |_| {
        flag.store(
            !persister_ref.external_pool_snapshots().is_empty(),
            Ordering::SeqCst,
        );
    }));
    let core_probe = core_with_shared(wallet.core(), Arc::clone(&probe_b));
    let p4 = iw
        .dashpay()
        .prepare_payment(
            &core_probe,
            &owner,
            &contact,
            50_000,
            None,
            &signer,
            &provider,
        )
        .await
        .unwrap();
    lock_unpoisoned(&persister.stores).clear();
    iw.dashpay().send_prepared_payment(p4).await.unwrap();
    assert!(stored_before_broadcast.load(Ordering::SeqCst));

    // Store failure & overtaken flush abort prepared payment without broadcasting and release address.
    let rec_b = Arc::new(ScriptedBroadcaster::accepting());
    let core_rec = core_with_shared(wallet.core(), Arc::clone(&rec_b));
    fund_bip44_account_0(&manager, wallet_id, 0xE7, 400_000).await;
    let p5 = iw
        .dashpay()
        .prepare_payment(
            &core_rec, &owner, &contact, 50_000, None, &signer, &provider,
        )
        .await
        .unwrap();
    *lock_unpoisoned(&persister.fail_stores) = true;
    assert!(iw.dashpay().send_prepared_payment(p5).await.is_err());
    assert_eq!(rec_b.call_count(), 0);
    *lock_unpoisoned(&persister.fail_stores) = false;

    for puts_back in [false, true] {
        let p_ov = iw
            .dashpay()
            .prepare_payment(
                &core_rec, &owner, &contact, 50_000, None, &signer, &provider,
            )
            .await
            .unwrap();
        *lock_unpoisoned(&persister.buffered) = true;
        persister
            .overtaking_puts_back
            .store(puts_back, Ordering::SeqCst);
        *lock_unpoisoned(&persister.overtaken_by) = Some(wallet.persister().clone());
        assert!(iw.dashpay().send_prepared_payment(p_ov).await.is_err());
        assert_eq!(rec_b.call_count(), 0);
        *lock_unpoisoned(&persister.buffered) = false;
    }

    // 4. Removed wallet refuses prepare_payment and send_prepared_payment before network.
    let p_removed = iw
        .dashpay()
        .prepare_payment(
            &core_rec, &owner, &contact, 50_000, None, &signer, &provider,
        )
        .await
        .unwrap();
    manager.remove_wallet(&wallet_id).await.unwrap();
    assert!(matches!(
        iw.dashpay().send_prepared_payment(p_removed).await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    ));
    assert!(matches!(
        iw.dashpay()
            .prepare_payment(&core_rec, &owner, &contact, 50_000, None, &signer, &provider)
            .await,
        Err(PlatformWalletError::WalletRemovedBeforeSend(_))
    ));
    assert_eq!(rec_b.call_count(), 0);
}

#[tokio::test]
async fn send_payment_durability_store_failure_and_removed_wallet_refusal() {
    let persister = Arc::new(DashPayTestPersister::default());
    let (manager, wallet_id) = make_wallet_with(Arc::clone(&persister)).await;
    let owner = add_owner(&manager, wallet_id, [0xAA; 32], 0).await;
    let contact = Identifier::from([0xBB; 32]);
    let _addrs = install_external_account(&manager, wallet_id, owner, contact).await;
    fund_bip44_account_0(&manager, wallet_id, 0xF5, 200_000).await;
    let wallet = manager.get_wallet(&wallet_id).await.unwrap();
    let (signer, provider) = test_signer_and_provider();
    let rec = Arc::new(ScriptedBroadcaster::accepting());
    let iw = with_shared_broadcaster(wallet.identity(), Arc::clone(&rec));

    // Store failure before broadcast sends nothing and releases address + inputs.
    *lock_unpoisoned(&persister.fail_stores) = true;
    assert!(iw
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .is_err());
    assert_eq!(rec.call_count(), 0);
    assert!(
        external_available_indices(&manager, wallet_id, owner, contact)
            .await
            .contains(&0)
    );
    *lock_unpoisoned(&persister.fail_stores) = false;

    // Overtaken flush aborts send_payment without broadcasting.
    *lock_unpoisoned(&persister.buffered) = true;
    *lock_unpoisoned(&persister.overtaken_by) = Some(wallet.persister().clone());
    assert!(iw
        .dashpay()
        .send_payment(&owner, &contact, 50_000, None, &signer, &provider)
        .await
        .is_err());
    assert_eq!(rec.call_count(), 0);
    *lock_unpoisoned(&persister.buffered) = false;

    // Lifecycle gate is held through broadcast; removal waits until broadcast completes.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let gated_b = Arc::new(
        ScriptedBroadcaster::accepting().with_gate(Arc::clone(&entered), Arc::clone(&release)),
    );
    let iw_gated = with_shared_broadcaster(wallet.identity(), gated_b);
    let dashpay = iw_gated.dashpay();
    let send_fut = dashpay.send_payment(&owner, &contact, 50_000, None, &signer, &provider);
    let remove_fut = async {
        entered.notified().await;
        let gen = Arc::clone(wallet.core().generation());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), gen.teardown_guard())
                .await
                .is_err(),
            "lifecycle gate must be held during broadcast"
        );
        release.notify_one();
    };
    let (res, _) = tokio::join!(send_fut, remove_fut);
    assert!(res.is_ok());
}
