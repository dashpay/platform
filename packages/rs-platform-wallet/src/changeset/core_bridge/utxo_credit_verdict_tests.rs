//! Coverage for [`utxo_credit_verdicts_from_wallet`] — the engine's
//! verdict on outputs a record classifies as ours but the engine never
//! credited. Drives a real `ManagedWalletInfo` through
//! `check_core_transaction` in the exact arrival orders that produce
//! each verdict, then runs the bridge's derivation over the
//! post-mutation state, as the event adapter does at runtime.

use super::*;
use dashcore::{BlockHash, OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Txid, Witness};
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::{BlockInfo, WalletTransactionChecker};
use key_wallet::{ChildIndex, WalletCoreBalance};
use key_wallet_manager::WalletManager;

fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[9u8; 32]).expect("valid block hash"),
        1_234_567_890,
    ))
}

/// A P2PKH script the wallet does not monitor (the secp256k1
/// generator point), for counterparty outputs.
fn foreign_script() -> ScriptBuf {
    const TEST_PUBKEY_G: [u8; 33] = [
        0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87,
        0x0b, 0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16,
        0xf8, 0x17, 0x98,
    ];
    let pubkey = dashcore::PublicKey::from_slice(&TEST_PUBKEY_G).expect("generator point is valid");
    dashcore::Address::p2pkh(&pubkey, key_wallet::Network::Testnet).script_pubkey()
}

fn input(previous_output: OutPoint) -> TxIn {
    TxIn {
        previous_output,
        script_sig: ScriptBuf::new(),
        sequence: 0xffffffff,
        witness: Witness::new(),
    }
}

fn spend_to(previous_output: OutPoint, script_pubkey: ScriptBuf, value: u64) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![input(previous_output)],
        output: vec![TxOut {
            value,
            script_pubkey,
        }],
        special_transaction_payload: None,
    }
}

/// The rust-dashcore#992 shape: one input (the coin) and a sole
/// zero-value `OP_RETURN` output — a CoinJoin collateral burn. It pays
/// nothing back to the wallet, so its only tie to us is the input.
fn collateral_burn(coin: OutPoint) -> Transaction {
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

fn funding_of(receive_script: ScriptBuf, seed: u8) -> Transaction {
    spend_to(
        OutPoint {
            txid: Txid::from_slice(&[seed; 32]).expect("valid txid"),
            vout: 0,
        },
        receive_script,
        19_549,
    )
}

/// The field case: the burn is processed BEFORE the funding output is
/// recognised, matches nothing, and is discarded — but the #649 map
/// notes the spend. When the funding record then arrives it classifies
/// the output `Received` and the persister would materialise an unspent
/// row, while the engine skipped the credit. The verdict names the
/// observed spending height.
#[tokio::test]
async fn collateral_burn_seen_before_its_funding_yields_observed_spent() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();
    let fund_tx = funding_of(receive_address.script_pubkey(), 2);
    let coin = OutPoint {
        txid: fund_tx.txid(),
        vout: 0,
    };

    let burn_result = managed_wallet
        .check_core_transaction(
            &collateral_burn(coin),
            in_block(100_001),
            &mut wallet,
            true,
            true,
        )
        .await;
    assert!(
        !burn_result.is_relevant,
        "a burn of an unknown coin matches nothing"
    );
    assert!(burn_result.new_records.is_empty());
    assert!(burn_result.updated_records.is_empty());

    let fund_result = managed_wallet
        .check_core_transaction(&fund_tx, in_block(100_000), &mut wallet, true, true)
        .await;
    assert!(fund_result.is_relevant);
    let funding_record = fund_result
        .new_records
        .first()
        .expect("the funding transaction is recorded");
    assert!(
        funding_record
            .output_details
            .iter()
            .any(|d| d.index == 0 && d.role == OutputRole::Received),
        "the record still classifies the output as ours"
    );
    let funds = managed_wallet
        .first_bip44_managed_account()
        .expect("bip44 account");
    assert!(
        !funds.utxos.contains_key(&coin),
        "the engine never credited the coin"
    );

    let verdicts = utxo_credit_verdicts_from_wallet(&managed_wallet, &[funding_record]);
    assert_eq!(
        verdicts.get(&coin),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 })
    );
    assert_eq!(verdicts.len(), 1);
}

/// The ordinary case carries no verdict at all: a credited output must
/// keep today's behaviour byte for byte.
#[tokio::test]
async fn credited_output_yields_no_verdict() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();
    let fund_tx = funding_of(receive_address.script_pubkey(), 3);
    let fund_result = managed_wallet
        .check_core_transaction(&fund_tx, in_block(100_000), &mut wallet, true, true)
        .await;
    let funding_record = fund_result.new_records.first().expect("funding record");
    let funds = managed_wallet
        .first_bip44_managed_account()
        .expect("bip44 account");
    assert!(funds.utxos.contains_key(&OutPoint {
        txid: fund_tx.txid(),
        vout: 0
    }));

    assert!(utxo_credit_verdicts_from_wallet(&managed_wallet, &[funding_record]).is_empty());
}

