//! Regression coverage for the persist-time projection of records
//! belonging to a contact's watch-only `DashpayExternalAccount`
//! (dashpay/rust-dashcore#926's policy at the persistence seam —
//! see [`is_contact_watch_only`]).
//!
//! Upstream emits one record per matched account, so these tests
//! build the record pair a real payment-to-a-contact produces and
//! assert on what [`build_core_changeset`] hands the persister:
//! the funding account's outgoing/negative row, and no wallet TXO
//! for the coin that landed on the contact's chain.

use super::*;
use dashcore::bls_sig_utils::BLSSignature;
use dashcore::ephemerealdata::chain_lock::ChainLock;
use dashcore::{Address as DashAddress, BlockHash, Txid};
use dashcore::{OutPoint, ScriptBuf, Transaction, TxIn, TxOut, Witness};
use key_wallet::account::{Account, AccountType, StandardAccountType};
use key_wallet::managed_account::transaction_record::{
    InputDetail, OutputDetail, TransactionDirection,
};
use key_wallet::managed_account::ManagedCoreFundsAccount;
use key_wallet::test_utils::TestWalletContext;
use key_wallet::transaction_checking::transaction_router::TransactionType;
use key_wallet::transaction_checking::BlockInfo;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::{Network, Wallet, WalletCoreBalance};
use key_wallet_manager::WalletManager;

const WALLET_ID: WalletId = [9u8; 32];

/// Duffs, matching the testnet capture that surfaced this bug:
/// 1.0 DASH funded, 0.69998912 paid to the contact, 0.3 back as
/// change, 1088 duffs of fee. The wallet's true net is therefore
/// `-70_000_000`; the store held `+69_998_912`.
const FUNDING: u64 = 100_000_000;
const PAID_TO_CONTACT: u64 = 69_998_912;
const CHANGE: u64 = 30_000_000;

fn our_change_address() -> DashAddress {
    DashAddress::dummy(Network::Testnet, 1)
}

fn our_receive_address() -> DashAddress {
    DashAddress::dummy(Network::Testnet, 2)
}

/// An address on the contact's watch-only chain — derived from the
/// *contact's* xpub in production, so we can see it but never sign.
fn contact_address() -> DashAddress {
    DashAddress::dummy(Network::Testnet, 3)
}

fn bip44_account_0() -> AccountType {
    AccountType::Standard {
        index: 0,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

fn bip32_account_0() -> AccountType {
    AccountType::Standard {
        index: 0,
        standard_account_type: StandardAccountType::BIP32Account,
    }
}

fn contact_external_account() -> AccountType {
    AccountType::DashpayExternalAccount {
        index: 0,
        user_identity_id: [1u8; 32],
        friend_identity_id: [2u8; 32],
    }
}

fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[4u8; 32]).unwrap(),
        1_234_567_890,
    ))
}

fn in_chain_locked_block(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[4u8; 32]).unwrap(),
        1_234_567_890,
    ))
}

fn funding_outpoint() -> OutPoint {
    OutPoint {
        txid: Txid::from_slice(&[5u8; 32]).unwrap(),
        vout: 0,
    }
}

/// One input (our funding coin) and the given outputs, in order.
fn tx_with(outputs: &[(&DashAddress, u64)]) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: funding_outpoint(),
            script_sig: ScriptBuf::new(),
            sequence: 0xffffffff,
            witness: Witness::new(),
        }],
        output: outputs
            .iter()
            .map(|(addr, value)| TxOut {
                value: *value,
                script_pubkey: addr.script_pubkey(),
            })
            .collect(),
        special_transaction_payload: None,
    }
}

/// The input detail upstream builds when the spent outpoint was one
/// of the account's own UTXOs.
fn our_input() -> InputDetail {
    InputDetail {
        index: 0,
        value: FUNDING,
        address: our_change_address(),
    }
}

fn output(index: u32, role: OutputRole, address: &DashAddress, value: u64) -> OutputDetail {
    OutputDetail {
        index,
        role,
        address: Some(address.clone()),
        value,
    }
}

#[allow(clippy::too_many_arguments)]
fn record(
    tx: &Transaction,
    account_type: AccountType,
    direction: TransactionDirection,
    input_details: Vec<InputDetail>,
    output_details: Vec<OutputDetail>,
    net_amount: i64,
) -> TransactionRecord {
    record_with(
        tx,
        account_type,
        in_block(1_000),
        TransactionType::Standard,
        direction,
        input_details,
        output_details,
        net_amount,
    )
}

/// [`record`] with caller-chosen context and transaction type, for
/// the lifecycle-coalescing and direction-preservation tests.
#[allow(clippy::too_many_arguments)]
fn record_with(
    tx: &Transaction,
    account_type: AccountType,
    context: TransactionContext,
    transaction_type: TransactionType,
    direction: TransactionDirection,
    input_details: Vec<InputDetail>,
    output_details: Vec<OutputDetail>,
    net_amount: i64,
) -> TransactionRecord {
    TransactionRecord::new(
        tx.clone(),
        account_type,
        context,
        transaction_type,
        direction,
        input_details,
        output_details,
        net_amount,
    )
}

