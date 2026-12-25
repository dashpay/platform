//! The fee the live projection hands hosts with each wallet-level record:
//! known when the wallet funded every input, unknown otherwise.

use super::*;
use crate::changeset::changeset::fold_same_txid_records;
use crate::test_support::core_fixtures::{
    block, foreign_address, outside, pay, records_of, spend_of, wallet_with_receive_address,
};
use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
use dashcore::transaction::special_transaction::TransactionPayload;
use dashcore::{Address, OutPoint, ScriptBuf, TxOut};
use key_wallet::account::{AccountType, StandardAccountType};
use key_wallet::bip32::ChildIndex;
use key_wallet::managed_account::transaction_record::InputDetail;
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::ManagedWalletInfo;
use key_wallet::Wallet;

const FUNDING: u64 = 100_000;
const PAID: u64 = 30_000;
const CHANGE: u64 = 69_000;
const FEE: u64 = FUNDING - PAID - CHANGE;

/// A testnet wallet holding one coin of [`FUNDING`] from outside on its
/// BIP44 receive address, confirmed at height 100, and a fresh change
/// address. Returns the receipt's folded record too.
async fn funded_wallet() -> (
    Wallet,
    ManagedWalletInfo,
    OutPoint,
    Address,
    TransactionRecord,
) {
    let (mut wallet, mut info, receive) = wallet_with_receive_address();
    let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
    let change = info
        .accounts
        .standard_bip44_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .next_change_address(Some(&xpub))
        .unwrap();
    let funding = spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]);
    let receipt = live_record(&mut info, &mut wallet, &funding, 100).await;
    (
        wallet,
        info,
        OutPoint::new(funding.txid(), 0),
        change,
        receipt,
    )
}

/// The one wallet-level record the live projection folds for `tx`.
async fn live_record(
    info: &mut ManagedWalletInfo,
    wallet: &mut Wallet,
    tx: &Transaction,
    height: u32,
) -> TransactionRecord {
    let mut records = records_of(info, wallet, tx, block(height)).await;
    fold_same_txid_records(&mut records);
    assert_eq!(records.len(), 1, "one wallet-level record per txid");
    records.remove(0)
}

#[tokio::test]
async fn should_give_a_payment_the_wallet_funded_its_fee() {
    let (mut wallet, mut info, coin, change, receipt) = funded_wallet().await;
    let payment = spend_of(
        &[coin],
        vec![pay(PAID, &foreign_address(9)), pay(CHANGE, &change)],
    );

    let sent = live_record(&mut info, &mut wallet, &payment, 101).await;

    assert_eq!(sent.direction, TransactionDirection::Outgoing);
    assert_eq!(sent.net_amount, CHANGE as i64 - FUNDING as i64);
    assert_eq!(sent.fee, Some(FEE));
    assert_eq!(receipt.direction, TransactionDirection::Incoming);
    assert_eq!(receipt.fee, None, "a receipt's inputs are someone else's");
}

/// The OP_RETURN burn of an asset lock is paid out, not fee: only what the
/// outputs leave over is.
#[tokio::test]
async fn should_give_an_asset_lock_the_wallet_funded_its_fee_without_the_burn() {
    let (mut wallet, mut info, coin, _, _) = funded_wallet().await;
    let credit = FUNDING - FEE;
    let mut lock = spend_of(
        &[coin],
        vec![TxOut {
            value: credit,
            script_pubkey: ScriptBuf::new_op_return(&[]),
        }],
    );
    lock.version = 3;
    lock.special_transaction_payload =
        Some(TransactionPayload::AssetLockPayloadType(AssetLockPayload {
            version: 1,
            credit_outputs: vec![pay(credit, &foreign_address(5))],
        }));

    let locked = live_record(&mut info, &mut wallet, &lock, 101).await;

    assert_eq!(locked.fee, Some(FEE));
}

#[tokio::test]
async fn should_leave_the_fee_unknown_when_an_input_is_not_the_wallets() {
    let (mut wallet, mut info, coin, change, _) = funded_wallet().await;
    let co_funded = spend_of(
        &[coin, outside(8)],
        vec![pay(PAID, &foreign_address(9)), pay(CHANGE, &change)],
    );

    let sent = live_record(&mut info, &mut wallet, &co_funded, 101).await;

    assert_eq!(sent.input_details.len(), 1, "the wallet funded one input");
    assert_eq!(sent.fee, None);
}