/// A mempool transaction whose input a block already spent is recorded
/// (history keeps the attempt) but credits nothing — and no sweep will
/// ever delete its row, since the winner arrived first. Its outputs
/// read `Doomed`.
#[tokio::test]
async fn doomed_mempool_record_yields_doomed() {
    let TestWalletContext {
        mut managed_wallet,
        mut wallet,
        receive_address,
        ..
    } = TestWalletContext::new_random();
    let fund_tx = funding_of(receive_address.script_pubkey(), 4);
    let coin = OutPoint {
        txid: fund_tx.txid(),
        vout: 0,
    };
    managed_wallet
        .check_core_transaction(&fund_tx, in_block(100_000), &mut wallet, true, true)
        .await;
    // The winner: a block spend of the coin to a stranger.
    let winner = spend_to(coin, foreign_script(), 19_000);
    let winner_result = managed_wallet
        .check_core_transaction(&winner, in_block(100_001), &mut wallet, true, true)
        .await;
    assert!(winner_result.is_relevant);
    // The loser arrives afterwards from the mempool, paying us back.
    let loser = spend_to(coin, receive_address.script_pubkey(), 18_000);
    let loser_result = managed_wallet
        .check_core_transaction(&loser, TransactionContext::Mempool, &mut wallet, true, true)
        .await;
    assert!(loser_result.is_relevant, "it pays one of our addresses");
    let loser_record = loser_result.new_records.first().expect("loser record");
    let loser_output = OutPoint {
        txid: loser.txid(),
        vout: 0,
    };
    let funds = managed_wallet
        .first_bip44_managed_account()
        .expect("bip44 account");
    assert!(!funds.utxos.contains_key(&loser_output));

    let verdicts = utxo_credit_verdicts_from_wallet(&managed_wallet, &[loser_record]);
    assert_eq!(
        verdicts.get(&loser_output),
        Some(&UtxoCreditVerdict::Doomed)
    );
}

/// End to end through the event bridge: the funding record's
/// `BlockProcessed` changeset carries the verdict next to the very
/// `new_utxos` entry the persister would otherwise trust, and a wallet
/// the manager does not know yields no verdict rather than a wrong one.
#[tokio::test]
async fn block_processed_changeset_carries_the_verdict() {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;

    let mut ctx = TestWalletContext::new_random();
    let fund_tx = funding_of(ctx.receive_address.script_pubkey(), 5);
    let coin = OutPoint {
        txid: fund_tx.txid(),
        vout: 0,
    };
    let burn_result = ctx
        .check_transaction(&collateral_burn(coin), in_block(100_001))
        .await;
    assert!(!burn_result.is_relevant);
    let fund_result = ctx.check_transaction(&fund_tx, in_block(100_000)).await;
    let funding_record = fund_result
        .new_records
        .first()
        .expect("funding record")
        .clone();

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
    let manager = Arc::new(RwLock::new(wm));

    let event = |wallet_id: WalletId| WalletEvent::BlockProcessed {
        wallet_id,
        height: 100_000,
        chain_lock: None,
        inserted: vec![funding_record.clone()],
        updated: vec![],
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    };

    let cs = build_core_changeset(&manager, &event(wallet_id)).await;
    assert_eq!(
        cs.utxo_credit_verdicts.get(&coin),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 })
    );
    assert!(
        cs.new_utxos.iter().any(|u| u.outpoint == coin),
        "the additive projection is unchanged; the verdict rides beside it"
    );
    assert!(!cs.is_empty_no_records());

    let unknown = build_core_changeset(&manager, &event([0xEEu8; 32])).await;
    assert!(unknown.utxo_credit_verdicts.is_empty());
}

