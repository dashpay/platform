use dashcore::hashes::Hash;
use dashcore::TxIn;

use super::*;

const FORK: u32 = 100;

fn txid(byte: u8) -> Txid {
    Txid::from_byte_array([byte; 32])
}

fn coin(byte: u8) -> OutPoint {
    OutPoint::new(txid(byte), 0)
}

fn spending(coins: &[OutPoint]) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: coins
            .iter()
            .map(|coin| TxIn {
                previous_output: *coin,
                ..Default::default()
            })
            .collect(),
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

const UNKNOWN: StoredLock = StoredLock {
    recorded: false,
    by_asset_lock: false,
};
const RECORDED: StoredLock = StoredLock {
    recorded: true,
    by_asset_lock: false,
};
const BY_ASSET_LOCK: StoredLock = StoredLock {
    recorded: false,
    by_asset_lock: true,
};

fn restoring(coins: &[OutPoint]) -> ChainTruncation {
    ChainTruncation {
        height: FORK,
        restored_outpoints: coins.to_vec(),
        ..Default::default()
    }
}

fn spender<'a>(
    byte: u8,
    block_height: Option<u32>,
    lock: StoredLock,
    transaction: SpenderTransaction<'a>,
) -> StoredSpender<'a> {
    StoredSpender {
        txid: txid(byte),
        block_height,
        lock,
        linked_coins: &[],
        transaction,
    }
}

#[test]
fn should_let_the_wallets_word_decide_before_the_locks_the_store_knows() {
    let truncation = ChainTruncation {
        height: FORK,
        txids: vec![txid(1), txid(9)],
        unconfirmed_txids: vec![txid(2)],
        ..Default::default()
    };
    let replaced = [
        (1, RECORDED),
        (2, UNKNOWN),
        (3, UNKNOWN),
        (4, RECORDED),
        (5, BY_ASSET_LOCK),
    ]
    .map(|(byte, lock)| ReplacedTransaction {
        txid: txid(byte),
        lock,
    });

    let plan = ChainForkPlanner::new(&truncation, replaced).finish();

    // 9 is named by the wallet and not stored.
    assert_eq!(plan.removed, BTreeSet::from([txid(1), txid(3), txid(9)]));
    assert_eq!(
        plan.unconfirmed,
        BTreeSet::from([txid(2), txid(4), txid(5)])
    );
}

#[test]
fn should_give_no_coin_back_that_a_removed_transaction_created() {
    let truncation = restoring(&[coin(1), coin(2)]);
    let replaced = ReplacedTransaction {
        txid: txid(1),
        lock: UNKNOWN,
    };

    let plan = ChainForkPlanner::new(&truncation, [replaced]).finish();

    assert_eq!(plan.unspent, BTreeSet::from([coin(2)]));
}

#[test]
fn should_keep_a_coin_spent_only_for_a_settled_spender() {
    for (case, height, lock, settled) in [
        ("in a block the fork keeps", Some(FORK), UNKNOWN, true),
        ("in a replaced block", Some(FORK + 1), UNKNOWN, false),
        ("locked in a replaced block", Some(FORK + 1), RECORDED, true),
        ("locked", None, RECORDED, true),
        ("funding a locked asset lock", None, BY_ASSET_LOCK, true),
        ("unconfirmed", None, UNKNOWN, false),
    ] {
        let transaction = spending(&[coin(1)]);
        let mut planner = ChainForkPlanner::new(&restoring(&[coin(1), coin(2)]), []);
        planner.add_spender(&spender(
            7,
            height,
            lock,
            SpenderTransaction::Decoded(&transaction),
        ));

        let expected = if settled {
            vec![coin(2)]
        } else {
            vec![coin(1), coin(2)]
        };
        assert_eq!(
            planner.finish().unspent,
            expected.into_iter().collect(),
            "{case}"
        );
    }
}

/// The store's row of a transaction above the fork still says that it is mined. What counts is
/// whether the transaction stays.
#[test]
fn should_judge_a_replaced_spender_by_what_becomes_of_it() {
    let transaction = spending(&[coin(1)]);
    for (kept, lock, spent) in [
        (vec![], UNKNOWN, false),
        (vec![txid(7)], UNKNOWN, true),
        (vec![], RECORDED, true),
    ] {
        let truncation = ChainTruncation {
            unconfirmed_txids: kept,
            ..restoring(&[coin(1)])
        };
        let replaced = ReplacedTransaction {
            txid: txid(7),
            lock,
        };
        let mut planner = ChainForkPlanner::new(&truncation, [replaced]);
        planner.add_spender(&spender(
            7,
            Some(FORK),
            UNKNOWN,
            SpenderTransaction::Decoded(&transaction),
        ));
        assert_eq!(planner.finish().unspent.is_empty(), spent, "{truncation:?}");
    }
}

#[test]
fn should_read_the_inputs_of_an_encoded_spender() {
    let bytes = serialize(&spending(&[coin(1), coin(3)]));
    let mut planner = ChainForkPlanner::new(&restoring(&[coin(1), coin(2), coin(3)]), []);
    planner.add_spender(&spender(
        7,
        Some(FORK),
        UNKNOWN,
        SpenderTransaction::Encoded(&bytes),
    ));
    assert_eq!(planner.finish().unspent, BTreeSet::from([coin(2)]));
}

/// A transaction can name an outpoint without spending it, as a masternode registration does its
/// collateral.
#[test]
fn should_not_take_an_outpoint_in_readable_bytes_for_an_input() {
    let mut transaction = spending(&[coin(3)]);
    transaction.output.push(dashcore::TxOut {
        value: 0,
        script_pubkey: dashcore::ScriptBuf::from_bytes(serialize(&coin(1))),
    });
    let bytes = serialize(&transaction);
    let mut planner = ChainForkPlanner::new(&restoring(&[coin(1)]), []);
    planner.add_spender(&spender(
        7,
        Some(FORK),
        UNKNOWN,
        SpenderTransaction::Encoded(&bytes),
    ));
    assert_eq!(planner.finish().unspent, BTreeSet::from([coin(1)]));
}

#[test]
fn should_hold_back_only_the_coins_that_damaged_bytes_name() {
    let mut bytes = serialize(&spending(&[coin(1)]));
    bytes.truncate(bytes.len() - 3);
    assert!(deserialize::<Transaction>(&bytes).is_err());
    let mut planner = ChainForkPlanner::new(&restoring(&[coin(1), coin(2)]), []);
    planner.add_spender(&spender(
        7,
        Some(FORK),
        UNKNOWN,
        SpenderTransaction::Encoded(&bytes),
    ));
    assert_eq!(planner.finish().unspent, BTreeSet::from([coin(2)]));
}

#[test]
fn should_believe_the_stores_link_when_the_spender_has_no_bytes() {
    let mut planner = ChainForkPlanner::new(&restoring(&[coin(1), coin(2)]), []);
    planner.add_spender(&StoredSpender {
        linked_coins: &[coin(1)],
        ..spender(7, Some(FORK), UNKNOWN, SpenderTransaction::Encoded(&[]))
    });
    assert_eq!(planner.finish().unspent, BTreeSet::from([coin(2)]));
}
