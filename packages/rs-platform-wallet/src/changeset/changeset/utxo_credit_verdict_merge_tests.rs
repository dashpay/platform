use super::*;
use key_wallet::bip32::ChildIndex;

fn outpoint(byte: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([byte; 32]),
        vout: 0,
    }
}

/// Verdicts fold by union, newest-wins per outpoint, and a changeset
/// carrying only verdicts is not empty — it must still reach the
/// persister.
#[test]
fn merge_unions_credit_verdicts_newest_wins() {
    let mut older = CoreChangeSet::default();
    older
        .utxo_credit_verdicts
        .insert(outpoint(1), UtxoCreditVerdict::Uncredited);
    older
        .utxo_credit_verdicts
        .insert(outpoint(2), UtxoCreditVerdict::ObservedSpent { height: 10 });
    let mut newer = CoreChangeSet::default();
    newer
        .utxo_credit_verdicts
        .insert(outpoint(1), UtxoCreditVerdict::ObservedSpent { height: 11 });
    newer
        .utxo_credit_verdicts
        .insert(outpoint(3), UtxoCreditVerdict::Doomed);
    assert!(!Merge::is_empty(&newer));

    older.merge(newer);
    assert_eq!(older.utxo_credit_verdicts.len(), 3);
    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint(1)),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 11 })
    );
    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint(2)),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 10 })
    );
    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint(3)),
        Some(&UtxoCreditVerdict::Doomed)
    );
}

fn outpoint_at(byte: u8, vout: u32) -> OutPoint {
    OutPoint {
        txid: Txid::from_byte_array([byte; 32]),
        vout,
    }
}

/// One account slice of transaction `txid_byte`, classifying the given
/// outputs `(vout, role)` — the shape `utxo_credit_verdicts_from_wallet`
/// walks. `account_type` is the slice's owner.
fn slice_for(
    txid_byte: u8,
    account_type: key_wallet::account::AccountType,
    outputs: &[(
        u32,
        key_wallet::managed_account::transaction_record::OutputRole,
    )],
) -> TransactionRecord {
    use key_wallet::managed_account::transaction_record::OutputDetail;
    let tx = Transaction {
        version: 2,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: None,
    };
    let mut record = TransactionRecord::new(
        tx,
        account_type,
        key_wallet::transaction_checking::TransactionContext::Mempool,
        key_wallet::transaction_checking::transaction_router::TransactionType::Standard,
        key_wallet::managed_account::transaction_record::TransactionDirection::Incoming,
        Vec::new(),
        outputs
            .iter()
            .map(|(index, role)| OutputDetail {
                index: *index,
                role: *role,
                address: None,
                value: 1,
            })
            .collect(),
        0,
    );
    record.txid = Txid::from_byte_array([txid_byte; 32]);
    record
}

fn bip44() -> key_wallet::account::AccountType {
    key_wallet::account::AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: key_wallet::account::StandardAccountType::BIP44Account,
    }
}

/// A BIP44 slice whose output 0 is `Received`.
fn record_for(txid_byte: u8) -> TransactionRecord {
    use key_wallet::managed_account::transaction_record::OutputRole;
    slice_for(txid_byte, bip44(), &[(0, OutputRole::Received)])
}

/// Two events folded into one round are projected against two wallet
/// snapshots. A coin uncredited under the older one and credited under
/// the newer one is absent from the newer map, because only uncredited
/// outputs carry a verdict — so the newer changeset must erase the
/// older verdict for every record it re-projects, or the persister
/// writes a live coin spent at creation and the restore never brings it
/// back. Verdicts for records the newer changeset does not carry stay.
#[test]
fn merge_drops_older_verdicts_of_records_the_newer_changeset_reprojects() {
    let mut older = CoreChangeSet::default();
    older.records.push(record_for(1));
    older.records.push(record_for(2));
    older
        .utxo_credit_verdicts
        .insert(outpoint(1), UtxoCreditVerdict::ObservedSpent { height: 10 });
    older
        .utxo_credit_verdicts
        .insert(outpoint(2), UtxoCreditVerdict::ObservedSpent { height: 10 });

    // The newer projection of record 1 carries no verdict for its
    // output: the coin is credited now. Record 2 is not re-projected.
    let mut newer = CoreChangeSet::default();
    newer.records.push(record_for(1));
    older.merge(newer);

    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint(1)),
        None,
        "a re-projected record with no verdict means credited: the stale verdict must go"
    );
    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint(2)),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 10 }),
        "a record the newer changeset does not carry keeps its verdict"
    );
}

