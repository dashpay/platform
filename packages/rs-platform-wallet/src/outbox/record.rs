//! The record of one operation the wallet sent, or is about to send, and
//! whose outcome it does not know yet.
//!
//! The state changes are defined once here, on [`PendingOperation`], and
//! every store applies them, so a store decides where a record is kept and
//! never what it may become. A store keeps a record in the stored form these
//! types give ([`OperationKind::tag`] and [`OperationKind::payload`],
//! [`Gate::kind_tag`] and [`Gate::resource`], [`OperationState::encode`],
//! [`DispatchState::tag`]) and reads it back with their `decode`
//! counterparts, which answer `None` for what this build does not know.

use std::fmt;

use dash_sdk::platform::transition::broadcast_request::decode_submission;
use dpp::address_funds::PlatformAddress;
use dpp::dashcore::OutPoint;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::state_transition::identity_topup_from_addresses_transition::accessors::IdentityTopUpFromAddressesTransitionAccessorsV0;
use dpp::state_transition::split_form::RawStateTransition;
use dpp::state_transition::{StateTransition, StateTransitionWitnessSigned};
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;

use super::kind::{AddressTopUp, OperationKind};
use super::policy::MAX_ATTEMPTS;
use crate::wallet::platform_wallet::WalletId;

/// The code of an [`OperationState::FailedPaid`] or an
/// [`OperationState::AttemptFailedPaid`] that proved state showed without the
/// block that holds the error. No error has the code 0, which is that of a
/// transition that executed.
pub const PAID_FAILURE_CODE_NOT_KNOWN: u32 = 0;

/// The id of a pending operation, minted by the store that keeps it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationId(pub [u8; 16]);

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
pub struct IntentKey(String);

impl IntentKey {
    /// The key `key` names.
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// The key as it is stored.
    pub fn as_str(&self) -> &str {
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
pub enum Gate {
    /// A Platform address: its nonce is strict, so one spend from it is in
    /// flight at a time.
    PlatformAddress(PlatformAddress),
    /// The credit output of an asset lock transaction. Platform consumes it
    /// for one transition and one only, so of the transitions signed over
    /// it at most one executes, and the wallet signs for one operation at a
    /// time.
    AssetLockOutPoint(OutPoint),
}

/// The stored tag of [`Gate::PlatformAddress`]. Never reused.
const GATE_PLATFORM_ADDRESS: u8 = 1;
/// The stored tag of [`Gate::AssetLockOutPoint`]. Never reused.
const GATE_ASSET_LOCK_OUT_POINT: u8 = 2;

impl Gate {
    /// The stored tag of the gate's kind.
    pub fn kind_tag(&self) -> u8 {
        match self {
            Gate::PlatformAddress(_) => GATE_PLATFORM_ADDRESS,
            Gate::AssetLockOutPoint(_) => GATE_ASSET_LOCK_OUT_POINT,
        }
    }

    /// The stored bytes naming the resource within its kind.
    pub fn resource(&self) -> Vec<u8> {
        match self {
            Gate::PlatformAddress(address) => address.to_bytes(),
            // The transaction id as Core stores it, then the output index,
            // little-endian: the 36 bytes Platform keys the outpoint by.
            Gate::AssetLockOutPoint(out_point) => <[u8; 36]>::from(*out_point).to_vec(),
        }
    }

    /// The gate stored as `kind_tag` and `resource`, or `None` when this
    /// build does not know the kind or cannot read the resource.
    pub fn decode(kind_tag: u8, resource: &[u8]) -> Option<Self> {
        match kind_tag {
            GATE_PLATFORM_ADDRESS => PlatformAddress::from_bytes_exact(resource)
                .ok()
                .map(Gate::PlatformAddress),
            GATE_ASSET_LOCK_OUT_POINT => <[u8; 36]>::try_from(resource)
                .ok()
                .map(|out_point| Gate::AssetLockOutPoint(OutPoint::from(out_point))),
            _ => None,
        }
    }

    /// Whether a transition that failed and paid for it can leave enough of
    /// the resource for another transition signed over it to execute.
    fn outlives_paid_failure(&self) -> bool {
        match self {
            // A paid failure uses up the nonce, which the others share.
            Gate::PlatformAddress(_) => false,
            // Platform can take the penalty from the lock and leave the
            // rest of it to spend.
            Gate::AssetLockOutPoint(_) => true,
        }
    }
}

/// What is known of one attempt's delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchState {
    /// Its bytes are recorded and were handed to no node.
    NotYet,
    /// A dispatch was claimed: the bytes may have reached a node.
    MaybeSent,
    /// A node admitted the bytes, or already held them.
    Admitted,
    /// A node refused the bytes for a reason that another attempt of the
    /// operation answers. It is one node's word: another one may have taken
    /// them, so they can still execute.
    Refused,
}

impl DispatchState {
    /// The stored tag.
    pub fn tag(self) -> u8 {
        match self {
            DispatchState::NotYet => 0,
            DispatchState::MaybeSent => 1,
            DispatchState::Admitted => 2,
            DispatchState::Refused => 3,
        }
    }

