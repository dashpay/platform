//! Storage abstraction for shielded wallet state.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::fmt;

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
    /// it as when the note was mined (scan-derived activity entries carry `block_height: None` for
    /// exactly this reason).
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
/// backstop, `activity_id` links the UI row, `attempts` bounds the retries.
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
    /// Re-broadcast attempts made so far.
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
    /// For a one-time-key CLAIM record: the local DIP-9 identity slot the
    /// original attempt was creating the identity at. `None` for every
    /// ordinary spend redrive (which registers no identity), and for claim
    /// records written before this field existed.
    ///
    /// Persisted rather than derived because it appears NOWHERE in
    /// `st_bytes` — it is a purely local placement, so the transition cannot
    /// witness it and a resume has nothing else to check a retry's slot
    /// against. Without it a retry could present the original keys with a
    /// different index and `IdentityManager::add_identity` would insert into
    /// an occupied slot without complaint (#4313 review finding 5d4d6efa).
    pub identity_index: Option<u32>,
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

    pub(super) fn to_bytes(self) -> Option<[u8; Self::LEN]> {
        use super::note_selection::ShieldedFeeKind as Kind;
        let (tag, parameter) = match self.fee_kind {
            Kind::Base => (0u8, 0u32),
            Kind::Unshield => (1, 0),
            Kind::Withdrawal => (2, 0),
            Kind::IdentityCreate { num_keys } => (3, u32::try_from(num_keys).ok()?),
            Kind::IdentityTopUp => (4, 0),
            Kind::PrivateDocumentCreate { .. }
            | Kind::TokenPurchase
            | Kind::TokenPoolSpend { .. } => return None,
        };
        let mut bytes = [0u8; Self::LEN];
        bytes[0] = Self::FORMAT;
        bytes[1..5].copy_from_slice(&self.operation_version.to_le_bytes());
        bytes[5..9].copy_from_slice(&self.network_version.unwrap_or(0).to_le_bytes());
        bytes[9] = tag;
        bytes[10..14].copy_from_slice(&parameter.to_le_bytes());
        bytes[14..].copy_from_slice(&self.planned_fee.to_le_bytes());
        Some(bytes)
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        use super::note_selection::ShieldedFeeKind as Kind;
        if bytes.len() != Self::LEN || bytes[0] != Self::FORMAT {
            return None;
        }
        let parameter = u32::from_le_bytes(bytes[10..14].try_into().ok()?);
        let fee_kind = match bytes[9] {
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
            planned_fee: u64::from_le_bytes(bytes[14..].try_into().ok()?),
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

    /// Return all notes (spent and unspent) for `id`.
    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;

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

    /// Increment the attempt counter on `id`'s redrive keyed by `activity_id`, returning the new
    /// count (`0` when no such record exists).
    fn bump_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<u32, Self::Error>;

    /// Drop the redrive record keyed by `activity_id` — the spend resolved (landed, definitively
    /// rejected, or released by the anchor-prune backstop). Implementations also drop the record
    /// implicitly when [`Self::mark_spent`] or [`Self::clear_pending`] resolves one of its
    /// nullifiers, since a transition lands or dies atomically for all of its nullifiers.
    fn clear_redrive(&mut self, id: SubwalletId, activity_id: &[u8; 32])
        -> Result<(), Self::Error>;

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
    /// the tree holds the position and no checkpoint at that depth covers it: the requested
    /// checkpoint depth doesn't exist, or the position was appended after that checkpoint. A later
    /// checkpoint covers it, so this is the case a sync resolves, and the spend path reports it as
    /// retryable (`ShieldedMerkleWitnessUnavailable`).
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

    /// Drop ALL in-memory per-subwallet state (decrypted notes, spent marks,
    /// `last_synced_note_index`, nullifier checkpoints, pending reservations) for every subwallet
    /// belonging to `wallet_id`. The shared commitment tree is left untouched — it's a chain-wide
    /// structure, not per-wallet. Used when a wallet is removed or its shielded binding is cleared
    /// so a later re-bind resyncs from index 0 rather than resuming behind the stale watermark.
    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;

    /// Drop the account-scoped state and nullifier-backed redrives for exactly
    /// one subwallet, leaving every other subwallet and the shared commitment
    /// tree intact. Empty-nullifier identity-debit guards are wallet-wide and
    /// survive until authenticated resolution or an explicit wallet purge.
    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error>;

    /// Drop ALL in-memory per-subwallet state for every subwallet of every wallet. The shared
    /// commitment tree is left untouched. Used by `NetworkShieldedCoordinator::clear()`.
    fn purge_all_subwallets(&mut self) -> Result<(), Self::Error>;

    // ── Removal tombstones ─────────────────────────────────────────────

    /// Record that `wallet_id` has been removed and its
    /// [`purge_wallet`](Self::purge_wallet) is NOT yet confirmed complete.
    ///
    /// Written by `NetworkShieldedCoordinator::unregister_wallet_with` past
    /// its commit point and BEFORE it attempts the purge, then dropped by
    /// [`clear_wallet_removal`](Self::clear_wallet_removal) once that purge
    /// actually succeeds.
    ///
    /// # Why this has to be durable
    ///
    /// The coordinator remembers an unfinished purge in an in-memory
    /// `deferred_purges` set, and a newly opened coordinator starts with that
    /// set EMPTY. A process death between the removal and a successful purge
    /// therefore lost the deferral entirely, leaving this wallet's rows —
    /// decrypted notes, pending claims, activity, and a `last_synced_note_index`
    /// that restore only ever advances — to be inherited by a later
    /// re-registration of the same id, which would then report caught-up and
    /// skip the historical notes the purge existed to force a rescan of
    /// (#4313 review finding 5ca995a0d2aa).
    ///
    /// Written BEFORE the purge rather than only on its failure, because a
    /// crash *during* the purge orphans exactly the same rows and leaves no
    /// failure to react to. A tombstone that outlives a purge which actually
    /// succeeded costs one idempotent no-op purge on a later pass; a missing
    /// one costs the rows forever. Idempotent.
    fn record_wallet_removal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;

    /// Drop `wallet_id`'s removal tombstone. Called only once its purge has
    /// completed, so an outstanding tombstone means "this wallet's state may
    /// still be here" and nothing weaker. Idempotent, and a no-op for a wallet
    /// that has none.
    fn clear_wallet_removal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;

    /// Every wallet id whose removal tombstone is still outstanding, ascending.
    ///
    /// The durable half of the coordinator's deferred-purge set: it is what a
    /// freshly opened coordinator (a relaunched process) has instead of that
    /// set, and what lets startup, every sync pass, and a re-registration find
    /// orphaned state they never witnessed being orphaned.
    fn outstanding_wallet_removals(&self) -> Result<Vec<WalletId>, Self::Error>;

    /// Empty the shared commitment tree back to zero leaves.
    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error>;

    // ── Lifecycle admission (store-level, cross-instance) ──────────────
    //
    // See the [`LifecycleAdmission`] module docs for the protocol and its
    // correctness argument. These five methods exist on the STORE, not on the
    // coordinator, because the store is the only object two coordinators —
    // or two processes — sharing the same backing state actually have in
    // common (`dashpay/platform#4313`).

    /// Admit a one-time-key claim for `wallet_id`, or refuse it because a
    /// destructive lifecycle operation holds admission over that scope.
    ///
    /// On `Ok(true)` a claim lease keyed by `token` is durable and live until
    /// `now_ms + lease_ms`; the caller owns it until it calls
    /// [`Self::end_claim_admission`]. On `Ok(false)` nothing was written and
    /// the caller must not touch the claim record.
    ///
    /// Implementations MUST make the barrier check and the lease insert one
    /// atomic step against every other admission operation on the same
    /// underlying state.
    fn begin_claim_admission(
        &mut self,
        wallet_id: WalletId,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error>;

    /// Arm `redrive` **only if** the claim lease `token` is still live,
    /// re-stamping that lease to `now_ms + lease_ms` in the same atomic step.
    ///
    /// Returns `Ok(false)` — with nothing written — when the lease has expired
    /// or was already released. Callers fail the claim closed on `false`: the
    /// record is the only handle that recovers a padded single-note claim, so
    /// broadcasting without it is unrecoverable.
    ///
    /// Arming under the lease rather than next to it is what closes the gap
    /// between "the claim checked that it was admitted" and "the claim wrote
    /// the record": the two are one transaction, so a destructive operation
    /// cannot slot in between them.
    ///
    /// # The claim-key gate
    ///
    /// The same step ALSO refuses — `Ok(false)`, nothing written — when a live
    /// [claim-key reservation](Self::reserve_one_time_claim_key) covers
    /// `(id.wallet_id, redrive.activity_id)` under a *different* token. That is
    /// what makes the `INSERT OR REPLACE` below structurally unable to clobber
    /// another claimant's record rather than merely unlikely to
    /// (#4313 review finding cr-9d0e1a44): a second claimant that somehow
    /// reached this call without owning the key is stopped at the storage
    /// layer, in the same transaction that would have overwritten the row.
    ///
    /// Ordinary spend redrives are unaffected — they never take a claim-key
    /// reservation, so no live row covers their activity id and the gate is a
    /// no-op for them.
    fn arm_redrive_under_claim(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error>;

    /// Reserve this invitation's claim-record key for the holder of claim lease
    /// `token`, atomically, and report who owns it afterwards.
    ///
    /// # Why this exists
    ///
    /// The claim lease taken by [`Self::begin_claim_admission`] is per-WALLET:
    /// it orders a claim against a destructive purge, and nothing else. Two
    /// claims of the SAME invitation are both admitted by it. In-process they
    /// are serialized by the coordinator's per-FVK single-flight mutex — but
    /// that mutex is per-coordinator, and two coordinators (or two processes)
    /// open independent SQLite connections to one file and share no lock at
    /// all. Both then found no pending record, built transitions with
    /// DIFFERENT padded identity ids, and the second `arm_redrive_under_claim`
    /// — an `INSERT OR REPLACE` — silently overwrote the first's byte-exact
    /// recovery row while its transition was already on the wire, stranding
    /// that identity forever (#4313 review finding cr-9d0e1a44).
    ///
    /// So the key itself is reserved where the contention actually is: one
    /// durable row per `(wallet_id, claim_record_key)`, claimed by an
    /// insert that cannot overwrite an existing row.
    ///
    /// # Contract
    ///
    /// Implementations MUST make the insert-if-absent, the read-back of the
    /// durable reservation row, AND the read of the durable pending-claim
    /// record ONE atomic step against every other admission operation on the
    /// same underlying state, and MUST NOT overwrite a live row. The returned
    /// [`ClaimKeyReservationOutcome::reservation`] is derived from the durable
    /// row as it stands after the attempt, so exactly one concurrent caller
    /// can see [`ClaimKeyReservation::Acquired`]:
    ///
    /// * [`ClaimKeyReservation::Acquired`] — this `token` owns the key. Also
    ///   returned when `token` already owned it (re-entry is idempotent and
    ///   re-stamps the row).
    /// * [`ClaimKeyReservation::Held`] — a different, live claimant owns it.
    ///   The caller MUST NOT build, broadcast or arm anything: it either
    ///   RESUMES the durable pending-claim record that claimant left, or
    ///   refuses with [`PlatformWalletError::ShieldedLifecycleBusy`].
    ///
    /// [`ClaimKeyReservationOutcome::pending`] carries the pending-claim record
    /// armed under `claim_record_key` in `claim_records_id`, read from DURABLE
    /// state in that same step — never from a mirror populated at store open.
    /// A caller that receives `Some` resumes it; arming a fresh record over it
    /// is what strands an already-broadcast identity
    /// (#4313 review finding r3767229122, and see the type's docs).
    ///
    /// `claim_records_id` is the reserved subwallet the claim records live
    /// under, so implementations can address the row exactly; the reservation
    /// itself is keyed by `(claim_records_id.wallet_id, claim_record_key)` —
    /// an invitation is contended per WALLET, not per account.
    ///
    /// The reservation is bound to `token` for its whole life: it is re-stamped
    /// by [`Self::renew_claim_admission`] and by [`Self::arm_redrive_under_claim`]
    /// alongside the lease, released by [`Self::end_claim_admission`], and
    /// otherwise reaped by expiry — so a claimant that died without releasing
    /// cannot hold an invitation hostage beyond [`CLAIM_LEASE_MS`].
    ///
    /// [`PlatformWalletError::ShieldedLifecycleBusy`]: crate::error::PlatformWalletError::ShieldedLifecycleBusy
    fn reserve_one_time_claim_key(
        &mut self,
        claim_records_id: SubwalletId,
        claim_record_key: [u8; 32],
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<ClaimKeyReservationOutcome, Self::Error>;

    /// Re-stamp a live claim lease to `now_ms + lease_ms`, WITHOUT touching the
    /// pending record.
    ///
    /// [`Self::arm_redrive_under_claim`] stamps the lease once, so the window
    /// protecting a claim ran for a fixed [`CLAIM_LEASE_MS`] from the arm — not
    /// for as long as the claim actually took. A broadcast plus confirmation
    /// that outran it (a slow or retrying DAPI node is enough) let the row be
    /// reaped, at which point a purge counted zero live claims and destroyed
    /// state the in-flight claim still needed (#4313 review finding 161a517fce36).
    ///
    /// Returns `false` when the lease is gone — already lapsed and reaped, or
    /// displaced by a destructive barrier. The caller cannot un-send a
    /// transition, so a `false` is a loud diagnostic, not an abort.
    ///
    /// Any [claim-key reservation](Self::reserve_one_time_claim_key) held under
    /// the same `token` is re-stamped with it, so the key stays reserved for
    /// exactly as long as the lease that took it.
    fn renew_claim_admission(
        &mut self,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error>;

    /// Release the claim lease `token`, together with any
    /// [claim-key reservation](Self::reserve_one_time_claim_key) it holds.
    /// Idempotent; unknown tokens are a no-op (a lease that already expired was
    /// reaped).
    fn end_claim_admission(&mut self, token: AdmissionToken) -> Result<(), Self::Error>;

    /// Take (or refresh) destructive admission over `scope` and report how
    /// many claim leases are still live inside it.
    ///
    /// `scope` is `None` for a whole-store operation (`purge_all_subwallets`)
    /// and `Some(wallet_id)` for a single wallet (`purge_wallet`). The barrier
    /// is installed **and** the live-lease count taken in one atomic step, so
    /// a claim is either counted here or refused by
    /// [`Self::begin_claim_admission`] — never both, never neither.
    ///
    /// A non-zero count means the caller must wait and call again; it must not
    /// purge. The barrier carries its own expiry so a crashed holder cannot
    /// block claims forever, and refreshing it is exactly re-calling this.
    fn begin_destructive_admission(
        &mut self,
        scope: Option<WalletId>,
        token: AdmissionToken,
        now_ms: u64,
        barrier_ms: u64,
    ) -> Result<usize, Self::Error>;

    /// Drop the destructive barrier `token`, whether the operation went ahead
    /// or gave up. Idempotent.
    fn end_destructive_admission(&mut self, token: AdmissionToken) -> Result<(), Self::Error>;
}

/// How long a one-time-claim lease stays live without being re-stamped.
///
/// It has to comfortably exceed the longest single phase a claim spends between
/// two store touches — the transient full-history scan of a cold wallet, or a
/// Halo 2 proof on a slow phone — because a lease that lapses mid-claim makes
/// the record arming fail closed (safe, but a wasted attempt). It also bounds
/// how long a claim that was CANCELLED without releasing (a dropped JNI call)
/// can block wallet removal, so it must not be unbounded either. Five minutes
/// sits well above both phases and well below a user's patience for "try
/// removing the wallet again".
///
/// The lease is re-stamped when the record is armed
/// ([`ShieldedStore::arm_redrive_under_claim`]) and, independently of that, on
/// a [`CLAIM_LEASE_RENEW_INTERVAL`] heartbeat that the wallet layer runs around
/// the COMPLETE admitted claim — fresh build and pending-record resume alike.
/// So this constant bounds the gap between two renewals, not the length of a
/// claim: the protected window follows the work.
pub(crate) const CLAIM_LEASE_MS: u64 = 5 * 60 * 1_000;

/// How often an in-flight claim re-stamps its lease
/// ([`ShieldedStore::renew_claim_admission`]).
///
/// A third of [`CLAIM_LEASE_MS`]: two consecutive renewals may be missed — a
/// stalled executor, a long blocking store write — before the lease can lapse,
/// while the tick stays far cheaper than the network phases it runs alongside.
/// Renewing is a single indexed UPDATE, so the cost is noise next to a
/// broadcast.
pub(crate) const CLAIM_LEASE_RENEW_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(CLAIM_LEASE_MS / 3);

/// How long a destructive barrier survives without being refreshed.
///
/// Only has to outlive one drain wait (it is refreshed on every poll), plus
/// margin. Kept short so a purge whose process died cannot keep refusing
/// claims for long.
pub(crate) const DESTRUCTIVE_BARRIER_MS: u64 = 60 * 1_000;

/// How long a destructive lifecycle operation waits for in-flight claims to
/// drain before giving up.
///
/// Giving up means REFUSING to purge, not purging anyway: deleting a record
/// under a live claim is the unrecoverable outcome this whole mechanism
/// exists to prevent, while a refused purge is a retry.
pub(crate) const DESTRUCTIVE_DRAIN_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(30);

/// Poll interval while waiting for claim leases to drain. Each poll also
/// refreshes the barrier, so no new claim slips in during the wait.
pub(crate) const DESTRUCTIVE_DRAIN_POLL: std::time::Duration =
    std::time::Duration::from_millis(250);

/// Opaque owner token for one lifecycle admission — a claim lease or a
/// destructive barrier.
///
/// 16 random bytes from the OS CSPRNG rather than a counter: admissions are
/// compared across independent store instances and, for the file-backed store,
/// across PROCESSES sharing one SQLite file, so a per-process counter could
/// collide and let one holder release another's admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AdmissionToken(pub [u8; 16]);

impl AdmissionToken {
    /// A fresh token from the OS CSPRNG.
    ///
    /// Uses [`RngCore::try_fill_bytes`](rand::RngCore::try_fill_bytes) rather
    /// than `fill_bytes`: the latter *panics* when the OS entropy source
    /// fails. Both production callers are reached from `#[no_mangle] extern
    /// "C"` exports (the claim path through
    /// `platform_wallet_manager_shielded_identity_create_from_one_time_key`,
    /// the barrier path through the destructive lifecycle exports), and a
    /// panic inside those futures is re-raised by `block_on_worker`'s
    /// `expect("tokio worker panicked")` where it cannot unwind across the C
    /// ABI — aborting the host process before the JNI panic guard can run.
    /// Same reasoning, and same remedy, as
    /// [`generate_one_time_orchard_key`](super::keys::generate_one_time_orchard_key).
    ///
    /// Reported as [`PlatformWalletError::Persistence`] because an admission
    /// token is only ever minted to enter the store's admission protocol: the
    /// caller is already mapping that step's failures to `Persistence`, so the
    /// host sees one error class for "the admission could not be taken"
    /// regardless of which half failed. There is deliberately no infallible
    /// `Default`/`new` on this type outside tests — an infallible path would
    /// reintroduce exactly the panic this returns instead.
    pub fn generate() -> Result<Self, crate::error::PlatformWalletError> {
        use rand::{rngs::OsRng, RngCore};

        let mut bytes = [0u8; 16];
        OsRng.try_fill_bytes(&mut bytes).map_err(|e| {
            crate::error::PlatformWalletError::Persistence(format!(
                "OS RNG entropy source failed while minting a lifecycle admission token: {e}"
            ))
        })?;
        Ok(Self(bytes))
    }

    /// Infallible token for tests only — panics on entropy failure, which is
    /// why it is not available to production code (see [`generate`](Self::generate)).
    #[cfg(test)]
    pub(crate) fn new() -> Self {
        Self::generate().expect("OS RNG entropy source failed in a test")
    }
}

/// Wall-clock milliseconds since the Unix epoch — the one clock every
/// admission lease and barrier is stamped and judged against.
///
/// Wall clock rather than a monotonic instant because the leases are compared
/// across processes, which share no monotonic origin. Both holders read the
/// same system clock on the same machine, which is what the comparison needs.
pub fn admission_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// One row of the lifecycle-admission table.
///
/// # The protocol, and why it is at the store
///
/// A one-time-key claim and a destructive lifecycle operation (`clear`,
/// `unregister_wallet`, and `remove_wallet` through it) both act on the same
/// durable pending-claim record. `clear` and `unregister_wallet` serialize
/// against each other on the coordinator's `lifecycle` mutex, but a claim never
/// takes it, and the per-FVK single-flight guards are owned by ONE
/// `NetworkShieldedCoordinator` — so a purge could delete an armed record while
/// its transition was still broadcasting. A coordinator-local `tokio` mutex
/// cannot fix that: `FileBackedShieldedStore::open_path` opens independent
/// SQLite connections to the same file, so two coordinators (or two processes)
/// share the state but not the mutex (`dashpay/platform#4313`).
///
/// Admission therefore lives at the only thing they do share — the store:
///
/// 1. A claim takes a **lease** ([`ShieldedStore::begin_claim_admission`]),
///    refused if a barrier already covers its wallet.
/// 2. A destructive operation installs a **barrier**
///    ([`ShieldedStore::begin_destructive_admission`]), which blocks new leases
///    and reports the leases already live in scope. It waits for that count to
///    reach zero and refuses to purge if it does not.
/// 3. The claim arms its record *under* its lease
///    ([`ShieldedStore::arm_redrive_under_claim`]), which re-checks and
///    re-stamps the lease in the same atomic step.
///
/// # Why there is no residual race
///
/// Step 1 and step 2 are each ONE atomic step against the shared state. They
/// therefore have a total order, and both orders are safe:
///
/// * lease commits first → the barrier's count sees it → the purge waits.
/// * barrier commits first → the lease's check sees it → the claim is refused.
///
/// For [`FileBackedShieldedStore`](super::file_store::FileBackedShieldedStore)
/// that atomicity is a `BEGIN IMMEDIATE` SQLite transaction: SQLite admits one
/// writer at a time across every connection **and every process** on the file,
/// so the total order holds exactly where a process-local mutex does not. For
/// [`InMemoryShieldedStore`] the shared object *is* the store, reached through
/// the same `RwLock`, so the write guard supplies the same total order.
///
/// No admission call holds a write transaction across scanning, proof
/// construction, broadcast, or a confirmation wait: each is a handful of
/// statements, and the long phases run between them holding only the lease row.
///
/// # Expiry
///
/// Both kinds carry `expires_at`, because a holder can die (process kill,
/// cancelled coroutine) with no chance to release. Expiry is a liveness
/// backstop only — it never lets a purge delete a record under a *live* claim,
/// it only bounds how long a dead one can block wallet removal, and how long a
/// dead purge can block claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LifecycleAdmission {
    /// Owner token.
    pub token: AdmissionToken,
    /// `true` for a destructive barrier, `false` for a claim lease.
    pub destructive: bool,
    /// Scope: `None` is store-wide, `Some(id)` is one wallet.
    pub wallet_id: Option<WalletId>,
    /// Unix millis after which this admission is dead and reapable.
    pub expires_at: u64,
}

impl LifecycleAdmission {
    /// Whether this admission's scope covers `wallet_id`. A store-wide entry
    /// covers every wallet; a wallet-scoped one covers only its own.
    pub fn covers(&self, wallet_id: WalletId) -> bool {
        self.wallet_id.is_none_or(|scoped| scoped == wallet_id)
    }

    /// Whether this admission's scope overlaps `scope` (the same containment
    /// relation as [`Self::covers`], in whichever direction applies).
    pub fn overlaps(&self, scope: Option<WalletId>) -> bool {
        match (self.wallet_id, scope) {
            (None, _) | (_, None) => true,
            (Some(mine), Some(theirs)) => mine == theirs,
        }
    }
}

/// One durable claim-key reservation: the row
/// [`ShieldedStore::reserve_one_time_claim_key`] competes for.
///
/// Separate from [`LifecycleAdmission`] because it answers a different
/// question. A lifecycle admission asks "may a claim run against this wallet at
/// all?" and is contended between claims and purges; this asks "which claimant
/// owns THIS invitation?" and is contended between claims of the same
/// invitation. A claim needs both, and they expire together — the reservation
/// carries its owner's `token` precisely so the lease's renew/release path can
/// keep it in lockstep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaimKeyLease {
    /// The wallet the claim runs under.
    pub wallet_id: WalletId,
    /// The invitation's deterministic claim-record key (derived from its
    /// one-time full viewing key).
    pub claim_record_key: [u8; 32],
    /// The claim lease that owns this reservation.
    pub token: AdmissionToken,
    /// Unix millis after which this reservation is dead and reapable.
    pub expires_at: u64,
}

/// The outcome of [`ShieldedStore::reserve_one_time_claim_key`], read back from
/// the durable row after the insert-if-absent attempt.
///
/// Exactly one of any set of concurrent callers can observe
/// [`Self::Acquired`]; every other one observes [`Self::Held`] naming the
/// winner. That asymmetry is the whole point — a losing claimant must RESUME
/// the winner's durable pending-claim record or refuse, never replace it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimKeyReservation {
    /// The requesting token owns the key. Also returned on idempotent
    /// re-entry by the token that already owned it.
    Acquired,
    /// A different, still-live claimant owns the key.
    Held {
        /// The claim lease named on the durable row.
        holder: AdmissionToken,
        /// When that claimant's hold lapses, if it never releases.
        expires_at: u64,
    },
}

impl ClaimKeyReservation {
    /// Whether the requesting token came away owning the key.
    pub fn is_acquired(&self) -> bool {
        matches!(self, Self::Acquired)
    }
}

/// Everything [`ShieldedStore::reserve_one_time_claim_key`] settles in its one
/// atomic step: who owns the invitation's record key, AND the durable
/// pending-claim row that already exists under it (if any).
///
/// # Why the row rides along
///
/// The claim path used to read the pending record separately, through
/// [`ShieldedStore::pending_redrives`]. In the file-backed store that reads an
/// in-memory mirror hydrated once at store OPEN, so a second store instance —
/// a second coordinator, or a second process — could not see a row a peer had
/// armed after that open. The consequence was not a stale read but a lost
/// identity: store A arms a claim, returns `ShieldedBroadcastUnconfirmed` and
/// releases its reservation; store B then acquires the freed reservation,
/// sees an empty mirror, builds a DIFFERENT padded transition and REPLACES
/// A's row via [`ShieldedStore::arm_redrive_under_claim`]. If A's transition
/// executes, its randomized identity id is gone for good
/// (#4313 review finding r3767229122).
///
/// So the row is read from the durable state in the SAME transaction that
/// settles the reservation, and handed back here. A caller that receives
/// `Some` RESUMES that record; it must never arm a fresh one over it.
/// Implementations MUST source `pending` from durable state, never from a
/// startup-hydrated mirror.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimKeyReservationOutcome {
    /// Who owns the invitation's claim-record key after this attempt.
    pub reservation: ClaimKeyReservation,
    /// The durable pending-claim record already armed under
    /// `claim_record_key`, read in the same atomic step. `None` when no
    /// earlier attempt left one.
    pub pending: Option<PendingRedrive>,
}

impl ClaimKeyReservationOutcome {
    /// Whether the requesting token came away owning the key.
    pub fn is_acquired(&self) -> bool {
        self.reservation.is_acquired()
    }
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
    pub quarantined_redrives: BTreeMap<[u8; 32], Vec<[u8; 32]>>,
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

    fn unspent_notes_iter(&self) -> impl Iterator<Item = &ShieldedNote> {
        self.notes
            .iter()
            .filter(|note| !note.is_spent && !self.pending_nullifiers.contains_key(&note.nullifier))
    }

    pub(super) fn unspent_notes(&self) -> Vec<ShieldedNote> {
        self.unspent_notes_iter().cloned().collect()
    }

    pub(super) fn spendable_balance(&self) -> Option<u64> {
        self.unspent_notes_iter()
            .try_fold(0u64, |total, note| total.checked_add(note.value))
    }

    pub(super) fn all_notes(&self) -> Vec<ShieldedNote> {
        self.notes.clone()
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
        self.quarantined_redrives.retain(|id, nullifiers| {
            let hit = nullifiers.contains(nullifier);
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
        self.quarantined_redrives
            .insert(redrive.activity_id, redrive.nullifiers.clone());
    }

    pub(super) fn arm_redrive(&mut self, redrive: PendingRedrive) {
        self.redrives.insert(redrive.activity_id, redrive);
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

    pub(super) fn bump_redrive_attempts(&mut self, activity_id: &[u8; 32]) -> u32 {
        self.redrives
            .get_mut(activity_id)
            .map(|r| {
                r.attempts = r.attempts.saturating_add(1);
                r.attempts
            })
            .unwrap_or(0)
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
    private_contact_payments: BTreeMap<(SubwalletId, [u8; 32]), PrivateContactPayment>,
    private_payment_journal: BTreeMap<(WalletId, [u8; 32]), PrivatePaymentRecord>,
    private_payment_journals: BTreeSet<WalletId>,
    /// Live lifecycle admissions — see [`LifecycleAdmission`].
    ///
    /// For this store the shared object two coordinators would contend over is
    /// the store itself, reached through one `RwLock<S>`, so holding the table
    /// here gives the same total order between a claim lease and a destructive
    /// barrier that the file store gets from SQLite's single-writer rule.
    admissions: Vec<LifecycleAdmission>,
    /// Live one-time claim-key reservations — see [`ClaimKeyReservation`].
    /// The same total-order argument as `admissions` applies: the `&mut self`
    /// step under the shared `RwLock` is the atomicity the protocol needs.
    claim_key_reservations: Vec<ClaimKeyLease>,
    /// Outstanding wallet-removal tombstones — see
    /// [`ShieldedStore::record_wallet_removal`].
    ///
    /// This store has no file behind it, so "durable" degenerates to "as long
    /// as the store object lives". That is the right shape for the trait
    /// contract anyway: the tombstone outlives the coordinator that wrote it,
    /// which is exactly what a test that rebuilds a coordinator over the same
    /// store exercises. Only the file-backed store survives a real restart.
    removal_tombstones: BTreeSet<WalletId>,
}

impl InMemoryShieldedStore {
    /// Create a new empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Push every claim-key reservation owned by `token` out to `expires_at`.
    /// Free function over the field so it can run while a `&mut` borrow of
    /// `admissions` is live.
    fn restamp_claim_key_reservations(
        reservations: &mut [ClaimKeyLease],
        token: AdmissionToken,
        expires_at: u64,
    ) {
        for reservation in reservations.iter_mut().filter(|r| r.token == token) {
            reservation.expires_at = expires_at;
        }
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

    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self
            .subwallets
            .get(&id)
            .map(SubwalletState::all_notes)
            .unwrap_or_default())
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
        self.private_contact_payments
            .remove(&(id, redrive.activity_id));
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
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
        self.private_contact_payments
            .insert((id, redrive.activity_id), payment);
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(())
    }

    fn private_contact_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error> {
        Ok(self
            .pending_redrives_for_wallet(wallet_id)?
            .into_iter()
            .filter_map(|(id, redrive)| {
                self.private_contact_payments
                    .get(&(id, redrive.activity_id))
                    .map(|payment| (redrive, *payment))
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
        self.private_contact_payments.remove(&(id, *activity_id));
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

    fn bump_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<u32, Self::Error> {
        Ok(self
            .subwallets
            .get_mut(&id)
            .map(|sw| sw.bump_redrive_attempts(activity_id))
            .unwrap_or(0))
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
        state.balance_source = ShieldedBalanceSource::ScannedThisSession;
        Ok(())
    }

    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        self.subwallets.retain(|id, _| id.wallet_id != wallet_id);
        self.private_contact_payments
            .retain(|(id, _), _| id.wallet_id != wallet_id);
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

    fn purge_all_subwallets(&mut self) -> Result<(), Self::Error> {
        self.subwallets.clear();
        self.private_contact_payments.clear();
        Ok(())
    }

    fn record_wallet_removal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        self.removal_tombstones.insert(wallet_id);
        Ok(())
    }

    fn clear_wallet_removal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        self.removal_tombstones.remove(&wallet_id);
        Ok(())
    }

    fn outstanding_wallet_removals(&self) -> Result<Vec<WalletId>, Self::Error> {
        Ok(self.removal_tombstones.iter().copied().collect())
    }

    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error> {
        self.commitments.clear();
        self.marked_positions.clear();
        self.checkpoints.clear();
        self.anchor = [0u8; 32];
        Ok(())
    }

    // ── Lifecycle admission ────────────────────────────────────────────
    //
    // Each of these is one uninterruptible `&mut self` step, and every caller
    // reaches this store through the same `RwLock<S>`, so the write guard
    // supplies exactly the total order the protocol needs — see
    // [`LifecycleAdmission`].

    fn begin_claim_admission(
        &mut self,
        wallet_id: WalletId,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error> {
        self.admissions.retain(|a| a.expires_at > now_ms);
        if self
            .admissions
            .iter()
            .any(|a| a.destructive && a.covers(wallet_id))
        {
            return Ok(false);
        }
        self.admissions.retain(|a| a.token != token);
        self.admissions.push(LifecycleAdmission {
            token,
            destructive: false,
            wallet_id: Some(wallet_id),
            expires_at: now_ms.saturating_add(lease_ms),
        });
        Ok(true)
    }

    fn arm_redrive_under_claim(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error> {
        // The claim-key gate, checked BEFORE the lease so a claimant that lost
        // the key can never reach the `arm_redrive` overwrite below — see the
        // trait docs. A live row under a different token means someone else
        // owns this invitation.
        if self.claim_key_reservations.iter().any(|r| {
            r.wallet_id == id.wallet_id
                && r.claim_record_key == redrive.activity_id
                && r.expires_at > now_ms
                && r.token != token
        }) {
            return Ok(false);
        }
        let Some(lease) = self
            .admissions
            .iter_mut()
            .find(|a| a.token == token && !a.destructive && a.expires_at > now_ms)
        else {
            return Ok(false);
        };
        lease.expires_at = now_ms.saturating_add(lease_ms);
        Self::restamp_claim_key_reservations(
            &mut self.claim_key_reservations,
            token,
            now_ms.saturating_add(lease_ms),
        );
        self.subwallets.entry(id).or_default().arm_redrive(redrive);
        Ok(true)
    }

    fn reserve_one_time_claim_key(
        &mut self,
        claim_records_id: SubwalletId,
        claim_record_key: [u8; 32],
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<ClaimKeyReservationOutcome, Self::Error> {
        let wallet_id = claim_records_id.wallet_id;
        // Reap first, so a dead claimant's row cannot hold an invitation
        // hostage past its lease. One `&mut self` step covers reap, insert and
        // read-back, which is the atomicity the trait requires.
        self.claim_key_reservations
            .retain(|r| r.expires_at > now_ms);
        let expires_at = now_ms.saturating_add(lease_ms);
        let reservation = match self
            .claim_key_reservations
            .iter_mut()
            .find(|r| r.wallet_id == wallet_id && r.claim_record_key == claim_record_key)
        {
            // Someone else's live row: read it back and report the holder. The
            // row is NOT touched — that is the whole guarantee.
            Some(existing) if existing.token != token => ClaimKeyReservation::Held {
                holder: existing.token,
                expires_at: existing.expires_at,
            },
            // Our own row: idempotent re-entry, re-stamped.
            Some(existing) => {
                existing.expires_at = expires_at;
                ClaimKeyReservation::Acquired
            }
            None => {
                self.claim_key_reservations.push(ClaimKeyLease {
                    wallet_id,
                    claim_record_key,
                    token,
                    expires_at,
                });
                ClaimKeyReservation::Acquired
            }
        };
        // Read the pending-claim record in the SAME `&mut self` step. This
        // store keeps no separate durable tier — the map IS the durable state —
        // so reading it here is the atomicity the trait asks for, and the
        // file-backed store's SQLite read is the equivalent
        // (#4313 review finding r3767229122).
        let pending = self
            .subwallets
            .get(&claim_records_id)
            .and_then(|sw| sw.redrives.get(&claim_record_key).cloned());
        Ok(ClaimKeyReservationOutcome {
            reservation,
            pending,
        })
    }

    fn renew_claim_admission(
        &mut self,
        token: AdmissionToken,
        now_ms: u64,
        lease_ms: u64,
    ) -> Result<bool, Self::Error> {
        // Same predicate arm_redrive_under_claim uses: a live, non-destructive
        // lease under this exact token. Deliberately does NOT resurrect an
        // expired one — a lapsed lease may already have been counted as absent
        // by a purge, and silently reviving it would hide that.
        let Some(lease) = self
            .admissions
            .iter_mut()
            .find(|a| a.token == token && !a.destructive && a.expires_at > now_ms)
        else {
            return Ok(false);
        };
        lease.expires_at = now_ms.saturating_add(lease_ms);
        // Keep the claim-key reservation in lockstep with the lease that owns
        // it, so a long claim does not lose its invitation to expiry while its
        // lease is being kept alive.
        Self::restamp_claim_key_reservations(
            &mut self.claim_key_reservations,
            token,
            now_ms.saturating_add(lease_ms),
        );
        Ok(true)
    }

    fn end_claim_admission(&mut self, token: AdmissionToken) -> Result<(), Self::Error> {
        self.admissions
            .retain(|a| a.destructive || a.token != token);
        self.claim_key_reservations.retain(|r| r.token != token);
        Ok(())
    }

    fn begin_destructive_admission(
        &mut self,
        scope: Option<WalletId>,
        token: AdmissionToken,
        now_ms: u64,
        barrier_ms: u64,
    ) -> Result<usize, Self::Error> {
        self.admissions.retain(|a| a.expires_at > now_ms);
        self.admissions.retain(|a| a.token != token);
        self.admissions.push(LifecycleAdmission {
            token,
            destructive: true,
            wallet_id: scope,
            expires_at: now_ms.saturating_add(barrier_ms),
        });
        Ok(self
            .admissions
            .iter()
            .filter(|a| !a.destructive && a.overlaps(scope))
            .count())
    }

    fn end_destructive_admission(&mut self, token: AdmissionToken) -> Result<(), Self::Error> {
        self.admissions
            .retain(|a| !a.destructive || a.token != token);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
