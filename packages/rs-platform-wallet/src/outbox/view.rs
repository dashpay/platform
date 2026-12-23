//! What a host is shown of a pending operation.
//!
//! Every field a host would otherwise work out (whether the wallet still
//! sends the operation, whether the user may give up on it) is decided here.

use dpp::prelude::Identifier;

use super::kind::OperationKind;
use super::policy::ResumePolicy;
use super::record::{OperationState, OperationSummary};
use crate::wallet::platform_wallet::WalletId;

/// Where a manager keeps its pending operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingOperationStoreStatus {
    /// In memory, as the manager was built: a restart forgets them.
    InMemory,
    /// In a database file a Rust store of the manager owns (the wallet
    /// database's `SqliteOutboxStore`).
    File,
    /// In the storage of the host the manager was built with. A call the
    /// host fails refuses what needed it: a new request is not sent. For an
    /// operation sent earlier it decides nothing.
    Host,
}

/// What kind of operation a pending operation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOperationKind {
    /// A top-up of an identity from Platform addresses.
    IdentityTopUpFromAddresses {
        /// The identity topped up.
        identity_id: Identifier,
    },
    /// A withdrawal of an identity's credits to a Core address.
    IdentityCreditWithdrawal {
        /// The identity the credits are withdrawn from.
        identity_id: Identifier,
    },
    /// A kind this build does not know, stored under this tag.
    Unknown {
        /// The stored tag of the kind.
        tag: u16,
    },
}

/// Where a pending operation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingOperationStatus {
    /// Recorded, and nothing was sent: it is being signed now.
    Recorded,
    /// Sent, or possibly sent, and its outcome is not known yet.
    Dispatched,
    /// It executed.
    Landed {
        /// The height it is known to have executed by.
        height: u64,
    },
    /// A block holds it with an error it paid for.
    FailedPaid {
        /// The height of the block.
        height: u64,
        /// The code of the error.
        code: u32,
    },
    /// It did not execute and never will.
    CannotLand,
    /// Its inputs were used up, so it can no longer execute, and the wallet
    /// could not tell whether it was the one that used them.
    Unattributed {
        /// The height by which its inputs were used up.
        height: u64,
    },
    /// The user gave up on it. It may have executed, or may still execute.
    Abandoned,
    /// This build cannot read where it stands.
    Unreadable,
}

/// One pending operation, as a host lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOperationInfo {
    /// Its id.
    pub id: [u8; 16],
    /// The wallet it belongs to.
    pub wallet_id: WalletId,
    /// What kind of operation it is.
    pub kind: PendingOperationKind,
    /// Where it stands.
    pub status: PendingOperationStatus,
    /// Whether it still holds what it reserved: while it does, the same
    /// operation and any spend from its inputs are refused.
    pub is_open: bool,
    /// Whether its outcome is written to the wallet's state.
    pub outcome_applied: bool,
    /// Whether the wallet stopped sending it again, having sent it as often
    /// as it does. The wallet still looks for its outcome, and it still
    /// holds what it reserved.
    pub is_stalled: bool,
    /// Whether [`abandon_pending_operation`] takes it.
    ///
    /// [`abandon_pending_operation`]:
    /// crate::PlatformWalletManager::abandon_pending_operation
    pub can_abandon: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub created_at: u64,
    /// When it was last handed to the network.
    pub last_attempt_at: Option<u64>,
    /// When it was closed.
    pub closed_at: Option<u64>,
    /// How many times it was sent again after the first send.
    pub rebroadcasts: u32,
}

impl PendingOperationInfo {
    /// What a host is shown of `summary`, under `policy`.
    pub(crate) fn of(summary: &OperationSummary, policy: &ResumePolicy) -> Self {
        let kind = match &summary.kind {
            Some(OperationKind::IdentityTopUpFromAddresses(top_up)) => {
                PendingOperationKind::IdentityTopUpFromAddresses {
                    identity_id: top_up.identity_id,
                }
            }
            Some(OperationKind::IdentityCreditWithdrawal(withdrawal)) => {
                PendingOperationKind::IdentityCreditWithdrawal {
                    identity_id: withdrawal.identity_id,
                }
            }
            #[cfg(any(test, feature = "test-utils"))]
            Some(OperationKind::Probe(_)) => PendingOperationKind::Unknown {
                tag: summary.kind_tag,
            },
            None => PendingOperationKind::Unknown {
                tag: summary.kind_tag,
            },
        };
        // An open record this build cannot load is not looked at by the
        // resume loop, whatever its state tag says: it is shown as
        // unreadable, not as one the wallet is still resolving.
        let unresolvable = summary.open && !summary.readable;
        let status = match summary.state {
            _ if unresolvable => PendingOperationStatus::Unreadable,
            Some(OperationState::Recorded) => PendingOperationStatus::Recorded,
            Some(OperationState::Dispatched) => PendingOperationStatus::Dispatched,
            Some(OperationState::Landed { height, .. }) => {
                PendingOperationStatus::Landed { height }
            }
            Some(OperationState::FailedPaid { height, code }) => {
                PendingOperationStatus::FailedPaid { height, code }
            }
            Some(OperationState::CannotLand { .. }) => PendingOperationStatus::CannotLand,
            Some(OperationState::Unattributed { consumed_by_height }) => {
                PendingOperationStatus::Unattributed {
                    height: consumed_by_height,
                }
            }
            Some(OperationState::Abandoned) => PendingOperationStatus::Abandoned,
            None => PendingOperationStatus::Unreadable,
        };
        let dispatched = summary.state == Some(OperationState::Dispatched);
        Self {
            id: summary.id.0,
            wallet_id: summary.wallet_id,
            kind,
            status,
            is_open: summary.open,
            outcome_applied: summary.applied,
            is_stalled: summary.open
                && summary.readable
                && dispatched
                && policy.is_stalled(summary.rebroadcasts),
            can_abandon: summary.open && (dispatched || !summary.readable),
            created_at: summary.created_at,
            last_attempt_at: summary.last_attempt_at,
            closed_at: summary.closed_at,
            rebroadcasts: summary.rebroadcasts,
        }
    }
}
