//! What stays with each kind of operation: recognising its own outcome, and
//! writing that outcome to the wallet's state.
//!
//! Everything else (the record, the single flight, the send, the resolution,
//! when a record is closed) is the engine's. A kind is a variant of
//! [`OperationKind`], and each of its two functions is a `match` with no
//! wildcard arm, so a new kind does not compile until it has both.

use std::collections::BTreeMap;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::prelude::{AddressNonce, Identifier};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use tokio::sync::RwLockReadGuard;

use super::record::{OperationState, PendingOperation};
use crate::changeset::PlatformWalletChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::persister::{NotDurable, WalletPersister};
use crate::wallet::PlatformWallet;

/// The kind of a pending operation, with what its handler needs to recognise
/// its outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationKind {
    /// A top-up of an identity from Platform addresses.
    IdentityTopUpFromAddresses(AddressTopUp),
    /// A withdrawal of an identity's credits to a Core address.
    IdentityCreditWithdrawal(IdentityWithdrawal),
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
    /// Whether the operation takes a further attempt after its dispatch.
    pub further_attempts: bool,
}

/// The bit of a stored probe's flags that says it stores a changeset.
#[cfg(any(test, feature = "test-utils"))]
const PROBE_STORES: u8 = 1;
/// The bit of a stored probe's flags that says it takes further attempts.
#[cfg(any(test, feature = "test-utils"))]
const PROBE_FURTHER_ATTEMPTS: u8 = 2;

/// The stored tag of [`OperationKind::Probe`]. Tags are never reused; real
/// kinds start at 1.
#[cfg(any(test, feature = "test-utils"))]
const KIND_PROBE: u16 = 0;
const KIND_IDENTITY_TOP_UP_FROM_ADDRESSES: u16 = 1;
const KIND_IDENTITY_CREDIT_WITHDRAWAL: u16 = 2;

/// What a top-up of an identity from Platform addresses was signed over:
/// what tells its own outcome from another transition's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressTopUp {
    /// The identity topped up.
    pub identity_id: Identifier,
    /// Platform's balance of the identity, read before signing.
    pub balance_before: Credits,
    /// Each input address with the nonce it was signed with.
    pub submitted: BTreeMap<PlatformAddress, AddressNonce>,
}

impl AddressTopUp {
    /// The stored payload: version 1, the identity, the balance, then each
    /// address (length-prefixed) with its nonce.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(self.identity_id.as_slice());
        payload.extend_from_slice(&self.balance_before.to_le_bytes());
        for (address, nonce) in &self.submitted {
            let address = address.to_bytes();
            // A Platform address is a type byte and a hash: far under 255.
            payload.push(address.len() as u8);
            payload.extend_from_slice(&address);
            payload.extend_from_slice(&nonce.to_le_bytes());
        }
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, rest) = payload.split_first()? else {
            return None;
        };
        let (identity_id, rest) = rest.split_first_chunk::<32>()?;
        let (balance_before, mut rest) = rest.split_first_chunk::<8>()?;
        let mut submitted = BTreeMap::new();
        while let Some((&length, entry)) = rest.split_first() {
            let (address, entry) = entry.split_at_checked(usize::from(length))?;
            let (nonce, entry) = entry.split_first_chunk::<4>()?;
            let address = PlatformAddress::from_bytes_exact(address).ok()?;
            if submitted
                .insert(address, AddressNonce::from_le_bytes(*nonce))
                .is_some()
            {
                return None;
            }
            rest = entry;
        }
        Some(Self {
            identity_id: Identifier::from(*identity_id),
            balance_before: Credits::from_le_bytes(*balance_before),
            submitted,
        })
    }
}

/// A withdrawal of an identity's credits to a Core address.
///
/// Only the identity is kept here. What tells the withdrawal's own outcome
/// from another transition's (the nonce, the output script, the amount and
/// the Core fee rate) is read from the signed bytes the record stores, so the
/// record cannot disagree with what was signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityWithdrawal {
    /// The identity the credits are withdrawn from.
    pub identity_id: Identifier,
}

impl IdentityWithdrawal {
    /// The stored payload: version 1, then the identity.
    fn payload(&self) -> Vec<u8> {
        let mut payload = vec![1];
        payload.extend_from_slice(self.identity_id.as_slice());
        payload
    }

