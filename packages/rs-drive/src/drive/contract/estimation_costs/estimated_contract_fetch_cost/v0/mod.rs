use crate::drive::constants::DOCUMENT_HISTORY_CURRENT_REFERENCE_PATH_SIZE;
use crate::drive::contract::estimated_stored_contract_size;
use crate::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
use crate::drive::Drive;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation::CalculatedCostOperation;
use crate::util::grove_operations::QueryTarget;
use crate::util::storage_flags::StorageFlags;
use dpp::block::epoch::Epoch;
use dpp::data_contract::document_type::MAX_DOCUMENT_TYPE_NAME_LENGTH;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use grovedb::batch::key_info::KeyInfo;
use grovedb::batch::KeyInfoPath;
use grovedb::{GroveDb, TreeType};
use grovedb_costs::OperationCost;
use grovedb_storage::rocksdb_storage::RocksDbStorage;
use integer_encoding::VarInt;
use std::ops::AddAssign;

/// How many times a fetch opens a contract's history tree: once to read the current-version
/// reference and once to follow it. Each opening loads the tree's root node, a version of the
/// contract while it has few.
const HISTORY_TREE_OPENINGS: usize = 2;

/// The tree elements a fetch reads in a contract's tree: its root node, loaded when the tree is
/// opened, and the history tree at its root key.
const CONTRACT_TREE_ELEMENT_READS: usize = 2;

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
        // Opening the contract's tree once, to read its root key, and the history tree each time
        let openings =
            std::iter::once(&root).chain(std::iter::repeat_n(&history, HISTORY_TREE_OPENINGS));
        for path in openings {
            GroveDb::add_worst_case_get_merk_at_path::<RocksDbStorage>(
                &mut cost,
                path,
                TreeType::NormalTree,
                grove_version,
            )?;
        }
        // The contract's tree holds tree elements (the documents tree, which its three keys keep
        // on top as its root node, the history tree at its root key, the other tree), each sized
        // as Drive's stateless tree target counts a tree element with `flags`, plus the key of the
        // element's own root node and that key's length: for the documents tree a document type
        // name, the longest such key
        let max_root_key = MAX_DOCUMENT_TYPE_NAME_LENGTH as u64;
        let tree_element_size = QueryTarget::QueryTargetTree(flags, TreeType::NormalTree).len()
            + max_root_key.required_space() as u32
            + max_root_key as u32;
        for _ in 0..CONTRACT_TREE_ELEMENT_READS {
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
        // The version again, loaded as the history tree's root node at each opening
        for _ in 0..HISTORY_TREE_OPENINGS {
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
