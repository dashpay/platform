//! What a host is shown of a pending operation.
//!
//! Every field a host would otherwise work out (whether the wallet still
//! sends the operation, whether the user may give up on it) is decided here.

use dpp::prelude::Identifier;

use super::kind::{
    OperationKind, KIND_ADDRESS_CREDIT_WITHDRAWAL, KIND_ADDRESS_FUNDS_TRANSFER,
    KIND_IDENTITY_CREATE_FROM_ASSET_LOCK, KIND_IDENTITY_CREDIT_TRANSFER,
    KIND_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES, KIND_IDENTITY_CREDIT_WITHDRAWAL,
    KIND_IDENTITY_TOP_UP_FROM_ADDRESSES, KIND_IDENTITY_TOP_UP_FROM_ASSET_LOCK,
    KIND_SHIELD_FROM_ADDRESSES, KIND_SHIELD_FROM_IDENTITY,
};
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
    /// A registration of an identity paid by an asset lock.
    IdentityCreateFromAssetLock {
        /// The identity it creates.
        identity_id: Identifier,
    },
    /// A top-up of an identity paid by an asset lock.
    IdentityTopUpFromAssetLock {
        /// The identity topped up.
        identity_id: Identifier,
    },
    /// A transfer of an identity's credits to another identity.
    IdentityCreditTransfer {
        /// The identity the credits are taken from.
        identity_id: Identifier,
        /// The identity they go to.
        recipient_id: Identifier,
    },
    /// A transfer of an identity's credits to Platform addresses.
    IdentityCreditTransferToAddresses {
        /// The identity the credits are taken from.
        identity_id: Identifier,
    },
    /// A transfer of credits from Platform addresses to other Platform
    /// addresses.
    AddressFundsTransfer {
        /// The Platform payment account the credits are taken from.
        account_index: u32,
    },
    /// A withdrawal of credits from Platform addresses to Core.
    AddressCreditWithdrawal {
        /// The Platform payment account the credits are taken from.
        account_index: u32,
    },
    /// A shield of an identity's credits into the shielded pool.
    ShieldFromIdentity {
        /// The identity the credits are taken from.
        identity_id: Identifier,
    },
    /// A shield of credits from Platform addresses into the shielded pool.
    ShieldFromAddresses {
        /// The Platform payment account the credits are taken from.
        account_index: u32,
    },
    /// A kind this build does not know, stored under this tag.
    Unknown {
        /// The stored tag of the kind.
        tag: u16,
    },
}

impl PendingOperationKind {
    /// The tag the kind is stored under.
    pub fn stored_tag(&self) -> u16 {
        match self {
            PendingOperationKind::IdentityTopUpFromAddresses { .. } => {
                KIND_IDENTITY_TOP_UP_FROM_ADDRESSES
            }
            PendingOperationKind::IdentityCreditWithdrawal { .. } => {
                KIND_IDENTITY_CREDIT_WITHDRAWAL
            }
            PendingOperationKind::IdentityCreateFromAssetLock { .. } => {
                KIND_IDENTITY_CREATE_FROM_ASSET_LOCK
            }
            PendingOperationKind::IdentityTopUpFromAssetLock { .. } => {
                KIND_IDENTITY_TOP_UP_FROM_ASSET_LOCK
            }
            PendingOperationKind::IdentityCreditTransfer { .. } => KIND_IDENTITY_CREDIT_TRANSFER,
            PendingOperationKind::IdentityCreditTransferToAddresses { .. } => {
                KIND_IDENTITY_CREDIT_TRANSFER_TO_ADDRESSES
            }
            PendingOperationKind::AddressFundsTransfer { .. } => KIND_ADDRESS_FUNDS_TRANSFER,
            PendingOperationKind::AddressCreditWithdrawal { .. } => KIND_ADDRESS_CREDIT_WITHDRAWAL,
            PendingOperationKind::ShieldFromIdentity { .. } => KIND_SHIELD_FROM_IDENTITY,
            PendingOperationKind::ShieldFromAddresses { .. } => KIND_SHIELD_FROM_ADDRESSES,
            PendingOperationKind::Unknown { tag } => *tag,
        }
    }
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
    /// It failed in a block with an error it paid for.
    FailedPaid {
        /// The height it is known to have failed by.
        height: u64,
        /// The code of the error, 0 when it is not known.
        code: u32,
    },
    /// It did not execute and never will.
    CannotLand,
    /// The wallet could not tell whether it executed, and stopped asking. Its
    /// inputs were used up, so it can no longer execute, except for a top-up
    /// from an asset lock: that is closed so too when nothing showed whether
    /// its lock was used.
    Unattributed {
        /// The height by which its inputs were used up, or the height of the
        /// state that showed nothing of them.
        height: u64,
    },
    /// The user gave up on it. It may have executed, or may still execute.
    Abandoned,
    /// This build cannot read where it stands.
    Unreadable,
}

