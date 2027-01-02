//! The payment entry a send to a contact leaves, by what the network answered.

use super::*;
use crate::{broadcaster::BroadcastError, wallet::identity::types::dashpay::PaymentDirection};
use key_wallet::transaction_checking::WalletTransactionChecker;
use tokio::sync::RwLock;

const AMOUNT: u64 = 50_000;
const COIN: u8 = 0xA7;

/// The two ways to pay a contact.
#[derive(Debug, Clone, Copy)]
enum Way {
    OneStep,
    Prepared,
}

const WAYS: [Way; 2] = [Way::OneStep, Way::Prepared];

/// Gives the transaction to the wallet before it answers, as the SPV client does.
struct RecordingInWallet {
    wallets: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    /// What a sync had made of the payment by then.
    from_history: Option<(WalletId, Identifier, PaymentEntry)>,
    /// How the chain has another transaction that took the coin by then, if it does.
    lost_to_rival: Option<TransactionContext>,
    accepts: bool,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for RecordingInWallet {
    async fn broadcast(
        &self,
        transaction: &dashcore::Transaction,
    ) -> Result<dashcore::Txid, BroadcastError> {
        let txid = transaction.txid();
        let mut wallets = self.wallets.write().await;
        let found = wallets
            .check_transaction_in_all_wallets(transaction, TransactionContext::Mempool, true, true)
            .await;
        assert!(found.is_new_transaction);
        if let Some((wallet_id, owner, entry)) = self.from_history.clone() {
            wallets
                .info_mut(&wallet_id)
                .managed_mut(&owner)
                .dashpay_payments_mut()
                .insert(txid.to_string(), entry);
        }
        if let Some(seen) = self.lost_to_rival.clone() {
            wallets
                .check_transaction_in_all_wallets(&rival_of(transaction), seen, true, true)
                .await;
        }
        if self.accepts {
            return Ok(txid);
        }
        Err(BroadcastError::MaybeSent {
            reason: "nobody answered".to_string(),
        })
    }
}

impl FundedSender {
    fn recording(&self, accepts: bool) -> RecordingInWallet {
        RecordingInWallet {
            wallets: Arc::clone(&self.wallet.identity().core.wallet_manager),
            from_history: None,
            lost_to_rival: None,
            accepts,
        }
    }

    /// Pay the contact [`AMOUNT`] with the memo "rent".
    async fn pay(
        &self,
        broadcaster: impl TransactionBroadcaster,
        way: Way,
    ) -> WalletResult<(dashcore::Txid, PaymentEntry)> {
        let sending = with_identity_broadcaster(self.wallet.identity(), broadcaster);
        let dashpay = sending.dashpay();
        let memo = Some("rent".to_string());
        let (owner, contact) = (&self.owner_id, &self.contact_id);
        let (signer, provider) = (&self.signer, &self.provider);
        let sent = match way {
            Way::OneStep => {
                dashpay
                    .send_payment(owner, contact, AMOUNT, memo, signer, provider)
                    .await
            }
            Way::Prepared => {
                let prepared = dashpay
                    .prepare_payment(
                        &sending.core,
                        owner,
                        contact,
                        AMOUNT,
                        memo,
                        signer,
                        provider,
                    )
                    .await
                    .unwrap();
                dashpay.send_prepared_payment(prepared).await
            }
        };
        sent.map(|(txid, entry, _)| (txid, entry))
    }

    /// Pay with no answer from the network, and return the transaction the wallet recorded.
    async fn pay_unanswered(&self, way: Way) -> dashcore::Transaction {
        let unanswered = self.pay(self.recording(false), way).await;
        assert_matches!(
            unanswered,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        );
        let wm = self.wallet.identity().core.wallet_manager.read().await;
        let history = wm.info(&self.wallet_id).core_wallet.transaction_history();
        history[0].transaction.clone()
    }

