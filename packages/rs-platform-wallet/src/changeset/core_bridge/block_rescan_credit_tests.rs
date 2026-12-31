//! A block can credit a coin to a transaction the wallet already
//! recorded: dash-spv delivers an earlier block again for addresses a
//! later block derived, and a mempool transaction can confirm after its
//! pools grew. The block reports such a record as updated, and the coins
//! the wallet holds of it reach the changeset.

use super::*;
use crate::test_support::block_rescan::{
    external_addresses, external_gap_limit, new_wallet, process_block_once,
    process_block_with_rescans, see_in_mempool, transaction_paying, transaction_spending,
    wallet_manager_with_events,
};
use crate::test_support::prelude::*;
use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
use dashcore::{Address, Block, Transaction};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::Wallet;
use key_wallet_manager::{WalletId, WalletInterface};

const VALUE: u64 = 10_000_000;

fn far_and_extending_transactions(wallet: &Wallet) -> (Transaction, Transaction) {
    let account = fixtures::BIP44;
    let gap = external_gap_limit(wallet, account);
    let (near, far) = (2 * gap / 3, gap + gap / 3);
    let addresses = external_addresses(wallet, account, far + 1);
    let paying_far = transaction_paying(
        &[addresses[0].clone(), addresses[far as usize].clone()],
        VALUE,
        0,
    );
    let extending = transaction_paying(&[addresses[near as usize].clone()], VALUE, 1);
    (paying_far, extending)
}

async fn drain(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    receiver: &mut mpsc::UnboundedReceiver<WalletEvent>,
) -> CoreChangeSet {
    let mut cs = CoreChangeSet::default();
    while let Ok(event) = receiver.try_recv() {
        cs.merge(build_core_changeset(manager, &event).await);
    }
    cs
}

fn confirmed_vouts(cs: &CoreChangeSet, txid: Txid, height: u32) -> Vec<u32> {
    let mut vouts: Vec<u32> = cs
        .new_utxos
        .iter()
        .filter(|utxo| utxo.outpoint.txid == txid && utxo.is_confirmed && utxo.height == height)
        .map(|utxo| utxo.outpoint.vout)
        .collect();
    vouts.sort_unstable();
    vouts
}

#[tokio::test]
async fn should_send_the_coin_a_rescan_of_an_earlier_block_credits() {
    let wallet = new_wallet();
    let (paying_far, extending) = far_and_extending_transactions(&wallet);
    let txid = paying_far.txid();
    let funding = Block::dummy(100, vec![paying_far]);
    let later = Block::dummy(101, vec![extending]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);

    process_block_once(&manager, wallet_id, &funding, 100).await;
    let first = drain(&manager, &mut receiver).await;
    assert_eq!(confirmed_vouts(&first, txid, 100), vec![0]);

    process_block_with_rescans(&manager, wallet_id, &later, 101).await;
    drain(&manager, &mut receiver).await;

    process_block_once(&manager, wallet_id, &funding, 100).await;
    let rescanned = drain(&manager, &mut receiver).await;

    assert_eq!(confirmed_vouts(&rescanned, txid, 100), vec![0, 1]);
    assert!(rescanned.utxo_credit_verdicts.is_empty());
}

#[tokio::test]
async fn should_send_the_coin_a_confirming_block_credits_after_the_pools_grew() {
    let wallet = new_wallet();
    let (paying_far, extending) = far_and_extending_transactions(&wallet);
    let txid = paying_far.txid();
    let block = Block::dummy(100, vec![paying_far.clone(), extending]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);

    see_in_mempool(&manager, &paying_far).await;
    let seen = drain(&manager, &mut receiver).await;
    let seen_vouts: Vec<u32> = seen
        .new_utxos
        .iter()
        .filter(|utxo| utxo.outpoint.txid == txid)
        .map(|utxo| utxo.outpoint.vout)
        .collect();
    assert_eq!(seen_vouts, vec![0]);

    process_block_with_rescans(&manager, wallet_id, &block, 100).await;
    let confirmed = drain(&manager, &mut receiver).await;

    assert_eq!(confirmed_vouts(&confirmed, txid, 100), vec![0, 1]);
}

#[tokio::test]
async fn should_not_send_a_rescanned_coin_that_was_spent_since() {
    let wallet = new_wallet();
    let (paying_far, extending) = far_and_extending_transactions(&wallet);
    let txid = paying_far.txid();
    let spent = OutPoint { txid, vout: 0 };
    let spend = transaction_spending(spent, &[Address::dummy(Network::Testnet, 7)], VALUE - 1_000);
    let funding = Block::dummy(100, vec![paying_far]);
    let later = Block::dummy(101, vec![spend, extending]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);

    process_block_once(&manager, wallet_id, &funding, 100).await;
    drain(&manager, &mut receiver).await;
    process_block_with_rescans(&manager, wallet_id, &later, 101).await;
    let spending = drain(&manager, &mut receiver).await;
    assert!(spending
        .spent_utxos
        .iter()
        .any(|utxo| utxo.outpoint == spent));

    process_block_once(&manager, wallet_id, &funding, 100).await;
    let rescanned = drain(&manager, &mut receiver).await;

    assert_eq!(confirmed_vouts(&rescanned, txid, 100), vec![1]);
    assert!(rescanned.utxo_credit_verdicts.contains_key(&spent));
}

#[tokio::test]
async fn should_send_each_coin_once_when_a_block_confirms_a_known_transaction() {
    let wallet = new_wallet();
    let receive = external_addresses(&wallet, fixtures::BIP44, 1);
    let payment = transaction_paying(&receive, VALUE, 0);
    let txid = payment.txid();
    let block = Block::dummy(100, vec![payment.clone()]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);

    see_in_mempool(&manager, &payment).await;
    drain(&manager, &mut receiver).await;
    process_block_with_rescans(&manager, wallet_id, &block, 100).await;
    let confirmed = drain(&manager, &mut receiver).await;

    assert_eq!(confirmed_vouts(&confirmed, txid, 100), vec![0]);
    assert_eq!(confirmed.new_utxos.len(), 1);
}