    fn decode(payload: &[u8]) -> Option<Self> {
        let (&1, identity_id) = payload.split_first()? else {
            return None;
        };
        Some(Self {
            identity_id: Identifier::from(<[u8; 32]>::try_from(identity_id).ok()?),
        })
    }
}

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
    /// Proved state shows the operation's input consumed, so it can no
    /// longer execute, and nothing shows whether it was the operation that
    /// consumed it: the input is one that others can spend too. What a kind
    /// answers when the engine has no generic read of the input
    /// ([`Evidence::NoGenericAnswer`]) and the kind read it itself.
    InputConsumed {
        /// The height by which the input was consumed.
        by_height: u64,
    },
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
    #[cfg_attr(
        not(any(test, feature = "test-utils")),
        expect(
            dead_code,
            reason = "the one kind writes through seams that store durably"
        )
    )]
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
    #[cfg_attr(
        not(any(test, feature = "test-utils")),
        expect(dead_code, reason = "made by `DurablyApplied::from_store`")
    )]
    NotDurable(NotDurable),
    /// The wallet was removed, or re-created under its id, since the handle
    /// was taken.
    #[error("the wallet was removed before the outcome was applied")]
    WalletRemoved,
    /// A write of the outcome was refused or failed, and left its own
    /// obligation to be written later.
    #[error("the outcome was not stored")]
    NotStored,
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
        match self {
            OperationKind::IdentityTopUpFromAddresses(_) => KIND_IDENTITY_TOP_UP_FROM_ADDRESSES,
            OperationKind::IdentityCreditWithdrawal(_) => KIND_IDENTITY_CREDIT_WITHDRAWAL,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(_) => KIND_PROBE,
        }
    }

    /// The stored payload of the kind: one version byte, then its fields.
    pub fn payload(&self) -> Vec<u8> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(top_up) => top_up.payload(),
            OperationKind::IdentityCreditWithdrawal(withdrawal) => withdrawal.payload(),
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => {
                let (attribution, height) = match probe.attribution {
                    Attribution::Landed { height } => (0u8, height),
                    Attribution::NotLanded => (1, 0),
                    Attribution::Unknown => (2, 0),
                    Attribution::InputConsumed { by_height } => (3, by_height),
                };
                let flags = if probe.stores { PROBE_STORES } else { 0 }
                    | if probe.further_attempts {
                        PROBE_FURTHER_ATTEMPTS
                    } else {
                        0
                    };
                let mut payload = vec![1, attribution, flags];
                payload.extend_from_slice(&height.to_le_bytes());
                payload
            }
        }
    }

    /// The kind stored as `tag` and `payload`, or `None` when this build
    /// does not know the tag or cannot read the payload.
    pub fn decode(tag: u16, payload: &[u8]) -> Option<Self> {
        match tag {
            KIND_IDENTITY_TOP_UP_FROM_ADDRESSES => {
                AddressTopUp::decode(payload).map(OperationKind::IdentityTopUpFromAddresses)
            }
            KIND_IDENTITY_CREDIT_WITHDRAWAL => {
                IdentityWithdrawal::decode(payload).map(OperationKind::IdentityCreditWithdrawal)
            }
            #[cfg(any(test, feature = "test-utils"))]
            KIND_PROBE => {
                let &[1, attribution, flags, ref height @ ..] = payload else {
                    return None;
                };
                if flags & !(PROBE_STORES | PROBE_FURTHER_ATTEMPTS) != 0 {
                    return None;
                }
                let height = u64::from_le_bytes(<[u8; 8]>::try_from(height).ok()?);
                Some(OperationKind::Probe(Probe {
                    attribution: match attribution {
                        0 => Attribution::Landed { height },
                        1 => Attribution::NotLanded,
                        2 => Attribution::Unknown,
                        3 => Attribution::InputConsumed { by_height: height },
                        _ => return None,
                    },
                    stores: flags & PROBE_STORES != 0,
                    further_attempts: flags & PROBE_FURTHER_ATTEMPTS != 0,
                }))
            }
            _ => None,
        }
    }

    /// Whether an operation of this kind takes a further signed attempt
    /// after it is dispatched
    /// ([`PendingOperation::record_attempt`] has the rule). Only a kind
    /// whose transitions all spend one asset lock outpoint may: Platform
    /// consumes the outpoint for one of them, so the attempts exclude each
    /// other. A proved paid failure of one attempt closes the operation
    /// without waiting for the others, so such a kind may opt in only once
    /// it is shown that a paid failure of one attempt rules the others out.
    /// The same identity keys in every attempt are needed for that and may
    /// not be enough: a check that depends on the block, such as a key's
    /// expiry against the block time, can fail one attempt and pass a later
    /// one. No kind does yet.
    pub fn allows_further_attempts(&self) -> bool {
        match self {
            OperationKind::IdentityTopUpFromAddresses(_)
            | OperationKind::IdentityCreditWithdrawal(_) => false,
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => probe.further_attempts,
        }
    }

    /// Whether `evidence` shows the operation's own outcome.
    pub(crate) async fn attribute(
        &self,
        context: HandlerContext<'_>,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Result<Attribution, PlatformWalletError> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(top_up) => {
                context
                    .wallet
                    .attribute_address_top_up(top_up, evidence)
                    .await
            }
            OperationKind::IdentityCreditWithdrawal(withdrawal) => {
                context
                    .wallet
                    .attribute_identity_withdrawal(withdrawal, record, evidence)
                    .await
            }
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => Ok(probe.attribution),
        }
    }

    /// Write `outcome` to the wallet's state. It may run more than once for
    /// one record: after a store that did not answer durable, and after a
    /// crash between the store and the record's close.
    ///
    /// `lifecycle` is the held lifecycle gate of the wallet's generation,
    /// which the caller found current under it.
    pub(crate) async fn apply(
        &self,
        context: HandlerContext<'_>,
        _record: &PendingOperation,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        match self {
            OperationKind::IdentityTopUpFromAddresses(top_up) => {
                context
                    .wallet
                    .apply_address_top_up_outcome(top_up, outcome, lifecycle)
                    .await
            }
            OperationKind::IdentityCreditWithdrawal(withdrawal) => {
                context
                    .wallet
                    .apply_identity_withdrawal_outcome(withdrawal, outcome, lifecycle)
                    .await
            }
            #[cfg(any(test, feature = "test-utils"))]
            OperationKind::Probe(probe) => {
                assert_eq!(
                    &_record.state, outcome,
                    "the record a handler applies shows the outcome"
                );
                if probe.stores {
                    DurablyApplied::from_store(
                        context.wallet.persister(),
                        PlatformWalletChangeSet::default(),
                    )
                } else {
                    Ok(DurablyApplied::nothing_to_store())
                }
            }
        }
    }
}
