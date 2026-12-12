//! Coverage for the sent-payment verdicts the adapter owns.
//!
//! Nothing else in the wallet writes `PaymentStatus::Failed`, and the
//! two events that prove one — a sweep, and the finality that can undo
//! it — never re-emit once their round is durable. So these pin both
//! terminals, and that the verdict comes back as a ready overlay for the
//! same `store()` round rather than a separate write.

use super::*;
use dashcore::ephemerealdata::instant_lock::InstantLock;
use dashcore::{BlockHash, Transaction, TxIn, Txid};
use dpp::identity::{Identity, IdentityV0};
use dpp::prelude::Identifier;
use key_wallet::account::account_type::StandardAccountType;
use key_wallet::managed_account::transaction_record::TransactionDirection;
use key_wallet::transaction_checking::{BlockInfo, TransactionType};
use key_wallet::{ChildIndex, WalletCoreBalance};

use crate::changeset::traits::PlatformWalletPersistence;
use crate::test_support::{funded_wallet_manager, NoopTestPersister};
use crate::wallet::identity::{PaymentDirection, PaymentEntry, PaymentStatus};
use crate::wallet::persister::WalletPersister;

const OWNER: [u8; 32] = [0xAA; 32];
const CONTACT: [u8; 32] = [0xBB; 32];

pub(super) fn owner() -> Identifier {
    Identifier::from(OWNER)
}

/// The spend whose payment entry every test below flips. A real
/// `Transaction` rather than a bare txid, so the record used as finality
/// evidence and the entry agree on the same key.
pub(super) fn sent_transaction() -> Transaction {
    Transaction {
        version: 2,
        lock_time: 0,
        input: vec![TxIn {
            previous_output: OutPoint::new(Txid::from_byte_array([0x5f; 32]), 0),
            ..Default::default()
        }],
        output: Vec::new(),
        special_transaction_payload: None,
    }
}

/// A wallet holding one identity with a single `Sent` payment at
/// `status`, keyed by `sent_transaction()`'s txid.
pub(super) async fn wallet_with_payment(
    direction: PaymentDirection,
    status: PaymentStatus,
) -> (
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
    String,
) {
    let (wallet_manager, wallet_id, _generation, _signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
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
                Identity::V0(IdentityV0 {
                    id: owner(),
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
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
        // The replay accessor: seeding through the live writer would run
        // its own persist round, which is the very thing under test.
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

/// A `BlockProcessed` re-emitting the spend as chain-locked — the
/// evidence that reinstates a transaction a sweep removed.
pub(super) fn chainlocked_reinstatement(wallet_id: WalletId) -> WalletEvent {
    let record = TransactionRecord::new(
        sent_transaction(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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

/// One row, so a test can assert the overlay is exactly the verdict and
/// not a replay of the identity's whole payment history — and that it is
/// the ONLY thing the round carries about the identity. A whole
/// `IdentityEntry` alongside it is precisely the lost-update hazard the
/// adapter must not reintroduce (dashpay/platform#4651).
fn only_row(verdicts: &super::PaymentOverlay, txid: &str) -> PaymentEntry {
    assert_eq!(verdicts.len(), 1, "exactly one identity: {verdicts:?}");
    let rows = verdicts.get(&owner()).unwrap();
    assert_eq!(rows.len(), 1, "exactly one row: {rows:?}");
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
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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

#[test]
fn the_transition_table_admits_exactly_the_four_intended_edges() {
    use SentPaymentEvidence::{Final, Swept};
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
    ];
    for ((from, evidence), to) in expected {
        assert_eq!(
            next_sent_payment_status(from, evidence),
            to,
            "{from:?} + {evidence:?}"
        );
    }
    assert_eq!(expected.iter().filter(|(_, to)| to.is_some()).count(), 4);
}

#[test]
fn the_matured_bucket_is_not_finality_evidence() {
    let record = TransactionRecord::new(
        sent_transaction(),
        AccountType::Standard {
            index: ChildIndex::ZERO,
            standard_account_type: StandardAccountType::BIP44Account,
        },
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