    async fn entries(&self) -> BTreeMap<String, PaymentEntry> {
        let wm = self.wallet.identity().core.wallet_manager.read().await;
        let owner = wm.info(&self.wallet_id).managed(&self.owner_id);
        owner.dashpay().payments.clone()
    }

    /// The entries as the store has them after every round so far.
    fn stored_entries(&self) -> BTreeMap<String, PaymentEntry> {
        let stores = self.persister.stores.lock().unwrap();
        stores
            .iter()
            .filter_map(|(_, round)| round.dashpay_payments_overlay.as_ref())
            .filter_map(|overlay| overlay.get(&self.owner_id))
            .flat_map(Clone::clone)
            .collect()
    }

    /// The one payment, as memory and the store both have it.
    async fn only_entry(&self, txid: dashcore::Txid) -> PaymentEntry {
        let entries = self.entries().await;
        assert_eq!(entries, self.stored_entries());
        assert_eq!(entries.keys().collect::<Vec<_>>(), [&txid.to_string()]);
        entries[&txid.to_string()].clone()
    }

    fn sent_entry(&self, status: PaymentStatus) -> PaymentEntry {
        PaymentEntry {
            status,
            ..PaymentEntry::new_sent(self.contact_id, AMOUNT, Some("rent".to_string()))
        }
    }

    /// The chain has `transaction` in a final block. What the wallet makes of that, as its events.
    async fn mine(&self, transaction: &dashcore::Transaction) -> Vec<WalletEvent> {
        let mut wm = self.wallet.identity().core.wallet_manager.write().await;
        let (wallet, info) = wm.get_wallet_mut_and_info_mut(&self.wallet_id).unwrap();
        let block = BlockInfo::new(200, BlockHash::all_zeros(), 1_700_000_000);
        let found = info
            .core_wallet
            .check_core_transaction(
                transaction,
                TransactionContext::InChainLockedBlock(block),
                wallet,
                true,
                true,
            )
            .await;
        assert!(found.is_relevant);
        vec![
            WalletEvent::TransactionsSwept {
                wallet_id: self.wallet_id,
                txids: found.swept_transactions,
                superseded_by: transaction.txid(),
                winner_block: Some(block),
                released_outpoints: found.released_outpoints,
                balance: WalletCoreBalance::default(),
                account_balances: BTreeMap::new(),
            },
            WalletEvent::BlockProcessed {
                wallet_id: self.wallet_id,
                height: 200,
                chain_lock: None,
                inserted: found.new_records,
                updated: found.updated_records,
                matured: Vec::new(),
                balance: WalletCoreBalance::default(),
                account_balances: BTreeMap::new(),
                addresses_derived: Vec::new(),
                locked_outpoints: Vec::new(),
            },
        ]
    }

