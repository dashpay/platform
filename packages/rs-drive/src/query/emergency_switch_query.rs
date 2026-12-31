use crate::drive::votes::emergency_switch::paths::{
    emergency_switch_flips_path_query, emergency_switch_statuses_path_query,
};
#[cfg(feature = "server")]
use crate::drive::Drive;
#[cfg(feature = "server")]
use crate::error::drive::DriveError;
#[cfg(feature = "server")]
use crate::error::Error;
#[cfg(feature = "server")]
use crate::fees::op::LowLevelDriveOperation;
use dpp::voting::emergency_switch::EmergencySwitch;
#[cfg(feature = "server")]
use dpp::voting::emergency_switch::{EmergencySwitchStatus, EvonodeEmergencySwitchFlip};
use grovedb::PathQuery;
#[cfg(feature = "server")]
use grovedb::TransactionArg;
#[cfg(feature = "server")]
use platform_version::version::PlatformVersion;
#[cfg(feature = "server")]
use std::collections::BTreeMap;

/// The query of the stored status of every emergency switch (protocol version 16). A switch
/// nobody has voted on has no stored status and is not in the answer: its status is the
/// default one.
#[derive(Debug, PartialEq, Eq, Clone, Copy, Default)]
pub struct EmergencySwitchStatusesDriveQuery;

impl EmergencySwitchStatusesDriveQuery {
    /// The path query: every key of the statuses tree.
    pub fn construct_path_query(&self) -> PathQuery {
        emergency_switch_statuses_path_query()
    }

    /// Proves the statuses.
    #[cfg(feature = "server")]
    pub fn execute_with_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .prove_emergency_switch_statuses
        {
            Some(0) => drive.grove_get_proved_path_query(
                &self.construct_path_query(),
                transaction,
                drive_operations,
                &platform_version.drive,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_emergency_switch_statuses".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prove_emergency_switch_statuses".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// Reads the statuses.
    #[cfg(feature = "server")]
    pub fn execute_no_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<BTreeMap<EmergencySwitch, EmergencySwitchStatus>, Error> {
        drive.fetch_emergency_switch_statuses(transaction, platform_version)
    }
}

/// The query of the evonodes' stored flips of one emergency switch (protocol version 16), in
/// pro tx hash order. An evonode that withdrew its flip still has a stored one, which says so.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct EmergencySwitchFlipsDriveQuery {
    /// The switch.
    pub switch: EmergencySwitch,
    /// The pro tx hash to start at, and whether it is included; `None` starts at the first.
    pub start_at: Option<([u8; 32], bool)>,
    /// The most flips to return; `None` returns them all.
    pub limit: Option<u16>,
}

impl EmergencySwitchFlipsDriveQuery {
    /// The path query: the keys of the flips tree that start with the switch's id.
    pub fn construct_path_query(&self) -> PathQuery {
        emergency_switch_flips_path_query(self.switch, self.start_at, self.limit)
    }

