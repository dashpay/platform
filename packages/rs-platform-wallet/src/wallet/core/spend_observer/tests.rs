//! Cover the projection — which events count as observing a spend, and
//! which outpoints they yield. That decision IS the fence's release
//! condition, so it is pinned here rather than only exercised end to end.

use dashcore::{
    Address as DashAddress, BlockHash, Network, OutPoint, ScriptBuf, Transaction, TxIn, Txid,
    Witness,
};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::{
    InputDetail, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::transaction_router::TransactionType;
use key_wallet::transaction_checking::{BlockInfo, TransactionContext};
use key_wallet::WalletCoreBalance;

use super::*;

const WALLET_ID: WalletId = [3u8; 32];

fn outpoint(byte: u8) -> OutPoint {
    OutPoint {
        txid: Txid::from_slice(&[byte; 32]).expect("valid txid"),
        vout: 0,
    }
}

fn spending(outpoints: &[OutPoint]) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: outpoints
            .iter()
            .map(|previous_output| TxIn {
                previous_output: *previous_output,
                script_sig: ScriptBuf::new(),
                sequence: 0xffff_ffff,
                witness: Witness::new(),
            })
            .collect(),
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

/// A record whose `input_details` claim the given input indexes as ours —
/// the shape upstream builds for inputs that spent our outpoints.
fn record_claiming(tx: &Transaction, ours: &[u32]) -> TransactionRecord {
    TransactionRecord::new(
        tx.clone(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::InBlock(BlockInfo::new(
            1_000,
            BlockHash::from_slice(&[4u8; 32]).expect("valid block hash"),
            1_234_567_890,
        )),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        ours.iter()
            .map(|index| InputDetail {
                index: *index,
                value: 1_000,
                address: DashAddress::dummy(Network::Testnet, 1),
            })
            .collect(),
        Vec::new(),
        0,
    )
}

fn detected(record: TransactionRecord) -> WalletEvent {
    WalletEvent::TransactionDetected {
        wallet_id: WALLET_ID,
        record: Box::new(record),
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    }
}

fn block_processed(inserted: Vec<TransactionRecord>) -> WalletEvent {
    WalletEvent::BlockProcessed {
        wallet_id: WALLET_ID,
        height: 1_000,
        chain_lock: None,
        inserted,
        updated: Vec::new(),
        matured: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    }
}

/// A first sighting — the mempool relay of our own DAPI-broadcast send —
/// reports its spends. This is the event that ends the fence in the case
/// the whole redesign exists for.
#[test]
fn a_detected_transaction_reports_its_spends() {
    let (a, b) = (outpoint(1), outpoint(2));
    let tx = spending(&[a, b]);

    assert_eq!(
        observed_spends(&detected(record_claiming(&tx, &[0, 1]))),
        [a, b]
    );
}

/// Only inputs the record claims as OURS count. A transaction that also
/// spends someone else's coins must not retire a fence on an outpoint this
/// wallet does not own — same rule `CoreChangeSet::spent_utxos` follows,
/// because both walk `input_details`.
#[test]
fn only_our_inputs_are_reported() {
    let (ours, theirs) = (outpoint(3), outpoint(4));
    let tx = spending(&[ours, theirs]);

    assert_eq!(
        observed_spends(&detected(record_claiming(&tx, &[0]))),
        [ours],
        "an input the record does not claim is not a spend of ours"
    );
}

/// An `input_details` index that does not address a real input is skipped
/// rather than panicking.
#[test]
fn an_out_of_range_input_index_is_skipped() {
    let tx = spending(&[outpoint(5)]);

    assert!(observed_spends(&detected(record_claiming(&tx, &[7]))).is_empty());
}

/// A block's `inserted` records report their spends — the dispatch's own
/// transaction confirming without ever being seen in the mempool.
#[test]
fn block_processed_reports_inserted_record_spends() {
    let (a, b) = (outpoint(6), outpoint(7));
    let first = spending(&[a]);
    let second = spending(&[b]);

    let spends = observed_spends(&block_processed(vec![
        record_claiming(&first, &[0]),
        record_claiming(&second, &[0]),
    ]));

    assert_eq!(spends, [a, b]);
}

/// THE VARIANT THAT MUST NEVER TOUCH A FENCE.
///
/// `SyncHeightAdvanced` is the bare "the chain moved" watermark, and it is
/// precisely the signal a `last_processed_height + N` bound would let
/// retire a fence — indirectly, but with the same effect. It reports no
/// spend and must stay that way.
#[test]
fn chain_progress_alone_reports_no_spend() {
    let event = WalletEvent::SyncHeightAdvanced {
        wallet_id: WALLET_ID,
        height: 900_000,
    };

    assert!(observed_spends(&event).is_empty());
    assert!(
        observing_wallet(&event).is_none(),
        "a bare watermark advance must not even resolve a wallet to act on"
    );
}

/// A truncation hands coins back; the outpoints it names became unspent,
/// so reading them as spends would retire fences for coins that are free.
#[test]
fn should_report_no_spend_for_a_chain_truncation() {
    let event = WalletEvent::ChainTruncated {
        wallet_id: WALLET_ID,
        height: 900_000,
        txids: vec![Txid::from_byte_array([0x31; 32])],
        unconfirmed_txids: Vec::new(),
        restored_outpoints: vec![outpoint(1), outpoint(2)],
        balance: WalletCoreBalance::default(),
        account_balances: std::collections::BTreeMap::new(),
    };

    assert!(observed_spends(&event).is_empty());
    assert!(observing_wallet(&event).is_none());
}
