//! The record of one operation the wallet sent, or is about to send, and
//! whose outcome it does not know yet.
//!
//! The state changes are defined once here, on [`PendingOperation`], and
//! every store applies them, so a store decides where a record is kept and
//! never what it may become.

use std::fmt;

use dpp::address_funds::PlatformAddress;

use super::kind::OperationKind;
use crate::wallet::platform_wallet::WalletId;

/// The id of a pending operation, minted by the store that keeps it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct OperationId(pub(crate) [u8; 16]);

impl fmt::Display for OperationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl fmt::Debug for OperationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OperationId({self})")
    }
}

/// What the user asked for, as far as a second request for it must be
/// refused: at most one open operation of a wallet holds a given key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct IntentKey(String);

impl IntentKey {
    /// The key `key` names.
    pub(crate) fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// The key as it is stored.
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// A resource an open operation holds, which no other operation of the
/// wallet may spend from until the first one is closed.
///
/// The unit is the resource, not the nonce the operation signed for it: a
/// second spend from the same resource would either sign the same nonce or
/// could not execute before the first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Gate {
    /// A Platform address: its nonce is strict, so one spend from it is in
    /// flight at a time.
    PlatformAddress(PlatformAddress),
}

/// The stored tag of [`Gate::PlatformAddress`]. Never reused.
const GATE_PLATFORM_ADDRESS: u8 = 1;

impl Gate {
    /// The stored tag of the gate's kind.
    pub(crate) fn kind_tag(&self) -> u8 {
        match self {
            Gate::PlatformAddress(_) => GATE_PLATFORM_ADDRESS,
        }
    }

    /// The stored bytes naming the resource within its kind.
    pub(crate) fn resource(&self) -> Vec<u8> {
        match self {
            Gate::PlatformAddress(address) => address.to_bytes(),
        }
    }

    /// The gate stored as `kind_tag` and `resource`, or `None` when this
    /// build does not know the kind or cannot read the resource.
    pub(crate) fn decode(kind_tag: u8, resource: &[u8]) -> Option<Self> {
        match kind_tag {
            GATE_PLATFORM_ADDRESS => PlatformAddress::from_bytes_exact(resource)
                .ok()
                .map(Gate::PlatformAddress),
            _ => None,
        }
    }
}

/// What is known of one attempt's delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DispatchState {
    /// Its bytes are recorded and were handed to no node.
    NotYet,
    /// A dispatch was claimed: the bytes may have reached a node.
    MaybeSent,
    /// A node admitted the bytes, or already held them.
    Admitted,
}

impl DispatchState {
    /// The stored tag.
    pub(crate) fn tag(self) -> u8 {
        match self {
            DispatchState::NotYet => 0,
            DispatchState::MaybeSent => 1,
            DispatchState::Admitted => 2,
        }
    }

    /// The state stored as `tag`.
    pub(crate) fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(DispatchState::NotYet),
            1 => Some(DispatchState::MaybeSent),
            2 => Some(DispatchState::Admitted),
            _ => None,
        }
    }
}

/// One signed transition of an operation, exactly as it is broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attempt {
    /// The bytes of the broadcast request, byte for byte.
    pub(crate) bytes: Vec<u8>,
    /// The hash of `bytes`, the id the network knows the transition by.
    pub(crate) hash: [u8; 32],
    /// The protocol version the transition was built at.
    pub(crate) protocol_version: u32,
    /// What is known of its delivery.
    pub(crate) dispatch: DispatchState,
}

/// What showed that an operation landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LandedBy {
    /// A proved block holds the transition, with result code 0.
    Hash,
    /// The operation's own handler recognised its effect in proved state.
    Handler,
}

/// Why an operation can never land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CannotLandReason {
    /// A shielded spend's anchor is gone from its pool.
    AnchorExpired,
    /// Another transition took one of its inputs while another was free.
    InputUsed,
    /// Its inputs are consumed, and what it would have written is proved
    /// absent.
    EffectAbsent,
}

