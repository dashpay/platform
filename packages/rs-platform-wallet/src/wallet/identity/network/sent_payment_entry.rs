//! The payment entry of a send to a contact.

use dashcore::Txid;
use dpp::prelude::Identifier;

use super::DashPayView;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::{PaymentDelivery, PlatformWalletError};
use crate::wallet::identity::types::dashpay::payment::PaymentEntry;
use crate::wallet::ledger::WalletLedger;
use crate::WalletResult;

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Record `entry` for the payment `txid`, once the network answered with `broadcast`. Returns the
    /// entry as the history has it then, or `entry` itself if the history does not have it.
    ///
    /// A payment that may have been sent is recorded if the wallet has its transaction: a block, a
    /// lock, or another transaction that takes one of its coins then settles the entry. Without the
    /// transaction nothing may ever settle it, and no store can delete an entry.
    ///
    /// An entry that is there already, because a sync made it during the wait, gets what only the
    /// send knows, whatever the answer: the wallet drops a transaction that loses, but not its entry.
    ///
    /// The answer to the host is the one of the network, so a failure here is only logged.
    pub(super) async fn record_sent_payment(
        &self,
        ledger: &WalletLedger,
        from_identity_id: &Identifier,
        txid: Txid,
        entry: PaymentEntry,
        broadcast: &WalletResult<Txid>,
    ) -> PaymentEntry {
        let failure = broadcast
            .as_ref()
            .err()
            .map(PlatformWalletError::payment_delivery);
        let tx_id = txid.to_string();
        // Bound to the funding generation like every other write of a send: a wallet re-created
        // meanwhile must not receive this payment.
        let mut state = ledger.write().await;
        let recorded = state
            .as_mut()
            .map_err(|error| error.to_string())
            .and_then(|info| {
                let has_transaction = info.has_recorded(&txid);
                let sender = info
                    .identity_manager
                    .managed_identity_mut(from_identity_id)
                    .ok_or("sender identity not found")?;
                let has_entry = sender
                    .dashpay()
                    .payments
                    .get(&tx_id)
                    .is_some_and(|known| known.direction == entry.direction);
                let record = match failure {
                    None => true,
                    Some(PaymentDelivery::MaybeSent) => has_entry || has_transaction,
                    Some(PaymentDelivery::NotSent | PaymentDelivery::LockHeld(_)) => has_entry,
                };
                if record {
                    sender
                        .record_sent_dashpay_payment(tx_id.clone(), entry.clone(), &self.persister)
                        .map_err(|error| error.to_string())?;
                } else if failure == Some(PaymentDelivery::MaybeSent) {
                    tracing::warn!(
                        %txid,
                        "DashPay payment may have been sent, but the wallet has no trace of it: no \
                         payment entry"
                    );
                }
                Ok(sender.dashpay().payments.get(&tx_id).cloned())
            });
        match recorded {
            Ok(known) => known.unwrap_or(entry),
            Err(error) => {
                tracing::error!(%txid, ?failure, error, "DashPay payment not recorded locally");
                entry
            }
        }
    }
}