/// The record pair a payment to a contact really produces: the
/// funding account sees `Outgoing` with a negative net, and the
/// contact's watch-only chain independently sees `Incoming` with a
/// positive net for the very same txid.
///
/// Output 0 pays the contact, output 1 is our change.
fn contact_payment_records() -> (Transaction, TransactionRecord, TransactionRecord) {
    let tx = tx_with(&[
        (&contact_address(), PAID_TO_CONTACT),
        (&our_change_address(), CHANGE),
    ]);
    let funding = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Outgoing,
        vec![our_input()],
        vec![
            // Not ours as far as the funding account is concerned.
            output(0, OutputRole::Sent, &contact_address(), PAID_TO_CONTACT),
            output(1, OutputRole::Change, &our_change_address(), CHANGE),
        ],
        CHANGE as i64 - FUNDING as i64,
    );
    let watch_only = record(
        &tx,
        contact_external_account(),
        TransactionDirection::Incoming,
        // No inputs: this account owns none of the coins spent.
        Vec::new(),
        vec![output(
            0,
            OutputRole::Received,
            &contact_address(),
            PAID_TO_CONTACT,
        )],
        PAID_TO_CONTACT as i64,
    );
    (tx, funding, watch_only)
}

fn test_manager() -> Arc<RwLock<WalletManager<PlatformWalletInfo>>> {
    Arc::new(RwLock::new(WalletManager::<PlatformWalletInfo>::new(
        dashcore::Network::Testnet,
    )))
}

fn block_processed(inserted: Vec<TransactionRecord>) -> WalletEvent {
    WalletEvent::BlockProcessed {
        wallet_id: WALLET_ID,
        height: 1_000,
        chain_lock: None,
        inserted,
        updated: vec![],
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
    }
}

fn transaction_detected(record: TransactionRecord) -> WalletEvent {
    WalletEvent::TransactionDetected {
        wallet_id: WALLET_ID,
        record: Box::new(record),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
    }
}

#[tokio::test]
async fn multi_account_spend_folds_to_one_wallet_level_record() {
    // Destination the sweep pays; both spending accounts see it as
    // `Sent` (upstream marks every non-own output `Sent` whenever
    // the account owns an input).
    let dest = DashAddress::dummy(Network::Testnet, 7);
    let tx = tx_with(&[(&dest, 261_493_912), (&our_change_address(), 500_000)]);
    let bip44_slice = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Outgoing,
        vec![InputDetail {
            index: 0,
            value: 200_000_000,
            address: our_change_address(),
        }],
        vec![
            output(0, OutputRole::Sent, &dest, 261_493_912),
            // The sibling account's change is not this account's
            // address either — account-locally it reads `Sent`.
            output(1, OutputRole::Sent, &our_change_address(), 500_000),
        ],
        -200_000_000,
    );
    let receival_slice = record(
        &tx,
        AccountType::DashpayReceivingFunds {
            index: 0,
            user_identity_id: [1u8; 32],
            friend_identity_id: [2u8; 32],
        },
        TransactionDirection::Outgoing,
        vec![InputDetail {
            index: 1,
            value: 62_000_000,
            address: our_change_address(),
        }],
        vec![
            output(0, OutputRole::Sent, &dest, 261_493_912),
            output(1, OutputRole::Change, &our_change_address(), 500_000),
        ],
        -61_500_000,
    );
    let cs = build_core_changeset(
        &test_manager(),
        &block_processed(vec![bip44_slice, receival_slice]),
    )
    .await;

    assert_eq!(cs.records.len(), 1);
    let persisted = &cs.records[0];
    assert_eq!(persisted.net_amount, -261_500_000);
    assert_eq!(persisted.direction, TransactionDirection::Outgoing);
    assert_eq!(persisted.input_details.len(), 2);
    assert_eq!(persisted.output_details.len(), 2);
    assert_eq!(cs.account_records.len(), 2);
}

#[tokio::test]
async fn distinct_txids_stay_separate_records() {
    let tx_a = tx_with(&[(&our_change_address(), 1_000)]);
    let rec_a = record(
        &tx_a,
        bip44_account_0(),
        TransactionDirection::Outgoing,
        vec![InputDetail {
            index: 0,
            value: 1_000,
            address: our_change_address(),
        }],
        Vec::new(),
        -1_000,
    );
    let mut tx_b = tx_with(&[(&our_change_address(), 2_000)]);
    tx_b.lock_time = 999; // distinct txid
    let rec_b = record(
        &tx_b,
        bip44_account_0(),
        TransactionDirection::Outgoing,
        vec![InputDetail {
            index: 0,
            value: 2_000,
            address: our_change_address(),
        }],
        Vec::new(),
        -2_000,
    );
    let cs = build_core_changeset(&test_manager(), &block_processed(vec![rec_a, rec_b])).await;
    assert_eq!(cs.records.len(), 2);
}

#[tokio::test]
async fn contact_directed_payment_persists_as_outgoing_and_negative() {
    let (tx, funding, watch_only) = contact_payment_records();
    // Upstream ordering: standard account first, DashPay last.
    let cs =
        build_core_changeset(&test_manager(), &block_processed(vec![funding, watch_only])).await;

    assert_eq!(cs.records.len(), 1);
    let persisted = &cs.records[0];
    assert_eq!(persisted.txid, tx.txid());
    assert_eq!(persisted.direction, TransactionDirection::Outgoing);
    assert_eq!(persisted.net_amount, CHANGE as i64 - FUNDING as i64);
    assert!(
        persisted.net_amount < 0,
        "net_amount must be negative, was {}",
        persisted.net_amount
    );

    // The coin that landed on the contact's chain is not ours, so it
    // must never enter the wallet's TXO set — this is the phantom
    // `isSpent = 0` row that only the contact's own spend could ever
    // have cleared.
    let utxo_outpoints: Vec<u32> = cs.new_utxos.iter().map(|u| u.outpoint.vout).collect();
    assert_eq!(utxo_outpoints, vec![1]);
    assert_eq!(cs.new_utxos[0].txout.value, CHANGE);
}