/// Where an operation stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OperationState {
    /// Recorded, and nothing was handed to a node: it can be withdrawn.
    Recorded,
    /// A dispatch was claimed: it may execute, and must be resolved.
    Dispatched,
    /// It executed.
    Landed {
        /// The height it is known to have executed by.
        height: u64,
        /// What showed it.
        by: LandedBy,
    },
    /// A proved block holds it with an error it paid for.
    FailedPaid {
        /// The height of the block.
        height: u64,
        /// The code of the error.
        code: u32,
    },
    /// It did not execute and never will.
    CannotLand {
        /// Why.
        reason: CannotLandReason,
    },
    /// Its inputs are consumed, so it can no longer execute, and its handler
    /// could not tell whether it was the one that consumed them.
    Unattributed {
        /// The height by which its inputs were consumed.
        consumed_by_height: u64,
    },
    /// The user gave up on a dispatched operation whose outcome was not
    /// known, accepting that it may have executed or may still execute. The
    /// wallet no longer sends or resolves it, and it holds nothing.
    Abandoned {
        /// When, in seconds since the Unix epoch.
        at: u64,
    },
}

impl OperationState {
    /// Whether the wallet is done finding the operation's outcome: every
    /// state but [`Self::Recorded`] and [`Self::Dispatched`]. Of these, only
    /// [`Self::Abandoned`] may still execute on the network.
    pub(crate) fn is_final(&self) -> bool {
        !matches!(self, OperationState::Recorded | OperationState::Dispatched)
    }

    /// The stored tag and data.
    pub(crate) fn encode(&self) -> (u8, Vec<u8>) {
        match *self {
            OperationState::Recorded => (STATE_RECORDED, Vec::new()),
            OperationState::Dispatched => (STATE_DISPATCHED, Vec::new()),
            OperationState::Landed { height, by } => {
                let mut data = height.to_le_bytes().to_vec();
                data.push(match by {
                    LandedBy::Hash => 0,
                    LandedBy::Handler => 1,
                });
                (STATE_LANDED, data)
            }
            OperationState::FailedPaid { height, code } => {
                let mut data = height.to_le_bytes().to_vec();
                data.extend_from_slice(&code.to_le_bytes());
                (STATE_FAILED_PAID, data)
            }
            OperationState::CannotLand { reason } => (
                STATE_CANNOT_LAND,
                vec![match reason {
                    CannotLandReason::AnchorExpired => 0,
                    CannotLandReason::InputUsed => 1,
                    CannotLandReason::EffectAbsent => 2,
                }],
            ),
            OperationState::Unattributed { consumed_by_height } => (
                STATE_UNATTRIBUTED,
                consumed_by_height.to_le_bytes().to_vec(),
            ),
            OperationState::Abandoned { at } => (STATE_ABANDONED, at.to_le_bytes().to_vec()),
        }
    }

    /// The state stored as `tag` and `data`, or `None` when it does not read.
    pub(crate) fn decode(tag: u8, data: &[u8]) -> Option<Self> {
        let height = || {
            data.get(..8)
                .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
                .map(u64::from_le_bytes)
        };
        match tag {
            STATE_RECORDED if data.is_empty() => Some(OperationState::Recorded),
            STATE_DISPATCHED if data.is_empty() => Some(OperationState::Dispatched),
            STATE_LANDED if data.len() == 9 => Some(OperationState::Landed {
                height: height()?,
                by: match data[8] {
                    0 => LandedBy::Hash,
                    1 => LandedBy::Handler,
                    _ => return None,
                },
            }),
            STATE_FAILED_PAID if data.len() == 12 => Some(OperationState::FailedPaid {
                height: height()?,
                code: u32::from_le_bytes(<[u8; 4]>::try_from(&data[8..12]).ok()?),
            }),
            STATE_CANNOT_LAND if data.len() == 1 => Some(OperationState::CannotLand {
                reason: match data[0] {
                    0 => CannotLandReason::AnchorExpired,
                    1 => CannotLandReason::InputUsed,
                    2 => CannotLandReason::EffectAbsent,
                    _ => return None,
                },
            }),
            STATE_UNATTRIBUTED if data.len() == 8 => Some(OperationState::Unattributed {
                consumed_by_height: height()?,
            }),
            STATE_ABANDONED if data.len() == 8 => Some(OperationState::Abandoned { at: height()? }),
            _ => None,
        }
    }
}

