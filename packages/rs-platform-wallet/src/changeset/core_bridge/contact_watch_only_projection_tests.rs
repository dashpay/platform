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
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::IdentityManager;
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
use key_wallet::{ChildIndex, Network, Wallet, WalletCoreBalance};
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
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP44Account,
    }
}

fn bip32_account_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: StandardAccountType::BIP32Account,
    }
}

fn contact_external_account() -> AccountType {
    AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [1u8; 32],
        friend_identity_id: [2u8; 32],
    }
}

fn in_block(height: u32) -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[4u8; 32]).expect("valid block hash"),
        1_234_567_890,
    ))
}

fn in_chain_locked_block(height: u32) -> TransactionContext {
    TransactionContext::InChainLockedBlock(BlockInfo::new(
        height,
        BlockHash::from_slice(&[4u8; 32]).expect("valid block hash"),
        1_234_567_890,
    ))
}

fn funding_outpoint() -> OutPoint {
    OutPoint {
        txid: Txid::from_slice(&[5u8; 32]).expect("valid txid"),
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
        locked_outpoints: vec![],
    }
}

fn transaction_detected(record: TransactionRecord) -> WalletEvent {
    WalletEvent::TransactionDetected {
        wallet_id: WALLET_ID,
        record: Box::new(record),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    }
}

/// A multi-account spend's per-account records
/// must fold into ONE wallet-level row. Models the S22 field sweep in
/// miniature: the BIP44 slice spends 2.0, the receival slice spends
/// 0.62 with 0.005 change — the persisted row must carry the summed
/// −2.615 net, the union of the details, and Outgoing.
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
            index: ChildIndex::ZERO,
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

    assert_eq!(
        cs.records.len(),
        1,
        "same-txid per-account records must fold into one wallet-level record"
    );
    let persisted = &cs.records[0];
    assert_eq!(persisted.net_amount, -261_500_000);
    assert_eq!(persisted.direction, TransactionDirection::Outgoing);
    assert_eq!(persisted.input_details.len(), 2, "input details must union");
    assert_eq!(persisted.output_details.len(), 2);
    assert_eq!(
        cs.account_records.len(),
        2,
        "the raw per-account slices ride along for account-scoped persisters"
    );
}

/// Records for DISTINCT transactions are never folded.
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

/// (1) A payment to a contact must persist as the outgoing,
/// negative row — not the contact chain's incoming, positive one.
///
/// Before the fix both records reached `CoreChangeSet.records`;
/// because the persisted `transactions` row is keyed by txid alone,
/// the watch-only record (emitted last, since `all_accounts` visits
/// DashPay accounts after standard ones) defined the stored row and
/// a 0.69998912 payment *away* was persisted as `+69_998_912`.
#[tokio::test]
async fn contact_directed_payment_persists_as_outgoing_and_negative() {
    let (tx, funding, watch_only) = contact_payment_records();
    // Upstream ordering: standard account first, DashPay last.
    let cs =
        build_core_changeset(&test_manager(), &block_processed(vec![funding, watch_only])).await;

    assert_eq!(
        cs.records.len(),
        1,
        "exactly one record may define the txid-keyed transaction row"
    );
    let persisted = &cs.records[0];
    assert_eq!(persisted.txid, tx.txid());
    assert_eq!(
        persisted.direction,
        TransactionDirection::Outgoing,
        "a payment to a contact is money leaving this wallet"
    );
    assert_eq!(
        persisted.net_amount,
        CHANGE as i64 - FUNDING as i64,
        "net must be -(spent - change), not the contact's credit"
    );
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
    assert_eq!(
        utxo_outpoints,
        vec![1],
        "only our change output may become a wallet UTXO"
    );
    assert_eq!(cs.new_utxos[0].txout.value, CHANGE);
}

/// Same assertion for the first-sighting path, which delivers each
/// account's record as its own `TransactionDetected` event — there
/// is no sibling record in the batch to fall back on, so the filter
/// has to hold standalone.
#[tokio::test]
async fn contact_watch_only_detection_persists_no_transaction_row() {
    let (_, _, watch_only) = contact_payment_records();
    let cs = build_core_changeset(&test_manager(), &transaction_detected(watch_only)).await;

    assert!(
        cs.records.is_empty(),
        "a contact's watch-only chain must not define a wallet transaction row"
    );
    assert!(
        cs.new_utxos.is_empty(),
        "the contact's output must not become a wallet UTXO"
    );
}

/// The funding account's own `TransactionDetected` still persists
/// normally — the filter is scoped to the watch-only account, not
/// to the transaction.
#[tokio::test]
async fn funding_account_detection_of_the_same_payment_still_persists() {
    let (tx, funding, _) = contact_payment_records();
    let cs = build_core_changeset(&test_manager(), &transaction_detected(funding)).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].txid, tx.txid());
    assert_eq!(cs.records[0].direction, TransactionDirection::Outgoing);
    assert!(cs.records[0].net_amount < 0);
}

/// (2) A genuine receive is untouched: incoming, positive, and its
/// output still becomes a wallet UTXO.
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
    assert_eq!(cs.new_utxos.len(), 1, "a real receive still creates a TXO");
    assert_eq!(cs.new_utxos[0].txout.value, PAID_TO_CONTACT);
}