/// An attempt that failed in a block and paid for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailedAttempt {
    /// The height it is known to have failed by.
    pub height: u64,
    /// The code of the error, 0 while it is not known.
    pub code: u32,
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
    /// Of a [`PendingOperationStatus::Dispatched`] operation that was signed
    /// more than once: the attempt that failed and paid for it, while
    /// another attempt may still execute.
    pub failed_attempt: Option<FailedAttempt>,
    /// Whether it still holds what it reserved: while it does, the same
    /// operation and any spend from its inputs are refused.
    pub is_open: bool,
    /// Whether its outcome is written to the wallet's state.
    pub outcome_applied: bool,
    /// Whether the wallet stopped sending it again, having sent it as often
    /// as it does or found that an attempt of it failed and was paid for
    /// ([`Self::failed_attempt`]). The wallet still looks for its outcome,
    /// and it still holds what it reserved.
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
            Some(OperationKind::IdentityCreateFromAssetLock(create)) => {
                PendingOperationKind::IdentityCreateFromAssetLock {
                    identity_id: create.identity_id(),
                }
            }
            Some(OperationKind::IdentityTopUpFromAssetLock(top_up)) => {
                PendingOperationKind::IdentityTopUpFromAssetLock {
                    identity_id: top_up.identity_id,
                }
            }
            Some(OperationKind::IdentityCreditTransfer(transfer)) => {
                PendingOperationKind::IdentityCreditTransfer {
                    identity_id: transfer.identity_id,
                    recipient_id: transfer.recipient_id,
                }
            }
            Some(OperationKind::IdentityCreditTransferToAddresses(transfer)) => {
                PendingOperationKind::IdentityCreditTransferToAddresses {
                    identity_id: transfer.identity_id,
                }
            }
            Some(OperationKind::AddressFundsTransfer(transfer)) => {
                PendingOperationKind::AddressFundsTransfer {
                    account_index: transfer.account_index,
                }
            }
            Some(OperationKind::AddressCreditWithdrawal(withdrawal)) => {
                PendingOperationKind::AddressCreditWithdrawal {
                    account_index: withdrawal.account_index,
                }
            }
            #[cfg(feature = "shielded")]
            Some(OperationKind::ShieldFromIdentity(shield)) => {
                PendingOperationKind::ShieldFromIdentity {
                    identity_id: shield.identity_id,
                }
            }
            #[cfg(feature = "shielded")]
            Some(OperationKind::ShieldFromAddresses(shield)) => {
                PendingOperationKind::ShieldFromAddresses {
                    account_index: shield.account_index,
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
            Some(OperationState::Dispatched | OperationState::AttemptFailedPaid { .. }) => {
                PendingOperationStatus::Dispatched
            }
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
        let unresolved = summary.state.is_some_and(|state| state.is_unresolved());
        let failed_attempt = match summary.state {
            Some(OperationState::AttemptFailedPaid { height, code }) if !unresolvable => {
                Some(FailedAttempt { height, code })
            }
            _ => None,
        };
        Self {
            id: summary.id.0,
            wallet_id: summary.wallet_id,
            kind,
            status,
            failed_attempt,
            is_open: summary.open,
            outcome_applied: summary.applied,
            is_stalled: summary.open
                && summary.readable
                && unresolved
                && (failed_attempt.is_some() || policy.is_stalled(summary.rebroadcasts)),
            can_abandon: summary.open && (unresolved || !summary.readable),
            created_at: summary.created_at,
            last_attempt_at: summary.last_attempt_at,
            closed_at: summary.closed_at,
            rebroadcasts: summary.rebroadcasts,
        }
    }
}
