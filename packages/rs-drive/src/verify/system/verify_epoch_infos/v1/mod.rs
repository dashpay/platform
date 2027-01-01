use crate::drive::Drive;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::block::epoch::EpochIndex;
use dpp::block::extended_epoch_info::ExtendedEpochInfo;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Verifies the proof as generation 0 does, against the same query, and lists the epochs in
    /// the order the request asks for: newest first when `ascending` is false.
    #[inline(always)]
    pub(super) fn verify_epoch_infos_v1(
        proof: &[u8],
        current_epoch: EpochIndex,
        start_epoch: Option<EpochIndex>,
        count: u16,
        ascending: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Vec<ExtendedEpochInfo>), Error> {
        let (root_hash, mut epoch_infos) = Self::verify_epoch_infos_v0(
            proof,
            current_epoch,
            start_epoch,
            count,
            ascending,
            platform_version,
        )?;
        // Generation 0 lists every answer oldest first
        if !ascending {
            epoch_infos.reverse();
        }
        Ok((root_hash, epoch_infos))
    }
}

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::credit_pools::epochs::operations_factory::EpochOperations;
    use crate::util::batch::grovedb_op_batch::GroveDbOpBatchV0Methods;
    use crate::util::batch::GroveDbOpBatch;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::epoch::{Epoch, MAX_EPOCH};
    use dpp::block::extended_epoch_info::v0::ExtendedEpochInfoV0;

    fn started_epoch(index: EpochIndex) -> ExtendedEpochInfo {
        ExtendedEpochInfoV0 {
            index,
            first_block_time: 1_000_000 * (u64::from(index) + 1),
            first_block_height: 100 * (u64::from(index) + 1),
            first_core_block_height: 50 * (u32::from(index) + 1),
            fee_multiplier_permille: 1000,
            protocol_version: 15,
        }
        .into()
    }

    /// A drive whose epochs 0, 1 and 2 have started.
    fn drive_in_epoch_two() -> Drive {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let mut batch = GroveDbOpBatch::new();
        for index in 0..=2 {
            let ExtendedEpochInfo::V0(info) = started_epoch(index);
            Epoch::new(index).unwrap().add_init_current_operations(
                info.fee_multiplier_permille,
                info.first_block_height,
                info.first_core_block_height,
                info.first_block_time,
                info.protocol_version,
                &mut batch,
            );
        }
        drive
            .grove_apply_batch(batch, false, None, &platform_version.drive)
            .expect("should apply batch");
        drive
    }

    /// With and without a proof, a descending request lists the newest epoch first from this
    /// generation on. The generations before it list every request oldest first.
    #[test]
    fn should_list_epoch_infos_in_the_requested_order() {
        let latest = PlatformVersion::latest();
        let previous = PlatformVersion::get(15).unwrap();
        let drive = drive_in_epoch_two();
        for (start, count, ascending, expected, expected_before) in [
            (0, 3, true, vec![0, 1, 2], vec![0, 1, 2]),
            (1, 2, true, vec![1, 2], vec![1, 2]),
            (2, 3, false, vec![2, 1, 0], vec![0, 1, 2]),
            (2, 2, false, vec![2, 1], vec![1, 2]),
            (1, 2, false, vec![1, 0], vec![0, 1]),
            (2, 1, false, vec![2], vec![2]),
        ] {
            let proof = drive
                .prove_epochs_infos(start, count, ascending, None, latest)
                .expect("should prove epoch infos");
            for (version, expected) in [(latest, expected), (previous, expected_before)] {
                let context = format!(
                    "from {start}, count {count}, ascending {ascending}, at {}",
                    version.protocol_version
                );
                let expected: Vec<_> = expected.into_iter().map(started_epoch).collect();
                let (_, verified) =
                    Drive::verify_epoch_infos(&proof, 2, Some(start), count, ascending, version)
                        .expect("should verify epoch infos");
                assert_eq!(verified, expected, "verified {context}");
                let read = drive
                    .get_epochs_infos(start, count, ascending, None, version)
                    .expect("should read epoch infos");
                assert_eq!(read, expected, "read {context}");
            }
        }
    }

    /// Descending with a start above the current epoch does NOT skip forward to the newest
    /// started epoch: the initial state structure pre-creates empty epoch trees ahead of the
    /// current one, and the query limit is consumed by those empty trees, so the proof verifiably
    /// contains no epochs at all. This is why "fetch the current epoch" cannot be expressed as a
    /// single descending query from MAX_EPOCH: the SDK's `fetch_current` must first learn the
    /// current epoch index and use it as an explicit start.
    #[test]
    fn should_prove_no_epochs_descending_from_the_highest_epoch() {
        let platform_version = PlatformVersion::latest();
        let proof = drive_in_epoch_two()
            .prove_epochs_infos(MAX_EPOCH, 1, false, None, platform_version)
            .expect("should prove epoch infos from MAX_EPOCH");
        let (_, epoch_infos) =
            Drive::verify_epoch_infos(&proof, 2, Some(MAX_EPOCH), 1, false, platform_version)
                .expect("should verify epoch infos descending from MAX_EPOCH");
        assert_eq!(epoch_infos, []);
    }
}