#[tokio::test]
async fn contact_watch_only_detection_persists_no_transaction_row() {
    let (_, _, watch_only) = contact_payment_records();
    let cs = build_core_changeset(&test_manager(), &transaction_detected(watch_only)).await;

    assert!(cs.records.is_empty());
    assert!(cs.new_utxos.is_empty());
}

#[tokio::test]
async fn funding_account_detection_of_the_same_payment_still_persists() {
    let (tx, funding, _) = contact_payment_records();
    let cs = build_core_changeset(&test_manager(), &transaction_detected(funding)).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].txid, tx.txid());
    assert_eq!(cs.records[0].direction, TransactionDirection::Outgoing);
    assert!(cs.records[0].net_amount < 0);
}

#[tokio::test]
async fn genuine_receive_still_persists_incoming_and_positive() {
    let tx = tx_with(&[(&our_receive_address(), PAID_TO_CONTACT)]);
    let received = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Incoming,
        // Someone else's coins funded it.
        Vec::new(),
        vec![output(
            0,
            OutputRole::Received,
            &our_receive_address(),
            PAID_TO_CONTACT,
        )],
        PAID_TO_CONTACT as i64,
    );
    let cs = build_core_changeset(&test_manager(), &block_processed(vec![received])).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].direction, TransactionDirection::Incoming);
    assert_eq!(cs.records[0].net_amount, PAID_TO_CONTACT as i64);
    assert!(cs.records[0].net_amount > 0);
    assert_eq!(cs.new_utxos.len(), 1);
    assert_eq!(cs.new_utxos[0].txout.value, PAID_TO_CONTACT);
}

/// This is the boundary #926 drew and this change must not blur.
#[tokio::test]
async fn dashpay_receival_account_receive_is_unaffected() {
    let tx = tx_with(&[(&our_receive_address(), PAID_TO_CONTACT)]);
    let received = record(
        &tx,
        AccountType::DashpayReceivingFunds {
            index: 0,
            user_identity_id: [1u8; 32],
            friend_identity_id: [2u8; 32],
        },
        TransactionDirection::Incoming,
        Vec::new(),
        vec![output(
            0,
            OutputRole::Received,
            &our_receive_address(),
            PAID_TO_CONTACT,
        )],
        PAID_TO_CONTACT as i64,
    );
    let cs = build_core_changeset(&test_manager(), &block_processed(vec![received])).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].direction, TransactionDirection::Incoming);
    assert_eq!(cs.records[0].net_amount, PAID_TO_CONTACT as i64);
    assert_eq!(cs.new_utxos.len(), 1);
}

#[tokio::test]
async fn internal_transfer_is_unaffected() {
    let tx = tx_with(&[
        (&our_receive_address(), PAID_TO_CONTACT),
        (&our_change_address(), CHANGE),
    ]);
    let internal = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Internal,
        vec![our_input()],
        vec![
            output(
                0,
                OutputRole::Received,
                &our_receive_address(),
                PAID_TO_CONTACT,
            ),
            output(1, OutputRole::Change, &our_change_address(), CHANGE),
        ],
        (PAID_TO_CONTACT + CHANGE) as i64 - FUNDING as i64,
    );
    let cs = build_core_changeset(&test_manager(), &block_processed(vec![internal])).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].direction, TransactionDirection::Internal);
    assert_eq!(
        cs.records[0].net_amount,
        (PAID_TO_CONTACT + CHANGE) as i64 - FUNDING as i64
    );
    assert_eq!(cs.new_utxos.len(), 2);
    assert_eq!(cs.spent_utxos.len(), 1);
}

#[tokio::test]
async fn confirmation_re_emit_does_not_reintroduce_the_watch_only_row() {
    let (_, funding, watch_only) = contact_payment_records();
    let event = WalletEvent::BlockProcessed {
        wallet_id: WALLET_ID,
        height: 1_001,
        chain_lock: None,
        inserted: vec![],
        updated: vec![funding, watch_only],
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
    };
    let cs = build_core_changeset(&test_manager(), &event).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].direction, TransactionDirection::Outgoing);
}

#[tokio::test]
async fn fold_prefers_owned_output_role_on_index_collision() {
    const CHANGE_BACK: u64 = FUNDING - PAID_TO_CONTACT - 227;
    let tx = tx_with(&[
        (&contact_address(), PAID_TO_CONTACT),
        (&our_change_address(), CHANGE_BACK),
    ]);
    // Funding account's slice: knows the input; sees BOTH outputs as
    // counterparty payments.
    let funding_slice = record(
        &tx,
        AccountType::CoinJoin { index: 0 },
        TransactionDirection::Outgoing,
        vec![our_input()],
        vec![
            output(0, OutputRole::Sent, &contact_address(), PAID_TO_CONTACT),
            output(1, OutputRole::Sent, &our_change_address(), CHANGE_BACK),
        ],
        -(FUNDING as i64),
    );
    // Change account's slice: no inputs of its own; owns output 1.
    let change_slice = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Incoming,
        vec![],
        vec![output(
            1,
            OutputRole::Change,
            &our_change_address(),
            CHANGE_BACK,
        )],
        CHANGE_BACK as i64,
    );

    let event = WalletEvent::BlockProcessed {
        wallet_id: WALLET_ID,
        height: 1_001,
        chain_lock: None,
        inserted: vec![funding_slice, change_slice],
        updated: vec![],
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
    };
    let cs = build_core_changeset(&test_manager(), &event).await;

    assert_eq!(cs.records.len(), 1);
    let folded = &cs.records[0];
    assert_eq!(folded.net_amount, CHANGE_BACK as i64 - FUNDING as i64);
    let change_detail = folded.output_details.iter().find(|o| o.index == 1).unwrap();
    assert_eq!(change_detail.role, OutputRole::Change);
}

