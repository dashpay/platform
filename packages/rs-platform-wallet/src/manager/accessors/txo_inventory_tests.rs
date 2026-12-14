//! Coverage for [`wallet_utxos_page`] and [`classify_outpoints`] — the
//! two engine reads a store reconcile is built on. Drives a real
//! `ManagedWalletInfo` through `check_core_transaction` in the exact
//! arrival orders that produce each classification.

use std::collections::BTreeMap;
use std::sync::Arc;

use dashcore::{BlockHash, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid, Witness};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet_manager::WalletManager;

use super::{
    classify_outpoints, wallet_utxos_page, OutpointClass, OutpointOwnershipQuery,
    WALLET_UTXO_PAGE_MAX,
};
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};

pub(crate) fn bip44_account_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

pub(crate) fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[6u8; 32]).expect("valid block hash"),
        1_234_567_890,
    ))
}

fn input(previous_output: OutPoint) -> TxIn {
    TxIn {
        previous_output,
        script_sig: ScriptBuf::new(),
        sequence: 0xffffffff,
        witness: Witness::new(),
    }
}

pub(crate) fn funding(script_pubkey: ScriptBuf, seed: u8, value: u64) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![input(OutPoint {
            txid: Txid::from_slice(&[seed; 32]).expect("valid txid"),
            vout: 0,
        })],
        output: vec![TxOut {
            value,
            script_pubkey,
        }],
        special_transaction_payload: None,
    }
}

/// The rust-dashcore#992 shape: one input, one zero-value `OP_RETURN`.
pub(crate) fn collateral_burn(coin: OutPoint) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![input(coin)],
        output: vec![TxOut {
            value: 0,
            script_pubkey: dashcore::blockdata::script::Builder::new()
                .push_opcode(dashcore::opcodes::all::OP_RETURN)
                .into_script(),
        }],
        special_transaction_payload: None,
    }
}

fn foreign_script() -> ScriptBuf {
    const TEST_PUBKEY_G: [u8; 33] = [
        0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87,
        0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16,
        0xf8, 0x17, 0x98,
    ];
    let pubkey = dashcore::PublicKey::from_slice(&TEST_PUBKEY_G).expect("generator point is valid");
    dashcore::Address::p2pkh(&pubkey, key_wallet::Network::Testnet).script_pubkey()
}

pub(crate) fn manager_with(
    ctx: TestWalletContext,
) -> (WalletManager<PlatformWalletInfo>, WalletId) {
    let info = PlatformWalletInfo {
        core_wallet: ctx.managed_wallet,
        generation: Arc::new(WalletGeneration::new()),
        identity_manager: IdentityManager::new(),
        tracked_asset_locks: BTreeMap::new(),
        dpns_name_states: BTreeMap::new(),
        dashpay_backfill: Default::default(),
        rewind_barrier: Default::default(),
        tracked_collaterals: Default::default(),
        funding_issuance_floors: Default::default(),
        observed_input_conflicts: Default::default(),
        finalized_spends: Default::default(),
    };
    let mut wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");
    (wm, wallet_id)
}

pub(crate) fn query(
    account_type: AccountType,
    outpoint: OutPoint,
    script: &ScriptBuf,
) -> OutpointOwnershipQuery {
    OutpointOwnershipQuery {
        account_type,
        outpoint,
        script_pubkey: script.as_bytes().to_vec(),
    }
}

#[tokio::test]
async fn pages_walk_every_coin_once_in_order_and_terminate() {
    let mut ctx = TestWalletContext::new_random();
    let script = ctx.receive_address.script_pubkey();
    let address = ctx.receive_address.to_string();
    let mut coins = Vec::new();
    for (seed, value) in [(11u8, 1_000u64), (12, 2_000), (13, 3_000)] {
        let tx = funding(script.clone(), seed, value);
        assert!(
            ctx.check_transaction(&tx, in_block(100_000 + seed as u32))
                .await
                .is_relevant
        );
        coins.push(OutPoint {
            txid: tx.txid(),
            vout: 0,
        });
    }
    let (wm, wallet_id) = manager_with(ctx);

    let mut walked = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let (rows, has_more) = wallet_utxos_page(&wm, &wallet_id, cursor.as_ref(), 2);
        pages += 1;
        for row in &rows {
            assert_eq!(row.account_type, bip44_account_0());
            assert_eq!(row.address, address);
            assert_eq!(row.script_pubkey, script.as_bytes());
            assert!(row.is_confirmed);
            assert!(row.height >= 100_011);
            walked.push(row.outpoint);
        }
        match rows.last() {
            Some(last) if has_more => cursor = Some((last.account_type, last.outpoint)),
            _ => break,
        }
    }
    assert_eq!(pages, 2, "three coins at two per page");
    let mut expected = coins.clone();
    expected.sort();
    assert_eq!(walked, expected, "every coin once, in outpoint order");

    // Limit 0 means the default page; an oversized limit is clamped.
    let (all, more) = wallet_utxos_page(&wm, &wallet_id, None, 0);
    assert_eq!(all.len(), 3);
    assert!(!more);
    let (all, _) = wallet_utxos_page(&wm, &wallet_id, None, WALLET_UTXO_PAGE_MAX * 4);
    assert_eq!(all.len(), 3);
    // An unknown wallet is an empty terminal page.
    let (none, more) = wallet_utxos_page(&wm, &[0xEEu8; 32], None, 10);
    assert!(none.is_empty());
    assert!(!more);
}

