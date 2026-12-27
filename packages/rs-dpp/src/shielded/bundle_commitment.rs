//! The Orchard bundle commitment computed from the serialized fields of a bundle.

use blake2b_simd::{Params, State};

use crate::shielded::SerializedAction;
use crate::ProtocolError;

/// Orchard flags of a bundle that only adds notes: outputs enabled, spends disabled.
pub const ORCHARD_FLAGS_OUTPUTS_ONLY: u8 = 0x02;

/// Orchard flags of a bundle whose spends are real: spends and outputs enabled.
pub const ORCHARD_FLAGS_SPENDS_AND_OUTPUTS: u8 = 0x03;

const ORCHARD_HASH_PERSONALIZATION: &[u8; 16] = b"ZTxIdOrchardHash";
const ACTIONS_COMPACT_HASH_PERSONALIZATION: &[u8; 16] = b"ZTxIdOrcActCHash";
const ACTIONS_MEMOS_HASH_PERSONALIZATION: &[u8; 16] = b"ZTxIdOrcActMHash";
const ACTIONS_NONCOMPACT_HASH_PERSONALIZATION: &[u8; 16] = b"ZTxIdOrcActNHash";

/// Layout of `SerializedAction::encrypted_note`: the ephemeral key, then the note ciphertext
/// (the compact note, the 36-byte Dash memo and the AEAD tag), then the outgoing ciphertext.
const EPK_SIZE: usize = 32;
const COMPACT_NOTE_SIZE: usize = 52;
const MEMO_CIPHERTEXT_SIZE: usize = 36;
const AEAD_TAG_SIZE: usize = 16;
const OUT_CIPHERTEXT_SIZE: usize = 80;
const ENC_CIPHERTEXT_SIZE: usize = COMPACT_NOTE_SIZE + MEMO_CIPHERTEXT_SIZE + AEAD_TAG_SIZE;
const ENCRYPTED_NOTE_SIZE: usize = EPK_SIZE + ENC_CIPHERTEXT_SIZE + OUT_CIPHERTEXT_SIZE;

fn hasher(personalization: &[u8; 16]) -> State {
    Params::new()
        .hash_length(32)
        .personal(personalization)
        .to_state()
}

