//! Storage abstraction for shielded wallet state.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::fmt;

use dpp::serialization::PlatformDeserializableTrusted;
use dpp::state_transition::StateTransition;

use super::balance::ShieldedBalanceSource;
use crate::wallet::platform_wallet::WalletId;

/// Identifies a single shielded "subwallet" — one Orchard account
/// within one wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubwalletId {
    /// 32-byte wallet identifier (matches `PlatformWallet::wallet_id`).
    pub wallet_id: [u8; 32],
    /// ZIP-32 account index (`m / 32' / coin_type' / account'`).
    pub account_index: u32,
}

impl SubwalletId {
    /// Construct a [`SubwalletId`] from its parts.
    pub fn new(wallet_id: [u8; 32], account_index: u32) -> Self {
        Self {
            wallet_id,
            account_index,
        }
    }
}

/// A note decrypted and owned by a specific subwallet.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedNote {
    /// Global position in the commitment tree.
    pub position: u64,
    /// Extracted note commitment (32 bytes).
    pub cmx: [u8; 32],
    /// Nullifier for detecting when spent (32 bytes).
    pub nullifier: [u8; 32],
    /// Proven platform height of the chunk fetch that surfaced the note.
    ///
    /// This is an *observed at-or-before* bound (the tip the fetch was proven at), NOT the note's
    /// inclusion height, which the proof doesn't carry. It is a grouping key only — never surface
    /// it as when the note was mined. Scan-derived activity entries carry `block_height: None`
    /// for exactly this reason, except a row dated by a sync's sighting: it takes this bound, as
    /// a live row's confirmation does.
    pub block_height: u64,
    /// Whether the nullifier was seen on-chain (spent).
    pub is_spent: bool,
    /// Note value in credits.
    pub value: u64,
    /// Serialized `orchard::Note` bytes (115 bytes).
    pub note_data: Vec<u8>,
}

/// A note this subwallet **sent**, recovered during the note scan via the wallet's Outgoing Viewing
/// Key (the Zcash outgoing-transaction- history mechanism).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedOutgoingNote {
    /// Extracted note commitment (32 bytes) of the note that was sent.
    /// Primary key — unique per on-chain output.
    pub cmx: [u8; 32],
    /// Recipient's raw Orchard address (43 bytes,
    /// `Address::to_raw_address_bytes`).
    pub recipient: Vec<u8>,
    /// Value sent, in credits.
    pub value: u64,
    /// Raw Dash memo bytes (`DashMemo`, 36 bytes).
    pub memo: Vec<u8>,
    /// Proven platform height of the chunk fetch that recovered the note — the same per-batch
    /// *observed at-or-before* bound (and grouping key) as [`ShieldedNote::block_height`]; NOT the
    /// height the send was mined at.
    pub block_height: u64,
}

/// A pending reservation that carries a recorded anchor: `(nullifier, anchor, activity_id,
/// anchor_height)`, `anchor_height` being a proved height at which `anchor` was in Platform's
/// recorded set, when known. Yielded by [`ShieldedStore::stale_pending_spends`] for the sync
/// reconcile, which releases the reservation once `anchor` is proven pruned (the spend can then
/// never execute).
pub type StalePendingSpend = ([u8; 32], [u8; 32], Option<[u8; 32]>, Option<u64>);

/// An unresolved signed transition and its durable retry guard: the signed transition bytes plus
/// everything the sync-time re-drive needs to resolve the ambiguity actively — re-broadcast the
/// transition ([`nullifiers`](Self::nullifiers) detect a landing, `anchor` feeds the prune
/// backstop, `activity_id` links the UI row, `attempts` paces the retries).
///
/// Identity-funded shields arm this record before broadcast and have no input nullifiers. Their
/// guard survives even after rebroadcasting stops. Note spends arm it before their first dispatch
/// too, and keep it unless the transition never left the wallet
/// ([`ShieldedStore::retire_undelivered_spend`]): a spend that may have reached a node may or may
/// not have executed, and a process that exits during its broadcast or its result wait leaves the
/// record to restore its notes' reservation from. Re-broadcasting the byte-identical transition is
/// fund-safe (identical nullifiers cannot be spent twice) and converts silence into a confirmation
/// (next scan sees the nullifiers spent); a spend that never lands keeps its notes held until its
/// anchor is proven pruned, or until the note scan reads another transition's action spending one
/// of them, which the saved transition's own actions tell apart (`sync::SavedSpendInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRedrive {
    /// Activity-entry id of the spend (sha256 of visible output cmxs);
    /// the spend-level key — every nullifier of one spend shares it.
    pub activity_id: [u8; 32],
    /// Platform-recorded anchor the spend was built against.
    pub anchor: [u8; 32],
    /// Nullifiers of every note the spend consumes.
    pub nullifiers: Vec<[u8; 32]>,
    /// The signed state transition, platform-serialized byte-exact as
    /// originally broadcast.
    pub st_bytes: Vec<u8>,
    /// The re-broadcasts claimed so far, each counted durably before it is sent. A note spend's
    /// are paced (`rebroadcast_pace`): past the first ones, one claim takes every sending the
    /// chain's height allowed by then, so this can exceed the number of re-broadcasts. The
    /// highest value says that the user released the record ([`Self::is_released`]).
    pub attempts: u32,
    /// A proved height at which [`Self::anchor`] was in Platform's recorded anchor set: the height
    /// of the set the spend's anchor was read from, or of a later set seen holding it
    /// ([`ShieldedStore::note_anchor_recorded`]).
    pub anchor_height: Option<u64>,
    /// A proven identity nonce has made this exact debit impossible to execute
    /// again.
    pub identity_nonce_finalized: bool,
    /// The host explicitly accepted that this payment may have executed or may
    /// still execute. Retain the signed record for reconciliation/audit, but stop
    /// automatic retries and permit separately authorized new payments.
    /// This is never a proof of failure and is always false for note spends.
    pub identity_user_abandoned: bool,
    /// What the spend was priced and built for, checked again before any recovery
    /// broadcast of [`Self::st_bytes`]: see [`SpendContext`].
    pub spend_context: Option<SpendContext>,
}

/// The [`PendingRedrive::attempts`] of a record the user released: no pace ever allows another
/// sending past it (`rebroadcast_pace`), in this build or an older one that reads the same file.
pub(crate) const RELEASED_ATTEMPTS: u32 = u32::MAX;

/// What a saved record is to the hold of a shielded transfer (`transfer_hold`).
pub(crate) enum SavedTransfer {
    /// The record of a shielded transfer that is still open.
    Open(Box<StateTransition>),
    /// The record may be one, and does not read back: its bytes do not decode, or it is a
    /// transfer saved with none of the notes it spends. What it pays is not known.
    Unreadable,
    /// Another kind of payment.
    Other,
}

impl PendingRedrive {
    /// What this record is to the hold of a shielded transfer. The hold and what a wallet
    /// removal keeps ([`ShieldedStore::purge_wallet`]) both read it here.
    pub(crate) fn saved_transfer(&self) -> SavedTransfer {
        match StateTransition::deserialize_from_bytes_trusted(&self.st_bytes) {
            Ok(transition @ StateTransition::ShieldedTransfer(_))
                if !self.nullifiers.is_empty() =>
            {
                SavedTransfer::Open(Box::new(transition))
            }
            Ok(StateTransition::ShieldedTransfer(_)) | Err(_) => SavedTransfer::Unreadable,
            Ok(_) => SavedTransfer::Other,
        }
    }

    /// Whether the user released the hold this record puts on its wallet (`transfer_hold`). The
    /// record and the reservations of its notes stay until a proof settles it, and no pass sends
    /// it again. The release is the record's own count ([`RELEASED_ATTEMPTS`]), so whatever reads
    /// the record to send it reads the release with it.
    pub(crate) fn is_released(&self) -> bool {
        self.attempts == RELEASED_ATTEMPTS
    }
}

/// A saved spend held without being armed, because the context it was saved with does not read
/// back ([`SubwalletState::quarantine_redrive`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedSpend {
    /// The notes it spends.
    pub nullifiers: Vec<[u8; 32]>,
    /// Whether it may be a shielded transfer, which holds its wallet (`transfer_hold`).
    pub(crate) holds_transfers: bool,
    /// Whether the user released that hold.
    pub(crate) released: bool,
}

/// The protocol context a note-consuming spend was selected, confirmed and built in, saved with its
/// recovery record so that no recovery path, in this process or after a restart, broadcasts the
/// saved transition once the network applies something else than it was priced for: the fee a
/// transition carries is metered at the protocol version the network runs when it executes, so a
/// transition built for one version pays out differently at another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendContext {
    /// The protocol version the spend was priced and built at: the SDK's operation version.
    pub operation_version: u32,
    /// The network protocol version the SDK had verified when the record was saved, if any.
    pub network_version: Option<u32>,
    /// The fee model the spend's fee follows.
    pub fee_kind: super::note_selection::ShieldedFeeKind,
    /// The fee the spend was selected, confirmed and built for.
    pub planned_fee: u64,
}

impl SpendContext {
    const FORMAT: u8 = 1;
    const LEN: usize = 1 + 4 + 4 + 1 + 4 + 8;

