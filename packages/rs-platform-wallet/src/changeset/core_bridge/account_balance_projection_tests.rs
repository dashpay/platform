//! The store's account rows get each account's balance from the rounds of
//! the events upstream sends with a balance, by the rule the live
//! per-account read uses (see [`CoreChangeSet::account_balances`]).

use dashcore::{Address as DashAddress, Block, Transaction};
use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet_manager::WalletInterface;

use super::*;
use crate::test_support::funded_wallet_manager_with_contact;
use crate::test_support::prelude::*;
use crate::wallet::platform_wallet::WalletId;

const BIP44_FUNDS: u64 = 9_000_000;
const CONTACT_FUNDS: u64 = 2_000_000;
const RECEIVED: u64 = 1_000_000;
const PAID_TO_CONTACT: u64 = 300_000;

fn bip44_account_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

async fn bip44_address(
    manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
) -> DashAddress {
    let wm = manager.read().await;
    wm.get_wallet_info(wallet_id)
        .unwrap()
        .core_wallet
        .first_bip44_managed_account()
        .unwrap()
        .utxos
        .values()
        .next()
        .unwrap()
        .address
        .clone()
}

/// Adds a contact's account the wallet watches to pay it, and returns the
/// account and one of its addresses.
async fn add_contacts_watched_account(
    manager: &RwLock<WalletManager<PlatformWalletInfo>>,
    wallet_id: &WalletId,
) -> (AccountType, DashAddress) {
    let account_type = AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [0xAA; 32],
        friend_identity_id: [0xCC; 32],
    };
    let contact_xpub = ExtendedPubKey::from_priv(
        &ExtendedPrivKey::new_master(Network::Testnet, &[7u8; 64]).unwrap(),
    );
    let mut managed = ManagedCoreFundsAccount::from_account(&key_wallet::Account {
        parent_wallet_id: Some(*wallet_id),
        account_type,
        network: Network::Testnet,
        account_xpub: contact_xpub,
        is_watch_only: true,
    })
    .unwrap();
    let address = managed
        .next_address_with_info(Some(&contact_xpub))
        .unwrap()
        .address;
    let mut wm = manager.write().await;
    let (wallet, info) = wm.get_wallet_mut_and_info_mut(wallet_id).unwrap();
    wallet
        .add_account(account_type, Some(contact_xpub))
        .unwrap();
    info.core_wallet
        .accounts
        .insert_funds_bearing_account(managed)
        .unwrap();
    (account_type, address)
}

/// Processes a block at `height` holding `transactions`, and returns the
/// projection of the `BlockProcessed` event it brings.
async fn block_round(
    manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    height: u32,
    transactions: Vec<Transaction>,
) -> CoreChangeSet {
    let mut events = manager.read().await.subscribe_events();
    let block = Block::dummy(height, transactions);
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
    while let Ok(event) = events.try_recv() {
        if matches!(event, WalletEvent::BlockProcessed { .. }) {
            return build_core_changeset(manager, &event).await;
        }
    }
    panic!("the block should bring a BlockProcessed event");
}

#[tokio::test]
async fn should_store_every_own_accounts_balance_with_a_block_that_pays_one_account() {
    let (manager, wallet_id, _generation, _signer, contact_receiving) =
        funded_wallet_manager_with_contact(&[BIP44_FUNDS], &[CONTACT_FUNDS]).await;
    let address = bip44_address(&manager, &wallet_id).await;

    let cs = block_round(
        &manager,
        wallet_id,
        2,
        vec![Transaction::dummy(&address, 5..6, &[RECEIVED])],
    )
    .await;

    let bip44 = cs.account_balances[&bip44_account_0()];
    assert_eq!(bip44.confirmed(), BIP44_FUNDS + RECEIVED);
    assert_eq!(bip44.total(), BIP44_FUNDS + RECEIVED);
    // The block did not touch the contact's receiving account; its row still
    // gets its balance, so a row stored as zero before is corrected too.
    let receiving = cs.account_balances[&contact_receiving];
    assert_eq!(receiving.confirmed(), CONTACT_FUNDS);
    assert_eq!(receiving.total(), CONTACT_FUNDS);
}