/// The commitment of an Orchard bundle to its effecting data, `bundle.commitment()` of the
/// Orchard crate (the ZIP-244 transaction id digest of the bundle, with Dash's 36-byte memo),
/// computed from serialized fields:
///
/// `BLAKE2b-256("ZTxIdOrchardHash", compact || memos || noncompact || flags || i64le(value_balance) || anchor)`
///
/// where, over the actions in order, `compact` hashes each nullifier, `cmx`, ephemeral key and
/// compact note, `memos` each memo ciphertext, and `noncompact` each `cv_net`, `rk`, AEAD tag and
/// outgoing ciphertext.
///
/// It reads neither the proof nor any signature, so it is the same for a bundle with its
/// signatures and for the content of its split form, where they are absent. The bytes are hashed
/// as they are: a field that is not a valid encoding gives a commitment no valid bundle has.
/// Only the length of each encrypted note is checked, because it decides where the hashed
/// pieces of the note start.
pub fn orchard_bundle_commitment(
    actions: &[SerializedAction],
    flags: u8,
    value_balance: i64,
    anchor: &[u8; 32],
) -> Result<[u8; 32], ProtocolError> {
    let mut compact = hasher(ACTIONS_COMPACT_HASH_PERSONALIZATION);
    let mut memos = hasher(ACTIONS_MEMOS_HASH_PERSONALIZATION);
    let mut noncompact = hasher(ACTIONS_NONCOMPACT_HASH_PERSONALIZATION);
    for action in actions {
        let note = action.encrypted_note.as_slice();
        if note.len() != ENCRYPTED_NOTE_SIZE {
            return Err(ProtocolError::EncodingError(format!(
                "encrypted note has {} bytes, expected {}",
                note.len(),
                ENCRYPTED_NOTE_SIZE
            )));
        }
        let (epk, rest) = note.split_at(EPK_SIZE);
        let (enc_ciphertext, out_ciphertext) = rest.split_at(ENC_CIPHERTEXT_SIZE);
        let (compact_note, rest) = enc_ciphertext.split_at(COMPACT_NOTE_SIZE);
        let (memo, aead_tag) = rest.split_at(MEMO_CIPHERTEXT_SIZE);

        compact.update(&action.nullifier);
        compact.update(&action.cmx);
        compact.update(epk);
        compact.update(compact_note);

        memos.update(memo);

        noncompact.update(&action.cv_net);
        noncompact.update(&action.rk);
        noncompact.update(aead_tag);
        noncompact.update(out_ciphertext);
    }
    let mut bundle = hasher(ORCHARD_HASH_PERSONALIZATION);
    bundle.update(compact.finalize().as_bytes());
    bundle.update(memos.finalize().as_bytes());
    bundle.update(noncompact.finalize().as_bytes());
    bundle.update(&[flags]);
    bundle.update(&value_balance.to_le_bytes());
    bundle.update(anchor);
    let mut commitment = [0u8; 32];
    commitment.copy_from_slice(bundle.finalize().as_bytes());
    Ok(commitment)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(seed: u8) -> SerializedAction {
        SerializedAction {
            nullifier: [seed; 32],
            rk: [seed.wrapping_add(1); 32],
            cmx: [seed.wrapping_add(2); 32],
            encrypted_note: (0..ENCRYPTED_NOTE_SIZE)
                .map(|i| seed.wrapping_add(i as u8))
                .collect(),
            cv_net: [seed.wrapping_add(3); 32],
            spend_auth_sig: [seed.wrapping_add(4); 64],
        }
    }

    #[test]
    fn should_match_the_pinned_golden_value() {
        let commitment = orchard_bundle_commitment(
            &[action(1), action(2)],
            ORCHARD_FLAGS_OUTPUTS_ONLY,
            -1_000,
            &[9; 32],
        )
        .unwrap();
        assert_eq!(
            hex::encode(commitment),
            "65f1b176fb673862148d280af34b50c02dcbcd2f233be11ade66ac77d0a2c925"
        );
    }

    #[test]
    fn should_not_read_the_spend_authorization_signatures() {
        let actions = [action(1), action(2)];
        let mut unsigned = actions.clone();
        for action in &mut unsigned {
            action.spend_auth_sig = [0; 64];
        }
        assert_eq!(
            orchard_bundle_commitment(&actions, ORCHARD_FLAGS_OUTPUTS_ONLY, 5, &[9; 32]).unwrap(),
            orchard_bundle_commitment(&unsigned, ORCHARD_FLAGS_OUTPUTS_ONLY, 5, &[9; 32]).unwrap()
        );
    }

    #[test]
    fn should_change_with_every_committed_byte() {
        let actions = vec![action(1), action(2)];
        let original =
            orchard_bundle_commitment(&actions, ORCHARD_FLAGS_OUTPUTS_ONLY, 5, &[9; 32]).unwrap();
        let mut changed_commitments = Vec::new();
        for index in 0..actions.len() {
            let fields: [fn(&mut SerializedAction, usize); 5] = [
                |a, i| a.nullifier[i % 32] ^= 1,
                |a, i| a.rk[i % 32] ^= 1,
                |a, i| a.cmx[i % 32] ^= 1,
                |a, i| a.cv_net[i % 32] ^= 1,
                |a, i| a.encrypted_note[i] ^= 1,
            ];
            for (field, change) in fields.iter().enumerate() {
                let positions = if field == 4 { ENCRYPTED_NOTE_SIZE } else { 32 };
                for position in 0..positions {
                    let mut changed = actions.clone();
                    change(&mut changed[index], position);
                    changed_commitments.push(
                        orchard_bundle_commitment(
                            &changed,
                            ORCHARD_FLAGS_OUTPUTS_ONLY,
                            5,
                            &[9; 32],
                        )
                        .unwrap(),
                    );
                }
            }
        }
        for position in 0..32 {
            let mut anchor = [9; 32];
            anchor[position] ^= 1;
            changed_commitments.push(
                orchard_bundle_commitment(&actions, ORCHARD_FLAGS_OUTPUTS_ONLY, 5, &anchor)
                    .unwrap(),
            );
        }
        for value_balance in [4, 6, -5, i64::MAX, i64::MIN] {
            changed_commitments.push(
                orchard_bundle_commitment(
                    &actions,
                    ORCHARD_FLAGS_OUTPUTS_ONLY,
                    value_balance,
                    &[9; 32],
                )
                .unwrap(),
            );
        }
        changed_commitments.push(
            orchard_bundle_commitment(&actions, ORCHARD_FLAGS_SPENDS_AND_OUTPUTS, 5, &[9; 32])
                .unwrap(),
        );
        changed_commitments.push(
            orchard_bundle_commitment(
                &[actions[1].clone(), actions[0].clone()],
                ORCHARD_FLAGS_OUTPUTS_ONLY,
                5,
                &[9; 32],
            )
            .unwrap(),
        );
        changed_commitments.push(
            orchard_bundle_commitment(&actions[..1], ORCHARD_FLAGS_OUTPUTS_ONLY, 5, &[9; 32])
                .unwrap(),
        );
        for changed in &changed_commitments {
            assert_ne!(*changed, original);
        }
        let mut unique = changed_commitments.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), changed_commitments.len());
    }

    #[test]
    fn should_refuse_an_encrypted_note_of_another_length() {
        for len in [0, ENCRYPTED_NOTE_SIZE - 1, ENCRYPTED_NOTE_SIZE + 1] {
            let mut short = action(1);
            short.encrypted_note.resize(len, 0);
            assert!(
                orchard_bundle_commitment(&[short], ORCHARD_FLAGS_OUTPUTS_ONLY, 0, &[0; 32])
                    .is_err()
            );
        }
    }
}
