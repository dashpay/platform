//! The host's dispatch hook for shielded note spends.
//!
//! A host that sets a [`ShieldedDispatch`] on a network's coordinator
//! ([`NetworkShieldedCoordinator::set_shielded_dispatch`]) sees every note
//! spend made through a [`PlatformWallet`] of that network before it is
//! broadcast, and can refuse it:
//!
//! 1. the library saves the spend's recovery record durably and hands its
//!    notes over to it, as it does without a hook;
//! 2. it awaits [`ShieldedDispatch::dispatch`] with no store guard held;
//! 3. `Ok` lets the broadcast go ahead. A refusal sends nothing: the record
//!    is retired and the notes are released, as for any spend refused before
//!    delivery, and the call returns
//!    [`PlatformWalletError::ShieldedDispatchRefused`].
//!
//! # Why after the hand-over
//!
//! Once the record is saved its notes are handed over with nothing awaited
//! in between, so a send dropped while the hook is awaited (cancelled, timed
//! out, shut down) leaves both the notes and the record: it never frees a
//! note under a transition that may still be sent.
//!
//! # What the hook alone does not stop
//!
//! The refusal holds when the hook answers `Err`. A sync pass re-broadcasts
//! every saved spend, so the hook alone does not stop one that:
//!
//! - a sync pass finds while the hook is awaited: the pass may re-broadcast
//!   it before the hook answers. A refusal after that can't retire its
//!   record, and the spend settles as unconfirmed;
//! - is dropped while the hook is awaited, or whose hook panics: its record
//!   stays, and the next pass re-broadcasts it;
//! - was saved before a crash while the hook was awaited, or before the host
//!   committed what the hook registered: a restart restores the record, and
//!   the pass re-broadcasts it.
//!
//! A host that must see every transition before it leaves the wallet runs no
//! sync pass of the network while a hook is awaited and doesn't drop a send
//! mid-hook.
//!
//! # What is not put to the hook
//!
//! - An atomic batch whose shielded bundle the caller builds and signs itself
//!   ([`BatchSubmitOptions::bundle_signer`]): the wallet reserves no note for
//!   it, and the caller holds its bundle already.
//! - A deposit into a pool: it spends no notes.
//!
//! [`BatchSubmitOptions::bundle_signer`]:
//!     crate::wallet::identity::network::BatchSubmitOptions::bundle_signer
//! [`NetworkShieldedCoordinator::set_shielded_dispatch`]:
//!     super::NetworkShieldedCoordinator::set_shielded_dispatch
//! [`PlatformWallet`]: crate::wallet::platform_wallet::PlatformWallet
//! [`PlatformWalletError::ShieldedDispatchRefused`]:
//!     crate::error::PlatformWalletError::ShieldedDispatchRefused

use async_trait::async_trait;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_burn_from_pool_transition::v0::v0_methods::TokenBurnFromPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_shielded_transfer_transition::v0::v0_methods::TokenShieldedTransferTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::token_unshield_transition::v0::v0_methods::TokenUnshieldTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransitionRef, TokenTransition,
};
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;

use super::operations::shielded_actions;
use super::store::{ShieldedNote, SubwalletId};
use super::token_pool::TokenPoolNote;
use crate::wallet::platform_wallet::WalletId;

#[cfg(test)]
pub(super) mod tests;

/// The host's hook for shielded note spends: transfer (a tip included),
/// unshield, withdrawal, identity top-up and identity creation from the pool,
/// private document creation paid from the pool, and every spend of notes in
/// a token's own pool, whether the credit pool or an identity pays its fee.
/// See the [module docs](self).
///
/// # Locks
///
/// It is awaited with no shielded store guard and no coordinator lock held,
/// so it may read the store. Such a read waits while a running sync pass
/// writes what it scanned.
///
/// The spend's own wallet is another matter. Every spend holds its wallet's
/// lifecycle gate, a top-up also holds the wallet's funding lock, and a token
/// transfer, unshield or burn its shielded configuration lock. So a hook must
/// not wait for another shielded operation, a bind or a removal of the same
/// wallet: it could wait for itself. Nor may it await a spend of the same
/// coordinator.
///
/// The spend was checked against the network before the hook, so a hook
/// should answer promptly: an anchor pruned meanwhile fails the spend.
#[async_trait]
pub trait ShieldedDispatch: Send + Sync {
    /// See `payload`'s spend before its first broadcast. Its recovery record
    /// is already durable when this runs. `Ok` lets the broadcast go ahead;
    /// `Err` refuses it, and this call sends nothing.
    async fn dispatch(&self, payload: ShieldedDispatchPayload) -> Result<(), DispatchRefused>;
}

/// A refusal from a [`ShieldedDispatch`] hook.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct DispatchRefused {
    /// Why the hook refused.
    pub reason: String,
}

