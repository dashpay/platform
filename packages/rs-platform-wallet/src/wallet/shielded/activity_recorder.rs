//! Live activity recording for the six shielded operation paths.

use std::collections::BTreeMap;

use dash_sdk::platform::shielded::{try_decrypt_note, try_recover_outgoing_note};
use dash_sdk::query_types::ShieldedEncryptedNote;
use grovedb_commitment_tree::{ExtractedNoteCommitment, PaymentAddress};

use super::activity::{
    compute_activity_id, ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus,
    ShieldedDirection,
};
use super::keys::AccountViewingKeys;
use super::store::{PendingRedrive, ShieldedNote, SubwalletId};
use crate::changeset::ShieldedChangeSet;

use dpp::serialization::PlatformDeserializableTrusted;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;

/// Why a durable debit could not be matched to proposed viewing keys.
#[derive(Debug)]
pub(super) enum IdentityRecoveryError {
    Malformed(String),
    /// Wrong keys and damaged ciphertext/commitment metadata are indistinguishable.
    OutputsUnrecoverable,
}

pub(super) fn identity_redrive_output_cmxs(
    redrive: &PendingRedrive,
    keys: &AccountViewingKeys,
) -> Result<Vec<[u8; 32]>, IdentityRecoveryError> {
    if !redrive.nullifiers.is_empty() {
        return Err(IdentityRecoveryError::Malformed(
            "not an identity debit".to_owned(),
        ));
    }
    let transition = StateTransition::deserialize_from_bytes_trusted(&redrive.st_bytes)
        .map_err(|e| IdentityRecoveryError::Malformed(format!("invalid signed transition: {e}")))?;
    let StateTransition::ShieldFromIdentity(transition) = transition else {
        return Err(IdentityRecoveryError::Malformed(
            "unexpected transition type".to_owned(),
        ));
    };
    let cmxs = visible_output_cmxs(transition.actions(), keys);
    if cmxs.is_empty() || compute_activity_id(&cmxs) != redrive.activity_id {
        return Err(IdentityRecoveryError::OutputsUnrecoverable);
    }
    Ok(cmxs)
}

/// Reconstruct the wallet-visible output cmxs from a built bundle's
/// serialized actions, using the wallet's own viewing keys — the same
/// IVK-decrypt + OVK-recover the scan runs, so the resulting id matches.
///
/// An action's cmx is included iff:
/// - it IVK-decrypts under `keys.incoming_viewing_key` (an own output —
///   a change note or a self-send), OR
/// - it OVK-recovers under `keys.outgoing_viewing_key` (a send the
///   wallet authored, encrypted to its own OVK at build time).
///
/// Dummy fillers (random OVK, not own IVK) and spend actions (no recoverable output plaintext for
/// this wallet) contribute nothing — exactly the outputs the scan can't see either.
/// Order-independent: the caller hashes via [`compute_activity_id`], which sorts + dedups.
pub fn visible_output_cmxs(
    actions: &[SerializedAction],
    keys: &AccountViewingKeys,
) -> Vec<[u8; 32]> {
    visible_outputs(actions, keys)
        .into_iter()
        .map(|output| output.cmx)
        .collect()
}

/// One wallet-visible output of a built bundle
/// ([`visible_outputs`]).
pub(super) struct VisibleOutput {
    pub(super) cmx: [u8; 32],
    pub(super) sent_to: Option<PaymentAddress>,
    /// The credits the output carries.
    pub(super) value: u64,
}

pub(super) fn visible_outputs(
    actions: &[SerializedAction],
    keys: &AccountViewingKeys,
) -> Vec<VisibleOutput> {
    let mut outputs = Vec::new();
    for a in actions {
        let wire = ShieldedEncryptedNote {
            cmx: a.cmx.to_vec(),
            nullifier: a.nullifier.to_vec(),
            cv_net: a.cv_net.to_vec(),
            encrypted_note: a.encrypted_note.clone(),
        };
        if let Some((note, _addr)) = try_decrypt_note(&keys.prepared_ivk, &wire) {
            outputs.push(VisibleOutput {
                cmx: ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
                sent_to: None,
                value: note.value().inner(),
            });
            continue;
        }
        if let Some((note, recipient, _memo)) =
            try_recover_outgoing_note(&keys.outgoing_viewing_key, &wire)
        {
            outputs.push(VisibleOutput {
                cmx: ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
                sent_to: Some(recipient),
                value: note.value().inner(),
            });
        }
    }
    outputs
}

