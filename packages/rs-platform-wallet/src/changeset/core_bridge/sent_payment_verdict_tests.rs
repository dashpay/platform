//! Coverage for the sent-payment verdicts the adapter owns.

use super::*;
use crate::test_support::prelude::*;
use dashcore::{ephemerealdata::instant_lock::InstantLock, BlockHash, Transaction, TxIn, Txid};
use key_wallet::{
    managed_account::transaction_record::TransactionDirection,
    transaction_checking::TransactionType, WalletCoreBalance,
};
use key_wallet_manager::WalletId;

use crate::{
    changeset::traits::PlatformWalletPersistence,
    test_support::NoopTestPersister,
    wallet::identity::{PaymentDirection, PaymentEntry, PaymentStatus},
};

const OWNER: [u8; 32] = [0xAA; 32];
const CONTACT: [u8; 32] = [0xBB; 32];

pub(super) fn owner() -> Identifier {
    Identifier::from(OWNER)
}

pub(super) fn sent_transaction() -> Transaction {
    fixtures::transaction(
        2,
        vec![TxIn {
            previous_output: OutPoint::new(Txid::from_byte_array([0x5f; 32]), 0),
            ..Default::default()
        }],
        Vec::new(),
    )
}

pub(super) async fn wallet_with_payment(
    direction: PaymentDirection,
    status: PaymentStatus,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    String,
) {
    let (wallet_manager, wallet_id, _generation, _signer) = fixtures::funded_bip44().await;
    let txid = sent_transaction().txid().to_string();
    let persister = WalletPersister::new(
        wallet_id,
        Arc::new(NoopTestPersister) as Arc<dyn PlatformWalletPersistence>,
    );
    {
        let mut wm = wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
        info.identity_manager
            .add_identity(
                fixtures::identity(owner(), BTreeMap::new()),
                0,
                wallet_id,
                &persister,
            )
            .unwrap();
        let mut entry = match direction {
            PaymentDirection::Sent => {
                PaymentEntry::new_sent(Identifier::from(CONTACT), 50_000, Some("lunch".into()))
            }
            PaymentDirection::Received => {
                PaymentEntry::new_received(Identifier::from(CONTACT), 50_000, Some("lunch".into()))
            }
        };
        entry.status = status;
        info.identity_manager
            .managed_identity_mut(&owner())
            .unwrap()
            .dashpay_payments_mut()
            .insert(txid.clone(), entry);
    }
    (wallet_manager, wallet_id, txid)
}

pub(super) async fn stored_status(
    wallet_manager: &Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: &WalletId,
    txid: &str,
) -> PaymentStatus {
    let wm = wallet_manager.read().await;
    wm.get_wallet_info(wallet_id)
        .unwrap()
        .identity_manager
        .managed_identity(&owner())
        .unwrap()
        .dashpay()
        .payments
        .get(txid)
        .unwrap()
        .status
}

pub(super) fn sweep_of(wallet_id: WalletId, txid: Txid) -> WalletEvent {
    WalletEvent::TransactionsSwept {
        wallet_id,
        txids: vec![txid],
        superseded_by: Txid::from_byte_array([0x77; 32]),
        winner_block: Some(BlockInfo::new(1_499_050, BlockHash::all_zeros(), 0)),
        released_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}

pub(super) fn chainlocked_reinstatement(wallet_id: WalletId) -> WalletEvent {
    let record = TransactionRecord::new(
        sent_transaction(),
        fixtures::BIP44,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            1_499_060,
            BlockHash::all_zeros(),
            0,
        )),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        -50_000,
    );
    WalletEvent::BlockProcessed {
        wallet_id,
        height: 1_499_060,
        chain_lock: None,
        inserted: Vec::new(),
        updated: vec![record],
        matured: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    }
}

fn only_row(verdicts: &super::PaymentOverlay, txid: &str) -> PaymentEntry {
    assert_eq!(verdicts.len(), 1);
    let rows = verdicts.get(&owner()).unwrap();
    assert_eq!(rows.len(), 1);
    rows.get(txid).unwrap().clone()
}

#[tokio::test]
async fn a_sweep_fails_a_pending_sent_payment() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let event = sweep_of(wallet_id, sent_transaction().txid());

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert_eq!(only_row(&overlay, &txid).status, PaymentStatus::Failed);
    assert_eq!(only_row(&overlay, &txid).memo.as_deref(), Some("lunch"));
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Failed
    );
}

#[tokio::test]
async fn a_sweep_fails_an_already_confirmed_sent_payment() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
    let event = sweep_of(wallet_id, sent_transaction().txid());

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert_eq!(only_row(&overlay, &txid).status, PaymentStatus::Failed);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Failed
    );
}

#[tokio::test]
async fn a_chainlocked_reinstatement_repairs_a_failed_sent_payment() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Failed).await;

    let overlay =
        sent_payment_verdicts(&wallet_manager, &chainlocked_reinstatement(wallet_id)).await;

    assert_eq!(only_row(&overlay, &txid).status, PaymentStatus::Confirmed);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed
    );
}

#[tokio::test]
async fn an_instant_lock_confirms_a_pending_sent_payment() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let event = WalletEvent::TransactionInstantLocked {
        wallet_id,
        txid: sent_transaction().txid(),
        instant_lock: InstantLock::default(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    };

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert_eq!(only_row(&overlay, &txid).status, PaymentStatus::Confirmed);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed
    );
}