    /// The state stored as `tag`.
    pub fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(DispatchState::NotYet),
            1 => Some(DispatchState::MaybeSent),
            2 => Some(DispatchState::Admitted),
            3 => Some(DispatchState::Refused),
            _ => None,
        }
    }
}

/// One signed transition of an operation, exactly as it is broadcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    /// The bytes of the broadcast request, byte for byte.
    pub bytes: Vec<u8>,
    /// Exact sidecar for a split transaction, absent for legacy.
    pub witness: Option<Vec<u8>>,
    /// The hash of `bytes`, the id the network knows the transition by.
    pub hash: [u8; 32],
    /// The protocol version the transition was built at.
    pub protocol_version: u32,
    /// What is known of its delivery.
    pub dispatch: DispatchState,
}

impl Attempt {
    /// The signed transition, or `None` when the stored bytes do not decode.
    pub(crate) fn transition(&self) -> Option<StateTransition> {
        let version = PlatformVersion::get(self.protocol_version).ok()?;
        decode_submission(&self.raw(), version).ok()
    }

    /// The transition as it was handed to a node.
    pub(crate) fn raw(&self) -> RawStateTransition {
        RawStateTransition {
            transaction: self.bytes.clone(),
            witness: self.witness.clone(),
        }
    }

    fn asset_lock_out_point(&self) -> Option<OutPoint> {
        self.transition()?.optional_asset_lock_proof()?.out_point()
    }

    fn matches_top_up(&self, intent: &AddressTopUp) -> bool {
        let Some(StateTransition::IdentityTopUpFromAddresses(top_up)) = self.transition() else {
            return false;
        };
        top_up.identity_id() == &intent.identity_id
            && !intent.submitted.is_empty()
            && top_up
                .inputs()
                .iter()
                .map(|(address, (nonce, _))| (address, nonce))
                .eq(intent.submitted.iter())
    }
}

/// What showed that an operation landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandedBy {
    /// A proved block holds the transition, with result code 0.
    Hash,
    /// The operation's own handler recognised its effect in proved state.
    Handler,
}