#[tokio::test]
async fn should_preserve_held_sibling_verdict_through_buffered_block_projection() {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;

    for credited in [false, true] {
        let mut ctx = TestWalletContext::new_random();
        let funding = funding_of(ctx.receive_address.script_pubkey(), 71);
        let coin = OutPoint::new(funding.txid(), 0);
        let burn = ctx
            .check_transaction(&collateral_burn(coin), in_block(100_001))
            .await;
        assert!(
            !burn.is_relevant,
            "there is no spender record to repair a lost verdict"
        );
        let result = ctx.check_transaction(&funding, in_block(100_000)).await;
        let sibling = result.new_records[0].clone();
        let mut marker = sibling.clone();
        marker.account_type = AccountType::IdentityRegistration;
        marker.input_details.clear();
        marker.output_details.clear();
        marker.net_amount = 0;
        marker.context = in_block(100_002);
        let info = PlatformWalletInfo {
            core_wallet: ctx.managed_wallet,
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        };
        let mut wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
        let wallet_id = wm.insert_wallet(ctx.wallet, info).unwrap();
        let manager = Arc::new(RwLock::new(wm));
        let block = |record| WalletEvent::BlockProcessed {
            wallet_id,
            height: 100_002,
            chain_lock: None,
            inserted: vec![],
            updated: vec![record],
            matured: vec![],
            balance: WalletCoreBalance::default(),
            account_balances: BTreeMap::new(),
            addresses_derived: vec![],
            locked_outpoints: Vec::new(),
        };
        let durable = DurableCursors::default();
        let mut batch = BTreeMap::new();
        project_event_into_batch(&manager, &durable, &block(sibling.clone()), &mut batch).await;
        assert_eq!(
            batch[&wallet_id].core.utxo_credit_verdicts.get(&coin),
            Some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 })
        );
        if credited {
            manager
                .write()
                .await
                .get_wallet_info_mut(&wallet_id)
                .unwrap()
                .core_wallet
                .accounts
                .standard_bip44_accounts
                .get_mut(&ChildIndex::ZERO)
                .unwrap()
                .utxos
                .insert(
                    coin,
                    key_wallet::Utxo::new(
                        coin,
                        funding.output[0].clone(),
                        ctx.receive_address.clone(),
                        100_000,
                        false,
                    ),
                );
        }
        project_event_into_batch(&manager, &durable, &block(marker), &mut batch).await;
        let merged = &batch[&wallet_id].core;
        assert_eq!(merged.records.len(), 1);
        assert_eq!(merged.records[0].net_amount, sibling.net_amount);
        let outputs = |record: &TransactionRecord| {
            record
                .output_details
                .iter()
                .map(|detail| {
                    (
                        detail.index,
                        detail.role,
                        detail.address.clone(),
                        detail.value,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(outputs(&merged.records[0]), outputs(&sibling));
        assert_eq!(merged.records[0].context, in_block(100_002));
        assert!(
            merged
                .account_records
                .iter()
                .any(|r| r.account_type == sibling.account_type && outputs(r) == outputs(&sibling)),
            "the callback still carries the owned sibling output"
        );
        assert_eq!(
            merged.utxo_credit_verdicts.get(&coin),
            (!credited).then_some(&UtxoCreditVerdict::ObservedSpent { height: 100_001 }),
            "only genuine current credit clears the buffered withholding verdict"
        );
    }
}

/// `TransactionDetected` judges the outputs of the records it READS,
/// under the guard it reads them with — never the event's own record,
/// which is a clone taken at emit time and can be stale by drain time.
/// Here the funding was still in the mempool when emitted; since then
/// it confirmed (its inputs now sit in the observed-spent map) and a
/// mempool child took the coin. Judged on the stale clone the coin
/// reads `Doomed` — a durable spent mark for a spend that may never
/// confirm. Judged on the manager's own confirmed record it reads
/// `Uncredited`, and the store learns the rest from the child's record.
#[tokio::test]
async fn transaction_detected_judges_the_records_it_reads_not_the_stale_event_clone() {
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;

    let mut ctx = TestWalletContext::new_random();
    let fund_tx = funding_of(ctx.receive_address.script_pubkey(), 6);
    let coin = OutPoint {
        txid: fund_tx.txid(),
        vout: 0,
    };
    let seen_in_mempool = ctx
        .check_transaction(&fund_tx, TransactionContext::Mempool)
        .await;
    let stale_clone = seen_in_mempool
        .new_records
        .first()
        .expect("mempool funding record")
        .clone();
    assert!(matches!(stale_clone.context, TransactionContext::Mempool));
    // The funding confirms: its inputs enter the observed-spent map.
    assert!(
        ctx.check_transaction(&fund_tx, in_block(100_000))
            .await
            .is_relevant
    );
    // A mempool child takes the coin.
    let child = spend_to(coin, foreign_script(), 19_000);
    assert!(
        ctx.check_transaction(&child, TransactionContext::Mempool)
            .await
            .is_relevant
    );
    assert!(!ctx
        .managed_wallet
        .first_bip44_managed_account()
        .expect("bip44 account")
        .utxos
        .contains_key(&coin));
    // The stale clone, judged against the wallet as it is now, WOULD
    // read `Doomed`: that is the wrong verdict the bridge must not emit.
    assert_eq!(
        utxo_credit_verdicts_from_wallet(&ctx.managed_wallet, &[&stale_clone]).get(&coin),
        Some(&UtxoCreditVerdict::Doomed)
    );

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
    let manager = Arc::new(RwLock::new(wm));

    let event = WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(stale_clone),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    };
    let cs = build_core_changeset(&manager, &event).await;
    assert_eq!(
        cs.utxo_credit_verdicts.get(&coin),
        Some(&UtxoCreditVerdict::Uncredited),
        "judged on the manager's confirmed record: taken, not doomed"
    );
    assert!(
        cs.records.iter().all(|r| r.context.block_info().is_some()),
        "the row is rebuilt from the manager's record, not the stale clone"
    );
}