/// How the wallet records a shield it paid for from outside the pool, and on which account
/// ([`classify_paid_shield`]).
pub(super) struct PaidShieldRecord<'a> {
    pub(super) account: u32,
    pub(super) keys: &'a AccountViewingKeys,
    pub(super) kind: ShieldedActivityKind,
    pub(super) direction: ShieldedDirection,
    pub(super) counterparty: Option<Vec<u8>>,
}

/// Classify a shield the wallet paid for from outside the shielded pool, such as a funding from a
/// Core asset lock.
///
/// An output one of `accounts` decrypts with its incoming viewing key is the wallet's own funding:
/// that account records it as `own_kind` coming in. Otherwise the output pays another party's
/// address, which only the wallet's outgoing viewing key recovers: the account whose key does
/// records a [`ShieldedActivityKind::Sent`] going out to that address. Its pool balance never
/// holds the note, so recording it as coming in would show money the account does not have. The
/// same rule records a shield from Platform addresses or from an identity to another party
/// ([`super::operations::ShieldOutput`]), and a restore's scan derives the same row from the
/// recovered output. `None` when no account sees any output.
pub(super) fn classify_paid_shield<'a>(
    accounts: &'a BTreeMap<u32, AccountViewingKeys>,
    actions: &[SerializedAction],
    own_kind: ShieldedActivityKind,
) -> Option<PaidShieldRecord<'a>> {
    let mut paid_to_other = None;
    for (&account, keys) in accounts {
        let outputs = visible_outputs(actions, keys);
        if outputs.iter().any(|output| output.sent_to.is_none()) {
            return Some(PaidShieldRecord {
                account,
                keys,
                kind: own_kind,
                direction: ShieldedDirection::In,
                counterparty: None,
            });
        }
        if paid_to_other.is_none() {
            paid_to_other = outputs
                .iter()
                .find_map(|output| output.sent_to.as_ref())
                .map(|recipient| PaidShieldRecord {
                    account,
                    keys,
                    kind: ShieldedActivityKind::Sent,
                    direction: ShieldedDirection::Out,
                    counterparty: Some(recipient.to_raw_address_bytes().to_vec()),
                });
        }
    }
    paid_to_other
}

/// Inputs the recorder needs that aren't carried by the kind itself.
pub struct LiveEntryParams<'a> {
    /// The classified kind (rich — the live path knows it exactly).
    pub kind: ShieldedActivityKind,
    /// Net direction relative to the wallet.
    pub direction: ShieldedDirection,
    /// Display amount in credits (principal — excludes self-change and
    /// zero-value fillers).
    pub amount: u64,
    /// Exact fee in credits ([`ShieldedActivityEntry::fee`]). Pass `None` for one only Platform
    /// can tell, never an estimate.
    pub fee: Option<u64>,
    /// Counterparty bytes (43B Orchard / 21B PlatformAddress / Core
    /// script) or `None`.
    pub counterparty: Option<Vec<u8>>,
    /// 36-byte memo when present and non-zero.
    pub memo: Option<Vec<u8>>,
    /// The bundle's serialized actions, for cmx extraction + nullifier
    /// linkage.
    pub actions: &'a [SerializedAction],
    /// The notes this operation spent (for `spent_nullifiers` linkage).
    /// Empty for output-only kinds (Shield / ShieldFromAssetLock).
    pub spent_notes: &'a [ShieldedNote],
}

