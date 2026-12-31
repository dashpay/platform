use crate::drive::shielded::paths::shielded_pool_encrypted_notes_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use std::ops::RangeInclusive;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_shielded_pool_encrypted_notes_v0(
        &self,
        pool_path: Vec<Vec<u8>>,
        positions: RangeInclusive<u64>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        // The query descends into a `CommitmentTree`, which only V1 proofs support
        self.grove_get_proved_path_query_v1(
            &shielded_pool_encrypted_notes_path_query(pool_path, positions),
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::test_pools::{drive_with_pools, note, root_hash, Pool, TOKEN_ID};
    use crate::state_transition_action::shielded::ShieldedActionNote;

    #[test]
    fn should_prove_the_notes_at_the_positions_and_the_number_of_notes() {
        const COUNT: u32 = 3;
        const MAX_NOTES: u32 = 2048;

        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for (pool, tags) in [(Pool::Credit, 1..5), (Pool::Token, 11..13)] {
            for tag in tags {
                pool.append_note(&drive, &note(tag));
            }
        }

        for (pool, proved_tags, total) in [(Pool::Credit, 1..4, 4), (Pool::Token, 11..13, 2)] {
            let proof = drive
                .prove_shielded_pool_encrypted_notes(
                    pool.path(),
                    0..=u64::from(COUNT) - 1,
                    platform_version,
                )
                .expect("expected a proof");
            let (proved_root_hash, notes, total_count) = match pool {
                Pool::Credit => Drive::verify_shielded_encrypted_notes(
                    &proof,
                    0,
                    COUNT,
                    MAX_NOTES,
                    false,
                    platform_version,
                ),
                Pool::Token => Drive::verify_token_shielded_pool_encrypted_notes(
                    &proof,
                    TOKEN_ID,
                    0,
                    COUNT,
                    MAX_NOTES,
                    false,
                    platform_version,
                ),
            }
            .expect("expected the proof to verify");
            assert_eq!(proved_root_hash, root_hash(&drive), "{pool:?}");
            assert_eq!(total_count, total, "{pool:?}");
            assert_eq!(
                notes
                    .into_iter()
                    .map(|note| ShieldedActionNote {
                        nullifier: note.nullifier,
                        cmx: note.cmx,
                        cv_net: note.cv_net,
                        encrypted_note: note.encrypted_note.to_vec(),
                    })
                    .collect::<Vec<_>>(),
                proved_tags.map(note).collect::<Vec<_>>(),
                "{pool:?}"
            );
        }
    }
}
