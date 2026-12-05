use crate::drive::votes::emergency_switch::paths::{
    vote_emergency_switches_tree_path, EMERGENCY_SWITCHES_SUBTREE_KEYS, EMERGENCY_SWITCHES_TREE_KEY,
};
use crate::drive::votes::paths::vote_root_path;
use crate::drive::Drive;
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};

impl Drive {
    /// Creates the emergency switches branch of the votes tree (protocol version 16) when it
    /// is missing: the branch, then its statuses and flips trees, all empty.
    ///
    /// CONSENSUS-CRITICAL: a chain born at protocol version 16 or later calls this from
    /// `create_initial_state_structure` v5 and a chain upgrading to 16 calls it on the first
    /// block of that version, so both build the same votes Merk.
    pub fn insert_emergency_switch_trees(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert_if_not_exists(
            vote_root_path().as_slice().into(),
            &[EMERGENCY_SWITCHES_TREE_KEY as u8],
            Element::empty_tree(),
            transaction,
            None,
            &platform_version.drive,
        )?;
        for subtree_key in EMERGENCY_SWITCHES_SUBTREE_KEYS {
            self.grove_insert_if_not_exists(
                vote_emergency_switches_tree_path().as_slice().into(),
                &[subtree_key],
                Element::empty_tree(),
                transaction,
                None,
                &platform_version.drive,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::version::PlatformVersion;

    #[test]
    fn should_create_the_emergency_switch_trees_once_and_keep_them() {
        let platform_version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        // Genesis at the latest version already made them; a second run changes nothing.
        let root_hash_before = drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("root hash");
        drive
            .insert_emergency_switch_trees(None, platform_version)
            .expect("expected to insert the emergency switch trees");
        let root_hash_after = drive
            .grove
            .root_hash(None, &platform_version.drive.grove_version)
            .unwrap()
            .expect("root hash");
        assert_eq!(root_hash_before, root_hash_after);
        assert!(drive
            .fetch_emergency_switch_statuses(None, platform_version)
            .expect("expected to read the statuses")
            .is_empty());
    }
}