/// Why an operation can never land.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotLandReason {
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
pub enum OperationState {
    /// Recorded, and nothing was handed to a node: it can be withdrawn.
    Recorded,
    /// A dispatch was claimed: it may execute, and must be resolved.
    Dispatched,
    /// It was signed more than once, one of the attempts is proved to have
    /// failed in a block with an error it paid for, and another attempt may
    /// still execute. Nothing of it is sent any more, so that it does not pay
    /// again, and its outcome is still looked for.
    AttemptFailedPaid {
        /// The height of the block, or of a later one when proved state
        /// showed the failure and not the block itself.
        height: u64,
        /// The code of the error, or [`PAID_FAILURE_CODE_NOT_KNOWN`] until a
        /// block result gives it.
        code: u32,
    },
    /// It executed.
    Landed {
        /// The height it is known to have executed by.
        height: u64,
        /// What showed it.
        by: LandedBy,
    },
    /// It failed in a block with an error it paid for, and no attempt of it
    /// can execute any more.
    FailedPaid {
        /// The height of the block, or of a later one when proved state
        /// showed the failure and not the block itself.
        height: u64,
        /// The code of the error, or [`PAID_FAILURE_CODE_NOT_KNOWN`].
        code: u32,
    },
    /// It did not execute and never will.
    CannotLand {
        /// Why.
        reason: CannotLandReason,
    },
    /// For as long as the wallet kept asking, nothing showed whether it
    /// executed. Its inputs are consumed, so it can no longer execute, unless
    /// its kind could not show even that
    /// ([`Attribution::CannotTell`](super::kind::Attribution::CannotTell)).
    Unattributed {
        /// The height by which its inputs were consumed, or the height of the
        /// state that showed nothing of them.
        consumed_by_height: u64,
    },
    /// The user gave up on a dispatched operation whose outcome was not
    /// known, accepting that it may have executed or may still execute. The
    /// wallet no longer sends or resolves it, and it holds nothing. When is
    /// the record's `closed_at`.
    Abandoned,
}

impl OperationState {
    /// Whether the wallet is done finding the operation's outcome: every
    /// state but [`Self::Recorded`], [`Self::Dispatched`] and
    /// [`Self::AttemptFailedPaid`]. Of these, only [`Self::Abandoned`] may
    /// still execute on the network, and [`Self::Unattributed`] when nothing
    /// showed its inputs consumed.
    pub fn is_final(&self) -> bool {
        match self {
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => false,
            OperationState::Landed { .. }
            | OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. }
            | OperationState::Abandoned => true,
        }
    }

    /// Whether something of the operation was dispatched and its outcome is
    /// not known: it is resolved, and the user may give up on it.
    pub(crate) fn is_unresolved(&self) -> bool {
        match self {
            OperationState::Dispatched | OperationState::AttemptFailedPaid { .. } => true,
            OperationState::Recorded
            | OperationState::Landed { .. }
            | OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. }
            | OperationState::Abandoned => false,
        }
    }

    /// The stored form.
    pub fn encode(&self) -> StoredState {
        let (tag, height, detail) = match *self {
            OperationState::Recorded => (STATE_RECORDED, None, None),
            OperationState::Dispatched => (STATE_DISPATCHED, None, None),
            OperationState::Landed { height, by } => (
                STATE_LANDED,
                Some(height),
                Some(match by {
                    LandedBy::Hash => 0,
                    LandedBy::Handler => 1,
                }),
            ),
            OperationState::FailedPaid { height, code } => {
                (STATE_FAILED_PAID, Some(height), Some(code))
            }
            OperationState::CannotLand { reason } => (
                STATE_CANNOT_LAND,
                None,
                Some(match reason {
                    CannotLandReason::AnchorExpired => 0,
                    CannotLandReason::InputUsed => 1,
                    CannotLandReason::EffectAbsent => 2,
                }),
            ),
            OperationState::Unattributed { consumed_by_height } => {
                (STATE_UNATTRIBUTED, Some(consumed_by_height), None)
            }
            OperationState::Abandoned => (STATE_ABANDONED, None, None),
            OperationState::AttemptFailedPaid { height, code } => {
                (STATE_ATTEMPT_FAILED_PAID, Some(height), Some(code))
            }
        };
        StoredState {
            tag,
            height,
            detail,
        }
    }

    /// The state stored as `stored`, or `None` when this build does not know
    /// its tag, or its fields are not the ones the tag has.
    pub fn decode(stored: StoredState) -> Option<Self> {
        match (stored.tag, stored.height, stored.detail) {
            (STATE_RECORDED, None, None) => Some(OperationState::Recorded),
            (STATE_DISPATCHED, None, None) => Some(OperationState::Dispatched),
            (STATE_LANDED, Some(height), Some(by)) => Some(OperationState::Landed {
                height,
                by: match by {
                    0 => LandedBy::Hash,
                    1 => LandedBy::Handler,
                    _ => return None,
                },
            }),
            (STATE_FAILED_PAID, Some(height), Some(code)) => {
                Some(OperationState::FailedPaid { height, code })
            }
            (STATE_CANNOT_LAND, None, Some(reason)) => Some(OperationState::CannotLand {
                reason: match reason {
                    0 => CannotLandReason::AnchorExpired,
                    1 => CannotLandReason::InputUsed,
                    2 => CannotLandReason::EffectAbsent,
                    _ => return None,
                },
            }),
            (STATE_UNATTRIBUTED, Some(consumed_by_height), None) => {
                Some(OperationState::Unattributed { consumed_by_height })
            }
            (STATE_ABANDONED, None, None) => Some(OperationState::Abandoned),
            (STATE_ATTEMPT_FAILED_PAID, Some(height), Some(code)) => {
                Some(OperationState::AttemptFailedPaid { height, code })
            }
            _ => None,
        }
    }
}