impl DispatchRefused {
    /// A refusal for `reason`.
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

/// Which operation a dispatched spend is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldedDispatchKind {
    /// A shielded transfer.
    Transfer,
    /// An unshield to a platform address.
    Unshield,
    /// A withdrawal to a Core address.
    Withdraw,
    /// A top-up of `identity_id` from the pool.
    IdentityTopUp { identity_id: [u8; 32] },
    /// The creation of `identity_id` from the pool.
    IdentityCreate { identity_id: [u8; 32] },
    /// A private document create paid from the pool.
    PrivateDocumentCreate,
    /// A purchase of token `token_id` paid from the pool.
    TokenPurchase { token_id: [u8; 32] },
    /// A transfer inside the pool of token `token_id`.
    TokenTransfer { token_id: [u8; 32] },
    /// An unshield out of the pool of token `token_id` to the token balance
    /// of `recipient_id`.
    TokenUnshield {
        token_id: [u8; 32],
        recipient_id: [u8; 32],
    },
    /// A burn out of the pool of token `token_id`.
    TokenBurn { token_id: [u8; 32] },
}

impl ShieldedDispatchKind {
    /// The kind of the note spend `st`, or `None` for a transition that
    /// spends no notes, and for a batch of more than one item.
    pub(crate) fn of(st: &StateTransition) -> Option<Self> {
        Some(match st {
            StateTransition::ShieldedTransfer(_) => Self::Transfer,
            StateTransition::Unshield(_) => Self::Unshield,
            StateTransition::ShieldedWithdrawal(_) => Self::Withdraw,
            StateTransition::IdentityTopUpFromShieldedPool(t) => Self::IdentityTopUp {
                identity_id: t.identity_id().to_buffer(),
            },
            StateTransition::IdentityCreateFromShieldedPool(t) => Self::IdentityCreate {
                identity_id: t.identity_id().to_buffer(),
            },
            StateTransition::PrivateDocumentCreateFromShieldedPool(_) => {
                Self::PrivateDocumentCreate
            }
            StateTransition::TokenPurchaseFromShieldedPool(t) => Self::TokenPurchase {
                token_id: t.token_id().to_buffer(),
            },
            StateTransition::TokenShieldedTransferWithShieldedFee(t) => Self::TokenTransfer {
                token_id: t.token_id().to_buffer(),
            },
            StateTransition::TokenUnshieldWithShieldedFee(t) => Self::TokenUnshield {
                token_id: t.token_id().to_buffer(),
                recipient_id: t.recipient_id().to_buffer(),
            },
            StateTransition::Batch(_) => {
                let transition = single_token_transition(st)?;
                let token_id = transition.token_id().to_buffer();
                match transition {
                    TokenTransition::ShieldedTransfer(_) => Self::TokenTransfer { token_id },
                    TokenTransition::Unshield(t) => Self::TokenUnshield {
                        token_id,
                        recipient_id: t.recipient_id().to_buffer(),
                    },
                    TokenTransition::BurnFromPool(_) => Self::TokenBurn { token_id },
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

/// The one token transition of the batch `st`, or `None` when `st` is no
/// batch or holds anything else.
fn single_token_transition(st: &StateTransition) -> Option<&TokenTransition> {
    let StateTransition::Batch(batch) = st else {
        return None;
    };
    let mut items = batch.transitions_iter();
    match (items.next(), items.next()) {
        (Some(BatchedTransitionRef::Token(transition)), None) => Some(transition),
        _ => None,
    }
}

/// One of the wallet's own notes a dispatched spend consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchedNote {
    pub nullifier: [u8; 32],
    pub cmx: [u8; 32],
    pub value: u64,
    pub position: u64,
}

impl From<&ShieldedNote> for DispatchedNote {
    fn from(note: &ShieldedNote) -> Self {
        Self {
            nullifier: note.nullifier,
            cmx: note.cmx,
            value: note.value,
            position: note.position,
        }
    }
}

impl From<&TokenPoolNote> for DispatchedNote {
    fn from(note: &TokenPoolNote) -> Self {
        Self {
            nullifier: note.nullifier,
            cmx: note.cmx,
            value: note.value,
            position: note.position,
        }
    }
}

/// What a dispatched spend consumes in a token's own pool. The values and
/// positions of its notes are in that token's smallest unit and in that
/// pool's commitment tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchedTokenSpend {
    pub token_id: [u8; 32],
    /// The token pool's commitment-tree anchor the spend was built against.
    pub anchor: [u8; 32],
    /// The wallet's own token notes the spend consumes.
    pub selected_notes: Vec<DispatchedNote>,
    /// The nullifier of every action of the token bundle, in action order,
    /// padding included.
    pub published_nullifiers: Vec<[u8; 32]>,
}

impl DispatchedTokenSpend {
    /// The token pool side of the spend `st` of `notes`, or `None` when `st`
    /// spends nothing in a token pool.
    pub(crate) fn of(st: &StateTransition, notes: &[TokenPoolNote]) -> Option<Self> {
        let (token_id, anchor, actions) = match st {
            StateTransition::TokenShieldedTransferWithShieldedFee(t) => {
                (t.token_id(), t.token_anchor(), t.token_actions())
            }
            StateTransition::TokenUnshieldWithShieldedFee(t) => {
                (t.token_id(), t.token_anchor(), t.token_actions())
            }
            StateTransition::Batch(_) => {
                let transition = single_token_transition(st)?;
                let (anchor, actions) = match transition {
                    TokenTransition::ShieldedTransfer(t) => (*t.anchor(), t.actions()),
                    TokenTransition::Unshield(t) => (*t.anchor(), t.actions()),
                    TokenTransition::BurnFromPool(t) => (*t.anchor(), t.actions()),
                    _ => return None,
                };
                (transition.token_id(), anchor, actions)
            }
            _ => return None,
        };
        Some(Self {
            token_id: token_id.to_buffer(),
            anchor,
            selected_notes: notes.iter().map(DispatchedNote::from).collect(),
            published_nullifiers: actions.iter().map(|action| action.nullifier).collect(),
        })
    }
}

/// Everything a [`ShieldedDispatch::dispatch`] call is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedDispatchPayload {
    pub kind: ShieldedDispatchKind,
    pub wallet_id: WalletId,
    pub account_index: u32,
    /// The id that keys the spend's recovery record: its activity entry's id.
    /// A token spend whose fee an identity pays writes no activity entry, so
    /// for one it is the marker its record and its reserved notes carry.
    pub activity_id: [u8; 32],
    /// The SHA-256 of [`Self::st_bytes`]: the transition's id on Platform.
    pub st_hash: [u8; 32],
    /// The signed transition exactly as it will be broadcast.
    pub st_bytes: Vec<u8>,
    /// The commitment-tree anchor the spend was built against, which its
    /// recovery record is kept under: the credit pool's, or, for a token spend
    /// whose fee an identity pays, the token pool's.
    pub anchor: [u8; 32],
    /// The wallet's own credit pool notes the spend consumes. Padding actions
    /// are not among them. Empty for a token spend whose fee an identity pays.
    pub selected_notes: Vec<DispatchedNote>,
    /// The nullifier of every credit pool action of the transition, in action
    /// order, padding included. A one-note spend is padded to two actions, so
    /// this can hold nullifiers that match no note of the wallet.
    pub published_nullifiers: Vec<[u8; 32]>,
    /// What the spend consumes in a token's own pool, for a token transfer,
    /// unshield or burn.
    pub token_spend: Option<DispatchedTokenSpend>,
}

impl ShieldedDispatchPayload {
    /// What a hook is shown of the spend `st` of `id`, whose recovery record
    /// is keyed by `activity_id` and kept under `anchor`. `Err` says why the
    /// spend cannot be shown.
    pub(super) fn of(
        id: SubwalletId,
        activity_id: [u8; 32],
        anchor: [u8; 32],
        notes: &[ShieldedNote],
        token_notes: &[TokenPoolNote],
        st: &StateTransition,
    ) -> Result<Self, String> {
        let kind =
            ShieldedDispatchKind::of(st).ok_or_else(|| "it is not a note spend".to_owned())?;
        let st_bytes = st
            .serialize_to_bytes()
            .map_err(|e| format!("the transition does not serialize: {e}"))?;
        Ok(Self {
            kind,
            wallet_id: id.wallet_id,
            account_index: id.account_index,
            activity_id,
            st_hash: hash_single(&st_bytes),
            st_bytes,
            anchor,
            selected_notes: notes.iter().map(DispatchedNote::from).collect(),
            published_nullifiers: shielded_actions(st)
                .iter()
                .map(|action| action.nullifier)
                .collect(),
            token_spend: DispatchedTokenSpend::of(st, token_notes),
        })
    }
}

/// The host's hook for one spend, with the token notes that spend consumes:
/// the spend itself carries only its credit pool notes.
#[derive(Clone, Copy)]
pub(super) struct SpendDispatch<'a> {
    pub(super) hook: &'a dyn ShieldedDispatch,
    pub(super) token_notes: &'a [TokenPoolNote],
}

impl<'a> SpendDispatch<'a> {
    /// `hook` for a spend that consumes no token note.
    pub(super) fn of_credit_spend(hook: &'a dyn ShieldedDispatch) -> Self {
        Self {
            hook,
            token_notes: &[],
        }
    }
}