#[tokio::test]
async fn detection_then_confirmation_coalesces_to_the_confirmed_snapshot() {
    let tx = tx_with(&[(&contact_address(), PAID_TO_CONTACT)]);
    let mempool_slice = record_with(
        &tx,
        bip44_account_0(),
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        vec![our_input()],
        vec![output(
            0,
            OutputRole::Sent,
            &contact_address(),
            PAID_TO_CONTACT,
        )],
        -(FUNDING as i64),
    );
    let mut confirmed_slice = mempool_slice.clone();
    confirmed_slice.context = in_block(1_001);

    let manager = test_manager();
    let mut merged = build_core_changeset(&manager, &transaction_detected(mempool_slice)).await;
    let confirmation = WalletEvent::BlockProcessed {
        wallet_id: WALLET_ID,
        height: 1_001,
        chain_lock: None,
        inserted: vec![],
        updated: vec![confirmed_slice],
        matured: vec![],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
    };
    merged.merge(build_core_changeset(&manager, &confirmation).await);

    assert_eq!(merged.records.len(), 1);
    let row = &merged.records[0];
    assert_eq!(row.net_amount, -(FUNDING as i64));
    std::assert_matches!(
        row.context,
        TransactionContext::InBlock(_),
        "the newest (confirmed) snapshot must win, got {:?}",
        row.context
    );
}

#[tokio::test]
async fn cross_account_transfer_folds_to_internal_direction() {
    const MOVED: u64 = FUNDING - 1_000; // everything minus fee
    let tx = tx_with(&[(&our_receive_address(), MOVED)]);
    let funding_slice = record(
        &tx,
        AccountType::CoinJoin { index: 0 },
        TransactionDirection::Outgoing,
        vec![our_input()],
        // The sibling account's address is not this account's —
        // account-locally the output reads `Sent`.
        vec![output(0, OutputRole::Sent, &our_receive_address(), MOVED)],
        -(FUNDING as i64),
    );
    let receiving_slice = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Incoming,
        vec![],
        vec![output(
            0,
            OutputRole::Received,
            &our_receive_address(),
            MOVED,
        )],
        MOVED as i64,
    );
    let cs = build_core_changeset(
        &test_manager(),
        &block_processed(vec![funding_slice, receiving_slice]),
    )
    .await;

    assert_eq!(cs.records.len(), 1);
    let row = &cs.records[0];
    assert_eq!(row.net_amount, -1_000);
    assert_eq!(row.direction, TransactionDirection::Internal);
}

#[tokio::test]
async fn coinjoin_fold_keeps_coinjoin_direction() {
    let tx = tx_with(&[(&our_receive_address(), FUNDING - 500)]);
    let slice_a = record_with(
        &tx,
        AccountType::CoinJoin { index: 0 },
        in_block(1_000),
        TransactionType::CoinJoin,
        TransactionDirection::CoinJoin,
        vec![our_input()],
        vec![output(
            0,
            OutputRole::Received,
            &our_receive_address(),
            FUNDING - 500,
        )],
        -500,
    );
    let slice_b = record_with(
        &tx,
        bip44_account_0(),
        in_block(1_000),
        TransactionType::CoinJoin,
        TransactionDirection::CoinJoin,
        vec![],
        vec![],
        0,
    );
    let cs = build_core_changeset(&test_manager(), &block_processed(vec![slice_a, slice_b])).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].direction, TransactionDirection::CoinJoin);
}

#[tokio::test]
async fn fold_lands_at_the_groups_first_position() {
    let tx = tx_with(&[(&our_change_address(), CHANGE)]);
    let no_input_slice = record(
        &tx,
        bip44_account_0(),
        TransactionDirection::Incoming,
        vec![],
        vec![output(0, OutputRole::Change, &our_change_address(), CHANGE)],
        CHANGE as i64,
    );
    let mut unrelated_tx = tx_with(&[(&our_receive_address(), 1_000)]);
    unrelated_tx.lock_time = 77; // distinct txid
    let unrelated = record(
        &unrelated_tx,
        bip44_account_0(),
        TransactionDirection::Incoming,
        vec![],
        vec![output(
            0,
            OutputRole::Received,
            &our_receive_address(),
            1_000,
        )],
        1_000,
    );
    let funding_slice = record(
        &tx,
        AccountType::CoinJoin { index: 0 },
        TransactionDirection::Outgoing,
        vec![our_input()],
        vec![output(0, OutputRole::Sent, &our_change_address(), CHANGE)],
        -(FUNDING as i64),
    );

    let mut records = vec![no_input_slice, unrelated, funding_slice];
    fold_same_txid_records(&mut records);

    assert_eq!(records.len(), 2);
    assert_eq!(records[0].txid, tx.txid());
    assert_eq!(records[0].account_type, AccountType::CoinJoin { index: 0 });
    assert_eq!(records[1].txid, unrelated_tx.txid());
}