/// The stored form of an [`OperationState`]: plain values, each for a column
/// of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredState {
    /// Which state it is.
    pub tag: u8,
    /// The height of a state that has one.
    pub height: Option<u64>,
    /// What else the state holds: what showed that the operation landed, the
    /// code of the error it or one of its attempts paid for, or why it
    /// cannot land.
    pub detail: Option<u32>,
}

/// The stored tag of [`OperationState::Recorded`], which a store reads to
/// drop, at open, what never left the wallet.
pub const STATE_RECORDED: u8 = 0;
const STATE_DISPATCHED: u8 = 1;
const STATE_LANDED: u8 = 2;
const STATE_FAILED_PAID: u8 = 3;
const STATE_CANNOT_LAND: u8 = 4;
const STATE_UNATTRIBUTED: u8 = 5;
const STATE_ABANDONED: u8 = 6;
const STATE_ATTEMPT_FAILED_PAID: u8 = 7;

/// One operation as a store lists it: its plain columns, with its kind and
/// its state read as far as this build can read them. A record this build
/// cannot load as a [`PendingOperation`] is still listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationSummary {
    /// Its id.
    pub id: OperationId,
    /// The wallet it belongs to.
    pub wallet_id: WalletId,
    /// The stored tag of its kind.
    pub kind_tag: u16,
    /// Its kind, when this build reads it.
    pub kind: Option<OperationKind>,
    /// Where it stands, when this build reads it.
    pub state: Option<OperationState>,
    /// Whether this build loads the whole record: its kind, its state, its
    /// gates and its attempts.
    pub readable: bool,
    /// Whether its outcome is durably written to the wallet's state.
    pub applied: bool,
    /// Whether it still holds its intent key and its gates.
    pub open: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub created_at: u64,
    /// When its bytes were last handed to the network.
    pub last_attempt_at: Option<u64>,
    /// How many times its bytes were sent again after the first send.
    pub rebroadcasts: u32,
    /// When it was closed.
    pub closed_at: Option<u64>,
}

