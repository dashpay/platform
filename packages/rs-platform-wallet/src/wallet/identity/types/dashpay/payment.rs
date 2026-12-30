//! DashPay payment history models.

use dpp::prelude::Identifier;

/// Direction of a DashPay payment, from the owner's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PaymentDirection {
    /// The owner sent this payment to the counterparty.
    Sent,
    /// The owner received this payment from the counterparty.
    Received,
}

/// Status of a DashPay payment on Core chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PaymentStatus {
    /// Broadcast but not yet confirmed.
    #[default]
    Pending,
    /// Confirmed on Core chain.
    Confirmed,
    /// Broadcast failed or the transaction was dropped.
    Failed,
}

impl PaymentStatus {
    /// The status of a payment of `direction` once a chain fork dropped its transaction's block. A
    /// received payment keeps its status: the wallet records one only when it sees the coin.
    pub fn after_fork(self, direction: PaymentDirection) -> Self {
        match (direction, self) {
            (PaymentDirection::Sent, Self::Confirmed) => Self::Pending,
            (_, status) => status,
        }
    }
}

/// Match result from
/// [`IdentityWallet::match_incoming_dashpay_address`](crate::wallet::identity::IdentityWallet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DashpayAddressMatch {
    /// Our (owner) identity ID — the recipient of the payment.
    pub user_identity_id: Identifier,
    /// The sending contact's identity ID.
    pub friend_identity_id: Identifier,
    /// Address index within the account's external pool.
    pub address_index: u32,
}

/// A single DashPay payment entry recorded on a
/// [`ManagedIdentity`](crate::wallet::identity::ManagedIdentity).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PaymentEntry {
    /// The other identity in this payment. Whether they're the
    /// sender or receiver is encoded in `direction`.
    pub counterparty_id: Identifier,
    /// Amount in duffs. Always positive; `direction` tells us
    /// whether it was outgoing or incoming.
    pub amount_duffs: u64,
    /// Optional memo attached by the sender.
    pub memo: Option<String>,
    /// Direction from the owner's perspective.
    pub direction: PaymentDirection,
    /// Current status on Core chain.
    pub status: PaymentStatus,
}

impl PaymentEntry {
    /// Create a new sent-payment entry with status
    /// [`PaymentStatus::Pending`].
    pub fn new_sent(counterparty_id: Identifier, amount_duffs: u64, memo: Option<String>) -> Self {
        Self {
            counterparty_id,
            amount_duffs,
            memo,
            direction: PaymentDirection::Sent,
            status: PaymentStatus::Pending,
        }
    }

    /// Create a new received-payment entry with status [`PaymentStatus::Confirmed`] (incoming
    /// payments are only recorded once SPV sees the transaction on-chain).
    pub fn new_received(
        counterparty_id: Identifier,
        amount_duffs: u64,
        memo: Option<String>,
    ) -> Self {
        Self {
            counterparty_id,
            amount_duffs,
            memo,
            direction: PaymentDirection::Received,
            status: PaymentStatus::Confirmed,
        }
    }

    /// Take back the confirmation of a sent payment whose block a chain fork dropped. Returns
    /// whether there was one.
    pub fn unconfirm(&mut self) -> bool {
        let before = self.status;
        self.status = before.after_fork(self.direction);
        self.status != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_sent_starts_pending() {
        let entry =
            PaymentEntry::new_sent(Identifier::from([1u8; 32]), 12_000, Some("lunch".into()));
        assert_eq!(entry.direction, PaymentDirection::Sent);
        assert_eq!(entry.status, PaymentStatus::Pending);
        assert_eq!(entry.amount_duffs, 12_000);
        assert_eq!(entry.memo.as_deref(), Some("lunch"));
    }

    #[test]
    fn should_take_back_only_the_confirmation_of_a_sent_payment() {
        use PaymentDirection::{Received, Sent};
        use PaymentStatus::{Confirmed, Failed, Pending};
        for (direction, status, after) in [
            (Sent, Confirmed, Pending),
            (Sent, Pending, Pending),
            (Sent, Failed, Failed),
            (Received, Confirmed, Confirmed),
            (Received, Failed, Failed),
        ] {
            assert_eq!(status.after_fork(direction), after);
            let mut entry = PaymentEntry {
                direction,
                status,
                ..PaymentEntry::new_sent(Identifier::from([1u8; 32]), 1, None)
            };
            assert_eq!(entry.unconfirm(), after != status);
            assert_eq!(entry.status, after);
        }
    }

    #[test]
    fn new_received_starts_confirmed() {
        let entry = PaymentEntry::new_received(Identifier::from([2u8; 32]), 7_500, None);
        assert_eq!(entry.direction, PaymentDirection::Received);
        assert_eq!(entry.status, PaymentStatus::Confirmed);
        assert_eq!(entry.amount_duffs, 7_500);
        assert!(entry.memo.is_none());
    }
}
