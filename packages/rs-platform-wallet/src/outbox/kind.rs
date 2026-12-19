//! What stays with each kind of operation: recognising its own outcome, and
//! writing that outcome to the wallet's state.
//!
//! Everything else (the record, the single flight, the send, the resolution,
//! when a record is closed) is the engine's. A kind is a variant of
//! [`OperationKind`], and each of its two functions is a `match` with no
//! wildcard arm, so a new kind does not compile until it has both.

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dpp::state_transition::proof_result::StateTransitionProofResult;

use super::record::{OperationState, PendingOperation};
use crate::changeset::PlatformWalletChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::persister::{NotDurable, WalletPersister};
use crate::wallet::PlatformWallet;

/// The kind of a pending operation, with what its handler needs to recognise
/// its outcome.
///
/// No operation sends through the engine yet, so the only kind is the one
/// the tests of the engine and of its stores use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationKind {
    /// A scripted kind for the tests of the engine and of its stores.
    #[cfg(any(test, feature = "test-utils"))]
    Probe(Probe),
}

/// The scripted handler of [`OperationKind::Probe`].
#[cfg(any(test, feature = "test-utils"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Probe {
    /// What it answers when asked whether an outcome is its own.
    pub attribution: Attribution,
    /// Whether applying an outcome stores a changeset.
    pub stores: bool,
}

/// The stored tag of [`OperationKind::Probe`]. Tags are never reused; real
/// kinds start at 1.
#[cfg(any(test, feature = "test-utils"))]
const KIND_PROBE: u16 = 0;

/// What the engine found, which a kind is asked to read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Evidence<'a> {
    /// The proof the result wait returned in the process that sent the
    /// operation. It authenticates the state the transition affects, not
    /// that the transition executed.
    WaitProof {
        /// The proved result.
        result: &'a StateTransitionProofResult,
        /// The metadata of the proof.
        metadata: &'a ResponseMetadata,
    },
    /// Proved reads show every input the transition takes consumed, by it or
    /// by another transition.
    GatesConsumed {
        /// The height by which they were consumed.
        consumed_by_height: u64,
    },
    /// No generic read can judge this transition (it is funded by an asset
    /// lock, say): only the kind can.
    NoGenericAnswer,
}

/// A kind's answer to whether an outcome is its operation's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attribution {
    /// Proved state shows the operation's effect.
    Landed {
        /// The height it is shown at.
        height: u64,
    },
    /// Proved state shows the operation's effect absent, at a height at
    /// which its inputs were already consumed.
    NotLanded,
    /// The kind cannot tell.
    Unknown,
}

/// The proof that an outcome is durably in the wallet's state, without which
/// the engine does not close a record.
///
/// It is made only from a store that answered durable
/// ([`Self::from_store`]), or by a kind stating that the outcome leaves
/// nothing to write ([`Self::nothing_to_store`]).
#[derive(Debug)]
pub(crate) struct DurablyApplied(());

impl DurablyApplied {
    /// Store `changeset` durably through `persister`.
    pub(crate) fn from_store(
        persister: &WalletPersister,
        changeset: PlatformWalletChangeSet,
    ) -> Result<Self, ApplyError> {
        persister
            .store_durably(changeset)
            .map(|()| Self(()))
            .map_err(ApplyError::NotDurable)
    }

    /// The outcome leaves nothing to write to the wallet's state.
    pub(crate) fn nothing_to_store() -> Self {
        Self(())
    }
}

/// Why an outcome was not applied. The record stays open, and a later
/// resolution applies it again.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ApplyError {
    /// The outcome is not known to be on disk.
    #[error("the outcome is not durably stored: {0}")]
    NotDurable(NotDurable),
    /// The wallet was removed, or re-created under its id, since the handle
    /// was taken.
    #[error("the wallet was removed before the outcome was applied")]
    WalletRemoved,
    /// The kind could not build what it writes.
    #[error(transparent)]
    Handler(Box<PlatformWalletError>),
}

/// What a kind reads and writes through.
#[derive(Clone, Copy)]
pub(crate) struct HandlerContext<'a> {
    /// The wallet the operation belongs to, at the generation the caller
    /// holds the lifecycle gate of.
    pub(crate) wallet: &'a PlatformWallet,
}

impl OperationKind {
    /// The stored tag of the kind.
    pub fn tag(&self) -> u16 {
        match *self {
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => KIND_PROBE,
        }
    }

    /// The stored payload of the kind: one version byte, then its fields.
    pub fn payload(&self) -> Vec<u8> {
        match *self {
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => {
                let (attribution, height) = match probe.attribution {
                    Attribution::Landed { height } => (0u8, height),
                    Attribution::NotLanded => (1, 0),
                    Attribution::Unknown => (2, 0),
                };
                let mut payload = vec![1, attribution, u8::from(probe.stores)];
                payload.extend_from_slice(&height.to_le_bytes());
                payload
            }
        }
    }

    /// The kind stored as `tag` and `payload`, or `None` when this build
    /// does not know the tag or cannot read the payload.
    pub fn decode(tag: u16, payload: &[u8]) -> Option<Self> {
        match tag {
            #[cfg(any(test, feature = "test-utils"))]
            KIND_PROBE => {
                let &[1, attribution, stores, ref height @ ..] = payload else {
                    return None;
                };
                let height = u64::from_le_bytes(<[u8; 8]>::try_from(height).ok()?);
                Some(OperationKind::Probe(Probe {
                    attribution: match attribution {
                        0 => Attribution::Landed { height },
                        1 => Attribution::NotLanded,
                        2 => Attribution::Unknown,
                        _ => return None,
                    },
                    stores: stores != 0,
                }))
            }
            _ => None,
        }
    }

    /// Whether `evidence` shows the operation's own outcome.
    pub(crate) async fn attribute(
        &self,
        _context: HandlerContext<'_>,
        _record: &PendingOperation,
        _evidence: Evidence<'_>,
    ) -> Result<Attribution, PlatformWalletError> {
        match *self {
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => Ok(probe.attribution),
        }
    }

    /// Write `outcome` to the wallet's state. It may run more than once for
    /// one record: after a store that did not answer durable, and after a
    /// crash between the store and the record's close.
    pub(crate) async fn apply(
        &self,
        _context: HandlerContext<'_>,
        _record: &PendingOperation,
        _outcome: &OperationState,
    ) -> Result<DurablyApplied, ApplyError> {
        match *self {
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => {
                assert_eq!(
                    &_record.state, _outcome,
                    "the record a handler applies shows the outcome"
                );
                if probe.stores {
                    DurablyApplied::from_store(
                        _context.wallet.persister(),
                        PlatformWalletChangeSet::default(),
                    )
                } else {
                    Ok(DurablyApplied::nothing_to_store())
                }
            }
        }
    }
}