impl OperationSummary {
    /// The summary of a record this build reads.
    pub fn of(operation: &PendingOperation) -> Self {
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
pub struct NotAllowed {
    /// What was asked.
    pub action: &'static str,
    /// The state that refuses it.
    pub state: OperationState,
}

/// An operation to record: what [`PendingOperation`] starts from.
#[derive(Debug, Clone)]
pub struct NewOperation {
    /// The wallet it belongs to.
    pub wallet_id: WalletId,
    /// Its kind, with what its handler needs to recognise its outcome.
    pub kind: OperationKind,
    /// The intent it holds.
    pub intent_key: IntentKey,
    /// The resources it holds.
    pub gates: Vec<Gate>,
    /// When it was recorded, in seconds since the Unix epoch.
    pub created_at: u64,
}

/// One operation the wallet recorded before sending it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingOperation {
    /// Its id.
    pub id: OperationId,
    /// The wallet it belongs to.
    pub wallet_id: WalletId,
    /// Its kind, with what its handler needs to recognise its outcome.
    pub kind: OperationKind,
    /// The intent it holds while open.
    pub intent_key: IntentKey,
    /// The resources it holds while open; empty once closed.
    pub gates: Vec<Gate>,
    /// Every transition signed for it, oldest first.
    pub attempts: Vec<Attempt>,
    /// Where it stands.
    pub state: OperationState,
    /// Whether its outcome is durably written to the wallet's state.
    pub applied: bool,
    /// When it was recorded, in seconds since the Unix epoch.
    pub created_at: u64,
    /// When its bytes were last handed to the network.
    pub last_attempt_at: Option<u64>,
    /// How many times its bytes were sent again after the first send.
    pub rebroadcasts: u32,
    /// When it was closed; `None` while it is open.
    pub closed_at: Option<u64>,
}

impl PendingOperation {
    /// The record `new` starts as, under `id`.
    pub fn recorded(id: OperationId, new: NewOperation) -> Self {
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
    pub fn is_open(&self) -> bool {
        self.closed_at.is_none()
    }

    fn refuse(&self, action: &'static str) -> NotAllowed {
        NotAllowed {
            action,
            state: self.state,
        }
    }

    /// The asset lock outpoint the operation holds, when it holds exactly
    /// one.
    fn asset_lock_out_point(&self) -> Option<OutPoint> {
        let mut held = self.gates.iter().filter_map(|gate| match gate {
            Gate::AssetLockOutPoint(out_point) => Some(*out_point),
            Gate::PlatformAddress(_) => None,
        });
        let out_point = held.next()?;
        held.next().is_none().then_some(out_point)
    }

    /// Whether another attempt may still execute after one of the operation's
    /// attempts failed and paid for it: there is another, and the failure can
    /// leave it something to spend.
    ///
    /// It goes by what the attempts spend, not by the code of the error: why
    /// one attempt was refused says nothing sure of another, which is judged
    /// at another height and can be signed at another protocol version.
    pub(crate) fn outlives_paid_failure(&self) -> bool {
        self.attempts.len() > 1 && self.gates.iter().any(Gate::outlives_paid_failure)
    }

    /// Add a signed transition: the first one before anything is dispatched,
    /// or a further one to an operation that is already dispatched.
    ///
    /// Its hash must be the hash of its bytes
    /// ([`hash_single`]): the network knows the transition by it, and a
    /// record that names another one would be resolved as that one. It is
    /// marked [`DispatchState::NotYet`]: a store drops, when it is opened,
    /// what was never claimed, so an attempt that is already out cannot be
    /// recorded as one that is not.
    ///
    /// An earlier attempt may still execute. A further attempt must spend
    /// the same address nonces or the same asset lock outpoint, so at most
    /// one can execute. A new attempt resets the count of rebroadcasts. Once
    /// an attempt is known to have failed and paid for it, no further one is
    /// taken: it could pay again.
    pub fn record_attempt(&mut self, attempt: Attempt) -> Result<(), NotAllowed> {
        let further_allowed = self.kind.allows_further_attempts();
        let further = match self.state {
            OperationState::Recorded if self.attempts.is_empty() => false,
            // Its first send claims the dispatch of the latest attempt and
            // sends the bytes it stored: a second attempt would be claimed
            // in their place.
            OperationState::Recorded => {
                return Err(self.refuse("recording a second attempt before the first dispatch"))
            }
            OperationState::Dispatched if further_allowed => true,
            OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. }
            | OperationState::Landed { .. }
            | OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. }
            | OperationState::Abandoned => return Err(self.refuse("recording an attempt")),
        };
        if !self.is_open() {
            return Err(self.refuse("recording an attempt"));
        }
        if hash_single(&attempt.bytes) != attempt.hash {
            return Err(self.refuse("recording an attempt whose hash is not its bytes'"));
        }
        if attempt.dispatch != DispatchState::NotYet {
            return Err(self.refuse("recording an attempt that is already dispatched"));
        }
        if self
            .attempts
            .iter()
            .any(|recorded| recorded.hash == attempt.hash)
        {
            return Err(self.refuse("recording an attempt that is already recorded"));
        }
        if self.attempts.len() >= MAX_ATTEMPTS {
            return Err(self.refuse("recording more attempts than an operation may hold"));
        }
        if let OperationKind::IdentityTopUpFromAddresses(intent) = &self.kind {
            if further {
                // A rebroadcast may have reached a different node. The initial
                // refusal says nothing about that send.
                let [split] = self.attempts.as_slice() else {
                    return Err(self.refuse("recording more than one top-up fallback"));
                };
                if self.rebroadcasts != 0
                    || split.dispatch != DispatchState::MaybeSent
                    || split.witness.is_none()
                    || attempt.witness.is_some()
                    || !split.matches_top_up(intent)
                    || !attempt.matches_top_up(intent)
                {
                    return Err(self.refuse("recording an invalid legacy top-up fallback"));
                }
            }
        } else if further_allowed {
            let Some(held) = self.asset_lock_out_point() else {
                return Err(self.refuse(
                    "recording an attempt of an operation that holds no single asset lock \
                     outpoint",
                ));
            };
            if attempt.asset_lock_out_point() != Some(held) {
                return Err(self.refuse(
                    "recording an attempt that does not spend the asset lock outpoint the \
                     operation holds",
                ));
            }
        }
        self.attempts.push(attempt);
        if further {
            self.rebroadcasts = 0;
        }
        Ok(())
    }