/// The four answers, each from the arrival order that produces it.
/// `KnownUncredited` needs a spender on record in a block the wallet's
/// ChainLock covers: a coin funded and then burned while held. The field case — a collateral burn processed
/// before its funding is never recorded, the funding is, the coin is
/// absent — is `Unknown` here: no record spends it, so absence is not
/// durable evidence (the emit-time verdict covers that shape). A coin
/// spent only in the mempool is `Unknown` too: `update_utxos` removed
/// it, but the spend may never confirm and the store keeps it
/// restorable.
#[tokio::test]
async fn classifies_unspent_known_uncredited_not_owned_and_unknown() {
    let mut ctx = TestWalletContext::new_random();
    let script = ctx.receive_address.script_pubkey();

    // A coin the engine holds.
    let held = funding(script.clone(), 21, 5_000);
    assert!(
        ctx.check_transaction(&held, in_block(100_000))
            .await
            .is_relevant
    );
    let held_coin = OutPoint {
        txid: held.txid(),
        vout: 0,
    };

    // The #992 shape: burn first (irrelevant, unrecorded), funding after.
    let burned = funding(script.clone(), 22, 19_549);
    let burned_coin = OutPoint {
        txid: burned.txid(),
        vout: 0,
    };
    assert!(
        !ctx.check_transaction(&collateral_burn(burned_coin), in_block(100_002))
            .await
            .is_relevant
    );
    assert!(
        ctx.check_transaction(&burned, in_block(100_001))
            .await
            .is_relevant
    );

    // A coin spent the ordinary way: funded, then burned while held.
    let spent = funding(script.clone(), 23, 7_000);
    let spent_coin = OutPoint {
        txid: spent.txid(),
        vout: 0,
    };
    assert!(
        ctx.check_transaction(&spent, in_block(100_003))
            .await
            .is_relevant
    );
    assert!(
        ctx.check_transaction(&collateral_burn(spent_coin), in_block(100_004))
            .await
            .is_relevant
    );

    // A coin spent only in the mempool: absent from `utxos`, funding
    // known, spender unconfirmed.
    let mempool_spent = funding(script.clone(), 24, 9_000);
    let mempool_spent_coin = OutPoint {
        txid: mempool_spent.txid(),
        vout: 0,
    };
    assert!(
        ctx.check_transaction(&mempool_spent, in_block(100_005))
            .await
            .is_relevant
    );
    assert!(
        ctx.check_transaction(
            &collateral_burn(mempool_spent_coin),
            key_wallet::transaction_checking::TransactionContext::Mempool
        )
        .await
        .is_relevant
    );
    // A ChainLock over the ordinary spend's block: the spend is final.
    ctx.managed_wallet.metadata.last_applied_chain_lock = Some(
        dashcore::ephemerealdata::chain_lock::ChainLock::dummy(100_005),
    );
    let (wm, wallet_id) = manager_with(ctx);
    let never_seen = OutPoint {
        txid: Txid::from_slice(&[0x99u8; 32]).expect("valid txid"),
        vout: 0,
    };
    let queries = vec![
        query(bip44_account_0(), held_coin, &script),
        query(bip44_account_0(), burned_coin, &script),
        query(bip44_account_0(), spent_coin, &script),
        query(bip44_account_0(), mempool_spent_coin, &script),
        query(bip44_account_0(), burned_coin, &foreign_script()),
        query(bip44_account_0(), never_seen, &script),
        // The right coin filed under the wrong account: the CoinJoin
        // account exists but its pools never monitored a BIP44 script,
        // so ownership fails before the txid is even consulted.
        query(
            AccountType::CoinJoin {
                index: ChildIndex::ZERO,
            },
            burned_coin,
            &script,
        ),
        // A coin filed under an account the wallet does not have at all.
        query(
            AccountType::CoinJoin {
                index: ChildIndex::new_const(7),
            },
            burned_coin,
            &script,
        ),
        // A held coin filed under a contact's watch-only chain: the
        // guard answers before the unspent search does.
        query(
            AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: [0x11u8; 32],
                friend_identity_id: [0x22u8; 32],
            },
            held_coin,
            &script,
        ),
    ];
    let classes = classify_outpoints(&wm, &wallet_id, &queries);
    assert_eq!(
        classes,
        vec![
            OutpointClass::Unspent,
            OutpointClass::Unknown,
            OutpointClass::KnownUncredited,
            OutpointClass::Unknown,
            OutpointClass::NotOwned,
            OutpointClass::Unknown,
            OutpointClass::NotOwned,
            OutpointClass::Unknown,
            OutpointClass::Unknown,
        ]
    );
    // An unknown wallet has no opinion about anything.
    assert_eq!(
        classify_outpoints(&wm, &[0xEEu8; 32], &queries[..2]),
        vec![OutpointClass::Unknown, OutpointClass::Unknown]
    );
    assert!(classify_outpoints(&wm, &wallet_id, &[]).is_empty());
}

