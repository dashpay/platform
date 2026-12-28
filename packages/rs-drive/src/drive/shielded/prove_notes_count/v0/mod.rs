use crate::drive::shielded::paths::shielded_pool_notes_count_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_shielded_pool_notes_count_v0(
        &self,
        pool_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.grove_get_proved_path_query(
            &shielded_pool_notes_count_path_query(pool_path),
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::test_pools::{drive_with_pools, note, root_hash, Pool, TOKEN_ID};

    #[test]
    fn should_prove_the_number_of_notes_of_the_pool() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for (pool, tags) in [(Pool::Credit, 0..2), (Pool::Token, 10..13)] {
            for tag in tags {
                pool.append_note(&drive, &note(tag));
            }
        }

        for (pool, expected) in [(Pool::Credit, 2), (Pool::Token, 3)] {
            let proof = drive
                .prove_shielded_pool_notes_count(pool.path(), platform_version)
                .expect("expected a proof");
            let verified = match pool {
                Pool::Credit => Drive::verify_shielded_notes_count(&proof, false, platform_version),
                Pool::Token => Drive::verify_token_shielded_pool_notes_count(
                    &proof,
                    TOKEN_ID,
                    false,
                    platform_version,
                ),
            }
            .expect("expected the proof to verify");
            assert_eq!(verified, (root_hash(&drive), Some(expected)), "{pool:?}");
        }
    }
}