/// A wallet funded on two standard accounts and one mempool transaction
/// spending both accounts' coins, so the wallet holds one slice of it per
/// account. Mirrors `test_support::funded_wallet_manager_dual_standard`;
/// separate because the spend must be checked before the managed wallet
/// moves into a manager.
async fn dual_account_mempool_spend() -> (TestWalletContext, Transaction) {
    dual_account_mempool_spend_with_change(0).await
}

/// [`dual_account_mempool_spend`] with `change` duffs back to the BIP44
/// account when not zero. That account then matches the transaction by
/// its output too, which the spend-only BIP32 account does not.
async fn dual_account_mempool_spend_with_change(change: u64) -> (TestWalletContext, Transaction) {
    let mut ctx = TestWalletContext::new_random();
    let bip44_address = ctx.receive_address.clone();
    let bip32_address = {
        let xpub = ctx
            .wallet
            .accounts
            .standard_bip32_accounts
            .get(&0)
            .unwrap()
            .account_xpub;
        ctx.managed_wallet
            .first_bip32_managed_account_mut()
            .unwrap()
            .next_receive_address(Some(&xpub), true)
            .unwrap()
    };
    let bip44_funding = Transaction::dummy(&bip44_address, 0..1, &[100_000_000]);
    let bip32_funding = Transaction::dummy(&bip32_address, 1..2, &[50_000_000]);
    for funding in [&bip44_funding, &bip32_funding] {
        let result = ctx
            .check_transaction(
                funding,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    1,
                    BlockHash::from_slice(&[4u8; 32]).unwrap(),
                    1_700_000_000,
                )),
            )
            .await;
        assert!(result.is_relevant);
    }

    // One transaction spending BOTH accounts' coins — the manager
    // records one slice per account for it.
    let spend = Transaction {
        version: 2,
        lock_time: 0,
        input: [&bip44_funding, &bip32_funding]
            .iter()
            .map(|funding| TxIn {
                previous_output: OutPoint {
                    txid: funding.txid(),
                    vout: 0,
                },
                script_sig: ScriptBuf::new(),
                sequence: 0xffffffff,
                witness: Witness::new(),
            })
            .collect(),
        output: [
            (
                149_999_000 - change,
                DashAddress::dummy(Network::Testnet, 7),
            ),
            (change, bip44_address),
        ]
        .into_iter()
        .filter(|(value, _)| *value > 0)
        .map(|(value, address)| TxOut {
            value,
            script_pubkey: address.script_pubkey(),
        })
        .collect(),
        special_transaction_payload: None,
    };
    let result = ctx
        .check_transaction(&spend, TransactionContext::Mempool)
        .await;
    assert!(result.is_relevant);
    (ctx, spend)
}

/// A wallet whose BIP44 account holds one chain-locked coin of
/// [`FUNDING`], and the transaction that paid it.
async fn single_coin_wallet() -> (TestWalletContext, Transaction) {
    let mut ctx = TestWalletContext::new_random();
    let funding = Transaction::dummy(&ctx.receive_address.clone(), 0..1, &[FUNDING]);
    let funded = ctx
        .check_transaction(
            &funding,
            TransactionContext::InChainLockedBlock(BlockInfo::new(
                1,
                BlockHash::from_slice(&[4u8; 32]).unwrap(),
                1_700_000_000,
            )),
        )
        .await;
    assert!(funded.is_relevant);
    (ctx, funding)
}

/// A transaction spending `funding`'s coin into `output`.
fn spend_of(funding: &Transaction, output: Vec<TxOut>) -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint {
                txid: funding.txid(),
                vout: 0,
            },
            script_sig: ScriptBuf::new(),
            sequence: 0xffffffff,
            witness: Witness::new(),
        }],
        output,
        special_transaction_payload: None,
    }
}

/// One output of `value` to an address that is not the wallet's.
fn paid_away(value: u64) -> TxOut {
    TxOut {
        value,
        script_pubkey: DashAddress::dummy(Network::Testnet, 7).script_pubkey(),
    }
}

/// The wallet's `PlatformWalletInfo`, as a manager holds it.
fn platform_info(core_wallet: ManagedWalletInfo) -> PlatformWalletInfo {
    PlatformWalletInfo::fixture(core_wallet)
}

