//! The one place that hands a Core transaction to the network.
//!
//! The network does not say no: a transaction nobody accepts ends as
//! [`BroadcastError::MaybeSent`], like one whose acceptance was not seen. The wallet can still know
//! that its transaction lost, from what it saw on the chain itself, and [`send`] turns the unknown
//! outcome into [`BroadcastError::Superseded`] then. What a node answers is never that proof.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use dashcore::{OutPoint, Transaction, Txid};
use key_wallet::transaction_checking::TransactionContext;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;

use crate::broadcaster::{BroadcastError, TransactionBroadcaster};
use crate::wallet::ledger::WalletLedger;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::CoreWallet;

/// The sends of one wallet registration that are waiting for the network, by txid, and the
/// transaction that won over each meanwhile.
///
/// A sweep removes the losing transaction and names the winner only in its event, so a send that is
/// still waiting has to be told. An entry lives as long as its sends.
#[derive(Debug, Default)]
pub(crate) struct SendsInFlight(Mutex<HashMap<Txid, SendInFlight>>);

#[derive(Debug, Default)]
struct SendInFlight {
    /// How many sends of this transaction are waiting: a resend can run beside another.
    sends: usize,
    superseded_by: Option<Txid>,
}

impl SendsInFlight {
    fn lock(&self) -> MutexGuard<'_, HashMap<Txid, SendInFlight>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn watch(&self, txid: Txid) -> WatchedSend<'_> {
        self.lock().entry(txid).or_default().sends += 1;
        WatchedSend { sends: self, txid }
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
}

/// One send in [`SendsInFlight`], until it is dropped.
struct WatchedSend<'a> {
    sends: &'a SendsInFlight,
    txid: Txid,
}

impl WatchedSend<'_> {
    fn superseded_by(&self) -> Option<Txid> {
        self.sends.lock().get(&self.txid)?.superseded_by
    }
}

impl Drop for WatchedSend<'_> {
    fn drop(&mut self) {
        let mut sends = self.sends.lock();
        if let Some(send) = sends.get_mut(&self.txid) {
            send.sends -= 1;
            if send.sends == 0 {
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
        .map(|generation| generation.sends_in_flight().watch(txid));
    if let Some(by) = winner_over(ledger, transaction, None).await {
        return Err(BroadcastError::Superseded { txid, by });
    }
    let unknown = match broadcaster.broadcast(transaction).await {
        Err(unknown @ BroadcastError::MaybeSent { .. }) => unknown,
        known => return known,
    };
    let swept_by = watched.as_ref().and_then(WatchedSend::superseded_by);
    match winner_over(ledger, transaction, swept_by).await {
        Some(by) => Err(BroadcastError::Superseded { txid, by }),
        None => Err(unknown),
    }
}

/// The transaction that provably won over `transaction`: the one it was swept for, or one the
/// wallet holds that spends an input of it and is InstantSend-locked.
///
/// A competitor that is only in the mempool or in a block proves nothing: the block can still be
/// replaced. Nor does any competitor of a transaction that is itself settled. `None` also when the
/// registration is gone.
async fn winner_over(
    ledger: &WalletLedger,
    transaction: &Transaction,
    swept_by: Option<Txid>,
) -> Option<Txid> {
    let info = ledger.read().await.ok()?;
    if info.core_wallet.transaction_is_settled(&transaction.txid()) {
        return None;
    }
    swept_by.or_else(|| locked_competitor(&info, transaction))
}

fn locked_competitor(info: &PlatformWalletInfo, transaction: &Transaction) -> Option<Txid> {
    let txid = transaction.txid();
    let inputs: HashSet<OutPoint> = transaction
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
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
        .find(|record| {
            let mut spent = record.transaction.input.iter();
            spent.any(|input| inputs.contains(&input.previous_output))
        })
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
