use crate::test_support::prelude::*;

use arc_swap::ArcSwap;
use dash_spv::EventHandler;
use dashcore::{Address as DashAddress, BlockHash, InstantLock};
use key_wallet::wallet::managed_wallet_info::transaction_building::AccountTypePreference;
use key_wallet::WalletCoreBalance;

use super::*;
use crate::events::WalletEvent;
use crate::test_support::{empty_manager, UnansweredBroadcaster, WalletSigner};
use crate::wallet::core::{core_transaction_builder, SpendObservationHandler};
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

fn in_block() -> TransactionContext {
    TransactionContext::InBlock(BlockInfo::new(7, BlockHash::from([7; 32]), 1_700_000_000))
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

/// A competitor in the mempool can still lose, and one in a block can be replaced with it.
#[tokio::test]
async fn should_keep_the_outcome_unknown_beside_a_competitor_that_can_still_lose() {
    for context in [TransactionContext::Mempool, in_block()] {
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

#[tokio::test]
async fn should_keep_watching_a_transaction_until_its_last_send_ends() {
    let sends = SendsInFlight::default();
    let loser = Txid::from_byte_array([1; 32]);
    let first = sends.watch(loser);
    let second = sends.watch(loser);
    drop(first);

    sends.note_swept(&[loser], WINNER);
    assert_eq!(second.superseded_by(), Some(WINNER));

    drop(second);
    assert_eq!(sends.watch(loser).superseded_by(), None);
}

#[tokio::test]
async fn should_tell_only_the_wallet_that_swept_the_transaction() {
    let manager = empty_manager();
    let swept = manager.seeded_wallet(Network::Testnet, &[1; 64]).await;
    let other = manager.seeded_wallet(Network::Testnet, &[2; 64]).await;
    let wallets = [&swept, &other].map(|wallet| (wallet.wallet_id(), Arc::clone(wallet)));
    let directory = Arc::new(ArcSwap::from_pointee(BTreeMap::from(wallets)));
    let loser = Txid::from_byte_array([1; 32]);
    let sends = [&swept, &other].map(|wallet| wallet.generation().sends_in_flight().watch(loser));

    SpendObservationHandler::new(&directory).on_wallet_event(&WalletEvent::TransactionsSwept {
        wallet_id: swept.wallet_id(),
        txids: vec![loser],
        superseded_by: WINNER,
        winner_block: None,
        released_outpoints: Vec::new(),
        balance: WalletCoreBalance::default(),
        account_balances: BTreeMap::new(),
    });

    assert_eq!(sends.map(|send| send.superseded_by()), [Some(WINNER), None]);
}
