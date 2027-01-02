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
    /// Record `entry` for the payment `txid`, once the network answered with `broadcast`.
    ///
    /// A payment that may have been sent is recorded if the wallet has its transaction: a block, a
    /// lock, or another transaction that takes one of its coins then settles the entry. Without the
    /// transaction nothing may ever settle it, and no store can delete an entry.
    ///
    /// The answer to the host is the one of the network, so a failure here is only logged.
    pub(super) async fn record_sent_payment(
        &self,
        ledger: &WalletLedger,
        from_identity_id: &Identifier,
        txid: Txid,
        entry: PaymentEntry,
        broadcast: &WalletResult<Txid>,
    ) {
        let accepted = match broadcast
            .as_ref()
            .map_err(PlatformWalletError::payment_delivery)
        {
            Ok(_) => true,
            Err(PaymentDelivery::MaybeSent) => false,
            Err(PaymentDelivery::NotSent | PaymentDelivery::LockHeld(_)) => return,
        };
        // Bound to the funding generation like every other write of a send: a wallet re-created
        // meanwhile must not receive this payment.
        let mut state = ledger.write().await;
        let recorded = match state.as_mut() {
            Ok(info) if !accepted && !info.has_recorded(&txid) => {
                tracing::warn!(
                    %txid,
                    "DashPay payment may have been sent, but the wallet has no trace of it: no \
                     payment entry"
                );
                return;
            }
            Ok(info) => info
                .identity_manager
                .managed_identity_mut(from_identity_id)
                .ok_or_else(|| "sender identity not found".to_string())
                .and_then(|sender| {
                    sender
                        .record_sent_dashpay_payment(txid.to_string(), entry, &self.persister)
                        .map_err(|error| error.to_string())
                }),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = recorded {
            tracing::error!(%txid, accepted, error, "DashPay payment not recorded locally");
        }
    }
}