/// The stored tag of [`OperationState::Recorded`], which a store reads to
/// drop, at open, what never left the wallet.
pub(crate) const STATE_RECORDED: u8 = 0;
const STATE_DISPATCHED: u8 = 1;
const STATE_LANDED: u8 = 2;
const STATE_FAILED_PAID: u8 = 3;
const STATE_CANNOT_LAND: u8 = 4;
const STATE_UNATTRIBUTED: u8 = 5;
/// The stored tag of [`OperationState::Abandoned`], which a store writes to
/// a row it cannot otherwise read.
pub(crate) const STATE_ABANDONED: u8 = 6;

/// One operation as a store lists it: its plain columns, with its kind and
/// its state read as far as this build can read them. A row this build
/// cannot load as a [`PendingOperation`] is still listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OperationSummary {
    /// Its id.
    pub(crate) id: OperationId,
    /// The wallet it belongs to.
    pub(crate) wallet_id: WalletId,
    /// The stored tag of its kind.
    pub(crate) kind_tag: u16,
    /// Its kind, when this build reads it.
    pub(crate) kind: Option<OperationKind>,
    /// Where it stands, when this build reads it.
    pub(crate) state: Option<OperationState>,
    /// Whether this build loads the whole record: its kind, its state, its
    /// gates and its attempts.
    pub(crate) readable: bool,
    /// Whether its outcome is durably written to the wallet's state.
    pub(crate) applied: bool,
    /// Whether it still holds its intent key and its gates.
    pub(crate) open: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub(crate) created_at: u64,
    /// When its bytes were last handed to the network.
    pub(crate) last_attempt_at: Option<u64>,
    /// How many times its bytes were sent again after the first send.
    pub(crate) rebroadcasts: u32,
    /// When it was closed.
    pub(crate) closed_at: Option<u64>,
}

impl OperationSummary {
    /// The summary of a record this build reads.
    pub(crate) fn of(operation: &PendingOperation) -> Self {
        Self {
            id: operation.id,
            wallet_id: operation.wallet_id,
            kind_tag: operation.kind.tag(),
            kind: Some(operation.kind.clone()),
            state: Some(operation.state),
            readable: true,
            applied: operation.applied,
            open: operation.is_open(),
            created_at: operation.created_at,
            last_attempt_at: operation.last_attempt_at,
            rebroadcasts: operation.rebroadcasts,
            closed_at: operation.closed_at,
        }
    }
}

/// A change a record's state does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotAllowed {
    /// What was asked.
    pub(crate) action: &'static str,
    /// The state that refuses it.
    pub(crate) state: OperationState,
}

/// An operation to record: what [`PendingOperation`] starts from.
#[derive(Debug, Clone)]
pub(crate) struct NewOperation {
    /// The wallet it belongs to.
    pub(crate) wallet_id: WalletId,
    /// Its kind, with what its handler needs to recognise its outcome.
    pub(crate) kind: OperationKind,
    /// The intent it holds.
    pub(crate) intent_key: IntentKey,
    /// The resources it holds.
    pub(crate) gates: Vec<Gate>,
    /// When it was recorded, in seconds since the Unix epoch.
    pub(crate) created_at: u64,
}

/// One operation the wallet recorded before sending it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingOperation {
    /// Its id.
    pub(crate) id: OperationId,
    /// The wallet it belongs to.
    pub(crate) wallet_id: WalletId,
    /// Its kind, with what its handler needs to recognise its outcome.
    pub(crate) kind: OperationKind,
    /// The intent it holds while open.
    pub(crate) intent_key: IntentKey,
    /// The resources it holds while open; empty once closed.
    pub(crate) gates: Vec<Gate>,
    /// Every transition signed for it, oldest first.
    pub(crate) attempts: Vec<Attempt>,
    /// Where it stands.
    pub(crate) state: OperationState,
    /// Whether its outcome is durably written to the wallet's state.
    pub(crate) applied: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub(crate) created_at: u64,
    /// When its bytes were last handed to the network.
    pub(crate) last_attempt_at: Option<u64>,
    /// How many times its bytes were sent again after the first send.
    pub(crate) rebroadcasts: u32,
    /// When it was closed; `None` while it is open.
    pub(crate) closed_at: Option<u64>,
}