    pub(super) fn to_bytes(self) -> Option<Vec<u8>> {
        use super::note_selection::ShieldedFeeKind as Kind;
        let (tag, parameter) = match self.fee_kind {
            Kind::Base => (0u8, 0u32),
            Kind::Unshield => (1, 0),
            Kind::Withdrawal => (2, 0),
            Kind::IdentityCreate { num_keys } => (3, u32::try_from(num_keys).ok()?),
            Kind::IdentityTopUp => (4, 0),
            Kind::PrivateDocumentCreate { entry_count, .. } => {
                (5, u32::try_from(entry_count).ok()?)
            }
            Kind::PrivateDocumentCreateForTargets(targets) => {
                (6, u32::try_from(targets.as_slice().len()).ok()?)
            }
            Kind::TokenPurchase | Kind::TokenPoolSpend { .. } => return None,
        };
        let mut bytes = vec![0u8; Self::LEN];
        bytes[0] = Self::FORMAT;
        bytes[1..5].copy_from_slice(&self.operation_version.to_le_bytes());
        bytes[5..9].copy_from_slice(&self.network_version.unwrap_or(0).to_le_bytes());
        bytes[9] = tag;
        bytes[10..14].copy_from_slice(&parameter.to_le_bytes());
        bytes[14..].copy_from_slice(&self.planned_fee.to_le_bytes());
        // Only the document tags need more than one parameter. Keep the existing
        // records byte-for-byte compatible and reject truncated extensions.
        match self.fee_kind {
            Kind::PrivateDocumentCreate { entry_size, .. } => {
                bytes.extend_from_slice(&entry_size.to_le_bytes());
            }
            Kind::PrivateDocumentCreateForTargets(targets) => {
                for (entry_count, entry_size) in targets.as_slice() {
                    bytes.extend_from_slice(&entry_count.to_le_bytes());
                    bytes.extend_from_slice(&entry_size.to_le_bytes());
                }
            }
            _ => {}
        }
        Some(bytes)
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        use super::note_selection::{PrivateDocumentTargetSizes, ShieldedFeeKind as Kind};
        if bytes.len() < Self::LEN || bytes[0] != Self::FORMAT {
            return None;
        }
        let parameter = u32::from_le_bytes(bytes[10..14].try_into().ok()?);
        let fee_kind = match bytes[9] {
            5 => Kind::PrivateDocumentCreate {
                entry_count: usize::try_from(parameter).ok()?,
                entry_size: u32::from_le_bytes(bytes[Self::LEN..].try_into().ok()?),
            },
            6 => {
                let (sizes, rest) = bytes[Self::LEN..].as_chunks::<8>();
                if !rest.is_empty() || u32::try_from(sizes.len()) != Ok(parameter) {
                    return None;
                }
                Kind::PrivateDocumentCreateForTargets(PrivateDocumentTargetSizes::new(
                    sizes.iter().map(|size| {
                        let [a, b, c, d, e, f, g, h] = *size;
                        (
                            u32::from_le_bytes([a, b, c, d]),
                            u32::from_le_bytes([e, f, g, h]),
                        )
                    }),
                )?)
            }
            _ if bytes.len() != Self::LEN => return None,
            0 => Kind::Base,
            1 => Kind::Unshield,
            2 => Kind::Withdrawal,
            3 => Kind::IdentityCreate {
                num_keys: usize::try_from(parameter).ok()?,
            },
            4 => Kind::IdentityTopUp,
            _ => return None,
        };
        let network_version = u32::from_le_bytes(bytes[5..9].try_into().ok()?);
        Some(Self {
            operation_version: u32::from_le_bytes(bytes[1..5].try_into().ok()?),
            network_version: (network_version != 0).then_some(network_version),
            fee_kind,
            planned_fee: u64::from_le_bytes(bytes[14..Self::LEN].try_into().ok()?),
        })
    }
}

/// The DashPay private contact request a saved spend pays for: which identity
/// sends it to which, and its account reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateContactPayment {
    /// The identity sending the request.
    pub sender: [u8; 32],
    /// The identity it is to.
    pub recipient: [u8; 32],
    /// The request's account reference, whose version tells a rotation from
    /// the request it rotates.
    pub account_reference: u32,
}

impl PrivateContactPayment {
    pub(super) fn to_bytes(self) -> [u8; 68] {
        let mut bytes = [0u8; 68];
        bytes[..32].copy_from_slice(&self.sender);
        bytes[32..64].copy_from_slice(&self.recipient);
        bytes[64..].copy_from_slice(&self.account_reference.to_le_bytes());
        bytes
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 68 {
            return None;
        }
        Some(Self {
            sender: bytes.get(..32)?.try_into().ok()?,
            recipient: bytes.get(32..64)?.try_into().ok()?,
            account_reference: u32::from_le_bytes(bytes.get(64..)?.try_into().ok()?),
        })
    }
}

/// The DashPay contact request a saved spend pays for, kept with its record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaidContactRequest {
    /// A `privateContactRequest`, which the private payment journal keeps too.
    Private(PrivateContactPayment),
    /// A `privateContactRequestV2`, through a key exchange. Its record alone holds the two
    /// identities: the entry it appends says whether it landed.
    ThroughKeyExchange(ContactRequestPair),
}

/// The identity that sends a contact request and the one it is to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContactRequestPair {
    /// The identity sending the request.
    pub sender: [u8; 32],
    /// The identity it is to.
    pub recipient: [u8; 32],
}

impl PaidContactRequest {
    /// The two kinds have different lengths, which tell them apart.
    pub(super) fn to_bytes(self) -> Vec<u8> {
        match self {
            Self::Private(payment) => payment.to_bytes().to_vec(),
            Self::ThroughKeyExchange(pair) => [pair.sender, pair.recipient].concat(),
        }
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match bytes.as_chunks::<32>() {
            ([sender, recipient], []) => Some(Self::ThroughKeyExchange(ContactRequestPair {
                sender: *sender,
                recipient: *recipient,
            })),
            _ => PrivateContactPayment::from_bytes(bytes).map(Self::Private),
        }
    }

    pub(super) fn journaled(self) -> Option<PrivateContactPayment> {
        match self {
            Self::Private(payment) => Some(payment),
            Self::ThroughKeyExchange(_) => None,
        }
    }
}

/// The recipient of a shielded tip, staged with the saved record of the
/// transfer that pays it ([`ShieldedStore::arm_tip_redrive`]): who pays it, for
/// which normalized DPNS name, and the identity and address it pays. Built by
/// the tip send only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TipStage {
    /// The paying identity or account, as `tip_recipients::payer_key` keys it.
    pub(crate) payer: Vec<u8>,
    /// The normalized DPNS label of the name tipped.
    pub(crate) label: String,
    /// The identity id and the raw Orchard address the transfer pays.
    pub(crate) recipient: ([u8; 32], [u8; 43]),
}

/// One private contact request payment the wallet may have broadcast, as the shielded store's
/// private payment journal keeps it: the request it pays for, the commitment of the entry it
/// appends and the nullifiers its spend consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivatePaymentRecord {
    /// The account whose notes pay for it.
    pub account_index: u32,
    /// The spend's activity id, which keys its redrive record.
    pub activity_id: [u8; 32],
    /// The recorded anchor the spend was built against: once Platform no longer records it, the
    /// spend can never execute, which with an input note still unspent and the entry absent from
    /// the store proves the payment expired.
    pub anchor: [u8; 32],
    /// The proved height of the recorded-anchor set `anchor` was chosen from:
    /// the anchor was recorded then, so only its absence from a set proved at
    /// or above this height shows it pruned.
    pub anchor_height: Option<u64>,
    /// The commitment of the entry it appends, which keys the record.
    pub commitment: [u8; 32],
    /// The request it pays for.
    pub payment: PrivateContactPayment,
    /// The nullifiers of the notes its spend consumes; never empty.
    pub nullifiers: Vec<[u8; 32]>,
    /// SHA-256 of the whole entry it appends: the expiry's read of the store takes the payment as
    /// executed only for an entry that hashes to it, not for any entry that merely starts with
    /// [`Self::commitment`], which anyone who saw the commitment can append.
    pub entry_hash: Option<[u8; 32]>,
    /// The sender identity's private store read position when the payment was made: its entry is
    /// appended at or after it, so the expiry's read of the store starts there.
    pub store_position: Option<u64>,
}

/// An entry a private contact request payment appends, as its journal record
/// keeps it ([`ShieldedStore::arm_private_contact_payment`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivatePaymentEntry {
    /// The entry's first 32 bytes, which key its record.
    pub commitment: [u8; 32],
    /// SHA-256 of the whole entry ([`PrivatePaymentRecord::entry_hash`]).
    pub entry_hash: [u8; 32],
}

impl PrivatePaymentEntry {
    /// An entry of `commitment` with a placeholder hash, for tests whose
    /// expiry never reads the store.
    #[cfg(test)]
    pub(crate) fn for_commitment(commitment: [u8; 32]) -> Self {
        Self {
            commitment,
            entry_hash: [0; 32],
        }
    }
}

impl PrivatePaymentRecord {
    const UNKNOWN_ANCHOR_HEIGHT: u64 = u64::MAX;

    const FORMAT_VERSION: u8 = 4;
    const FORMAT_VERSION_WITHOUT_ENTRY_HASH: u8 = 3;
    const HEADER_LEN: usize = 1 + 4 + 32 + 32 + 8 + 32 + 32 + 32 + 4 + 2;

