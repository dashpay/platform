use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation;
use crate::fees::op::LowLevelDriveOperation::CalculatedCostOperation;
use crate::util::grove_operations::{DirectQueryType, QueryTarget};
use grovedb::batch::key_info::KeyInfo;
use grovedb::batch::KeyInfoPath;
use grovedb::{GroveDb, TransactionArg};
use grovedb_costs::CostContext;
use grovedb_path::SubtreePath;
use platform_version::version::drive_versions::DriveVersion;

impl Drive {
    /// Gets the return value and the cost of a groveDB `has_raw` operation.
    /// Pushes the cost to `drive_operations` and returns the return value.
    pub(super) fn grove_has_raw_v0<B: AsRef<[u8]>>(
        &self,
        path: SubtreePath<'_, B>,
        key: &[u8],
        query_type: DirectQueryType,
        transaction: TransactionArg,
        drive_operations: &mut Vec<LowLevelDriveOperation>,
        drive_version: &DriveVersion,
    ) -> Result<bool, Error> {
        let CostContext { value, cost } = match query_type {
            DirectQueryType::StatelessDirectQuery {
                in_tree_type: in_tree_using_sums,
                query_target,
            } => {
                let key_info_path = KeyInfoPath::from_known_owned_path(path.to_vec());
                let key_info = KeyInfo::KnownKey(key.to_vec());
                let cost = match query_target {
                    QueryTarget::QueryTargetTree(flags_len, tree_type) => {
                        GroveDb::average_case_for_has_raw_tree(
                            &key_info_path,
                            &key_info,
                            flags_len,
                            tree_type,
                            in_tree_using_sums,
                            &drive_version.grove_version,
                        )?
                    }
                    QueryTarget::QueryTargetValue(estimated_value_size) => {
                        GroveDb::average_case_for_has_raw(
                            &key_info_path,
                            &key_info,
                            estimated_value_size,
                            in_tree_using_sums,
                            &drive_version.grove_version,
                        )?
                    }
                };

                CostContext {
                    value: Ok(false),
                    cost,
                }
            }
            // One storage read, on every node: a node setting, on by default, used to choose
            // between this and `get_raw`, which is metered differently. The cost is in the fee of
            // whatever asked, so the lookup must not depend on a setting. Every protocol version
            // selects this generation, and each keeps what a node with that default always did.
            DirectQueryType::StatefulDirectQuery => {
                self.grove
                    .has_raw(path, key, transaction, &drive_version.grove_version)
            }
        };
        drive_operations.push(CalculatedCostOperation(cost));
        Ok(value?)
    }
}

#[cfg(feature = "server")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::drive::RootTree;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::version::{PlatformVersion, ALL_VERSIONS};
    use grovedb::Element;
    use grovedb_costs::OperationCost;

    /// The cost is in the fees of state transitions, so every node has to come to these numbers,
    /// at every protocol version: one seek, the bytes stored under the key, and one hash for the
    /// prefix of its tree. Opening the tree first, as `get_raw` does, takes three seeks.
    #[test]
    fn should_check_a_key_with_one_storage_read() {
        let latest = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let misc_key: &[u8; 1] = RootTree::Misc.into();
        let misc = [misc_key.as_slice()];
        drive
            .grove
            .insert(
                misc.as_slice(),
                b"item",
                Element::new_item(vec![7; 100]),
                None,
                None,
                &latest.drive.grove_version,
            )
            .unwrap()
            .expect("expected to insert an item");
        let missing_tree = [misc_key.as_slice(), b"missing"];

        for version in ALL_VERSIONS {
            let drive_version = &PlatformVersion::get(version).unwrap().drive;
            for (path, key, expected, expected_loaded_bytes) in [
                (misc.as_slice(), b"item".as_slice(), true, 170),
                (misc.as_slice(), b"other".as_slice(), false, 0),
                (missing_tree.as_slice(), b"item".as_slice(), false, 0),
            ] {
                let mut operations = vec![];
                let has_raw = drive
                    .grove_has_raw(
                        path.into(),
                        key,
                        DirectQueryType::StatefulDirectQuery,
                        None,
                        &mut operations,
                        drive_version,
                    )
                    .expect("expected to check the key");
                assert_eq!(has_raw, expected, "{path:?} {key:?} at {version}");
                let expected_cost = OperationCost {
                    seek_count: 1,
                    storage_loaded_bytes: expected_loaded_bytes,
                    hash_node_calls: 1,
                    ..Default::default()
                };
                assert_eq!(
                    operations,
                    [CalculatedCostOperation(expected_cost)],
                    "{path:?} {key:?} at {version}"
                );
            }
        }
    }
}
