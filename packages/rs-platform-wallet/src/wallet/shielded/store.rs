//! Storage abstraction for shielded wallet state.
//!
//! [`ShieldedStore`] decouples shielded sync and spending from persistence.
//! Per-subwallet state is scoped by [`SubwalletId`]; the Orchard commitment
//! tree is network-shared.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::sync::Arc;

use grovedb_commitment_tree::MerklePath;
use thiserror::Error;
use tokio::sync::watch;

use super::activity::{sort_activity_for_display, ShieldedActivityEntry};
use super::balance::{ShieldedBalanceSource, ShieldedLocalAccountBalance};
use super::note_selection::ShieldedFeeKind;
use crate::wallet::platform_wallet::WalletId;

// ── Public domain types ────────────────────────────────────────────────

/// Identifies one Orchard account within one wallet inside a [`ShieldedStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubwalletId {
    pub wallet_id: [u8; 32],
    pub account_index: u32,
}

impl SubwalletId {
    pub fn new(wallet_id: [u8; 32], account_index: u32) -> Self {
        Self {
            wallet_id,
            account_index,
        }
    }
}

/// Decrypted note owned by a subwallet (`note_data` is the 115-byte serialized `orchard::Note`).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedNote {
    pub position: u64,
    pub cmx: [u8; 32],
    pub nullifier: [u8; 32],
    /// Observed at-or-before fetch tip height (grouping key only, not inclusion height).
    pub block_height: u64,
    pub is_spent: bool,
    pub value: u64,
    pub note_data: Vec<u8>,
}

/// Outgoing note recovered via OVK for send-history display, keyed idempotently by `cmx`.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ShieldedOutgoingNote {
    pub cmx: [u8; 32],
    pub recipient: Vec<u8>,
    pub value: u64,
    pub memo: Vec<u8>,
    /// Observed at-or-before fetch tip height (grouping key only, not inclusion height).
    pub block_height: u64,
}

/// Pending reservation carrying a recorded anchor:
/// `(nullifier, anchor, activity_id, anchor_height)`.
pub type StalePendingSpend = ([u8; 32], [u8; 32], Option<[u8; 32]>, Option<u64>);

/// Unresolved signed transition and its durable retry guard.
///
/// Identity-funded shields carry empty `nullifiers`; note spends carry their
/// input nullifiers and hold them reserved until confirmed, pruned, or retired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRedrive {
    pub activity_id: [u8; 32],
    pub anchor: [u8; 32],
    pub nullifiers: Vec<[u8; 32]>,
    pub st_bytes: Vec<u8>,
    pub attempts: u32,
    pub anchor_height: Option<u64>,
    pub identity_nonce_finalized: bool,
    pub identity_user_abandoned: bool,
    pub spend_context: Option<SpendContext>,
}

/// Protocol fee context saved with a note spend and re-checked before recovery rebroadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendContext {
    pub operation_version: u32,
    pub network_version: Option<u32>,
    pub fee_kind: ShieldedFeeKind,
    pub planned_fee: u64,
}

/// DashPay private contact request paid for by a saved spend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateContactPayment {
    pub sender: [u8; 32],
    pub recipient: [u8; 32],
    pub account_reference: u32,
}

/// Durable journal record for one entry appended by a private contact request payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivatePaymentRecord {
    pub account_index: u32,
    pub activity_id: [u8; 32],
    pub anchor: [u8; 32],
    /// Proved height of the anchor set (`u64::MAX` on wire when `None`).
    pub anchor_height: Option<u64>,
    pub commitment: [u8; 32],
    pub payment: PrivateContactPayment,
    pub nullifiers: Vec<[u8; 32]>,
    /// SHA-256 of the full entry (`None` for format-v3 records).
    pub entry_hash: Option<[u8; 32]>,
    /// Sender private-store read position when paid (`None` when unknown or format v3).
    pub store_position: Option<u64>,
}

/// Entry appended by a private contact request payment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivatePaymentEntry {
    pub commitment: [u8; 32],
    pub entry_hash: [u8; 32],
}

impl PrivatePaymentEntry {
    #[cfg(test)]
    pub(crate) fn for_commitment(commitment: [u8; 32]) -> Self {
        Self {
            commitment,
            entry_hash: [0; 32],
        }
    }
}

/// Local recovery state of an identity debit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityDebitRecoveryStatus {
    Retrying,
    Parked,
    Unknown,
}

/// Active or explicitly abandoned identity debit retained by the wallet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityDebitRecoveryRecord {
    pub account_index: u32,
    pub activity_id: [u8; 32],
    pub identity_id: Option<[u8; 32]>,
    pub nonce: Option<u64>,
    pub amount: Option<u64>,
    pub status: IdentityDebitRecoveryStatus,
}

// ── Binary codecs (wire-exact) ─────────────────────────────────────────

struct ByteReader<'a>(&'a [u8]);

