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
use dashcore::{Address, Block, Network, Transaction};
use key_wallet::account::StandardAccountType;
use key_wallet::bip32::ChildIndex;
use key_wallet::Wallet;

const VALUE: u64 = 10_000_000;

fn bip44_account_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

/// A transaction paying the account's external index 0 (vout 0) and an
/// index past the gap limit (vout 1), and one paying an index inside the
/// gap that extends the pool over the far one.
fn far_and_extending_transactions(wallet: &Wallet) -> (Transaction, Transaction) {
    let account = bip44_account_0();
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

/// Projects and folds every event the manager queued since the last
/// drain, as the adapter does for one drain.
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

/// The outputs of `txid` the changeset sends as confirmed coins of the
/// block at `height`, one entry per coin sent.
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
    assert_eq!(
        confirmed_vouts(&first, txid, 100),
        vec![0],
        "the first pass credits only the output the pool reached"
    );

    process_block_with_rescans(&manager, wallet_id, &later, 101).await;
    drain(&manager, &mut receiver).await;

    // dash-spv fetches the funding block again for the addresses the
    // later block derived.
    process_block_once(&manager, wallet_id, &funding, 100).await;
    let rescanned = drain(&manager, &mut receiver).await;

    assert_eq!(
        confirmed_vouts(&rescanned, txid, 100),
        vec![0, 1],
        "the re-scan sends every coin the wallet holds of the record, the far one included"
    );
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
    assert_eq!(
        seen_vouts,
        vec![0],
        "the mempool sighting credits only the output the pool reached"
    );

    process_block_with_rescans(&manager, wallet_id, &block, 100).await;
    let confirmed = drain(&manager, &mut receiver).await;

    assert_eq!(
        confirmed_vouts(&confirmed, txid, 100),
        vec![0, 1],
        "the confirming block sends both coins as confirmed"
    );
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
    assert!(
        spending
            .spent_utxos
            .iter()
            .any(|utxo| utxo.outpoint == spent),
        "the later block spends the first coin"
    );

    process_block_once(&manager, wallet_id, &funding, 100).await;
    let rescanned = drain(&manager, &mut receiver).await;

    assert_eq!(
        confirmed_vouts(&rescanned, txid, 100),
        vec![1],
        "the re-scan sends the far coin and not the spent one"
    );
    assert!(
        rescanned.utxo_credit_verdicts.contains_key(&spent),
        "the spent output of the updated record carries a verdict"
    );
}

#[tokio::test]
async fn should_send_each_coin_once_when_a_block_confirms_a_known_transaction() {
    let wallet = new_wallet();
    let receive = external_addresses(&wallet, bip44_account_0(), 1);
    let payment = transaction_paying(&receive, VALUE, 0);
    let txid = payment.txid();
    let block = Block::dummy(100, vec![payment.clone()]);
    let (manager, wallet_id, mut receiver) = wallet_manager_with_events(wallet);

    see_in_mempool(&manager, &payment).await;
    drain(&manager, &mut receiver).await;
    process_block_with_rescans(&manager, wallet_id, &block, 100).await;
    let confirmed = drain(&manager, &mut receiver).await;

    assert_eq!(confirmed_vouts(&confirmed, txid, 100), vec![0]);
    assert_eq!(
        confirmed.new_utxos.len(),
        1,
        "the block sends the coin it confirmed, once, and no other"
    );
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
    let rescan = receiver.try_recv().expect("the re-scan's block event");
    assert!(
        matches!(&rescan, WalletEvent::BlockProcessed { updated, .. } if !updated.is_empty()),
        "the re-scan reports the record as updated"
    );

    // The wallet was removed between the event and its projection: the
    // manager projecting it no longer holds the wallet.
    let empty = Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        Network::Testnet,
    )));
    let cs = build_core_changeset(&empty, &rescan).await;

    assert!(
        cs.new_utxos.is_empty(),
        "a coin is sent only when the wallet is read holding it"
    );
}