/// (2b) A receive on a DashPay **receival** account — addresses
/// derived from *our* xpub, which a contact pays into — is money
/// genuinely arriving and must keep its incoming/positive row.
/// This is the boundary #926 drew and this change must not blur.
#[tokio::test]
async fn dashpay_receival_account_receive_is_unaffected() {
    let tx = tx_with(&[(&our_receive_address(), PAID_TO_CONTACT)]);
    let received = record(
        &tx,
        AccountType::DashpayReceivingFunds {
            index: ChildIndex::ZERO,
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

    assert_eq!(
        cs.records.len(),
        1,
        "receival accounts derive from OUR xpub — those funds are ours"
    );
    assert_eq!(cs.records[0].direction, TransactionDirection::Incoming);
    assert_eq!(cs.records[0].net_amount, PAID_TO_CONTACT as i64);
    assert_eq!(cs.new_utxos.len(), 1);
}

/// (3) An internal transfer — every output owned, none on a
/// contact's chain — is unaffected in direction, net and TXOs.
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
    assert_eq!(
        cs.new_utxos.len(),
        2,
        "both owned outputs stay in the wallet's TXO set"
    );
    assert_eq!(cs.spent_utxos.len(), 1, "the spent input is still removed");
}

/// Confirmation re-emits the same records under `updated`. The
/// filter has to hold there too, or the watch-only row would
/// re-clobber the correct one the moment the block landed.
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
        locked_outpoints: vec![],
    };
    let cs = build_core_changeset(&test_manager(), &event).await;

    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].direction, TransactionDirection::Outgoing);
}

#[tokio::test]
async fn should_coalesce_repeated_account_corrections_within_one_block() {
    let (_, corrected, _) = contact_payment_records();
    let mut stale = corrected.clone();
    stale.input_details.clear();
    stale.net_amount = CHANGE as i64;
    stale.direction = TransactionDirection::Incoming;
    let mut event = block_processed(vec![stale]);
    if let WalletEvent::BlockProcessed {
        height, updated, ..
    } = &mut event
    {
        (*height, *updated) = (1_001, vec![corrected.clone()]);
    }
    let cs = build_core_changeset(&test_manager(), &event).await;
    assert_eq!(cs.records.len(), 1);
    assert_eq!(cs.records[0].net_amount, corrected.net_amount);
    assert_eq!(cs.account_records.len(), 1);
}

/// A cross-account spend (CoinJoin-funded send with BIP44 change)
/// emits one record per matched account, and the two slices DISAGREE
/// on the change output's role: the funding account's slice carries it
/// as `Sent` (its account-local view cannot attribute the sibling
/// account's address), the change account's slice as `Change`. The
/// fold seeds its output union from the FUNDING record, so keeping the
/// base entry on index collision let `Sent` win — and every UTXO
/// projection over the folded record (record_new_utxos_ffi,
/// derive_new_utxos) then dropped the wallet's own change while the
/// folded net stayed correct. 2026-08-19 device run: corrected record
/// rows landed, TXOs never arrived, the reconcile tripwire healed 4.
/// On collision the owned role must win.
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
        AccountType::CoinJoin {
            index: ChildIndex::ZERO,
        },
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
        locked_outpoints: vec![],
    };
    let cs = build_core_changeset(&test_manager(), &event).await;

    assert_eq!(cs.records.len(), 1, "same-txid slices fold to one row");
    let folded = &cs.records[0];
    assert_eq!(
        folded.net_amount,
        CHANGE_BACK as i64 - FUNDING as i64,
        "net is the sum of the slices"
    );
    let change_detail = folded
        .output_details
        .iter()
        .find(|o| o.index == 1)
        .expect("folded record keeps output 1");
    assert_eq!(
        change_detail.role,
        OutputRole::Change,
        "the owned role must win the index collision — a lingering Sent role \
             makes every UTXO projection drop the wallet's own change"
    );
}

/// A detection snapshot and its confirmation snapshot for the SAME
/// transaction are one account contribution observed twice, not two
/// account slices. Merging their changesets must coalesce to the
/// newest snapshot — summing them doubled the persisted net
/// (−100 detected + −100 confirmed = −200) and folding could keep
/// the stale `Mempool` context over the confirmed one.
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
        locked_outpoints: vec![],
    };
    merged.merge(build_core_changeset(&manager, &confirmation).await);

    assert_eq!(
        merged.records.len(),
        1,
        "two observations of one transaction must coalesce to one row"
    );
    let row = &merged.records[0];
    assert_eq!(
        row.net_amount,
        -(FUNDING as i64),
        "coalescing must not sum repeated snapshots"
    );
    assert!(
        matches!(row.context, TransactionContext::InBlock(_)),
        "the newest (confirmed) snapshot must win, got {:?}",
        row.context
    );
}