/// A funded and spent coin: the funding and the spend both mined, the
/// spend not yet covered by a ChainLock.
async fn wallet_with_a_spent_coin() -> (
    WalletManager<PlatformWalletInfo>,
    WalletId,
    OutpointOwnershipQuery,
    Transaction,
) {
    let mut ctx = TestWalletContext::new_random();
    let script = ctx.receive_address.script_pubkey();
    let funded = funding(script.clone(), 41, 6_000);
    assert!(
        ctx.check_transaction(&funded, in_block(100_000))
            .await
            .is_relevant
    );
    let coin = OutPoint {
        txid: funded.txid(),
        vout: 0,
    };
    let spend = collateral_burn(coin);
    let (wm, wallet_id) = manager_with(ctx);
    (
        wm,
        wallet_id,
        query(bip44_account_0(), coin, &script),
        spend,
    )
}

fn spend_record_kept(
    wm: &WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    spend: &Transaction,
) -> bool {
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    wm.get_wallet_info(wallet_id)
        .expect("wallet")
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter_map(|account| account.as_funds())
        .any(|funds| funds.transactions().contains_key(&spend.txid()))
}

/// The ChainLock promotion drops the spender's record (with
/// `keep-finalized-transactions` off), and the spend still counts: the
/// wallet kept what the record spent.
#[tokio::test]
async fn a_spend_counts_after_the_chain_lock_drops_its_record() {
    use key_wallet::transaction_checking::WalletTransactionChecker;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

    let (mut wm, wallet_id, coin, spend) = wallet_with_a_spent_coin().await;
    let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
    assert!(
        info.check_core_transaction(&spend, in_block(100_001), wallet, true, true)
            .await
            .is_relevant
    );
    info.apply_chain_lock(dashcore::ephemerealdata::chain_lock::ChainLock::dummy(
        100_001,
    ));

    #[cfg(not(feature = "keep-finalized-transactions"))]
    assert!(
        !spend_record_kept(&wm, &wallet_id, &spend),
        "the promotion dropped the spender"
    );
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, std::slice::from_ref(&coin)),
        vec![OutpointClass::KnownUncredited]
    );
}

/// A spend first seen in a ChainLocked block is dropped as it is
/// recorded, before any ChainLock reaches the wallet's metadata. The
/// engine can no longer give that coin back, so the spend counts too.
#[tokio::test]
async fn a_spend_first_seen_chain_locked_counts() {
    use key_wallet::transaction_checking::WalletTransactionChecker;

    let (mut wm, wallet_id, coin, spend) = wallet_with_a_spent_coin().await;
    let (wallet, info) = wm.get_wallet_mut_and_info_mut(&wallet_id).expect("wallet");
    let block = in_block(100_001).block_info().copied().expect("mined");
    assert!(
        info.check_core_transaction(
            &spend,
            TransactionContext::InChainLockedBlock(block),
            wallet,
            true,
            true
        )
        .await
        .is_relevant
    );

    // With `keep-finalized-transactions` on the record stays, and no
    // ChainLock in the wallet's metadata covers its block yet:
    // `truncate_above` could still drop it, so it is no verdict.
    let expected = if cfg!(feature = "keep-finalized-transactions") {
        OutpointClass::Unknown
    } else {
        assert!(!spend_record_kept(&wm, &wallet_id, &spend));
        OutpointClass::KnownUncredited
    };
    assert_eq!(
        classify_outpoints(&wm, &wallet_id, std::slice::from_ref(&coin)),
        vec![expected]
    );
}
