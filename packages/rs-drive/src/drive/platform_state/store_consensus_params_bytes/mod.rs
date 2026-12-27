mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::Transaction;

impl Drive {
    /// Stages the full consensus parameter record outside the app hash.
    ///
    /// # Parameters
    ///
    /// * `params` is the serialized effective set.
    /// * `transaction` must be the transaction committing the corresponding state.
    /// * `platform_version` selects the storage method and must have witnesses active.
    ///
    /// # Returns
    ///
    /// Success when staged, or a version or storage error.
    pub fn store_consensus_params_bytes(
        &self,
        params: &[u8],
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if !platform_version.consensus.segregated_witness_active {
            return Err(Error::Drive(DriveError::VersionNotActive {
                method: "store_consensus_params_bytes".to_string(),
                known_versions: vec![0],
            }));
        }
        match platform_version
            .drive
            .methods
            .platform_state
            .store_consensus_params_bytes
        {
            0 => self.store_consensus_params_bytes_v0(params, transaction),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "store_consensus_params_bytes".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::version::PLATFORM_VERSIONS;

    #[test]
    fn should_only_persist_consensus_params_with_the_committed_transaction() {
        let version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(Some(version));
        let committed = || drive.fetch_consensus_params_bytes(None, version).unwrap();
        let root = || {
            drive
                .grove
                .root_hash(None, &version.drive.grove_version)
                .value
                .unwrap()
        };
        let before = root();
        let tx = drive.grove.start_transaction();
        for legacy in PLATFORM_VERSIONS
            .iter()
            .filter(|v| v.protocol_version <= 15)
        {
            assert!(matches!(
                drive.store_consensus_params_bytes(b"legacy", &tx, legacy),
                Err(Error::Drive(DriveError::VersionNotActive { .. }))
            ));
        }
        assert_eq!(
            drive
                .fetch_consensus_params_bytes(Some(&tx), version)
                .unwrap(),
            None
        );
        drive
            .store_consensus_params_bytes(b"first", &tx, version)
            .unwrap();
        assert_eq!(
            drive
                .fetch_consensus_params_bytes(Some(&tx), version)
                .unwrap(),
            Some(b"first".to_vec())
        );
        assert_eq!(committed(), None);
        drive.grove.commit_transaction(tx).value.unwrap();
        let discarded = drive.grove.start_transaction();
        drive
            .store_consensus_params_bytes(b"discarded", &discarded, version)
            .unwrap();
        drop(discarded);
        assert_eq!(committed(), Some(b"first".to_vec()));
        assert_eq!(root(), before);
    }
}