impl<'a> ByteReader<'a> {
    fn u8(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (chunk, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*chunk)
    }
    fn arrays<const N: usize>(&mut self, count: usize) -> Option<Vec<[u8; N]>> {
        (0..count).map(|_| self.array()).collect()
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.array()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.array()?))
    }
    fn opt<T>(&mut self, read: impl FnOnce(&mut Self) -> Option<T>) -> Option<Option<T>> {
        match self.u8()? {
            0 => Some(None),
            1 => read(self).map(Some),
            _ => None,
        }
    }
    fn finish(self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

struct ByteWriter(Vec<u8>);

impl ByteWriter {
    fn with_capacity(cap: usize) -> Self {
        Self(Vec::with_capacity(cap))
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn bytes(&mut self, s: &[u8]) {
        self.0.extend_from_slice(s);
    }
    fn opt<T>(&mut self, v: Option<T>, write: impl FnOnce(&mut Self, T)) {
        match v {
            Some(inner) => {
                self.u8(1);
                write(self, inner);
            }
            None => self.u8(0),
        }
    }
}

impl SpendContext {
    const FORMAT: u8 = 1;
    const LEN: usize = 22;

    /// Wire form: `format(1) || op_ver(4) || net_ver(4, 0=None) || tag(1) || param(4) || fee(8)` (LE).
    pub(super) fn to_bytes(self) -> Option<[u8; Self::LEN]> {
        let (tag, param) = match self.fee_kind {
            ShieldedFeeKind::Base => (0u8, 0u32),
            ShieldedFeeKind::Unshield => (1, 0),
            ShieldedFeeKind::Withdrawal => (2, 0),
            ShieldedFeeKind::IdentityCreate { num_keys } => (3, u32::try_from(num_keys).ok()?),
            ShieldedFeeKind::IdentityTopUp => (4, 0),
            ShieldedFeeKind::PrivateDocumentCreate { .. }
            | ShieldedFeeKind::TokenPurchase
            | ShieldedFeeKind::TokenPoolSpend { .. } => return None,
        };
        let mut w = ByteWriter::with_capacity(Self::LEN);
        w.u8(Self::FORMAT);
        w.bytes(&self.operation_version.to_le_bytes());
        w.bytes(&self.network_version.unwrap_or(0).to_le_bytes());
        w.u8(tag);
        w.bytes(&param.to_le_bytes());
        w.bytes(&self.planned_fee.to_le_bytes());
        w.0.try_into().ok()
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut r = ByteReader(bytes);
        if r.u8()? != Self::FORMAT {
            return None;
        }
        let (operation_version, net, tag, param, planned_fee) =
            (r.u32()?, r.u32()?, r.u8()?, r.u32()?, r.u64()?);
        r.finish()?;
        let fee_kind = match tag {
            0 => ShieldedFeeKind::Base,
            1 => ShieldedFeeKind::Unshield,
            2 => ShieldedFeeKind::Withdrawal,
            3 => ShieldedFeeKind::IdentityCreate {
                num_keys: usize::try_from(param).ok()?,
            },
            4 => ShieldedFeeKind::IdentityTopUp,
            _ => return None,
        };
        Some(Self {
            operation_version,
            network_version: (net != 0).then_some(net),
            fee_kind,
            planned_fee,
        })
    }
}

impl PrivateContactPayment {
    /// Wire form: `sender(32) || recipient(32) || account_reference(4 LE)`.
    pub(super) fn to_bytes(self) -> [u8; 68] {
        let mut bytes = [0u8; 68];
        bytes[..32].copy_from_slice(&self.sender);
        bytes[32..64].copy_from_slice(&self.recipient);
        bytes[64..].copy_from_slice(&self.account_reference.to_le_bytes());
        bytes
    }

    fn read_from(r: &mut ByteReader<'_>) -> Option<Self> {
        Some(Self {
            sender: r.array::<32>()?,
            recipient: r.array::<32>()?,
            account_reference: r.u32()?,
        })
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut r = ByteReader(bytes);
        let payment = Self::read_from(&mut r)?;
        r.finish()?;
        Some(payment)
    }
}

impl PrivatePaymentRecord {
    const UNKNOWN_ANCHOR_HEIGHT: u64 = u64::MAX;
    const FORMAT_VERSION: u8 = 4;
    const FORMAT_VERSION_V3: u8 = 3;
    const HEADER_LEN: usize = 179;

    /// Format-v4 wire encoding; returns `None` when `nullifiers` is empty or exceeds `u16::MAX`.
    pub(super) fn to_bytes(&self) -> Option<Vec<u8>> {
        let count = u16::try_from(self.nullifiers.len())
            .ok()
            .filter(|&c| c > 0)?;
        let mut w = ByteWriter::with_capacity(Self::HEADER_LEN + 32 * self.nullifiers.len() + 42);
        w.u8(Self::FORMAT_VERSION);
        w.bytes(&self.account_index.to_le_bytes());
        w.bytes(&self.activity_id);
        w.bytes(&self.anchor);
        w.bytes(
            &self
                .anchor_height
                .unwrap_or(Self::UNKNOWN_ANCHOR_HEIGHT)
                .to_le_bytes(),
        );
        w.bytes(&self.commitment);
        w.bytes(&self.payment.to_bytes());
        w.bytes(&count.to_le_bytes());
        for nf in &self.nullifiers {
            w.bytes(nf);
        }
        w.opt(self.entry_hash, |w, h| w.bytes(&h));
        w.opt(self.store_position, |w, p| w.bytes(&p.to_le_bytes()));
        Some(w.0)
    }

    /// Decode format v3 or v4; returns `None` on any structural mismatch.
    pub(super) fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut r = ByteReader(bytes);
        let version = r.u8()?;
        if version != Self::FORMAT_VERSION && version != Self::FORMAT_VERSION_V3 {
            return None;
        }
        let account_index = r.u32()?;
        let activity_id = r.array::<32>()?;
        let anchor = r.array::<32>()?;
        let anchor_height = Some(r.u64()?).filter(|&h| h != Self::UNKNOWN_ANCHOR_HEIGHT);
        let commitment = r.array::<32>()?;
        let payment = PrivateContactPayment::read_from(&mut r)?;
        let count = usize::from(r.u16()?);
        if count == 0 {
            return None;
        }
        let nullifiers = r.arrays::<32>(count)?;
        let (entry_hash, store_position) = if version == Self::FORMAT_VERSION {
            (r.opt(ByteReader::array::<32>)?, r.opt(ByteReader::u64)?)
        } else {
            (None, None)
        };
        r.finish()?;
        Some(Self {
            account_index,
            activity_id,
            anchor,
            anchor_height,
            commitment,
            payment,
            nullifiers,
            entry_hash,
            store_position,
        })
    }
}

// ── ShieldedStore trait ────────────────────────────────────────────────

/// Storage abstraction for shielded wallet state (`Send + Sync + 'static`).
pub trait ShieldedStore: Send + Sync + 'static {
    type Error: StdError + Send + Sync + 'static;

    // ── Notes (per-subwallet) ──────────────────────────────────────────
    fn save_note(&mut self, id: SubwalletId, note: &ShieldedNote) -> Result<(), Self::Error>;
    fn get_unspent_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;
    /// Reservation-aware checked sum of unspent notes; errors on `u64` overflow.
    fn spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error>;
    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;
    fn is_note_spent(&self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .get_all_notes(id)?
            .iter()
            .any(|n| n.nullifier == *nullifier && n.is_spent))
    }
    fn get_note(
        &self,
        id: SubwalletId,
        nullifier: &[u8; 32],
    ) -> Result<Option<ShieldedNote>, Self::Error> {
        Ok(self
            .get_all_notes(id)?
            .into_iter()
            .find(|n| n.nullifier == *nullifier))
    }
    fn mark_spent(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error>;
    /// Durably record credit-pool scan height before marking notes spent (token sweep fence).
    fn note_spend_scan_height(&mut self, height: u64) -> Result<(), Self::Error> {
        let _ = height;
        Ok(())
    }
    fn mark_pending(&mut self, id: SubwalletId, nullifier: &[u8; 32]) -> Result<bool, Self::Error>;
    fn clear_pending(&mut self, id: SubwalletId, nullifier: &[u8; 32])
        -> Result<bool, Self::Error>;
    fn mark_pending_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error>;
    fn clear_pending_reserved_by(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        reservation: u64,
    ) -> Result<bool, Self::Error>;
    fn set_pending_spend(
        &mut self,
        id: SubwalletId,
        nullifier: &[u8; 32],
        anchor: [u8; 32],
        activity_id: [u8; 32],
        anchor_height: Option<u64>,
    ) -> Result<(), Self::Error>;
    fn note_anchor_recorded(
        &mut self,
        id: SubwalletId,
        anchor: &[u8; 32],
        height: u64,
    ) -> Result<(), Self::Error>;
    fn legacy_anchor_tree_bound(&self) -> Option<u64> {
        None
    }
    fn stale_pending_spends(&self, id: SubwalletId) -> Result<Vec<StalePendingSpend>, Self::Error>;

    // ── Re-drivable unconfirmed spends & private payment journal ───────
    fn arm_redrive(&mut self, id: SubwalletId, redrive: PendingRedrive) -> Result<(), Self::Error>;
    fn arm_private_contact_payment(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: PrivateContactPayment,
        entries: &[PrivatePaymentEntry],
        anchor_height: u64,
        store_position: Option<u64>,
    ) -> Result<(), Self::Error>;
    fn private_contact_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error>;
    fn private_payment_journal_open(&self, wallet_id: WalletId) -> Result<bool, Self::Error>;
    fn open_private_payment_journal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;
    fn private_payment_journal(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PrivatePaymentRecord>, Self::Error>;
    fn journal_private_payments(
        &mut self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error>;
    fn discharge_private_payment(
        &mut self,
        wallet_id: WalletId,
        commitment: &[u8; 32],
    ) -> Result<bool, Self::Error>;
    fn retire_undelivered_spend(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
        commitments: &[[u8; 32]],
    ) -> Result<bool, Self::Error>;
    fn pending_redrives(&self, id: SubwalletId) -> Result<Vec<PendingRedrive>, Self::Error>;
    fn pending_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(SubwalletId, PendingRedrive)>, Self::Error>;
    fn bump_redrive_attempts(
        &mut self,
        id: SubwalletId,
        activity_id: &[u8; 32],
    ) -> Result<u32, Self::Error>;
    fn clear_redrive(&mut self, id: SubwalletId, activity_id: &[u8; 32])
        -> Result<(), Self::Error>;

    // ── Outgoing history & derived activity ────────────────────────────
    fn record_outgoing_note(
        &mut self,
        id: SubwalletId,
        note: &ShieldedOutgoingNote,
    ) -> Result<bool, Self::Error>;
    fn get_outgoing_notes(&self, id: SubwalletId)
        -> Result<Vec<ShieldedOutgoingNote>, Self::Error>;
    fn save_activity(
        &mut self,
        id: SubwalletId,
        entry: &ShieldedActivityEntry,
    ) -> Result<(), Self::Error>;
    fn get_activity(
        &self,
        id: SubwalletId,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ShieldedActivityEntry>, Self::Error>;
    fn get_activity_by_entry_id(
        &self,
        id: SubwalletId,
        entry_id: &[u8; 32],
    ) -> Result<Option<ShieldedActivityEntry>, Self::Error>;
    fn get_activity_ids(&self, id: SubwalletId) -> Result<BTreeSet<[u8; 32]>, Self::Error>;

    // ── Commitment tree (network-shared) ───────────────────────────────
    fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error>;
    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error>;
    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error>;
    /// `Ok(None)` only when the tree holds `position` but no checkpoint at `depth` covers it yet.
    fn witness_at_depth(
        &self,
        position: u64,
        depth: usize,
    ) -> Result<Option<MerklePath>, Self::Error>;
    fn witness(&self, position: u64) -> Result<Option<MerklePath>, Self::Error> {
        self.witness_at_depth(position, 0)
    }
    fn tree_size(&self) -> Result<u64, Self::Error>;

    // ── Sync state & lifecycle ─────────────────────────────────────────
    fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error>;
    fn set_last_synced_note_index(
        &mut self,
        id: SubwalletId,
        index: u64,
    ) -> Result<(), Self::Error>;
    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error>;
    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error>;
    fn purge_all_subwallets(&mut self) -> Result<(), Self::Error>;
    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error>;
}

// ── Balance signal & per-subwallet bookkeeping ─────────────────────────

/// Counter raised on every mutable access to per-subwallet state and on coordinator
/// account/hydration changes.
pub(crate) type BalanceChangeSignal = Arc<watch::Sender<u64>>;

/// Raise `signal` without blocking.
pub(crate) fn raise_balance_change(signal: &watch::Sender<u64>) {
    signal.send_modify(|counter| *counter = counter.wrapping_add(1));
}

#[derive(Debug, Clone, Default)]
pub(super) struct PendingSpend {
    pub anchor: Option<[u8; 32]>,
    pub activity_id: Option<[u8; 32]>,
    pub reservation: Option<u64>,
    pub anchor_height: Option<u64>,
}

#[derive(Debug, Default, Clone)]
pub(super) struct SubwalletState {
    pub notes: Vec<ShieldedNote>,
    pub nullifier_index: BTreeMap<[u8; 32], usize>,
    pub last_synced_index: u64,
    pub last_scanned_index: Option<u64>,
    pub balance_source: ShieldedBalanceSource,
    pub pending_nullifiers: BTreeMap<[u8; 32], PendingSpend>,
    pub redrives: BTreeMap<[u8; 32], PendingRedrive>,
    /// Records whose spend context failed to decode: notes stay reserved, never rebroadcast.
    pub quarantined_redrives: BTreeMap<[u8; 32], Vec<[u8; 32]>>,
    pub outgoing_notes: Vec<ShieldedOutgoingNote>,
    pub outgoing_cmx_index: BTreeSet<[u8; 32]>,
    pub activity: BTreeMap<[u8; 32], ShieldedActivityEntry>,
}

impl SubwalletState {
    pub(super) fn save_note(&mut self, note: &ShieldedNote) {
        if let Some(&idx) = self.nullifier_index.get(&note.nullifier) {
            let was_spent = self.notes[idx].is_spent;
            self.notes[idx] = note.clone();
            self.notes[idx].is_spent |= was_spent;
            return;
        }
        self.nullifier_index
            .insert(note.nullifier, self.notes.len());
        self.notes.push(note.clone());
    }

    fn unspent_notes_iter(&self) -> impl Iterator<Item = &ShieldedNote> {
        self.notes
            .iter()
            .filter(|n| !n.is_spent && !self.pending_nullifiers.contains_key(&n.nullifier))
    }

    fn note(&self, nf: &[u8; 32]) -> Option<&ShieldedNote> {
        self.nullifier_index.get(nf).map(|&i| &self.notes[i])
    }

    pub(super) fn spendable_balance(&self) -> Option<u64> {
        self.unspent_notes_iter()
            .try_fold(0u64, |total, n| total.checked_add(n.value))
    }

    pub(super) fn mark_spent(&mut self, nullifier: &[u8; 32]) -> (bool, Vec<[u8; 32]>) {
        let Some(&idx) = self.nullifier_index.get(nullifier) else {
            return (false, Vec::new());
        };
        let newly_spent = !self.notes[idx].is_spent;
        self.notes[idx].is_spent = true;
        self.pending_nullifiers.remove(nullifier);
        (newly_spent, self.drop_redrives_containing(nullifier))
    }

    pub(super) fn drop_redrives_containing(&mut self, nullifier: &[u8; 32]) -> Vec<[u8; 32]> {
        let mut dropped = Vec::new();
        self.redrives.retain(|id, r| {
            let hit = r.nullifiers.contains(nullifier);
            if hit {
                dropped.push(*id);
            }
            !hit
        });
        self.quarantined_redrives.retain(|id, nfs| {
            let hit = nfs.contains(nullifier);
            if hit {
                dropped.push(*id);
            }
            !hit
        });
        dropped
    }

    fn insert_pending(&mut self, nullifier: &[u8; 32], reservation: Option<u64>) -> bool {
        match self.pending_nullifiers.entry(*nullifier) {
            Entry::Vacant(e) => {
                e.insert(PendingSpend {
                    reservation,
                    ..PendingSpend::default()
                });
                true
            }
            Entry::Occupied(_) => false,
        }
    }

    pub(super) fn clear_pending(&mut self, nullifier: &[u8; 32]) -> bool {
        let removed = self.pending_nullifiers.remove(nullifier).is_some();
        if removed {
            self.drop_redrives_containing(nullifier);
        }
        removed
    }

    pub(super) fn set_pending_spend(
        &mut self,
        nullifier: &[u8; 32],
        anchor: [u8; 32],
        activity_id: [u8; 32],
        anchor_height: Option<u64>,
    ) {
        if let Some(p) = self.pending_nullifiers.get_mut(nullifier) {
            p.anchor = Some(anchor);
            p.activity_id = Some(activity_id);
            p.anchor_height = anchor_height;
        }
    }

    pub(super) fn note_anchor_recorded(&mut self, anchor: &[u8; 32], height: u64) {
        for p in self.pending_nullifiers.values_mut() {
            if p.anchor == Some(*anchor) && p.anchor_height.is_none() {
                p.anchor_height = Some(height);
            }
        }
        for r in self.redrives.values_mut() {
            if r.anchor == *anchor && r.anchor_height.is_none() {
                r.anchor_height = Some(height);
            }
        }
    }

    pub(super) fn stale_pending_spends(&self) -> Vec<StalePendingSpend> {
        self.pending_nullifiers
            .iter()
            .filter_map(|(nf, s)| s.anchor.map(|a| (*nf, a, s.activity_id, s.anchor_height)))
            .collect()
    }

    pub(crate) fn restore_redrive(&mut self, redrive: PendingRedrive, quarantined: bool) {
        for n in &redrive.nullifiers {
            self.insert_pending(n, None);
            self.set_pending_spend(
                n,
                redrive.anchor,
                redrive.activity_id,
                redrive.anchor_height,
            );
        }
        if quarantined {
            self.quarantined_redrives
                .insert(redrive.activity_id, redrive.nullifiers);
        } else {
            self.redrives.insert(redrive.activity_id, redrive);
        }
    }

    pub(super) fn record_outgoing_note(&mut self, note: &ShieldedOutgoingNote) -> bool {
        if !self.outgoing_cmx_index.insert(note.cmx) {
            return false;
        }
        self.outgoing_notes.push(note.clone());
        true
    }

    pub(super) fn activity_page(&self, offset: usize, limit: usize) -> Vec<ShieldedActivityEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let mut all: Vec<ShieldedActivityEntry> = self.activity.values().cloned().collect();
        sort_activity_for_display(&mut all);
        all.into_iter().skip(offset).take(limit).collect()
    }
}

// ── Shared in-memory state + StoreEngine ───────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SavedPrivateContactPayment {
    Readable(PrivateContactPayment),
    Unreadable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PurgeScope {
    Wallet(WalletId),
    Subwallet(SubwalletId),
    All,
}

/// Pure in-memory state shared by [`InMemoryShieldedStore`] and `FileBackedShieldedStore`.
///
/// Every mutable access to `subwallets` goes through [`Self::subwallets_mut`], raising
/// `balance_signal` when attached.
#[derive(Debug, Default)]
pub(crate) struct ShieldedState {
    subwallets: BTreeMap<SubwalletId, SubwalletState>,
    balance_signal: Option<BalanceChangeSignal>,
    pub(crate) private_contact_payments:
        BTreeMap<(SubwalletId, [u8; 32]), SavedPrivateContactPayment>,
    pub(crate) unloaded_private_contact_payments: BTreeSet<Option<WalletId>>,
    pub(crate) unloaded_note_spends: BTreeSet<Option<WalletId>>,
    pub(crate) private_payment_journal: BTreeMap<(WalletId, [u8; 32]), PrivatePaymentRecord>,
    pub(crate) private_payment_journals: BTreeSet<WalletId>,
    pub(crate) unreadable_private_payment_journal: BTreeSet<Option<WalletId>>,
}

impl ShieldedState {
    pub(crate) fn with_balance_signal(signal: BalanceChangeSignal) -> Self {
        Self {
            balance_signal: Some(signal),
            ..Self::default()
        }
    }

    pub(super) fn subwallets_mut(&mut self) -> &mut BTreeMap<SubwalletId, SubwalletState> {
        if let Some(signal) = &self.balance_signal {
            raise_balance_change(signal);
        }
        &mut self.subwallets
    }

    fn with_sw<T: Default>(&self, id: SubwalletId, f: impl FnOnce(&SubwalletState) -> T) -> T {
        self.subwallets.get(&id).map(f).unwrap_or_default()
    }

    fn sw_mut(&mut self, id: SubwalletId) -> Option<&mut SubwalletState> {
        self.subwallets_mut().get_mut(&id)
    }

    pub(super) fn sw_or_default(&mut self, id: SubwalletId) -> &mut SubwalletState {
        self.subwallets_mut().entry(id).or_default()
    }

    fn wallet_flagged(set: &BTreeSet<Option<WalletId>>, wallet_id: WalletId) -> bool {
        set.contains(&Some(wallet_id)) || set.contains(&None)
    }

    pub(crate) fn evict_private_contact_payments(&mut self, id: SubwalletId) {
        let live = self.subwallets.get(&id);
        self.private_contact_payments.retain(|(owner, act), _| {
            *owner != id || live.is_some_and(|s| s.redrives.contains_key(act))
        });
    }

    pub(crate) fn insert_journal_records(
        &mut self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) {
        if !records.is_empty() {
            self.private_payment_journals.insert(wallet_id);
        }
        for r in records {
            self.private_payment_journal
                .insert((wallet_id, r.commitment), r.clone());
        }
    }

    pub(crate) fn has_unloaded_note_spends(&self, wallet_id: WalletId) -> bool {
        Self::wallet_flagged(&self.unloaded_note_spends, wallet_id)
    }

    pub(crate) fn local_account_balance(
        &self,
        id: SubwalletId,
    ) -> Option<ShieldedLocalAccountBalance> {
        let state = self.subwallets.get(&id);
        let spendable_credits = state.map_or(Some(0), SubwalletState::spendable_balance)?;
        Some(ShieldedLocalAccountBalance {
            spendable_credits,
            last_scanned_index: state.and_then(|s| s.last_scanned_index),
            source: state.map(|s| s.balance_source).unwrap_or_default(),
        })
    }

    pub(crate) fn restore_balance_metadata(
        &mut self,
        id: SubwalletId,
        index: u64,
        has_sync: bool,
        has_notes: bool,
    ) {
        let state = self.sw_or_default(id);
        state.last_synced_index = state.last_synced_index.max(index);
        if has_sync || index > 0 {
            state.last_scanned_index = Some(state.last_scanned_index.unwrap_or(0).max(index));
        }
        if state.balance_source == ShieldedBalanceSource::NoHistory
            && (has_notes || has_sync || index > 0)
        {
            state.balance_source = ShieldedBalanceSource::Restored;
        }
    }

    pub(crate) fn forget_scan_evidence(&mut self) {
        for state in self.subwallets_mut().values_mut() {
            state.last_scanned_index = None;
            state.balance_source = ShieldedBalanceSource::NoHistory;
        }
    }

    pub(crate) fn apply_purge(&mut self, scope: PurgeScope) {
        match scope {
            PurgeScope::Wallet(wallet_id) => {
                self.subwallets_mut()
                    .retain(|id, _| id.wallet_id != wallet_id);
                self.private_contact_payments
                    .retain(|(id, _), _| id.wallet_id != wallet_id);
                self.unloaded_private_contact_payments
                    .remove(&Some(wallet_id));
                self.unloaded_note_spends.remove(&Some(wallet_id));
            }
            PurgeScope::Subwallet(id) => {
                let id_redrives: Vec<PendingRedrive> = self.with_sw(id, |sw| {
                    sw.redrives
                        .values()
                        .filter(|r| r.nullifiers.is_empty())
                        .cloned()
                        .collect()
                });
                self.subwallets_mut().remove(&id);
                if !id_redrives.is_empty() {
                    let retained = self.sw_or_default(id);
                    for r in id_redrives {
                        retained.redrives.insert(r.activity_id, r);
                    }
                }
                self.evict_private_contact_payments(id);
            }
            PurgeScope::All => {
                self.subwallets_mut().clear();
                self.private_contact_payments.clear();
                self.unloaded_private_contact_payments.clear();
                self.unloaded_note_spends.clear();
            }
        }
    }
}

/// Backend contract for commitment-tree operations and durable recovery persistence.
pub(crate) trait TreeAndRecoveryBackend: Send + Sync + 'static {
    type Error: StdError + Send + Sync + 'static;

    fn storage_error(message: impl Into<String>) -> Self::Error;
    fn recovery_corrupted(account_index: Option<u32>, reason: impl Into<String>) -> Self::Error;

    // ── Commitment tree ────────────────────────────────────────────────
    fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error>;
    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error>;
    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error>;
    fn witness_at_depth(&self, pos: u64, depth: usize) -> Result<Option<MerklePath>, Self::Error>;
    fn tree_size(&self) -> Result<u64, Self::Error>;
    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error>;

    // ── Durable recovery hooks (default no-ops for in-memory) ──────────
    fn legacy_anchor_tree_bound(&self) -> Option<u64> {
        None
    }
    fn note_spend_scan_height(&mut self, _height: u64) -> Result<(), Self::Error> {
        Ok(())
    }
    fn persist_redrive_and_journal(
        &self,
        _id: SubwalletId,
        _r: &PendingRedrive,
        _p: Option<PrivateContactPayment>,
        _recs: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    fn persist_redrive_attempts(
        &self,
        _id: SubwalletId,
        _act: &[u8; 32],
        _n: u32,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    /// Returns `Ok(false)` when `height` exceeds backend range so memory stays unchanged.
    fn persist_anchor_height(
        &self,
        _id: SubwalletId,
        _acts: &[[u8; 32]],
        _h: u64,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
    fn delete_redrive_row(&self, _id: SubwalletId, _act: &[u8; 32]) -> Result<(), Self::Error> {
        Ok(())
    }
    fn delete_redrive_rows_containing(
        &self,
        _id: SubwalletId,
        _nf: &[u8; 32],
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    /// Open `wallet_id`'s journal and durably insert `records` (empty `records` only opens).
    fn persist_private_payment_journal(
        &self,
        _w: WalletId,
        _recs: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    fn delete_private_payment_journal_entry(
        &self,
        _w: WalletId,
        _c: &[u8; 32],
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    fn retire_undelivered_spend(
        &self,
        _id: SubwalletId,
        _act: &[u8; 32],
        _cs: &[[u8; 32]],
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
    fn purge_recovery(&self, _scope: PurgeScope) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Unified [`ShieldedStore`] engine. Field order keeps `state` before `backend` so
/// `backend` (and its lifetime file lock) drops last.
#[derive(Debug, Default)]
pub(crate) struct StoreEngine<B> {
    pub(crate) state: ShieldedState,
    pub(crate) backend: B,
}

impl<B> StoreEngine<B> {
    pub(crate) fn new(state: ShieldedState, backend: B) -> Self {
        Self { state, backend }
    }
}

impl<B: TreeAndRecoveryBackend> StoreEngine<B> {
    fn arm_redrive_paying_for(
        &mut self,
        id: SubwalletId,
        redrive: PendingRedrive,
        payment: Option<PrivateContactPayment>,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), B::Error> {
        self.backend
            .persist_redrive_and_journal(id, &redrive, payment, records)?;
        self.state.insert_journal_records(id.wallet_id, records);
        match payment {
            Some(p) => {
                self.state.private_contact_payments.insert(
                    (id, redrive.activity_id),
                    SavedPrivateContactPayment::Readable(p),
                );
            }
            None => {
                self.state
                    .private_contact_payments
                    .remove(&(id, redrive.activity_id));
            }
        }
        self.state
            .sw_or_default(id)
            .redrives
            .insert(redrive.activity_id, redrive);
        Ok(())
    }

    fn clear_pending_inner(&mut self, id: SubwalletId, nf: &[u8; 32], res: Option<u64>) -> bool {
        let cleared = self.state.sw_mut(id).is_some_and(|s| {
            res.is_none_or(|r| {
                s.pending_nullifiers
                    .get(nf)
                    .is_some_and(|p| p.reservation == Some(r))
            }) && s.clear_pending(nf)
        });
        if cleared {
            if let Err(e) = self.backend.delete_redrive_rows_containing(id, nf) {
                tracing::warn!(error = %e, "redrive row deletion failed after clearing pending; stale row may rehydrate");
            }
            self.state.evict_private_contact_payments(id);
        }
        cleared
    }

    fn purge(&mut self, scope: PurgeScope) -> Result<(), B::Error> {
        self.backend.purge_recovery(scope)?;
        self.state.apply_purge(scope);
        Ok(())
    }
}

/// Forward trait methods through a struct field (`self.$field`).
macro_rules! delegate_shielded_store {
    (@ref $field:ident, $tr:ident, $(fn $name:ident(&self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        $(
            fn $name(&self $(, $arg: $ty)*) -> $ret {
                $tr::$name(&self.$field $(, $arg)*)
            }
        )*
    };
    (@mut $field:ident, $tr:ident, $(fn $name:ident(&mut self $(, $arg:ident: $ty:ty)*) -> $ret:ty;)*) => {
        $(
            fn $name(&mut self $(, $arg: $ty)*) -> $ret {
                $tr::$name(&mut self.$field $(, $arg)*)
            }
        )*
    };
    ($wrapper:ty, $error:ty) => {
        impl ShieldedStore for $wrapper {
            type Error = $error;
            delegate_shielded_store!(@ref engine, ShieldedStore,
                fn get_unspent_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;
                fn spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error>;
                fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error>;
                fn is_note_spent(&self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error>;
                fn get_note(&self, id: SubwalletId, nf: &[u8; 32]) -> Result<Option<ShieldedNote>, Self::Error>;
                fn legacy_anchor_tree_bound(&self) -> Option<u64>;
                fn stale_pending_spends(&self, id: SubwalletId) -> Result<Vec<StalePendingSpend>, Self::Error>;
                fn private_contact_redrives_for_wallet(&self, w: WalletId) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error>;
                fn private_payment_journal_open(&self, w: WalletId) -> Result<bool, Self::Error>;
                fn private_payment_journal(&self, w: WalletId) -> Result<Vec<PrivatePaymentRecord>, Self::Error>;
                fn pending_redrives(&self, id: SubwalletId) -> Result<Vec<PendingRedrive>, Self::Error>;
                fn pending_redrives_for_wallet(&self, w: WalletId) -> Result<Vec<(SubwalletId, PendingRedrive)>, Self::Error>;
                fn get_outgoing_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedOutgoingNote>, Self::Error>;
                fn get_activity(&self, id: SubwalletId, off: usize, lim: usize) -> Result<Vec<ShieldedActivityEntry>, Self::Error>;
                fn get_activity_by_entry_id(&self, id: SubwalletId, eid: &[u8; 32]) -> Result<Option<ShieldedActivityEntry>, Self::Error>;
                fn get_activity_ids(&self, id: SubwalletId) -> Result<BTreeSet<[u8; 32]>, Self::Error>;
                fn tree_anchor(&self) -> Result<[u8; 32], Self::Error>;
                fn witness_at_depth(&self, pos: u64, depth: usize) -> Result<Option<MerklePath>, Self::Error>;
                fn tree_size(&self) -> Result<u64, Self::Error>;
                fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error>;
            );
            delegate_shielded_store!(@mut engine, ShieldedStore,
                fn save_note(&mut self, id: SubwalletId, note: &ShieldedNote) -> Result<(), Self::Error>;
                fn mark_spent(&mut self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error>;
                fn note_spend_scan_height(&mut self, height: u64) -> Result<(), Self::Error>;
                fn mark_pending(&mut self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error>;
                fn clear_pending(&mut self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error>;
                fn mark_pending_by(&mut self, id: SubwalletId, nf: &[u8; 32], res: u64) -> Result<bool, Self::Error>;
                fn clear_pending_reserved_by(&mut self, id: SubwalletId, nf: &[u8; 32], res: u64) -> Result<bool, Self::Error>;
                fn set_pending_spend(&mut self, id: SubwalletId, nf: &[u8; 32], a: [u8; 32], act: [u8; 32], h: Option<u64>) -> Result<(), Self::Error>;
                fn note_anchor_recorded(&mut self, id: SubwalletId, a: &[u8; 32], h: u64) -> Result<(), Self::Error>;
                fn arm_redrive(&mut self, id: SubwalletId, r: PendingRedrive) -> Result<(), Self::Error>;
                fn arm_private_contact_payment(&mut self, id: SubwalletId, r: PendingRedrive, p: PrivateContactPayment, e: &[PrivatePaymentEntry], h: u64, pos: Option<u64>) -> Result<(), Self::Error>;
                fn open_private_payment_journal(&mut self, w: WalletId) -> Result<(), Self::Error>;
                fn journal_private_payments(&mut self, w: WalletId, recs: &[PrivatePaymentRecord]) -> Result<(), Self::Error>;
                fn discharge_private_payment(&mut self, w: WalletId, c: &[u8; 32]) -> Result<bool, Self::Error>;
                fn retire_undelivered_spend(&mut self, id: SubwalletId, act: &[u8; 32], cs: &[[u8; 32]]) -> Result<bool, Self::Error>;
                fn bump_redrive_attempts(&mut self, id: SubwalletId, act: &[u8; 32]) -> Result<u32, Self::Error>;
                fn clear_redrive(&mut self, id: SubwalletId, act: &[u8; 32]) -> Result<(), Self::Error>;
                fn record_outgoing_note(&mut self, id: SubwalletId, n: &ShieldedOutgoingNote) -> Result<bool, Self::Error>;
                fn save_activity(&mut self, id: SubwalletId, e: &ShieldedActivityEntry) -> Result<(), Self::Error>;
                fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error>;
                fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error>;
                fn set_last_synced_note_index(&mut self, id: SubwalletId, index: u64) -> Result<(), Self::Error>;
                fn purge_wallet(&mut self, w: WalletId) -> Result<(), Self::Error>;
                fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error>;
                fn purge_all_subwallets(&mut self) -> Result<(), Self::Error>;
                fn reset_commitment_tree(&mut self) -> Result<(), Self::Error>;
            );
        }
    };
}

pub(super) use delegate_shielded_store;

impl<B: TreeAndRecoveryBackend> ShieldedStore for StoreEngine<B> {
    type Error = B::Error;

    fn save_note(&mut self, id: SubwalletId, note: &ShieldedNote) -> Result<(), Self::Error> {
        self.state.sw_or_default(id).save_note(note);
        Ok(())
    }

    fn get_unspent_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self
            .state
            .with_sw(id, |s| s.unspent_notes_iter().cloned().collect()))
    }

    fn spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        self.state
            .subwallets
            .get(&id)
            .map_or(Some(0), SubwalletState::spendable_balance)
            .ok_or_else(|| B::storage_error("spendable shielded balance exceeds u64"))
    }

    fn get_all_notes(&self, id: SubwalletId) -> Result<Vec<ShieldedNote>, Self::Error> {
        Ok(self.state.with_sw(id, |s| s.notes.clone()))
    }

    fn is_note_spent(&self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self
            .state
            .with_sw(id, |s| s.note(nf).is_some_and(|n| n.is_spent)))
    }

    fn get_note(
        &self,
        id: SubwalletId,
        nf: &[u8; 32],
    ) -> Result<Option<ShieldedNote>, Self::Error> {
        Ok(self.state.with_sw(id, |s| s.note(nf).cloned()))
    }

    fn mark_spent(&mut self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error> {
        let Some(sw) = self.state.sw_mut(id) else {
            return Ok(false);
        };
        let (newly_spent, dropped) = sw.mark_spent(nf);
        for act in &dropped {
            if let Err(e) = self.backend.delete_redrive_row(id, act) {
                tracing::warn!(error = %e, "redrive row deletion failed after mark_spent; stale row may rehydrate");
            }
            self.state.private_contact_payments.remove(&(id, *act));
        }
        Ok(newly_spent)
    }

    fn mark_pending(&mut self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self.state.sw_or_default(id).insert_pending(nf, None))
    }

    fn clear_pending(&mut self, id: SubwalletId, nf: &[u8; 32]) -> Result<bool, Self::Error> {
        Ok(self.clear_pending_inner(id, nf, None))
    }

    fn mark_pending_by(
        &mut self,
        id: SubwalletId,
        nf: &[u8; 32],
        res: u64,
    ) -> Result<bool, Self::Error> {
        Ok(self.state.sw_or_default(id).insert_pending(nf, Some(res)))
    }

    fn clear_pending_reserved_by(
        &mut self,
        id: SubwalletId,
        nf: &[u8; 32],
        res: u64,
    ) -> Result<bool, Self::Error> {
        Ok(self.clear_pending_inner(id, nf, Some(res)))
    }

    fn set_pending_spend(
        &mut self,
        id: SubwalletId,
        nf: &[u8; 32],
        anchor: [u8; 32],
        act: [u8; 32],
        h: Option<u64>,
    ) -> Result<(), Self::Error> {
        if let Some(sw) = self.state.sw_mut(id) {
            sw.set_pending_spend(nf, anchor, act, h);
        }
        Ok(())
    }

    fn note_anchor_recorded(
        &mut self,
        id: SubwalletId,
        anchor: &[u8; 32],
        height: u64,
    ) -> Result<(), Self::Error> {
        let Some(sw) = self.state.sw_mut(id) else {
            return Ok(());
        };
        let acts: Vec<[u8; 32]> = sw
            .redrives
            .values()
            .filter(|r| r.anchor == *anchor && r.anchor_height.is_none())
            .map(|r| r.activity_id)
            .collect();
        if self.backend.persist_anchor_height(id, &acts, height)? {
            sw.note_anchor_recorded(anchor, height);
        }
        Ok(())
    }

    fn stale_pending_spends(&self, id: SubwalletId) -> Result<Vec<StalePendingSpend>, Self::Error> {
        Ok(self.state.with_sw(id, SubwalletState::stale_pending_spends))
    }

    fn arm_redrive(&mut self, id: SubwalletId, redrive: PendingRedrive) -> Result<(), Self::Error> {
        self.arm_redrive_paying_for(id, redrive, None, &[])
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
            return Err(B::storage_error(
                "a private payment's record spends no note",
            ));
        }
        let records: Vec<PrivatePaymentRecord> = entries
            .iter()
            .map(|e| PrivatePaymentRecord {
                account_index: id.account_index,
                activity_id: redrive.activity_id,
                anchor: redrive.anchor,
                anchor_height: Some(anchor_height),
                commitment: e.commitment,
                payment,
                nullifiers: redrive.nullifiers.clone(),
                entry_hash: Some(e.entry_hash),
                store_position,
            })
            .collect();
        self.arm_redrive_paying_for(id, redrive, Some(payment), &records)
    }

    fn private_contact_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(PendingRedrive, PrivateContactPayment)>, Self::Error> {
        if ShieldedState::wallet_flagged(&self.state.unloaded_private_contact_payments, wallet_id) {
            return Err(B::recovery_corrupted(
                None,
                "a damaged saved payment of the wallet carries a private contact request association",
            ));
        }
        let mut out = Vec::new();
        for (id, r) in self.pending_redrives_for_wallet(wallet_id)? {
            match self
                .state
                .private_contact_payments
                .get(&(id, r.activity_id))
            {
                None => {}
                Some(SavedPrivateContactPayment::Readable(p)) => out.push((r, *p)),
                Some(SavedPrivateContactPayment::Unreadable) => {
                    return Err(B::recovery_corrupted(
                        Some(id.account_index),
                        "the private contact request a saved payment pays for does not decode",
                    ));
                }
            }
        }
        Ok(out)
    }

    fn private_payment_journal_open(&self, wallet_id: WalletId) -> Result<bool, Self::Error> {
        Ok(self.state.private_payment_journals.contains(&wallet_id))
    }

    fn open_private_payment_journal(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        if !self.state.private_payment_journals.contains(&wallet_id) {
            self.backend
                .persist_private_payment_journal(wallet_id, &[])?;
            self.state.private_payment_journals.insert(wallet_id);
        }
        Ok(())
    }

    fn private_payment_journal(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<PrivatePaymentRecord>, Self::Error> {
        if ShieldedState::wallet_flagged(&self.state.unreadable_private_payment_journal, wallet_id)
        {
            return Err(B::recovery_corrupted(
                None,
                "a private payment journal record of the wallet does not read back",
            ));
        }
        Ok(self
            .state
            .private_payment_journal
            .range((wallet_id, [0u8; 32])..=(wallet_id, [u8::MAX; 32]))
            .map(|(_, r)| r.clone())
            .collect())
    }

    fn journal_private_payments(
        &mut self,
        wallet_id: WalletId,
        records: &[PrivatePaymentRecord],
    ) -> Result<(), Self::Error> {
        if records.is_empty() {
            return Ok(());
        }
        if records.iter().any(|r| r.nullifiers.is_empty()) {
            return Err(B::storage_error(
                "a private payment's record spends no note",
            ));
        }
        self.backend
            .persist_private_payment_journal(wallet_id, records)?;
        self.state.insert_journal_records(wallet_id, records);
        Ok(())
    }

    fn discharge_private_payment(
        &mut self,
        wallet_id: WalletId,
        commitment: &[u8; 32],
    ) -> Result<bool, Self::Error> {
        self.backend
            .delete_private_payment_journal_entry(wallet_id, commitment)?;
        Ok(self
            .state
            .private_payment_journal
            .remove(&(wallet_id, *commitment))
            .is_some())
    }

    fn retire_undelivered_spend(
        &mut self,
        id: SubwalletId,
        act: &[u8; 32],
        cs: &[[u8; 32]],
    ) -> Result<bool, Self::Error> {
        let eligible = self
            .state
            .with_sw(id, |s| s.redrives.get(act).is_some_and(|r| r.attempts == 0));
        if !eligible || !self.backend.retire_undelivered_spend(id, act, cs)? {
            return Ok(false);
        }
        if let Some(sw) = self.state.sw_mut(id) {
            sw.redrives.remove(act);
        }
        self.state.private_contact_payments.remove(&(id, *act));
        for c in cs {
            self.state
                .private_payment_journal
                .remove(&(id.wallet_id, *c));
        }
        Ok(true)
    }

    fn pending_redrives(&self, id: SubwalletId) -> Result<Vec<PendingRedrive>, Self::Error> {
        Ok(self
            .state
            .with_sw(id, |s| s.redrives.values().cloned().collect()))
    }

    fn pending_redrives_for_wallet(
        &self,
        wallet_id: WalletId,
    ) -> Result<Vec<(SubwalletId, PendingRedrive)>, Self::Error> {
        Ok(self
            .state
            .subwallets
            .iter()
            .filter(|(id, _)| id.wallet_id == wallet_id)
            .flat_map(|(id, sw)| sw.redrives.values().cloned().map(|r| (*id, r)))
            .collect())
    }

    fn bump_redrive_attempts(
        &mut self,
        id: SubwalletId,
        act: &[u8; 32],
    ) -> Result<u32, Self::Error> {
        let Some(next) = self.state.with_sw(id, |s| {
            s.redrives.get(act).map(|r| r.attempts.saturating_add(1))
        }) else {
            return Ok(0);
        };
        self.backend.persist_redrive_attempts(id, act, next)?;
        Ok(self
            .state
            .sw_mut(id)
            .and_then(|s| s.redrives.get_mut(act))
            .map(|r| {
                r.attempts = r.attempts.saturating_add(1);
                r.attempts
            })
            .unwrap_or(0))
    }

    fn clear_redrive(&mut self, id: SubwalletId, act: &[u8; 32]) -> Result<(), Self::Error> {
        self.backend.delete_redrive_row(id, act)?;
        if let Some(sw) = self.state.sw_mut(id) {
            sw.redrives.remove(act);
        }
        self.state.private_contact_payments.remove(&(id, *act));
        Ok(())
    }

    fn record_outgoing_note(
        &mut self,
        id: SubwalletId,
        note: &ShieldedOutgoingNote,
    ) -> Result<bool, Self::Error> {
        Ok(self.state.sw_or_default(id).record_outgoing_note(note))
    }

    fn get_outgoing_notes(
        &self,
        id: SubwalletId,
    ) -> Result<Vec<ShieldedOutgoingNote>, Self::Error> {
        Ok(self.state.with_sw(id, |s| s.outgoing_notes.clone()))
    }

    fn save_activity(
        &mut self,
        id: SubwalletId,
        entry: &ShieldedActivityEntry,
    ) -> Result<(), Self::Error> {
        self.state
            .sw_or_default(id)
            .activity
            .insert(entry.id, entry.clone());
        Ok(())
    }

    fn get_activity(
        &self,
        id: SubwalletId,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ShieldedActivityEntry>, Self::Error> {
        Ok(self.state.with_sw(id, |s| s.activity_page(offset, limit)))
    }

    fn get_activity_by_entry_id(
        &self,
        id: SubwalletId,
        eid: &[u8; 32],
    ) -> Result<Option<ShieldedActivityEntry>, Self::Error> {
        Ok(self.state.with_sw(id, |s| s.activity.get(eid).cloned()))
    }

    fn get_activity_ids(&self, id: SubwalletId) -> Result<BTreeSet<[u8; 32]>, Self::Error> {
        Ok(self
            .state
            .with_sw(id, |s| s.activity.keys().copied().collect()))
    }

    delegate_shielded_store!(@ref backend, TreeAndRecoveryBackend,
        fn legacy_anchor_tree_bound(&self) -> Option<u64>;
        fn tree_anchor(&self) -> Result<[u8; 32], Self::Error>;
        fn witness_at_depth(&self, pos: u64, depth: usize) -> Result<Option<MerklePath>, Self::Error>;
        fn tree_size(&self) -> Result<u64, Self::Error>;
    );
    delegate_shielded_store!(@mut backend, TreeAndRecoveryBackend,
        fn note_spend_scan_height(&mut self, height: u64) -> Result<(), Self::Error>;
        fn append_commitment(&mut self, cmx: &[u8; 32], marked: bool) -> Result<(), Self::Error>;
        fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error>;
        fn reset_commitment_tree(&mut self) -> Result<(), Self::Error>;
    );

    fn last_synced_note_index(&self, id: SubwalletId) -> Result<u64, Self::Error> {
        Ok(self.state.with_sw(id, |s| s.last_synced_index))
    }

    fn set_last_synced_note_index(
        &mut self,
        id: SubwalletId,
        index: u64,
    ) -> Result<(), Self::Error> {
        let state = self.state.sw_or_default(id);
        state.last_synced_index = index;
        state.last_scanned_index = Some(index);
        state.balance_source = ShieldedBalanceSource::ScannedThisSession;
        Ok(())
    }

    fn purge_wallet(&mut self, wallet_id: WalletId) -> Result<(), Self::Error> {
        self.purge(PurgeScope::Wallet(wallet_id))
    }

    fn purge_subwallet(&mut self, id: SubwalletId) -> Result<(), Self::Error> {
        self.purge(PurgeScope::Subwallet(id))
    }

    fn purge_all_subwallets(&mut self) -> Result<(), Self::Error> {
        self.purge(PurgeScope::All)
    }
}

// ── InMemoryShieldedStore ──────────────────────────────────────────────

/// Error type for [`InMemoryShieldedStore`].
#[derive(Debug, Clone, Error)]
#[error("{0}")]
pub struct InMemoryStoreError(String);

#[derive(Debug, Default)]
struct MemoryBackend {
    tree_size: u64,
    checkpoints: Vec<u32>,
}

impl TreeAndRecoveryBackend for MemoryBackend {
    type Error = InMemoryStoreError;

    fn storage_error(message: impl Into<String>) -> Self::Error {
        InMemoryStoreError(message.into())
    }
    fn recovery_corrupted(_account_index: Option<u32>, reason: impl Into<String>) -> Self::Error {
        InMemoryStoreError(reason.into())
    }
    fn append_commitment(&mut self, _cmx: &[u8; 32], _marked: bool) -> Result<(), Self::Error> {
        self.tree_size += 1;
        Ok(())
    }
    fn checkpoint_tree(&mut self, checkpoint_id: u32) -> Result<(), Self::Error> {
        if !self
            .checkpoints
            .last()
            .is_some_and(|&last| checkpoint_id <= last)
        {
            self.checkpoints.push(checkpoint_id);
        }
        Ok(())
    }
    fn tree_anchor(&self) -> Result<[u8; 32], Self::Error> {
        Ok([0u8; 32])
    }
    fn witness_at_depth(
        &self,
        _pos: u64,
        _depth: usize,
    ) -> Result<Option<MerklePath>, Self::Error> {
        Err(InMemoryStoreError(
            "Merkle witness not supported in in-memory store".into(),
        ))
    }
    fn tree_size(&self) -> Result<u64, Self::Error> {
        Ok(self.tree_size)
    }
    fn reset_commitment_tree(&mut self) -> Result<(), Self::Error> {
        self.tree_size = 0;
        self.checkpoints.clear();
        Ok(())
    }
}

/// In-memory [`ShieldedStore`] for tests and short-lived wallets (flat commitment list;
/// real witness generation is unsupported).
#[derive(Debug, Default)]
pub struct InMemoryShieldedStore {
    engine: StoreEngine<MemoryBackend>,
}

impl InMemoryShieldedStore {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn checkpoint_ids(&self) -> &[u32] {
        &self.engine.backend.checkpoints
    }
}

delegate_shielded_store!(InMemoryShieldedStore, InMemoryStoreError);

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::ptr;

    use super::super::activity::{
        ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus, ShieldedDirection,
    };
    use super::super::test_kit::{activity, note, redrive};
    use super::*;

    fn test_id(account: u32) -> SubwalletId {
        SubwalletId::new([0xAA; 32], account)
    }

    fn note_nf(nf: [u8; 32], value: u64) -> ShieldedNote {
        let mut n = note(0, value, 1);
        n.nullifier = nf;
        n
    }

    #[test]
    fn should_borrow_spendable_notes_and_preserve_the_selection_filter() {
        let mut state = SubwalletState::default();
        for tag in 1..=4u8 {
            state.save_note(&note_nf([tag; 32], u64::from(tag) * 100));
        }
        state.insert_pending(&[2; 32], None);
        state.mark_spent(&[3; 32]);

        let borrowed: Vec<_> = state.unspent_notes_iter().collect();
        assert_eq!(borrowed.len(), 2);
        assert!(ptr::eq(borrowed[0], &state.notes[0]));
        assert!(ptr::eq(borrowed[1], &state.notes[3]));
        assert_eq!(state.spendable_balance(), Some(500));
        assert_eq!(
            state
                .unspent_notes_iter()
                .map(|n| n.value)
                .collect::<Vec<_>>(),
            vec![100, 400]
        );
        state.clear_pending(&[2; 32]);
        assert_eq!(state.spendable_balance(), Some(700));
    }

    #[test]
    fn should_track_note_lifecycle_isolation_dedup_overflow_and_spent_monotonicity() {
        let mut s = InMemoryShieldedStore::new();
        let (id, other, nf) = (test_id(0), test_id(1), [1; 32]);
        let mut n = note_nf(nf, 1_000);
        n.position = 42;
        s.save_note(id, &n).unwrap();

        let unspent = s.get_unspent_notes(id).unwrap();
        assert_eq!(unspent.len(), 1);
        assert_eq!(unspent[0].position, 42);
        assert_eq!(unspent[0].value, 1_000);
        assert!(s.get_unspent_notes(other).unwrap().is_empty());
        assert!(!s.is_note_spent(id, &nf).unwrap());
        s.mark_pending(id, &nf).unwrap();
        assert!(!s.is_note_spent(id, &nf).unwrap());
        s.clear_pending(id, &nf).unwrap();

        // Twin note sharing a nullifier replaces the first without inflating balance.
        let twin = ShieldedNote {
            position: 99,
            block_height: 12,
            ..n.clone()
        };
        s.save_note(id, &twin).unwrap();
        assert_eq!(s.get_all_notes(id).unwrap().len(), 1);
        assert_eq!(s.spendable_balance(id).unwrap(), 1_000);

        // Spending is idempotent and a stale unspent re-save cannot clear `is_spent`.
        assert!(s.mark_spent(id, &nf).unwrap());
        assert!(!s.mark_spent(id, &nf).unwrap());
        assert!(s.is_note_spent(id, &nf).unwrap());
        assert!(!s.is_note_spent(id, &[2; 32]).unwrap());
        assert!(!s.is_note_spent(other, &nf).unwrap());
        s.save_note(id, &n).unwrap();
        assert!(s.is_note_spent(id, &nf).unwrap());
        assert!(s.get_unspent_notes(id).unwrap().is_empty());

        // Checked addition rejects u64 overflow; pending/spent notes are excluded before summing.
        let mut ov = InMemoryShieldedStore::new();
        ov.save_note(id, &note_nf([1; 32], u64::MAX)).unwrap();
        ov.save_note(id, &note_nf([2; 32], 1)).unwrap();
        let err = ov.spendable_balance(id).unwrap_err();
        assert!(err.to_string().contains("exceeds u64"));
        ov.mark_pending(id, &[2; 32]).unwrap();
        assert_eq!(ov.spendable_balance(id).unwrap(), u64::MAX);
        assert_eq!(ov.spendable_balance(other).unwrap(), 0);
        let foreign = SubwalletId::new([0xBB; 32], 0);
        assert_eq!(ov.spendable_balance(foreign).unwrap(), 0);
        ov.clear_pending(id, &[2; 32]).unwrap();
        assert!(ov.spendable_balance(id).is_err());
        ov.mark_spent(id, &[2; 32]).unwrap();
        assert_eq!(ov.spendable_balance(id).unwrap(), u64::MAX);
        ov.mark_spent(id, &[1; 32]).unwrap();
        assert_eq!(ov.spendable_balance(id).unwrap(), 0);
    }

    #[test]
    fn should_manage_pending_spends_redrive_drop_and_account_purge() {
        let mut s = InMemoryShieldedStore::new();
        let (wallet_id, id) = ([0x81; 32], SubwalletId::new([0x81; 32], 4));
        let (n1, n2, anchor, act) = ([3; 32], [4; 32], [8; 32], [9; 32]);
        s.save_note(id, &note_nf(n1, 500)).unwrap();

        // Unarmed reservation hides note from selection without surfacing as stale.
        assert!(s.mark_pending(id, &n1).unwrap());
        assert!(s.get_unspent_notes(id).unwrap().is_empty());
        assert!(s.stale_pending_spends(id).unwrap().is_empty());

        // Armed with recorded anchor: retained while recorded, released when pruned.
        s.set_pending_spend(id, &n1, anchor, act, Some(10)).unwrap();
        assert_eq!(
            s.stale_pending_spends(id).unwrap(),
            vec![(n1, anchor, Some(act), Some(10))]
        );
        for (recorded, released) in [
            (HashSet::from([anchor]), false),
            (HashSet::from([[0xEE; 32]]), true),
        ] {
            for (nf, a, _, _) in s.stale_pending_spends(id).unwrap() {
                if !recorded.contains(&a) {
                    assert!(s.clear_pending(id, &nf).unwrap());
                }
            }
            assert_eq!(s.stale_pending_spends(id).unwrap().is_empty(), released);
            assert_eq!(
                s.get_unspent_notes(id).unwrap().len(),
                usize::from(released)
            );
        }

        // mark_spent and clear_pending both drop their redrive record.
        let rec = redrive(act, anchor, vec![n1, n2], vec![1, 2, 3]);
        s.mark_pending(id, &n1).unwrap();
        s.arm_redrive(id, rec.clone()).unwrap();
        assert!(s.mark_spent(id, &n1).unwrap() && s.pending_redrives(id).unwrap().is_empty());

        s.mark_pending(id, &n2).unwrap();
        s.arm_redrive(id, rec.clone()).unwrap();
        assert!(s.clear_pending(id, &n2).unwrap() && s.pending_redrives(id).unwrap().is_empty());

        // Account purge retains wallet-wide identity guards (empty nullifiers) only.
        let mut guard = redrive([0x11; 32], [0x22; 32], vec![], vec![0x33; 16]);
        guard.attempts = 7;
        s.arm_redrive(id, guard.clone()).unwrap();
        s.arm_redrive(id, rec).unwrap();
        s.purge_subwallet(id).unwrap();
        assert_eq!(s.pending_redrives(id).unwrap(), vec![guard.clone()]);
        assert_eq!(
            s.pending_redrives_for_wallet(wallet_id).unwrap(),
            vec![(id, guard)]
        );
    }

    #[test]
    fn should_isolate_sync_watermarks_tree_reset_and_activity_pagination() {
        let mut s = InMemoryShieldedStore::new();
        let (a, b) = (test_id(0), test_id(1));
        assert_eq!(s.last_synced_note_index(a).unwrap(), 0);
        s.set_last_synced_note_index(a, 100).unwrap();
        assert_eq!(s.last_synced_note_index(a).unwrap(), 100);
        assert_eq!(s.last_synced_note_index(b).unwrap(), 0);

        s.append_commitment(&[1; 32], true).unwrap();
        s.append_commitment(&[2; 32], false).unwrap();
        s.checkpoint_tree(2).unwrap();
        s.checkpoint_tree(1).unwrap();
        assert_eq!(s.checkpoint_ids(), &[2]);
        assert_eq!(s.tree_anchor().unwrap(), [0; 32]);
        assert_eq!(s.tree_size().unwrap(), 2);
        s.reset_commitment_tree().unwrap();
        assert_eq!(s.tree_size().unwrap(), 0);
        s.append_commitment(&[3; 32], true).unwrap();
        assert_eq!(s.tree_size().unwrap(), 1);

        let entry = |id: u8, h: Option<u64>, st: ShieldedActivityStatus| {
            let mut e: ShieldedActivityEntry = activity(
                [id; 32],
                ShieldedDirection::Out,
                ShieldedActivityKind::Sent,
                1,
                st,
            );
            e.block_height = h;
            e.note_cmxs = vec![[id; 32]];
            e
        };
        let (confirmed, pending) = (
            ShieldedActivityStatus::Confirmed,
            ShieldedActivityStatus::Pending,
        );
        s.save_activity(a, &entry(1, Some(10), confirmed)).unwrap();
        s.save_activity(a, &entry(2, Some(20), confirmed)).unwrap();
        s.save_activity(a, &entry(3, None, pending)).unwrap();
        let page = s.get_activity(a, 0, 10).unwrap();
        assert_eq!(
            page.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![[3; 32], [2; 32], [1; 32]]
        );

        s.save_activity(a, &entry(1, None, pending)).unwrap();
        assert_eq!(s.get_activity(a, 0, 10).unwrap().len(), 3);
        assert_eq!(s.get_activity_ids(a).unwrap().len(), 3);
        assert_eq!(s.get_activity(a, 0, 2).unwrap().len(), 2);
        assert_eq!(s.get_activity(a, 2, 10).unwrap().len(), 1);
        assert!(s.get_activity(a, 0, 0).unwrap().is_empty());
        assert!(s.get_activity_by_entry_id(a, &[2; 32]).unwrap().is_some());
        assert!(s.get_activity_by_entry_id(a, &[9; 32]).unwrap().is_none());
    }

    #[test]
    fn should_roundtrip_binary_codecs_and_reject_malformed_bytes() {
        for (i, fee_kind) in [
            ShieldedFeeKind::Base,
            ShieldedFeeKind::Unshield,
            ShieldedFeeKind::Withdrawal,
            ShieldedFeeKind::IdentityCreate { num_keys: 3 },
            ShieldedFeeKind::IdentityTopUp,
        ]
        .into_iter()
        .enumerate()
        {
            let ctx = SpendContext {
                operation_version: 13,
                network_version: i.is_multiple_of(2).then_some(14),
                fee_kind,
                planned_fee: 1_000 + i as u64,
            };
            assert_eq!(
                SpendContext::from_bytes(&ctx.to_bytes().unwrap()),
                Some(ctx)
            );
        }
        assert_eq!(
            SpendContext {
                operation_version: 13,
                network_version: None,
                fee_kind: ShieldedFeeKind::TokenPurchase,
                planned_fee: 1
            }
            .to_bytes(),
            None
        );
        assert_eq!(SpendContext::from_bytes(&[2u8; 22]), None);
        assert_eq!(SpendContext::from_bytes(&[1u8; 10]), None);

        let payment = PrivateContactPayment {
            sender: [0x64; 32],
            recipient: [0x65; 32],
            account_reference: 3,
        };
        assert_eq!(
            PrivateContactPayment::from_bytes(&payment.to_bytes()),
            Some(payment)
        );
        assert_eq!(PrivateContactPayment::from_bytes(&[0u8; 67]), None);

        let mk = |h, eh, pos| PrivatePaymentRecord {
            account_index: 2,
            activity_id: [0x61; 32],
            anchor: [0x62; 32],
            anchor_height: h,
            commitment: [0x63; 32],
            payment,
            nullifiers: vec![[0x66; 32], [0x68; 32]],
            entry_hash: eh,
            store_position: pos,
        };
        for h in [None, Some(0), Some(41)] {
            let rec = mk(h, None, None);
            let bytes = rec.to_bytes().unwrap();
            assert_eq!(bytes[69..77], h.unwrap_or(u64::MAX).to_le_bytes());
            assert_eq!(PrivatePaymentRecord::from_bytes(&bytes), Some(rec));
        }
        for (eh, pos) in [
            (None, None),
            (Some([0x67; 32]), None),
            (None, Some(9)),
            (Some([0x67; 32]), Some(u64::MAX - 1)),
        ] {
            let rec = mk(Some(41), eh, pos);
            let mut bytes = rec.to_bytes().unwrap();
            assert_eq!(PrivatePaymentRecord::from_bytes(&bytes), Some(rec));
            bytes.push(0);
            assert_eq!(PrivatePaymentRecord::from_bytes(&bytes), None);
        }
        let base = mk(Some(41), None, None);
        let mut v3 = base.to_bytes().unwrap();
        v3.truncate(v3.len() - 2);
        v3[0] = 3;
        assert_eq!(PrivatePaymentRecord::from_bytes(&v3), Some(base.clone()));
        v3.push(0);
        assert_eq!(PrivatePaymentRecord::from_bytes(&v3), None);

        let mut bad = base.to_bytes().unwrap();
        let idx = bad.len() - 2;
        bad[idx] = 2;
        assert_eq!(PrivatePaymentRecord::from_bytes(&bad), None);
    }
}
