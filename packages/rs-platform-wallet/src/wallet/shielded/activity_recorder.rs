//! Live activity recording and scan-time activity reconciliation.
//!
//! Live operation paths build a [`ShieldedActivityEntry`] keyed by
//! `sha256(sorted visible output cmxs)` recovered via the wallet's own IVK/OVK,
//! guaranteeing `live id == scan id`. Scan reconciliation
//! ([`derive_activity_into_changeset`]) backfills history, confirms pending live
//! rows, and retires reconciled redrive guards without clobbering live entries.

use std::collections::{BTreeMap, HashSet};

use dash_sdk::platform::shielded::{try_decrypt_note, try_recover_outgoing_note};
use dash_sdk::query_types::ShieldedEncryptedNote;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use grovedb_commitment_tree::{ExtractedNoteCommitment, PaymentAddress};
use tokio::sync::RwLock;

use super::activity::{
    compute_activity_id, derive_activity_from_scan_data, non_zero_memo as slice_non_zero_memo,
    ScanDeriveInput, ShieldedActivityEntry, ShieldedActivityKind, ShieldedActivityStatus,
    ShieldedDirection,
};
use super::file_store::FileBackedShieldedStore;
use super::keys::AccountViewingKeys;
use super::store::{PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId};
use crate::changeset::ShieldedChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::platform_wallet::WalletId;

/// Why a durable identity debit could not be matched to proposed viewing keys.
#[derive(Debug)]
pub(super) enum IdentityRecoveryError {
    Malformed(String),
    /// Wrong keys and damaged ciphertext/commitment metadata are indistinguishable.
    OutputsUnrecoverable,
}

/// Recover the exact visible output commitments identifying a durable identity debit.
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

/// Reconstruct wallet-visible output cmxs (own IVK decryptions + OVK recoveries)
/// from a bundle's serialized actions so the live id matches the scan deriver.
pub fn visible_output_cmxs(
    actions: &[SerializedAction],
    keys: &AccountViewingKeys,
) -> Vec<[u8; 32]> {
    visible_outputs(actions, keys)
        .into_iter()
        .map(|output| output.cmx)
        .collect()
}

/// One wallet-visible output of a built bundle ([`visible_outputs`]).
pub(super) struct VisibleOutput {
    pub(super) cmx: [u8; 32],
    /// Recipient address for OVK-recovered authored sends; `None` for own IVK outputs.
    pub(super) sent_to: Option<PaymentAddress>,
}

/// Wallet-visible outputs of `actions` with recipient addresses for authored sends.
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
            });
            continue;
        }
        if let Some((note, recipient, _memo)) =
            try_recover_outgoing_note(&keys.outgoing_viewing_key, &wire)
        {
            outputs.push(VisibleOutput {
                cmx: ExtractedNoteCommitment::from(note.commitment()).to_bytes(),
                sent_to: Some(recipient),
            });
        }
    }
    outputs
}

/// Parameters for building a live `Pending` [`ShieldedActivityEntry`].
pub struct LiveEntryParams<'a> {
    pub kind: ShieldedActivityKind,
    pub direction: ShieldedDirection,
    pub amount: u64,
    pub fee: Option<u64>,
    pub counterparty: Option<Vec<u8>>,
    pub memo: Option<Vec<u8>>,
    pub actions: &'a [SerializedAction],
    pub spent_notes: &'a [ShieldedNote],
}

/// Build a `Pending` [`ShieldedActivityEntry`] from live operation data, or
/// `None` if the bundle has no wallet-visible output cmxs.
pub fn build_pending_entry(
    keys: &AccountViewingKeys,
    params: LiveEntryParams<'_>,
) -> Option<ShieldedActivityEntry> {
    let note_cmxs = visible_output_cmxs(params.actions, keys);
    if note_cmxs.is_empty() {
        return None;
    }
    Some(ShieldedActivityEntry {
        id: compute_activity_id(&note_cmxs),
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
        spent_nullifiers: params.spent_notes.iter().map(|n| n.nullifier).collect(),
    })
}

/// Return a copy of `entry` with `status` updated and `block_height` filled if `Some`.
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

/// Convert a 36-byte memo into `Some(memo)` when non-zero, else `None`.
pub fn non_zero_memo(memo: &[u8; 36]) -> Option<Vec<u8>> {
    slice_non_zero_memo(&memo[..])
}

/// Wrap a single activity entry in a [`ShieldedChangeSet`] for persister delivery.
pub fn changeset_for_entry(id: SubwalletId, entry: ShieldedActivityEntry) -> ShieldedChangeSet {
    let mut cs = ShieldedChangeSet::default();
    cs.record_activity_entry(id, entry);
    cs
}

fn activity_cmx_map(
    store: &FileBackedShieldedStore,
    id: SubwalletId,
) -> Result<BTreeMap<[u8; 32], [u8; 32]>, PlatformWalletError> {
    Ok(store
        .get_activity(id, 0, usize::MAX)?
        .into_iter()
        .flat_map(|entry| entry.note_cmxs.into_iter().map(move |c| (c, entry.id)))
        .collect())
}

fn clear_note_spend_redrives(
    store: &mut FileBackedShieldedStore,
    wallet_id: WalletId,
    entry_id: &[u8; 32],
) -> Result<(), PlatformWalletError> {
    let owners: Vec<SubwalletId> = store
        .pending_redrives_for_wallet(wallet_id)?
        .into_iter()
        .filter_map(|(owner, redrive)| {
            (!redrive.nullifiers.is_empty() && redrive.activity_id == *entry_id).then_some(owner)
        })
        .collect();
    for owner in owners {
        store.clear_redrive(owner, entry_id)?;
    }
    Ok(())
}