/// The changeset of `lock` arriving for `txid`, projected against a
/// manager that holds `wallet` with `info`.
async fn lock_changeset(
    wallet: Wallet,
    info: PlatformWalletInfo,
    txid: Txid,
    lock: InstantLock,
) -> CoreChangeSet {
    let mut wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
    let wallet_id = wm.insert_wallet(wallet, info).unwrap();
    let event = WalletEvent::TransactionInstantLocked {
        wallet_id,
        txid,
        instant_lock: lock,
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    build_core_changeset(&Arc::new(RwLock::new(wm)), &event).await
}

fn chain_lock_at(block_height: u32) -> ChainLock {
    ChainLock {
        block_height,
        block_hash: BlockHash::all_zeros(),
        signature: BLSSignature::from([0u8; 96]),
    }
}

/// Set the context of the slice `account_type` holds of `txid`.
fn set_slice_context(
    info: &mut PlatformWalletInfo,
    account_type: AccountType,
    txid: &Txid,
    context: TransactionContext,
) {
    for mut account in info.core_wallet.accounts.all_accounts_mut() {
        if let Some(record) = account.transactions_mut().get_mut(txid) {
            if record.account_type == account_type {
                record.update_context(context.clone());
            }
        }
    }
}

/// The context of each slice the wallet holds of `txid`, by account.
fn slice_contexts(
    info: &PlatformWalletInfo,
    txid: &Txid,
) -> BTreeMap<AccountType, TransactionContext> {
    info.core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter_map(|account| account.transactions().get(txid))
        .map(|record| (record.account_type, record.context.clone()))
        .collect()
}

#[tokio::test]
async fn mempool_slice_event_rebuilds_the_full_fold_from_the_manager() {
    let (ctx, spend) = dual_account_mempool_spend().await;

    let info = platform_info(ctx.managed_wallet);
    let mut wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).unwrap();
    let manager = Arc::new(RwLock::new(wm));

    let (slices, _) = wallet_slices_and_verdicts_for_txid(&manager, &wallet_id, &spend.txid())
        .await
        .unwrap();
    assert_eq!(slices.len(), 2);
    let lone_slice = slices
        .iter()
        .find(|r| r.account_type == bip44_account_0())
        .unwrap()
        .clone();
    assert_eq!(lone_slice.net_amount, -100_000_000);

    // The event delivers ONE slice — as live mempool matching does.
    let lone_event = WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(lone_slice),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
    };
    let cs = build_core_changeset(&manager, &lone_event).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].net_amount, -150_000_000);
    assert_eq!(cs.account_records.len(), 2);
}

#[tokio::test]
async fn should_re_emit_the_locked_record_on_an_instant_lock() {
    let (mut ctx, funding) = single_coin_wallet().await;
    // A send of the whole coin to a foreign address: no change, so
    // no output of ours for the lock to mark — only the context moves.
    let spend = spend_of(&funding, vec![paid_away(99_999_000)]);
    let sent = ctx
        .check_transaction(&spend, TransactionContext::Mempool)
        .await;
    assert!(sent.is_relevant);
    let lock = InstantLock::default();
    assert!(ctx
        .managed_wallet
        .mark_instant_send_utxos(&spend.txid(), &lock));

    let info = platform_info(ctx.managed_wallet);

    let cs = lock_changeset(ctx.wallet, info, spend.txid(), lock).await;

    assert!(cs
        .instant_locks_for_non_final_records
        .contains_key(&spend.txid()));
    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].txid, spend.txid());
    std::assert_matches!(
        cs.records[0].context,
        TransactionContext::InstantSend(_),
        "the row carries the lock, got {:?}",
        cs.records[0].context
    );
    assert!(cs.new_utxos.is_empty());
    assert!(cs.spent_utxos.is_empty());
}

#[tokio::test]
async fn should_keep_the_stored_block_when_a_lock_follows_the_block() {
    let block = |height: u32| {
        BlockInfo::new(
            height,
            BlockHash::from_slice(&[height as u8; 32]).unwrap(),
            1_700_000_000,
        )
    };
    let (mut ctx, funding) = single_coin_wallet().await;
    let spend = spend_of(&funding, vec![paid_away(99_999_000)]);
    ctx.check_transaction(&spend, TransactionContext::Mempool)
        .await;
    ctx.check_transaction(&spend, TransactionContext::InBlock(block(2)))
        .await;

    let mut info = platform_info(ctx.managed_wallet);
    // The lock arrives the way the manager applies it.
    let lock = InstantLock::default();
    info.mark_instant_send_utxos(&spend.txid(), &lock);

    let cs = lock_changeset(ctx.wallet, info, spend.txid(), lock).await;

    assert!(cs
        .instant_locks_for_non_final_records
        .contains_key(&spend.txid()));
    assert_eq!(cs.records.len(), 1);
    for record in cs.records.iter().chain(&cs.account_records) {
        assert_eq!(
            record.block_info().map(|b| b.height()),
            Some(2),
            "the stored row keeps its block, got {:?}",
            record.context
        );
    }
}