/// Wallet-level direction cannot be derived from the net's sign: a
/// cross-account transfer nets −fee but is, wallet-level, a
/// self-transfer. After the owned-role collision fix flips the
/// funding slice's `Sent` view of the sibling-owned output to the
/// sibling's `Received`, no `Sent` output remains — the fold must
/// label the row `Internal`, exactly as upstream labels a
/// single-account self-transfer.
#[tokio::test]
async fn cross_account_transfer_folds_to_internal_direction() {
    const MOVED: u64 = FUNDING - 1_000; // everything minus fee
    let tx = tx_with(&[(&our_receive_address(), MOVED)]);
    let funding_slice = record(
        &tx,
        AccountType::CoinJoin {
            index: ChildIndex::ZERO,
        },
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
    assert_eq!(row.net_amount, -1_000, "wallet net is just the fee");
    assert_eq!(
        row.direction,
        TransactionDirection::Internal,
        "a cross-account move is a wallet-level self-transfer, \
             not an Outgoing spend"
    );
}

/// `CoinJoin` is assigned from the transaction TYPE upstream, never
/// from amounts — a multi-account CoinJoin round with a nonzero
/// wallet net must keep the `CoinJoin` direction through the fold.
#[tokio::test]
async fn coinjoin_fold_keeps_coinjoin_direction() {
    let tx = tx_with(&[(&our_receive_address(), FUNDING - 500)]);
    let slice_a = record_with(
        &tx,
        AccountType::CoinJoin {
            index: ChildIndex::ZERO,
        },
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
    assert_eq!(
        cs.records[0].direction,
        TransactionDirection::CoinJoin,
        "a nonzero net must not rewrite a CoinJoin row as Outgoing/Incoming"
    );
}

/// Platform credits an asset lock moves into the wallet's own
/// keys account (`AssetLockPayload.credit_outputs`, mirrored by the
/// OP_RETURN output's value).
const LOCK_CREDIT: u64 = 60_000_000;
const LOCK_FEE: u64 = 1_000;

/// The credit an asset lock spending [`our_input`] burns: everything
/// but the fee when there is no change, else [`LOCK_CREDIT`].
fn lock_credit(change: bool) -> u64 {
    if change {
        LOCK_CREDIT
    } else {
        FUNDING - LOCK_FEE
    }
}

/// An asset lock spending [`our_input`]: output 0 burns
/// [`lock_credit`] into the OP_RETURN, output 1 (when `change`) is
/// our change, and the rest is the fee.
fn asset_lock_tx(change: bool) -> Transaction {
    let mut tx = tx_with(&[]);
    tx.version = 3;
    tx.output.push(TxOut {
        value: lock_credit(change),
        script_pubkey: ScriptBuf::new_op_return(&[]),
    });
    if change {
        tx.output.push(TxOut {
            value: FUNDING - LOCK_CREDIT - LOCK_FEE,
            script_pubkey: our_change_address().script_pubkey(),
        });
    }
    tx
}

/// The two per-account records upstream emits for an asset lock:
/// the funding account's slice (classified by upstream
/// `record_transaction`: `Unspendable` OP_RETURN, `Change` output,
/// `Outgoing` when nothing of ours comes back) and the keys
/// account's thin marker (`Internal`, no details, `+credit` net).
fn asset_lock_slices(change: bool) -> (TransactionRecord, TransactionRecord) {
    let tx = asset_lock_tx(change);
    let mut outputs = vec![OutputDetail {
        index: 0,
        role: OutputRole::Unspendable,
        address: None,
        value: lock_credit(change),
    }];
    let (direction, change_value) = if change {
        let value = FUNDING - LOCK_CREDIT - LOCK_FEE;
        outputs.push(output(1, OutputRole::Change, &our_change_address(), value));
        (TransactionDirection::Internal, value)
    } else {
        (TransactionDirection::Outgoing, 0)
    };
    let funding = record_with(
        &tx,
        bip44_account_0(),
        in_block(1_000),
        TransactionType::AssetLock,
        direction,
        vec![our_input()],
        outputs,
        change_value as i64 - FUNDING as i64,
    );
    let keys = record_with(
        &tx,
        AccountType::AssetLockAddressTopUp,
        in_block(1_000),
        TransactionType::AssetLock,
        TransactionDirection::Internal,
        Vec::new(),
        Vec::new(),
        lock_credit(change) as i64,
    );
    (funding, keys)
}

/// The wallet's Core balance drops by the locked credit plus the fee
/// — the credit leaves Core for the wallet's own Platform keys, so
/// the move is `Internal` and the net is `-(credit + fee)`, with or
/// without change. The keys account's `+credit` marker net counts
/// Platform credits, not Core funds, and must not be summed in (it
/// made the live row read `-fee` while every repair path wrote
/// `-(credit + fee)`). A funding slice that never meets the keys
/// marker (the keys account did not match, or its slice lands in
/// another round) is projected with the same wallet rule — not left
/// on upstream's account-local `Outgoing`. The keys account's marker
/// alone carries no Core accounting evidence, so the projection leaves
/// upstream's verdict alone. An asset lock that also pays someone else
/// is a real outgoing payment; the asset-lock exception covers only the burn.
#[tokio::test]
async fn should_project_asset_lock_accounting_from_the_wallet_side() {
    use TransactionDirection::{Internal, Outgoing};
    let paid = 5_000_000;
    let (mut paying, mut paying_keys) = asset_lock_slices(true);
    let mut tx = paying.transaction.clone();
    tx.output[1].value -= paid;
    tx.output.push(TxOut {
        value: paid,
        script_pubkey: contact_address().script_pubkey(),
    });
    for slice in [&mut paying, &mut paying_keys] {
        slice.transaction = tx.clone();
        slice.txid = tx.txid();
    }
    paying.output_details[1].value -= paid;
    paying.net_amount -= paid as i64;
    let sent = output(2, OutputRole::Sent, &contact_address(), paid);
    paying.output_details.push(sent);
    let lock_net = |change| -((lock_credit(change) + LOCK_FEE) as i64);
    let both = |change| {
        let (funding, keys) = asset_lock_slices(change);
        vec![funding, keys]
    };
    let funding_alone = |change| vec![asset_lock_slices(change).0];
    let (bip44, keys_account) = (bip44_account_0(), AccountType::AssetLockAddressTopUp);
    let keys_net = lock_credit(false) as i64;
    let paying_net = -((LOCK_CREDIT + LOCK_FEE + paid) as i64);
    for (case, records, expected) in [
        ("no change", both(false), (Internal, lock_net(false), bip44)),
        ("change", both(true), (Internal, lock_net(true), bip44)),
        (
            "lone funding slice",
            funding_alone(false),
            (Internal, lock_net(false), bip44),
        ),
        (
            "lone funding slice, change",
            funding_alone(true),
            (Internal, lock_net(true), bip44),
        ),
        (
            "lone keys marker",
            vec![asset_lock_slices(false).1],
            (Internal, keys_net, keys_account),
        ),
        (
            "paying an external output",
            vec![paying, paying_keys],
            (Outgoing, paying_net, bip44),
        ),
    ] {
        let cs = build_core_changeset(&test_manager(), &block_processed(records)).await;

        assert_eq!(cs.records.len(), 1, "{case}");
        let row = &cs.records[0];
        assert_eq!(
            (row.direction, row.net_amount, row.account_type),
            expected,
            "{case}"
        );
    }
}

/// The wallet-level accounting pass runs on every projected record,
/// singles included. Outside asset locks it must reproduce what the
/// projection emitted before the pass existed: a single record kept
/// upstream's own `net_amount`/`direction`, and a group summed its
/// slices' nets and re-derived direction over the merged details.
/// Each case feeds upstream-shaped records (upstream's own net and
/// direction for its account slice) through the live projection and
/// pins that prior output (verified against the pre-pass fold).
///
/// One intentional difference: a group made only of keys-account
/// markers (no details) used to re-derive `Incoming` from its empty
/// details. It now keeps upstream's `Internal`, like a single marker
/// always did and like the SQLite repair, which ignores detail-less
/// records.
#[tokio::test]
async fn should_keep_live_fold_accounting_for_non_asset_lock_transactions() {
    const PAID: u64 = 60_000_000;
    const FEE: u64 = 1_000;
    type Case = (Vec<TransactionRecord>, TransactionDirection, i64);
    use TransactionDirection::{CoinJoin, Incoming, Internal, Outgoing};
    use TransactionType::{
        AssetUnlock, CoinJoin as CoinJoinTx, Coinbase, ProviderRegistration, Standard,
    };
    let external = contact_address;
    let (ours, our_change) = (our_receive_address(), our_change_address());
    let second_account = || AccountType::Standard {
        index: ChildIndex::new_const(1),
        standard_account_type: StandardAccountType::BIP44Account,
    };
    let slice = |tx: &Transaction,
                 account: AccountType,
                 kind: TransactionType,
                 direction: TransactionDirection,
                 inputs: Vec<InputDetail>,
                 outputs: Vec<OutputDetail>,
                 net: i64| {
        record_with(
            tx,
            account,
            in_block(1_000),
            kind,
            direction,
            inputs,
            outputs,
            net,
        )
    };
    // A lone slice, whose own net and direction the projection keeps.
    let single = |record: TransactionRecord| -> Case {
        let (direction, net) = (record.direction, record.net_amount);
        (vec![record], direction, net)
    };
    let received = |value| vec![output(0, OutputRole::Received, &ours, value)];
    // A receipt of PAID into `account`, classified `kind`.
    let incoming = |tx: &Transaction, account, kind| {
        single(slice(
            tx,
            account,
            kind,
            Incoming,
            vec![],
            received(PAID),
            PAID as i64,
        ))
    };
    // A standard spend of our coin from the first BIP44 account.
    let spend = |tx: &Transaction, direction, outputs, net| {
        let record = slice(
            tx,
            bip44_account_0(),
            Standard,
            direction,
            vec![our_input()],
            outputs,
            net,
        );
        single(record)
    };
    // A slice of a keys account: no details, upstream's own net.
    let marker = |tx: &Transaction, account, net| {
        slice(
            tx,
            account,
            TransactionType::AssetLock,
            Internal,
            vec![],
            vec![],
            net,
        )
    };

    let receive = tx_with(&[(&ours, PAID)]);
    let send_change = tx_with(&[(&external(), PAID), (&our_change, CHANGE)]);
    let send_all = tx_with(&[(&external(), FUNDING - FEE)]);
    let self_send = tx_with(&[(&ours, FUNDING - FEE)]);
    let cross = tx_with(&[(&ours, PAID), (&our_change, CHANGE)]);
    let mix = tx_with(&[(&ours, FUNDING - FEE)]);
    let provider = tx_with(&[(&ours, PAID), (&our_change, FUNDING - PAID - FEE)]);
    let provider_ext = tx_with(&[(&external(), PAID), (&our_change, FUNDING - PAID - FEE)]);
    let unlock = tx_with(&[(&ours, PAID)]);
    let mut coinbase = tx_with(&[(&ours, PAID)]);
    coinbase.lock_time = 9;
    let keys_only = tx_with(&[]);
    let (_, contact_funding, contact_watch_only) = contact_payment_records();
    let from_contact = tx_with(&[(&ours, PAID)]);
    let dashpay_receiving = AccountType::DashpayReceivingFunds {
        index: ChildIndex::ZERO,
        user_identity_id: [2u8; 32],
        friend_identity_id: [1u8; 32],
    };
    let provider_change = output(1, OutputRole::Change, &our_change, FUNDING - PAID - FEE);
    let owner_marker = |tx: &Transaction| {
        slice(
            tx,
            AccountType::ProviderOwnerKeys,
            ProviderRegistration,
            Internal,
            vec![],
            vec![],
            0,
        )
    };

    let cases: Vec<(&str, Case)> = vec![
        (
            "plain receive",
            incoming(&receive, bip44_account_0(), Standard),
        ),
        (
            "send with change",
            spend(
                &send_change,
                Outgoing,
                vec![
                    output(0, OutputRole::Sent, &external(), PAID),
                    output(1, OutputRole::Change, &our_change, CHANGE),
                ],
                CHANGE as i64 - FUNDING as i64,
            ),
        ),
        (
            "send without change",
            spend(
                &send_all,
                Outgoing,
                vec![output(0, OutputRole::Sent, &external(), FUNDING - FEE)],
                -(FUNDING as i64),
            ),
        ),
        (
            "self-transfer within one account",
            spend(&self_send, Internal, received(FUNDING - FEE), -(FEE as i64)),
        ),
        (
            "self-transfer between own accounts",
            (
                vec![
                    slice(
                        &cross,
                        bip44_account_0(),
                        Standard,
                        Outgoing,
                        vec![our_input()],
                        vec![
                            output(0, OutputRole::Sent, &ours, PAID),
                            output(1, OutputRole::Change, &our_change, CHANGE),
                        ],
                        CHANGE as i64 - FUNDING as i64,
                    ),
                    slice(
                        &cross,
                        second_account(),
                        Standard,
                        Incoming,
                        vec![],
                        received(PAID),
                        PAID as i64,
                    ),
                ],
                Internal,
                (PAID + CHANGE) as i64 - FUNDING as i64,
            ),
        ),
        (
            "coinjoin",
            single(slice(
                &mix,
                AccountType::CoinJoin {
                    index: ChildIndex::ZERO,
                },
                CoinJoinTx,
                CoinJoin,
                vec![our_input()],
                received(FUNDING - FEE),
                -(FEE as i64),
            )),
        ),
        (
            "provider registration with owner-key marker",
            (
                vec![
                    slice(
                        &provider,
                        bip44_account_0(),
                        ProviderRegistration,
                        Internal,
                        vec![our_input()],
                        vec![
                            output(0, OutputRole::Received, &ours, PAID),
                            provider_change.clone(),
                        ],
                        -(FEE as i64),
                    ),
                    owner_marker(&provider),
                ],
                Internal,
                -(FEE as i64),
            ),
        ),
        (
            "provider registration paying external collateral",
            (
                vec![
                    slice(
                        &provider_ext,
                        bip44_account_0(),
                        ProviderRegistration,
                        Outgoing,
                        vec![our_input()],
                        vec![
                            output(0, OutputRole::Sent, &external(), PAID),
                            provider_change,
                        ],
                        -((PAID + FEE) as i64),
                    ),
                    owner_marker(&provider_ext),
                ],
                Outgoing,
                -((PAID + FEE) as i64),
            ),
        ),
        (
            "asset unlock",
            incoming(&unlock, bip44_account_0(), AssetUnlock),
        ),
        ("coinbase", incoming(&coinbase, bip44_account_0(), Coinbase)),
        (
            "keys-only single marker",
            single(marker(
                &keys_only,
                AccountType::IdentityRegistration,
                PAID as i64,
            )),
        ),
        (
            "payment to a contact (watch-only slice present)",
            (
                vec![contact_funding, contact_watch_only],
                Outgoing,
                CHANGE as i64 - FUNDING as i64,
            ),
        ),
        (
            "payment from a contact into DashPay receiving funds",
            incoming(&from_contact, dashpay_receiving, Standard),
        ),
        (
            "keys-only group",
            (
                vec![
                    marker(&keys_only, AccountType::IdentityRegistration, PAID as i64),
                    marker(
                        &keys_only,
                        AccountType::AssetLockAddressTopUp,
                        CHANGE as i64,
                    ),
                ],
                // Intentional change (see the doc comment): was `Incoming`.
                Internal,
                (PAID + CHANGE) as i64,
            ),
        ),
    ];
    let mut failures = Vec::new();
    for (name, (records, direction, net)) in cases {
        let cs = build_core_changeset(&test_manager(), &block_processed(records)).await;
        assert_eq!(cs.records.len(), 1, "{name}");
        let got = (cs.records[0].direction, cs.records[0].net_amount);
        if got != (direction, net) {
            failures.push(format!(
                "{name}: expected {:?}, got {got:?}",
                (direction, net)
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A fold lands at the group's FIRST position even when the funding
/// record (the metadata source) appears later — unrelated records
/// between the slices must not move ahead of the folded transaction.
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
        AccountType::CoinJoin {
            index: ChildIndex::ZERO,
        },
        TransactionDirection::Outgoing,
        vec![our_input()],
        vec![output(0, OutputRole::Sent, &our_change_address(), CHANGE)],
        -(FUNDING as i64),
    );

    let mut records = vec![no_input_slice, unrelated, funding_slice];
    fold_same_txid_records(&mut records);

    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0].txid,
        tx.txid(),
        "the folded record must keep the group's first position"
    );
    assert_eq!(
        records[0].account_type,
        AccountType::CoinJoin {
            index: ChildIndex::ZERO
        },
        "funding metadata still comes from the funding slice"
    );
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
            .get(&ChildIndex::ZERO)
            .expect("bip32 account")
            .account_xpub;
        ctx.managed_wallet
            .first_bip32_managed_account_mut()
            .expect("bip32 managed account")
            .next_receive_address(Some(&xpub))
            .expect("bip32 receive address")
    };
    let bip44_funding = Transaction::dummy(&bip44_address, 0..1, &[100_000_000]);
    let bip32_funding = Transaction::dummy(&bip32_address, 1..2, &[50_000_000]);
    for funding in [&bip44_funding, &bip32_funding] {
        let result = ctx
            .check_transaction(
                funding,
                TransactionContext::InChainLockedBlock(BlockInfo::new(
                    1,
                    BlockHash::from_slice(&[4u8; 32]).expect("valid block hash"),
                    1_700_000_000,
                )),
            )
            .await;
        assert!(result.is_relevant, "funding tx should be relevant");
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
    assert!(result.is_relevant, "spend should match both accounts");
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
                BlockHash::from_slice(&[4u8; 32]).expect("valid block hash"),
                1_700_000_000,
            )),
        )
        .await;
    assert!(funded.is_relevant, "funding tx should be relevant");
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
    PlatformWalletInfo {
        core_wallet,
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
    }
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
    let wallet_id = wm.insert_wallet(wallet, info).expect("insert wallet");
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

/// The adapter drain is NOT where a multi-account transaction's
/// mempool slices reliably meet: live matching emits one
/// `TransactionDetected` per account, and a drain can commit
/// between them. The projection must therefore rebuild the
/// wallet-level row from the MANAGER's slices — an event carrying
/// one account's slice still yields the full fold, so the
/// persisted row converges no matter how events land in drains.
#[tokio::test]
async fn mempool_slice_event_rebuilds_the_full_fold_from_the_manager() {
    let (ctx, spend) = dual_account_mempool_spend().await;

    let info = platform_info(ctx.managed_wallet);
    let mut wm = WalletManager::<PlatformWalletInfo>::new(dashcore::Network::Testnet);
    let wallet_id = wm.insert_wallet(ctx.wallet, info).expect("insert wallet");
    let manager = Arc::new(RwLock::new(wm));

    let (slices, _) = wallet_slices_and_verdicts_for_txid(&manager, &wallet_id, &spend.txid())
        .await
        .expect("manager knows the wallet");
    assert_eq!(slices.len(), 2, "both funding accounts hold a slice");
    let lone_slice = slices
        .iter()
        .find(|r| r.account_type == bip44_account_0())
        .expect("bip44 slice")
        .clone();
    assert_eq!(
        lone_slice.net_amount, -100_000_000,
        "the lone slice carries only its own account's net"
    );

    // The event delivers ONE slice — as live mempool matching does.
    let lone_event = WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(lone_slice),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: vec![],
        locked_outpoints: vec![],
    };
    let cs = build_core_changeset(&manager, &lone_event).await;

    assert_eq!(cs.records.len(), 1, "one wallet-level row");
    assert_eq!(
        cs.records[0].net_amount, -150_000_000,
        "the row is rebuilt from ALL of the manager's slices, \
             not the one slice the event happened to carry"
    );
    assert_eq!(
        cs.account_records.len(),
        2,
        "both account slices ride along for account-scoped persisters"
    );
}