/// Derive restore-path activity entries, confirm pending live rows on chain
/// sightings, and retire reconciled redrive guards into `changeset`.
///
/// Runs classification lock-free between a read snapshot and a write commit,
/// re-checking cmx overlap under the write guard so concurrent live rows are
/// never clobbered.
pub(super) async fn derive_activity_into_changeset(
    store: &RwLock<FileBackedShieldedStore>,
    subwallets: &[(SubwalletId, AccountViewingKeys)],
    changeset: &mut ShieldedChangeSet,
) -> Result<(), PlatformWalletError> {
    for (id, views) in subwallets {
        // Reconcile durable user-abandoned identity debits to `Unknown` unless confirmed.
        {
            let mut guard = store.write().await;
            for record in guard.pending_redrives(*id)? {
                if !record.identity_user_abandoned {
                    continue;
                }
                if let Some(mut entry) = guard.get_activity_by_entry_id(*id, &record.activity_id)? {
                    if entry.status != ShieldedActivityStatus::Confirmed {
                        entry.status = ShieldedActivityStatus::Unknown;
                        guard.save_activity(*id, &entry)?;
                        changeset.record_activity_entry(*id, entry);
                    }
                }
            }
        }

        let (input, existing_cmxs, redrives) = {
            let guard = store.read().await;
            let notes = guard.get_all_notes(*id)?;
            let outgoing = guard.get_outgoing_notes(*id)?;
            if notes.is_empty() && outgoing.is_empty() {
                continue;
            }
            let own_addresses: Vec<Vec<u8>> = outgoing
                .iter()
                .filter(|o| views.is_own_recipient(&o.recipient))
                .map(|o| o.recipient.clone())
                .collect();
            let existing_cmxs = activity_cmx_map(&guard, *id)?;
            let redrives = guard.pending_redrives(*id)?;
            (
                ScanDeriveInput {
                    notes,
                    outgoing,
                    own_addresses,
                },
                existing_cmxs,
                redrives,
            )
        };

        let derived = derive_activity_from_scan_data(&input, &existing_cmxs);
        let observed_cmxs: HashSet<[u8; 32]> = input
            .notes
            .iter()
            .map(|note| note.cmx)
            .chain(input.outgoing.iter().map(|note| note.cmx))
            .collect();
        let confirmed_identity_debits: Vec<[u8; 32]> = redrives
            .iter()
            .filter_map(|redrive| {
                let cmxs = identity_redrive_output_cmxs(redrive, views).ok()?;
                cmxs.iter()
                    .all(|cmx| observed_cmxs.contains(cmx))
                    .then_some(redrive.activity_id)
            })
            .collect();
        if derived.new_entries.is_empty()
            && derived.confirmations.is_empty()
            && confirmed_identity_debits.is_empty()
        {
            continue;
        }

        let mut guard = store.write().await;
        // Clear reconciled identity-debit guards before activity upserts.
        for activity_id in confirmed_identity_debits {
            guard.clear_redrive(*id, &activity_id)?;
        }
        let current_cmxs = activity_cmx_map(&guard, *id)?;
        for entry in derived.new_entries {
            if entry.note_cmxs.iter().any(|c| current_cmxs.contains_key(c)) {
                continue;
            }
            clear_note_spend_redrives(&mut guard, id.wallet_id, &entry.id)?;
            guard.save_activity(*id, &entry)?;
            changeset.record_activity_entry(*id, entry);
        }
        // Upgrade live Pending or height-less rows on chain sightings; scan-derived
        // rows (`created_at_ms == 0`) remain permanently height-less.
        for (entry_id, height) in derived.confirmations {
            let Some(stored) = guard.get_activity_by_entry_id(*id, &entry_id)? else {
                continue;
            };
            let is_scan_derived = stored.created_at_ms == 0;
            let needs_upgrade = stored.status == ShieldedActivityStatus::Pending
                || (stored.block_height.is_none() && !is_scan_derived);
            if !needs_upgrade {
                continue;
            }
            let upgraded = with_status(&stored, ShieldedActivityStatus::Confirmed, Some(height));
            clear_note_spend_redrives(&mut guard, id.wallet_id, &entry_id)?;
            guard.save_activity(*id, &upgraded)?;
            changeset.record_activity_entry(*id, upgraded);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::shielded::test_kit::activity;

    #[test]
    fn with_status_flips_and_fills_height_only() {
        let mut base = activity(
            [9u8; 32],
            ShieldedDirection::Out,
            ShieldedActivityKind::Sent,
            500,
            ShieldedActivityStatus::Pending,
        );
        base.fee = Some(10);
        base.counterparty = Some(vec![1u8; 43]);
        base.created_at_ms = 123;
        base.note_cmxs = vec![[7u8; 32]];
        base.spent_nullifiers = vec![[3u8; 32]];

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
        let mut entry = activity(
            [1u8; 32],
            ShieldedDirection::In,
            ShieldedActivityKind::Shield,
            1,
            ShieldedActivityStatus::Pending,
        );
        entry.note_cmxs = vec![[1u8; 32]];
        let cs = changeset_for_entry(id, entry);
        assert_eq!(cs.activity_entries.get(&id).map(Vec::len), Some(1));
        assert!(!cs.is_empty());
    }
}
