use crate::test_support::prelude::*;

use dashcore::{Address as DashAddress, BlockHash, InstantLock, TxIn};
use futures::FutureExt;
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;

use super::*;
use crate::test_support::{UnansweredBroadcaster, WalletSigner};
use crate::wallet::core::core_transaction_builder;
use crate::SignedCoreTransaction;

const WINNER: Txid = Txid::from_byte_array([0xee; 32]);

/// A wallet with one coin, whose sends nobody answers.
struct Payer {
    core: CoreWallet<UnansweredBroadcaster>,
    signer: WalletSigner,
}

impl Payer {
    async fn new() -> Self {
        let (wallets, wallet_id, generation, signer) = fixtures::funded_bip44().await;
        let core = CoreWallet::new(
            fixtures::mock_sdk(),
            wallets,
            wallet_id,
            Arc::new(UnansweredBroadcaster::default()),
            generation,
        );
        Self { core, signer }
    }

    /// Sign a payment. Fails while an earlier one holds the coin.
    async fn pay(&self) -> WalletResult<SignedCoreTransaction> {
        let builder = core_transaction_builder()
            .add_output(&DashAddress::dummy(Network::Testnet, 42), 1_000_000);
        self.core
            .finalize_transaction(builder, &[AccountTypePreference::BIP44], 0, &self.signer)
            .await
    }

    async fn sees(&self, transaction: Transaction, context: TransactionContext) {
        see(&self.core, transaction, context).await;
    }
}

async fn see(
    core: &CoreWallet<UnansweredBroadcaster>,
    transaction: Transaction,
    context: TransactionContext,
) {
    let mut info = core.write_info().await.unwrap();
    fixtures::see_transaction(&mut info.core_wallet, transaction, context);
}

/// Another transaction that spends what `payment` spends.
fn competitor(payment: &Transaction) -> Transaction {
    fixtures::transaction(2, payment.input.clone(), Vec::new())
}

fn locked() -> TransactionContext {
    TransactionContext::InstantSend(InstantLock::default())
}

fn block() -> BlockInfo {
    BlockInfo::new(7, BlockHash::from([7; 32]), 1_700_000_000)
}

fn in_block() -> TransactionContext {
    TransactionContext::InBlock(block())
}

#[track_caller]
fn assert_superseded(sent: WalletResult<Txid>, payment: &Transaction, winner: Txid) {
    assert_matches!(
        sent,
        Err(PlatformWalletError::TransactionSuperseded { txid, by })
            if txid == payment.txid() && by == winner
    );
}

#[tokio::test]
async fn should_free_the_coin_of_a_send_whose_transaction_is_swept_while_it_waits() {
    let payer = Payer::new().await;
    let payment = payer.pay().await.unwrap();
    let generation = payer.core.generation();
    payer.core.broadcaster.sweep_meanwhile(generation, WINNER);

    let sent = payer.core.broadcast_finalized_transaction(&payment).await;

    assert_superseded(sent, payment.transaction(), WINNER);
    payer.pay().await.unwrap();
    assert!(generation.sends_in_flight().lock().is_empty());
}

#[tokio::test]
async fn should_free_the_coin_of_a_send_whose_competitor_is_locked_while_it_waits() {
    let payer = Payer::new().await;
    let payment = payer.pay().await.unwrap();
    let core = payer.core.clone();
    payer.core.broadcaster.meanwhile(move |sent| async move {
        see(&core, competitor(&sent), locked()).await;
    });

    let sent = payer.core.broadcast_finalized_transaction(&payment).await;

    let winner = competitor(payment.transaction()).txid();
    assert_superseded(sent, payment.transaction(), winner);
    payer.pay().await.unwrap();
}

/// A payment signed before the wallet saw the winner, a block included: its record no longer says
/// that it was locked.
#[tokio::test]
async fn should_not_send_a_transaction_that_already_lost() {
    for mined in [false, true] {
        let payer = Payer::new().await;
        let payment = payer.pay().await.unwrap();
        let winner = competitor(payment.transaction());
        let txid = winner.txid();
        if mined {
            payer.sees(winner, in_block()).await;
            let mut info = payer.core.write_info().await.unwrap();
            info.core_wallet
                .mark_instant_send_utxos(&txid, &InstantLock::default());
        } else {
            payer.sees(winner, locked()).await;
        }

        let sent = payer.core.broadcast_finalized_transaction(&payment).await;

        assert_superseded(sent, payment.transaction(), txid);
        assert_eq!(payer.core.broadcaster.sent(), 0, "mined={mined}");
        payer.pay().await.unwrap();
    }
}

/// A competitor in the mempool can still lose, and one in a block can be replaced with it. The
/// ChainLock mark goes by height alone, so on a restored record it can be about a replaced block.
#[tokio::test]
async fn should_keep_the_outcome_unknown_beside_a_competitor_that_can_still_lose() {
    let chain_locked = TransactionContext::InChainLockedBlock(block());
    for context in [TransactionContext::Mempool, in_block(), chain_locked] {
        let payer = Payer::new().await;
        let payment = payer.pay().await.unwrap();
        payer.sees(competitor(payment.transaction()), context).await;

        let sent = payer.core.broadcast_finalized_transaction(&payment).await;

        assert_matches!(
            sent,
            Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
        );
        assert_eq!(payer.core.broadcaster.sent(), 1);
        payer.pay().await.unwrap_err();
    }
}

