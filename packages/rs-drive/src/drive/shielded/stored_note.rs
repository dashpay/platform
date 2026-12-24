//! The layout of a note in the notes tree of a shielded pool.
//!
//! `insert_note` hands GroveDB the fields of a note, and GroveDB stores them as one item:
//! `cmx (32) || nullifier (32) || cv_net (32) || encrypted_note`.

use crate::state_transition_action::shielded::ShieldedActionNote;

impl ShieldedActionNote {
    /// The note whose item in a notes tree is `stored`, or `None` for an item with no byte left
    /// for the encrypted note.
    pub(super) fn from_stored(stored: &[u8]) -> Option<Self> {
        let (cmx, rest) = stored.split_first_chunk()?;
        let (nullifier, rest) = rest.split_first_chunk()?;
        let (cv_net, encrypted_note) = rest.split_first_chunk()?;
        (!encrypted_note.is_empty()).then(|| Self {
            nullifier: *nullifier,
            cmx: *cmx,
            cv_net: *cv_net,
            encrypted_note: encrypted_note.to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_split_a_stored_note_into_its_fields() {
        let stored = [&[1; 32][..], &[2; 32], &[3; 32], &[4]].concat();
        assert_eq!(
            ShieldedActionNote::from_stored(&stored),
            Some(ShieldedActionNote {
                cmx: [1; 32],
                nullifier: [2; 32],
                cv_net: [3; 32],
                encrypted_note: vec![4],
            })
        );
    }

    #[test]
    fn should_find_no_note_in_an_item_without_an_encrypted_note() {
        for length in [0, 31, 32, 64, 95, 96] {
            assert_eq!(
                ShieldedActionNote::from_stored(&vec![1; length]),
                None,
                "{length} bytes"
            );
        }
    }
}