#[tokio::test]
async fn should_send_no_coin_for_an_updated_record_of_an_unknown_wallet() {
    let wallet = new_wallet();
    let (paying_far, extending) = far_and_extending_transactions(&wallet);
    let funding = Block::dummy(100, vec![paying_far]);
    let later = Block::dummy(101, vec![extending]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);
    process_block_once(&manager, wallet_id, &funding, 100).await;
    process_block_with_rescans(&manager, wallet_id, &later, 101).await;
    while receiver.try_recv().is_ok() {}
    process_block_once(&manager, wallet_id, &funding, 100).await;
    let rescan = receiver.try_recv().unwrap();
    assert_matches!(&rescan, WalletEvent::BlockProcessed { updated, .. } if !updated.is_empty());

    let empty = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let cs = build_core_changeset(&empty, &rescan).await;

    assert!(cs.new_utxos.is_empty());
}

/// A wallet that spends its coin in a transaction no `TransactionDetected` reached a store about,
/// as an asset lock replayed from its row at load. Returns the spend with its change at output 0.
async fn wallet_with_an_unreported_spend() -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    mpsc::UnboundedReceiver<WalletEvent>,
    Transaction,
) {
    let wallet = new_wallet();
    let addresses = external_addresses(&wallet, fixtures::BIP44, 2);
    let funding = transaction_paying(&addresses[..1], VALUE, 0);
    let coin = OutPoint::new(funding.txid(), 0);
    let spend = transaction_spending(coin, &addresses[1..], VALUE - 1_000);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);
    process_block_once(&manager, wallet_id, &Block::dummy(100, vec![funding]), 100).await;
    see_in_mempool(&manager, &spend).await;
    while receiver.try_recv().is_ok() {}
    (manager, wallet_id, receiver, spend)
}

fn outpoints(coins: &[Utxo]) -> Vec<OutPoint> {
    coins.iter().map(|utxo| utxo.outpoint).collect()
}

#[tokio::test]
async fn should_send_the_spend_of_a_known_transaction_a_block_confirms() {
    let (manager, wallet_id, mut receiver, spend) = wallet_with_an_unreported_spend().await;

    let block = Block::dummy(101, vec![spend.clone()]);
    process_block_once(&manager, wallet_id, &block, 101).await;

    let cs = drain(&manager, &mut receiver).await;
    assert_eq!(
        outpoints(&cs.spent_utxos),
        vec![spend.input[0].previous_output]
    );
}

/// The rescan reports the late coin as new and its spender, which the wallet already knew, as
/// updated. A store that got only the first would hold the coin as unspent.
#[tokio::test]
async fn should_send_the_spend_of_a_late_coin_a_known_transaction_had_taken() {
    let wallet = new_wallet();
    let gap = external_gap_limit(&wallet, fixtures::BIP44);
    let addresses = external_addresses(&wallet, fixtures::BIP44, gap + gap / 3 + 1);
    let (near, far) = (&addresses[2 * gap as usize / 3], addresses.last().unwrap());
    let paying_far = transaction_paying(std::slice::from_ref(far), VALUE, 0);
    let late_coin = OutPoint::new(paying_far.txid(), 0);
    let spend = transaction_spending(late_coin, &addresses[..1], VALUE - 1_000);
    let extending = transaction_paying(std::slice::from_ref(near), VALUE, 1);
    let funding = Block::dummy(100, vec![paying_far]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);

    process_block_once(&manager, wallet_id, &funding, 100).await;
    let spending = Block::dummy(101, vec![spend]);
    process_block_once(&manager, wallet_id, &spending, 101).await;
    let extension = Block::dummy(102, vec![extending]);
    process_block_with_rescans(&manager, wallet_id, &extension, 102).await;
    let before = drain(&manager, &mut receiver).await;
    assert!(before.spent_utxos.is_empty(), "the coin was not ours yet");

    process_block_once(&manager, wallet_id, &funding, 100).await;
    let rescanned = drain(&manager, &mut receiver).await;

    assert!(outpoints(&rescanned.new_utxos).contains(&late_coin));
    assert_eq!(outpoints(&rescanned.spent_utxos), vec![late_coin]);
}

#[tokio::test]
async fn should_send_the_spend_of_a_tracked_asset_lock_an_instant_lock_settles() {
    let (manager, wallet_id, mut receiver, spend) = wallet_with_an_unreported_spend().await;
    let mut wm = manager.write().await;
    let out_point = OutPoint::new(spend.txid(), 0);
    wm.info_mut(&wallet_id).tracked_asset_locks.insert(
        out_point,
        TrackedAssetLock {
            operation_id: None,
            out_point,
            transaction: spend.clone(),
            account_index: 0,
            funding_type: AssetLockFundingType::IdentityRegistration,
            identity_index: 0,
            amount: VALUE - 1_000,
            status: AssetLockStatus::Broadcast,
            proof: None,
            shielded_recipient: None,
            identity_recipient: None,
            minimum_recipient_credits: None,
            platform_address_recipients: None,
        },
    );
    let lock = InstantLock {
        txid: spend.txid(),
        ..InstantLock::default()
    };
    wm.process_mempool_transaction(&spend, Some(lock)).await;
    drop(wm);

    let cs = drain(&manager, &mut receiver).await;
    assert_eq!(
        outpoints(&cs.spent_utxos),
        vec![spend.input[0].previous_output]
    );
}
