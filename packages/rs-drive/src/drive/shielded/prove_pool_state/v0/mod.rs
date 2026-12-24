use crate::drive::shielded::paths::shielded_pool_state_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_shielded_pool_state_v0(
        &self,
        pool_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.grove_get_proved_path_query(
            &shielded_pool_state_path_query(pool_path),
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::test_pools::{apply, drive_with_pools, root_hash, Pool, TOKEN_ID};

    #[test]
    fn should_prove_the_total_balance_of_the_pool() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for operations in [
            Drive::update_total_balance_op(1_000, platform_version),
            Drive::update_token_pool_total_balance_op(TOKEN_ID, 2_000, platform_version),
        ] {
            apply(&drive, operations.expect("expected the balance operation"));
        }

        for (pool, expected) in [(Pool::Credit, 1_000), (Pool::Token, 2_000)] {
            let proof = drive
                .prove_shielded_pool_state(pool.path(), platform_version)
                .expect("expected a proof");
            let verified = match pool {
                Pool::Credit => Drive::verify_shielded_pool_state(&proof, false, platform_version),
                Pool::Token => Drive::verify_token_shielded_pool_state(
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
