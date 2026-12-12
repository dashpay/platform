use crate::drive::constants::DOCUMENT_HISTORY_CURRENT_REFERENCE_PATH_SIZE;
use crate::drive::contract::estimated_stored_contract_size;
use crate::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation::CalculatedCostOperation;
use crate::util::storage_flags::StorageFlags;
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use grovedb::batch::key_info::KeyInfo;
use grovedb::batch::KeyInfoPath;
use grovedb::{GroveDb, TreeType};
use grovedb_costs::OperationCost;
use grovedb_storage::rocksdb_storage::RocksDbStorage;
use integer_encoding::VarInt;
use std::ops::AddAssign;

/// The most bytes a document type name takes, the longest key a tree in a contract's tree holds
/// as its root node's.
const MAX_DOCUMENT_TYPE_NAME_SIZE: u32 = 64;

impl Drive {
    /// Generation 0: the reads `fetch_contract` 0 makes of a contract that keeps its history,
    /// the dearer of the two shapes a stored contract takes, estimated without state at their
    /// worst (each tree opened at its worst, each node read with both its links) and priced at
    /// `epoch` as a block prices them. The contract's root key holds a tree; under it the
    /// current-version key holds a reference, sized as a document's current-version reference,
    /// which takes the same sibling form, and its flags, to the item holding the contract:
    /// `estimated_stored_contract_size`, the most a stored contract takes, its key the eight
    /// bytes of a version's time. Each element read carries the storage flags of a contract
    /// stored in its owner's name and replaced in every epoch up to `epoch`: an update that
    /// grows a contract in a later epoch records the bytes it added in an entry for that epoch,
    /// so the flags hold at most one entry for each epoch, each the epoch and the count of
    /// bytes, encoded in no more bytes than the largest contract's size takes.
    ///
    /// Opening a tree loads its root node. The contract's tree holds the history tree, the
    /// documents tree and the contract's other tree, so its root node is read as a tree element
    /// holding the key of its own root node, a document type name at the longest. The history tree's root node is a version while it has few, and a block loads
    /// that node each time it opens the tree: once to read the reference and once to follow it,
    /// besides reading the version as the reference's target. The estimate of a read through a
    /// reference counts the target once, so the two openings are read as items of the same
    /// size. A contract that keeps no history is read through its root key, as that item,
    /// without the reference, and its tree opened once: whether or not the item is that tree's
    /// root node, it is loaded at most twice, within the three loads priced here.
    #[inline(always)]
    pub(super) fn estimated_contract_fetch_cost_v0(
        &self,
        epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        let grove_version = &platform_version.drive.grove_version;
        // The id only names the path; a stateless read estimates by its shape
        let contract_id = [0u8; 32];
        let root = KeyInfoPath::from_known_path(contract_root_path(&contract_id));
        let history =
            KeyInfoPath::from_known_path(contract_keeping_history_root_path(&contract_id));
        let current = KeyInfo::KnownKey(vec![0]);
        // A version is keyed by its time, eight bytes
        let version = KeyInfo::KnownKey(vec![0; 8]);
        let largest = estimated_stored_contract_size(platform_version);
        let flags = StorageFlags::approximate_size(
            true,
            Some((
                epoch.index.saturating_add(1),
                (largest as u64).required_space() as u8,
            )),
        );
        let version_size = largest + flags;

        let mut cost = OperationCost::default();
        // Opening the contract's tree to read its root key, and the history tree twice
        for path in [&root, &history, &history] {
            GroveDb::add_worst_case_get_merk_at_path::<RocksDbStorage>(
                &mut cost,
                path,
                TreeType::NormalTree,
                grove_version,
            )?;
        }
        // The opening of the contract's tree loads its root node, a tree element (the documents
        // tree, which the three keys of a contract's tree keep on top), and the read of its root
        // key the history tree. A tree element holds the key of its own root node, for the
        // documents tree a document type name of at most 64 bytes (`validate_document_type_name`),
        // with its length
        let tree_element_size = flags
            + TreeType::NormalTree.inner_node_type().cost()
            + 3
            + 1
            + MAX_DOCUMENT_TYPE_NAME_SIZE;
        for _read in ["root node on opening", "root key"] {
            cost.add_assign(GroveDb::worst_case_for_get_raw(
                &root,
                &current,
                tree_element_size,
                TreeType::NormalTree,
                grove_version,
            )?);
        }
        cost.add_assign(GroveDb::worst_case_for_get(
            &history,
            &version,
            version_size,
            vec![DOCUMENT_HISTORY_CURRENT_REFERENCE_PATH_SIZE + flags],
            TreeType::NormalTree,
            grove_version,
        )?);
        for _opening in 0..2 {
            cost.add_assign(GroveDb::worst_case_for_get_raw(
                &history,
                &version,
                version_size,
                TreeType::NormalTree,
                grove_version,
            )?);
        }
        self.calculate_fee(
            None,
            Some(vec![CalculatedCostOperation(cost)]),
            epoch,
            platform_version,
        )
    }
}