/// An InstantSend lock on a mempool send re-emits the send's row with
/// its `InstantSend` context. The lock event carries only a txid, so
/// without the re-emission the stored row stayed at mempool until the
/// block — a send the network had locked kept reading "Sending".
#[tokio::test]
async fn should_re_emit_the_locked_record_on_an_instant_lock() {
    let (mut ctx, funding) = single_coin_wallet().await;
    // A send of the whole coin to a foreign address: no change, so
    // no output of ours for the lock to mark — only the context moves.
    let spend = spend_of(&funding, vec![paid_away(99_999_000)]);
    let sent = ctx
        .check_transaction(&spend, TransactionContext::Mempool)
        .await;
    assert!(sent.is_relevant, "the spend should match");
    let lock = InstantLock::default();
    assert!(
        ctx.managed_wallet
            .mark_instant_send_utxos(&spend.txid(), &lock),
        "the lock rewrites the send's context"
    );

    let info = platform_info(ctx.managed_wallet);

    let cs = lock_changeset(ctx.wallet, info, spend.txid(), lock).await;

    assert!(cs
        .instant_locks_for_non_final_records
        .contains_key(&spend.txid()));
    assert_eq!(cs.records.len(), 1, "the send's row is re-emitted");
    assert_eq!(cs.records[0].txid, spend.txid());
    assert!(
        matches!(cs.records[0].context, TransactionContext::InstantSend(_)),
        "the row carries the lock, got {:?}",
        cs.records[0].context
    );
    assert!(cs.new_utxos.is_empty(), "a lock adds no coins");
    assert!(cs.spent_utxos.is_empty(), "a lock spends no coins");
}