#[tokio::test]
async fn should_store_the_balances_the_live_account_read_reports() {
    let (manager, wallet_id, _generation, _signer, _contact_receiving) =
        funded_wallet_manager_with_contact(&[BIP44_FUNDS], &[CONTACT_FUNDS]).await;
    let address = bip44_address(&manager, &wallet_id).await;

    let cs = block_round(
        &manager,
        wallet_id,
        2,
        vec![Transaction::dummy(&address, 5..6, &[RECEIVED])],
    )
    .await;

    let live = {
        let wm = manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).unwrap();
        own_account_balances(
            &info.core_wallet.accounts,
            info.core_wallet.metadata.last_processed_height,
        )
    };
    assert_eq!(cs.account_balances, live);
    assert!(cs.account_balances.contains_key(&bip44_account_0()));
}

#[tokio::test]
async fn should_leave_a_contacts_watched_account_out_of_the_stored_balances() {
    let (manager, wallet_id, _generation, _signer, _contact_receiving) =
        funded_wallet_manager_with_contact(&[BIP44_FUNDS], &[CONTACT_FUNDS]).await;
    let (watched, contact_address) = add_contacts_watched_account(&manager, &wallet_id).await;
    let address = bip44_address(&manager, &wallet_id).await;

    let cs = block_round(
        &manager,
        wallet_id,
        2,
        vec![
            Transaction::dummy(&contact_address, 6..7, &[PAID_TO_CONTACT]),
            Transaction::dummy(&address, 7..8, &[RECEIVED]),
        ],
    )
    .await;

    let held_for_contact: u64 = {
        let wm = manager.read().await;
        wm.get_wallet_info(&wallet_id)
            .unwrap()
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .values()
            .flat_map(|account| account.utxos.values())
            .map(|utxo| utxo.txout.value)
            .sum()
    };
    assert_eq!(held_for_contact, PAID_TO_CONTACT);
    assert!(!cs.account_balances.contains_key(&watched));
    assert_eq!(
        cs.account_balances[&bip44_account_0()].total(),
        BIP44_FUNDS + RECEIVED
    );
}

#[tokio::test]
async fn should_store_no_balances_with_an_event_that_carries_none() {
    let (manager, wallet_id, _generation, _signer, _contact_receiving) =
        funded_wallet_manager_with_contact(&[BIP44_FUNDS], &[CONTACT_FUNDS]).await;

    let cs = build_core_changeset(
        &manager,
        &WalletEvent::SyncHeightAdvanced {
            wallet_id,
            height: 1,
        },
    )
    .await;

    assert!(cs.account_balances.is_empty());
}

#[tokio::test]
async fn should_store_no_balances_for_a_wallet_the_manager_no_longer_holds() {
    let (manager, wallet_id, _generation, _signer, _contact_receiving) =
        funded_wallet_manager_with_contact(&[BIP44_FUNDS], &[CONTACT_FUNDS]).await;
    let address = bip44_address(&manager, &wallet_id).await;
    let mut events = manager.read().await.subscribe_events();
    let block = Block::dummy(2, vec![Transaction::dummy(&address, 5..6, &[RECEIVED])]);
    manager
        .write()
        .await
        .process_block_for_wallets(&block, block.block_hash(), 2, &BTreeSet::from([wallet_id]))
        .await;
    manager.write().await.remove_wallet(&wallet_id).unwrap();

    let mut projected = Vec::new();
    while let Ok(event) = events.try_recv() {
        projected.push(build_core_changeset(&manager, &event).await);
    }

    assert!(!projected.is_empty());
    assert!(projected.iter().all(|cs| cs.account_balances.is_empty()));
}