#[tokio::test]
async fn should_keep_each_confirmed_slice_as_it_was_when_a_lock_arrives() {
    let (ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let mut info = platform_info(ctx.managed_wallet);
    let bip32 = bip32_account_0();
    set_slice_context(&mut info, bip44_account_0(), &txid, in_block(2));
    set_slice_context(&mut info, bip32, &txid, in_chain_locked_block(2));

    info.mark_instant_send_utxos(&txid, &InstantLock::default());

    let contexts = slice_contexts(&info, &txid);
    assert_eq!(contexts.len(), 2);
    std::assert_matches!(
        contexts[&bip44_account_0()],
        TransactionContext::InBlock(_),
        "the mined slice keeps its block, got {:?}",
        contexts[&bip44_account_0()]
    );
    std::assert_matches!(
        contexts[&bip32],
        TransactionContext::InChainLockedBlock(_),
        "the chain-locked slice keeps its finality, got {:?}",
        contexts[&bip32]
    );
}

#[tokio::test]
async fn should_lock_only_the_unconfirmed_slice_of_a_partly_mined_transaction() {
    let (ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let mut info = platform_info(ctx.managed_wallet);
    let bip32 = bip32_account_0();
    set_slice_context(&mut info, bip32, &txid, in_block(2));

    info.mark_instant_send_utxos(&txid, &InstantLock::default());

    let contexts = slice_contexts(&info, &txid);
    std::assert_matches!(
        contexts[&bip44_account_0()],
        TransactionContext::InstantSend(_),
        "the mempool slice takes the lock, got {:?}",
        contexts[&bip44_account_0()]
    );
    std::assert_matches!(
        contexts[&bip32],
        TransactionContext::InBlock(_),
        "the mined slice keeps its block, got {:?}",
        contexts[&bip32]
    );
}

#[tokio::test]
async fn should_re_emit_a_partly_mined_send_with_its_block_and_its_change() {
    let (mut ctx, spend) = dual_account_mempool_spend_with_change(1_000_000).await;
    let txid = spend.txid();
    ctx.check_transaction(&spend, in_block(2)).await;
    let mut info = platform_info(ctx.managed_wallet);
    let mined = slice_contexts(&info, &txid);
    for account in [bip44_account_0(), bip32_account_0()] {
        std::assert_matches!(mined[&account], TransactionContext::InBlock(_));
    }
    set_slice_context(
        &mut info,
        bip32_account_0(),
        &txid,
        TransactionContext::Mempool,
    );
    let lock = InstantLock::default();
    info.mark_instant_send_utxos(&txid, &lock);

    let cs = lock_changeset(ctx.wallet, info, txid, lock).await;

    assert!(cs.instant_locks_for_non_final_records.contains_key(&txid));
    assert_eq!(cs.records.len(), 1);
    assert_eq!(
        cs.records[0].block_info().map(|block| block.height()),
        Some(2),
        "the wallet-level row keeps the block, got {:?}",
        cs.records[0].context
    );
    let slices: BTreeMap<_, _> = cs
        .account_records
        .iter()
        .map(|record| (record.account_type, &record.context))
        .collect();
    std::assert_matches!(slices[&bip44_account_0()], TransactionContext::InBlock(_));
    std::assert_matches!(
        slices[&bip32_account_0()],
        TransactionContext::InstantSend(_)
    );
    let mined = cs
        .account_records
        .iter()
        .find(|record| record.account_type == bip44_account_0())
        .unwrap();
    assert!(
        mined.output_details.iter().any(|detail| detail.index == 1
            && matches!(detail.role, OutputRole::Received | OutputRole::Change)),
        "the mined slice carries the coin back to the wallet: {:?}",
        mined.output_details
    );
    assert!(
        cs.utxo_credit_verdicts.is_empty(),
        "a credited coin needs no verdict: {:?}",
        cs.utxo_credit_verdicts
    );
}

#[tokio::test]
async fn should_drop_the_lock_when_any_slice_is_chain_locked() {
    for chain_locked in [bip44_account_0(), bip32_account_0()] {
        let (ctx, spend) = dual_account_mempool_spend().await;
        let txid = spend.txid();
        let mut info = platform_info(ctx.managed_wallet);
        set_slice_context(&mut info, chain_locked, &txid, in_chain_locked_block(2));

        let cs = lock_changeset(ctx.wallet, info, txid, InstantLock::default()).await;

        assert!(
            cs.instant_locks_for_non_final_records.is_empty(),
            "a chain-locked {chain_locked:?} slice supersedes the lock"
        );
        assert!(cs.records.is_empty());
        assert!(cs.account_records.is_empty());
    }
}

#[tokio::test]
async fn should_not_re_emit_the_unconfirmed_sibling_of_a_chain_locked_slice() {
    let (ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let mut info = platform_info(ctx.managed_wallet);
    // The block reached one account's slice only, then its chain lock.
    set_slice_context(&mut info, bip44_account_0(), &txid, in_block(2));
    info.apply_chain_lock(chain_lock_at(2));
    let lock = InstantLock::default();
    info.mark_instant_send_utxos(&txid, &lock);
    let contexts = slice_contexts(&info, &txid);
    std::assert_matches!(
        contexts[&bip32_account_0()],
        TransactionContext::InstantSend(_),
        "the sibling is still unconfirmed, got {contexts:?}"
    );

    let cs = lock_changeset(ctx.wallet, info, txid, lock).await;

    assert!(cs.records.is_empty());
    assert!(cs.account_records.is_empty());
    assert!(cs.utxo_credit_verdicts.is_empty());
    assert!(cs.instant_locks_for_non_final_records.is_empty());
}

#[tokio::test]
async fn should_re_emit_own_slices_beside_a_chain_locked_contact_slice() {
    let (mut ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let xpub = ctx
        .wallet
        .accounts
        .standard_bip32_accounts
        .get(&0)
        .unwrap()
        .account_xpub;
    ctx.managed_wallet
        .accounts
        .insert_funds_bearing_account(ManagedCoreFundsAccount::from_account(&Account {
            parent_wallet_id: Some(ctx.wallet.wallet_id),
            account_type: contact_external_account(),
            network: Network::Testnet,
            account_xpub: xpub,
            is_watch_only: true,
        }))
        .unwrap();
    let mut info = platform_info(ctx.managed_wallet);
    let contact_slice = record_with(
        &spend,
        contact_external_account(),
        in_block(2),
        TransactionType::Standard,
        TransactionDirection::Incoming,
        vec![],
        vec![output(
            0,
            OutputRole::Received,
            &contact_address(),
            spend.output[0].value,
        )],
        spend.output[0].value as i64,
    );
    for mut account in info.core_wallet.accounts.all_accounts_mut() {
        if account.managed_account_type().to_account_type() == contact_external_account() {
            account
                .transactions_mut()
                .insert(txid, contact_slice.clone());
        }
    }
    // The block reached the contact's slice only, then its chain lock.
    info.apply_chain_lock(chain_lock_at(2));
    assert!(info
        .core_wallet
        .accounts
        .all_accounts()
        .into_iter()
        .any(|account| account.managed_account_type().is_contact_owned()
            && account.transaction_is_finalized(&txid)));
    let lock = InstantLock::default();
    info.mark_instant_send_utxos(&txid, &lock);

    let cs = lock_changeset(ctx.wallet, info, txid, lock).await;

    assert!(cs.instant_locks_for_non_final_records.contains_key(&txid));
    assert_eq!(cs.account_records.len(), 2);
    assert_eq!(cs.records.len(), 1);
    std::assert_matches!(
        cs.records[0].context,
        TransactionContext::InstantSend(_),
        "got {:?}",
        cs.records[0].context
    );
}

#[tokio::test]
async fn should_drop_the_lock_of_a_transaction_chain_locked_before_it() {
    let (ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let mut info = platform_info(ctx.managed_wallet);
    for account in [bip44_account_0(), bip32_account_0()] {
        set_slice_context(&mut info, account, &txid, in_block(2));
    }
    info.apply_chain_lock(chain_lock_at(2));
    let lock = InstantLock::default();
    info.mark_instant_send_utxos(&txid, &lock);

    let cs = lock_changeset(ctx.wallet, info, txid, lock).await;

    assert!(cs.instant_locks_for_non_final_records.is_empty());
    assert!(cs.records.is_empty());
    assert!(cs.account_records.is_empty());
}

#[tokio::test]
async fn should_re_emit_the_change_of_an_unmined_send_with_its_lock() {
    let (mut ctx, funding) = single_coin_wallet().await;
    let xpub = ctx.xpub;
    let change_address = ctx
        .managed_wallet
        .first_bip44_managed_account_mut()
        .unwrap()
        .next_change_address(Some(&xpub), true)
        .unwrap();
    let spend = spend_of(
        &funding,
        vec![
            paid_away(99_999_000 - CHANGE),
            TxOut {
                value: CHANGE,
                script_pubkey: change_address.script_pubkey(),
            },
        ],
    );
    let sent = ctx
        .check_transaction(&spend, TransactionContext::Mempool)
        .await;
    assert!(sent.is_relevant);
    let mut info = platform_info(ctx.managed_wallet);
    let lock = InstantLock::default();
    assert!(info.mark_instant_send_utxos(&spend.txid(), &lock));

    let cs = lock_changeset(ctx.wallet, info, spend.txid(), lock).await;

    assert_eq!(cs.account_records.len(), 1);
    let slice = &cs.account_records[0];
    assert_eq!(slice.account_type, bip44_account_0());
    assert_eq!(slice.direction, TransactionDirection::Outgoing);
    assert_eq!(slice.input_details.len(), 1);
    std::assert_matches!(
        slice.context,
        TransactionContext::InstantSend(_),
        "the slice carries the lock, got {:?}",
        slice.context
    );
    let change: Vec<&OutputDetail> = slice
        .output_details
        .iter()
        .filter(|output| output.role == OutputRole::Change)
        .collect();
    assert_eq!(change.len(), 1);
    assert_eq!((change[0].index, change[0].value), (1, CHANGE));
    assert!(cs.utxo_credit_verdicts.is_empty());
    assert!(cs.new_utxos.is_empty());
}

#[tokio::test]
async fn should_carry_only_the_lock_when_the_transaction_was_never_held() {
    let ctx = TestWalletContext::new_random();
    let info = platform_info(ctx.managed_wallet);
    let txid = Txid::from_byte_array([9; 32]);

    let cs = lock_changeset(ctx.wallet, info, txid, InstantLock::default()).await;

    assert!(cs.records.is_empty());
    assert!(cs.account_records.is_empty());
    assert!(cs.utxo_credit_verdicts.is_empty());
    assert!(cs.instant_locks_for_non_final_records.contains_key(&txid));
}

#[tokio::test]
async fn should_carry_only_the_lock_when_no_record_is_held() {
    let txid = |byte: u8| Txid::from_byte_array([byte; 32]);
    let event = WalletEvent::TransactionInstantLocked {
        wallet_id: [0x21u8; 32],
        txid: txid(9),
        instant_lock: InstantLock::default(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };
    let cs = build_core_changeset(&test_manager(), &event).await;
    assert!(cs.records.is_empty());
    assert!(cs.account_records.is_empty());
    assert!(cs
        .instant_locks_for_non_final_records
        .contains_key(&txid(9)));
}

#[tokio::test]
async fn contact_spend_still_clears_a_stale_pre_fix_txo() {
    let tx = tx_with(&[(&contact_address(), PAID_TO_CONTACT)]);
    let watch_only_spend = record(
        &tx,
        contact_external_account(),
        TransactionDirection::Outgoing,
        vec![InputDetail {
            index: 0,
            value: PAID_TO_CONTACT,
            address: contact_address(),
        }],
        vec![output(
            0,
            OutputRole::Sent,
            &contact_address(),
            PAID_TO_CONTACT,
        )],
        -(PAID_TO_CONTACT as i64),
    );
    let cs = build_core_changeset(&test_manager(), &block_processed(vec![watch_only_spend])).await;

    assert!(cs.records.is_empty());
    assert_eq!(cs.spent_utxos.len(), 1);
    assert_eq!(cs.spent_utxos[0].outpoint, funding_outpoint());
}