#[tokio::test]
async fn a_sweep_never_touches_a_received_payment() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Received, PaymentStatus::Confirmed).await;
    let event = sweep_of(wallet_id, sent_transaction().txid());

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert!(overlay.is_empty());
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed
    );
}

#[tokio::test]
async fn a_verdict_already_reached_emits_no_row() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Failed).await;
    let event = sweep_of(wallet_id, sent_transaction().txid());

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert!(overlay.is_empty());
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Failed
    );
}

#[tokio::test]
async fn a_mempool_sighting_is_not_finality() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Pending).await;
    let record = TransactionRecord::new(
        sent_transaction(),
        fixtures::BIP44,
        TransactionContext::Mempool,
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        -50_000,
    );
    let event = WalletEvent::TransactionDetected {
        wallet_id,
        record: Box::new(record),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert!(overlay.is_empty());
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Pending
    );
}

/// A truncation dropping the block of `removed`, keeping `unconfirmed`
/// as InstantSend-locked mempool transactions.
fn truncation_of(wallet_id: WalletId, removed: Vec<Txid>, unconfirmed: Vec<Txid>) -> WalletEvent {
    WalletEvent::ChainTruncated {
        wallet_id,
        height: 1_499_000,
        txids: removed,
        unconfirmed_txids: unconfirmed,
        restored_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    }
}

/// A payment shown `Confirmed` on the strength of a block the chain no
/// longer has is not confirmed. It is not dead either — the transaction
/// can be mined again — so it goes back to `Pending`, and the block that
/// mines it again confirms it through the ordinary edge.
#[tokio::test]
async fn should_return_a_confirmed_sent_payment_to_pending_when_its_block_is_dropped() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
    let event = truncation_of(wallet_id, vec![sent_transaction().txid()], Vec::new());

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert_eq!(only_row(&overlay, &txid).status, PaymentStatus::Pending);
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Pending
    );

    let mined_again =
        sent_payment_verdicts(&wallet_manager, &chainlocked_reinstatement(wallet_id)).await;
    assert_eq!(
        only_row(&mined_again, &txid).status,
        PaymentStatus::Confirmed
    );
}

/// An InstantSend lock outlives the block: a kept transaction is still
/// final for DashPay display, so its payment does not move.
#[tokio::test]
async fn should_keep_a_sent_payment_confirmed_when_its_dropped_block_left_it_instant_locked() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Confirmed).await;
    let event = truncation_of(wallet_id, Vec::new(), vec![sent_transaction().txid()]);

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert!(overlay.is_empty());
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Confirmed
    );
}

/// A sweep's verdict stands through a truncation: the wallet does not
/// bring a swept transaction back when the block of its winner goes.
#[tokio::test]
async fn should_keep_a_failed_sent_payment_failed_when_a_block_is_dropped() {
    let (wallet_manager, wallet_id, txid) =
        wallet_with_payment(PaymentDirection::Sent, PaymentStatus::Failed).await;
    let event = truncation_of(wallet_id, vec![sent_transaction().txid()], Vec::new());

    let overlay = sent_payment_verdicts(&wallet_manager, &event).await;

    assert!(overlay.is_empty());
    assert_eq!(
        stored_status(&wallet_manager, &wallet_id, &txid).await,
        PaymentStatus::Failed
    );
}

#[test]
fn the_transition_table_admits_exactly_the_five_intended_edges() {
    use SentPaymentEvidence::{Final, Swept, Unmined};
    let expected = [
        ((PaymentStatus::Pending, Swept), Some(PaymentStatus::Failed)),
        (
            (PaymentStatus::Confirmed, Swept),
            Some(PaymentStatus::Failed),
        ),
        ((PaymentStatus::Failed, Swept), None),
        (
            (PaymentStatus::Pending, Final),
            Some(PaymentStatus::Confirmed),
        ),
        (
            (PaymentStatus::Failed, Final),
            Some(PaymentStatus::Confirmed),
        ),
        ((PaymentStatus::Confirmed, Final), None),
        (
            (PaymentStatus::Confirmed, Unmined),
            Some(PaymentStatus::Pending),
        ),
        ((PaymentStatus::Pending, Unmined), None),
        ((PaymentStatus::Failed, Unmined), None),
    ];
    for ((from, evidence), to) in expected {
        assert_eq!(next_sent_payment_status(from, evidence), to);
    }
    assert_eq!(expected.iter().filter(|(_, to)| to.is_some()).count(), 5);
}

#[test]
fn the_matured_bucket_is_not_finality_evidence() {
    let record = TransactionRecord::new(
        sent_transaction(),
        fixtures::BIP44,
        TransactionContext::InChainLockedBlock(BlockInfo::new(
            1_499_060,
            BlockHash::all_zeros(),
            0,
        )),
        TransactionType::Standard,
        TransactionDirection::Outgoing,
        Vec::new(),
        Vec::new(),
        -50_000,
    );
    let event = WalletEvent::BlockProcessed {
        wallet_id: [0x01; 32],
        height: 1_499_060,
        chain_lock: None,
        inserted: Vec::new(),
        updated: Vec::new(),
        matured: vec![record],
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
        addresses_derived: Vec::new(),
        locked_outpoints: Vec::new(),
    };
    assert!(sent_payment_evidence(&event).is_empty());
}
