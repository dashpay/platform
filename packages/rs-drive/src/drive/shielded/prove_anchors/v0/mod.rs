use crate::drive::shielded::paths::shielded_pool_anchors_path_query;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;

impl Drive {
    #[inline(always)]
    pub(super) fn prove_shielded_pool_anchors_v0(
        &self,
        anchors_path: Vec<Vec<u8>>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        self.grove_get_proved_path_query(
            &shielded_pool_anchors_path_query(anchors_path),
            None,
            &mut vec![],
            &platform_version.drive,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::shielded::paths::SHIELDED_ANCHORS_IN_POOL_KEY;
    use crate::drive::shielded::test_pools::{drive_with_pools, note, root_hash, Pool, TOKEN_ID};

    #[test]
    fn should_prove_every_anchor_of_the_pool() {
        let platform_version = PlatformVersion::latest();
        let drive = drive_with_pools();
        for (pool, tags) in [(Pool::Credit, 1..4), (Pool::Token, 11..13)] {
            for tag in tags {
                pool.append_note(&drive, &note(tag));
                pool.record_anchor(&drive, tag.into());
            }
        }

        for (pool, anchors) in [(Pool::Credit, 3), (Pool::Token, 2)] {
            let anchors_path = pool.tree_path(SHIELDED_ANCHORS_IN_POOL_KEY);
            let proof = drive
                .prove_shielded_pool_anchors(anchors_path.clone(), platform_version)
                .expect("expected a proof");
            let (proved_root_hash, proved) = match pool {
                Pool::Credit => Drive::verify_shielded_anchors(&proof, false, platform_version),
                Pool::Token => Drive::verify_token_shielded_pool_anchors(
                    &proof,
                    TOKEN_ID,
                    false,
                    platform_version,
                ),
            }
            .expect("expected the proof to verify");
            assert_eq!(proved_root_hash, root_hash(&drive), "{pool:?}");
            assert_eq!(proved.len(), anchors, "{pool:?}");
            assert_eq!(
                proved
                    .iter()
                    .map(|anchor| anchor.to_vec())
                    .collect::<Vec<_>>(),
                drive
                    .read_shielded_pool_anchors(anchors_path, 10, None, platform_version)
                    .expect("expected to read the anchors"),
                "{pool:?}"
            );
        }
    }
}
