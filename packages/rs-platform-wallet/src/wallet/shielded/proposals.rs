//! Transfers a user is asked to confirm: quoted first, then sent by the id of the quote.
//!
//! The wallet owns the whole life of a proposal, because each step of it decides about a payment:
//! what the id stands for, whether it can be sent (again), and what a host may conclude when it is
//! not. A host keeps only the id.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use dpp::dashcore::key::rand::rngs::OsRng;
use dpp::dashcore::key::rand::TryRngCore;
use dpp::fee::Credits;

use crate::error::{
    proposal_confirmation_failure_payment_class, refused_before_submission_payment_class,
    PaymentDelivery, PlatformWalletError,
};
use crate::WalletResult;

/// A quoted transfer. Nothing is reserved for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedTransferProposal {
    /// Names this proposal and no other, of any wallet and any process: an id kept from an earlier
    /// session never sends a later proposal.
    pub id: String,
    /// The exact fee the transfer pays.
    pub fee: Credits,
}

/// A proposal that was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentShieldedTransfer {
    /// The transfer's [`ShieldedActivityEntry::id`](super::ShieldedActivityEntry::id).
    pub activity_id: [u8; 32],
    pub recipient: [u8; 43],
    pub amount: Credits,
    pub fee: Credits,
}

/// Why a confirmed proposal was not sent, or may not have been.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShieldedProposalRefusal {
    pub reason: String,
    pub delivery: PaymentDelivery,
    /// Whether the same id can still be sent. When it cannot and `delivery` is
    /// [`PaymentDelivery::NotSent`], the user needs a new proposal.
    pub proposal_stands: bool,
}

/// The transfer behind a proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProposedTransfer {
    pub(crate) account: u32,
    pub(crate) recipient: [u8; 43],
    pub(crate) amount: Credits,
    pub(crate) memo: [u8; 36],
    pub(crate) fee: Credits,
    /// The plan that was quoted, so the send runs exactly that selection or is refused.
    pub(crate) plan_digest: [u8; 32],
}

enum Entry {
    Waiting(ProposedTransfer),
    /// Not sent, and never will be under this id. It keeps the reason: forgotten, the id would read
    /// as one that may have paid.
    Refused(String),
}

/// The proposals of one wallet session. An id leaves the book before its transfer is attempted, and
/// comes back only when the attempt is known to have sent nothing.
#[derive(Default)]
pub(crate) struct ShieldedProposals {
    entries: Mutex<HashMap<String, Entry>>,
}

impl ShieldedProposals {
    pub(crate) fn add(&self, transfer: ProposedTransfer) -> WalletResult<ShieldedTransferProposal> {
        let mut random = [0u8; 16];
        OsRng.try_fill_bytes(&mut random).map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!("no random proposal id: {e}"))
        })?;
        let id = format!("p-{}", hex::encode(random));
        let fee = transfer.fee;
        self.put(&id, Entry::Waiting(transfer));
        Ok(ShieldedTransferProposal { id, fee })
    }

    /// Take the transfer of `id` to send it, with what signs it. The id is looked up before
    /// `signing_material` is asked for: only a proposal found here is known not to be sent, whatever
    /// else is wrong with the call.
    ///
    /// An entry leaves the book only when it goes out to be sent, and the book is locked until that
    /// is decided, `signing_material` included: a second confirmation of the same id must not find it
    /// missing, and read as sent, while nothing was attempted.
    pub(crate) fn take<K, E: ToString>(
        &self,
        id: &str,
        signing_material: impl FnOnce() -> Result<K, E>,
    ) -> Result<(ProposedTransfer, K), ShieldedProposalRefusal> {
        let mut entries = self.entries();
        match entries.get(id) {
            Some(Entry::Waiting(transfer)) => match signing_material() {
                Ok(material) => {
                    let transfer = transfer.clone();
                    entries.remove(id);
                    Ok((transfer, material))
                }
                Err(error) => Err(ShieldedProposalRefusal {
                    reason: error.to_string(),
                    delivery: refused_before_submission_payment_class().0,
                    proposal_stands: true,
                }),
            },
            Some(Entry::Refused(reason)) => Err(ShieldedProposalRefusal {
                reason: reason.clone(),
                delivery: PaymentDelivery::NotSent,
                proposal_stands: false,
            }),
            None => {
                let (delivery, proposal_stands) = proposal_confirmation_failure_payment_class();
                Err(ShieldedProposalRefusal {
                    reason: "this proposal is not waiting to be sent: it was sent already, or \
                             made before the wallet was last opened"
                        .into(),
                    delivery,
                    proposal_stands,
                })
            }
        }
    }

    /// Record that the attempt to send `transfer` failed with `error`.
    pub(crate) fn failed(
        &self,
        id: &str,
        transfer: ProposedTransfer,
        error: &PlatformWalletError,
    ) -> ShieldedProposalRefusal {
        let delivery = error.payment_delivery();
        let not_sent = delivery == PaymentDelivery::NotSent;
        let refusal = ShieldedProposalRefusal {
            reason: error.to_string(),
            delivery,
            proposal_stands: not_sent && error.is_retryable(),
        };
        if refusal.proposal_stands {
            self.put(id, Entry::Waiting(transfer));
        } else if not_sent {
            self.put(id, Entry::Refused(refusal.reason.clone()));
        }
        refusal
    }

    fn put(&self, id: &str, entry: Entry) {
        self.entries().insert(id.to_string(), entry);
    }

    /// Every change is one insert or remove, so a panic elsewhere leaves the map whole.
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