impl PendingOperation {
    /// The record `new` starts as, under `id`.
    pub(crate) fn recorded(id: OperationId, new: NewOperation) -> Self {
        Self {
            id,
            wallet_id: new.wallet_id,
            kind: new.kind,
            intent_key: new.intent_key,
            gates: new.gates,
            attempts: Vec::new(),
            state: OperationState::Recorded,
            applied: false,
            created_at: new.created_at,
            last_attempt_at: None,
            rebroadcasts: 0,
            closed_at: None,
        }
    }

    /// Whether the operation still holds its intent key and its gates.
    pub(crate) fn is_open(&self) -> bool {
        self.closed_at.is_none()
    }

    fn refuse(&self, action: &'static str) -> NotAllowed {
        NotAllowed {
            action,
            state: self.state,
        }
    }

    /// Add a signed transition, before anything is dispatched.
    pub(crate) fn record_attempt(&mut self, attempt: Attempt) -> Result<(), NotAllowed> {
        if self.state != OperationState::Recorded || !self.is_open() {
            return Err(self.refuse("recording an attempt"));
        }
        self.attempts.push(attempt);
        Ok(())
    }

    /// Claim the first dispatch of the latest attempt: from here on its bytes
    /// may be on the network.
    pub(crate) fn claim_dispatch(&mut self, at: u64) -> Result<(), NotAllowed> {
        if self.state != OperationState::Recorded || !self.is_open() {
            return Err(self.refuse("claiming a dispatch"));
        }
        let refusal = self.refuse("claiming a dispatch with no attempt recorded");
        let attempt = self.attempts.last_mut().ok_or(refusal)?;
        attempt.dispatch = DispatchState::MaybeSent;
        self.state = OperationState::Dispatched;
        self.last_attempt_at = Some(at);
        Ok(())
    }

    /// Note what the dispatches of the latest attempt proved.
    pub(crate) fn note_delivery(&mut self, dispatch: DispatchState) -> Result<(), NotAllowed> {
        if self.state != OperationState::Dispatched {
            return Err(self.refuse("noting a delivery"));
        }
        let refusal = self.refuse("noting a delivery with no attempt recorded");
        self.attempts.last_mut().ok_or(refusal)?.dispatch = dispatch;
        Ok(())
    }

    /// Whether the record may be withdrawn: nothing final is known of it.
    /// Withdrawing a dispatched record is the caller's claim that no dispatch
    /// was ever sent.
    pub(crate) fn check_withdraw(&self) -> Result<(), NotAllowed> {
        if self.state.is_final() {
            return Err(self.refuse("withdrawing"));
        }
        Ok(())
    }

    /// Set the outcome of a dispatched operation. Setting the outcome it
    /// already has changes nothing.
    pub(crate) fn set_outcome(&mut self, outcome: OperationState) -> Result<(), NotAllowed> {
        if !outcome.is_final() {
            return Err(self.refuse("setting an outcome that is not final"));
        }
        if self.state == outcome {
            return Ok(());
        }
        if self.state != OperationState::Dispatched {
            return Err(self.refuse("setting an outcome"));
        }
        self.state = outcome;
        Ok(())
    }

    /// Close the operation: its outcome is durably in the wallet's state, so
    /// it gives up its intent key and its gates.
    pub(crate) fn mark_applied(&mut self, at: u64) -> Result<(), NotAllowed> {
        if !self.state.is_final() || matches!(self.state, OperationState::Abandoned { .. }) {
            return Err(self.refuse("marking applied"));
        }
        self.applied = true;
        if self.closed_at.is_none() {
            self.closed_at = Some(at);
        }
        self.gates.clear();
        Ok(())
    }

    /// Give up on a dispatched operation: it is closed, holding nothing,
    /// without an outcome. Its bytes may have executed or may still execute.
    pub(crate) fn abandon(&mut self, at: u64) -> Result<(), NotAllowed> {
        if self.state != OperationState::Dispatched || !self.is_open() {
            return Err(self.refuse("abandoning"));
        }
        self.state = OperationState::Abandoned { at };
        self.closed_at = Some(at);
        self.gates.clear();
        Ok(())
    }

    /// Count one more send of the same bytes.
    pub(crate) fn note_rebroadcast(&mut self, at: u64) -> Result<(), NotAllowed> {
        if self.state != OperationState::Dispatched {
            return Err(self.refuse("noting a rebroadcast"));
        }
        self.rebroadcasts = self.rebroadcasts.saturating_add(1);
        self.last_attempt_at = Some(at);
        Ok(())
    }
}