/// Each account's slice names only its own input, so neither knows the fee;
/// the folded wallet-level record funds both inputs and does.
#[tokio::test]
async fn should_give_a_payment_funded_from_two_accounts_its_fee_once_folded() {
    let (mut wallet, mut info, bip44_coin, change, _) = funded_wallet().await;
    let bip32_xpub = wallet.accounts.standard_bip32_accounts[&ChildIndex::ZERO].account_xpub;
    let bip32_receive = info
        .accounts
        .standard_bip32_accounts
        .get_mut(&ChildIndex::ZERO)
        .unwrap()
        .next_receive_address(Some(&bip32_xpub))
        .unwrap();
    let second = spend_of(&[outside(6)], vec![pay(FUNDING, &bip32_receive)]);
    live_record(&mut info, &mut wallet, &second, 100).await;
    let payment = spend_of(
        &[bip44_coin, OutPoint::new(second.txid(), 0)],
        vec![
            pay(FUNDING + PAID, &foreign_address(9)),
            pay(CHANGE, &change),
        ],
    );

    let mut slices = records_of(&mut info, &mut wallet, &payment, block(101)).await;
    assert_eq!(slices.len(), 2, "one slice per funding account");
    for slice in &slices {
        assert_eq!(wallet_fee(slice), None, "a slice holds one of two inputs");
    }
    fold_same_txid_records(&mut slices);

    assert_eq!(slices.len(), 1);
    assert_eq!(slices[0].fee, Some(FEE));
}

#[test]
fn should_leave_the_fee_unknown_when_outputs_exceed_the_funded_inputs() {
    let mut transaction = spend_of(&[outside(1)], vec![pay(FUNDING + 1, &foreign_address(9))]);
    assert_eq!(fee_of_wallet_funded(&transaction, &[FUNDING]), None);
    assert_eq!(fee_of_wallet_funded(&transaction, &[]), None);
    transaction.output[0].value = FUNDING;
    assert_eq!(fee_of_wallet_funded(&transaction, &[FUNDING]), Some(0));
}

/// A wallet-level record of a two-input payment of [`PAID`] whose
/// `input_details` name `funded` as `(input index, value)`.
fn two_input_payment(funded: &[(u32, u64)]) -> TransactionRecord {
    TransactionRecord::new(
        spend_of(
            &[outside(1), outside(2)],
            vec![pay(PAID, &foreign_address(9))],
        ),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        funded
            .iter()
            .map(|&(index, value)| InputDetail {
                index,
                value,
                address: foreign_address(1),
            })
            .collect(),
        Vec::new(),
        0,
    )
}

#[test]
fn should_leave_the_fee_unknown_when_a_repeated_input_detail_hides_a_missing_input() {
    assert_eq!(
        wallet_fee(&two_input_payment(&[(0, FUNDING), (1, FUNDING)])),
        Some(2 * FUNDING - PAID)
    );
    assert_eq!(
        wallet_fee(&two_input_payment(&[(0, FUNDING), (0, FUNDING)])),
        None,
        "input 1 is not the wallet's"
    );
    // The accounting a host stores agrees: the repeated detail is counted
    // once in the net amount, and the fee stays unknown.
    let accounting = record_accounting(&two_input_payment(&[(0, FUNDING), (0, FUNDING)]))
        .expect("input details are accounting evidence");
    assert_eq!(accounting.net_amount, -(FUNDING as i64));
    assert_eq!(accounting.fee, None);
    // A detail naming no input of the transaction counts for nothing.
    let accounting = record_accounting(&two_input_payment(&[(0, FUNDING), (7, FUNDING)]))
        .expect("input details are accounting evidence");
    assert_eq!(accounting.net_amount, -(FUNDING as i64));
    assert_eq!(accounting.fee, None);
}

#[test]
fn should_leave_the_fee_unknown_when_the_funded_inputs_overflow() {
    assert_eq!(
        wallet_fee(&two_input_payment(&[(0, u64::MAX), (1, 1)])),
        None
    );
}