    pub(super) fn to_bytes(&self) -> Option<Vec<u8>> {
        let count = u16::try_from(self.nullifiers.len()).ok()?;
        if count == 0 {
            return None;
        }
        let mut bytes = Vec::with_capacity(Self::HEADER_LEN + 32 * self.nullifiers.len());
        bytes.push(Self::FORMAT_VERSION);
        bytes.extend_from_slice(&self.account_index.to_le_bytes());
        bytes.extend_from_slice(&self.activity_id);
        bytes.extend_from_slice(&self.anchor);
        bytes.extend_from_slice(
            &self
                .anchor_height
                .unwrap_or(Self::UNKNOWN_ANCHOR_HEIGHT)
                .to_le_bytes(),
        );
        bytes.extend_from_slice(&self.commitment);
        bytes.extend_from_slice(&self.payment.sender);
        bytes.extend_from_slice(&self.payment.recipient);
        bytes.extend_from_slice(&self.payment.account_reference.to_le_bytes());
        bytes.extend_from_slice(&count.to_le_bytes());
        for nullifier in &self.nullifiers {
            bytes.extend_from_slice(nullifier);
        }
        match &self.entry_hash {
            Some(hash) => {
                bytes.push(1);
                bytes.extend_from_slice(hash);
            }
            None => bytes.push(0),
        }
        match self.store_position {
            Some(position) => {
                bytes.push(1);
                bytes.extend_from_slice(&position.to_le_bytes());
            }
            None => bytes.push(0),
        }
        Some(bytes)
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (&version, rest) = bytes.split_first()?;
        if version != Self::FORMAT_VERSION && version != Self::FORMAT_VERSION_WITHOUT_ENTRY_HASH {
            return None;
        }
        let (account_index, rest) = rest.split_first_chunk::<4>()?;
        let (activity_id, rest) = rest.split_first_chunk::<32>()?;
        let (anchor, rest) = rest.split_first_chunk::<32>()?;
        let (anchor_height, rest) = rest.split_first_chunk::<8>()?;
        let (commitment, rest) = rest.split_first_chunk::<32>()?;
        let (sender, rest) = rest.split_first_chunk::<32>()?;
        let (recipient, rest) = rest.split_first_chunk::<32>()?;
        let (account_reference, rest) = rest.split_first_chunk::<4>()?;
        let (count, rest) = rest.split_first_chunk::<2>()?;
        let count = usize::from(u16::from_le_bytes(*count));
        let (nullifiers, rest) = rest.split_at_checked(32 * count)?;
        let (nullifiers, remainder) = nullifiers.as_chunks::<32>();
        if count == 0 || nullifiers.len() != count || !remainder.is_empty() {
            return None;
        }
        let (entry_hash, store_position) = if version == Self::FORMAT_VERSION {
            let (&has_hash, rest) = rest.split_first()?;
            let (entry_hash, rest) = match has_hash {
                0 => (None, rest),
                1 => {
                    let (hash, rest) = rest.split_first_chunk::<32>()?;
                    (Some(*hash), rest)
                }
                _ => return None,
            };
            let (&has_position, rest) = rest.split_first()?;
            let (store_position, rest) = match has_position {
                0 => (None, rest),
                1 => {
                    let (position, rest) = rest.split_first_chunk::<8>()?;
                    (Some(u64::from_le_bytes(*position)), rest)
                }
                _ => return None,
            };
            if !rest.is_empty() {
                return None;
            }
            (entry_hash, store_position)
        } else {
            if !rest.is_empty() {
                return None;
            }
            (None, None)
        };
        Some(Self {
            account_index: u32::from_le_bytes(*account_index),
            activity_id: *activity_id,
            anchor: *anchor,
            anchor_height: Some(u64::from_le_bytes(*anchor_height))
                .filter(|height| *height != Self::UNKNOWN_ANCHOR_HEIGHT),
            commitment: *commitment,
            payment: PrivateContactPayment {
                sender: *sender,
                recipient: *recipient,
                account_reference: u32::from_le_bytes(*account_reference),
            },
            nullifiers: nullifiers.to_vec(),
            entry_hash,
            store_position,
        })
    }
}

/// What the wallet knows about an identity debit's local recovery state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityDebitRecoveryStatus {
    /// The original signed transaction may still be retried.
    Retrying,
    /// Its nonce is unavailable; output confirmation is still missing.
    Parked,
    /// The user accepted an unknown outcome and stopped automatic recovery.
    Unknown,
}

/// An active or explicitly abandoned identity debit retained by the wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityDebitRecoveryRecord {
    pub account_index: u32,
    pub activity_id: [u8; 32],
    pub identity_id: Option<[u8; 32]>,
    pub nonce: Option<u64>,
    pub amount: Option<u64>,
    pub status: IdentityDebitRecoveryStatus,
}

/// The result of [`SubwalletState::mark_spent`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct MarkSpentOutcome {
    pub newly_spent: bool,
    pub dropped_redrives: Vec<[u8; 32]>,
}

