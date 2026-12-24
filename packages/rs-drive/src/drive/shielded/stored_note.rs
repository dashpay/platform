//! The layout of a note in the notes tree of a shielded pool.
//!
//! `insert_note` hands GroveDB the fields of a note, and GroveDB stores them as one item:
//! `cmx (32) || nullifier (32) || cv_net (32) || encrypted_note`.

#[cfg(feature = "server")]
use crate::state_transition_action::shielded::ShieldedActionNote;

/// The fields of a note, borrowed from its item in a notes tree.
pub(crate) struct StoredNote<'a> {
    pub(crate) cmx: &'a [u8; 32],
    pub(crate) nullifier: &'a [u8; 32],
    pub(crate) cv_net: &'a [u8; 32],
    pub(crate) encrypted_note: &'a [u8],
}

impl<'a> StoredNote<'a> {
    /// Splits `stored` into its fields, or gives `None` when it ends before the encrypted note
    /// starts. The encrypted note is what is left, whatever its size: the node's unproved read and
    /// the client's verifier each decide which sizes they take.
    pub(crate) fn split(stored: &'a [u8]) -> Option<Self> {
        let (cmx, rest) = stored.split_first_chunk()?;
        let (nullifier, rest) = rest.split_first_chunk()?;
        let (cv_net, encrypted_note) = rest.split_first_chunk()?;
        Some(Self {
            cmx,
            nullifier,
            cv_net,
            encrypted_note,
        })
    }
}

#[cfg(feature = "server")]
impl ShieldedActionNote {
    /// The note whose item in a notes tree is `stored`, or `None` for an item with no byte left
    /// for the encrypted note.
    pub(super) fn from_stored(stored: &[u8]) -> Option<Self> {
        let note = StoredNote::split(stored)?;
        (!note.encrypted_note.is_empty()).then(|| Self {
            nullifier: *note.nullifier,
            cmx: *note.cmx,
            cv_net: *note.cv_net,
            encrypted_note: note.encrypted_note.to_vec(),
        })
    }
}

#[cfg(all(test, feature = "server"))]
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
