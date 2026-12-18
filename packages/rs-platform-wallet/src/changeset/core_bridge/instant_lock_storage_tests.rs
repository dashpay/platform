//! A payment's InstantSend lock reaches `instant_locks_for_non_final_records`
//! (the persisted lock rows) in both delivery orders: the lock after its
//! transaction, and the transaction arriving with its lock.

use dashcore::Transaction;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet_manager::WalletInterface;

use super::*;
use crate::test_support::{coin_worth, funded_wallet_manager_with_outputs};

const FUNDING: u64 = 10_000_000;

/// The locks the changesets of every event a payment to the wallet and
/// its lock produce carry, and the lock.
async fn stored_locks(lock_first: bool) -> (BTreeMap<Txid, InstantLock>, InstantLock) {
    let (manager, wallet_id, _generation, _signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, &[FUNDING]).await;
    let held = coin_worth(
        &manager,
        &wallet_id,
        StandardAccountType::BIP44Account,
        FUNDING,
    )
    .await;
    let address = {
        let wm = manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("wallet");
        info.core_wallet
            .first_bip44_managed_account()
            .expect("bip44 account")
            .utxos
            .get(&held)
            .expect("funded coin")
            .address
            .clone()
    };
    let payment = Transaction::dummy(&address, 9..10, &[50_000]);
    let lock = InstantLock {
        txid: payment.txid(),
        inputs: vec![payment.input[0].previous_output],
        ..InstantLock::default()
    };

    let mut events = manager.read().await.subscribe_events();
    {
        let mut wm = manager.write().await;
        if lock_first {
            wm.process_mempool_transaction(&payment, Some(lock.clone()))
                .await;
        } else {
            wm.process_mempool_transaction(&payment, None).await;
            wm.process_mempool_instant_send_lock(&payment, lock.clone())
                .await;
        }
    }
    let mut stored = CoreChangeSet::default();
    let mut detected = false;
    let mut announced = false;
    while let Ok(event) = events.try_recv() {
        let cs = build_core_changeset(&manager, &event).await;
        match &event {
            WalletEvent::TransactionDetected { record, .. } if record.txid == lock.txid => {
                detected = true;
                assert!(cs.instant_locks_for_non_final_records.is_empty());
            }
            WalletEvent::TransactionInstantLocked { txid, .. } if *txid == lock.txid => {
                assert!(detected);
                assert_eq!(
                    cs.instant_locks_for_non_final_records.get(txid),
                    Some(&lock)
                );
                announced = true;
            }
            _ => {}
        }
        stored.merge(cs);
    }
    assert!(
        announced,
        "both delivery orders emit an explicit lock event"
    );
    (stored.instant_locks_for_non_final_records, lock)
}

#[tokio::test]
async fn should_store_a_lock_that_arrives_after_its_transaction() {
    let (stored, lock) = stored_locks(false).await;
    assert_eq!(stored, BTreeMap::from([(lock.txid, lock)]));
}

#[tokio::test]
async fn should_store_a_lock_its_transaction_arrives_with() {
    let (stored, lock) = stored_locks(true).await;
    assert_eq!(stored, BTreeMap::from([(lock.txid, lock)]));
}
