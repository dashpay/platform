use super::*;
use dashcore::{Block, BlockHash, OutPoint, TxIn, TxOut, Witness};
use key_wallet::bip32::ChildIndex;
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::BlockInfo;
use key_wallet::wallet::initialization::WalletAccountCreationOptions;
use key_wallet_manager::{WalletId, WalletInterface, WalletManager};

fn spending(outpoint: OutPoint) -> Transaction {
    Transaction {
        version: 1,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: outpoint,
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

#[tokio::test]
async fn should_keep_only_the_wallets_own_coins_a_finalized_spender_spent() {
    use crate::manager::accessors::txo_inventory_tests::{in_block, manager_with};

    for first_seen_chain_locked in [false, true] {
        let mut ctx = TestWalletContext::new_random();
        let mut paid = spending(OutPoint {
            txid: Txid::from_slice(&[0x51; 32]).unwrap(),
            vout: 0,
        });
        paid.output = vec![
            TxOut {
                value: 6_000,
                script_pubkey: ctx.receive_address.script_pubkey(),
            },
            TxOut {
                value: 5_000,
                script_pubkey: ScriptBuf::new_op_return(&[1]),
            },
        ];
        assert!(
            ctx.check_transaction(&paid, in_block(100))
                .await
                .is_relevant
        );
        let ours = OutPoint::new(paid.txid(), 0);
        let theirs = OutPoint::new(paid.txid(), 1);
        let mut spend = spending(ours);
        spend.input.push(TxIn {
            previous_output: theirs,
            ..Default::default()
        });
        let (mut wm, wallet_id) = manager_with(ctx);
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();

        if first_seen_chain_locked {
            let block = in_block(101).block_info().copied().unwrap();
            let context = TransactionContext::InChainLockedBlock(block);
            assert!(
                info.check_core_transaction(&spend, context, wallet, true, true)
                    .await
                    .is_relevant
            );
        } else {
            assert!(
                info.check_core_transaction(&spend, in_block(101), wallet, true, true)
                    .await
                    .is_relevant
            );
            info.apply_chain_lock(ChainLock::dummy(101));
        }

        if DROPS_FINALIZED_RECORDS {
            assert_eq!(
                info.finalized_spends,
                std::collections::HashSet::from([ours]),
                "first seen ChainLocked: {first_seen_chain_locked}"
            );
        } else {
            assert!(info.finalized_spends.is_empty());
        }
    }
}

#[tokio::test]
async fn should_not_finalize_a_mempool_spender_attributed_by_a_chain_locked_funding() {
    use crate::manager::accessors::classify_outpoints;
    use crate::manager::accessors::txo_inventory_tests::{
        bip44_account_0, funding, in_block, manager_with, query,
    };

    let ctx = TestWalletContext::new_random();
    let script = ctx.receive_address.script_pubkey();
    let funded = funding(script.clone(), 0x54, 6_000);
    let coin = OutPoint::new(funded.txid(), 0);
    let mut spender = spending(coin);
    spender.output = vec![TxOut {
        value: 5_000,
        script_pubkey: script.clone(),
    }];
    let (mut wm, wallet_id) = manager_with(ctx);
    {
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();
        assert!(
            info.check_core_transaction(&spender, TransactionContext::Mempool, wallet, true, true)
                .await
                .is_relevant
        );
        let block = in_block(100).block_info().copied().unwrap();
        let result = info
            .check_core_transaction(
                &funded,
                TransactionContext::InChainLockedBlock(block),
                wallet,
                true,
                true,
            )
            .await;
        assert!(result.is_relevant);
        assert!(result
            .updated_records
            .iter()
            .any(|record| record.txid == spender.txid() && !record.context.is_chain_locked()));
        assert!(!info.finalized_spends.contains(&coin));
    }
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, &[query(bip44_account_0(), coin, &script)]),
        vec![crate::manager::accessors::OutpointClass::Unknown]
    );
}

#[tokio::test]
async fn should_name_each_coin_of_a_multi_account_spend_once() {
    use crate::manager::accessors::txo_inventory_tests::{funding, in_block, manager_with};

    let mut ctx = TestWalletContext::new_random();
    let bip32_xpub = ctx
        .wallet
        .accounts
        .standard_bip32_accounts
        .get(&ChildIndex::ZERO)
        .unwrap()
        .account_xpub;
    let bip32_address = ctx
        .managed_wallet
        .first_bip32_managed_account_mut()
        .unwrap()
        .next_receive_address(Some(&bip32_xpub))
        .unwrap();
    let to_bip44 = funding(ctx.receive_address.script_pubkey(), 0x52, 6_000);
    let to_bip32 = funding(bip32_address.script_pubkey(), 0x53, 7_000);
    assert!(
        ctx.check_transaction(&to_bip44, in_block(100))
            .await
            .is_relevant
    );
    assert!(
        ctx.check_transaction(&to_bip32, in_block(100))
            .await
            .is_relevant
    );
    let mut coins = vec![
        OutPoint::new(to_bip44.txid(), 0),
        OutPoint::new(to_bip32.txid(), 0),
    ];
    let mut spend = spending(coins[0]);
    spend.input.push(TxIn {
        previous_output: coins[1],
        ..Default::default()
    });
    let (mut wm, wallet_id) = manager_with(ctx);
    let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).unwrap();

    let result = info
        .check_core_transaction(&spend, in_block(101), wallet, true, true)
        .await;
    assert_eq!(result.new_records.len(), 2);
    let mut named: Vec<OutPoint> =
        owned_spends(result.new_records.iter().chain(&result.updated_records)).collect();
    named.sort();
    coins.sort();
    assert_eq!(named, coins);
}

