//! A block whose ProRegTx locks a collateral reaches the persister with
//! that lock, through the `BlockProcessed` event upstream emits for it.

use std::collections::BTreeSet;

use dashcore::{Block, Transaction};
use key_wallet::account::account_type::StandardAccountType;
use key_wallet_manager::WalletInterface;
use tokio::sync::broadcast::Receiver;

use super::*;
use crate::test_support::{
    coin_worth, funded_wallet_manager_with_outputs, masternode_registration,
    MASTERNODE_COLLATERAL_DUFFS,
};
use crate::wallet::outpoint_locks::track_masternode_collaterals;

const SPARE: u64 = 500_000_000;

/// A wallet holding a 1,000 DASH coin and a spare one, with no
/// registration processed yet. Returns the manager, the wallet, a
/// subscription to its events and the 1,000 DASH coin.
async fn wallet_holding_a_collateral() -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    Receiver<WalletEvent>,
    OutPoint,
) {
    let (manager, wallet_id, _generation, _signer) = funded_wallet_manager_with_outputs(
        StandardAccountType::BIP44Account,
        &[MASTERNODE_COLLATERAL_DUFFS, SPARE],
    )
    .await;
    let collateral = coin_worth(
        &manager,
        &wallet_id,
        StandardAccountType::BIP44Account,
        MASTERNODE_COLLATERAL_DUFFS,
    )
    .await;
    let events = manager.read().await.subscribe_events();
    (manager, wallet_id, events, collateral)
}

/// Process a block at `height` holding the registration of `collateral`
/// (funded and signed elsewhere, so nothing else of it is the wallet's)
/// and return the lock deltas of the changesets its events project to.
async fn locks_stored_for_registration_block(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    events: &mut Receiver<WalletEvent>,
    collateral: OutPoint,
    height: u32,
) -> Vec<BTreeMap<OutPoint, bool>> {
    let block = Block::dummy(height, vec![masternode_registration(collateral)]);
    manager
        .write()
        .await
        .process_block_for_wallets(
            &block,
            block.block_hash(),
            height,
            &BTreeSet::from([wallet_id]),
        )
        .await;
    let mut stored = Vec::new();
    while let Ok(event) = events.try_recv() {
        let cs = build_core_changeset(manager, &event).await;
        if !cs.is_empty_no_records() && !cs.outpoint_locks.is_empty() {
            stored.push(cs.outpoint_locks);
        }
    }
    stored
}

#[tokio::test]
async fn should_store_a_registration_lock_with_the_block_that_made_it() {
    let (manager, wallet_id, mut events, collateral) = wallet_holding_a_collateral().await;

    let stored =
        locks_stored_for_registration_block(&manager, wallet_id, &mut events, collateral, 2).await;

    assert_eq!(
        stored,
        vec![BTreeMap::from([(collateral, true)])],
        "the block's changeset carries the lock, and is not dropped as empty"
    );
}

#[tokio::test]
async fn should_not_store_a_lock_the_wallet_already_holds() {
    let (manager, wallet_id, mut events, collateral) = wallet_holding_a_collateral().await;
    locks_stored_for_registration_block(&manager, wallet_id, &mut events, collateral, 2).await;

    // A later block carrying the registration again, as a rescan does.
    let stored =
        locks_stored_for_registration_block(&manager, wallet_id, &mut events, collateral, 3).await;

    assert!(stored.is_empty(), "the lock is stored once");
}

/// A tracked masternode's collateral that a block pays the wallet is
/// locked by that block's check, and the block's changeset stores the
/// lock.
#[tokio::test]
async fn should_store_the_lock_of_a_tracked_collateral_with_the_block_that_brings_it() {
    let (manager, wallet_id, mut events, held) = wallet_holding_a_collateral().await;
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
    let incoming = Transaction::dummy(&address, 9..10, &[MASTERNODE_COLLATERAL_DUFFS]);
    let collateral = OutPoint::new(incoming.txid(), 0);
    assert!(
        track_masternode_collaterals(&manager, &BTreeSet::from([collateral]))
            .await
            .is_empty(),
        "the wallet does not hold the coin yet"
    );

    let block = Block::dummy(2, vec![incoming]);
    manager
        .write()
        .await
        .process_block_for_wallets(&block, block.block_hash(), 2, &BTreeSet::from([wallet_id]))
        .await;
    let mut stored = Vec::new();
    while let Ok(event) = events.try_recv() {
        let cs = build_core_changeset(&manager, &event).await;
        if !cs.outpoint_locks.is_empty() {
            stored.push(cs.outpoint_locks);
        }
    }

    assert_eq!(stored, vec![BTreeMap::from([(collateral, true)])]);
}