#[tokio::test]
async fn should_not_call_a_settled_transaction_superseded() {
    let payer = Payer::new().await;
    let payment = payer.pay().await.unwrap();
    payer.sees(payment.transaction().clone(), in_block()).await;
    payer
        .sees(competitor(payment.transaction()), locked())
        .await;
    let generation = payer.core.generation();
    payer.core.broadcaster.sweep_meanwhile(generation, WINNER);

    let sent = payer.core.broadcast_finalized_transaction(&payment).await;

    assert_matches!(
        sent,
        Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
    );
}

/// The wallet sweeps for a winner in a block as well, but that block can still be replaced.
#[tokio::test]
async fn should_count_a_sweep_only_when_its_winner_is_locked() {
    for (context, final_winner) in [(locked(), true), (in_block(), false)] {
        let payer = Payer::new().await;
        let payment = payer.pay().await.unwrap();
        let core = payer.core.clone();
        payer.core.broadcaster.meanwhile(move |sent| async move {
            let ledger = core.ledger();
            fixtures::observe(ledger, &sent, TransactionContext::Mempool).await;
            fixtures::observe(ledger, &competitor(&sent), context).await;
            let info = core.read_info().await.unwrap();
            let history = info.core_wallet.transaction_history();
            assert!(history.iter().all(|record| record.txid != sent.txid()));
        });

        let sent = payer.core.broadcast_finalized_transaction(&payment).await;

        if final_winner {
            let winner = competitor(payment.transaction()).txid();
            assert_superseded(sent, payment.transaction(), winner);
        } else {
            assert_matches!(
                sent,
                Err(PlatformWalletError::TransactionBroadcastUnconfirmed(_))
            );
        }
    }
}

/// The child shares no input with the winner, so only the sweep says that it lost. An earlier send
/// had the wallet record it: only a watch from before the sweep sees that.
#[tokio::test]
async fn should_count_the_sweep_of_a_child_of_the_loser() {
    let payer = Payer::new().await;
    let parent = payer.pay().await.unwrap().transaction().clone();
    let ledger = payer.core.ledger();
    fixtures::observe(ledger, &parent, TransactionContext::Mempool).await;
    let change = {
        let info = payer.core.read_info().await.unwrap();
        let mut coins = info.core_wallet.utxos().into_iter();
        coins
            .find(|coin| coin.outpoint.txid == parent.txid())
            .unwrap()
            .outpoint
    };
    let spend = TxIn {
        previous_output: change,
        ..Default::default()
    };
    let child = fixtures::transaction(2, vec![spend], Vec::new());
    let sends = payer.core.generation().sends_in_flight();
    let _watched = sends.watch(&child);
    fixtures::observe(ledger, &child, TransactionContext::Mempool).await;
    let winner = competitor(&parent);
    fixtures::observe(ledger, &winner, locked()).await;

    let sent = payer.core.send(&child).await;

    assert_matches!(
        sent,
        Err(BroadcastError::Superseded { txid, by })
            if txid == child.txid() && by == winner.txid()
    );
    assert_eq!(payer.core.broadcaster.sent(), 0);
}

/// key-wallet reports no sweep for a lock on a transaction it already holds, nor any change when
/// that transaction is in a block, and drops the record of the winner once a ChainLock covers its
/// block.
#[tokio::test]
async fn should_remember_a_locked_winner_whose_record_is_gone() {
    for seen in [TransactionContext::Mempool, in_block()] {
        let payer = Payer::new().await;
        let payment = payer.pay().await.unwrap();
        let core = payer.core.clone();
        payer.core.broadcaster.meanwhile(move |sent| async move {
            let winner = competitor(&sent);
            fixtures::observe(core.ledger(), &winner, seen).await;
            let mut info = core.write_info().await.unwrap();
            info.mark_instant_send_utxos(&winner.txid(), &InstantLock::default());
            for mut account in info.core_wallet.accounts.all_accounts_mut() {
                account.transactions_mut().remove(&winner.txid());
            }
        });

        let sent = payer.core.broadcast_finalized_transaction(&payment).await;

        let winner = competitor(payment.transaction()).txid();
        assert_superseded(sent, payment.transaction(), winner);
    }
}

#[tokio::test]
async fn should_watch_a_transaction_until_its_last_watch_ends() {
    let sends = Arc::<SendsInFlight>::default();
    let loser = fixtures::transaction(2, Vec::new(), Vec::new());
    let first = sends.watch(&loser);
    let second = sends.watch(&loser);
    drop(first);

    sends.note_swept(&[loser.txid()], WINNER);
    assert_eq!(second.superseded_by(), Some(WINNER));

    drop(second);
    assert_eq!(sends.watch(&loser).superseded_by(), None);
}

#[tokio::test]
async fn should_forget_a_send_that_is_cancelled_while_it_waits() {
    let payer = Payer::new().await;
    let payment = payer.pay().await.unwrap();
    let sends = Arc::clone(payer.core.generation().sends_in_flight());
    let during = Arc::clone(&sends);
    payer.core.broadcaster.meanwhile(move |sent| async move {
        assert!(during.lock().contains_key(&sent.txid()));
        std::future::pending().await
    });

    let sending = payer.core.send(payment.transaction());
    assert!(sending.now_or_never().is_none());

    assert_eq!(payer.core.broadcaster.sent(), 1);
    assert!(sends.lock().is_empty());
}