    /// Proves the flips.
    #[cfg(feature = "server")]
    pub fn execute_with_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, Error> {
        match platform_version
            .drive
            .methods
            .vote
            .emergency_switch
            .prove_emergency_switch_flips
        {
            Some(0) => drive.grove_get_proved_path_query(
                &self.construct_path_query(),
                transaction,
                drive_operations,
                &platform_version.drive,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "prove_emergency_switch_flips".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "prove_emergency_switch_flips".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// Reads the flips.
    #[cfg(feature = "server")]
    pub fn execute_no_proof(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<EvonodeEmergencySwitchFlip>, Error> {
        drive.fetch_emergency_switch_flips(
            self.switch,
            self.start_at,
            self.limit,
            transaction,
            platform_version,
        )
    }
}

#[cfg(all(test, feature = "server", feature = "verify"))]
mod tests {
    use super::*;
    use crate::drive::votes::resolved::votes::resolved_emergency_switch_vote::ResolvedEmergencySwitchVote;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::voting::emergency_switch::EmergencySwitchFlip;

    fn flip(
        drive: &Drive,
        pro_tx_hash: [u8; 32],
        switch: EmergencySwitch,
        flipped: bool,
        previous_changes: u16,
    ) {
        drive
            .register_emergency_switch_flip(
                pro_tx_hash,
                ResolvedEmergencySwitchVote {
                    switch,
                    flipped,
                    previous_changes,
                },
                &BlockInfo::default(),
                None,
                PlatformVersion::latest(),
            )
            .expect("expected to register the flip");
    }

    fn root_hash(drive: &Drive) -> [u8; 32] {
        drive
            .grove
            .root_hash(None, &PlatformVersion::latest().drive.grove_version)
            .unwrap()
            .expect("root hash")
    }

    #[test]
    fn should_read_prove_and_verify_the_flips_of_one_switch_only() {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();
        let switch = EmergencySwitch::PlatformAddressSpends;
        flip(&drive, [3u8; 32], switch, true, 0);
        flip(&drive, [1u8; 32], switch, true, 0);
        // A withdrawn flip stays stored, with its changes counted.
        flip(&drive, [2u8; 32], switch, true, 0);
        flip(&drive, [2u8; 32], switch, false, 1);
        // The switches before and after it in id order are not this switch's flips.
        flip(
            &drive,
            [0xffu8; 32],
            EmergencySwitch::StopTransfersToCore,
            true,
            0,
        );
        flip(
            &drive,
            [0u8; 32],
            EmergencySwitch::KeyTypeEcdsaSecp256k1,
            true,
            0,
        );

        let expected = vec![
            ([1u8; 32], EmergencySwitchFlip::new(true, 1)),
            ([2u8; 32], EmergencySwitchFlip::new(false, 2)),
            ([3u8; 32], EmergencySwitchFlip::new(true, 1)),
        ];
        let query = EmergencySwitchFlipsDriveQuery {
            switch,
            start_at: None,
            limit: None,
        };
        assert_eq!(
            query
                .execute_no_proof(&drive, None, platform_version)
                .expect("expected the flips"),
            expected
        );
        let proof = query
            .execute_with_proof(&drive, None, &mut vec![], platform_version)
            .expect("expected a proof");
        let (proved_root_hash, proved) = query
            .verify_emergency_switch_flips_proof(&proof, platform_version)
            .expect("expected the proof to verify");
        assert_eq!(proved_root_hash, root_hash(&drive));
        assert_eq!(proved, expected);

        // A page after the first evonode, of one flip.
        let page = EmergencySwitchFlipsDriveQuery {
            switch,
            start_at: Some(([1u8; 32], false)),
            limit: Some(1),
        };
        assert_eq!(
            page.execute_no_proof(&drive, None, platform_version)
                .expect("expected the page"),
            expected[1..2].to_vec()
        );
        let proof = page
            .execute_with_proof(&drive, None, &mut vec![], platform_version)
            .expect("expected a proof");
        let (_, proved) = page
            .verify_emergency_switch_flips_proof(&proof, platform_version)
            .expect("expected the proof to verify");
        assert_eq!(proved, expected[1..2].to_vec());

        // One evonode's flip, read by itself.
        assert_eq!(
            drive
                .fetch_emergency_switch_flip(switch, [2u8; 32], None, &mut vec![], platform_version)
                .expect("expected the flip"),
            Some(EmergencySwitchFlip::new(false, 2))
        );
        assert_eq!(
            drive
                .fetch_emergency_switch_flip(switch, [9u8; 32], None, &mut vec![], platform_version)
                .expect("expected no flip"),
            None
        );
    }

    #[test]
    fn should_read_prove_and_verify_the_stored_statuses() {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();
        let query = EmergencySwitchStatusesDriveQuery;
        assert!(query
            .execute_no_proof(&drive, None, platform_version)
            .expect("expected no status")
            .is_empty());

        let status = EmergencySwitchStatus::default()
            .advance(30, 100, 1_800_000_000_000, platform_version)
            .expect("advances");
        drive
            .store_emergency_switch_status(
                EmergencySwitch::KeyTypeEcdsaHash160,
                &status,
                None,
                platform_version,
            )
            .expect("expected to store the status");
        let expected = BTreeMap::from([(EmergencySwitch::KeyTypeEcdsaHash160, status)]);
        assert_eq!(
            query
                .execute_no_proof(&drive, None, platform_version)
                .expect("expected the status"),
            expected
        );
        let proof = query
            .execute_with_proof(&drive, None, &mut vec![], platform_version)
            .expect("expected a proof");
        let (proved_root_hash, proved) = query
            .verify_emergency_switch_statuses_proof(&proof, platform_version)
            .expect("expected the proof to verify");
        assert_eq!(proved_root_hash, root_hash(&drive));
        assert_eq!(proved, expected);
    }

    #[test]
    fn should_remove_the_flips_of_masternodes_that_left_the_list() {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();
        flip(
            &drive,
            [1u8; 32],
            EmergencySwitch::StopTransfersToCore,
            true,
            0,
        );
        flip(&drive, [1u8; 32], EmergencySwitch::KeyTypeBls12381, true, 0);
        flip(
            &drive,
            [2u8; 32],
            EmergencySwitch::StopTransfersToCore,
            true,
            0,
        );
        drive
            .remove_emergency_switch_flips_given_by_identities(
                // The second masternode stored no flip at all.
                &[vec![1u8; 32], vec![5u8; 32]],
                None,
                platform_version,
            )
            .expect("expected to remove the flips");
        for switch in [
            EmergencySwitch::StopTransfersToCore,
            EmergencySwitch::KeyTypeBls12381,
        ] {
            let flips = drive
                .fetch_emergency_switch_flips(switch, None, None, None, platform_version)
                .expect("expected the flips");
            assert!(flips
                .iter()
                .all(|(pro_tx_hash, _)| pro_tx_hash != &[1u8; 32]));
        }
        assert_eq!(
            drive
                .fetch_emergency_switch_flips(
                    EmergencySwitch::StopTransfersToCore,
                    None,
                    None,
                    None,
                    platform_version
                )
                .expect("expected the flips"),
            vec![([2u8; 32], EmergencySwitchFlip::new(true, 1))]
        );
    }
}