#[tokio::test]
async fn should_prune_final_observed_spends_when_a_chain_lock_height_is_noted() {
    let mut wallet =
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).unwrap();
    let mut info = PlatformWalletInfo::from_wallet(&wallet, 0);
    let final_spend = OutPoint::new(Txid::from([0x01; 32]), 0);
    let open_spend = OutPoint::new(Txid::from([0x03; 32]), 0);
    for (outpoint, height) in [(final_spend, 50), (open_spend, 150)] {
        let block = BlockInfo::new(height, BlockHash::from([0x07; 32]), 1_735_689_600);
        info.check_core_transaction(
            &spending(outpoint),
            TransactionContext::InBlock(block),
            &mut wallet,
            true,
            false,
        )
        .await;
    }
    info.update_synced_height(100);
    assert_eq!(info.core_wallet.observed_spent_outpoints().len(), 2);

    info.note_chain_lock_height(200);

    let observed = info.core_wallet.observed_spent_outpoints();
    assert!(!observed.contains_key(&final_spend));
    assert!(observed.contains_key(&open_spend));
}

#[test]
fn should_note_a_truncation_only_when_it_lowers_the_scan_cursor() {
    let wallet = Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None).unwrap();
    let mut info = PlatformWalletInfo::from_wallet(&wallet, 0);
    info.core_wallet.metadata.last_processed_height = 1_000;
    info.core_wallet.update_synced_height(1_000);
    info.apply_chain_lock(ChainLock::dummy(950));

    assert!(info.truncate_above(949).is_err());
    info.truncate_above(1_000).unwrap();
    assert_eq!(info.synced_height(), 1_000);
    assert_eq!(info.rewind_barrier.epoch(), 0);
    assert_eq!(info.dashpay_backfill.unpersisted_cursor, None);

    info.truncate_above(960).unwrap();
    assert_eq!(info.synced_height(), 960);
    assert_eq!(info.rewind_barrier.epoch(), 1);
    assert_eq!(info.dashpay_backfill.unpersisted_cursor, Some(960));
    assert_eq!(info.dashpay_backfill.unpersisted_cursor_epoch, Some(1));
}

fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::dummy(height),
        1_700_000_000,
    ))
}

/// A transaction spending `previous_output` to an address that is not
/// the wallet's.
fn spend_of(previous_output: OutPoint) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output,
            script_sig: ScriptBuf::new(),
            sequence: 0xffffffff,
            witness: Witness::new(),
        }],
        output: vec![TxOut {
            value: 90_000,
            script_pubkey: DashAddress::dummy(Network::Testnet, 7).script_pubkey(),
        }],
        special_transaction_payload: None,
    }
}

// The delegations dash-spv reaches only through `WalletManager`, driven
// through that manager so a missing or wrong forward shows up as the
// behaviour it breaks.

/// A manager holding `ctx`'s wallet as a `PlatformWalletInfo`.
fn manager_holding(ctx: TestWalletContext) -> (WalletManager<PlatformWalletInfo>, WalletId) {
    let mut info = PlatformWalletInfo::from_wallet(&ctx.wallet, 0);
    info.core_wallet = ctx.managed_wallet;
    let mut manager = WalletManager::<PlatformWalletInfo>::new(Network::Testnet);
    let wallet_id = manager.insert_wallet(ctx.wallet, info).unwrap();
    (manager, wallet_id)
}

#[tokio::test]
async fn should_prune_observed_spends_up_to_a_noted_chain_lock_height() {
    let mut ctx = TestWalletContext::new_random();
    let below = OutPoint::new(Txid::from_byte_array([0x01; 32]), 0);
    let at = OutPoint::new(Txid::from_byte_array([0x02; 32]), 0);
    let above = OutPoint::new(Txid::from_byte_array([0x03; 32]), 0);
    ctx.check_transaction(&spend_of(below), in_block(50)).await;
    ctx.check_transaction(&spend_of(at), in_block(100)).await;
    ctx.check_transaction(&spend_of(above), in_block(150)).await;
    ctx.managed_wallet.update_synced_height(200);
    let (mut manager, wallet_id) = manager_holding(ctx);

    manager.note_chain_lock_height(100);

    let core = &manager.get_wallet_info(&wallet_id).unwrap().core_wallet;
    let observed = core.observed_spent_outpoints();
    assert!(!observed.contains_key(&below));
    assert!(!observed.contains_key(&at));
    assert!(observed.contains_key(&above));
    assert!(core.last_applied_chain_lock().is_none());
}

#[tokio::test]
async fn should_ask_to_reapply_the_block_of_a_spend_seen_before_its_funding() {
    let ctx = TestWalletContext::new_random();
    let funding = Transaction::dummy(&ctx.receive_address, 0..1, &[100_000]);
    let spend = spend_of(OutPoint::new(funding.txid(), 0));
    let (mut manager, wallet_id) = manager_holding(ctx);
    let wallets = BTreeSet::from([wallet_id]);
    let spend_block = Block::dummy(200, vec![spend.clone()]);
    let funding_block = Block::dummy(100, vec![funding.clone()]);

    manager
        .process_block_for_wallets(&spend_block, spend_block.block_hash(), 200, &wallets)
        .await;
    let funded = manager
        .process_block_for_wallets(&funding_block, funding_block.block_hash(), 100, &wallets)
        .await;
    assert_eq!(
        funded.reapply_heights,
        BTreeMap::from([(wallet_id, BTreeSet::from([200]))])
    );

    manager
        .process_block_for_wallets(&spend_block, spend_block.block_hash(), 200, &wallets)
        .await;
    let info = manager.get_wallet_info(&wallet_id).unwrap();
    assert!(info
        .transaction_history()
        .iter()
        .any(|record| record.txid == spend.txid()));
    assert!(info.unrecorded_spend_heights(&funding).is_empty());
}
