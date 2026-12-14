use super::*;
use dashcore::{Address, BlockHash, Network, PubkeyHash, TxOut};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, OutputRole, TransactionDirection,
};
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};

fn record(net_amount: i64, context: TransactionContext) -> TransactionRecord {
    let addresses = [5, 9].map(|tag| {
        Address::new(
            Network::Testnet,
            dashcore::address::Payload::PubkeyHash(PubkeyHash::from_byte_array([tag; 20])),
        )
    });
    let detail_index = usize::from(net_amount == 900);
    let address = addresses[detail_index].clone();
    let mut tx = crate::test_support::core_fixtures::spend_of(
        &[
            OutPoint::new(Txid::from_byte_array([5; 32]), 1),
            OutPoint::new(Txid::from_byte_array([9; 32]), 1),
        ],
        addresses
            .iter()
            .zip([500, 900])
            .map(|(address, value)| TxOut {
                value,
                script_pubkey: address.script_pubkey(),
            })
            .collect(),
    );
    tx.version = 2;
    tx.lock_time = 1;
    let mut record = TransactionRecord::new(
        tx,
        key_wallet::account::AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: key_wallet::account::StandardAccountType::BIP44Account,
        },
        context,
        key_wallet::transaction_checking::transaction_router::TransactionType::Standard,
        if net_amount == 500 {
            TransactionDirection::Incoming
        } else {
            TransactionDirection::Internal
        },
        vec![InputDetail {
            index: detail_index as u32,
            value: net_amount as u64 + 100,
            address: address.clone(),
        }],
        vec![OutputDetail {
            index: detail_index as u32,
            role: if net_amount == 500 {
                OutputRole::Received
            } else {
                OutputRole::Change
            },
            address: Some(address),
            value: net_amount as u64,
        }],
        net_amount,
    );
    record.fee = (net_amount == 900).then_some(200);
    record.label = format!("snapshot {net_amount}");
    record
}

fn in_block() -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(100, BlockHash::all_zeros(), 0))
}

/// A later record of equal or higher rank replaces an earlier one; a
/// stale mempool record never overwrites a confirmed one.
#[test]
fn should_coalesce_to_the_latest_record_of_the_highest_rank() {
    let mempool = || TransactionContext::Mempool;
    // (case, earlier context, later context, (kept net, kept confirmed))
    for (case, earlier, later, kept) in [
        (
            "stale mempool after confirmed",
            in_block(),
            mempool(),
            (500, true),
        ),
        ("equal rank", mempool(), mempool(), (900, false)),
        ("higher rank", mempool(), in_block(), (900, true)),
    ] {
        let earlier = record(500, earlier);
        let later = record(900, later);
        assert_eq!(earlier.transaction, later.transaction, "{case}: same body");
        assert_eq!(earlier.txid, earlier.transaction.txid());
        assert_eq!(later.txid, earlier.txid, "{case}: same computed identity");
        let expected = if kept.0 == 500 {
            earlier.clone()
        } else {
            later.clone()
        };
        let mut records = vec![earlier, later];
        coalesce_account_records(&mut records);
        assert_eq!(records.len(), 1, "{case}");
        let confirmed = matches!(records[0].context, TransactionContext::InBlock(_));
        assert_eq!((records[0].net_amount, confirmed), kept, "{case}");
        let actual = &records[0];
        assert_eq!(
            actual.transaction, expected.transaction,
            "{case}: entire body"
        );
        assert_eq!(actual.context, expected.context, "{case}");
        assert_eq!(
            (actual.fee, &actual.label, actual.direction),
            (expected.fee, &expected.label, expected.direction),
            "{case}: metadata"
        );
        let inputs = |r: &TransactionRecord| {
            r.input_details
                .iter()
                .map(|d| (d.index, d.value, d.address.clone()))
                .collect::<Vec<_>>()
        };
        let outputs = |r: &TransactionRecord| {
            r.output_details
                .iter()
                .map(|d| (d.index, d.role, d.value, d.address.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(inputs(actual), inputs(&expected), "{case}: input details");
        assert_eq!(
            outputs(actual),
            outputs(&expected),
            "{case}: output details"
        );
    }
}