    /// Claim the first dispatch of the latest attempt: from here on its bytes
    /// may be on the network.
    pub fn claim_dispatch(&mut self, at: u64) -> Result<(), NotAllowed> {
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

    /// Note what the dispatches of the latest attempt proved. What is known
    /// only grows: an admission gives way to a refusal only. A send that was
    /// under way when an attempt was found to have failed still notes what
    /// it proved.
    ///
    /// The send of a further attempt that handed its bytes to no node takes
    /// its claim back ([`DispatchState::NotYet`]), so that the operation does
    /// not wait for an attempt that cannot execute. That is refused once the
    /// bytes were rebroadcast, which that send knows nothing of. A first
    /// attempt nothing of was sent is withdrawn instead
    /// ([`Self::check_withdraw`]).
    ///
    /// A refusal stays. An admission that comes after it is taken and changes
    /// nothing: a node that keeps the bytes it refused can answer the next
    /// send of them as if it held them.
    pub fn note_delivery(&mut self, dispatch: DispatchState) -> Result<(), NotAllowed> {
        if !self.state.is_unresolved() {
            return Err(self.refuse("noting a delivery"));
        }
        let refusal = self.refuse("noting a delivery with no attempt recorded");
        let backwards = self.refuse("noting less of a delivery than is known");
        let never_sent = self.refuse("noting a refusal of an attempt that was not sent");
        // A further attempt starts the count of rebroadcasts over.
        let sent_by_its_send_only = self.attempts.len() > 1 && self.rebroadcasts == 0;
        let attempt = self.attempts.last_mut().ok_or(refusal)?;
        match (attempt.dispatch, dispatch) {
            (DispatchState::MaybeSent, DispatchState::NotYet) if sent_by_its_send_only => {
                attempt.dispatch = dispatch
            }
            (_, DispatchState::NotYet)
            | (DispatchState::Admitted | DispatchState::Refused, DispatchState::MaybeSent) => {
                return Err(backwards)
            }
            (DispatchState::NotYet, DispatchState::Refused) => return Err(never_sent),
            (DispatchState::Refused, DispatchState::Admitted) => {}
            (DispatchState::NotYet | DispatchState::MaybeSent, DispatchState::MaybeSent)
            | (
                DispatchState::NotYet | DispatchState::MaybeSent | DispatchState::Admitted,
                DispatchState::Admitted,
            )
            | (
                DispatchState::MaybeSent | DispatchState::Admitted | DispatchState::Refused,
                DispatchState::Refused,
            ) => attempt.dispatch = dispatch,
        }
        Ok(())
    }

    /// Whether the record may be withdrawn: nothing final is known of it, no
    /// attempt of it is known to have failed in a block, no node admitted or
    /// refused it, it was never rebroadcast, and it took no further attempt
    /// after its dispatch. Withdrawing a dispatched record is the first
    /// send's claim that none of its dispatches was sent, which says nothing
    /// of a rebroadcast's, or of another attempt's.
    pub fn check_withdraw(&self) -> Result<(), NotAllowed> {
        if self.state.is_final() {
            return Err(self.refuse("withdrawing"));
        }
        if matches!(self.state, OperationState::AttemptFailedPaid { .. }) {
            return Err(self.refuse("withdrawing after an attempt failed and was paid for"));
        }
        if self.attempts.iter().any(|attempt| {
            matches!(
                attempt.dispatch,
                DispatchState::Admitted | DispatchState::Refused
            )
        }) {
            return Err(self.refuse("withdrawing after a node admitted or refused it"));
        }
        if self.rebroadcasts > 0 {
            return Err(self.refuse("withdrawing after a rebroadcast"));
        }
        // A further attempt starts the count of sends over, so the count
        // alone no longer says that nothing else was sent.
        if self.state == OperationState::Dispatched && self.attempts.len() > 1 {
            return Err(self.refuse("withdrawing after a further attempt"));
        }
        Ok(())
    }

    /// Set the outcome of a dispatched operation. Setting the outcome it
    /// already has changes nothing.
    ///
    /// [`OperationState::AttemptFailedPaid`] is set the same way and is not
    /// final: a later outcome replaces it. It is taken only while another
    /// attempt may still execute; an operation of which none may has
    /// [`OperationState::FailedPaid`] as its outcome. The first failure found
    /// is the one kept. Only one that proved state showed without its code
    /// ([`PAID_FAILURE_CODE_NOT_KNOWN`]) gives way to one that has it.
    pub fn set_outcome(&mut self, outcome: OperationState) -> Result<(), NotAllowed> {
        match outcome {
            OperationState::Recorded | OperationState::Dispatched => {
                return Err(self.refuse("setting an outcome that is not final"));
            }
            // Not an outcome: only `abandon` gives up, and closes as it does.
            OperationState::Abandoned => {
                return Err(self.refuse("setting abandoned as an outcome"));
            }
            OperationState::AttemptFailedPaid { .. }
            | OperationState::Landed { .. }
            | OperationState::FailedPaid { .. }
            | OperationState::CannotLand { .. }
            | OperationState::Unattributed { .. } => {}
        }
        if self.state == outcome {
            return Ok(());
        }
        if !self.state.is_unresolved() {
            return Err(self.refuse("setting an outcome"));
        }
        if let OperationState::AttemptFailedPaid { code, .. } = outcome {
            let gives_the_code = code != PAID_FAILURE_CODE_NOT_KNOWN
                && matches!(
                    self.state,
                    OperationState::AttemptFailedPaid {
                        code: PAID_FAILURE_CODE_NOT_KNOWN,
                        ..
                    }
                );
            if self.state != OperationState::Dispatched && !gives_the_code {
                return Err(self.refuse("setting another attempt's paid failure"));
            }
            if !self.outlives_paid_failure() {
                return Err(self.refuse(
                    "setting an attempt's paid failure when no other attempt may execute",
                ));
            }
        }
        self.state = outcome;
        Ok(())
    }

    /// Close the operation: its outcome is durably in the wallet's state, so
    /// it gives up its intent key and its gates.
    pub fn mark_applied(&mut self, at: u64) -> Result<(), NotAllowed> {
        if !self.state.is_final() || self.state == OperationState::Abandoned {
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
    pub fn abandon(&mut self, at: u64) -> Result<(), NotAllowed> {
        if !self.state.is_unresolved() || !self.is_open() {
            return Err(self.refuse("abandoning"));
        }
        self.state = OperationState::Abandoned;
        self.closed_at = Some(at);
        self.gates.clear();
        Ok(())
    }

    /// Count one more send of the latest attempt's bytes. A further attempt
    /// that was recorded and never sent (the process stopped in between) is
    /// what is sent then, so it is no longer one handed to no node. Refused
    /// once an attempt is known to have failed and paid for it.
    pub fn note_rebroadcast(&mut self, at: u64) -> Result<(), NotAllowed> {
        if self.state != OperationState::Dispatched {
            return Err(self.refuse("noting a rebroadcast"));
        }
        if let Some(attempt) = self.attempts.last_mut() {
            if attempt.dispatch == DispatchState::NotYet {
                attempt.dispatch = DispatchState::MaybeSent;
            }
        }
        self.rebroadcasts = self.rebroadcasts.saturating_add(1);
        self.last_attempt_at = Some(at);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use dpp::dashcore::Txid;

    use super::*;
    use crate::outbox::kind::Attribution;
    use crate::outbox::store_contract::{
        asset_lock_attempt, further_probe, gate, operation, out_point_gate, WALLET,
    };

    /// What the attempts spend decides whether a paid failure of one leaves
    /// the others anything: an address nonce is used up whole, an asset
    /// lock need not be. The code of the error decides nothing.
    #[test]
    fn should_leave_room_for_another_attempt_only_when_the_resource_outlives_a_paid_failure() {
        let failed = OperationState::AttemptFailedPaid {
            height: 30,
            code: 1_005,
        };
        for (gates, attempts, open) in [
            (vec![out_point_gate(1)], 2, true),
            (vec![gate(1), out_point_gate(1)], 2, true),
            (vec![out_point_gate(1)], 1, false),
            (vec![gate(1)], 2, false),
            (vec![], 2, false),
        ] {
            let mut record = PendingOperation::recorded(
                OperationId([1; 16]),
                NewOperation {
                    kind: further_probe(Attribution::Unknown),
                    ..operation(WALLET, "intent", &gates)
                },
            );
            record.attempts = (0..attempts)
                .map(|fee| asset_lock_attempt(1, fee))
                .collect();
            record.state = OperationState::Dispatched;

            assert_eq!(
                record.set_outcome(failed).is_ok(),
                open,
                "{gates:?}, {attempts} attempts"
            );
        }
    }

    /// The stored form of the gate is what a later build reads and what a
    /// host compares, so it is fixed: the tag, then the transaction id as
    /// Core stores it and the output index, little-endian.
    #[test]
    fn should_store_an_asset_lock_outpoint_gate_as_tag_2_and_its_36_bytes() {
        let txid: [u8; 32] = std::array::from_fn(|index| index as u8);
        let gate = Gate::AssetLockOutPoint(OutPoint::new(Txid::from_byte_array(txid), 0x0102_0304));
        let mut stored = txid.to_vec();
        stored.extend_from_slice(&[4, 3, 2, 1]);

        assert_eq!(gate.kind_tag(), 2);
        assert_eq!(gate.resource(), stored);
        assert_eq!(Gate::decode(2, &stored), Some(gate));
        // Not an outpoint, and not another kind's resource.
        assert_eq!(Gate::decode(2, &stored[..35]), None);
        assert_eq!(Gate::decode(2, &[stored.as_slice(), &[0]].concat()), None);
        assert_eq!(Gate::decode(GATE_PLATFORM_ADDRESS, &stored), None);
        assert_eq!(Gate::decode(3, &stored), None);
    }

    #[test]
    fn should_not_decode_a_state_whose_fields_are_not_the_ones_its_tag_has() {
        let stored = |tag, height, detail| StoredState {
            tag,
            height,
            detail,
        };
        for unreadable in [
            stored(STATE_RECORDED, Some(1), None),
            stored(STATE_DISPATCHED, None, Some(0)),
            stored(STATE_LANDED, None, Some(0)),
            stored(STATE_LANDED, Some(1), Some(2)),
            stored(STATE_FAILED_PAID, Some(1), None),
            stored(STATE_CANNOT_LAND, None, Some(3)),
            stored(STATE_UNATTRIBUTED, None, None),
            stored(STATE_ABANDONED, Some(1), None),
            stored(STATE_ATTEMPT_FAILED_PAID, Some(1), None),
            stored(STATE_ATTEMPT_FAILED_PAID, None, Some(1)),
            stored(STATE_ATTEMPT_FAILED_PAID + 1, None, None),
        ] {
            assert_eq!(OperationState::decode(unreadable), None, "{unreadable:?}");
        }
    }
}
