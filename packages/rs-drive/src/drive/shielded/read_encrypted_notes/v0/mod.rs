use crate::drive::shielded::paths::SHIELDED_NOTES_KEY;
use crate::drive::Drive;
use crate::error::Error;
use crate::state_transition_action::shielded::ShieldedActionNote;
use dpp::version::PlatformVersion;
use grovedb::{RangePage, TransactionArg};

impl Drive {
    #[inline(always)]
    pub(super) fn read_shielded_pool_encrypted_notes_v0(
        &self,
        pool_path: &[Vec<u8>],
        start_index: u64,
        limit: u16,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<ShieldedActionNote>, Error> {
        // One range read: each compacted chunk the page overlaps is read and deserialized once,
        // where reading position by position would deserialize the whole chunk blob again for
        // every note in it.
        let page = self
            .grove
            .commitment_tree_get_range(
                pool_path,
                &[SHIELDED_NOTES_KEY],
                start_index,
                limit,
                transaction,
                &platform_version.drive.grove_version,
            )
            .value
            .map_err(Error::from)?;
        Ok(notes_of_page(page))
    }
}

/// The notes of `page`, which is contiguous from its first position and already stops at the end
/// of the tree, up to the first item that is too short to be a note.
fn notes_of_page(page: RangePage) -> Vec<ShieldedActionNote> {
    page.entries
        .into_iter()
        .map_while(|(_, stored)| ShieldedActionNote::from_stored(&stored))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::test_pools::{drive_with_pools, note, Pool};

    #[test]
    fn should_read_the_notes_of_the_pool_as_they_were_appended() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for (first_tag, pool) in [1, 101].into_iter().zip(Pool::BOTH) {
            let read = |start_index, limit| {
                drive
                    .read_shielded_pool_encrypted_notes(
                        &pool.path(),
                        start_index,
                        limit,
                        None,
                        platform_version,
                    )
                    .expect("expected to read the notes")
            };
            assert_eq!(read(0, 10), vec![]);

            let notes: Vec<_> = (first_tag..first_tag + 4).map(note).collect();
            for note in &notes {
                pool.append_note(&drive, note);
            }
            assert_eq!(read(0, 10), notes);
            assert_eq!(read(1, 2), notes[1..3]);
            assert_eq!(read(3, 10), notes[3..]);
            assert_eq!(read(4, 10), vec![]);
        }
    }

    /// GroveDB stores no such item: it refuses a note whose ciphertext has another size.
    #[test]
    fn should_end_a_page_before_an_item_too_short_to_be_a_note() {
        let page = |lengths: &[usize]| RangePage {
            entries: (0..)
                .zip(lengths.iter().map(|length| vec![1; *length]))
                .collect(),
            total_count: lengths.len() as u64,
        };
        for (lengths, expected) in [
            (&[312, 97, 96, 312][..], 2),
            (&[0, 312], 0),
            (&[312, 312], 2),
        ] {
            assert_eq!(notes_of_page(page(lengths)).len(), expected, "{lengths:?}");
        }
    }
}