    /// The status the events of a block leave the payment with.
    async fn status_after(&self, events: &[WalletEvent], txid: dashcore::Txid) -> PaymentStatus {
        for event in events {
            sent_payment_verdicts(&self.wallet.identity().core.wallet_manager, event).await;
        }
        self.entries().await[&txid.to_string()].status
    }
}

/// A transaction that pays the contact with the sender's only coin, in the place of the payment.
fn rival_of(transaction: &dashcore::Transaction) -> dashcore::Transaction {
    let mut rival = transaction.clone();
    rival.output.truncate(1);
    rival.output[0].value = AMOUNT / 2;
    rival
}

#[tokio::test]
async fn should_record_a_payment_that_may_have_been_sent() {
    for way in WAYS {
        let sender = FundedSender::new(COIN).await;
        let payment = sender.pay_unanswered(way).await;
        assert_eq!(
            sender.only_entry(payment.txid()).await,
            sender.sent_entry(PaymentStatus::Pending),
            "{way:?}"
        );
    }
}

/// Nothing can tell later what became of it, so its entry would stay pending for good.
#[tokio::test]
async fn should_record_nothing_for_a_payment_the_wallet_has_no_trace_of() {
    for way in WAYS {
        let sender = FundedSender::new(COIN).await;
        assert_matches!(
            sender.pay(MaybeSentBroadcaster, way).await,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        );
        assert_eq!(sender.entries().await, BTreeMap::new(), "{way:?}");
        assert_eq!(sender.stored_entries(), BTreeMap::new(), "{way:?}");
    }
}

#[tokio::test]
async fn should_record_nothing_for_a_payment_that_was_not_sent() {
    for way in WAYS {
        let sender = FundedSender::new(COIN).await;
        assert_matches!(
            sender.pay(RejectingBroadcaster, way).await,
            Err(PlatformWalletError::TransactionBroadcast(_))
        );
        let lost = UnansweredBroadcaster::default();
        let winner = dashcore::Txid::from_byte_array([0xEE; 32]);
        lost.sweep_meanwhile(sender.wallet.core().generation(), winner);
        assert_matches!(
            sender.pay(lost, way).await,
            Err(PlatformWalletError::TransactionSuperseded { .. })
        );
        assert_eq!(sender.entries().await, BTreeMap::new(), "{way:?}");
        assert_eq!(sender.stored_entries(), BTreeMap::new(), "{way:?}");
    }
}

/// The wait for an answer is longer than the pause between two syncs, and a sync rebuilds the
/// entry from the transaction, without the memo.
#[tokio::test]
async fn should_add_the_memo_to_an_entry_a_sync_made_and_keep_its_status() {
    for way in WAYS {
        for accepts in [false, true] {
            for status in [PaymentStatus::Confirmed, PaymentStatus::Failed] {
                let sender = FundedSender::new(COIN).await;
                let mut network = sender.recording(accepts);
                let rebuilt = PaymentEntry {
                    memo: None,
                    ..sender.sent_entry(status)
                };
                network.from_history = Some((sender.wallet_id, sender.owner_id, rebuilt));

                let answer = sender.pay(network, way).await;

                let returned = answer.ok().map(|(_, entry)| entry);
                assert_eq!(returned, accepts.then(|| sender.sent_entry(status)));
                let entries = sender.entries().await;
                assert_eq!(
                    entries.values().collect::<Vec<_>>(),
                    [&sender.sent_entry(status)],
                    "{way:?}, accepted: {accepts}"
                );
                assert_eq!(entries, sender.stored_entries());
            }
        }
    }
}

/// The wallet drops a payment that lost, but the entry a sync made of it stays.
#[tokio::test]
async fn should_add_the_memo_to_the_entry_of_a_payment_that_lost_meanwhile() {
    let block = BlockInfo::new(200, BlockHash::all_zeros(), 1_700_000_000);
    let in_block = TransactionContext::InChainLockedBlock(block);
    let locked = TransactionContext::InstantSend(dashcore::InstantLock::default());
    for way in WAYS {
        for (seen, known_lost) in [(in_block.clone(), false), (locked.clone(), true)] {
            let sender = FundedSender::new(COIN).await;
            let mut network = sender.recording(false);
            let rebuilt = PaymentEntry {
                memo: None,
                ..sender.sent_entry(PaymentStatus::Failed)
            };
            network.from_history = Some((sender.wallet_id, sender.owner_id, rebuilt));
            network.lost_to_rival = Some(seen);

            let answer = sender.pay(network, way).await;

            match answer {
                Err(PlatformWalletError::TransactionSuperseded { .. }) => assert!(known_lost),
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_)) => {
                    assert!(!known_lost)
                }
                other => panic!("{other:?}"),
            }
            let entries = sender.entries().await;
            assert_eq!(
                entries.values().collect::<Vec<_>>(),
                [&sender.sent_entry(PaymentStatus::Failed)],
                "{way:?}, known lost: {known_lost}"
            );
            assert_eq!(entries, sender.stored_entries());
        }
    }
}