/// Storage abstraction for shielded wallet state.
pub trait ShieldedStore: Send + Sync + 'static {
    /// The error type returned by storage operations.
    type Error: StdError + Send + Sync + 'static;

    /// Persist a newly decrypted note for `id`.
    fn save_note(&mut self, id: SubwalletId, note: &ShieldedNote) -> Result<(), Self::Error>;

    /// Return all unspent notes for `id`.
    fn get_unspent_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;

    /// The same reservation-aware sum used by sync and local balance reads.
    /// Implementations must reject sums exceeding `u64::MAX` with their storage
    /// error, rather than wrapping, saturating, or panicking.
    fn spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error>;

    /// The sum of `id`'s unspent notes a pending spend reserves, which [`Self::spendable_balance`]
    /// leaves out. Rejects a sum past `u64::MAX` as that does.
    fn reserved_balance(&self, id: SubwalletId) -> Result<u64, Self::Error>;

    /// Return all notes (spent and unspent) for `id`.
    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;

    /// One past the highest position of any note `id` holds, spent or not (0 when it holds none).
    /// Sync reads it every pass, so an implementation that can should not clone the notes.
    fn held_notes_end(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self
            .get_all_notes(id)?
            .iter()
            .map(|note| note.position.saturating_add(1))
            .max()
            .unwrap_or(0))
    }

    /// Whether `id` holds a note with `nullifier` that is already marked
    /// spent.
    fn is_note_spent(&self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .get_all_notes(id)?
            .iter()
            .any(|note| note.nullifier == *nullifier && note.is_spent))
    }

    /// `id`'s note with `nullifier`, if the store holds one. The default scans
    /// [`Self::get_all_notes`]; stores with a nullifier index should answer from it.
    fn get_note(
        &self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<Option<ShieldedNote>, Self::Error> {
        Ok(self
            .get_all_notes(id)?
            .into_iter()
            .find(|note| note.nullifier == *nullifier))
    }

    /// Mark `id`'s note with `nullifier` as spent. Returns `true`
    /// if a matching unspent note was found.
    fn mark_spent(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error>;

    /// Keep, durably, that a credit pool scan proven at `height` is about to mark notes spent,
    /// before it does: marking a fee note spent drops the saved record of the spend it paid for,
    /// and the token note sweep must not judge that spend's token notes from a token pool scan
    /// below the height that dropped it, even after a restart. A store without token pool notes
    /// keeps nothing.
    fn note_spend_scan_height(&mut self, height: u64) -> Result<(), Self::Error> {
        let _ = height;
        Ok(())
    }

    /// The highest height [`Self::note_spend_scan_height`] was given, kept
    /// across restarts: 0 when it was given none, and for a store that keeps
    /// nothing. Every saved record a scan dropped was dropped by a scan proved
    /// at or below this height, so whatever the spend of such a record wrote
    /// is in the chain's state as proved at this height or after it.
    fn spend_scan_height(&self) -> Result<u64, Self::Error> {
        Ok(0)
    }

    /// Keep, durably, that a payment of `wallet_id` for a key exchange, or for a contact request
    /// under one, settled in the block `height`. Only rises.
    ///
    /// Called before the payment's saved record is dropped, and the record stays where this fails. So
    /// whenever the wallet looks, also after a restart, it finds the record or a block that is not
    /// below the payment's, and pays for no second one before it has read that far. No other payment
    /// moves this height.
    fn note_key_exchange_settled(
        &mut self,
        wallet_id: WalletId,
        height: u64,
    ) -> Result<(), Self::Error>;

    /// The highest height [`Self::note_key_exchange_settled`] was given for `wallet_id`: 0 when it was
    /// given none.
    fn key_exchange_settled_height(&self, wallet_id: WalletId) -> Result<u64, Self::Error>;

    /// Reserve `id`'s note with `nullifier` against an in-flight spend so concurrent callers can't
    /// pick the same note. Returns `true` if the nullifier was newly added to the pending set,
    /// `false` if it was already pending.
    fn mark_pending(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error>;

    /// Release the reservation taken by [`Self::mark_pending`]. Returns `true` if the nullifier was
    /// actually pending and got removed; `false` is a no-op (paired clear from the rollback path on
    /// a transition that never marked pending, or a stale clear after the spend already promoted to
    /// `mark_spent`). Clears whoever holds it: for a resolution of the spend (a pruned anchor). A
    /// spend attempt releases its own with [`Self::clear_pending_reserved_by`].
    fn clear_pending(&mut self, id: SubwalletId, nullifier: &[u8; 32])
        -> Result<bool, Self::Error>;

    /// [`Self::mark_pending`] for the spend attempt `reservation`, which owns
    /// the reservation: only [`Self::clear_pending_reserved_by`] with the
    /// same attempt, or a resolution of the spend, clears it.
    fn mark_pending_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error>;

    /// Release `id`'s reservation of `nullifier`, and the redrive records carrying it, only while
    /// the spend attempt `reservation` still holds it ([`Self::mark_pending_by`]), compared and
    /// cleared in one call under the store lock: a stale attempt's cleanup never releases a newer
    /// attempt's notes or deletes its records. Returns whether it was released.
    fn clear_pending_reserved_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error>;

    /// Attach the recorded `anchor` the spend was built against, the proved height of the anchor
    /// set it was read from (`anchor_height`), and the linked `activity_id`, to `id`'s pending
    /// reservation for `nullifier` (taken earlier by [`Self::mark_pending`]). No-op if the
    /// nullifier is no longer pending. The sync reconcile uses the stored anchor and its height to
    /// detect a stranded spend whose anchor Platform has pruned (see
    /// [`Self::stale_pending_spends`]).
    fn set_pending_spend(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        anchor: [u8; 32],
        activity_id: [u8; 32],
        anchor_height: Option<u64>,
    ) -> Result<(), Self::Error>;

    /// Note that `anchor` was in Platform's recorded set proved at `height`: each of `id`'s
    /// reservations built on it and each of its records that carry no anchor height get `height`, a
    /// record's durably. A set proved at or above it that lacks the anchor then shows it pruned.
    /// One that already carries a height keeps it.
    fn note_anchor_recorded(
        &mut self,
        id: SubwalletId,
        anchor: &[u8; 32],
        height: u64,
    ) -> Result<(), Self::Error>;

    /// An upper bound on the size of the commitment tree any record this store
    /// loaded at open without an anchor height took its anchor from: the
    /// largest tree the store has held, kept durably across resets.
    fn legacy_anchor_tree_bound(&self) -> Option<u64> {
        None
    }

    /// Pending reservations for `id` that carry a recorded anchor — `(nullifier, anchor,
    /// activity_id, anchor_height)` per built-but-unconfirmed spend. Empty when `id` has no
    /// anchored reservations (the common case, which lets the sync reconcile skip its network
    /// round-trip). The reconcile checks each anchor against Platform's recorded set and releases
    /// the reservation via [`Self::clear_pending`] when the anchor is pruned — the spend can then
    /// never execute.
    fn stale_pending_spends(&self, id: SubwalletId) -> Result<Vec<StalePendingSpend>, Self::Error>;

    /// Persist the re-drivable record of a spend, saved before its first dispatch. Keyed by
    /// `redrive.activity_id`; re-arming the same id overwrites. Unlike the bare `mark_pending`
    /// reservations, redrive records survive a restart where the backend persists them (the file
    /// store does): on reopen both the record and its note reservations are rehydrated, so the
    /// re-drive — and the linked activity row's eventual Confirmed/Failed flip — continue across
    /// relaunches.
    fn arm_redrive(&mut self, id: SubwalletId, redrive: PendingRedrive) -> Result<(), Self::Error>;

    /// [`Self::arm_redrive`] for a shielded transfer paying the tip `tip`, whose recipient is
    /// staged with the record in one write that is durable once this returns. The staged
    /// recipient is confirmed only once the transfer's own transition is proven executed:
    /// [`Self::clear_redrive`], in the record's delete, by the send that saw it execute, a scan
    /// that read its own action, or a chain confirmation. It is dropped, leaving the confirmed one,
    /// once the transfer is proven unable to execute: [`Self::retire_undelivered_spend`],
    /// [`Self::clear_unexecuted_redrive`], and [`Self::clear_pending`] /
    /// [`Self::clear_pending_reserved_by`] while none of its notes is seen spent. A delete that
    /// proves neither ([`Self::mark_spent`]: another transition may have spent the note) leaves it
    /// undecided, read as possibly paid once its record is gone. A store that cannot keep the
    /// recipient with the record fails, and the tip is refused before it is broadcast.
    fn arm_tip_redrive(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        tip: &TipStage,
    ) -> Result<(), Self::Error>;

    /// [`Self::arm_redrive`] for a spend paying for the DashPay private contact request `payment`,
    /// which is kept with the record and dropped with it, and the private payment journal's record
    /// of each entry the spend appends (`entries`, each with the hash of the whole entry), which
    /// outlives it ([`PrivatePaymentRecord`]), with the sender's private store read position when
    /// it paid (`store_position`). All of it is saved in one write that is durable once this
    /// returns, across a crash or power loss too: the spend is broadcast only after it. A store
    /// that cannot keep all of it durably fails, and the payment is refused. `anchor_height` is the
    /// proved height of the recorded-anchor set the spend's anchor was chosen from
    /// ([`PrivatePaymentRecord::anchor_height`]).
    fn arm_private_contact_payment(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: PrivateContactPayment,
        entries: &[PrivatePaymentEntry],
        anchor_height: u64,
        store_position: Option<u64>,
    ) -> Result<(), Self::Error>;

    /// [`Self::arm_redrive`] for a spend paying for a DashPay contact request through a key exchange
    /// from and to `pair`, which is kept with the record, in the same write, and dropped with it.
    fn arm_key_exchange_request(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        pair: ContactRequestPair,
    ) -> Result<(), Self::Error>;

    /// The armed records of `wallet_id` that pay for a contact request through a key exchange, each
    /// with its account and its pair ([`Self::arm_key_exchange_request`]). Fails when one that may be
    /// such a record does not read.
    fn key_exchange_request_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(u32, PendingRedrive, ContactRequestPair)>, Self::Error>;

    /// The armed records of `wallet_id` that pay for a private contact
    /// request, each with the request ([`Self::arm_private_contact_payment`]).
    /// Fails when one of them carries an association that does not read.
    fn private_contact_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error>;

    /// Whether `wallet_id`'s private payment journal is open
    /// ([`Self::open_private_payment_journal`]): then it is authoritative for the wallet's private
    /// payments, so one marked unresolved with no record in it has resolved or was never broadcast.
    /// A journal not open yet, as in a store that was deleted or replaced, cannot tell.
    fn private_payment_journal_open(&self, wallet_id: WalletId) -> Result<bool, Self::Error>;

    /// Open `wallet_id`'s private payment journal, durably: called once a
    /// restoration of the wallet's private payments from it succeeded, before
    /// the wallet can pay. Saving a journal record opens it too.
    fn open_private_payment_journal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;

    /// Every journal record of `wallet_id`'s private payments. Fails when one of the wallet's
    /// records, or one whose wallet does not read, does not read back.
    fn private_payment_journal(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PrivatePaymentRecord>, Self::Error>;

    /// Add `records` to `wallet_id`'s journal durably, for payments whose
    /// redrive record was saved before the journal kept them.
    fn journal_private_payments(
        &mut self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error>;

    /// Remove `wallet_id`'s journal record of the entry `commitment`, once its payment provably
    /// resolved: the entry was read back, or the payment is proven expired (its anchor pruned and
    /// its entry absent from the store). Returns whether there was one. Only this call and
    /// [`Self::retire_undelivered_spend`] remove a journal record: not a note release, a redrive's
    /// removal or a purge.
    fn discharge_private_payment(
        &mut self,
        wallet_id: WalletId,
        commitment: &[u8; 32],
    ) -> Result<bool, Self::Error>;

    /// Retire the saved record of `id`'s spend `activity_id`, whose transition never left the
    /// wallet, together with the journal records of `commitments` in `id`'s wallet, the entries it
    /// would have appended. One durable write removes them all (the file store commits it on its
    /// recovery connection, at `synchronous=FULL`), so no restart finds the journal discharged
    /// while the signed transition is still saved, or the other way round.
    fn retire_undelivered_spend(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> Result<bool, Self::Error>;

    /// Every armed redrive record for `id`.
    fn pending_redrives(&self, id: SubwalletId) -> Result<Vec<PendingRedrive>, Self::Error>;

    /// Every armed redrive record for a wallet, paired with the subwallet
    /// that owns its durable row. Previously bound accounts remain visible
    /// here while they retain a wallet-wide identity-debit guard.
    fn pending_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(SubwalletId, PendingRedrive)>, Self::Error>;

    /// The attempt count ([`PendingRedrive::attempts`]) of `id`'s redrive keyed by `activity_id`,
    /// read without copying the record, or `None` when there is no such record.
    fn redrive_attempts(&self, id: SubwalletId, activity_id: &[u8; 32]) -> Option<u32>;

    /// Set the attempt count ([`PendingRedrive::attempts`]) of `id`'s redrive keyed by
    /// `activity_id` to `attempts`, durably where the backend persists the record. Returns whether
    /// there is such a record. The caller computes the count from the record under the same store
    /// write lock.
    fn set_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        attempts: u32,
    ) -> Result<bool, Self::Error>;

    /// Drop the redrive record keyed by `activity_id`: the spend executed (it was seen on chain).
    /// A tip recipient staged with it is confirmed in the same write
    /// ([`Self::arm_tip_redrive`]). Implementations also drop the record implicitly when
    /// [`Self::mark_spent`] or [`Self::clear_pending`] resolves one of its nullifiers, since a
    /// transition lands or dies atomically for all of its nullifiers.
    fn clear_redrive(&mut self, id: SubwalletId, activity_id: &[u8; 32])
        -> Result<(), Self::Error>;

    /// Drop the redrive record keyed by `activity_id` of a spend proven unable to execute (another
    /// transition spent one of its notes). A tip recipient staged with it is dropped in the same
    /// write, even when the record was already gone, leaving the confirmed one as it was
    /// ([`Self::arm_tip_redrive`]).
    fn clear_unexecuted_redrive(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), Self::Error>;

    /// Record an outgoing (sent) note recovered via OVK for `id`.
    fn record_outgoing_note(
        &mut self,
        id: SubwalletId,
        note: &ShieldedOutgoingNote,
    ) -> Result<bool, Self::Error>;

    /// Return every outgoing (sent) note recovered for `id`, in the
    /// order they were recorded.
    fn get_outgoing_notes(&self, id: SubwalletId)
        -> Result<Vec<ShieldedOutgoingNote>, Self::Error>;

    /// Upsert a derived [`ShieldedActivityEntry`] for `id`, keyed by `entry.id` (the sha256 of the
    /// visible output cmxs — see [`crate::wallet::shielded::activity`]).
    fn save_activity(
        &mut self,
        id: SubwalletId,
        entry: &super::activity::ShieldedActivityEntry,
    ) -> Result<(), Self::Error>;

    /// Return a page of derived activity for `id`, sorted for display (pendings first, then by
    /// `block_height` desc, tiebreak by `created_at_ms` then `id`), sliced by `[offset,
    /// offset+limit)`. `limit == 0` returns an empty page.
    fn get_activity(
        &self,
        id: SubwalletId,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<super::activity::ShieldedActivityEntry>, Self::Error>;

    /// Look up a single activity entry by its `entry.id`. `None` if no
    /// entry with that id exists for `id`.
    fn get_activity_by_entry_id(
        &self,
        id: SubwalletId,
        entry_id: &[u8; 32],
    ) -> Result<Option<super::activity::ShieldedActivityEntry>, Self::Error>;

    /// Return the set of all entry ids already recorded for `id`. Used by
    /// the scan deriver to skip clusters a live entry already owns.
    fn get_activity_ids(&self, id: SubwalletId) -> Result<BTreeSet<[u8; 32]>, Self::Error>;

    /// Append a note commitment to the shared tree.
    fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error>;

    /// Create a tree checkpoint at the given identifier.
    ///
    /// An identifier not above the current maximum is a no-op that returns `Ok(())`: the latest
    /// checkpoint stays where it is. Sync calls this on every pass with the tree size as the
    /// identifier, including passes that appended nothing, so a store must not fail or add a
    /// checkpoint for a repeated identifier.
    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error>;

    /// Return the current tree root (Sinsemilla anchor, 32 bytes).
    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error>;

    /// Generate a Merkle authentication path for `position` as of the checkpoint at `depth` (0 =
    /// current tree state, 1 = the previous checkpoint, and so on). Returns `Ok(None)` only when
    /// no checkpoint at that depth covers the position: the requested checkpoint depth doesn't
    /// exist, the position was appended after that checkpoint, or a restarted scan has not reached
    /// it yet. A later checkpoint covers it, so this is the case a sync resolves, and the spend
    /// path reports it as retryable (`ShieldedMerkleWitnessUnavailable`).
    ///
    /// Building a spend against an older-but-recorded checkpoint is how the wallet keeps its anchor
    /// consistent with a root Platform actually recorded: Platform records one anchor per block
    /// while an index-chunk sync routinely leaves the tree mid-block, so the depth-0 root is often
    /// one Platform never recorded.
    fn witness_at_depth(
        &self,
        position: u64,
        depth: usize,
    ) -> Result<Option<grovedb_commitment_tree::MerklePath>, Self::Error>;

    /// Generate a Merkle authentication path for `position` against the current tree state. Returns
    /// `Ok(None)` only when the tree holds the position and no checkpoint covers it yet; see
    /// [`Self::witness_at_depth`] for the full contract.
    fn witness(
        &self,
        position: u64,
    ) -> Result<Option<grovedb_commitment_tree::MerklePath>, Self::Error> {
        self.witness_at_depth(position, 0)
    }

    /// Number of leaves currently in the shared commitment tree
    /// (= highest appended position + 1, or 0 when empty).
    ///
    /// This is the append watermark for the tree itself, distinct from any per-subwallet
    /// `last_synced_note_index`. The sync path gates [`Self::append_commitment`] on this value —
    /// never on a per-subwallet watermark — so a re-fetch from a chunk boundary (forced when a
    /// lagging subwallet rewinds the fetch start) re-appends nothing already in the tree.
    /// Double-append corrupts the shardtree's internal nodes and makes per-position witnesses
    /// resolve against inconsistent roots ("Anchor not found in the recorded anchors tree" at spend
    /// time).
    ///
    /// It also bounds where a scan starts: a watermark may be ahead of the tree (restarting
    /// the scan empties the tree, and a host can still hand back the watermark it stored), and a scan that
    /// started there would append the commitments it fetched at the wrong positions.
    fn tree_size(&self) -> Result<u64, Self::Error>;

    /// Sync watermark for `id`: the count of note positions already scanned, i.e. the next global
    /// commitment-tree index to scan. `0` means nothing scanned yet; `N` means positions `0..N` are
    /// done. Exclusive upper bound — *not* the last index scanned (scanning through position `N-1`
    /// sets this to `N`).
    fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error>;

    /// Persist the sync watermark (next index to scan) for `id`. Only a pass that reached the tip
    /// calls this: the setter also records the scan coverage and the `ScannedThisSession` balance
    /// source behind [`local_account_balance`](Self::local_account_balance).
    fn set_last_synced_note_index(
        &mut self,
        id: SubwalletId,
        index: u64,
    ) -> Result<(), Self::Error>;

    /// Drop the per-subwallet state (decrypted notes, spent marks, `last_synced_note_index`,
    /// nullifier checkpoints, pending reservations, saved spends) of every subwallet belonging to
    /// `wallet_id`, except what a shielded transfer that is still open leaves on file
    /// ([`PendingRedrive::saved_transfer`]): its record, or one that may be one and does not read
    /// back and that the user has not released. Each stays with the reservations of the notes it
    /// spends. The shared commitment tree is left untouched — it's a chain-wide
    /// structure, not per-wallet. Used when a wallet is removed, so a later re-bind syncs from
    /// index 0 rather than resuming behind the stale watermark.
    ///
    /// Removing a wallet does not cancel a transfer that may have been sent, so its record
    /// outlives the removal: a wallet added again under the same id is held by it
    /// (`transfer_hold`), finds the notes it spends reserved once a scan restores them, and
    /// settles it as any other. The file store also drops such a record once its anchor is proven
    /// pruned while its wallet is away (`NetworkShieldedCoordinator::sync`).
    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;

    /// Drop the account-scoped state and nullifier-backed redrives for exactly
    /// one subwallet, leaving every other subwallet and the shared commitment
    /// tree intact. Empty-nullifier identity-debit guards are wallet-wide and
    /// survive until authenticated resolution or an explicit wallet purge.
    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error>;
}

/// In-flight-spend bookkeeping for a single reserved nullifier.
#[derive(Debug, Clone, Default)]
pub(super) struct PendingSpend {
    /// The recorded anchor the spend was built against, once known.
    /// `None` while the note is reserved but the spend isn't built yet.
    pub anchor: Option<[u8; 32]>,
    /// The linked activity-log entry id, so a released reservation can
    /// flip its "Pending" row to "Failed" instead of stranding it.
    pub activity_id: Option<[u8; 32]>,
    /// The spend attempt that reserved the note ([`ShieldedStore::mark_pending_by`]), whose release
    /// clears it only while it still holds it.
    pub reservation: Option<u64>,
    /// A proved height at which `anchor` was in Platform's recorded set
    /// ([`PendingRedrive::anchor_height`]), when known.
    pub anchor_height: Option<u64>,
}

/// Per-subwallet note + sync state used by both the in-memory and file-backed stores. Kept in this
/// module so both share the exact same shape and the persister callback can serialize it without
/// re-defining the structure on the host side.
#[derive(Debug, Default, Clone)]
pub(super) struct SubwalletState {
    /// All known notes (spent + unspent), in insertion order.
    pub notes: Vec<ShieldedNote>,
    /// Nullifier → index into `notes`, for O(1) `mark_spent`.
    pub nullifier_index: BTreeMap<[u8; 32], usize>,
    /// Sync watermark: count of note positions scanned = the next
    /// global index to scan (exclusive). `0` = nothing scanned yet.
    pub last_synced_index: u64,
    /// Session-only provenance; durable watermarks are still ordinary u64 rows.
    pub last_scanned_index: Option<u64>,
    /// Whether a completed scan or a restored sync state set
    /// `last_scanned_index`. Only a purge of the state removes it.
    pub completed_a_scan: bool,
    pub balance_source: ShieldedBalanceSource,
    /// Nullifiers of notes currently being spent in an in-flight transition, mapped to the
    /// [`PendingSpend`] bookkeeping the sync reconcile needs. Excluded from `unspent_notes()` so
    /// concurrent callers can't double-select. Held in memory; a reservation whose spend has saved
    /// no record yet dies with the process, but a reservation belonging to an armed
    /// [`PendingRedrive`], which a spend saves before its first dispatch, is rehydrated on
    /// file-store open (the redrive row carries its nullifiers), so a spend that may have been
    /// broadcast keeps its notes reserved across restarts.
    pub pending_nullifiers: BTreeMap<[u8; 32], PendingSpend>,
    /// Armed re-drivable unconfirmed spends, keyed by activity id. See [`PendingRedrive`]. Kept
    /// consistent with `pending_nullifiers`: resolving any of a redrive's nullifiers (mark_spent /
    /// clear_pending) drops the whole record — a transition lands or dies atomically for all its
    /// nullifiers.
    pub redrives: BTreeMap<[u8; 32], PendingRedrive>,
    /// Records whose saved spend context did not read back, by activity id, with the
    /// nullifiers they carry. Their reservations are held like an armed record's, but they
    /// are never armed: no recovery pass can see them, so none re-broadcasts them. They go
    /// as an armed record does, when any of their nullifiers resolves.
    pub quarantined_redrives: BTreeMap<[u8; 32], QuarantinedSpend>,
    /// Notes this subwallet SENT, recovered via OVK during the scan.
    /// Append-only send history in recording order.
    pub outgoing_notes: Vec<ShieldedOutgoingNote>,
    /// `cmx` set of recorded outgoing notes, for O(log n) idempotency
    /// on `record_outgoing_note` (Orchard cmx is globally unique).
    pub outgoing_cmx_index: BTreeSet<[u8; 32]>,
    /// Derived activity entries keyed by `entry.id` (sha256 of the
    /// visible output cmxs).
    pub activity: BTreeMap<[u8; 32], super::activity::ShieldedActivityEntry>,
}

impl SubwalletState {
    pub(super) fn save_note(&mut self, note: &ShieldedNote) {
        if let Some(&existing_idx) = self.nullifier_index.get(&note.nullifier) {
            let existing = &mut self.notes[existing_idx];
            let was_spent = existing.is_spent;
            *existing = note.clone();
            existing.is_spent |= was_spent;
            return;
        }
        let idx = self.notes.len();
        self.nullifier_index.insert(note.nullifier, idx);
        self.notes.push(note.clone());
    }

    /// The unspent notes a pending spend reserves (`reserved`), or the ones free to select. The
    /// one place that tells them apart: every unspent note is in exactly one of the two.
    fn unspent_notes_where(&self, reserved: bool) -> impl Iterator<Item = &ShieldedNote> {
        self.notes.iter().filter(move |note| {
            !note.is_spent && self.pending_nullifiers.contains_key(&note.nullifier) == reserved
        })
    }

    fn unspent_credits_where(&self, reserved: bool) -> Option<u64> {
        self.unspent_notes_where(reserved)
            .try_fold(0u64, |total, note| total.checked_add(note.value))
    }

    pub(super) fn unspent_notes(&self) -> Vec<ShieldedNote> {
        self.unspent_notes_where(false).cloned().collect()
    }

    pub(super) fn spendable_balance(&self) -> Option<u64> {
        self.unspent_credits_where(false)
    }

    pub(super) fn reserved_balance(&self) -> Option<u64> {
        self.unspent_credits_where(true)
    }

    pub(super) fn all_notes(&self) -> Vec<ShieldedNote> {
        self.notes.clone()
    }

    /// One past the highest position of any held note (0 when none), without cloning the notes.
    pub(super) fn held_notes_end(&self) -> u64 {
        self.notes
            .iter()
            .map(|note| note.position.saturating_add(1))
            .max()
            .unwrap_or(0)
    }

    pub(super) fn note(&self, nullifier: &[u8; 32]) -> Option<&ShieldedNote> {
        self.nullifier_index
            .get(nullifier)
            .map(|&idx| &self.notes[idx])
    }

    pub(super) fn is_spent(&self, nullifier: &[u8; 32]) -> bool {
        self.nullifier_index
            .get(nullifier)
            .is_some_and(|&idx| self.notes[idx].is_spent)
    }

    pub(super) fn mark_spent(&mut self, nullifier: &[u8; 32]) -> MarkSpentOutcome {
        let Some(&idx) = self.nullifier_index.get(nullifier) else {
            return MarkSpentOutcome::default();
        };
        let newly_spent = !self.notes[idx].is_spent;
        self.notes[idx].is_spent = true;
        self.pending_nullifiers.remove(nullifier);
        let dropped = self.drop_redrives_containing(nullifier);
        MarkSpentOutcome {
            newly_spent,
            dropped_redrives: dropped,
        }
    }

    pub(super) fn drop_redrives_containing(&mut self, nullifier: &[u8; 32]) -> Vec<[u8; 32]> {
        let dropped: Vec<[u8; 32]> = self
            .redrives
            .iter()
            .filter(|(_, r)| r.nullifiers.contains(nullifier))
            .map(|(id, _)| *id)
            .collect();
        for id in &dropped {
            self.redrives.remove(id);
        }
        let mut dropped = dropped;
        self.quarantined_redrives.retain(|id, spend| {
            let hit = spend.nullifiers.contains(nullifier);
            if hit {
                dropped.push(*id);
            }
            !hit
        });
        dropped
    }

    pub(super) fn mark_pending(&mut self, nullifier: &[u8; 32]) -> bool {
        match self.pending_nullifiers.entry(*nullifier) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(PendingSpend::default());
                true
            }
            std::collections::btree_map::Entry::Occupied(_) => false,
        }
    }

    pub(super) fn mark_pending_by(&mut self, nullifier: &[u8; 32], reservation: u64) -> bool {
        match self.pending_nullifiers.entry(*nullifier) {
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(PendingSpend {
                    reservation: Some(reservation),
                    ..PendingSpend::default()
                });
                true
            }
            std::collections::btree_map::Entry::Occupied(_) => false,
        }
    }

    pub(super) fn clear_pending_reserved_by(
        &mut self,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> bool {
        if self
            .pending_nullifiers
            .get(nullifier)
            .is_some_and(|pending| pending.reservation == Some(reservation))
        {
            self.clear_pending(nullifier)
        } else {
            false
        }
    }

    pub(super) fn set_pending_spend(
        &mut self,
        nullifier: &[u8; 32],
        anchor: [u8; 32],
        activity_id: [u8; 32],
        anchor_height: Option<u64>,
    ) {
        if let Some(pending) = self.pending_nullifiers.get_mut(nullifier) {
            pending.anchor = Some(anchor);
            pending.activity_id = Some(activity_id);
            pending.anchor_height = anchor_height;
        }
    }

    pub(super) fn note_anchor_recorded(&mut self, anchor: &[u8; 32], height: u64) -> Vec<[u8; 32]> {
        for pending in self.pending_nullifiers.values_mut() {
            if pending.anchor == Some(*anchor) && pending.anchor_height.is_none() {
                pending.anchor_height = Some(height);
            }
        }
        let mut noted = Vec::new();
        for redrive in self.redrives.values_mut() {
            if redrive.anchor == *anchor && redrive.anchor_height.is_none() {
                redrive.anchor_height = Some(height);
                noted.push(redrive.activity_id);
            }
        }
        noted
    }

    pub(super) fn redrives_without_anchor_height(&self, anchor: &[u8; 32]) -> Vec<[u8; 32]> {
        self.redrives
            .values()
            .filter(|redrive| redrive.anchor == *anchor && redrive.anchor_height.is_none())
            .map(|redrive| redrive.activity_id)
            .collect()
    }

    pub(super) fn stale_pending_spends(&self) -> Vec<StalePendingSpend> {
        self.pending_nullifiers
            .iter()
            .filter_map(|(nullifier, spend)| {
                spend
                    .anchor
                    .map(|anchor| (*nullifier, anchor, spend.activity_id, spend.anchor_height))
            })
            .collect()
    }

    pub(super) fn clear_pending(&mut self, nullifier: &[u8; 32]) -> bool {
        let removed = self.pending_nullifiers.remove(nullifier).is_some();
        if removed {
            self.drop_redrives_containing(nullifier);
        }
        removed
    }

    /// Hold the reservation of a record whose spend context is unreadable, without arming
    /// it: its notes stay out of selection and the balance, and it is never re-broadcast.
    pub(super) fn quarantine_redrive(&mut self, redrive: &PendingRedrive) {
        for n in &redrive.nullifiers {
            self.mark_pending(n);
            self.set_pending_spend(
                n,
                redrive.anchor,
                redrive.activity_id,
                redrive.anchor_height,
            );
        }
        self.quarantined_redrives.insert(
            redrive.activity_id,
            QuarantinedSpend {
                nullifiers: redrive.nullifiers.clone(),
                holds_transfers: !matches!(redrive.saved_transfer(), SavedTransfer::Other),
                released: redrive.is_released(),
            },
        );
    }

    pub(super) fn arm_redrive(&mut self, redrive: PendingRedrive) {
        self.redrives.insert(redrive.activity_id, redrive);
    }

    /// What a wallet removal keeps of this account ([`ShieldedStore::purge_wallet`]), each with
    /// the reservations of the notes it spends, and nothing else: the records of its shielded
    /// transfers that are still open, and those that hold it because they do not read back and
    /// the user has not released them. `None` when it has none.
    pub(super) fn kept_through_removal(&self) -> Option<Self> {
        let mut kept = Self::default();
        for (activity_id, record) in &self.redrives {
            let stays = match record.saved_transfer() {
                SavedTransfer::Open(_) => true,
                SavedTransfer::Unreadable => !record.is_released(),
                SavedTransfer::Other => false,
            };
            if stays {
                for nullifier in &record.nullifiers {
                    kept.mark_pending(nullifier);
                    kept.set_pending_spend(
                        nullifier,
                        record.anchor,
                        record.activity_id,
                        record.anchor_height,
                    );
                }
                kept.redrives.insert(*activity_id, record.clone());
            }
        }
        for (activity_id, spend) in &self.quarantined_redrives {
            if spend.holds_transfers && !spend.released {
                for nullifier in &spend.nullifiers {
                    if let Some(pending) = self.pending_nullifiers.get(nullifier) {
                        kept.pending_nullifiers.insert(*nullifier, pending.clone());
                    }
                }
                kept.quarantined_redrives
                    .insert(*activity_id, spend.clone());
            }
        }
        (!kept.redrives.is_empty() || !kept.quarantined_redrives.is_empty()).then_some(kept)
    }

    /// The ids of the records of this account that hold its wallet because they do not read back
    /// (`transfer_hold`), and that the user has not released.
    pub(super) fn unreadable_transfers(&self) -> Vec<[u8; 32]> {
        self.redrives
            .iter()
            .filter(|(_, record)| {
                !record.is_released()
                    && matches!(record.saved_transfer(), SavedTransfer::Unreadable)
            })
            .map(|(activity_id, _)| *activity_id)
            .chain(
                self.quarantined_redrives
                    .iter()
                    .filter(|(_, spend)| spend.holds_transfers && !spend.released)
                    .map(|(activity_id, _)| *activity_id),
            )
            .collect()
    }

    /// Mark the record `activity_id` released, armed or quarantined.
    pub(super) fn release_record(&mut self, activity_id: &[u8; 32]) {
        if let Some(record) = self.redrives.get_mut(activity_id) {
            record.attempts = RELEASED_ATTEMPTS;
        }
        if let Some(spend) = self.quarantined_redrives.get_mut(activity_id) {
            spend.released = true;
        }
    }

    pub(super) fn pending_redrives(&self) -> Vec<PendingRedrive> {
        self.redrives.values().cloned().collect()
    }

    pub(super) fn identity_redrives(&self) -> Vec<PendingRedrive> {
        self.redrives
            .values()
            .filter(|redrive| redrive.nullifiers.is_empty())
            .cloned()
            .collect()
    }

    pub(super) fn redrive_attempts(&self, activity_id: &[u8; 32]) -> Option<u32> {
        self.redrives.get(activity_id).map(|r| r.attempts)
    }

    pub(super) fn set_redrive_attempts(&mut self, activity_id: &[u8; 32], attempts: u32) -> bool {
        self.redrives
            .get_mut(activity_id)
            .map(|redrive| redrive.attempts = attempts)
            .is_some()
    }

    pub(super) fn clear_redrive(&mut self, activity_id: &[u8; 32]) {
        self.redrives.remove(activity_id);
    }

    /// Record an outgoing (sent) note. Idempotent by `cmx`: returns `true` if newly recorded,
    /// `false` if a note with that `cmx` was already present.
    pub(super) fn record_outgoing_note(&mut self, note: &ShieldedOutgoingNote) -> bool {
        if !self.outgoing_cmx_index.insert(note.cmx) {
            return false;
        }
        self.outgoing_notes.push(note.clone());
        true
    }

    pub(super) fn outgoing_notes(&self) -> Vec<ShieldedOutgoingNote> {
        self.outgoing_notes.clone()
    }

    pub(super) fn save_activity(&mut self, entry: &super::activity::ShieldedActivityEntry) {
        self.activity.insert(entry.id, entry.clone());
    }

    pub(super) fn activity_page(
        &self,
        offset: usize,
        limit: usize,
    ) -> Vec<super::activity::ShieldedActivityEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let mut all: Vec<super::activity::ShieldedActivityEntry> =
            self.activity.values().cloned().collect();
        super::activity::sort_activity_for_display(&mut all);
        all.into_iter().skip(offset).take(limit).collect()
    }

    pub(super) fn activity_by_id(
        &self,
        entry_id: &[u8; 32],
    ) -> Option<super::activity::ShieldedActivityEntry> {
        self.activity.get(entry_id).cloned()
    }

    pub(super) fn activity_ids(&self) -> BTreeSet<[u8; 32]> {
        self.activity.keys().copied().collect()
    }
}

/// Trivial error type for the in-memory store (infallible in practice).
#[derive(Debug, Clone)]
pub struct InMemoryStoreError(String);

impl fmt::Display for InMemoryStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl StdError for InMemoryStoreError {}

/// In-memory implementation of [`ShieldedStore`] for tests and
/// short-lived wallets.
#[derive(Debug, Default)]
pub struct InMemoryShieldedStore {
    subwallets: BTreeMap<SubwalletId, SubwalletState>,
    commitments: Vec<[u8; 32]>,
    marked_positions: Vec<bool>,
    checkpoints: Vec<u32>,
    anchor: [u8; 32],
    paid_contact_requests: BTreeMap<(SubwalletId, [u8; 32]), PaidContactRequest>,
    private_payment_journal: BTreeMap<(WalletId, [u8; 32]), PrivatePaymentRecord>,
    private_payment_journals: BTreeSet<WalletId>,
    key_exchange_settled: BTreeMap<WalletId, u64>,
}

impl InMemoryShieldedStore {
    /// Create a new empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn checkpoint_ids(&self) -> &[u32] {
        &self.checkpoints
    }
}

impl ShieldedStore for InMemoryShieldedStore {
    type Error = InMemoryStoreError;

    fn save_note(&mut self, id: SubwalletId, note: &ShieldedNote) -> Result<(), Self::Error> {
        self.subwallets.entry(id).or_default().save_note(note);
        Ok(())
    }

    fn get_unspent_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::unspent_notes)
            .unwrap_or_default())
    }

    fn spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        self.subwallets
            .get(&id)
            .map_or(Some(0), SubwalletState::spendable_balance)
            .ok_or_else(|| InMemoryStoreError("spendable shielded balance exceeds u64".to_string()))
    }

    fn reserved_balance(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        self.subwallets
            .get(&id)
            .map_or(Some(0), SubwalletState::reserved_balance)
            .ok_or_else(|| InMemoryStoreError("reserved shielded balance exceeds u64".to_string()))
    }

    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::all_notes)
            .unwrap_or_default())
    }

    fn held_notes_end(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map_or(0, SubwalletState::held_notes_end))
    }

    fn is_note_spent(&self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .is_some_and(|state| state.is_spent(nullifier)))
    }

    fn get_note(
        &self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<Option<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .and_then(|state| state.note(nullifier))
            .cloned())
    }

    fn mark_spent(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .get_mut(&id)
            .map(|sw| sw.mark_spent(nullifier).newly_spent)
            .unwrap_or(false))
    }

    fn note_key_exchange_settled(
        &mut self,
        wallet_id: WalletId,
        height: u64,
    ) -> Result<(), Self::Error> {
        let settled = self.key_exchange_settled.entry(wallet_id).or_default();
        *settled = height.max(*settled);
        Ok(())
    }

    fn key_exchange_settled_height(&self, wallet_id: WalletId) -> Result<u64, Self::Error> {
        Ok(self
            .key_exchange_settled
            .get(&wallet_id)
            .copied()
            .unwrap_or_default())
    }

    fn mark_pending(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .entry(id)
            .or_default()
            .mark_pending(nullifier))
    }

    fn clear_pending(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .get_mut(&id)
            .map(|sw| sw.clear_pending(nullifier))
            .unwrap_or(false))
    }

    fn mark_pending_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .entry(id)
            .or_default()
            .mark_pending_by(nullifier, reservation))
    }

    fn clear_pending_reserved_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error> {
        let released = self
            .subwallets
            .get_mut(&id)
            .is_some_and(|sw| sw.clear_pending_reserved_by(nullifier, reservation));
        Ok(released)
    }

    fn set_pending_spend(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        anchor: [u8; 32],
        activity_id: [u8; 32],
        anchor_height: Option<u64>,
    ) -> Result<(), Self::Error> {
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.set_pending_spend(nullifier, anchor, activity_id, anchor_height);
        }
        Ok(())
    }

    fn note_anchor_recorded(
        &mut self,
        id: SubwalletId,
        anchor: &[u8; 32],
        height: u64,
    ) -> Result<(), Self::Error> {
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.note_anchor_recorded(anchor, height);
        }
        Ok(())
    }

    fn stale_pending_spends(&self, id: SubwalletId) -> Result<Vec<StalePendingSpend>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::stale_pending_spends)
            .unwrap_or_default())
    }

    fn arm_redrive(&mut self, id: SubwalletId, redrive: PendingRedrive) -> Result<(), Self::Error> {
        self.paid_contact_requests
            .remove(&(id, redrive.activity_id));
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
    }

    /// Keeps no tip recipients, so a tip is refused before it is broadcast.
    fn arm_tip_redrive(
        &mut self,
        _id: SubwalletId,
        _redrive: PendingRedrive,
        _tip: &TipStage,
    ) -> Result<(), Self::Error> {
        Err(InMemoryStoreError(
            "the in-memory store keeps no tip recipients".to_string(),
        ))
    }

    fn arm_private_contact_payment(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: PrivateContactPayment,
        entries: &[PrivatePaymentEntry],
        anchor_height: u64,
        store_position: Option<u64>,
    ) -> Result<(), Self::Error> {
        if redrive.nullifiers.is_empty() {
            return Err(InMemoryStoreError(
                "a private payment's record spends no note".to_string(),
            ));
        }
        if !entries.is_empty() {
            self.private_payment_journals.insert(id.wallet_id);
        }
        for entry in entries {
            self.private_payment_journal.insert(
                (id.wallet_id, entry.commitment),
                PrivatePaymentRecord {
                    account_index: id.account_index,
                    activity_id: redrive.activity_id,
                    anchor: redrive.anchor,
                    anchor_height: Some(anchor_height),
                    commitment: entry.commitment,
                    payment,
                    nullifiers: redrive.nullifiers.clone(),
                    entry_hash: Some(entry.entry_hash),
                    store_position,
                },
            );
        }
        self.paid_contact_requests.insert(
            (id, redrive.activity_id),
            PaidContactRequest::Private(payment),
        );
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
    }

    fn arm_key_exchange_request(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        pair: ContactRequestPair,
    ) -> Result<(), Self::Error> {
        self.paid_contact_requests.insert(
            (id, redrive.activity_id),
            PaidContactRequest::ThroughKeyExchange(pair),
        );
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
    }

    fn key_exchange_request_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(u32, PendingRedrive, ContactRequestPair)>, Self::Error> {
        Ok(self
            .pending_redrives_for_wallet(wallet_id)?
            .into_iter()
            .filter_map(|(id, redrive)| {
                match self.paid_contact_requests.get(&(id, redrive.activity_id)) {
                    Some(PaidContactRequest::ThroughKeyExchange(pair)) => {
                        Some((id.account_index, redrive, *pair))
                    }
                    Some(PaidContactRequest::Private(_)) | None => None,
                }
            })
            .collect())
    }

    fn private_contact_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error> {
        Ok(self
            .pending_redrives_for_wallet(wallet_id)?
            .into_iter()
            .filter_map(|(id, redrive)| {
                self.paid_contact_requests
                    .get(&(id, redrive.activity_id))
                    .and_then(|paid| paid.journaled())
                    .map(|payment| (redrive, payment))
            })
            .collect())
    }

    fn private_payment_journal_open(&self, wallet_id: WalletId) -> Result<bool, Self::Error> {
        Ok(self.private_payment_journals.contains(&wallet_id))
    }

    fn open_private_payment_journal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        self.private_payment_journals.insert(wallet_id);
        Ok(())
    }

    fn private_payment_journal(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PrivatePaymentRecord>, Self::Error> {
        Ok(self
            .private_payment_journal
            .range((wallet_id, [0u8; 32])..=(wallet_id, [u8::MAX; 32]))
            .map(|(_, record)| record.clone())
            .collect())
    }

    fn journal_private_payments(
        &mut self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        if records.iter().any(|record| record.nullifiers.is_empty()) {
            return Err(InMemoryStoreError(
                "a private payment's record spends no note".to_string(),
            ));
        }
        if !records.is_empty() {
            self.private_payment_journals.insert(wallet_id);
        }
        for record in records {
            self.private_payment_journal
                .insert((wallet_id, record.commitment), record.clone());
        }
        Ok(())
    }

    fn discharge_private_payment(
        &mut self,
        wallet_id: WalletId,
        commitment: &[u8; 32],
    ) -> Result<bool, Self::Error> {
        Ok(self
            .private_payment_journal
            .remove(&(wallet_id, *commitment))
            .is_some())
    }

    fn retire_undelivered_spend(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> Result<bool, Self::Error> {
        let Some(subwallet) = self
            .subwallets
            .get_mut(&id)
            .filter(|subwallet| subwallet.redrive_attempts(activity_id) == Some(0))
        else {
            return Ok(false);
        };
        subwallet.clear_redrive(activity_id);
        self.paid_contact_requests.remove(&(id, *activity_id));
        for commitment in commitments {
            self.private_payment_journal
                .remove(&(id.wallet_id, *commitment));
        }
        Ok(true)
    }

    fn pending_redrives(&self, id: SubwalletId) -> Result<Vec<PendingRedrive>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::pending_redrives)
            .unwrap_or_default())
    }

    fn pending_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(SubwalletId, PendingRedrive)>, Self::Error> {
        Ok(self
            .subwallets
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .flat_map(|(id, subwallet)| {
                subwallet
                    .pending_redrives()
                    .into_iter()
                    .map(|redrive| (*id, redrive))
            })
            .collect())
    }

    fn redrive_attempts(&self, id: SubwalletId, activity_id: &[u8; 32]) -> Option<u32> {
        self.subwallets
            .get(&id)
            .and_then(|sw| sw.redrive_attempts(activity_id))
    }

    fn set_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        attempts: u32,
    ) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .get_mut(&id)
            .is_some_and(|sw| sw.set_redrive_attempts(activity_id, attempts)))
    }

    fn clear_redrive(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), Self::Error> {
        if let Some(sw) = self.subwallets.get_mut(&id) {
            sw.clear_redrive(activity_id);
        }
        Ok(())
    }

    fn clear_unexecuted_redrive(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<(), Self::Error> {
        self.clear_redrive(id, activity_id)
    }

    fn record_outgoing_note(
        &mut self,
        id: SubwalletId,
        note: &ShieldedOutgoingNote,
    ) -> Result<bool, Self::Error> {
        Ok(self
            .subwallets
            .entry(id)
            .or_default()
            .record_outgoing_note(note))
    }

    fn get_outgoing_notes(
        &self,
        id: SubwalletId,
    ) -> Result<Vec<ShieldedOutgoingNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::outgoing_notes)
            .unwrap_or_default())
    }

    fn save_activity(
        &mut self,
        id: SubwalletId,
        entry: &super::activity::ShieldedActivityEntry,
    ) -> Result<(), Self::Error> {
        self.subwallets.entry(id).or_default().save_activity(entry);
        Ok(())
    }

    fn get_activity(
        &self,
        id: SubwalletId,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<super::activity::ShieldedActivityEntry>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(|sw| sw.activity_page(offset, limit))
            .unwrap_or_default())
    }

    fn get_activity_by_entry_id(
        &self,
        id: SubwalletId,
        entry_id: &[u8; 32],
    ) -> Result<Option<super::activity::ShieldedActivityEntry>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .and_then(|sw| sw.activity_by_id(entry_id)))
    }

    fn get_activity_ids(&self, id: SubwalletId) -> Result<BTreeSet<[u8; 32]>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::activity_ids)
            .unwrap_or_default())
    }

    fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error> {
        self.commitments.push(*cmx);
        self.marked_positions.push(marked);
        Ok(())
    }

    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error> {
        if self
            .checkpoints
            .last()
            .is_some_and(|&last| checkpoint_id <= last)
        {
            return Ok(());
        }
        self.checkpoints.push(checkpoint_id);
        Ok(())
    }

    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error> {
        Ok(self.anchor)
    }

    fn witness_at_depth(
        &self,
        _position: u64,
        _depth: usize,
    ) -> Result<Option<grovedb_commitment_tree::MerklePath>, Self::Error> {
        Err(InMemoryStoreError(
            "Merkle witness not supported in in-memory store".into(),
        ))
    }

    fn tree_size(&self) -> Result<u64, Self::Error> {
        Ok(self.commitments.len() as u64)
    }

    fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(|sw| sw.last_synced_index)
            .unwrap_or(0))
    }

    fn set_last_synced_note_index(
        &mut self,
        id: SubwalletId,
        index: u64,
    ) -> Result<(), Self::Error> {
        let state = self.subwallets.entry(id).or_default();
        state.last_synced_index = index;
        state.last_scanned_index = Some(index);
        state.completed_a_scan = true;
        state.balance_source = ShieldedBalanceSource::ScannedThisSession;
        Ok(())
    }

    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        let kept: Vec<(SubwalletId, SubwalletState)> = self
            .subwallets
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .filter_map(|(id, state)| Some((*id, state.kept_through_removal()?)))
            .collect();
        self.subwallets.retain(|id, _| id.wallet_id != wallet_id);
        self.subwallets.extend(kept);
        self.paid_contact_requests
            .retain(|(id, _), _| id.wallet_id != wallet_id);
        self.key_exchange_settled.remove(&wallet_id);
        Ok(())
    }

    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error> {
        let identity_redrives = self
            .subwallets
            .get(&id)
            .map(SubwalletState::identity_redrives)
            .unwrap_or_default();
        self.subwallets.remove(&id);
        if !identity_redrives.is_empty() {
            let retained = self.subwallets.entry(id).or_default();
            for redrive in identity_redrives {
                retained.arm_redrive(redrive);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
