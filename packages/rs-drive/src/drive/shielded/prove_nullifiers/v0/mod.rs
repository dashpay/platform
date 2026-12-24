use crate::drive::shielded::paths::shielded_pool_nullifiers_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_shielded_pool_nullifiers_v0(
        &self,
        nullifiers_path: Vec<Vec<u8>>,
        nullifiers: &[[u8; 32]],
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.grove_get_proved_path_query(
            &shielded_pool_nullifiers_path_query(nullifiers_path, nullifiers)?,
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::paths::SHIELDED_NULLIFIERS_KEY;
    use crate::drive::shielded::test_pools::{apply, drive_with_pools, root_hash, Pool, TOKEN_ID};

    #[test]
    fn should_prove_which_nullifiers_are_spent_in_the_pool() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for operations in [
            drive.insert_nullifiers(&[[1; 32]], platform_version),
            Drive::insert_token_pool_nullifiers(TOKEN_ID, &[[2; 32]], platform_version),
        ] {
            apply(
                &drive,
                operations.expect("expected the nullifier operations"),
            );
        }

        let asked = [[2; 32], [1; 32], [3; 32]];
        let named = asked.map(|nullifier| nullifier.to_vec());
        for (pool, spent) in [(Pool::Credit, 1), (Pool::Token, 2)] {
            let proof = drive
                .prove_shielded_pool_nullifiers(
                    pool.tree_path(SHIELDED_NULLIFIERS_KEY),
                    &asked,
                    platform_version,
                )
                .expect("expected a proof");
            let verified = match pool {
                Pool::Credit => {
                    Drive::verify_shielded_nullifiers(&proof, &named, false, platform_version)
                }
                Pool::Token => Drive::verify_token_shielded_pool_nullifiers(
                    &proof,
                    TOKEN_ID,
                    &named,
                    false,
                    platform_version,
                ),
            }
            .expect("expected the proof to verify");
            let expected = [1, 2, 3]
                .map(|byte| (vec![byte; 32], byte == spent))
                .to_vec();
            assert_eq!(verified, (root_hash(&drive), expected), "{pool:?}");
        }
    }
}
