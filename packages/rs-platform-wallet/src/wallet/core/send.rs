//! The one place that hands a Core transaction to the network.
//!
//! The network does not say no: a transaction nobody accepts ends as
//! [`BroadcastError::MaybeSent`], like one whose acceptance was not seen. The wallet can still know
//! that its transaction lost, from what it saw on the chain itself, and [`send`] turns the unknown
//! outcome into [`BroadcastError::Superseded`] then. What a node answers is never that proof.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::wallet::ledger::WalletLedger;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::CoreWallet;

/// The transactions one wallet registration sends or is about to send, by txid, and the transaction
/// that won over each meanwhile.
///
/// The wallet does not keep that proof: a sweep removes the loser and names the winner only while it
/// runs, and the record of a locked winner goes once a ChainLock covers its block. So the wallet
/// notes the winner here as it learns of it, under its own lock.
///
/// Watch a transaction from before the wallet records it, or a sweep in between is missed. For most
/// sends that is [`send`] itself, because the wallet records a transaction only once it is sent. One
/// that is recorded already, by a load or by an earlier send, is watched by the caller.
#[derive(Debug, Default)]
pub(crate) struct SendsInFlight(Mutex<HashMap<Txid, SendInFlight>>);

#[derive(Debug, Default)]
struct SendInFlight {
    /// How many [`WatchedSend`]s share the entry.
    watched: usize,
    inputs: HashSet<OutPoint>,
    superseded_by: Option<Txid>,
}

impl SendsInFlight {
    fn lock(&self) -> MutexGuard<'_, HashMap<Txid, SendInFlight>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn watch(self: &Arc<Self>, transaction: &Transaction) -> WatchedSend {
        let txid = transaction.txid();
        let mut sends = self.lock();
        let send = sends.entry(txid).or_insert_with(|| SendInFlight {
            inputs: inputs(transaction).collect(),
            ..Default::default()
        });
        send.watched += 1;
        WatchedSend {
            sends: Arc::clone(self),
            txid,
        }
    }

    /// The wallet removed `swept`, because `superseded_by` won over them.
    pub(crate) fn note_swept(&self, swept: &[Txid], superseded_by: Txid) {
        let mut sends = self.lock();
        for txid in swept {
            if let Some(send) = sends.get_mut(txid) {
                send.superseded_by = Some(superseded_by);
            }
        }
    }

    /// `winner` is InstantSend-locked, so nothing else that spends one of its inputs can confirm.
    pub(crate) fn note_locked(&self, winner: &Transaction) {
        let superseded_by = winner.txid();
        for (txid, send) in self.lock().iter_mut() {
            let contested = || inputs(winner).any(|input| send.inputs.contains(&input));
            if *txid != superseded_by && contested() {
                send.superseded_by = Some(superseded_by);
            }
        }
    }
}

fn inputs(transaction: &Transaction) -> impl Iterator<Item = OutPoint> + '_ {
    transaction.input.iter().map(|input| input.previous_output)
}

/// A transaction in [`SendsInFlight`]. Its entry goes with the last one of these, also when the send
/// is cancelled.
#[derive(Debug)]
pub(crate) struct WatchedSend {
    sends: Arc<SendsInFlight>,
    txid: Txid,
}

impl WatchedSend {
    fn superseded_by(&self) -> Option<Txid> {
        self.sends.lock().get(&self.txid)?.superseded_by
    }
}

impl Drop for WatchedSend {
    fn drop(&mut self) {
        let mut sends = self.sends.lock();
        if let Some(send) = sends.get_mut(&self.txid) {
            send.watched -= 1;
            if send.watched == 0 {
                sends.remove(&self.txid);
            }
        }
    }
}

/// Send `transaction` for the registration `ledger` belongs to. [`CoreWallet::send`] with the parts
/// it needs, for a caller that must not keep the whole wallet alive.
///
/// The wallet is asked before the send too. Coin selection does not ask it: selection reads coins,
/// not the transactions that spend them, and a transaction signed earlier chose its coins before
/// the winner was seen. The question before the send can go once key-wallet stops offering such a
/// coin (<https://github.com/dashpay/rust-dashcore/issues/1548>).
pub(crate) async fn send<B: TransactionBroadcaster + ?Sized>(
    ledger: &WalletLedger,
    broadcaster: &B,
    transaction: &Transaction,
) -> Result<Txid, BroadcastError> {
    let txid = transaction.txid();
    let watched = ledger
        .registration()
        .map(|generation| generation.sends_in_flight().watch(transaction));
    let winner = || winner_over(ledger, transaction, watched.as_ref());
    if let Some(by) = winner().await {
        return Err(BroadcastError::Superseded { txid, by });
    }
    let unknown = match broadcaster.broadcast(transaction).await {
        Err(unknown @ BroadcastError::MaybeSent { .. }) => unknown,
        known => return known,
    };
    match winner().await {
        Some(by) => Err(BroadcastError::Superseded { txid, by }),
        None => Err(unknown),
    }
}

/// The transaction that provably won over `transaction`: the one noted for it while it was
/// `watched`, or one the wallet holds that spends an input of it and is InstantSend-locked.
///
/// A sweep counts even when its winner is only in a block: the wallet has already removed
/// `transaction` and given back the coins the winner did not take, so an unknown outcome would be
/// about a payment it no longer holds.
///
/// Without a sweep, a competitor that is only in the mempool or in a block proves nothing: the block
/// can still be replaced. One marked ChainLocked does not either: key-wallet sets the mark by height, without a
/// look at the block, which may have been replaced while the wallet was offline. By default the
/// wallet drops a record it marks so, and the ones it holds were restored by the host. Nor does any
/// competitor of a transaction that is itself settled. `None` also when the registration is gone.
async fn winner_over(
    ledger: &WalletLedger,
    transaction: &Transaction,
    watched: Option<&WatchedSend>,
) -> Option<Txid> {
    let info = ledger.read().await.ok()?;
    if info.core_wallet.transaction_is_settled(&transaction.txid()) {
        return None;
    }
    watched
        .and_then(WatchedSend::superseded_by)
        .or_else(|| locked_competitor(&info, transaction))
}

fn locked_competitor(info: &PlatformWalletInfo, transaction: &Transaction) -> Option<Txid> {
    let txid = transaction.txid();
    let contested: HashSet<OutPoint> = inputs(transaction).collect();
    let locked = info.core_wallet.instant_send_locks();
    info.core_wallet
        .transaction_history()
        .into_iter()
        // A record in a block no longer says that it was locked; the set of locks does.
        .filter(|record| {
            matches!(record.context, TransactionContext::InstantSend(_))
                || locked.contains(&record.txid)
        })
        .filter(|record| record.txid != txid)
        .find(|record| inputs(&record.transaction).any(|input| contested.contains(&input)))
        .map(|record| record.txid)
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// Send `transaction` to the network. Every send of this wallet goes through here, or through
    /// [`send`] itself.
    ///
    /// Fails with [`BroadcastError::Superseded`] when the wallet has proof that another transaction
    /// won an input of this one, whether it learned that before the send or while it waited.
    ///
    /// Reads the wallet, so the caller must not hold its lock.
    pub(crate) async fn send(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        send(self.ledger(), self.broadcaster.as_ref(), transaction).await
    }
}

#[cfg(test)]
mod tests;