/// A lock that reaches a send the wallet already saw in a block re-emits
/// the record with its block: stored as the lock alone would have it, a
/// mined send would read as unconfirmed, and no later event emits the
/// record again.
#[tokio::test]
async fn should_keep_the_stored_block_when_a_lock_follows_the_block() {
    let block = |height: u32| {
        BlockInfo::new(
            height,
            BlockHash::from_slice(&[height as u8; 32]).expect("valid block hash"),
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

/// A lock that reaches a transaction whose slices differ in finality
/// leaves each confirmed slice as it was: the chain-locked slice is not
/// downgraded to its sibling's plain block.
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
    assert_eq!(contexts.len(), 2, "both accounts hold a slice");
    assert!(
        matches!(contexts[&bip44_account_0()], TransactionContext::InBlock(_)),
        "the mined slice keeps its block, got {:?}",
        contexts[&bip44_account_0()]
    );
    assert!(
        matches!(contexts[&bip32], TransactionContext::InChainLockedBlock(_)),
        "the chain-locked slice keeps its finality, got {:?}",
        contexts[&bip32]
    );
}

/// A lock that reaches a transaction with one mined and one mempool
/// slice locks the mempool slice and leaves the mined one in its block.
#[tokio::test]
async fn should_lock_only_the_unconfirmed_slice_of_a_partly_mined_transaction() {
    let (ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let mut info = platform_info(ctx.managed_wallet);
    let bip32 = bip32_account_0();
    set_slice_context(&mut info, bip32, &txid, in_block(2));

    info.mark_instant_send_utxos(&txid, &InstantLock::default());

    let contexts = slice_contexts(&info, &txid);
    assert!(
        matches!(
            contexts[&bip44_account_0()],
            TransactionContext::InstantSend(_)
        ),
        "the mempool slice takes the lock, got {:?}",
        contexts[&bip44_account_0()]
    );
    assert!(
        matches!(contexts[&bip32], TransactionContext::InBlock(_)),
        "the mined slice keeps its block, got {:?}",
        contexts[&bip32]
    );
}

/// A pooled send with change whose lock is late: the block confirms the
/// slice that holds the change, the spend-only sibling is still
/// unconfirmed, and then the lock arrives. The stored row keeps the
/// block, and both slices go out, the mined one with the coin that came
/// back.
#[tokio::test]
async fn should_re_emit_a_partly_mined_send_with_its_block_and_its_change() {
    let (mut ctx, spend) = dual_account_mempool_spend_with_change(1_000_000).await;
    let txid = spend.txid();
    ctx.check_transaction(&spend, in_block(2)).await;
    let mut info = platform_info(ctx.managed_wallet);
    // key-wallet takes the block to every slice, the spend-only one too, so
    // the sibling is put back to unconfirmed here.
    set_slice_context(
        &mut info,
        bip32_account_0(),
        &txid,
        TransactionContext::Mempool,
    );
    let mined = slice_contexts(&info, &txid);
    assert!(
        matches!(mined[&bip44_account_0()], TransactionContext::InBlock(_)),
        "the block confirms the slice with an output: {mined:?}"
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
    assert!(matches!(
        slices[&bip44_account_0()],
        TransactionContext::InBlock(_)
    ));
    assert!(matches!(
        slices[&bip32_account_0()],
        TransactionContext::InstantSend(_)
    ));
    let mined = cs
        .account_records
        .iter()
        .find(|record| record.account_type == bip44_account_0())
        .expect("bip44 slice");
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

/// A lock for a transaction with a chain-locked slice is dropped whole,
/// whichever slice comes first: a chain lock promotes only the slices
/// already in the block, so a sibling can still read unconfirmed.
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

/// A lock that arrives after the chain lock, for a transaction with a
/// slice the chain lock did not reach, changes nothing: that slice alone
/// would replace the stored chain-locked row with one account's
/// unconfirmed share. Holds whether or not the chain-locked slice is
/// pruned from the records.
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
    assert!(
        matches!(
            contexts[&bip32_account_0()],
            TransactionContext::InstantSend(_)
        ),
        "the sibling is still unconfirmed, got {contexts:?}"
    );

    let cs = lock_changeset(ctx.wallet, info, txid, lock).await;

    assert!(cs.records.is_empty(), "the sibling slice is not re-emitted");
    assert!(cs.account_records.is_empty());
    assert!(cs.utxo_credit_verdicts.is_empty());
    assert!(
        cs.instant_locks_for_non_final_records.is_empty(),
        "the chain lock supersedes the lock"
    );
}

/// A contact's watch-only slice never reaches the stored row, so its
/// chain lock says nothing about that row: the wallet's own slices of
/// the same transaction are still re-emitted with the lock.
#[tokio::test]
async fn should_re_emit_own_slices_beside_a_chain_locked_contact_slice() {
    let (mut ctx, spend) = dual_account_mempool_spend().await;
    let txid = spend.txid();
    let xpub = ctx
        .wallet
        .accounts
        .standard_bip32_accounts
        .get(&ChildIndex::ZERO)
        .expect("bip32 account")
        .account_xpub;
    ctx.managed_wallet
        .accounts
        .insert_funds_bearing_account(
            ManagedCoreFundsAccount::from_account(&Account {
                parent_wallet_id: Some(ctx.wallet.wallet_id),
                account_type: contact_external_account(),
                network: Network::Testnet,
                account_xpub: xpub,
                is_watch_only: true,
            })
            .expect("build the contact account"),
        )
        .expect("insert the contact account");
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
    assert!(
        info.core_wallet
            .accounts
            .all_accounts()
            .into_iter()
            .any(|account| account.managed_account_type().is_contact_owned()
                && account.transaction_is_finalized(&txid)),
        "the contact account holds the transaction as finalized"
    );
    let lock = InstantLock::default();
    info.mark_instant_send_utxos(&txid, &lock);

    let cs = lock_changeset(ctx.wallet, info, txid, lock).await;

    assert!(cs.instant_locks_for_non_final_records.contains_key(&txid));
    assert_eq!(cs.account_records.len(), 2, "both own slices");
    assert_eq!(cs.records.len(), 1);
    assert!(
        matches!(cs.records[0].context, TransactionContext::InstantSend(_)),
        "got {:?}",
        cs.records[0].context
    );
}

/// A lock for a transaction the wallet holds as chain-locked changes
/// nothing, whether the chain-locked record is kept or pruned.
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

/// A lock on a send that is in no block yet re-emits the send with its
/// change output and the lock: a persister takes the change coin's lock
/// from that record (the lock changeset adds no coins), so after a
/// restart before the block the coin is still locked.
#[tokio::test]
async fn should_re_emit_the_change_of_an_unmined_send_with_its_lock() {
    let (mut ctx, funding) = single_coin_wallet().await;
    let xpub = ctx.xpub;
    let change_address = ctx
        .managed_wallet
        .first_bip44_managed_account_mut()
        .expect("bip44 managed account")
        .next_change_address(Some(&xpub))
        .expect("a change address");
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
    assert!(sent.is_relevant, "the spend should match");
    let mut info = platform_info(ctx.managed_wallet);
    let lock = InstantLock::default();
    assert!(
        info.mark_instant_send_utxos(&spend.txid(), &lock),
        "the lock rewrites the unmined send"
    );

    let cs = lock_changeset(ctx.wallet, info, spend.txid(), lock).await;

    assert_eq!(cs.account_records.len(), 1, "one account holds the send");
    let slice = &cs.account_records[0];
    assert_eq!(slice.account_type, bip44_account_0());
    assert_eq!(slice.direction, TransactionDirection::Outgoing);
    assert_eq!(slice.input_details.len(), 1, "the wallet's own coin");
    assert!(
        matches!(slice.context, TransactionContext::InstantSend(_)),
        "the slice carries the lock, got {:?}",
        slice.context
    );
    let change: Vec<&OutputDetail> = slice
        .output_details
        .iter()
        .filter(|output| output.role == OutputRole::Change)
        .collect();
    assert_eq!(change.len(), 1, "the change output rides with the slice");
    assert_eq!((change[0].index, change[0].value), (1, CHANGE));
    assert!(
        cs.utxo_credit_verdicts.is_empty(),
        "nothing tells a persister to withhold the change coin"
    );
    assert!(cs.new_utxos.is_empty(), "a lock adds no coins by itself");
}

/// An InstantSend lock for a txid a known wallet never held keeps the
/// lock alone.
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

/// An InstantSend lock for a wallet the manager does not know keeps the
/// lock alone.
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

/// A contact spending an output that a *pre-fix* build already
/// persisted must still clear that stale row, so `derive_spent_utxos`
/// stays deliberately unfiltered. Only the transaction row and the
/// new-TXO projection are suppressed.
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

    assert!(
        cs.records.is_empty(),
        "the contact spending their own coin is not a transaction of ours"
    );
    assert_eq!(
        cs.spent_utxos.len(),
        1,
        "the stale pre-fix TXO must still be removed"
    );
    assert_eq!(cs.spent_utxos[0].outpoint, funding_outpoint());
}
