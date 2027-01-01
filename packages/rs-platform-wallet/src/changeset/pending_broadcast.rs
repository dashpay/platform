//! A signed Core transaction, stored before it is handed to the network.

use dashcore::{Transaction, Txid};

/// A signed transaction of the wallet that is about to be sent.
///
/// It is stored before the send, so that a process killed during the send does not lose a
/// transaction the network may have. The row goes once the store has the transaction's own record,
/// or once the wallet knows that the transaction was not sent or can never confirm. A load gives up
/// a row that is too old to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PendingBroadcast {
    /// The signed transaction.
    pub transaction: Transaction,
    /// When the wallet stored it, in milliseconds since the Unix epoch. `0` is no time: such a row
    /// counts as recent.
    pub stored_at_ms: u64,
}

impl PendingBroadcast {
    /// [`Self::stored_at_ms`] as the time the store first had the transaction, in the unit of
    /// [`CoreChangeSet::first_seen`](crate::changeset::CoreChangeSet::first_seen).
    pub(crate) fn first_seen(&self) -> u64 {
        self.stored_at_ms / 1000
    }
}

/// The rows a backend holds for one wallet, as
/// [`PlatformWalletPersistence::load_pending_broadcasts`](crate::changeset::PlatformWalletPersistence::load_pending_broadcasts)
/// hands them back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredPendingBroadcasts {
    /// The rows, in any order.
    pub rows: Vec<PendingBroadcast>,
    /// The rows whose transaction cannot be read, or is not the one the row is stored under.
    pub unreadable: Vec<Txid>,
}

impl StoredPendingBroadcasts {
    /// Whether the backend holds no row.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.unreadable.is_empty()
    }
}