/// Build a `Pending` [`ShieldedActivityEntry`] from the live operation's full knowledge. Returns
/// `None` when the bundle exposes no wallet-visible output cmx (a degenerate all-dummy bundle), so
/// the caller skips recording rather than persisting a degenerate id.
pub fn build_pending_entry(
    keys: &AccountViewingKeys,
    params: LiveEntryParams<'_>,
) -> Option<ShieldedActivityEntry> {
    let note_cmxs = visible_output_cmxs(params.actions, keys);
    if note_cmxs.is_empty() {
        return None;
    }
    let id = compute_activity_id(&note_cmxs);
    let spent_nullifiers: Vec<[u8; 32]> = params.spent_notes.iter().map(|n| n.nullifier).collect();
    Some(ShieldedActivityEntry {
        id,
        kind: params.kind,
        direction: params.direction,
        amount: params.amount,
        fee: params.fee,
        counterparty: params.counterparty,
        memo: params.memo,
        block_height: None,
        status: ShieldedActivityStatus::Pending,
        created_at_ms: ShieldedActivityEntry::now_ms(),
        min_note_position: None,
        note_cmxs,
        spent_nullifiers,
    })
}

/// Return a copy of `entry` with its status set to `status` and (when confirming) `block_height`
/// filled if known. Re-emitting this through the changeset upserts the existing row by `entry.id`.
pub fn with_status(
    entry: &ShieldedActivityEntry,
    status: ShieldedActivityStatus,
    block_height: Option<u64>,
) -> ShieldedActivityEntry {
    let mut next = entry.clone();
    next.status = status;
    if block_height.is_some() {
        next.block_height = block_height;
    }
    next
}

/// Convert a fixed 36-byte memo into `Some(memo)` when it carries content, or `None` when it's the
/// all-zero "no memo" sentinel. Thin fixed-array adapter over the scan deriver's slice-keyed helper
/// so the sentinel logic exists exactly once and the live and scan paths can never drift.
pub fn non_zero_memo(memo: &[u8; 36]) -> Option<Vec<u8>> {
    super::activity::non_zero_memo(&memo[..])
}

/// Ship one entry to the host persister through a fresh [`ShieldedChangeSet`]. Convenience for the
/// operation paths, which already hold a `(persister, wallet_id, SubwalletId)` and a queue helper
/// (`queue_shielded_changeset`) — they call that with the changeset this returns.
pub fn changeset_for_entry(id: SubwalletId, entry: ShieldedActivityEntry) -> ShieldedChangeSet {
    let mut cs = ShieldedChangeSet::default();
    cs.record_activity_entry(id, entry);
    cs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_status_flips_and_fills_height_only() {
        let base = ShieldedActivityEntry {
            id: [9u8; 32],
            kind: ShieldedActivityKind::Sent,
            direction: ShieldedDirection::Out,
            amount: 500,
            fee: Some(10),
            counterparty: Some(vec![1u8; 43]),
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 123,
            min_note_position: None,
            note_cmxs: vec![[7u8; 32]],
            spent_nullifiers: vec![[3u8; 32]],
        };

        let confirmed = with_status(&base, ShieldedActivityStatus::Confirmed, Some(4242));
        assert_eq!(confirmed.status, ShieldedActivityStatus::Confirmed);
        assert_eq!(confirmed.block_height, Some(4242));
        assert_eq!(confirmed.id, base.id);
        assert_eq!(confirmed.amount, base.amount);
        assert_eq!(confirmed.fee, base.fee);
        assert_eq!(confirmed.counterparty, base.counterparty);
        assert_eq!(confirmed.note_cmxs, base.note_cmxs);
        assert_eq!(confirmed.spent_nullifiers, base.spent_nullifiers);

        let failed = with_status(&base, ShieldedActivityStatus::Failed, None);
        assert_eq!(failed.status, ShieldedActivityStatus::Failed);
        assert_eq!(failed.block_height, None);
    }

    #[test]
    fn changeset_for_entry_carries_one_entry() {
        let id = SubwalletId::new([0xAA; 32], 0);
        let entry = ShieldedActivityEntry {
            id: [1u8; 32],
            kind: ShieldedActivityKind::Shield,
            direction: ShieldedDirection::In,
            amount: 1,
            fee: None,
            counterparty: None,
            memo: None,
            block_height: None,
            status: ShieldedActivityStatus::Pending,
            created_at_ms: 0,
            min_note_position: None,
            note_cmxs: vec![[1u8; 32]],
            spent_nullifiers: vec![],
        };
        let cs = changeset_for_entry(id, entry);
        assert_eq!(cs.activity_entries.get(&id).map(|v| v.len()), Some(1));
        assert!(!cs.is_empty());
    }
}