/// Verdicts are produced per account slice, so the guard is keyed on
/// the outputs the newer slices actually walked. One transaction pays a
/// CoinJoin account (output 1) and BIP44 change (output 0); the newer
/// changeset re-projects only the BIP44 slice. It re-judged output 0
/// and found it credited — that verdict goes — but it never walked
/// output 1 and cannot restate its verdict, so that one stays. An
/// output the slice lists as `Sent` (a counterparty's) re-judges
/// nothing either.
#[test]
fn merge_keeps_an_older_verdict_for_a_sibling_slice_the_newer_changeset_did_not_walk() {
    use key_wallet::managed_account::transaction_record::OutputRole;
    let coinjoin = key_wallet::account::AccountType::CoinJoin {
        index: ChildIndex::ZERO,
    };
    let mut older = CoreChangeSet::default();
    older
        .account_records
        .push(slice_for(1, bip44(), &[(0, OutputRole::Change)]));
    older
        .account_records
        .push(slice_for(1, coinjoin, &[(1, OutputRole::Received)]));
    older.utxo_credit_verdicts.insert(
        outpoint_at(1, 0),
        UtxoCreditVerdict::ObservedSpent { height: 10 },
    );
    older.utxo_credit_verdicts.insert(
        outpoint_at(1, 1),
        UtxoCreditVerdict::ObservedSpent { height: 10 },
    );
    older
        .utxo_credit_verdicts
        .insert(outpoint_at(1, 2), UtxoCreditVerdict::Uncredited);

    let mut newer = CoreChangeSet::default();
    newer.account_records.push(slice_for(
        1,
        bip44(),
        &[(0, OutputRole::Change), (2, OutputRole::Sent)],
    ));
    newer.records = newer.account_records.clone();
    older.merge(newer);

    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint_at(1, 0)),
        None,
        "the BIP44 slice re-judged its change output and found it credited"
    );
    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint_at(1, 1)),
        Some(&UtxoCreditVerdict::ObservedSpent { height: 10 }),
        "the CoinJoin slice was not re-projected: its verdict stands"
    );
    assert_eq!(
        older.utxo_credit_verdicts.get(&outpoint_at(1, 2)),
        Some(&UtxoCreditVerdict::Uncredited),
        "a `Sent` output is the counterparty's; listing it re-judges nothing"
    );
}

/// A newer changeset that credits an outpoint outright (`new_utxos`)
/// beats an older verdict for it even when it carries no record.
#[test]
fn merge_drops_older_verdict_for_an_outpoint_the_newer_changeset_credits() {
    let mut older = CoreChangeSet::default();
    older
        .utxo_credit_verdicts
        .insert(outpoint(1), UtxoCreditVerdict::Doomed);
    let mut newer = CoreChangeSet::default();
    let script = dashcore::ScriptBuf::new_p2pkh(&dashcore::PubkeyHash::from_byte_array([7u8; 20]));
    let address = dashcore::Address::from_script(&script, dashcore::Network::Testnet).unwrap();
    newer.new_utxos.push(key_wallet::Utxo::new(
        outpoint(1),
        dashcore::TxOut {
            value: 1,
            script_pubkey: script,
        },
        address,
        100,
        false,
    ));
    older.merge(newer);
    assert!(older.utxo_credit_verdicts.is_empty());
}