#[tokio::test]
async fn should_fail_an_unanswered_payment_that_loses_later() {
    let sender = FundedSender::new(COIN).await;
    let payment = sender.pay_unanswered(Way::Prepared).await;

    let events = sender.mine(&rival_of(&payment)).await;

    let status = sender.status_after(&events, payment.txid()).await;
    assert_eq!(status, PaymentStatus::Failed);
}

#[tokio::test]
async fn should_confirm_an_unanswered_payment_once_a_block_has_it() {
    let sender = FundedSender::new(COIN).await;
    let payment = sender.pay_unanswered(Way::Prepared).await;

    let events = sender.mine(&payment).await;

    let status = sender.status_after(&events, payment.txid()).await;
    assert_eq!(status, PaymentStatus::Confirmed);
}

/// A start that gives a payment up, for its age or for a coin it misses, leaves the wallet without
/// the transaction and the history as it was. The network can still have the payment.
#[tokio::test]
async fn should_confirm_a_payment_that_a_start_gave_up_once_a_block_has_it() {
    let sender = FundedSender::new(COIN).await;
    let wallets = &sender.wallet.identity().core.wallet_manager;
    let without_it = wallets
        .read()
        .await
        .info(&sender.wallet_id)
        .core_wallet
        .clone();
    let payment = sender.pay_unanswered(Way::Prepared).await;
    wallets
        .write()
        .await
        .info_mut(&sender.wallet_id)
        .core_wallet = without_it;

    let events = sender.mine(&payment).await;

    let status = sender.status_after(&events, payment.txid()).await;
    assert_eq!(status, PaymentStatus::Confirmed);
}

#[tokio::test]
async fn should_store_the_entry_later_when_the_store_refuses_it_for_now() {
    for way in WAYS {
        let sender = FundedSender::new(COIN).await;
        *sender.persister.fail_payment_records.lock().unwrap() = true;
        let payment = sender.pay_unanswered(way).await;
        assert_eq!(sender.stored_entries(), BTreeMap::new());

        *sender.persister.fail_payment_records.lock().unwrap() = false;
        sender.wallet.flush_persist().unwrap();

        assert_eq!(
            sender.only_entry(payment.txid()).await,
            sender.sent_entry(PaymentStatus::Pending),
            "{way:?}"
        );
    }
}

/// The store cannot list its transactions, as on Android, so no sync rebuilds a missing entry.
#[tokio::test]
async fn should_confirm_from_the_stored_record_where_the_store_lists_no_transactions() {
    let sender = FundedSender::new(COIN).await;
    assert!(!*sender.persister.lists_core_records.lock().unwrap());
    let payment = sender.pay_unanswered(Way::OneStep).await;
    let iw = sender.wallet.identity();
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 0);

    // No event tells of the block: the app was not running.
    let events = sender.mine(&payment).await;
    let Some(WalletEvent::BlockProcessed { updated, .. }) = events.last() else {
        panic!("a block was processed");
    };
    let record = updated[0].clone();
    let records = &sender.persister.core_records;
    records.lock().unwrap().insert(record.txid, record);

    assert_eq!(reconcile_history(iw).await, 0);
    assert_eq!(iw.dashpay().reconcile_sent_payments().await.unwrap(), 1);
    assert_eq!(
        sender.only_entry(payment.txid()).await,
        sender.sent_entry(PaymentStatus::Confirmed)
    );
}

#[tokio::test]
async fn should_replace_a_received_entry_under_the_same_transaction() {
    let sender = FundedSender::new(COIN).await;
    let mut network = sender.recording(true);
    let received = PaymentEntry::new_received(sender.contact_id, 1, None);
    network.from_history = Some((sender.wallet_id, sender.owner_id, received));

    let (txid, _) = sender.pay(network, Way::OneStep).await.unwrap();

    let entry = sender.only_entry(txid).await;
    assert_eq!(entry.direction, PaymentDirection::Sent);
    assert_eq!(entry.status, PaymentStatus::Pending);
}
